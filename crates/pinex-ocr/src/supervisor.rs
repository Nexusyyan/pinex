use std::ffi::OsString;
use std::io::{BufReader, BufWriter};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::OcrError;
use crate::protocol::{
    OcrRequest, OcrResponse, WorkerReply, read_worker_reply, write_request,
};
use crate::worker::DEFAULT_IDLE_TTL_SECS;

/// Default maximum time to wait for a single OCR worker reply before forcefully killing
/// the wedged child process.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

struct WorkerProcess {
    child: Child,
    stdin: Option<BufWriter<ChildStdin>>,
    reply_rx: Receiver<Result<WorkerReply, OcrError>>,
    reader_thread: Option<JoinHandle<()>>,
}

impl WorkerProcess {
    fn is_alive(&mut self) -> bool {
        match self.child.try_wait() {
            Ok(Some(_)) => false,
            Ok(None) => true,
            Err(_) => false,
        }
    }

    fn shutdown(mut self) {
        // Closing stdin triggers clean EOF exit in the worker process.
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => {
                    self.join_reader();
                    return;
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(15));
                }
                _ => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.join_reader();
    }

    /// Immediately kills a wedged worker without waiting for graceful EOF so callers unblock fast.
    fn force_kill(mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.join_reader();
    }

    fn join_reader(&mut self) {
        if let Some(handle) = self.reader_thread.take() {
            let _ = handle.join();
        }
    }
}

fn recv_reply_with_timeout(
    rx: &Receiver<Result<WorkerReply, OcrError>>,
    timeout: Duration,
) -> Result<OcrResponse, OcrError> {
    match rx.recv_timeout(timeout) {
        Ok(Ok(WorkerReply::Ok(resp))) => Ok(resp),
        Ok(Ok(WorkerReply::Err { message })) => Err(OcrError::Backend(message)),
        Ok(Err(err)) => Err(err),
        Err(RecvTimeoutError::Timeout) => Err(OcrError::Timeout(format!(
            "OCR worker did not reply within {} ms",
            timeout.as_millis()
        ))),
        Err(RecvTimeoutError::Disconnected) => Err(OcrError::WorkerExited),
    }
}

/// Manages a lazy, ephemeral OCR worker subprocess that auto-exits after `idle_ttl_secs`
/// and is protected by a per-request read watchdog so a wedged child can never deadlock callers.
pub struct OcrSupervisor {
    binary_path: Option<PathBuf>,
    custom_args: Option<Vec<OsString>>,
    custom_env: Vec<(OsString, OsString)>,
    idle_ttl_secs: u64,
    request_timeout: Duration,
    worker: Mutex<Option<WorkerProcess>>,
}

impl OcrSupervisor {
    /// Creates a supervisor that lazily spawns `current_exe() --worker ocr --idle-ttl <secs>`.
    pub fn new(idle_ttl_secs: u64) -> Self {
        Self {
            binary_path: None,
            custom_args: None,
            custom_env: Vec::new(),
            idle_ttl_secs: idle_ttl_secs.max(1),
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            worker: Mutex::new(None),
        }
    }

    /// Creates a supervisor with a custom executable path, arguments, and environment variables.
    /// Useful for integration tests and non-standard worker harnesses.
    pub fn with_command(
        binary_path: PathBuf,
        args: Vec<OsString>,
        env: Vec<(OsString, OsString)>,
        idle_ttl_secs: u64,
    ) -> Self {
        Self {
            binary_path: Some(binary_path),
            custom_args: Some(args),
            custom_env: env,
            idle_ttl_secs: idle_ttl_secs.max(1),
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            worker: Mutex::new(None),
        }
    }

