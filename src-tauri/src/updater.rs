//! Cross-platform (macOS + Windows) in-app auto-updater manager.
//!
//! Executes strictly inside the lightweight tray host process so ephemeral `--worker settings`
//! and `--worker tray` WebViews query and trigger updates over stdio JSON-RPC with zero
//! persistent WebView or TLS overhead when idle.
//!
//! Install strategy by platform and layout (unified GitHub Releases API + `SHA256SUMS.txt`):
//! - macOS `.app`: downloads `Pinex_{ver}_aarch64.app.tar.gz`, verifies `SHA256SUMS.txt`,
//!   safe archive paths, and `codesign --verify --deep --strict`, then atomically swaps
//!   `Pinex.app` with automatic rollback and relaunch.
//! - Windows Portable Mode (`portable.json` next to `pinex.exe`): downloads
//!   `pinex-v{ver}-x86_64-windows-portable.zip`, verifies `SHA256SUMS.txt`, safe ZIP extraction,
//!   and PE64 header, then swaps via detached `--worker apply-update` while preserving
//!   `portable.json` and `./pinex-data/` untouched.
//! - Windows NSIS standard install: downloads `Pinex_{ver}_x64-setup.exe`, verifies
//!   `SHA256SUMS.txt` and PE header, then launches the silent installer (`/S`).

use std::cmp::Ordering as CmpOrdering;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use pinex_core::config::atomic_write_bytes;
use reqwest::redirect::Policy as RedirectPolicy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::AppHandle;
use uuid::Uuid;

use crate::autostart;
use crate::native_bridge;
use crate::state::HostState;
use crate::tray;

/// Canonical GitHub Releases URL for manual downloads and fallback guidance.
pub const RELEASES_PAGE_URL: &str = "https://github.com/Nexusyyan/pinex/releases";

/// Canonical public GitHub Releases API endpoint for latest release discovery.
pub const GITHUB_LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/Nexusyyan/pinex/releases/latest";

/// Canonical GitHub Release asset download prefix for Portable Mode updates.
pub const RELEASES_DOWNLOAD_BASE_URL: &str = "https://github.com/Nexusyyan/pinex/releases/download";

/// Filename of the post-update apply outcome JSON written under `data_dir`.
pub const UPDATE_APPLY_RESULT_FILENAME: &str = "last-update-result.json";

/// Ordered outbound HTTP proxy fallback channel for update checks and downloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyChannel {
    /// Respect OS system proxy and `HTTPS_PROXY` / `ALL_PROXY` / `HTTP_PROXY` env vars.
    SystemProxy,
    /// Direct connection bypassing proxies (`no_proxy`) when a local proxy fails or is stale.
    Direct,
}

impl ProxyChannel {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SystemProxy => "system_proxy",
            Self::Direct => "direct",
        }
    }
}

/// Canonical ordered proxy fallback chain (`system_proxy` -> `direct`).
pub const OUTBOUND_PROXY_CHAIN: [ProxyChannel; 2] =
    [ProxyChannel::SystemProxy, ProxyChannel::Direct];

/// Classification of updater failures to cleanly separate `404` (`no_release_yet`) from errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdaterErrorKind {
    NoReleaseYet,
    Cancelled,
    NetworkOrProxy,
    Other,
}

/// Classifies an updater error message or HTTP status into [`UpdaterErrorKind`].
#[must_use]
pub fn classify_updater_error(raw: &str) -> UpdaterErrorKind {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("404")
        || lower.contains("not found")
        || lower.contains("valid release json")
        || lower.contains("no_release_yet")
    {
        UpdaterErrorKind::NoReleaseYet
    } else if lower.contains("cancelled") || lower.contains("canceled") {
        UpdaterErrorKind::Cancelled
    } else if lower.contains("proxy")
        || lower.contains("dns")
        || lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("connect")
        || lower.contains("network")
        || lower.contains("sending request")
        || lower.contains("hyper")
        || lower.contains("tls")
        || lower.contains("reset")
    {
        UpdaterErrorKind::NetworkOrProxy
    } else {
        UpdaterErrorKind::Other
    }
}

/// Result of querying the public GitHub Releases API for the latest published release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubReleaseCheckResult {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub no_release_yet: bool,
    pub channel_used: String,
    pub release_notes: Option<String>,
    pub published_at: Option<String>,
}

/// Maximum accepted `SHA256SUMS.txt` manifest size (256 KiB).
const MAX_CHECKSUMS_BYTES: usize = 256 * 1024;

/// Maximum accepted portable ZIP download size (128 MiB).
const MAX_PORTABLE_ZIP_BYTES: u64 = 128 * 1024 * 1024;

/// Maximum accepted extracted `pinex.exe` size (128 MiB).
const MAX_EXTRACTED_EXE_BYTES: u64 = 128 * 1024 * 1024;

/// Maximum archive entry count accepted inside a portable ZIP (anti zip-bomb).
const MAX_PORTABLE_ZIP_ENTRIES: usize = 64;

/// Minimum plausible size for a production Windows `pinex.exe` binary (512 KiB).
const MIN_PRODUCTION_PE_BYTES: u64 = 512 * 1024;

/// Windows PE COFF machine code for x86_64 (`IMAGE_FILE_MACHINE_AMD64`).
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;

/// Windows PE COFF machine code for x86 (`IMAGE_FILE_MACHINE_I386`, used by NSIS stubs).
const IMAGE_FILE_MACHINE_I386: u16 = 0x014c;

const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const MANIFEST_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_REQUEST_TIMEOUT: Duration = Duration::from_secs(240);
const PROGRESS_THROTTLE: Duration = Duration::from_millis(80);
const PARENT_EXIT_WAIT_TIMEOUT: Duration = Duration::from_secs(15);
const SWAP_MAX_ATTEMPTS: usize = 30;
const SWAP_RETRY_DELAY: Duration = Duration::from_millis(200);
const STALE_TEMP_AGE: Duration = Duration::from_secs(120);

const ALLOWED_GITHUB_HOSTS: &[&str] = &[
    "github.com",
    "api.github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "uploads.github.com",
];

/// Lifecycle phase of the cross-platform auto-updater.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Installing,
    Error,
}

/// Serializable update status snapshot exposed to Settings and Tray UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateStatusDto {
    pub phase: UpdatePhase,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub release_notes: Option<String>,
    pub published_at: Option<String>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub error: Option<String>,
    pub checked_at_ms: Option<u64>,
    pub can_install_in_app: bool,
    #[serde(default)]
    pub no_release_yet: bool,
    #[serde(default)]
    pub install_block_reason: Option<String>,
    #[serde(default)]
    pub last_apply_result: Option<UpdateApplyResult>,
}

impl UpdateStatusDto {
    /// Creates an idle status snapshot for the running binary version and install mode.
    #[must_use]
    pub fn idle(current_version: impl Into<String>, can_install_in_app: bool) -> Self {
        Self::idle_with_reason(current_version, can_install_in_app, None)
    }

    /// Creates an idle status snapshot with an optional in-app install block reason.
    #[must_use]
    pub fn idle_with_reason(
        current_version: impl Into<String>,
        can_install_in_app: bool,
        install_block_reason: Option<String>,
    ) -> Self {
        Self {
            phase: UpdatePhase::Idle,
            current_version: current_version.into(),
            latest_version: None,
            release_notes: None,
            published_at: None,
            downloaded_bytes: 0,
            total_bytes: None,
            error: None,
            checked_at_ms: None,
            can_install_in_app,
            no_release_yet: false,
            install_block_reason,
            last_apply_result: None,
        }
    }
}

/// Parsed semantic version `(major, minor, patch, optional_prerelease)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Option<String>,
}

/// Persisted plan passed to `--worker apply-update --plan <path>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableUpdatePlan {
    pub parent_pid: u32,
    pub target_exe: PathBuf,
    pub staged_exe: PathBuf,
    pub expected_exe_sha256: String,
    pub staging_dir: PathBuf,
    pub from_version: String,
    pub to_version: String,
    pub result_path: PathBuf,
    pub min_pe_bytes: u64,
    pub relaunch_target: bool,
}

/// Structured result written by `--worker apply-update` after attempting binary replacement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateApplyResult {
    pub success: bool,
    pub from_version: String,
    pub to_version: String,
    pub error: Option<String>,
    pub applied_at_ms: u64,
}

/// Verified portable binary staged on disk, ready for detached helper swap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedPortableUpdate {
    pub version: String,
    pub tag: String,
    pub staging_dir: PathBuf,
    pub staged_exe: PathBuf,
    pub exe_sha256: String,
}

/// Cached metadata for a newer GitHub Release awaiting user-triggered installation.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingRelease {
    version: String,
}

/// Thread-safe host updater coordinator caching the verified pending release handle.
pub struct UpdaterManager {
    status: Mutex<UpdateStatusDto>,
    pending: tokio::sync::Mutex<Option<PendingRelease>>,
    portable_mode: bool,
    busy: AtomicBool,
    cancel_requested: Arc<AtomicBool>,
    active_install_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
}

impl UpdaterManager {
    /// Initializes an idle updater manager for the running executable and storage mode.
    #[must_use]
    pub fn new(current_version: impl Into<String>, portable_mode: bool) -> Self {
        let exe = std::env::current_exe().ok();
        Self::new_for_exe(current_version, portable_mode, exe.as_deref())
    }

    /// Initializes an idle updater manager using an explicit executable path (testable).
    ///
    /// - On Windows Portable Mode (`portable.json` next to `pinex.exe`), in-app updates remain
    ///   enabled whenever the executable lives outside a local Cargo `target/` build directory.
    /// - On macOS, detects Gatekeeper `/AppTranslocation/` and read-only bundle parents (such as
    ///   launching directly from a mounted DMG) and disables in-app replacement with guidance.
    #[must_use]
    pub fn new_for_exe(
        current_version: impl Into<String>,
        portable_mode: bool,
        exe_path: Option<&Path>,
    ) -> Self {
        let (can_install_in_app, install_block_reason) = if portable_mode {
            if cfg!(target_os = "windows")
                && exe_path.is_some_and(can_self_install_portable_exe)
            {
                (true, None)
            } else {
                (
                    false,
                    Some("portable_manual_download: Download the latest portable archive from GitHub Releases".to_string()),
                )
            }
        } else if cfg!(target_os = "macos")
            && let Some(exe) = exe_path
        {
            preflight_macos_install_capability(exe)
        } else {
            (true, None)
        };
        Self {
            status: Mutex::new(UpdateStatusDto::idle_with_reason(
                current_version,
                can_install_in_app,
                install_block_reason,
            )),
            pending: tokio::sync::Mutex::new(None),
            portable_mode,
            busy: AtomicBool::new(false),
            cancel_requested: Arc::new(AtomicBool::new(false)),
            active_install_task: Mutex::new(None),
        }
    }

    /// Returns a clone of the cooperative download cancellation flag.
    #[must_use]
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel_requested)
    }

    /// Returns `true` when updates should execute via the Windows Portable in-place swap flow.
    #[must_use]
    pub fn should_use_portable_windows_installer(&self) -> bool {
        cfg!(target_os = "windows") && self.portable_mode
    }

    /// Returns a cloned snapshot of the current update status.
    #[must_use]
    pub fn snapshot(&self) -> UpdateStatusDto {
        self.status
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_else(|_| UpdateStatusDto::idle(env!("CARGO_PKG_VERSION"), true))
    }

    /// Returns the newly discovered version string when an update is available.
    #[must_use]
    pub fn available_version(&self) -> Option<String> {
        let snap = self.snapshot();
        if snap.phase == UpdatePhase::Available {
            snap.latest_version
        } else {
            None
        }
    }

    /// Records the consumed startup `last-update-result.json` onto the status snapshot.
    pub fn set_last_apply_result(&self, result: UpdateApplyResult) {
        self.update_status(|st| {
            st.last_apply_result = Some(result);
        });
    }

    fn update_status(&self, f: impl FnOnce(&mut UpdateStatusDto)) -> UpdateStatusDto {
        match self.status.lock() {
            Ok(mut guard) => {
                f(&mut guard);
                guard.clone()
            }
            Err(_) => UpdateStatusDto::idle(env!("CARGO_PKG_VERSION"), true),
        }
    }
}

