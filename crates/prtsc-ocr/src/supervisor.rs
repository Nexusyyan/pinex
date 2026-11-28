use std::ffi::OsString;
use std::io::{BufReader, BufWriter};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::OcrError;
use crate::protocol::{
    OcrRequest, OcrResponse, WorkerReply, read_worker_reply, write_request,
};
use crate::worker::DEFAULT_IDLE_TTL_SECS;

struct WorkerProcess {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    stdout: BufReader<ChildStdout>,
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
        drop(self.stdin);
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(15));
                }
                _ => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Manages a lazy, ephemeral OCR worker subprocess that auto-exits after `idle_ttl_secs`.
pub struct OcrSupervisor {
    binary_path: Option<PathBuf>,
    custom_args: Option<Vec<OsString>>,
    custom_env: Vec<(OsString, OsString)>,
    idle_ttl_secs: u64,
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
            worker: Mutex::new(None),
        }
    }

    /// Returns the configured idle TTL in seconds.
    pub fn idle_ttl_secs(&self) -> u64 {
        self.idle_ttl_secs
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
    /// spawns a fresh worker once and retries.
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
                *guard = Some(self.spawn_worker()?);
            }

            let proc_state = guard
                .as_mut()
                .ok_or_else(|| OcrError::Backend("failed to hold worker handle".to_string()))?;

            match Self::send_and_recv(proc_state, request) {
                Ok(resp) => return Ok(resp),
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
    ) -> Result<OcrResponse, OcrError> {
        write_request(&mut proc_state.stdin, request)?;
        match read_worker_reply(&mut proc_state.stdout)? {
            WorkerReply::Ok(resp) => Ok(resp),
            WorkerReply::Err { message } => Err(OcrError::Backend(message)),
        }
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

        Ok(WorkerProcess {
            child,
            stdin: BufWriter::new(stdin),
            stdout: BufReader::new(stdout),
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
