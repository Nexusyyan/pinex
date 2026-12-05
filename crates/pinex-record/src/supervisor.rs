use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::worker::RecordWorkerSummary;
use crate::{RecordConfig, RecordError, RecordFormat};

struct ActiveRecordWorker {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
}

enum WorkerSlot {
    Running(ActiveRecordWorker),
    Finished(Result<RecordWorkerSummary, RecordError>),
}

impl ActiveRecordWorker {
    fn is_alive(&mut self) -> bool {
        match self.child.try_wait() {
            Ok(Some(_)) => false,
            Ok(None) => true,
            Err(_) => false,
        }
    }

    fn collect_exited(mut self) -> Result<RecordWorkerSummary, RecordError> {
        drop(self.stdin.take());
        let _ = self.child.wait();
        read_summary_from_pipes(self.stdout.take(), self.stderr.take())
    }

    fn stop_and_collect(
        self,
        wait_timeout: Duration,
    ) -> Result<RecordWorkerSummary, RecordError> {
        self.signal_and_collect(b"STOP\n", wait_timeout)
    }

    fn cancel_and_collect(
        self,
        wait_timeout: Duration,
    ) -> Result<RecordWorkerSummary, RecordError> {
        self.signal_and_collect(b"CANCEL\n", wait_timeout)
    }

    fn signal_and_collect(
        mut self,
        command: &[u8],
        wait_timeout: Duration,
    ) -> Result<RecordWorkerSummary, RecordError> {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.write_all(command);
            let _ = stdin.flush();
            // Dropping stdin also delivers EOF as a fallback stop trigger.
        }

        let deadline = Instant::now() + wait_timeout;
        let mut exited = false;
        loop {
            match self.child.try_wait()? {
                Some(_) => {
                    exited = true;
                    break;
                }
                None if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                None => break,
            }
        }

        if !exited {
            let _ = self.child.kill();
            let _ = self.child.wait();
            return Err(RecordError::WorkerExited(
                "recorder worker timed out waiting to finalize".to_string(),
            ));
        }

        read_summary_from_pipes(self.stdout.take(), self.stderr.take())
    }
}

fn read_summary_from_pipes(
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
) -> Result<RecordWorkerSummary, RecordError> {
    if let Some(stdout) = stdout {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        while reader.read_line(&mut line)? > 0 {
            let trimmed = line.trim();
            if let Ok(summary) = serde_json::from_str::<RecordWorkerSummary>(trimmed) {
                if summary.ok {
                    return Ok(summary);
                }
                return Err(RecordError::WorkerExited(
                    summary
                        .error
                        .unwrap_or_else(|| "recorder worker reported failure".to_string()),
                ));
            }
            line.clear();
        }
    }

    if let Some(mut stderr) = stderr {
        let mut err_buf = String::new();
        let _ = stderr.read_to_string(&mut err_buf);
        let trimmed = err_buf.trim();
        if !trimmed.is_empty() {
            return Err(RecordError::WorkerExited(trimmed.to_string()));
        }
    }

    Err(RecordError::WorkerExited(
        "recorder worker exited without emitting a summary".to_string(),
    ))
}

/// Supervises the isolated `--worker record` subprocess so zero encoder/capture RAM lingers when idle.
pub struct RecordSupervisor {
    binary_path: Option<PathBuf>,
    custom_args: Option<Vec<OsString>>,
    extra_env: Vec<(OsString, OsString)>,
    worker: Mutex<Option<WorkerSlot>>,
}

impl RecordSupervisor {
    /// Creates a supervisor spawning `current_exe() --worker record ...`.
    pub fn new() -> Self {
        Self {
            binary_path: None,
            custom_args: None,
            extra_env: Vec::new(),
            worker: Mutex::new(None),
        }
    }

    /// Creates a supervisor with a custom executable, exact arguments, and environment overrides.
    pub fn with_command(
        binary_path: PathBuf,
        custom_args: Vec<OsString>,
        extra_env: Vec<(OsString, OsString)>,
    ) -> Self {
        Self {
            binary_path: Some(binary_path),
            custom_args: Some(custom_args),
            extra_env,
            worker: Mutex::new(None),
        }
    }

    /// Builds the canonical `--worker record ...` CLI argument vector for `config`.
    pub fn build_worker_args(config: &RecordConfig) -> Vec<OsString> {
        let format_str = match config.format {
            RecordFormat::Mp4 => "mp4",
            RecordFormat::Gif => "gif",
        };
        let mut args = vec![
            OsString::from("--worker"),
            OsString::from("record"),
            OsString::from("--format"),
            OsString::from(format_str),
            OsString::from("--output"),
            config.output_path.as_os_str().to_os_string(),
            OsString::from("--fps"),
            OsString::from(config.fps.to_string()),
            OsString::from("--max-duration"),
            OsString::from(config.max_duration_secs.to_string()),
        ];
        if let Some(region) = config.region {
            args.push(OsString::from("--region"));
            args.push(OsString::from(format!(
                "{},{},{},{}",
                region.x, region.y, region.width, region.height
            )));
        }
        args
    }

