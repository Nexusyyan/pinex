//! Shared AI-First core surface: every capability is defined once here using shared
//! `clap::Args` + `serde::Deserialize` + `schemars::JsonSchema` types and exposed identically
//! through the CLI (`--json`) and the official `rmcp` stdio MCP server.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use pinex_core::config::{
    ImageFormat, LanguageSetting, OcrEnginePreference, PinDoubleClickAction, PinScrollAction,
    RecordFormat, ThemeSetting, config_path_in, log_dir_in,
};
use pinex_core::history::HistoryStore;
use pinex_core::image_buf::RgbaBuffer;
use pinex_ocr::{OcrEngineMode, OcrImageFormat, OcrRequest};
use pinex_scroll::ScrollCaptureMode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zip::write::SimpleFileOptions;

use crate::logging::{
    LOG_FILE_PREFIX, inspect_profile_instance, redact_home_paths, redact_sensitive_text,
};
use crate::ocr_models::OcrModelManager;
use crate::state::{HostAppConfig, load_host_config_from, save_host_config_to};
use crate::updater::{
    GITHUB_LATEST_RELEASE_API_URL, RELEASES_PAGE_URL, UPDATE_APPLY_RESULT_FILENAME,
    UpdateApplyResult, UpdaterManager,
};

/// Maximum image file size accepted by headless `ocr recognize` (64 MiB).
const MAX_CLI_OCR_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

/// Machine-readable error envelope shared by CLI `--json` and MCP tool results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppError {
    pub code: &'static str,
    pub message: String,
    /// Concrete next step an agent or human should take to recover.
    pub hint: String,
}

impl AppError {
    #[must_use]
    pub fn new(
        code: &'static str,
        message: impl Into<String>,
        hint: impl Into<String>,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            hint: hint.into(),
        }
    }

    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({ "ok": false, "error": self })
    }
}

/// Unified result alias for all shared agent/CLI core capabilities.
pub type AppResult = Result<Value, AppError>;

/// Execution surface recorded on every `target: "audit"` log event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Cli,
    #[cfg(feature = "mcp")]
    Mcp,
    #[allow(dead_code)]
    Gui,
}

impl Source {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Source::Cli => "cli",
            #[cfg(feature = "mcp")]
            Source::Mcp => "mcp",
            Source::Gui => "gui",
        }
    }
}

fn default_tail_lines() -> usize {
    50
}

fn default_history_limit() -> usize {
    50
}

fn default_true() -> bool {
    true
}

/// Parameters for tailing recent structured JSONL logs (`pinex logs` / MCP `tail_logs`).
#[derive(Debug, Clone, clap::Args, Deserialize, JsonSchema)]
pub struct TailLogs {
    /// Number of most recent log lines to return (1-500).
    #[arg(long, default_value_t = 50)]
    #[serde(default = "default_tail_lines")]
    pub lines: usize,
}

/// Parameters for generating a redacted offline diagnostic bundle (`pinex debug-bundle`).
#[derive(Debug, Clone, clap::Args, Deserialize, JsonSchema)]
pub struct DebugBundleArgs {
    /// Output zip file path where the redacted diagnostic bundle will be written.
    #[arg(long)]
    pub out: PathBuf,
    /// Preview bundle contents without writing any file to disk.
    #[arg(long)]
    #[serde(default)]
    pub dry_run: bool,
}

/// Parameters for listing opt-in local screenshot history (`pinex history list` / MCP `list_history`).
#[derive(Debug, Clone, clap::Args, Deserialize, JsonSchema)]
pub struct HistoryListArgs {
    /// Maximum number of history entries to return (1-500).
    #[arg(long, default_value_t = 50)]
    #[serde(default = "default_history_limit")]
    pub limit: usize,
}

/// Parameters for destructively clearing local screenshot history (`pinex history clear` / MCP `clear_history`).
#[derive(Debug, Clone, clap::Args, Deserialize, JsonSchema)]
pub struct ClearHistoryArgs {
    /// Explicit confirmation required for destructive history deletion.
    #[arg(long)]
    #[serde(default)]
    pub confirm: bool,
    /// Preview how many entries would be removed without deleting anything.
    #[arg(long)]
    #[serde(default)]
    pub dry_run: bool,
}

/// Parameters for offline OCR + QR recognition on a local image file (`pinex ocr recognize` / MCP `recognize_image`).
#[derive(Debug, Clone, clap::Args, Deserialize, JsonSchema)]
pub struct OcrRecognizeArgs {
    /// Path to a local PNG, JPEG, or WebP image file to recognize.
    #[arg(long)]
    pub image: PathBuf,
    /// Also detect and decode QR codes in the image (default: true).
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    #[serde(default = "default_true")]
    pub detect_qr: bool,
}