/// Returns `true` when `exe_path` resides under a macOS Gatekeeper App Translocation path.
#[must_use]
pub fn is_macos_translocated_path(exe_path: &Path) -> bool {
    let lower = exe_path.to_string_lossy().to_ascii_lowercase();
    lower.contains("/apptranslocation/")
        || (lower.contains("/private/var/folders/") && lower.contains("apptranslocation"))
}

/// Resolves the enclosing `<App>.app` bundle root when `exe_path` points inside
/// `<App>.app/Contents/MacOS/<binary>`.
#[must_use]
pub fn resolve_macos_app_bundle_root(exe_path: &Path) -> Option<PathBuf> {
    let mut cur = exe_path;
    while let Some(parent) = cur.parent() {
        if parent
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        {
            return Some(parent.to_path_buf());
        }
        cur = parent;
    }
    None
}

/// Preflight check for macOS in-app `.app` replacement: blocks Gatekeeper App Translocation
/// and read-only bundle parent locations (such as a mounted `.dmg` under `/Volumes/`).
#[must_use]
pub fn preflight_macos_install_capability(exe_path: &Path) -> (bool, Option<String>) {
    if is_macos_translocated_path(exe_path) {
        return (
            false,
            Some(
                "app_translocation: Move Pinex.app to /Applications to enable one-click in-app updates"
                    .to_string(),
            ),
        );
    }
    if let Some(bundle_root) = resolve_macos_app_bundle_root(exe_path) {
        let lower_bundle = bundle_root.to_string_lossy().to_ascii_lowercase();
        if lower_bundle.starts_with("/volumes/") {
            return (
                false,
                Some(
                    "read_only_volume: Move Pinex.app to /Applications to enable one-click in-app updates"
                        .to_string(),
                ),
            );
        }
        if let Some(parent) = bundle_root.parent()
            && parent.exists()
            && verify_dir_writable(parent).is_err()
        {
            return (
                false,
                Some(format!(
                    "read_only_parent: '{}' is not writable; move Pinex.app to a writable /Applications folder",
                    parent.display()
                )),
            );
        }
    }
    (true, None)
}

/// Consumes `<data_dir>/last-update-result.json` once on startup, deleting the receipt file
/// after reading so the notification is surfaced at most once.
pub fn consume_last_update_result(data_dir: &Path) -> Option<UpdateApplyResult> {
    let path = data_dir.join(UPDATE_APPLY_RESULT_FILENAME);
    if !path.is_file() {
        return None;
    }
    let raw = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed reading last-update-result.json"
            );
            return None;
        }
    };
    let parsed = match serde_json::from_str::<UpdateApplyResult>(&raw) {
        Ok(res) => Some(res),
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "ignoring malformed last-update-result.json"
            );
            None
        }
    };
    if let Err(err) = fs::remove_file(&path) {
        tracing::warn!(
            path = %path.display(),
            error = %err,
            "failed removing consumed last-update-result.json"
        );
    }
    parsed
}

/// Consumes `last-update-result.json` on startup, stores it on [`UpdaterManager`], and displays
/// a bilingual native feedback toast confirming update success or reporting rollback failure.
pub fn consume_and_notify_last_update_result(app: &AppHandle, state: &Arc<HostState>) {
    let Some(result) = consume_last_update_result(&state.data_dir) else {
        return;
    };
    if result.success {
        tracing::info!(
            from = %result.from_version,
            to = %result.to_version,
            "in-app update applied successfully on previous launch"
        );
    } else {
        let err_msg = result
            .error
            .clone()
            .unwrap_or_else(|| "update rolled back to previous version".to_string());
        tracing::warn!(
            from = %result.from_version,
            to = %result.to_version,
            error = %err_msg,
            "in-app update failed and rolled back"
        );
        state.record_last_error(format!("Update failed: {err_msg}"));
    }
    state.updater.set_last_apply_result(result.clone());
    native_bridge::notify_update_apply_result(app, state, &result);
}

/// Parses a `vX.Y.Z` or `X.Y.Z[-prerelease]` version string.
#[must_use]
pub fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return None;
    }
    let without_build = trimmed.split('+').next()?.trim();
    let (core, prerelease) = match without_build.split_once('-') {
        Some((c, pre)) => {
            let clean_pre = pre.trim();
            if clean_pre.is_empty()
                || !clean_pre
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
            {
                return None;
            }
            (c.trim(), Some(clean_pre.to_string()))
        }
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer {
        major,
        minor,
        patch,
        prerelease,
    })
}

/// Returns `true` when `candidate` is strictly newer than `current` under SemVer ordering.
#[must_use]
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let (Some(cur), Some(cand)) = (parse_semver(current), parse_semver(candidate)) else {
        return false;
    };
    let core_ord = (cand.major, cand.minor, cand.patch).cmp(&(cur.major, cur.minor, cur.patch));
    if core_ord != CmpOrdering::Equal {
        return core_ord == CmpOrdering::Greater;
    }
    match (&cur.prerelease, &cand.prerelease) {
        (Some(_), None) => true,
        (None, Some(_)) | (None, None) => false,
        (Some(cur_pre), Some(cand_pre)) => cand_pre > cur_pre,
    }
}

/// Returns the normalized version core + prerelease (without leading `v`) when valid SemVer.
#[must_use]
pub fn normalize_semver_string(raw: &str) -> Option<String> {
    let parsed = parse_semver(raw)?;
    match parsed.prerelease {
        Some(pre) => Some(format!(
            "{}.{}.{}-{pre}",
            parsed.major, parsed.minor, parsed.patch
        )),
        None => Some(format!("{}.{}.{}", parsed.major, parsed.minor, parsed.patch)),
    }
}

/// Returns the expected Windows x64 Portable ZIP filename matching `.github/workflows/release.yml`.
#[must_use]
pub fn portable_windows_asset_name(version: &str) -> Option<String> {
    let clean = normalize_semver_string(version)?;
    Some(format!("pinex-v{clean}-x86_64-windows-portable.zip"))
}

/// Returns the expected macOS Apple Silicon app tarball filename matching `.github/workflows/release.yml`.
#[must_use]
pub fn macos_app_tarball_asset_name(version: &str) -> Option<String> {
    let clean = normalize_semver_string(version)?;
    Some(format!("Pinex_{clean}_aarch64.app.tar.gz"))
}

/// Returns the expected Windows x64 NSIS setup installer filename matching `.github/workflows/release.yml`.
#[must_use]
pub fn windows_nsis_asset_name(version: &str) -> Option<String> {
    let clean = normalize_semver_string(version)?;
    Some(format!("Pinex_{clean}_x64-setup.exe"))
}

/// Returns `true` when `exe_path` points inside a local Cargo `target/` directory.
#[must_use]
pub fn is_cargo_target_path(exe_path: &Path) -> bool {
    let lower = exe_path.to_string_lossy().to_ascii_lowercase();
    lower.contains("/target/debug/")
        || lower.contains("/target/release/")
        || lower.contains("\\target\\debug\\")
        || lower.contains("\\target\\release\\")
}

/// Returns `true` when `exe_path` is a safe standalone Windows executable eligible for in-place
/// portable self-replacement.
#[must_use]
pub fn can_self_install_portable_exe(exe_path: &Path) -> bool {
    !is_cargo_target_path(exe_path)
        && exe_path.parent().is_some()
        && exe_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

/// Validates that an update download URL uses HTTPS on an allowlisted GitHub host (or loopback
/// HTTP strictly when `allow_loopback` is enabled in unit tests).
pub fn validate_update_url(raw: &str, allow_loopback: bool) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw.trim()).map_err(|err| format!("invalid update URL: {err}"))?;
    let host = url
        .host_str()
        .ok_or_else(|| "update URL is missing a host".to_string())?
        .to_ascii_lowercase();

    if allow_loopback
        && matches!(url.scheme(), "http" | "https")
        && matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1")
    {
        return Ok(url);
    }

    if url.scheme() != "https" {
        return Err("update URL must use HTTPS".to_string());
    }
    let allowed = ALLOWED_GITHUB_HOSTS.contains(&host.as_str())
        || host.ends_with(".githubusercontent.com");
    if !allowed {
        return Err(format!("update URL host '{host}' is not allowlisted"));
    }
    Ok(url)
}

/// Parses a `SHA256SUMS.txt` manifest and returns the lowercase 64-hex SHA-256 for `filename`.
#[must_use]
pub fn parse_sha256sums(contents: &str, filename: &str) -> Option<String> {
    for raw_line in contents.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let digest = parts.next()?;
        let rest = parts.next()?;
        let candidate_name = rest.trim_start_matches('*').trim_start_matches("./");
        if candidate_name == filename
            && digest.len() == 64
            && digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(digest.to_ascii_lowercase());
        }
    }
    None
}