    /// Returns `true` while a recorder worker child process is actively running.
    ///
    /// If the worker has already exited (e.g. early capture init failure), its summary/error is
    /// collected and retained until consumed by [`Self::stop`] or [`Self::take_finished_result`].
    pub fn is_worker_running(&self) -> bool {
        let Ok(mut guard) = self.worker.lock() else {
            return false;
        };
        match guard.as_mut() {
            Some(WorkerSlot::Running(active)) => {
                if active.is_alive() {
                    return true;
                }
                if let Some(WorkerSlot::Running(exited)) = guard.take() {
                    let result = exited.collect_exited();
                    *guard = Some(WorkerSlot::Finished(result));
                }
                false
            }
            Some(WorkerSlot::Finished(_)) | None => false,
        }
    }

    /// Consumes and returns the collected result of an already-exited worker, if any.
    pub fn take_finished_result(&self) -> Option<Result<RecordWorkerSummary, RecordError>> {
        let Ok(mut guard) = self.worker.lock() else {
            return None;
        };
        if let Some(WorkerSlot::Running(active)) = guard.as_mut()
            && !active.is_alive()
            && let Some(WorkerSlot::Running(exited)) = guard.take()
        {
            return Some(exited.collect_exited());
        }
        if matches!(guard.as_ref(), Some(WorkerSlot::Finished(_)))
            && let Some(WorkerSlot::Finished(res)) = guard.take()
        {
            return Some(res);
        }
        None
    }

    /// Spawns a fresh isolated recorder worker for `config`.
    pub fn start(&self, config: &RecordConfig) -> Result<(), RecordError> {
        self.start_with_extra_args(config, &[])
    }

    /// Spawns a recorder worker with additional CLI arguments (e.g. `--synthetic-frames`).
    pub fn start_with_extra_args(
        &self,
        config: &RecordConfig,
        extra_args: &[OsString],
    ) -> Result<(), RecordError> {
        let mut guard = self
            .worker
            .lock()
            .map_err(|_| RecordError::WorkerExited("supervisor lock poisoned".to_string()))?;

        if let Some(WorkerSlot::Running(active)) = guard.as_mut() {
            if active.is_alive() {
                return Err(RecordError::AlreadyRunning);
            }
            *guard = None;
        } else {
            *guard = None;
        }

        let exe = match &self.binary_path {
            Some(path) => path.clone(),
            None => std::env::current_exe()?,
        };

        let mut cmd = Command::new(exe);
        if let Some(custom) = &self.custom_args {
            cmd.args(custom);
        } else {
            cmd.args(Self::build_worker_args(config));
            cmd.args(extra_args);
        }

        for (k, v) in &self.extra_env {
            cmd.env(k, v);
        }

        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        *guard = Some(WorkerSlot::Running(ActiveRecordWorker {
            child,
            stdin,
            stdout,
            stderr,
        }));
        Ok(())
    }

    /// Sends a graceful stop signal to the recorder worker, waits for container finalization,
    /// and returns the worker's summary (or surfaces any early worker error).
    pub fn stop(&self) -> Result<RecordWorkerSummary, RecordError> {
        let slot = {
            let mut guard = self
                .worker
                .lock()
                .map_err(|_| RecordError::WorkerExited("supervisor lock poisoned".to_string()))?;
            guard.take().ok_or(RecordError::NotRunning)?
        };
        match slot {
            WorkerSlot::Running(active) => active.stop_and_collect(Duration::from_secs(10)),
            WorkerSlot::Finished(result) => result,
        }
    }

    /// Sends a cancel signal to the recorder worker, instructing it to stop and delete any
    /// partial output file before exiting.
    pub fn cancel(&self) -> Result<RecordWorkerSummary, RecordError> {
        let slot = {
            let mut guard = self
                .worker
                .lock()
                .map_err(|_| RecordError::WorkerExited("supervisor lock poisoned".to_string()))?;
            guard.take().ok_or(RecordError::NotRunning)?
        };
        match slot {
            WorkerSlot::Running(active) => active.cancel_and_collect(Duration::from_secs(6)),
            WorkerSlot::Finished(result) => result,
        }
    }
}

impl Default for RecordSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for RecordSupervisor {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.worker.lock()
            && let Some(WorkerSlot::Running(active)) = guard.take()
        {
            let _ = active.stop_and_collect(Duration::from_secs(3));
        }
    }
}