/// Parameters for safely updating Pinex settings (`pinex config set` / MCP `update_config`).
#[derive(Debug, Clone, Default, clap::Args, Deserialize, JsonSchema)]
pub struct UpdateConfigArgs {
    /// UI language preference: `auto`, `en`, or `zh-CN`.
    #[arg(long)]
    #[serde(default)]
    pub language: Option<String>,
    /// UI color theme: `system`, `light`, or `dark`.
    #[arg(long)]
    #[serde(default)]
    pub theme: Option<String>,
    /// Start Pinex tray host automatically at OS login (`true` or `false`).
    #[arg(long)]
    #[serde(default)]
    pub launch_at_login: Option<bool>,
    /// Quietly check GitHub Releases for updates on startup (`true` or `false`).
    #[arg(long)]
    #[serde(default)]
    pub auto_check_updates: Option<bool>,
    /// Default quick-save image format: `png`, `jpeg`, or `webp`.
    #[arg(long)]
    #[serde(default)]
    pub output_format: Option<String>,
    /// JPEG encoder quality (1-100).
    #[arg(long)]
    #[serde(default)]
    pub jpeg_quality: Option<u8>,
    /// Keep clipboard writes free of concealed/transient markers for Palex (`true` or `false`).
    #[arg(long)]
    #[serde(default)]
    pub palex_compatible_clipboard: Option<bool>,
    /// Enable opt-in local screenshot history ring (`true` or `false`).
    #[arg(long)]
    #[serde(default)]
    pub history_enabled: Option<bool>,
    /// Maximum history items retained (1-500).
    #[arg(long)]
    #[serde(default)]
    pub history_max_items: Option<usize>,
    /// Maximum history disk budget in MiB (1-2048).
    #[arg(long)]
    #[serde(default)]
    pub history_max_disk_mb: Option<u64>,
    /// Preferred OCR backend: `auto`, `native`, or `ppocr_v5`.
    #[arg(long)]
    #[serde(default)]
    pub ocr_engine: Option<String>,
    /// Enable QR code detection during OCR (`true` or `false`).
    #[arg(long)]
    #[serde(default)]
    pub detect_qr: Option<bool>,
    /// Scrolling capture mode: `auto` or `manual`.
    #[arg(long)]
    #[serde(default)]
    pub scroll_mode: Option<String>,
    /// Screen recording format: `mp4` or `gif`.
    #[arg(long)]
    #[serde(default)]
    pub record_format: Option<String>,
    /// Screen recording frame rate (1-120).
    #[arg(long)]
    #[serde(default)]
    pub record_fps: Option<u32>,
    /// Default floating pin opacity (0.15-1.0).
    #[arg(long)]
    #[serde(default)]
    pub default_opacity: Option<f32>,
    /// Mouse wheel action over floating pins: `zoom` or `opacity`.
    #[arg(long)]
    #[serde(default)]
    pub pin_scroll_action: Option<String>,
    /// Double-click action on floating pins: `close` or `collapse`.
    #[arg(long)]
    #[serde(default)]
    pub pin_double_click_action: Option<String>,
    /// Preview the config diff without writing `config.json`.
    #[arg(long)]
    #[serde(default)]
    pub dry_run: bool,
}

/// Core Pinex service backing CLI `--json` subcommands and the `rmcp` MCP server.
pub struct PinexCore {
    profile: PathBuf,
    portable_mode: bool,
    from_env: bool,
}

impl PinexCore {
    /// Opens (and creates if needed) an isolated or active Pinex profile directory.
    pub fn open(profile: &Path, portable_mode: bool, from_env: bool) -> Result<Self, AppError> {
        fs::create_dir_all(profile).map_err(|err| {
            AppError::new(
                "PROFILE_UNAVAILABLE",
                format!("cannot create profile directory '{}': {err}", profile.display()),
                "Pass a writable directory via --profile <DIR> or PINEX_PROFILE.",
            )
        })?;
        Ok(Self {
            profile: profile.to_path_buf(),
            portable_mode,
            from_env,
        })
    }

    #[must_use]
    pub fn profile_dir(&self) -> &Path {
        &self.profile
    }

    #[must_use]
    pub fn log_dir(&self) -> PathBuf {
        log_dir_in(&self.profile)
    }

    fn load_config_strict(&self) -> Result<HostAppConfig, AppError> {
        let path = config_path_in(&self.profile);
        if !path.exists() {
            return Ok(HostAppConfig::default());
        }
        let raw = fs::read_to_string(&path).map_err(|err| {
            AppError::new(
                "STORAGE_READ_FAILED",
                format!("failed to read '{}': {err}", path.display()),
                "Run `pinex doctor --json` to inspect profile permissions.",
            )
        })?;
        let parsed: HostAppConfig = serde_json::from_str(&raw).map_err(|err| {
            AppError::new(
                "STORAGE_CORRUPT",
                format!("config file '{}' is corrupt: {err}", path.display()),
                "Restore config.json from backup or delete it to regenerate defaults.",
            )
        })?;
        Ok(parsed.sanitized())
    }