/// Computes the lowercase hex SHA-256 digest of a file on disk.
pub fn compute_file_sha256(path: &Path) -> Result<String, String> {
    let mut file = File::open(path)
        .map_err(|err| format!("failed to open '{}' for hashing: {err}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|err| format!("failed to read '{}' for hashing: {err}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

/// Validates that `exe_path` is a plausible x86_64 Windows PE executable (`MZ` + `PE\0\0` +
/// `IMAGE_FILE_MACHINE_AMD64` and at least `min_bytes` long).
pub fn verify_windows_pe_executable(exe_path: &Path, min_bytes: u64) -> Result<(), String> {
    verify_windows_pe_with_machines(exe_path, min_bytes, &[IMAGE_FILE_MACHINE_AMD64])
}

/// Validates that `exe_path` is a plausible Windows installer PE (`I386` NSIS stub or `AMD64`).
pub fn verify_windows_pe_installer(exe_path: &Path, min_bytes: u64) -> Result<(), String> {
    verify_windows_pe_with_machines(
        exe_path,
        min_bytes,
        &[IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_I386],
    )
}

fn verify_windows_pe_with_machines(
    exe_path: &Path,
    min_bytes: u64,
    allowed_machines: &[u16],
) -> Result<(), String> {
    let meta = fs::metadata(exe_path)
        .map_err(|err| format!("failed to stat '{}': {err}", exe_path.display()))?;
    let file_len = meta.len();
    if file_len < min_bytes {
        return Err(format!(
            "staged executable is unexpectedly small ({file_len} bytes < {min_bytes} bytes)"
        ));
    }

    let mut file = File::open(exe_path)
        .map_err(|err| format!("failed to open '{}': {err}", exe_path.display()))?;
    let mut dos = [0u8; 0x40];
    file.read_exact(&mut dos)
        .map_err(|err| format!("failed to read DOS header: {err}"))?;
    if &dos[0..2] != b"MZ" {
        return Err("staged executable failed DOS MZ magic check".to_string());
    }
    let e_lfanew = u64::from(u32::from_le_bytes([dos[0x3c], dos[0x3d], dos[0x3e], dos[0x3f]]));
    if e_lfanew < 0x40 || e_lfanew.saturating_add(24) > file_len {
        return Err(format!("invalid PE header offset e_lfanew={e_lfanew}"));
    }

    file.seek(SeekFrom::Start(e_lfanew))
        .map_err(|err| format!("failed to seek to PE header: {err}"))?;
    let mut pe = [0u8; 6];
    file.read_exact(&mut pe)
        .map_err(|err| format!("failed to read PE signature: {err}"))?;
    if &pe[0..4] != b"PE\0\0" {
        return Err("staged executable failed PE\\0\\0 signature check".to_string());
    }
    let machine = u16::from_le_bytes([pe[4], pe[5]]);
    if !allowed_machines.contains(&machine) {
        return Err(format!(
            "unexpected PE architecture 0x{machine:04x} (allowed: {allowed_machines:x?})"
        ));
    }
    Ok(())
}

/// Validates a `tar -tzf` entry listing to block path traversal, absolute paths, and drives.
pub fn validate_tar_listing_safe(listing: &str) -> Result<(), String> {
    let mut count = 0usize;
    for raw_line in listing.lines() {
        let entry = raw_line.trim();
        if entry.is_empty() {
            continue;
        }
        count += 1;
        if count > 4096 {
            return Err("tar archive exceeds maximum entry count (4096)".to_string());
        }
        let cleaned = entry.strip_prefix("./").unwrap_or(entry);
        if cleaned.is_empty() {
            continue;
        }
        let trimmed = cleaned.trim_end_matches('/');
        if trimmed.is_empty() {
            continue;
        }
        let _ = validate_safe_zip_entry_name(trimmed)?;
    }
    if count == 0 {
        return Err("tar archive is empty".to_string());
    }
    Ok(())
}

/// Validates a ZIP entry path against zip-slip traversal, rooted paths, and Windows drive prefixes.
fn validate_safe_zip_entry_name(raw_name: &str) -> Result<PathBuf, String> {
    if raw_name.is_empty()
        || raw_name.starts_with('/')
        || raw_name.starts_with('\\')
        || raw_name.contains(':')
    {
        return Err(format!("unsafe archive entry path '{raw_name}'"));
    }
    let normalized = raw_name.replace('\\', "/");
    let path = Path::new(&normalized);
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("path traversal rejected in archive entry '{raw_name}'"));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(format!("empty archive entry path '{raw_name}'"));
    }
    Ok(clean)
}

/// Safely extracts ONLY root-level `pinex.exe` from a portable ZIP archive into `dest_exe`,
/// rejecting path traversal or oversized archives and never touching `portable.json` or user data.
///
/// Returns the lowercase hex SHA-256 digest of the extracted executable.
pub fn extract_portable_exe_from_zip(zip_path: &Path, dest_exe: &Path) -> Result<String, String> {
    let file = File::open(zip_path)
        .map_err(|err| format!("failed to open portable archive '{}': {err}", zip_path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|err| format!("invalid portable ZIP archive: {err}"))?;

    if archive.len() > MAX_PORTABLE_ZIP_ENTRIES {
        return Err(format!(
            "portable archive has too many entries ({} > {MAX_PORTABLE_ZIP_ENTRIES})",
            archive.len()
        ));
    }

    let mut exe_index: Option<usize> = None;
    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|err| format!("failed to inspect archive entry {idx}: {err}"))?;
        let raw_name = entry
            .name()
            .map_err(|err| format!("invalid archive entry name at {idx}: {err}"))?
            .into_owned();
        if entry.is_dir() {
            let trimmed = raw_name.trim_end_matches(['/', '\\']);
            if !trimmed.is_empty() {
                let _ = validate_safe_zip_entry_name(trimmed)?;
            }
            continue;
        }
        let clean = validate_safe_zip_entry_name(&raw_name)?;
        if entry.enclosed_name().is_none() {
            return Err(format!("archive entry failed containment check: '{raw_name}'"));
        }
        if clean.components().count() == 1
            && clean
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("pinex.exe"))
        {
            if entry.size() > MAX_EXTRACTED_EXE_BYTES {
                return Err(format!(
                    "pinex.exe inside archive exceeds size cap ({} > {MAX_EXTRACTED_EXE_BYTES})",
                    entry.size()
                ));
            }
            exe_index = Some(idx);
        }
    }

    let target_idx = exe_index
        .ok_or_else(|| "portable archive did not contain root-level pinex.exe".to_string())?;
    let entry = archive
        .by_index(target_idx)
        .map_err(|err| format!("failed to open pinex.exe inside archive: {err}"))?;

    if let Some(parent) = dest_exe.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create staging directory: {err}"))?;
    }

    let mut out = File::create(dest_exe)
        .map_err(|err| format!("failed to create '{}': {err}", dest_exe.display()))?;
    let mut reader = entry.take(MAX_EXTRACTED_EXE_BYTES + 1);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total_written = 0u64;

    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|err| format!("failed to decompress pinex.exe: {err}"))?;
        if n == 0 {
            break;
        }
        total_written = total_written.saturating_add(n as u64);
        if total_written > MAX_EXTRACTED_EXE_BYTES {
            drop(out);
            let _ = fs::remove_file(dest_exe);
            return Err("extracted pinex.exe exceeded maximum allowed size".to_string());
        }
        out.write_all(&buf[..n])
            .map_err(|err| format!("failed to write staged pinex.exe: {err}"))?;
        hasher.update(&buf[..n]);
    }
    out.sync_all()
        .map_err(|err| format!("failed to flush staged pinex.exe: {err}"))?;

    Ok(hex_lower(&hasher.finalize()))
}

/// Probes whether `dir` is writable via an actual temp-file create/delete probe.
pub fn verify_dir_writable(dir: &Path) -> Result<(), String> {
    let probe = dir.join(format!(
        ".pinex-write-probe-{}-{}.tmp",
        std::process::id(),
        Uuid::new_v4().simple()
    ));
    match fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(err) => Err(format!(
            "install directory '{}' is not writable: {err}",
            dir.display()
        )),
    }
}

/// Returns the sibling `.bak` path used during atomic executable replacement.
#[must_use]
pub fn portable_backup_exe_path(target_exe: &Path) -> PathBuf {
    let mut os = target_exe.as_os_str().to_os_string();
    os.push(".bak");
    PathBuf::from(os)
}

/// Returns the sibling `.new` path used on the same NTFS volume before atomic rename.
#[must_use]
pub fn portable_new_exe_path(target_exe: &Path) -> PathBuf {
    let mut os = target_exe.as_os_str().to_os_string();
    os.push(".new");
    PathBuf::from(os)
}

/// Atomically swaps `staged_exe` into `target_exe` with backup + automatic rollback on failure.
pub fn apply_portable_exe_swap(
    target_exe: &Path,
    staged_exe: &Path,
    expected_exe_sha256: &str,
    min_pe_bytes: u64,
    max_rename_attempts: usize,
    retry_delay: Duration,
) -> Result<(), String> {
    apply_portable_exe_swap_with(
        target_exe,
        staged_exe,
        expected_exe_sha256,
        min_pe_bytes,
        max_rename_attempts,
        retry_delay,
        |src, dst| fs::rename(src, dst),
    )
}

fn apply_portable_exe_swap_with<F>(
    target_exe: &Path,
    staged_exe: &Path,
    expected_exe_sha256: &str,
    min_pe_bytes: u64,
    max_rename_attempts: usize,
    retry_delay: Duration,
    promote_new: F,
) -> Result<(), String>
where
    F: FnOnce(&Path, &Path) -> std::io::Result<()>,
{
    verify_windows_pe_executable(staged_exe, min_pe_bytes)?;
    let actual_sha = compute_file_sha256(staged_exe)?;
    if !actual_sha.eq_ignore_ascii_case(expected_exe_sha256) {
        return Err(format!(
            "staged executable SHA-256 mismatch (expected {expected_exe_sha256}, got {actual_sha})"
        ));
    }

    let local_new = portable_new_exe_path(target_exe);
    let backup_exe = portable_backup_exe_path(target_exe);

    let _ = fs::remove_file(&local_new);
    fs::copy(staged_exe, &local_new).map_err(|err| {
        format!(
            "failed to stage new binary next to '{}': {err}",
            target_exe.display()
        )
    })?;
    let _ = fs::remove_file(&backup_exe);

    // Retry briefly to absorb short Windows Defender / Explorer locks right after parent exit.
    let attempts = max_rename_attempts.max(1);
    let mut moved_old = false;
    let mut last_err = String::new();
    for attempt in 0..attempts {
        match fs::rename(target_exe, &backup_exe) {
            Ok(()) => {
                moved_old = true;
                break;
            }
            Err(err) => {
                last_err = err.to_string();
                if attempt + 1 < attempts {
                    thread::sleep(retry_delay);
                }
            }
        }
    }
    if !moved_old {
        let _ = fs::remove_file(&local_new);
        return Err(format!(
            "failed to move current executable to backup after {attempts} attempts: {last_err}"
        ));
    }

    if let Err(err) = promote_new(&local_new, target_exe) {
        let rollback_res = fs::rename(&backup_exe, target_exe);
        let _ = fs::remove_file(&local_new);
        return match rollback_res {
            Ok(()) => Err(format!(
                "failed to promote updated executable ({err}); rolled back to previous version"
            )),
            Err(rb_err) => Err(format!(
                "failed to promote updated executable ({err}); rollback also failed ({rb_err})"
            )),
        };
    }

    // Best-effort cleanup of `.bak`; if still transiently locked, next startup sweeps it.
    let _ = fs::remove_file(&backup_exe);
    Ok(())
}

/// Removes leftover `.bak`/`.new` files next to the running binary and stale `pinex-update-*`
/// temporary staging directories from previous completed updates.
pub fn cleanup_stale_updater_files() {
    if let Ok(exe) = std::env::current_exe()
        && !is_cargo_target_path(&exe)
    {
        for stale in [portable_backup_exe_path(&exe), portable_new_exe_path(&exe)] {
            if stale.exists() {
                let _ = fs::remove_file(&stale);
            }
        }
    }

    let temp_dir = std::env::temp_dir();
    let Ok(entries) = fs::read_dir(&temp_dir) else {
        return;
    };
    let cutoff = SystemTime::now()
        .checked_sub(STALE_TEMP_AGE)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with("pinex-update-") {
            continue;
        }
        let is_old = entry
            .metadata()
            .and_then(|m| m.modified())
            .map(|mtime| mtime < cutoff)
            .unwrap_or(false);
        if is_old {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Parses `--plan <path>` / `--plan=<path>` from `--worker apply-update` CLI arguments.
#[must_use]
pub fn parse_apply_update_plan_arg(args: &[String]) -> Option<PathBuf> {
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--plan" {
            if let Some(next) = args.get(i + 1)
                && !next.trim().is_empty()
            {
                return Some(PathBuf::from(next));
            }
        } else if let Some(val) = arg.strip_prefix("--plan=")
            && !val.trim().is_empty()
        {
            return Some(PathBuf::from(val));
        }
        i += 1;
    }
    None
}

/// Entrypoint for `--worker apply-update --plan <path>` intercepted BEFORE Tauri/GUI startup.
pub fn run_apply_update_worker(args: &[String]) -> i32 {
    let Some(plan_path) = parse_apply_update_plan_arg(args) else {
        eprintln!("[pinex] apply-update worker missing --plan <path>");
        return 2;
    };
    let raw = match fs::read_to_string(&plan_path) {
        Ok(s) => s,
        Err(err) => {
            eprintln!(
                "[pinex] apply-update worker failed reading plan '{}': {err}",
                plan_path.display()
            );
            return 2;
        }
    };
    let plan: PortableUpdatePlan = match serde_json::from_str(&raw) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("[pinex] apply-update worker failed parsing plan: {err}");
            return 2;
        }
    };

    wait_for_parent_exit(plan.parent_pid, PARENT_EXIT_WAIT_TIMEOUT);

    let swap_res = apply_portable_exe_swap(
        &plan.target_exe,
        &plan.staged_exe,
        &plan.expected_exe_sha256,
        plan.min_pe_bytes,
        SWAP_MAX_ATTEMPTS,
        SWAP_RETRY_DELAY,
    );

    let outcome = match &swap_res {
        Ok(()) => UpdateApplyResult {
            success: true,
            from_version: plan.from_version.clone(),
            to_version: plan.to_version.clone(),
            error: None,
            applied_at_ms: now_epoch_ms(),
        },
        Err(err) => UpdateApplyResult {
            success: false,
            from_version: plan.from_version.clone(),
            to_version: plan.to_version.clone(),
            error: Some(err.clone()),
            applied_at_ms: now_epoch_ms(),
        },
    };
    if let Ok(payload) = serde_json::to_vec_pretty(&outcome) {
        let _ = atomic_write_bytes(&plan.result_path, &payload);
    }

    let _ = fs::remove_file(&plan.staged_exe);
    let _ = fs::remove_file(&plan_path);

    if plan.relaunch_target && plan.target_exe.is_file() {
        let _ = spawn_detached_target_exe(&plan.target_exe);
    }

    if swap_res.is_ok() { 0 } else { 1 }
}

fn wait_for_parent_exit(parent_pid: u32, timeout: Duration) {
    if parent_pid == 0 || parent_pid == std::process::id() {
        return;
    }

    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };

        // SAFETY: Opening parent process handle strictly with SYNCHRONIZE to await exit.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, parent_pid) };
        if !handle.is_null() {
            let wait_ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
            // SAFETY: `handle` is a valid process handle closed immediately after waiting.
            unsafe {
                let _ = WaitForSingleObject(handle, wait_ms);
                let _ = CloseHandle(handle);
            }
            thread::sleep(Duration::from_millis(120));
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = timeout;
    }
}

