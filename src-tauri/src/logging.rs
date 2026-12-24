//! Daily rolling redacted JSONL logging, 14-day retention pruning, and profile-scoped
//! single-instance runtime state locking.
//!
//! All logs go to `<profile>/logs/app.jsonl.YYYY-MM-DD` (JSONL) and human WARN+ to `stderr`.
//! Logs MUST NEVER be written to `stdout` so CLI `--json` envelopes and MCP stdio JSON-RPC frames
//! remain 100% clean.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pinex_core::config::{atomic_write_bytes, instance_lock_path_in};
use serde::{Deserialize, Serialize};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::{
    EnvFilter, Layer, filter::LevelFilter, fmt, layer::SubscriberExt, util::SubscriberInitExt,
};

/// Rolling JSONL log file prefix (`<profile>/logs/app.jsonl.YYYY-MM-DD`).
pub const LOG_FILE_PREFIX: &str = "app.jsonl";

/// Retention window for daily rolling JSONL logs in days.
pub const LOG_RETENTION_DAYS: u64 = 14;

/// Environment variable overriding the file log filter level (default: `info`).
pub const ENV_LOG_FILTER: &str = "PINEX_LOG";

const TOKEN_PREFIXES: &[&str] = &[
    "ghp_",
    "github_pat_",
    "gho_",
    "ghs_",
    "sk-proj-",
    "sk-ant-",
    "sk-",
    "AIza",
    "AKIA",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "xoxs-",
];

const SENSITIVE_KV_KEYS: &[&str] = &[
    "password=",
    "passwd=",
    "token=",
    "secret=",
    "api_key=",
    "apikey=",
    "authorization=",
    "access_token=",
    "refresh_token=",
];

/// Writer wrapper that scrubs secret tokens and private key headers before bytes hit disk.
struct RedactingWriter<W> {
    inner: W,
}