    /// Overrides the per-request stdout read timeout (minimum 20 ms).
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout.max(Duration::from_millis(20));
        self
    }

    /// Returns the configured idle TTL in seconds.
    pub fn idle_ttl_secs(&self) -> u64 {
        self.idle_ttl_secs
    }

    /// Returns the configured per-request reply timeout.
    pub fn request_timeout(&self) -> Duration {
        self.request_timeout
    }

    /// Returns `true` if the ephemeral worker child process is currently alive.
    pub fn is_worker_running(&self) -> bool {
        let Ok(mut guard) = self.worker.lock() else {
            return false;
        };
        if let Some(proc_state) = guard.as_mut() {
            if proc_state.is_alive() {
                return true;
            }
            *guard = None;
        }
        false
    }

    /// Sends an OCR/QR request to the ephemeral worker, lazily spawning it if needed.
    ///
    /// If the previous worker exited due to idle TTL right before this request, transparently
    /// spawns a fresh worker once and retries. If the worker stalls past `request_timeout`, it is
    /// forcefully killed and [`OcrError::Timeout`] is returned so subsequent requests recover.
    pub fn recognize(&self, request: &OcrRequest) -> Result<OcrResponse, OcrError> {
        let mut guard = self
            .worker
            .lock()
            .map_err(|_| OcrError::Backend("ocr supervisor lock poisoned".to_string()))?;

        for attempt in 0..2 {
            let needs_spawn = match guard.as_mut() {
                Some(proc_state) => !proc_state.is_alive(),
                None => true,
            };
            if needs_spawn {
                if let Some(dead) = guard.take() {
                    dead.shutdown();
                }
                *guard = Some(self.spawn_worker()?);
            }

            let proc_state = guard
                .as_mut()
                .ok_or_else(|| OcrError::Backend("failed to hold worker handle".to_string()))?;

            match Self::send_and_recv(proc_state, request, self.request_timeout) {
                Ok(resp) => return Ok(resp),
                Err(err @ OcrError::Timeout(_)) => {
                    tracing::warn!(error = %err, "killing unresponsive OCR worker after timeout");
                    if let Some(wedged) = guard.take() {
                        wedged.force_kill();
                    }
                    return Err(err);
                }
                Err(OcrError::WorkerExited | OcrError::Io(_)) if attempt == 0 => {
                    if let Some(dead) = guard.take() {
                        dead.shutdown();
                    }
                    continue;
                }
                Err(err) => {
                    if let Some(dead) = guard.take() {
                        dead.shutdown();
                    }
                    return Err(err);
                }
            }
        }

        Err(OcrError::WorkerExited)
    }

    /// Explicitly shuts down any running worker process immediately.
    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.worker.lock()
            && let Some(proc_state) = guard.take()
        {
            proc_state.shutdown();
        }
    }

    fn send_and_recv(
        proc_state: &mut WorkerProcess,
        request: &OcrRequest,
        timeout: Duration,
    ) -> Result<OcrResponse, OcrError> {
        let stdin = proc_state
            .stdin
            .as_mut()
            .ok_or(OcrError::WorkerExited)?;
        write_request(stdin, request)?;
        recv_reply_with_timeout(&proc_state.reply_rx, timeout)
    }

    fn spawn_worker(&self) -> Result<WorkerProcess, OcrError> {
        let exe = match &self.binary_path {
            Some(path) => path.clone(),
            None => std::env::current_exe()?,
        };

        let mut cmd = Command::new(exe);
        if let Some(args) = &self.custom_args {
            cmd.args(args);
        } else {
            cmd.args([
                "--worker",
                "ocr",
                "--idle-ttl",
                &self.idle_ttl_secs.to_string(),
            ]);
        }

        for (k, v) in &self.custom_env {
            cmd.env(k, v);
        }

        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| OcrError::Backend("failed to open worker stdin".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| OcrError::Backend("failed to open worker stdout".to_string()))?;

        let (reply_tx, reply_rx) = mpsc::channel();
        let reader_thread = std::thread::Builder::new()
            .name("pinex-ocr-stdout".to_string())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    match read_worker_reply(&mut reader) {
                        Ok(reply) => {
                            if reply_tx.send(Ok(reply)).is_err() {
                                break;
                            }
                        }
                        Err(err) => {
                            let _ = reply_tx.send(Err(err));
                            break;
                        }
                    }
                }
            })?;

        Ok(WorkerProcess {
            child,
            stdin: Some(BufWriter::new(stdin)),
            reply_rx,
            reader_thread: Some(reader_thread),
        })
    }
}

impl Default for OcrSupervisor {
    fn default() -> Self {
        Self::new(DEFAULT_IDLE_TTL_SECS)
    }
}

impl Drop for OcrSupervisor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recv_reply_with_timeout_returns_timeout_when_channel_stalls() {
        let (_tx, rx) = mpsc::channel::<Result<WorkerReply, OcrError>>();
        let started = Instant::now();
        let err = recv_reply_with_timeout(&rx, Duration::from_millis(60))
            .expect_err("stalled reply channel must time out");
        assert!(matches!(err, OcrError::Timeout(_)), "unexpected error: {err}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "watchdog should return promptly after timeout"
        );
    }

    #[test]
    fn supervisor_with_timeout_clamps_minimum_and_exposes_duration() {
        let sup = OcrSupervisor::new(5).with_timeout(Duration::from_millis(5));
        assert_eq!(sup.request_timeout(), Duration::from_millis(20));

        let sup2 = OcrSupervisor::new(5).with_timeout(Duration::from_millis(250));
        assert_eq!(sup2.request_timeout(), Duration::from_millis(250));
    }
}