fn spawn_detached_target_exe(target_exe: &Path) -> Result<(), String> {
    let mut cmd = Command::new(target_exe);
    if let Some(parent) = target_exe.parent() {
        cmd.current_dir(parent);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS);
    }

    cmd.spawn()
        .map(|_| ())
        .map_err(|err| format!("failed to relaunch '{}': {err}", target_exe.display()))
}

fn spawn_detached_apply_helper(helper_exe: &Path, plan_path: &Path) -> Result<(), String> {
    let mut cmd = Command::new(helper_exe);
    cmd.arg("--worker")
        .arg("apply-update")
        .arg("--plan")
        .arg(plan_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS);
    }

    cmd.spawn()
        .map(|_| ())
        .map_err(|err| format!("failed to launch portable update helper: {err}"))
}

fn build_http_client(
    use_system_proxy: bool,
    timeout: Duration,
    allow_loopback: bool,
) -> Result<reqwest::Client, String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let redirect_policy = RedirectPolicy::custom(move |attempt| {
        if attempt.previous().len() >= 8 {
            return attempt.error("too many update redirects");
        }
        match validate_update_url(attempt.url().as_str(), allow_loopback) {
            Ok(_) => attempt.follow(),
            Err(err) => attempt.error(err),
        }
    });

    let mut builder = reqwest::Client::builder()
        .user_agent(format!("Pinex/{}", env!("CARGO_PKG_VERSION")))
        .connect_timeout(HTTP_CONNECT_TIMEOUT)
        .timeout(timeout)
        .redirect(redirect_policy);
    if !use_system_proxy {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|err| format!("failed to initialize update HTTP client: {err}"))
}

async fn send_with_proxy_fallback(
    url: &reqwest::Url,
    timeout: Duration,
    allow_loopback: bool,
) -> Result<(reqwest::Response, ProxyChannel), String> {
    let channels: &[ProxyChannel] = if allow_loopback {
        &[ProxyChannel::Direct]
    } else {
        &OUTBOUND_PROXY_CHAIN
    };

    let mut last_err = String::new();
    for &channel in channels {
        let use_proxy = matches!(channel, ProxyChannel::SystemProxy);
        let client = build_http_client(use_proxy, timeout, allow_loopback)?;
        match client.get(url.clone()).send().await {
            Ok(resp) => {
                if resp.status().is_success() {
                    return Ok((resp, channel));
                }
                let status = resp.status();
                last_err = format!("HTTP {status} from {}", url.host_str().unwrap_or("update host"));
                // Only fall back from proxy -> direct on server/proxy errors, never on 404.
                if status.as_u16() == 404 {
                    break;
                }
            }
            Err(err) => {
                last_err = err.to_string();
            }
        }
    }
    Err(format!("update download request failed: {last_err}"))
}

#[derive(Debug, Deserialize)]
struct GithubLatestReleasePayload {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
}

/// Checks the public GitHub Releases API using the ordered proxy fallback chain
/// (`system_proxy` -> `direct`) and maps HTTP 404 cleanly to `no_release_yet: true`.
pub async fn check_github_latest_release(
    api_url: &str,
    current_version: &str,
    allow_loopback: bool,
) -> Result<GithubReleaseCheckResult, String> {
    let url = validate_update_url(api_url, allow_loopback)?;
    let channels: &[ProxyChannel] = if allow_loopback {
        &[ProxyChannel::Direct]
    } else {
        &OUTBOUND_PROXY_CHAIN
    };

    let mut last_err = String::new();
    for &channel in channels {
        let use_proxy = matches!(channel, ProxyChannel::SystemProxy);
        let client = build_http_client(use_proxy, MANIFEST_REQUEST_TIMEOUT, allow_loopback)?;
        match client
            .get(url.clone())
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
        {
            Ok(resp) => {
                let status = resp.status();
                if status.as_u16() == 404 {
                    return Ok(GithubReleaseCheckResult {
                        current_version: current_version.to_string(),
                        latest_version: None,
                        update_available: false,
                        no_release_yet: true,
                        channel_used: channel.as_str().to_string(),
                        release_notes: None,
                        published_at: None,
                    });
                }
                if !status.is_success() {
                    last_err = format!("HTTP {status} from GitHub Releases API");
                    continue;
                }
                let payload_bytes = resp
                    .bytes()
                    .await
                    .map_err(|err| format!("failed reading GitHub Releases response: {err}"))?;
                if payload_bytes.len() > MAX_CHECKSUMS_BYTES * 4 {
                    return Err("GitHub Releases API response exceeded size limit".to_string());
                }
                let release: GithubLatestReleasePayload = serde_json::from_slice(&payload_bytes)
                    .map_err(|err| format!("failed parsing GitHub Releases JSON: {err}"))?;
                if release.draft {
                    return Ok(GithubReleaseCheckResult {
                        current_version: current_version.to_string(),
                        latest_version: None,
                        update_available: false,
                        no_release_yet: true,
                        channel_used: channel.as_str().to_string(),
                        release_notes: None,
                        published_at: None,
                    });
                }
                let latest = normalize_semver_string(&release.tag_name)
                    .unwrap_or_else(|| release.tag_name.trim_start_matches(['v', 'V']).to_string());
                let update_available = is_newer_version(current_version, &latest);
                let notes = release
                    .body
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                return Ok(GithubReleaseCheckResult {
                    current_version: current_version.to_string(),
                    latest_version: Some(latest),
                    update_available,
                    no_release_yet: false,
                    channel_used: channel.as_str().to_string(),
                    release_notes: notes,
                    published_at: release.published_at,
                });
            }
            Err(err) => {
                last_err = err.to_string();
            }
        }
    }
    Err(format!("GitHub Releases API check failed: {last_err}"))
}

/// Downloads, SHA-256 verifies, safely extracts, and PE-validates a Windows Portable Mode update
/// into a temporary staging folder.
pub async fn download_and_stage_portable_windows_update<F>(
    version: &str,
    download_base_url: &str,
    allow_loopback: bool,
    min_pe_bytes: u64,
    on_progress: F,
) -> Result<StagedPortableUpdate, String>
where
    F: FnMut(u64, Option<u64>),
{
    let never_cancel = AtomicBool::new(false);
    download_and_stage_portable_windows_update_cancellable(
        version,
        download_base_url,
        allow_loopback,
        min_pe_bytes,
        &never_cancel,
        on_progress,
    )
    .await
}