impl<W> RedactingWriter<W> {
    fn new(inner: W) -> Self {
        Self { inner }
    }
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match std::str::from_utf8(buf) {
            Ok(text) => {
                let redacted = redact_sensitive_text(text);
                self.inner.write_all(redacted.as_bytes())?;
                Ok(buf.len())
            }
            Err(_) => self.inner.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Initializes the global `tracing` subscriber writing daily rolling redacted JSONL logs to
/// `<log_dir>/app.jsonl.YYYY-MM-DD` and human WARN+ events to `stderr` (never `stdout`).
///
/// Prunes log files older than 14 days best-effort before opening the appender.
pub fn init_logging(log_dir: &Path) -> Option<WorkerGuard> {
    if fs::create_dir_all(log_dir).is_err() {
        return None;
    }
    let _ = prune_old_logs(log_dir, LOG_RETENTION_DAYS);

    let rolling = tracing_appender::rolling::daily(log_dir, LOG_FILE_PREFIX);
    let (file_writer, guard) = tracing_appender::non_blocking(RedactingWriter::new(rolling));
    let file_filter = EnvFilter::try_from_env(ENV_LOG_FILTER)
        .unwrap_or_else(|_| EnvFilter::new("info"));

    let subscriber = tracing_subscriber::registry()
        .with(
            fmt::layer()
                .json()
                .with_current_span(false)
                .with_span_list(false)
                .with_writer(file_writer)
                .with_filter(file_filter),
        )
        .with(
            fmt::layer()
                .with_ansi(false)
                .with_writer(io::stderr)
                .with_filter(LevelFilter::WARN),
        );

    if subscriber.try_init().is_ok() {
        Some(guard)
    } else {
        drop(guard);
        None
    }
}

/// Removes `app.jsonl.*` daily log files older than `keep_days` based on modification time.
pub fn prune_old_logs(log_dir: &Path, keep_days: u64) -> usize {
    let Ok(entries) = fs::read_dir(log_dir) else {
        return 0;
    };
    let max_age = Duration::from_secs(keep_days.saturating_mul(86_400));
    let Some(cutoff) = SystemTime::now().checked_sub(max_age) else {
        return 0;
    };
    let prefix = format!("{LOG_FILE_PREFIX}.");
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with(&prefix) {
            continue;
        }
        let is_old = entry
            .metadata()
            .and_then(|m| m.modified())
            .map(|mtime| mtime < cutoff)
            .unwrap_or(false);
        if is_old && fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Redacts private key blocks, known API/token prefixes, Bearer headers, and `key=value` secrets.
#[must_use]
pub fn redact_sensitive_text(input: &str) -> String {
    let mut out = input.to_string();

    if out.contains("-----BEGIN ") && out.contains("PRIVATE KEY-----") {
        let mut scrubbed = String::with_capacity(out.len());
        let mut remaining = out.as_str();
        while let Some(start) = remaining.find("-----BEGIN ") {
            scrubbed.push_str(&remaining[..start]);
            let after_start = &remaining[start..];
            if let Some(end_marker) = after_start.find("PRIVATE KEY-----") {
                let tail = &after_start[end_marker + "PRIVATE KEY-----".len()..];
                if let Some(end_block) = tail.find("-----END ")
                    && let Some(end_close) = tail[end_block..].find("-----")
                    && let Some(final_dashes) = tail[end_block + end_close + 5..].find("-----")
                {
                    scrubbed.push_str("[REDACTED_PRIVATE_KEY]");
                    remaining = &tail[end_block + end_close + 5 + final_dashes + 5..];
                    continue;
                }
                scrubbed.push_str("[REDACTED_PRIVATE_KEY]");
                remaining = tail;
            } else {
                scrubbed.push_str(after_start);
                remaining = "";
            }
        }
        scrubbed.push_str(remaining);
        out = scrubbed;
    }

    for &prefix in TOKEN_PREFIXES {
        out = redact_token_prefix(&out, prefix);
    }

    out = redact_bearer_tokens(&out);
    for &key in SENSITIVE_KV_KEYS {
        out = redact_kv_secret(&out, key);
    }
    out
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

fn redact_token_prefix(input: &str, prefix: &str) -> String {
    if !input.contains(prefix) {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if input[i..].starts_with(prefix) {
            let mut end = i + prefix.len();
            while end < bytes.len() && is_token_byte(bytes[end]) {
                end += 1;
            }
            if end.saturating_sub(i + prefix.len()) >= 8 {
                out.push_str("[REDACTED]");
                i = end;
                continue;
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn redact_bearer_tokens(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    if !lower.contains("bearer ") {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if lower[i..].starts_with("bearer ") {
            out.push_str(&input[i..i + 7]);
            let mut end = i + 7;
            while end < bytes.len() && is_token_byte(bytes[end]) {
                end += 1;
            }
            if end > i + 7 {
                out.push_str("[REDACTED]");
                i = end;
                continue;
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn redact_kv_secret(input: &str, key_eq: &str) -> String {
    let lower = input.to_ascii_lowercase();
    if !lower.contains(key_eq) {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if lower[i..].starts_with(key_eq) {
            out.push_str(&input[i..i + key_eq.len()]);
            let mut end = i + key_eq.len();
            while end < bytes.len()
                && !matches!(bytes[end], b' ' | b'\t' | b'\r' | b'\n' | b',' | b';' | b'"' | b'\'' | b'}' | b'&')
            {
                end += 1;
            }
            if end > i + key_eq.len() {
                out.push_str("[REDACTED]");
                i = end;
                continue;
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Replaces the current OS user's home directory path prefix with `~` for safe sharing in
/// debug bundles and redacted status outputs.
#[must_use]
pub fn redact_home_paths(input: &str) -> String {
    let mut out = input.to_string();
    for env_key in ["HOME", "USERPROFILE"] {
        if let Ok(home) = std::env::var(env_key) {
            let trimmed = home.trim().trim_end_matches(['/', '\\']);
            if trimmed.len() >= 3 {
                out = out.replace(trimmed, "~");
                let escaped = trimmed.replace('\\', "\\\\");
                if escaped != trimmed {
                    out = out.replace(&escaped, "~");
                }
            }
        }
    }
    out
}

/// Metadata stored inside `<profile>/pinex.lock` while a desktop tray host owns that profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileLockMetadata {
    pub pid: u32,
    pub version: String,
    pub started_at_ms: u64,
    pub active_pins: usize,
    pub settings_webview_open: bool,
    pub recording: bool,
}

/// RAII profile-scoped single-instance lock for the desktop tray host.
///
/// Headless CLI and MCP subcommands NEVER acquire this lock so agents can inspect and operate
/// profiles alongside a running GUI host, while two GUI hosts in different `--profile` folders
/// remain completely isolated.
pub struct ProfileInstanceLock {
    lock_path: PathBuf,
    pid: u32,
}

impl ProfileInstanceLock {
    /// Attempts to acquire the profile-scoped desktop lock.
    /// Returns `Ok(Some(lock))` if acquired, or `Ok(None)` if another live Pinex host already owns
    /// this exact profile.
    pub fn try_acquire(profile_dir: &Path) -> io::Result<Option<Self>> {
        fs::create_dir_all(profile_dir)?;
        let lock_path = instance_lock_path_in(profile_dir);
        if let Some(existing) = inspect_profile_instance(profile_dir)
            && existing.pid != std::process::id()
        {
            return Ok(None);
        }

        let pid = std::process::id();
        let meta = ProfileLockMetadata {
            pid,
            version: env!("CARGO_PKG_VERSION").to_string(),
            started_at_ms: now_epoch_ms(),
            active_pins: 0,
            settings_webview_open: false,
            recording: false,
        };
        let bytes = serde_json::to_vec_pretty(&meta)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        atomic_write_bytes(&lock_path, &bytes)
            .map_err(|err| io::Error::other(err.to_string()))?;

        Ok(Some(Self { lock_path, pid }))
    }

    /// Updates live window/tray/pin telemetry recorded in `<profile>/pinex.lock`.
    pub fn update_runtime_state(
        &self,
        active_pins: usize,
        settings_webview_open: bool,
        recording: bool,
    ) {
        let meta = ProfileLockMetadata {
            pid: self.pid,
            version: env!("CARGO_PKG_VERSION").to_string(),
            started_at_ms: now_epoch_ms(),
            active_pins,
            settings_webview_open,
            recording,
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&meta) {
            let _ = atomic_write_bytes(&self.lock_path, &bytes);
        }
    }
}

impl Drop for ProfileInstanceLock {
    fn drop(&mut self) {
        if let Ok(raw) = fs::read_to_string(&self.lock_path)
            && let Ok(meta) = serde_json::from_str::<ProfileLockMetadata>(&raw)
            && meta.pid == self.pid
        {
            let _ = fs::remove_file(&self.lock_path);
        }
    }
}

/// Inspects `<profile>/pinex.lock` and returns its metadata ONLY if the owning PID is still alive.
#[must_use]
pub fn inspect_profile_instance(profile_dir: &Path) -> Option<ProfileLockMetadata> {
    let lock_path = instance_lock_path_in(profile_dir);
    let raw = fs::read_to_string(&lock_path).ok()?;
    let meta: ProfileLockMetadata = serde_json::from_str(&raw).ok()?;
    if is_pid_alive(meta.pid) {
        Some(meta)
    } else {
        None
    }
}

/// Checks whether an OS process with `pid` is currently alive.
#[must_use]
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }

    #[cfg(target_os = "macos")]
    {
        // SAFETY: `kill(pid, 0)` probes process existence without delivering any signal.
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        if rc == 0 {
            return true;
        }
        io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }

    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        const STILL_ACTIVE: u32 = 259;
        // SAFETY: Opens a query-only handle to check process exit status and immediately closes it.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return false;
        }
        let mut exit_code: u32 = 0;
        // SAFETY: `handle` is valid and `exit_code` is a writable u32.
        let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
        // SAFETY: Closes handle once.
        unsafe {
            let _ = CloseHandle(handle);
        }
        ok != 0 && exit_code == STILL_ACTIVE
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_tokens_and_private_keys() {
        let fake_gh = format!("{}_{}", "ghp", "1234567890abcdefghij1234");
        let pem_begin = format!("{} {} {}", "-----BEGIN", "RSA", "PRIVATE KEY-----");
        let pem_end = format!("{} {} {}", "-----END", "RSA", "PRIVATE KEY-----");
        let raw = format!(
            "auth=Bearer secret_jwt_token_123456 key={fake_gh} password=hunter2 {pem_begin}\nabc\n{pem_end}"
        );
        let clean = redact_sensitive_text(&raw);
        assert!(!clean.contains("secret_jwt_token_123456"), "{clean}");
        assert!(!clean.contains(&fake_gh), "{clean}");
        assert!(!clean.contains("hunter2"), "{clean}");
        assert!(!clean.contains(&pem_begin), "{clean}");
        assert!(clean.contains("[REDACTED]"), "{clean}");
        assert!(clean.contains("[REDACTED_PRIVATE_KEY]"), "{clean}");
    }

    #[test]
    fn profile_instance_lock_acquires_inspects_and_releases_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(inspect_profile_instance(dir.path()).is_none());

        let lock = ProfileInstanceLock::try_acquire(dir.path())
            .expect("acquire lock")
            .expect("lock available");
        lock.update_runtime_state(2, true, false);

        let inspected = inspect_profile_instance(dir.path()).expect("active lock visible");
        assert_eq!(inspected.pid, std::process::id());
        assert_eq!(inspected.active_pins, 2);
        assert!(inspected.settings_webview_open);
        assert!(!inspected.recording);

        drop(lock);
        assert!(inspect_profile_instance(dir.path()).is_none());
    }

    #[test]
    fn prune_old_logs_keeps_recent_and_non_log_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let recent = dir.path().join("app.jsonl.2099-01-01");
        let unrelated = dir.path().join("notes.txt");
        fs::write(&recent, b"{}\n").expect("write recent");
        fs::write(&unrelated, b"keep").expect("write unrelated");

        let removed = prune_old_logs(dir.path(), 14);
        assert_eq!(removed, 0);
        assert!(recent.exists());
        assert!(unrelated.exists());
    }
}