    /// Fast, read-only self-diagnostics (`pinex doctor --json` / MCP `doctor`).
    pub fn doctor(&self) -> AppResult {
        let mut checks: Vec<Value> = Vec::new();

        // 1. Profile directory writability probe.
        let probe = self
            .profile
            .join(format!(".pinex-doctor-probe-{}", std::process::id()));
        let profile_writable = fs::write(&probe, b"ok").and_then(|_| fs::remove_file(&probe));
        checks.push(json!({
            "id": "profile_writable",
            "ok": profile_writable.is_ok(),
            "detail": match &profile_writable {
                Ok(()) => format!("writable ({})", self.profile.display()),
                Err(err) => format!("not writable: {err}"),
            },
            "hint": "Fix directory permissions or choose another writable directory via --profile <DIR>.",
        }));

        // 2. JSONL log directory writability probe.
        let log_dir = self.log_dir();
        let log_probe = log_dir.join(format!(".pinex-log-probe-{}", std::process::id()));
        let log_writable = fs::create_dir_all(&log_dir)
            .and_then(|_| fs::write(&log_probe, b"ok"))
            .and_then(|_| fs::remove_file(&log_probe));
        checks.push(json!({
            "id": "log_dir_writable",
            "ok": log_writable.is_ok(),
            "detail": match &log_writable {
                Ok(()) => format!("writable ({})", log_dir.display()),
                Err(err) => format!("not writable: {err}"),
            },
            "hint": "Ensure the profile logs subdirectory is writable for daily JSONL telemetry.",
        }));

        // 3. Config file validity.
        let cfg_path = config_path_in(&self.profile);
        let cfg_res = self.load_config_strict();
        checks.push(json!({
            "id": "config_valid",
            "ok": cfg_res.is_ok(),
            "detail": match &cfg_res {
                Ok(_) if cfg_path.exists() => "valid config.json".to_string(),
                Ok(_) => "using built-in defaults (config.json not yet written)".to_string(),
                Err(err) => err.message.clone(),
            },
            "hint": "Fix or back up config.json, or launch Pinex to auto-backup corrupt config.",
        }));

        // 4. OS screen capture & accessibility permissions probe.
        let perms = pinex_capture::default_backend().check_permissions();
        let perm_detail = if cfg!(target_os = "macos") {
            format!(
                "screen_recording={}, accessibility={}",
                perms.screen_recording, perms.accessibility
            )
        } else {
            "Windows capture and DWM bounds active (no separate TCC prompt required)".to_string()
        };
        let perm_hint = if cfg!(target_os = "macos") && !perms.screen_recording {
            "Grant Screen Recording in System Settings > Privacy & Security > Screen Recording for interactive capture."
        } else if cfg!(target_os = "macos") && !perms.accessibility {
            "Optionally enable Accessibility for UI sub-element snapping and auto-scroll."
        } else {
            "Permissions ready."
        };
        checks.push(json!({
            "id": "permissions",
            "ok": true,
            "detail": perm_detail,
            "hint": perm_hint,
        }));

        // 5. OCR engine & optional PP-OCRv5 model pack readiness.
        let ocr_mgr = OcrModelManager::new(&self.profile);
        let ocr_snap = ocr_mgr.snapshot();
        let native_ocr = if cfg!(target_os = "macos") {
            "apple_vision"
        } else if cfg!(target_os = "windows") {
            "windows_winrt"
        } else {
            "qr_only"
        };
        let ocr_detail = if cfg!(target_os = "windows") {
            format!(
                "native={native_ocr}, ppocr_v5_installed={}, bytes={}",
                ocr_snap.installed, ocr_snap.installed_bytes
            )
        } else {
            format!("native={native_ocr} (built-in OS OCR ready)")
        };
        checks.push(json!({
            "id": "ocr_engine",
            "ok": true,
            "detail": ocr_detail,
            "hint": if cfg!(target_os = "windows") && !ocr_snap.installed {
                "Optional: download the enhanced PP-OCRv5 ONNX pack in Settings > OCR & Scroll for higher CJK accuracy."
            } else {
                "Offline OCR engine ready."
            },
        }));

        // 6. In-app self-update channel & macOS translocation / portable preflight.
        let updater_mgr = UpdaterManager::new(env!("CARGO_PKG_VERSION"), self.portable_mode);
        let upd_snap = updater_mgr.snapshot();
        let upd_detail = match &upd_snap.install_block_reason {
            Some(reason) => format!(
                "endpoint={GITHUB_LATEST_RELEASE_API_URL}, in_app_install=false ({reason})"
            ),
            None => format!(
                "endpoint={GITHUB_LATEST_RELEASE_API_URL}, in_app_install=true, portable_mode={}",
                self.portable_mode
            ),
        };
        checks.push(json!({
            "id": "updater_channel",
            "ok": true,
            "detail": upd_detail,
            "hint": upd_snap
                .install_block_reason
                .as_deref()
                .unwrap_or("Updater channel configured; verify releases at GitHub Releases."),
        }));

        let healthy = checks.iter().all(|c| c["ok"] == true);
        Ok(json!({
            "healthy": healthy,
            "version": env!("CARGO_PKG_VERSION"),
            "os": current_os_name(),
            "arch": std::env::consts::ARCH,
            "profile": self.profile.display().to_string(),
            "portable_mode": self.portable_mode,
            "permissions": {
                "screen_recording": perms.screen_recording,
                "accessibility": perms.accessibility,
            },
            "checks": checks,
        }))
    }