/// Cancellable variant of [`download_and_stage_portable_windows_update`].
pub async fn download_and_stage_portable_windows_update_cancellable<F>(
    version: &str,
    download_base_url: &str,
    allow_loopback: bool,
    min_pe_bytes: u64,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<StagedPortableUpdate, String>
where
    F: FnMut(u64, Option<u64>),
{
    if cancel.load(Ordering::Acquire) {
        return Err("update download cancelled".to_string());
    }
    let clean_version = normalize_semver_string(version)
        .ok_or_else(|| format!("invalid target update version '{version}'"))?;
    let tag = format!("v{clean_version}");
    let asset_name = portable_windows_asset_name(&clean_version)
        .ok_or_else(|| format!("failed to resolve portable asset name for '{clean_version}'"))?;

    let base = download_base_url.trim_end_matches('/');
    let checksums_url = validate_update_url(&format!("{base}/{tag}/SHA256SUMS.txt"), allow_loopback)?;
    let asset_url = validate_update_url(&format!("{base}/{tag}/{asset_name}"), allow_loopback)?;

    // 1. Fetch and parse mandatory SHA256SUMS.txt from the same release tag.
    let (sums_resp, _) =
        send_with_proxy_fallback(&checksums_url, MANIFEST_REQUEST_TIMEOUT, allow_loopback).await?;
    if cancel.load(Ordering::Acquire) {
        return Err("update download cancelled".to_string());
    }
    let sums_bytes = sums_resp
        .bytes()
        .await
        .map_err(|err| format!("failed reading SHA256SUMS.txt: {err}"))?;
    if sums_bytes.len() > MAX_CHECKSUMS_BYTES {
        return Err("SHA256SUMS.txt exceeded maximum allowed size".to_string());
    }
    let sums_text = String::from_utf8(sums_bytes.to_vec())
        .map_err(|_| "SHA256SUMS.txt is not valid UTF-8".to_string())?;
    let expected_zip_sha = parse_sha256sums(&sums_text, &asset_name)
        .ok_or_else(|| format!("SHA256SUMS.txt is missing digest for {asset_name}"))?;

    // 2. Stream portable ZIP into temp staging dir while computing SHA-256 and reporting progress.
    let staging_dir = std::env::temp_dir().join(format!("pinex-update-{}", Uuid::new_v4().simple()));
    fs::create_dir_all(&staging_dir)
        .map_err(|err| format!("failed creating update staging directory: {err}"))?;

    let zip_path = staging_dir.join(&asset_name);
    let staged_exe = staging_dir.join("pinex.exe");

    let stage_result: Result<StagedPortableUpdate, String> = async {
        if cancel.load(Ordering::Acquire) {
            return Err("update download cancelled".to_string());
        }
        let (resp, _) =
            send_with_proxy_fallback(&asset_url, DOWNLOAD_REQUEST_TIMEOUT, allow_loopback).await?;
        let total_bytes = resp.content_length();
        if let Some(total) = total_bytes
            && total > MAX_PORTABLE_ZIP_BYTES
        {
            return Err(format!(
                "portable archive exceeds size limit ({total} > {MAX_PORTABLE_ZIP_BYTES})"
            ));
        }

        let mut file = File::create(&zip_path)
            .map_err(|err| format!("failed creating staged archive: {err}"))?;
        let mut hasher = Sha256::new();
        let mut downloaded = 0u64;
        let mut last_emit = Instant::now() - PROGRESS_THROTTLE;
        let mut stream = resp.bytes_stream();

        while let Some(chunk_res) = stream.next().await {
            if cancel.load(Ordering::Acquire) {
                return Err("update download cancelled".to_string());
            }
            let chunk = chunk_res.map_err(|err| format!("update stream interrupted: {err}"))?;
            downloaded = downloaded.saturating_add(chunk.len() as u64);
            if downloaded > MAX_PORTABLE_ZIP_BYTES {
                return Err("portable archive download exceeded maximum allowed size".to_string());
            }
            file.write_all(&chunk)
                .map_err(|err| format!("failed writing portable archive: {err}"))?;
            hasher.update(&chunk);

            if last_emit.elapsed() >= PROGRESS_THROTTLE {
                on_progress(downloaded, total_bytes);
                last_emit = Instant::now();
            }
        }
        if cancel.load(Ordering::Acquire) {
            return Err("update download cancelled".to_string());
        }
        file.sync_all()
            .map_err(|err| format!("failed flushing portable archive: {err}"))?;
        drop(file);
        on_progress(downloaded, total_bytes.or(Some(downloaded)));

        let actual_zip_sha = hex_lower(&hasher.finalize());
        if actual_zip_sha != expected_zip_sha {
            return Err(format!(
                "portable archive SHA-256 mismatch (expected {expected_zip_sha}, got {actual_zip_sha})"
            ));
        }

        // 3. Extract ONLY pinex.exe and verify PE64 header + architecture + minimum size.
        let exe_sha256 = extract_portable_exe_from_zip(&zip_path, &staged_exe)?;
        let _ = fs::remove_file(&zip_path);
        verify_windows_pe_executable(&staged_exe, min_pe_bytes)?;

        Ok(StagedPortableUpdate {
            version: clean_version,
            tag,
            staging_dir: staging_dir.clone(),
            staged_exe,
            exe_sha256,
        })
    }
    .await;

    if stage_result.is_err() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    stage_result
}

/// Downloads a single release asset and verifies its SHA-256 digest against `SHA256SUMS.txt`
/// from the same release tag, returning `(staging_dir, downloaded_file_path, sha256)`.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
async fn download_verified_release_asset_cancellable<F>(
    version: &str,
    asset_name: &str,
    download_base_url: &str,
    allow_loopback: bool,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<(PathBuf, PathBuf, String), String>
where
    F: FnMut(u64, Option<u64>),
{
    if cancel.load(Ordering::Acquire) {
        return Err("update download cancelled".to_string());
    }
    let clean_version = normalize_semver_string(version)
        .ok_or_else(|| format!("invalid target update version '{version}'"))?;
    let tag = format!("v{clean_version}");

    let base = download_base_url.trim_end_matches('/');
    let checksums_url =
        validate_update_url(&format!("{base}/{tag}/SHA256SUMS.txt"), allow_loopback)?;
    let asset_url = validate_update_url(&format!("{base}/{tag}/{asset_name}"), allow_loopback)?;

    let (sums_resp, _) =
        send_with_proxy_fallback(&checksums_url, MANIFEST_REQUEST_TIMEOUT, allow_loopback).await?;
    if cancel.load(Ordering::Acquire) {
        return Err("update download cancelled".to_string());
    }
    let sums_bytes = sums_resp
        .bytes()
        .await
        .map_err(|err| format!("failed reading SHA256SUMS.txt: {err}"))?;
    if sums_bytes.len() > MAX_CHECKSUMS_BYTES {
        return Err("SHA256SUMS.txt exceeded maximum allowed size".to_string());
    }
    let sums_text = String::from_utf8(sums_bytes.to_vec())
        .map_err(|_| "SHA256SUMS.txt is not valid UTF-8".to_string())?;
    let expected_sha = parse_sha256sums(&sums_text, asset_name)
        .ok_or_else(|| format!("SHA256SUMS.txt is missing digest for {asset_name}"))?;

    let staging_dir = std::env::temp_dir().join(format!("pinex-update-{}", Uuid::new_v4().simple()));
    fs::create_dir_all(&staging_dir)
        .map_err(|err| format!("failed creating update staging directory: {err}"))?;
    let asset_path = staging_dir.join(asset_name);

    let dl_result: Result<String, String> = async {
        if cancel.load(Ordering::Acquire) {
            return Err("update download cancelled".to_string());
        }
        let (resp, _) =
            send_with_proxy_fallback(&asset_url, DOWNLOAD_REQUEST_TIMEOUT, allow_loopback).await?;
        let total_bytes = resp.content_length();
        if let Some(total) = total_bytes
            && total > MAX_PORTABLE_ZIP_BYTES
        {
            return Err(format!(
                "update asset exceeds size limit ({total} > {MAX_PORTABLE_ZIP_BYTES})"
            ));
        }

        let mut file = File::create(&asset_path)
            .map_err(|err| format!("failed creating staged asset: {err}"))?;
        let mut hasher = Sha256::new();
        let mut downloaded = 0u64;
        let mut last_emit = Instant::now() - PROGRESS_THROTTLE;
        let mut stream = resp.bytes_stream();

        while let Some(chunk_res) = stream.next().await {
            if cancel.load(Ordering::Acquire) {
                return Err("update download cancelled".to_string());
            }
            let chunk = chunk_res.map_err(|err| format!("update stream interrupted: {err}"))?;
            downloaded = downloaded.saturating_add(chunk.len() as u64);
            if downloaded > MAX_PORTABLE_ZIP_BYTES {
                return Err("update asset download exceeded maximum allowed size".to_string());
            }
            file.write_all(&chunk)
                .map_err(|err| format!("failed writing update asset: {err}"))?;
            hasher.update(&chunk);

            if last_emit.elapsed() >= PROGRESS_THROTTLE {
                on_progress(downloaded, total_bytes);
                last_emit = Instant::now();
            }
        }
        if cancel.load(Ordering::Acquire) {
            return Err("update download cancelled".to_string());
        }
        file.sync_all()
            .map_err(|err| format!("failed flushing update asset: {err}"))?;
        drop(file);
        on_progress(downloaded, total_bytes.or(Some(downloaded)));

        let actual_sha = hex_lower(&hasher.finalize());
        if actual_sha != expected_sha {
            return Err(format!(
                "update asset SHA-256 mismatch (expected {expected_sha}, got {actual_sha})"
            ));
        }
        Ok(actual_sha)
    }
    .await;

    match dl_result {
        Ok(sha) => Ok((staging_dir, asset_path, sha)),
        Err(err) => {
            let _ = fs::remove_dir_all(&staging_dir);
            Err(err)
        }
    }
}

/// Starts a non-blocking update check against GitHub Releases API (`releases/latest`).
///
/// Returns the immediate status snapshot (`phase: Checking` or current in-flight state) so
/// Settings RPC calls never block the worker reader thread.
pub fn start_check_for_updates(
    app: &AppHandle,
    state: &Arc<HostState>,
    silent: bool,
) -> UpdateStatusDto {
    if state.updater.busy.swap(true, Ordering::AcqRel) {
        return state.updater.snapshot();
    }

    let immediate = state.updater.update_status(|st| {
        st.phase = UpdatePhase::Checking;
        st.error = None;
        st.downloaded_bytes = 0;
        st.total_bytes = None;
    });

    let app_handle = app.clone();
    let host = Arc::clone(state);
    tauri::async_runtime::spawn(async move {
        let _guard = BusyResetGuard(&host.updater.busy);
        run_check_task(&app_handle, &host, silent).await;
    });

    immediate
}

/// Schedules a single low-overhead startup update check after a calm delay so cold boot RSS
/// and launch latency remain unaffected.
pub fn schedule_startup_check(app: AppHandle, state: Arc<HostState>) {
    if autostart::is_autostart_isolated() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(18)).await;
        if state.is_quitting() {
            return;
        }
        let enabled = state
            .get_config()
            .map(|c| c.core.auto_check_updates)
            .unwrap_or(true);
        if !enabled {
            return;
        }
        let _ = start_check_for_updates(&app, &state, true);
    });
}

/// Starts a non-blocking signed download, verification, installation, and relaunch.
pub fn start_install_update(
    app: &AppHandle,
    state: &Arc<HostState>,
) -> Result<UpdateStatusDto, String> {
    let snap = state.updater.snapshot();
    if !snap.can_install_in_app {
        open_releases_page()?;
        return Ok(snap);
    }

    if autostart::is_autostart_isolated() {
        tracing::info!("skipping in-app update install while PINEX_DATA_DIR isolation is active");
        return Ok(snap);
    }

    if state.updater.busy.swap(true, Ordering::AcqRel) {
        return Ok(state.updater.snapshot());
    }
    state.updater.cancel_requested.store(false, Ordering::Release);

    let immediate = state.updater.update_status(|st| {
        st.phase = UpdatePhase::Downloading;
        st.downloaded_bytes = 0;
        st.total_bytes = None;
        st.error = None;
    });

    let app_handle = app.clone();
    let host = Arc::clone(state);
    let handle = tauri::async_runtime::spawn(async move {
        let _guard = BusyResetGuard(&host.updater.busy);
        run_install_task(&app_handle, &host).await;
        if let Ok(mut slot) = host.updater.active_install_task.lock() {
            *slot = None;
        }
    });
    if let Ok(mut slot) = state.updater.active_install_task.lock() {
        *slot = Some(handle);
    }

    Ok(immediate)
}

/// Cancels an active in-app update download cleanly and returns the updated status snapshot.
pub fn cancel_update_download(state: &Arc<HostState>) -> UpdateStatusDto {
    state.updater.cancel_requested.store(true, Ordering::Release);
    if let Ok(mut slot) = state.updater.active_install_task.lock()
        && let Some(handle) = slot.take()
    {
        handle.abort();
    }
    state.updater.busy.store(false, Ordering::Release);
    tracing::info!("in-app update download cancelled by user");
    state.updater.update_status(|st| {
        if st.phase == UpdatePhase::Downloading {
            st.phase = if st.latest_version.is_some() {
                UpdatePhase::Available
            } else {
                UpdatePhase::Idle
            };
            st.downloaded_bytes = 0;
            st.total_bytes = None;
            st.error = None;
        }
    })
}

/// Opens the public GitHub Releases page in the user's default browser.
pub fn open_releases_page() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let status = Command::new("/usr/bin/open")
            .arg(RELEASES_PAGE_URL)
            .status()
            .map_err(|err| format!("failed to open releases page: {err}"))?;
        if !status.success() {
            return Err(format!("open exited with {status}"));
        }
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        Command::new("cmd")
            .args(["/C", "start", "", RELEASES_PAGE_URL])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|err| format!("failed to open releases page: {err}"))?;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Ok(())
    }
}

async fn run_check_task(app: &AppHandle, state: &Arc<HostState>, silent: bool) {
    let checked_at = now_epoch_ms();
    match check_github_latest_release(
        GITHUB_LATEST_RELEASE_API_URL,
        env!("CARGO_PKG_VERSION"),
        false,
    )
    .await
    {
        Ok(res) if res.update_available => {
            let Some(version) = res.latest_version else {
                return;
            };
            {
                let mut slot = state.updater.pending.lock().await;
                *slot = Some(PendingRelease {
                    version: version.clone(),
                });
            }
            state.updater.update_status(|st| {
                st.phase = UpdatePhase::Available;
                st.latest_version = Some(version.clone());
                st.release_notes = res.release_notes;
                st.published_at = res.published_at;
                st.downloaded_bytes = 0;
                st.total_bytes = None;
                st.error = None;
                st.no_release_yet = false;
                st.checked_at_ms = Some(checked_at);
            });
            tracing::info!(
                version = %version,
                channel = %res.channel_used,
                "new Pinex update available"
            );
            tray::refresh_tray_status(app);
        }
        Ok(res) => {
            {
                let mut slot = state.updater.pending.lock().await;
                *slot = None;
            }
            if res.no_release_yet {
                tracing::info!(
                    channel = %res.channel_used,
                    "no published GitHub release found yet (404 -> no_release_yet)"
                );
            }
            state.updater.update_status(|st| {
                st.phase = if silent {
                    UpdatePhase::Idle
                } else {
                    UpdatePhase::UpToDate
                };
                st.latest_version = None;
                st.release_notes = None;
                st.published_at = None;
                st.downloaded_bytes = 0;
                st.total_bytes = None;
                st.error = None;
                st.no_release_yet = res.no_release_yet;
                st.checked_at_ms = Some(checked_at);
            });
            tray::refresh_tray_status(app);
        }
        Err(err) => {
            let msg = format_updater_error(&err);
            tracing::warn!(error = %err, silent, "update check failed across proxy fallback chain");
            state.updater.update_status(|st| {
                st.checked_at_ms = Some(checked_at);
                st.no_release_yet = false;
                if silent {
                    st.phase = UpdatePhase::Idle;
                    st.error = None;
                } else {
                    st.phase = UpdatePhase::Error;
                    st.error = Some(msg);
                }
            });
        }
    }
}

async fn resolve_target_release_version(state: &Arc<HostState>) -> Result<Option<(String, bool)>, String> {
    let cached_version = {
        let mut slot = state.updater.pending.lock().await;
        slot.take().map(|p| p.version)
    }
    .or_else(|| state.updater.snapshot().latest_version);

    if let Some(v) = cached_version {
        return Ok(Some((v, false)));
    }

    let check = check_github_latest_release(
        GITHUB_LATEST_RELEASE_API_URL,
        env!("CARGO_PKG_VERSION"),
        false,
    )
    .await?;
    if check.update_available
        && let Some(version) = check.latest_version
    {
        Ok(Some((version, false)))
    } else {
        Ok(None.map(|_: ()| (String::new(), check.no_release_yet)))
    }
}

async fn run_install_task(app: &AppHandle, state: &Arc<HostState>) {
    if state.updater.should_use_portable_windows_installer() {
        run_portable_windows_install_task(app, state).await;
        return;
    }

    let target_version = match resolve_target_release_version(state).await {
        Ok(Some((v, _))) => v,
        Ok(None) => {
            state.updater.update_status(|st| {
                st.phase = UpdatePhase::UpToDate;
                st.latest_version = None;
                st.error = None;
                st.checked_at_ms = Some(now_epoch_ms());
            });
            return;
        }
        Err(err) => {
            mark_update_error(state, err);
            return;
        }
    };

    #[cfg(target_os = "macos")]
    {
        run_macos_install_task(app, state, &target_version).await;
    }
    #[cfg(target_os = "windows")]
    {
        run_nsis_windows_install_task(app, state, &target_version).await;
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, target_version);
        mark_update_error(
            state,
            "in-app update installation is not supported on this platform".to_string(),
        );
    }
}

#[cfg(target_os = "macos")]
async fn run_macos_install_task(app: &AppHandle, state: &Arc<HostState>, target_version: &str) {
    use std::os::unix::fs::PermissionsExt;

    let current_exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(err) => {
            mark_update_error(state, format!("failed to resolve current executable: {err}"));
            return;
        }
    };
    let (can_install, block_reason) = preflight_macos_install_capability(&current_exe);
    if !can_install {
        mark_update_error(
            state,
            block_reason.unwrap_or_else(|| "macOS bundle location is not writable".to_string()),
        );
        return;
    }
    let Some(bundle_root) = resolve_macos_app_bundle_root(&current_exe) else {
        mark_update_error(
            state,
            "in-app macOS update requires running from Pinex.app inside /Applications".to_string(),
        );
        return;
    };
    let Some(parent_dir) = bundle_root.parent() else {
        mark_update_error(state, "cannot resolve Pinex.app parent directory".to_string());
        return;
    };
    if let Err(err) = verify_dir_writable(parent_dir) {
        mark_update_error(state, err);
        return;
    }
    let Some(asset_name) = macos_app_tarball_asset_name(target_version) else {
        mark_update_error(state, format!("invalid target version '{target_version}'"));
        return;
    };

    let progress_host = Arc::clone(state);
    let cancel_flag = state.updater.cancel_flag();
    let (staging_dir, tar_path, _sha) = match download_verified_release_asset_cancellable(
        target_version,
        &asset_name,
        RELEASES_DOWNLOAD_BASE_URL,
        false,
        &cancel_flag,
        move |downloaded, total| {
            progress_host.updater.update_status(|st| {
                st.phase = UpdatePhase::Downloading;
                st.downloaded_bytes = downloaded;
                if let Some(t) = total {
                    st.total_bytes = Some(t);
                }
            });
        },
    )
    .await
    {
        Ok(res) => res,
        Err(err) => {
            if cancel_flag.load(Ordering::Acquire) {
                return;
            }
            mark_update_error(state, err);
            return;
        }
    };

    state.updater.update_status(|st| {
        st.phase = UpdatePhase::Installing;
    });

    // Validate tar entries before extraction to prevent path traversal.
    let list_out = match Command::new("/usr/bin/tar").arg("-tzf").arg(&tar_path).output() {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        Ok(o) => {
            let _ = fs::remove_dir_all(&staging_dir);
            mark_update_error(
                state,
                format!(
                    "failed inspecting macOS update archive: {}",
                    String::from_utf8_lossy(&o.stderr).trim()
                ),
            );
            return;
        }
        Err(err) => {
            let _ = fs::remove_dir_all(&staging_dir);
            mark_update_error(state, format!("failed running tar to inspect archive: {err}"));
            return;
        }
    };
    if let Err(err) = validate_tar_listing_safe(&list_out) {
        let _ = fs::remove_dir_all(&staging_dir);
        mark_update_error(state, err);
        return;
    }

    let extracted_dir = staging_dir.join("extracted");
    if let Err(err) = fs::create_dir_all(&extracted_dir) {
        let _ = fs::remove_dir_all(&staging_dir);
        mark_update_error(state, format!("failed creating extraction dir: {err}"));
        return;
    }
    let extract_status = Command::new("/usr/bin/tar")
        .arg("-xzf")
        .arg(&tar_path)
        .arg("-C")
        .arg(&extracted_dir)
        .status();
    match extract_status {
        Ok(s) if s.success() => {}
        Ok(s) => {
            let _ = fs::remove_dir_all(&staging_dir);
            mark_update_error(
                state,
                format!("macOS archive extraction failed with exit {:?}", s.code()),
            );
            return;
        }
        Err(err) => {
            let _ = fs::remove_dir_all(&staging_dir);
            mark_update_error(state, format!("failed running tar extraction: {err}"));
            return;
        }
    }

    let staged_app = extracted_dir.join("Pinex.app");
    if !staged_app.join("Contents").join("MacOS").join("pinex").is_file() {
        let _ = fs::remove_dir_all(&staging_dir);
        mark_update_error(
            state,
            "update archive did not contain Pinex.app/Contents/MacOS/pinex".to_string(),
        );
        return;
    }

    let cs_out = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&staged_app)
        .output();
    match cs_out {
        Ok(o) if o.status.success() => {}
        Ok(o) => {
            let _ = fs::remove_dir_all(&staging_dir);
            mark_update_error(
                state,
                format!(
                    "codesign verification failed: {}",
                    String::from_utf8_lossy(&o.stderr).trim()
                ),
            );
            return;
        }
        Err(err) => {
            let _ = fs::remove_dir_all(&staging_dir);
            mark_update_error(state, format!("failed running codesign verification: {err}"));
            return;
        }
    }

    let result_path = state.data_dir.join(UPDATE_APPLY_RESULT_FILENAME);
    let receipt_ok = UpdateApplyResult {
        success: true,
        from_version: env!("CARGO_PKG_VERSION").to_string(),
        to_version: target_version.to_string(),
        error: None,
        applied_at_ms: now_epoch_ms(),
    };
    let receipt_ok_path = staging_dir.join("receipt-ok.json");
    if let Ok(payload) = serde_json::to_vec_pretty(&receipt_ok) {
        let _ = fs::write(&receipt_ok_path, payload);
    }

    let script_path = staging_dir.join("apply-update.sh");
    let script = "#!/bin/sh\n\
set -eu\n\
PID=\"$1\"\n\
SRC=\"$2\"\n\
TARGET=\"$3\"\n\
STAGE=\"$4\"\n\
RECEIPT_SRC=\"$5\"\n\
RECEIPT_DST=\"$6\"\n\
BACKUP=\"${TARGET}.backup-$$\"\n\
i=0\n\
while kill -0 \"$PID\" 2>/dev/null && [ \"$i\" -lt 150 ]; do\n\
  sleep 0.1\n\
  i=$((i + 1))\n\
done\n\
rm -rf \"$BACKUP\"\n\
if [ -e \"$TARGET\" ]; then\n\
  mv \"$TARGET\" \"$BACKUP\"\n\
fi\n\
if mv \"$SRC\" \"$TARGET\"; then\n\
  rm -rf \"$BACKUP\"\n\
  if [ -f \"$RECEIPT_SRC\" ]; then\n\
    cp \"$RECEIPT_SRC\" \"$RECEIPT_DST\" || true\n\
  fi\n\
  /usr/bin/xattr -dr com.apple.quarantine \"$TARGET\" 2>/dev/null || true\n\
  /usr/bin/open -n \"$TARGET\" >/dev/null 2>&1 || true\n\
else\n\
  if [ -e \"$BACKUP\" ] && [ ! -e \"$TARGET\" ]; then\n\
    mv \"$BACKUP\" \"$TARGET\" || true\n\
  fi\n\
  exit 1\n\
fi\n\
rm -rf \"$STAGE\"\n";

    if let Err(err) = fs::write(&script_path, script)
        .and_then(|()| fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700)))
    {
        let _ = fs::remove_dir_all(&staging_dir);
        mark_update_error(state, format!("failed writing macOS swap helper: {err}"));
        return;
    }

    if let Err(err) = Command::new("/bin/sh")
        .arg(&script_path)
        .arg(std::process::id().to_string())
        .arg(&staged_app)
        .arg(&bundle_root)
        .arg(&staging_dir)
        .arg(&receipt_ok_path)
        .arg(&result_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        let _ = fs::remove_dir_all(&staging_dir);
        mark_update_error(state, format!("failed spawning macOS swap helper: {err}"));
        return;
    }

    tracing::info!(
        version = %target_version,
        target = %bundle_root.display(),
        "verified macOS update and spawned detached atomic swap helper; exiting Pinex"
    );
    state.mark_quitting();
    native_bridge::close_scroll_hud(app);
    native_bridge::close_ocr_panel(app);
    native_bridge::close_capture_overlay(app);
    native_bridge::close_all_pin_windows(app);
    state.shutdown();
    app.exit(0);
}

#[cfg(target_os = "windows")]
async fn run_nsis_windows_install_task(
    app: &AppHandle,
    state: &Arc<HostState>,
    target_version: &str,
) {
    use std::os::windows::process::CommandExt;

    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    let Some(asset_name) = windows_nsis_asset_name(target_version) else {
        mark_update_error(state, format!("invalid target version '{target_version}'"));
        return;
    };

    let progress_host = Arc::clone(state);
    let cancel_flag = state.updater.cancel_flag();
    let (staging_dir, installer_path, _sha) = match download_verified_release_asset_cancellable(
        target_version,
        &asset_name,
        RELEASES_DOWNLOAD_BASE_URL,
        false,
        &cancel_flag,
        move |downloaded, total| {
            progress_host.updater.update_status(|st| {
                st.phase = UpdatePhase::Downloading;
                st.downloaded_bytes = downloaded;
                if let Some(t) = total {
                    st.total_bytes = Some(t);
                }
            });
        },
    )
    .await
    {
        Ok(res) => res,
        Err(err) => {
            if cancel_flag.load(Ordering::Acquire) {
                return;
            }
            mark_update_error(state, err);
            return;
        }
    };

    if let Err(err) = verify_windows_pe_installer(&installer_path, MIN_PRODUCTION_PE_BYTES) {
        let _ = fs::remove_dir_all(&staging_dir);
        mark_update_error(state, err);
        return;
    }

    state.updater.update_status(|st| {
        st.phase = UpdatePhase::Installing;
    });

    let outcome = UpdateApplyResult {
        success: true,
        from_version: env!("CARGO_PKG_VERSION").to_string(),
        to_version: target_version.to_string(),
        error: None,
        applied_at_ms: now_epoch_ms(),
    };
    if let Ok(payload) = serde_json::to_vec_pretty(&outcome) {
        let _ = atomic_write_bytes(&state.data_dir.join(UPDATE_APPLY_RESULT_FILENAME), &payload);
    }

    if let Err(err) = Command::new(&installer_path)
        .arg("/S")
        .creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        let _ = fs::remove_dir_all(&staging_dir);
        mark_update_error(state, format!("failed launching NSIS update installer: {err}"));
        return;
    }

    tracing::info!(
        version = %target_version,
        installer = %installer_path.display(),
        "verified Windows NSIS installer launched; exiting Pinex"
    );
    state.mark_quitting();
    native_bridge::close_scroll_hud(app);
    native_bridge::close_ocr_panel(app);
    native_bridge::close_capture_overlay(app);
    native_bridge::close_all_pin_windows(app);
    state.shutdown();
    app.exit(0);
}