    /// Read-only runtime & configuration snapshot (`pinex status --json` / MCP `status`).
    pub fn status(&self) -> AppResult {
        let cfg = self.load_config_strict()?;
        let ocr_mgr = OcrModelManager::new(&self.profile);
        let ocr_snap = ocr_mgr.snapshot();
        let hist = HistoryStore::new(&self.profile, cfg.core.history.clone());
        let history_count = hist.list_entries().map(|v| v.len()).unwrap_or(0);
        let updater_mgr = UpdaterManager::new(env!("CARGO_PKG_VERSION"), self.portable_mode);
        let upd_snap = updater_mgr.snapshot();
        let live_lock = inspect_profile_instance(&self.profile);
        let last_apply_result = read_last_update_result_readonly(&self.profile);
        let last_error = self.find_last_error_from_logs();

        let redacted_save_dir = cfg
            .core
            .output
            .save_dir
            .as_deref()
            .map(|p| redact_home_paths(&redact_sensitive_text(p)));

        let window_tray_state = match live_lock {
            Some(meta) => json!({
                "mode": "resident",
                "resident_daemon_running": true,
                "pid": meta.pid,
                "active_pins": meta.active_pins,
                "settings_webview_open": meta.settings_webview_open,
                "recording": meta.recording,
            }),
            None => json!({
                "mode": "headless",
                "resident_daemon_running": false,
                "pid": Value::Null,
                "active_pins": 0,
                "settings_webview_open": false,
                "recording": false,
            }),
        };

        Ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "os": current_os_name(),
            "arch": std::env::consts::ARCH,
            "profile": self.profile.display().to_string(),
            "portable_mode": self.portable_mode,
            "isolated_env": self.from_env,
            "log_dir": self.log_dir().display().to_string(),
            "config": {
                "language": cfg.core.language,
                "theme": cfg.core.theme,
                "launch_at_login": cfg.core.launch_at_login,
                "auto_check_updates": cfg.core.auto_check_updates,
                "output_format": cfg.core.output.format,
                "jpeg_quality": cfg.core.output.jpeg_quality,
                "save_dir": redacted_save_dir,
                "palex_compatible_clipboard": cfg.core.output.palex_compatible_clipboard,
                "history_enabled": cfg.core.history.enabled,
                "history_max_items": cfg.core.history.max_items,
                "ocr_engine": cfg.core.ocr.engine,
                "detect_qr": cfg.core.ocr.detect_qr,
                "scroll_mode": cfg.scroll.mode,
                "record_format": cfg.core.record.format,
                "record_fps": cfg.core.record.fps,
            },
            "window_tray_state": window_tray_state,
            "ocr": {
                "native_engine": if cfg!(target_os = "macos") { "apple_vision" } else if cfg!(target_os = "windows") { "windows_winrt" } else { "qr_only" },
                "ppocr_v5_supported": ocr_snap.supported,
                "ppocr_v5_installed": ocr_snap.installed,
                "ppocr_v5_bytes": ocr_snap.installed_bytes,
                "phase": ocr_snap.phase,
            },
            "history": {
                "enabled": cfg.core.history.enabled,
                "count": history_count,
                "max_items": cfg.core.history.max_items,
            },
            "updater": {
                "current_version": upd_snap.current_version,
                "can_install_in_app": upd_snap.can_install_in_app,
                "install_block_reason": upd_snap.install_block_reason,
                "releases_url": RELEASES_PAGE_URL,
                "last_apply_result": last_apply_result,
            },
            "last_error": last_error,
        }))
    }

    /// Returns the most recent JSONL log entries parsed as JSON (`pinex logs` / MCP `tail_logs`).
    pub fn tail_logs(&self, req: &TailLogs) -> AppResult {
        let n = req.lines.clamp(1, 500);
        let log_dir = self.log_dir();
        let files = collect_sorted_log_files(&log_dir);
        let mut lines: Vec<Value> = Vec::new();
        for file in files.iter().rev() {
            let text = fs::read_to_string(file).unwrap_or_default();
            for line in text.lines().rev() {
                if lines.len() >= n {
                    break;
                }
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let clean = redact_sensitive_text(trimmed);
                lines.push(
                    serde_json::from_str(&clean).unwrap_or_else(|_| json!({ "raw": clean })),
                );
            }
            if lines.len() >= n {
                break;
            }
        }
        lines.reverse();
        Ok(json!({
            "log_dir": log_dir.display().to_string(),
            "count": lines.len(),
            "lines": lines,
        }))
    }

    /// Creates a redacted `.zip` diagnostic bundle containing version info, `doctor`, `status`,
    /// redacted `config.json`, and redacted daily JSONL logs.
    pub fn create_debug_bundle(&self, req: &DebugBundleArgs, source: Source) -> AppResult {
        if req.out.as_os_str().is_empty() {
            return Err(AppError::new(
                "INVALID_ARGUMENT",
                "output path --out cannot be empty",
                "Provide a destination .zip path via --out <path/to/bundle.zip>.",
            ));
        }

        let log_files = collect_sorted_log_files(&self.log_dir());
        let mut planned_entries = vec![
            "version.json".to_string(),
            "doctor.json".to_string(),
            "status.json".to_string(),
            "config.redacted.json".to_string(),
        ];
        for lf in &log_files {
            if let Some(name) = lf.file_name().and_then(|s| s.to_str()) {
                planned_entries.push(format!("logs/{name}"));
            }
        }

        if req.dry_run {
            return Ok(json!({
                "dry_run": true,
                "out": req.out.display().to_string(),
                "would_include": planned_entries,
            }));
        }

        if let Some(parent) = req.out.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| {
                AppError::new(
                    "STORAGE_WRITE_FAILED",
                    format!("failed to create parent directory '{}': {err}", parent.display()),
                    "Pass a writable output path via --out <path>.",
                )
            })?;
        }

        let version_json = serde_json::to_string_pretty(&json!({
            "name": "pinex",
            "version": env!("CARGO_PKG_VERSION"),
            "os": current_os_name(),
            "arch": std::env::consts::ARCH,
            "portable_mode": self.portable_mode,
            "generated_at_ms": now_epoch_ms(),
        }))
        .unwrap_or_default();

        let doctor_val = self.doctor()?;
        let status_val = self.status()?;
        let doctor_text = redact_home_paths(&redact_sensitive_text(
            &serde_json::to_string_pretty(&doctor_val).unwrap_or_default(),
        ));
        let status_text = redact_home_paths(&redact_sensitive_text(
            &serde_json::to_string_pretty(&status_val).unwrap_or_default(),
        ));

        let cfg_text = match load_host_config_from(&self.profile) {
            Ok(cfg) => {
                let raw = serde_json::to_string_pretty(&cfg).unwrap_or_default();
                redact_home_paths(&redact_sensitive_text(&raw))
            }
            Err(err) => json!({ "error": redact_home_paths(&redact_sensitive_text(&err)) })
                .to_string(),
        };

        let out_file = File::create(&req.out).map_err(|err| {
            AppError::new(
                "STORAGE_WRITE_FAILED",
                format!("failed to create bundle '{}': {err}", req.out.display()),
                "Choose a writable destination path via --out <path.zip>.",
            )
        })?;
        let mut writer = zip::ZipWriter::new(out_file);
        let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

        let write_entry = |zw: &mut zip::ZipWriter<File>, name: &str, body: &str| -> Result<(), AppError> {
            zw.start_file(name, opts).map_err(|err| {
                AppError::new("INTERNAL", format!("zip start error for {name}: {err}"), "Retry with a valid output path.")
            })?;
            zw.write_all(body.as_bytes()).map_err(|err| {
                AppError::new("STORAGE_WRITE_FAILED", format!("zip write error for {name}: {err}"), "Verify free disk space and retry.")
            })?;
            Ok(())
        };

        write_entry(&mut writer, "version.json", &version_json)?;
        write_entry(&mut writer, "doctor.json", &doctor_text)?;
        write_entry(&mut writer, "status.json", &status_text)?;
        write_entry(&mut writer, "config.redacted.json", &cfg_text)?;

        for lf in &log_files {
            if let Some(name) = lf.file_name().and_then(|s| s.to_str()) {
                let raw = fs::read_to_string(lf).unwrap_or_default();
                let clean = redact_home_paths(&redact_sensitive_text(&raw));
                write_entry(&mut writer, &format!("logs/{name}"), &clean)?;
            }
        }

        writer.finish().map_err(|err| {
            AppError::new(
                "STORAGE_WRITE_FAILED",
                format!("failed to finalize debug bundle: {err}"),
                "Verify free disk space and retry.",
            )
        })?;

        let bytes = fs::metadata(&req.out).map(|m| m.len()).unwrap_or(0);
        tracing::info!(
            target: "audit",
            source = source.as_str(),
            action = "create_debug_bundle",
            path = %req.out.display(),
            files = planned_entries.len(),
            bytes
        );

        Ok(json!({
            "path": req.out.display().to_string(),
            "files": planned_entries,
            "bytes": bytes,
        }))
    }

    /// Returns the full sanitized `HostAppConfig` (`pinex config get` / MCP `get_config`).
    pub fn get_config(&self) -> AppResult {
        let cfg = self.load_config_strict()?;
        serde_json::to_value(cfg).map_err(|err| {
            AppError::new(
                "INTERNAL",
                format!("failed to serialize config: {err}"),
                "Run `pinex doctor --json` to inspect configuration state.",
            )
        })
    }

    /// Validates and updates Pinex configuration atomically with `dry_run` preview and audit logs.
    pub fn update_config(&self, req: &UpdateConfigArgs, source: Source) -> AppResult {
        let mut cfg = self.load_config_strict()?;
        let mut changed: Vec<&'static str> = Vec::new();

        if let Some(ref raw) = req.language {
            cfg.core.language = match raw.trim().to_ascii_lowercase().as_str() {
                "auto" => LanguageSetting::Auto,
                "en" => LanguageSetting::En,
                "zh-cn" | "zh_cn" | "zh" => LanguageSetting::ZhCn,
                _ => {
                    return Err(AppError::new(
                        "INVALID_ARGUMENT",
                        format!("invalid language '{raw}'"),
                        "Use one of: auto, en, zh-CN.",
                    ));
                }
            };
            changed.push("language");
        }

        if let Some(ref raw) = req.theme {
            cfg.core.theme = match raw.trim().to_ascii_lowercase().as_str() {
                "system" => ThemeSetting::System,
                "light" => ThemeSetting::Light,
                "dark" => ThemeSetting::Dark,
                _ => {
                    return Err(AppError::new(
                        "INVALID_ARGUMENT",
                        format!("invalid theme '{raw}'"),
                        "Use one of: system, light, dark.",
                    ));
                }
            };
            changed.push("theme");
        }

        if let Some(val) = req.launch_at_login {
            cfg.core.launch_at_login = val;
            changed.push("launch_at_login");
        }
        if let Some(val) = req.auto_check_updates {
            cfg.core.auto_check_updates = val;
            changed.push("auto_check_updates");
        }

        if let Some(ref raw) = req.output_format {
            cfg.core.output.format = ImageFormat::from_extension(raw).ok_or_else(|| {
                AppError::new(
                    "INVALID_ARGUMENT",
                    format!("invalid output_format '{raw}'"),
                    "Use one of: png, jpeg, webp.",
                )
            })?;
            changed.push("output_format");
        }

        if let Some(q) = req.jpeg_quality {
            if !(1..=100).contains(&q) {
                return Err(AppError::new(
                    "INVALID_ARGUMENT",
                    format!("jpeg_quality {q} is out of range (1-100)"),
                    "Retry with --jpeg-quality between 1 and 100.",
                ));
            }
            cfg.core.output.jpeg_quality = q;
            changed.push("jpeg_quality");
        }

        if let Some(val) = req.palex_compatible_clipboard {
            cfg.core.output.palex_compatible_clipboard = val;
            changed.push("palex_compatible_clipboard");
        }
        if let Some(val) = req.history_enabled {
            cfg.core.history.enabled = val;
            changed.push("history_enabled");
        }
        if let Some(val) = req.history_max_items {
            if !(1..=500).contains(&val) {
                return Err(AppError::new(
                    "INVALID_ARGUMENT",
                    format!("history_max_items {val} is out of range (1-500)"),
                    "Retry with a value between 1 and 500.",
                ));
            }
            cfg.core.history.max_items = val;
            changed.push("history_max_items");
        }
        if let Some(val) = req.history_max_disk_mb {
            if !(1..=2048).contains(&val) {
                return Err(AppError::new(
                    "INVALID_ARGUMENT",
                    format!("history_max_disk_mb {val} is out of range (1-2048)"),
                    "Retry with a value between 1 and 2048.",
                ));
            }
            cfg.core.history.max_disk_mb = val;
            changed.push("history_max_disk_mb");
        }

        if let Some(ref raw) = req.ocr_engine {
            cfg.core.ocr.engine = match raw.trim().to_ascii_lowercase().as_str() {
                "auto" => OcrEnginePreference::Auto,
                "native" => OcrEnginePreference::Native,
                "ppocr_v5" | "pp_ocr_v5" | "ppocr-v5" => OcrEnginePreference::PpOcrV5,
                _ => {
                    return Err(AppError::new(
                        "INVALID_ARGUMENT",
                        format!("invalid ocr_engine '{raw}'"),
                        "Use one of: auto, native, ppocr_v5.",
                    ));
                }
            };
            changed.push("ocr_engine");
        }
        if let Some(val) = req.detect_qr {
            cfg.core.ocr.detect_qr = val;
            changed.push("detect_qr");
        }

        if let Some(ref raw) = req.scroll_mode {
            cfg.scroll.mode = match raw.trim().to_ascii_lowercase().as_str() {
                "auto" => ScrollCaptureMode::Auto,
                "manual" => ScrollCaptureMode::Manual,
                _ => {
                    return Err(AppError::new(
                        "INVALID_ARGUMENT",
                        format!("invalid scroll_mode '{raw}'"),
                        "Use one of: auto, manual.",
                    ));
                }
            };
            changed.push("scroll_mode");
        }

        if let Some(ref raw) = req.record_format {
            cfg.core.record.format = match raw.trim().to_ascii_lowercase().as_str() {
                "mp4" => RecordFormat::Mp4,
                "gif" => RecordFormat::Gif,
                _ => {
                    return Err(AppError::new(
                        "INVALID_ARGUMENT",
                        format!("invalid record_format '{raw}'"),
                        "Use one of: mp4, gif.",
                    ));
                }
            };
            changed.push("record_format");
        }
        if let Some(fps) = req.record_fps {
            if !(1..=120).contains(&fps) {
                return Err(AppError::new(
                    "INVALID_ARGUMENT",
                    format!("record_fps {fps} is out of range (1-120)"),
                    "Retry with record_fps between 1 and 120.",
                ));
            }
            cfg.core.record.fps = fps;
            changed.push("record_fps");
        }
        if let Some(op) = req.default_opacity {
            if !op.is_finite() || !(0.15..=1.0).contains(&op) {
                return Err(AppError::new(
                    "INVALID_ARGUMENT",
                    format!("default_opacity {op} is out of range (0.15-1.0)"),
                    "Retry with default_opacity between 0.15 and 1.0.",
                ));
            }
            cfg.core.pin.default_opacity = op;
            changed.push("default_opacity");
        }
        if let Some(ref raw) = req.pin_scroll_action {
            cfg.core.pin.scroll_action = match raw.trim().to_ascii_lowercase().as_str() {
                "zoom" => PinScrollAction::Zoom,
                "opacity" => PinScrollAction::Opacity,
                _ => {
                    return Err(AppError::new(
                        "INVALID_ARGUMENT",
                        format!("invalid pin_scroll_action '{raw}'"),
                        "Use one of: zoom, opacity.",
                    ));
                }
            };
            changed.push("pin_scroll_action");
        }
        if let Some(ref raw) = req.pin_double_click_action {
            cfg.core.pin.double_click_action = match raw.trim().to_ascii_lowercase().as_str() {
                "close" => PinDoubleClickAction::Close,
                "collapse" => PinDoubleClickAction::Collapse,
                _ => {
                    return Err(AppError::new(
                        "INVALID_ARGUMENT",
                        format!("invalid pin_double_click_action '{raw}'"),
                        "Use one of: close, collapse.",
                    ));
                }
            };
            changed.push("pin_double_click_action");
        }

        if changed.is_empty() {
            return Err(AppError::new(
                "INVALID_ARGUMENT",
                "no configuration fields were provided to update",
                "Specify at least one setting (e.g. --theme dark or --jpeg-quality 90).",
            ));
        }

        let clean = cfg.sanitized();
        if req.dry_run {
            return Ok(json!({
                "dry_run": true,
                "changed_fields": changed,
                "preview": clean,
            }));
        }

        let saved = save_host_config_to(&self.profile, &clean).map_err(|err| {
            AppError::new(
                "STORAGE_WRITE_FAILED",
                err,
                "Run `pinex doctor --json` to verify profile directory permissions.",
            )
        })?;

        let fields_csv = changed.join(",");
        tracing::info!(
            target: "audit",
            source = source.as_str(),
            action = "update_config",
            fields = %fields_csv
        );

        Ok(json!({
            "updated": true,
            "changed_fields": changed,
            "config": saved,
        }))
    }

    /// Lists archived opt-in screenshot history entries (`pinex history list` / MCP `list_history`).
    pub fn list_history(&self, req: &HistoryListArgs) -> AppResult {
        let cfg = self.load_config_strict()?;
        let limit = req.limit.clamp(1, 500);
        let store = HistoryStore::new(&self.profile, cfg.core.history.clone());
        let mut entries = store.list_entries().map_err(|err| {
            AppError::new(
                "STORAGE_READ_FAILED",
                err.to_string(),
                "Run `pinex doctor --json` to inspect profile storage.",
            )
        })?;
        let total = entries.len();
        entries.truncate(limit);
        Ok(json!({
            "enabled": cfg.core.history.enabled,
            "total": total,
            "items": entries,
        }))
    }

    /// Destructively clears archived history entries (`pinex history clear` / MCP `clear_history`).
    /// Requires explicit `confirm: true` unless `dry_run: true`.
    pub fn clear_history(&self, req: &ClearHistoryArgs, source: Source) -> AppResult {
        let cfg = self.load_config_strict()?;
        let store = HistoryStore::new(&self.profile, cfg.core.history.clone());
        let current_count = store.list_entries().map(|v| v.len()).unwrap_or(0);

        if req.dry_run {
            return Ok(json!({
                "dry_run": true,
                "would_clear_items": current_count,
            }));
        }

        if !req.confirm {
            return Err(AppError::new(
                "CONFIRMATION_REQUIRED",
                "clearing screenshot history is destructive and requires explicit confirmation",
                "Re-run with confirm=true (CLI: `pinex history clear --confirm`) or pass dry_run=true to preview.",
            ));
        }

        store.clear().map_err(|err| {
            AppError::new(
                "STORAGE_WRITE_FAILED",
                err.to_string(),
                "Run `pinex doctor --json` to verify profile permissions.",
            )
        })?;

        tracing::info!(
            target: "audit",
            source = source.as_str(),
            action = "clear_history",
            cleared_items = current_count
        );

        Ok(json!({
            "cleared": true,
            "cleared_items": current_count,
        }))
    }

    /// Returns offline OCR engine and PP-OCRv5 model pack readiness (`pinex ocr status` / MCP `ocr_status`).
    pub fn ocr_status(&self) -> AppResult {
        let cfg = self.load_config_strict()?;
        let mgr = OcrModelManager::new(&self.profile);
        let snap = mgr.snapshot();
        Ok(json!({
            "configured_engine": cfg.core.ocr.engine,
            "preferred_languages": cfg.core.ocr.preferred_languages,
            "detect_qr": cfg.core.ocr.detect_qr,
            "worker_idle_ttl_secs": cfg.core.ocr.worker_idle_ttl_secs,
            "native_engine": if cfg!(target_os = "macos") { "apple_vision" } else if cfg!(target_os = "windows") { "windows_winrt" } else { "qr_only" },
            "ppocr_v5": snap,
        }))
    }

    /// Runs offline OCR + optional QR decoding on a local image file (`pinex ocr recognize` / MCP `recognize_image`).
    pub fn recognize_image(&self, req: &OcrRecognizeArgs) -> AppResult {
        let meta = fs::metadata(&req.image).map_err(|err| {
            AppError::new(
                "NOT_FOUND",
                format!("image file '{}' is not accessible: {err}", req.image.display()),
                "Pass a readable path to an existing PNG, JPEG, or WebP image file.",
            )
        })?;
        if !meta.is_file() {
            return Err(AppError::new(
                "INVALID_ARGUMENT",
                format!("'{}' is not a regular file", req.image.display()),
                "Pass a path to an image file, not a directory.",
            ));
        }
        if meta.len() > MAX_CLI_OCR_IMAGE_BYTES {
            return Err(AppError::new(
                "INVALID_ARGUMENT",
                format!(
                    "image file exceeds 64 MiB limit ({} bytes)",
                    meta.len()
                ),
                "Downscale the image below 64 MiB and retry.",
            ));
        }

        let bytes = fs::read(&req.image).map_err(|err| {
            AppError::new(
                "STORAGE_READ_FAILED",
                format!("failed to read '{}': {err}", req.image.display()),
                "Verify read permissions on the image path.",
            )
        })?;
        let rgba = RgbaBuffer::decode_bytes(&bytes).map_err(|err| {
            AppError::new(
                "INVALID_ARGUMENT",
                format!("failed to decode image '{}': {err}", req.image.display()),
                "Provide a valid PNG, JPEG, or WebP image.",
            )
        })?;

        let cfg = self.load_config_strict()?;
        let engine = match cfg.core.ocr.engine {
            OcrEnginePreference::Auto => OcrEngineMode::Auto,
            OcrEnginePreference::Native => OcrEngineMode::Native,
            OcrEnginePreference::PpOcrV5 => OcrEngineMode::PpOcrV5,
        };
        let ocr_mgr = OcrModelManager::new(&self.profile);
        let model_dir = Some(ocr_mgr.model_dir().to_string_lossy().into_owned());
        let ocr_req = OcrRequest {
            width: rgba.width(),
            height: rgba.height(),
            png_bytes: rgba.pixels().to_vec(),
            image_format: OcrImageFormat::RawRgba,
            languages: cfg.core.ocr.preferred_languages,
            detect_qr: req.detect_qr,
            engine,
            model_dir,
        };

        let resp = pinex_ocr::recognize_png(&ocr_req).map_err(|err| {
            AppError::new(
                "OCR_FAILED",
                err.to_string(),
                "Call `ocr_status` or `doctor` to inspect local OCR engine readiness.",
            )
        })?;

        let full_text = resp.full_text();
        Ok(json!({
            "image": req.image.display().to_string(),
            "width": rgba.width(),
            "height": rgba.height(),
            "engine_used": resp.engine_used,
            "elapsed_ms": resp.elapsed_ms,
            "full_text": full_text,
            "blocks": resp.blocks,
            "qr_codes": resp.qr_codes,
        }))
    }

    /// Reports active floating pin telemetry for this profile (`pinex pins status` / MCP `list_pins`).
    pub fn list_pins(&self) -> AppResult {
        match inspect_profile_instance(&self.profile) {
            Some(meta) => Ok(json!({
                "resident_daemon_running": true,
                "pid": meta.pid,
                "active_pins": meta.active_pins,
            })),
            None => Ok(json!({
                "resident_daemon_running": false,
                "pid": Value::Null,
                "active_pins": 0,
                "note": "No resident Pinex GUI daemon is active for this profile.",
            })),
        }
    }

    /// Reports read-only self-update configuration, preflight capability, and last apply receipt
    /// (`pinex update status` / MCP `update_status`). Never swaps binaries mid-MCP session.
    pub fn update_status(&self) -> AppResult {
        let cfg = self.load_config_strict()?;
        let mgr = UpdaterManager::new(env!("CARGO_PKG_VERSION"), self.portable_mode);
        let snap = mgr.snapshot();
        let last_apply_result = read_last_update_result_readonly(&self.profile);
        Ok(json!({
            "current_version": snap.current_version,
            "auto_check_updates": cfg.core.auto_check_updates,
            "portable_mode": self.portable_mode,
            "can_install_in_app": snap.can_install_in_app,
            "install_block_reason": snap.install_block_reason,
            "releases_url": RELEASES_PAGE_URL,
            "api_endpoint": GITHUB_LATEST_RELEASE_API_URL,
            "last_apply_result": last_apply_result,
        }))
    }

    /// Builds a ready-to-paste `mcpServers` JSON snippet pointing at the current executable.
    #[must_use]
    pub fn print_mcp_config(explicit_profile: Option<&Path>) -> Value {
        let exe = std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "pinex".to_string());
        let args: Vec<String> = match explicit_profile {
            Some(dir) => vec![
                "--profile".to_string(),
                dir.display().to_string(),
                "mcp".to_string(),
            ],
            None => vec!["mcp".to_string()],
        };
        json!({
            "mcpServers": {
                "pinex": {
                    "command": exe,
                    "args": args,
                }
            }
        })
    }

    fn find_last_error_from_logs(&self) -> Option<Value> {
        let files = collect_sorted_log_files(&self.log_dir());
        for file in files.iter().rev() {
            let text = fs::read_to_string(file).unwrap_or_default();
            for line in text.lines().rev() {
                let Ok(val) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                let level = val["level"].as_str().unwrap_or("");
                if level.eq_ignore_ascii_case("ERROR") || level.eq_ignore_ascii_case("WARN") {
                    return Some(val);
                }
            }
        }
        None
    }
}