async fn run_portable_windows_install_task(app: &AppHandle, state: &Arc<HostState>) {
    let current_exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(err) => {
            mark_update_error(state, format!("failed to resolve current executable: {err}"));
            return;
        }
    };
    if !can_self_install_portable_exe(&current_exe) {
        mark_update_error(
            state,
            "portable self-update is disabled for local development builds".to_string(),
        );
        return;
    }
    let Some(target_dir) = current_exe.parent() else {
        mark_update_error(state, "cannot resolve portable executable directory".to_string());
        return;
    };
    if let Err(err) = verify_dir_writable(target_dir) {
        mark_update_error(state, err);
        return;
    }

    let target_version = match resolve_target_release_version(state).await {
        Ok(Some((v, _))) => v,
        Ok(None) => {
            state.updater.update_status(|st| {
                st.phase = UpdatePhase::UpToDate;
                st.latest_version = None;
                st.error = None;
                st.checked_at_ms = Some(now_epoch_ms());
            });
            return;
        }
        Err(err) => {
            mark_update_error(state, err);
            return;
        }
    };

    let progress_host = Arc::clone(state);
    let cancel_flag = state.updater.cancel_flag();
    let staged = match download_and_stage_portable_windows_update_cancellable(
        &target_version,
        RELEASES_DOWNLOAD_BASE_URL,
        false,
        MIN_PRODUCTION_PE_BYTES,
        &cancel_flag,
        move |downloaded, total| {
            progress_host.updater.update_status(|st| {
                st.phase = UpdatePhase::Downloading;
                st.downloaded_bytes = downloaded;
                if let Some(t) = total {
                    st.total_bytes = Some(t);
                }
            });
        },
    )
    .await
    {
        Ok(staged) => staged,
        Err(err) => {
            if cancel_flag.load(Ordering::Acquire) {
                return;
            }
            mark_update_error(state, err);
            return;
        }
    };

    state.updater.update_status(|st| {
        st.phase = UpdatePhase::Installing;
    });

    let helper_exe = staged.staging_dir.join("pinex-updater.exe");
    let plan_path = staged.staging_dir.join("plan.json");
    if let Err(err) = fs::copy(&current_exe, &helper_exe) {
        let _ = fs::remove_dir_all(&staged.staging_dir);
        mark_update_error(state, format!("failed preparing update helper: {err}"));
        return;
    }

    let plan = PortableUpdatePlan {
        parent_pid: std::process::id(),
        target_exe: current_exe,
        staged_exe: staged.staged_exe,
        expected_exe_sha256: staged.exe_sha256,
        staging_dir: staged.staging_dir.clone(),
        from_version: env!("CARGO_PKG_VERSION").to_string(),
        to_version: staged.version.clone(),
        result_path: state.data_dir.join(UPDATE_APPLY_RESULT_FILENAME),
        min_pe_bytes: MIN_PRODUCTION_PE_BYTES,
        relaunch_target: true,
    };

    let plan_json = match serde_json::to_vec_pretty(&plan) {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = fs::remove_dir_all(&staged.staging_dir);
            mark_update_error(state, format!("failed serializing update plan: {err}"));
            return;
        }
    };
    if let Err(err) = fs::write(&plan_path, plan_json) {
        let _ = fs::remove_dir_all(&staged.staging_dir);
        mark_update_error(state, format!("failed writing update plan: {err}"));
        return;
    }

    if let Err(err) = spawn_detached_apply_helper(&helper_exe, &plan_path) {
        let _ = fs::remove_dir_all(&staged.staging_dir);
        mark_update_error(state, err);
        return;
    }

    tracing::info!(
        version = %staged.version,
        "portable update verified and detached swap helper launched; exiting Pinex"
    );
    state.mark_quitting();
    native_bridge::close_scroll_hud(app);
    native_bridge::close_ocr_panel(app);
    native_bridge::close_capture_overlay(app);
    native_bridge::close_all_pin_windows(app);
    state.shutdown();
    app.exit(0);
}

fn mark_update_error(state: &Arc<HostState>, raw_err: String) {
    let msg = format_updater_error(&raw_err);
    tracing::warn!(error = %raw_err, "portable update install failed");
    state.updater.update_status(|st| {
        st.phase = UpdatePhase::Error;
        st.error = Some(msg);
    });
}

struct BusyResetGuard<'a>(&'a AtomicBool);

impl Drop for BusyResetGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn format_updater_error(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Update service temporarily unreachable".to_string();
    }
    if trimmed.len() > 220 {
        format!("{}...", &trimmed[..217])
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use zip::write::SimpleFileOptions;

    fn build_synthetic_pe64(total_len: usize, machine: u16) -> Vec<u8> {
        let len = total_len.max(0x100);
        let mut buf = vec![0u8; len];
        buf[0..2].copy_from_slice(b"MZ");
        let pe_offset: u32 = 0x80;
        buf[0x3c..0x40].copy_from_slice(&pe_offset.to_le_bytes());
        let off = pe_offset as usize;
        buf[off..off + 4].copy_from_slice(b"PE\0\0");
        buf[off + 4..off + 6].copy_from_slice(&machine.to_le_bytes());
        buf
    }

    fn create_zip_with_entries(zip_path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(zip_path).expect("create zip");
        let mut writer = zip::ZipWriter::new(file);
        let opts = SimpleFileOptions::default();
        for (name, data) in entries {
            writer.start_file(*name, opts).expect("start zip entry");
            writer.write_all(data).expect("write zip data");
        }
        writer.finish().expect("finish zip");
    }

    #[test]
    fn updater_manager_tracks_portable_mode_and_available_version() {
        let standard = UpdaterManager::new_for_exe("0.1.0", false, None);
        let snap = standard.snapshot();
        assert_eq!(snap.phase, UpdatePhase::Idle);
        assert_eq!(snap.current_version, "0.1.0");
        assert!(snap.can_install_in_app);
        assert_eq!(standard.available_version(), None);

        standard.update_status(|st| {
            st.phase = UpdatePhase::Available;
            st.latest_version = Some("0.2.0".to_string());
        });
        assert_eq!(standard.available_version().as_deref(), Some("0.2.0"));

        let portable_installed =
            UpdaterManager::new_for_exe("0.1.6", true, Some(Path::new("D:\\Pinex\\pinex.exe")));
        assert_eq!(
            portable_installed.snapshot().can_install_in_app,
            cfg!(target_os = "windows")
        );

        let portable_dev_target = UpdaterManager::new_for_exe(
            "0.1.6",
            true,
            Some(Path::new("C:\\dev\\pinex\\target\\release\\pinex.exe")),
        );
        assert!(!portable_dev_target.snapshot().can_install_in_app);
    }

    #[test]
    fn update_status_dto_roundtrips_json() {
        let dto = UpdateStatusDto {
            phase: UpdatePhase::Downloading,
            current_version: "0.1.0".to_string(),
            latest_version: Some("0.2.0".to_string()),
            release_notes: Some("Cross-platform parity".to_string()),
            published_at: Some("2026-11-30T00:00:00Z".to_string()),
            downloaded_bytes: 2_097_152,
            total_bytes: Some(8_388_608),
            error: None,
            checked_at_ms: Some(1_700_000_000_000),
            can_install_in_app: true,
            no_release_yet: false,
            install_block_reason: None,
            last_apply_result: None,
        };
        let json = serde_json::to_string(&dto).expect("serialize dto");
        let parsed: UpdateStatusDto = serde_json::from_str(&json).expect("deserialize dto");
        assert_eq!(parsed, dto);
    }

    #[test]
    fn semver_parsing_and_comparison_handles_prefixes_and_prereleases() {
        assert!(is_newer_version("0.1.6", "v0.1.7"));
        assert!(is_newer_version("0.1.7-rc.1", "0.1.7"));
        assert!(!is_newer_version("0.1.7", "0.1.7-rc.1"));
        assert!(!is_newer_version("0.1.7", "0.1.7"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
        assert_eq!(
            portable_windows_asset_name("v0.1.7").as_deref(),
            Some("pinex-v0.1.7-x86_64-windows-portable.zip")
        );
        assert_eq!(
            macos_app_tarball_asset_name("v0.2.1").as_deref(),
            Some("Pinex_0.2.1_aarch64.app.tar.gz")
        );
        assert_eq!(
            windows_nsis_asset_name("v0.2.1").as_deref(),
            Some("Pinex_0.2.1_x64-setup.exe")
        );
        assert!(portable_windows_asset_name("../0.1.7").is_none());
        assert!(macos_app_tarball_asset_name("../0.2.1").is_none());
    }

    #[test]
    fn tar_listing_and_nsis_installer_validation_rules() {
        assert!(validate_tar_listing_safe("Pinex.app/\nPinex.app/Contents/MacOS/pinex\n").is_ok());
        assert!(validate_tar_listing_safe("./Pinex.app/Contents/Info.plist\n").is_ok());
        assert!(validate_tar_listing_safe("../evil\n").is_err());
        assert!(validate_tar_listing_safe("/etc/passwd\n").is_err());
        assert!(validate_tar_listing_safe("").is_err());

        let dir = tempfile::tempdir().expect("tempdir");
        let nsis_i386 = dir.path().join("setup.exe");
        fs::write(&nsis_i386, build_synthetic_pe64(2048, IMAGE_FILE_MACHINE_I386)).expect("write");
        assert!(verify_windows_pe_installer(&nsis_i386, 1024).is_ok());
        assert!(verify_windows_pe_executable(&nsis_i386, 1024).is_err());
    }

    #[test]
    fn sha256sums_parser_handles_comments_prefixes_and_rejects_malformed() {
        let hash_a = "a".repeat(64);
        let hash_b = "ABCDEF01".repeat(8);
        let manifest = format!(
            "# Pinex checksums\n\
             {hash_a}  *./pinex-v0.1.7-x86_64-windows-portable.zip\n\
             {hash_b}  Pinex_0.1.7_x64-setup.exe\n\
             deadbeef  broken.zip\n"
        );
        assert_eq!(
            parse_sha256sums(&manifest, "pinex-v0.1.7-x86_64-windows-portable.zip"),
            Some(hash_a)
        );
        assert_eq!(
            parse_sha256sums(&manifest, "Pinex_0.1.7_x64-setup.exe"),
            Some(hash_b.to_ascii_lowercase())
        );
        assert_eq!(parse_sha256sums(&manifest, "broken.zip"), None);
        assert_eq!(parse_sha256sums(&manifest, "missing.zip"), None);
    }

    #[test]
    fn url_allowlist_enforces_https_and_github_hosts() {
        assert!(
            validate_update_url(
                "https://github.com/Nexusyyan/pinex/releases/download/v0.1.7/SHA256SUMS.txt",
                false
            )
            .is_ok()
        );
        assert!(
            validate_update_url(
                "https://release-assets.githubusercontent.com/github-production-release-asset/foo.zip",
                false
            )
            .is_ok()
        );
        assert!(validate_update_url("http://github.com/Nexusyyan/pinex", false).is_err());
        assert!(validate_update_url("https://evil.example.com/pinex.zip", false).is_err());
        assert!(validate_update_url("http://127.0.0.1:8080/v0.1.7/SHA256SUMS.txt", false).is_err());
        assert!(validate_update_url("http://127.0.0.1:8080/v0.1.7/SHA256SUMS.txt", true).is_ok());
    }

    #[test]
    fn zip_extraction_preserves_only_pinex_exe_and_rejects_zip_slip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let good_zip = dir.path().join("good.zip");
        let pe = build_synthetic_pe64(2048, IMAGE_FILE_MACHINE_AMD64);
        create_zip_with_entries(
            &good_zip,
            &[
                ("portable.json", br#"{"portable":true}"#),
                ("README.md", b"readme"),
                ("pinex.exe", &pe),
            ],
        );

        let dest_exe = dir.path().join("staged").join("pinex.exe");
        let sha = extract_portable_exe_from_zip(&good_zip, &dest_exe).expect("extract pinex.exe");
        assert_eq!(sha.len(), 64);
        assert!(dest_exe.is_file());
        assert!(!dir.path().join("staged").join("portable.json").exists());
        verify_windows_pe_executable(&dest_exe, 1024).expect("valid PE64");

        let slip_zip = dir.path().join("slip.zip");
        create_zip_with_entries(
            &slip_zip,
            &[("../evil.txt", b"escape"), ("pinex.exe", &pe)],
        );
        let slip_dest = dir.path().join("slip_out").join("pinex.exe");
        assert!(extract_portable_exe_from_zip(&slip_zip, &slip_dest).is_err());
    }

    #[test]
    fn pe_validation_rejects_bad_magic_wrong_arch_and_truncated_files() {
        let dir = tempfile::tempdir().expect("tempdir");

        let html = dir.path().join("error.exe");
        fs::write(&html, b"<html>502 Bad Gateway</html>".repeat(64)).expect("write html");
        assert!(verify_windows_pe_executable(&html, 512).is_err());

        let arm_pe = dir.path().join("arm64.exe");
        fs::write(&arm_pe, build_synthetic_pe64(2048, 0xAA64)).expect("write arm64 pe");
        assert!(verify_windows_pe_executable(&arm_pe, 512).is_err());

        let tiny_pe = dir.path().join("tiny.exe");
        fs::write(&tiny_pe, build_synthetic_pe64(512, IMAGE_FILE_MACHINE_AMD64))
            .expect("write tiny pe");
        assert!(verify_windows_pe_executable(&tiny_pe, 1024).is_err());
    }

    #[test]
    fn portable_exe_swap_succeeds_and_rolls_back_cleanly_on_failure() {
        let dir = tempfile::tempdir().expect("tempdir");
        let portable_marker = dir.path().join("portable.json");
        let data_dir = dir.path().join("pinex-data");
        fs::create_dir_all(&data_dir).expect("data dir");
        fs::write(&portable_marker, r#"{"portable":true}"#).expect("portable.json");
        fs::write(data_dir.join("config.json"), r#"{"ok":true}"#).expect("config.json");

        let mut old_pe = build_synthetic_pe64(2048, IMAGE_FILE_MACHINE_AMD64);
        old_pe[0x200..0x205].copy_from_slice(b"OLDV1");
        let mut new_pe = build_synthetic_pe64(2048, IMAGE_FILE_MACHINE_AMD64);
        new_pe[0x200..0x205].copy_from_slice(b"NEWV2");

        let target_exe = dir.path().join("pinex.exe");
        let staged_exe = dir.path().join("stage").join("pinex.exe");
        fs::create_dir_all(staged_exe.parent().unwrap()).expect("stage dir");
        fs::write(&target_exe, &old_pe).expect("write old exe");
        fs::write(&staged_exe, &new_pe).expect("write new exe");
        let new_sha = compute_file_sha256(&staged_exe).expect("hash new exe");

        // 1. Simulated promote failure MUST roll back target_exe to exact OLDV1 bytes.
        let fail_res = apply_portable_exe_swap_with(
            &target_exe,
            &staged_exe,
            &new_sha,
            1024,
            2,
            Duration::from_millis(5),
            |_src, _dst| Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "mock fail")),
        );
        assert!(fail_res.is_err());
        assert_eq!(fs::read(&target_exe).expect("read rolled-back exe"), old_pe);
        assert!(!portable_new_exe_path(&target_exe).exists());

        // 2. Real swap MUST replace only pinex.exe while preserving portable.json & pinex-data/.
        apply_portable_exe_swap(&target_exe, &staged_exe, &new_sha, 1024, 2, Duration::from_millis(5))
            .expect("swap succeeds");
        assert_eq!(fs::read(&target_exe).expect("read swapped exe"), new_pe);
        assert_eq!(
            fs::read_to_string(&portable_marker).expect("portable.json intact"),
            r#"{"portable":true}"#
        );
        assert_eq!(
            fs::read_to_string(data_dir.join("config.json")).expect("data dir intact"),
            r#"{"ok":true}"#
        );
    }

    #[test]
    fn apply_update_worker_executes_plan_and_writes_outcome_json() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target_exe = dir.path().join("pinex.exe");
        let staging_dir = dir.path().join("staging");
        fs::create_dir_all(&staging_dir).expect("staging");
        let staged_exe = staging_dir.join("pinex.exe");
        let plan_path = staging_dir.join("plan.json");
        let result_path = dir.path().join(UPDATE_APPLY_RESULT_FILENAME);

        let old_pe = build_synthetic_pe64(2048, IMAGE_FILE_MACHINE_AMD64);
        let mut new_pe = build_synthetic_pe64(2048, IMAGE_FILE_MACHINE_AMD64);
        new_pe[0x300..0x306].copy_from_slice(b"V0.1.7");
        fs::write(&target_exe, &old_pe).expect("write old");
        fs::write(&staged_exe, &new_pe).expect("write new");
        let new_sha = compute_file_sha256(&staged_exe).expect("hash");

        let plan = PortableUpdatePlan {
            parent_pid: 0,
            target_exe: target_exe.clone(),
            staged_exe: staged_exe.clone(),
            expected_exe_sha256: new_sha,
            staging_dir: staging_dir.clone(),
            from_version: "0.1.6".to_string(),
            to_version: "0.1.7".to_string(),
            result_path: result_path.clone(),
            min_pe_bytes: 1024,
            relaunch_target: false,
        };
        fs::write(&plan_path, serde_json::to_vec(&plan).expect("json")).expect("write plan");

        let args = vec![
            "--worker".to_string(),
            "apply-update".to_string(),
            "--plan".to_string(),
            plan_path.to_string_lossy().into_owned(),
        ];
        assert_eq!(run_apply_update_worker(&args), 0);
        assert_eq!(fs::read(&target_exe).expect("updated target"), new_pe);

        let outcome: UpdateApplyResult =
            serde_json::from_str(&fs::read_to_string(&result_path).expect("read outcome"))
                .expect("parse outcome");
        assert!(outcome.success);
        assert_eq!(outcome.from_version, "0.1.6");
        assert_eq!(outcome.to_version, "0.1.7");
        assert!(outcome.error.is_none());
    }

    #[tokio::test]
    async fn loopback_portable_download_verifies_sha256_extracts_and_rejects_tampering() {
        let dir = tempfile::tempdir().expect("tempdir");
        let zip_path = dir.path().join("pinex-v0.2.0-x86_64-windows-portable.zip");
        let mut pe = build_synthetic_pe64(4096, IMAGE_FILE_MACHINE_AMD64);
        pe[0x220..0x226].copy_from_slice(b"PINEX2");
        create_zip_with_entries(
            &zip_path,
            &[
                ("pinex.exe", &pe),
                ("portable.json", br#"{"portable":true}"#),
            ],
        );
        let zip_bytes = fs::read(&zip_path).expect("read zip bytes");
        let zip_sha = compute_file_sha256(&zip_path).expect("zip sha");
        let good_sums = format!("{zip_sha}  pinex-v0.2.0-x86_64-windows-portable.zip\n");
        let bad_sums = format!("{}  pinex-v0.2.0-x86_64-windows-portable.zip\n", "0".repeat(64));

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");

        let server_zip = zip_bytes.clone();
        let server_good_sums = good_sums.into_bytes();
        let server_bad_sums = bad_sums.into_bytes();

        let server_handle = thread::spawn(move || {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut req_buf = [0u8; 2048];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("");
                let (status, body): (&str, &[u8]) = match path {
                    "/v0.2.0/SHA256SUMS.txt" => ("200 OK", &server_good_sums),
                    "/v0.2.0/pinex-v0.2.0-x86_64-windows-portable.zip" => ("200 OK", &server_zip),
                    "/bad/v0.2.0/SHA256SUMS.txt" => ("200 OK", &server_bad_sums),
                    "/bad/v0.2.0/pinex-v0.2.0-x86_64-windows-portable.zip" => {
                        ("200 OK", &server_zip)
                    }
                    _ => ("404 Not Found", b"not found"),
                };
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(body);
                let _ = stream.flush();
            }
        });

        let mut progress_seen = 0u64;
        let base_url = format!("http://{addr}");
        let staged = download_and_stage_portable_windows_update(
            "0.2.0",
            &base_url,
            true,
            1024,
            |downloaded, _total| {
                progress_seen = downloaded;
            },
        )
        .await
        .expect("verified portable download succeeds");
        assert_eq!(progress_seen, zip_bytes.len() as u64);
        assert_eq!(fs::read(&staged.staged_exe).expect("staged exe"), pe);
        let _ = fs::remove_dir_all(&staged.staging_dir);

        let tampered_url = format!("http://{addr}/bad");
        let err = download_and_stage_portable_windows_update(
            "0.2.0",
            &tampered_url,
            true,
            1024,
            |_, _| {},
        )
        .await
        .expect_err("tampered digest must fail");
        assert!(err.contains("SHA-256 mismatch"), "unexpected err: {err}");

        let _ = server_handle.join();
    }

    #[test]
    fn macos_translocation_and_bundle_preflight_detection() {
        let translocated = Path::new(
            "/private/var/folders/ab/cd/T/AppTranslocation/1234-5678/d/Pinex.app/Contents/MacOS/pinex",
        );
        assert!(is_macos_translocated_path(translocated));
        let (ok_trans, reason_trans) = preflight_macos_install_capability(translocated);
        assert!(!ok_trans);
        assert!(
            reason_trans
                .as_deref()
                .is_some_and(|r| r.contains("app_translocation"))
        );

        let dmg_mount = Path::new("/Volumes/Pinex/Pinex.app/Contents/MacOS/pinex");
        assert!(!is_macos_translocated_path(dmg_mount));
        assert_eq!(
            resolve_macos_app_bundle_root(dmg_mount).as_deref(),
            Some(Path::new("/Volumes/Pinex/Pinex.app"))
        );
        let (ok_dmg, reason_dmg) = preflight_macos_install_capability(dmg_mount);
        assert!(!ok_dmg);
        assert!(
            reason_dmg
                .as_deref()
                .is_some_and(|r| r.contains("read_only_volume"))
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let writable_exe = dir
            .path()
            .join("Pinex.app")
            .join("Contents")
            .join("MacOS")
            .join("pinex");
        let (ok_writable, reason_writable) = preflight_macos_install_capability(&writable_exe);
        assert!(ok_writable);
        assert!(reason_writable.is_none());
    }

    #[test]
    fn consume_last_update_result_reads_and_removes_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(consume_last_update_result(dir.path()).is_none());

        let result_path = dir.path().join(UPDATE_APPLY_RESULT_FILENAME);
        let expected = UpdateApplyResult {
            success: true,
            from_version: "0.1.9".to_string(),
            to_version: "0.1.10".to_string(),
            error: None,
            applied_at_ms: 1_700_000_000_000,
        };
        fs::write(&result_path, serde_json::to_vec(&expected).expect("json")).expect("write");

        let consumed = consume_last_update_result(dir.path()).expect("consumed receipt");
        assert_eq!(consumed, expected);
        assert!(
            !result_path.exists(),
            "last-update-result.json must be removed after startup consumption"
        );
        assert!(consume_last_update_result(dir.path()).is_none());
    }

    #[test]
    fn proxy_fallback_chain_orders_system_proxy_then_direct() {
        assert_eq!(
            OUTBOUND_PROXY_CHAIN,
            [ProxyChannel::SystemProxy, ProxyChannel::Direct]
        );
        assert_eq!(ProxyChannel::SystemProxy.as_str(), "system_proxy");
        assert_eq!(ProxyChannel::Direct.as_str(), "direct");
        assert_eq!(
            classify_updater_error("HTTP 404 Not Found"),
            UpdaterErrorKind::NoReleaseYet
        );
        assert_eq!(
            classify_updater_error("Could not fetch a valid release JSON from the remote"),
            UpdaterErrorKind::NoReleaseYet
        );
        assert_eq!(
            classify_updater_error("update download cancelled"),
            UpdaterErrorKind::Cancelled
        );
    }

    #[tokio::test]
    async fn github_api_404_maps_to_no_release_yet_and_valid_release_parses() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");

        let server = thread::spawn(move || {
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("");
                let (status, body) = match path {
                    "/404" => ("404 Not Found", r#"{"message":"Not Found"}"#),
                    "/latest" => (
                        "200 OK",
                        r####"{"tag_name":"v0.2.0","body":"### Features\n- Faster OCR","published_at":"2026-12-24T00:00:00Z","draft":false}"####,
                    ),
                    _ => ("500 Internal Server Error", "{}"),
                };
                let hdr = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(body.as_bytes());
                let _ = stream.flush();
            }
        });

        let no_rel = check_github_latest_release(&format!("http://{addr}/404"), "0.1.10", true)
            .await
            .expect("404 must map cleanly to no_release_yet");
        assert!(no_rel.no_release_yet);
        assert!(!no_rel.update_available);
        assert!(no_rel.latest_version.is_none());

        let found = check_github_latest_release(&format!("http://{addr}/latest"), "0.1.10", true)
            .await
            .expect("valid latest release parses");
        assert!(!found.no_release_yet);
        assert!(found.update_available);
        assert_eq!(found.latest_version.as_deref(), Some("0.2.0"));

        let _ = server.join();
    }

    #[tokio::test]
    async fn portable_download_cancellation_aborts_cleanly_and_cleans_staging() {
        let cancel = AtomicBool::new(true);
        let err = download_and_stage_portable_windows_update_cancellable(
            "0.2.0",
            "http://127.0.0.1:9",
            true,
            1024,
            &cancel,
            |_, _| {},
        )
        .await
        .expect_err("pre-cancelled download must abort immediately");
        assert!(err.contains("cancelled"), "unexpected error: {err}");
    }
}