fn current_os_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        std::env::consts::OS
    }
}

fn collect_sorted_log_files(log_dir: &Path) -> Vec<PathBuf> {
    let prefix = format!("{LOG_FILE_PREFIX}.");
    let mut files: Vec<PathBuf> = fs::read_dir(log_dir)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.file_name()
                            .and_then(|s| s.to_str())
                            .is_some_and(|n| n.starts_with(&prefix) || n == LOG_FILE_PREFIX)
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

fn read_last_update_result_readonly(data_dir: &Path) -> Option<UpdateApplyResult> {
    let path = data_dir.join(UPDATE_APPLY_RESULT_FILENAME);
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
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
    fn core_doctor_status_config_dry_run_and_confirm_guards() {
        let dir = tempfile::tempdir().expect("tempdir");
        let core = PinexCore::open(dir.path(), false, true).expect("open core");

        let doc = core.doctor().expect("doctor");
        assert_eq!(doc["healthy"], true);
        assert_eq!(doc["version"], env!("CARGO_PKG_VERSION"));

        let st = core.status().expect("status");
        assert_eq!(st["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(st["window_tray_state"]["resident_daemon_running"], false);

        // dry_run does not write config.json.
        let dry_req = UpdateConfigArgs {
            jpeg_quality: Some(82),
            theme: Some("dark".to_string()),
            dry_run: true,
            ..Default::default()
        };
        let dry_out = core
            .update_config(&dry_req, Source::Cli)
            .expect("dry run config update");
        assert_eq!(dry_out["dry_run"], true);
        assert!(!config_path_in(dir.path()).exists());

        // Invalid range returns INVALID_ARGUMENT with hint.
        let bad_req = UpdateConfigArgs {
            jpeg_quality: Some(0),
            ..Default::default()
        };
        let bad_err = core
            .update_config(&bad_req, Source::Cli)
            .expect_err("invalid jpeg quality");
        assert_eq!(bad_err.code, "INVALID_ARGUMENT");
        assert!(!bad_err.hint.is_empty());

        // Real update writes config.json.
        let real_req = UpdateConfigArgs {
            jpeg_quality: Some(82),
            theme: Some("dark".to_string()),
            ..Default::default()
        };
        let saved = core
            .update_config(&real_req, Source::Cli)
            .expect("save config");
        assert_eq!(saved["updated"], true);
        assert!(config_path_in(dir.path()).exists());

        // Destructive clear_history refuses without confirm: true.
        let unconfirmed = core
            .clear_history(
                &ClearHistoryArgs {
                    confirm: false,
                    dry_run: false,
                },
                Source::Cli,
            )
            .expect_err("clear_history without confirm must refuse");
        assert_eq!(unconfirmed.code, "CONFIRMATION_REQUIRED");

        let confirmed = core
            .clear_history(
                &ClearHistoryArgs {
                    confirm: true,
                    dry_run: false,
                },
                Source::Cli,
            )
            .expect("clear_history with confirm succeeds");
        assert_eq!(confirmed["cleared"], true);

        // Debug bundle writes valid zip with expected entries.
        let zip_path = dir.path().join("pinex-debug.zip");
        let bundle = core
            .create_debug_bundle(
                &DebugBundleArgs {
                    out: zip_path.clone(),
                    dry_run: false,
                },
                Source::Cli,
            )
            .expect("create debug bundle");
        assert!(zip_path.is_file());
        assert!(bundle["bytes"].as_u64().unwrap_or(0) > 0);
    }
}
