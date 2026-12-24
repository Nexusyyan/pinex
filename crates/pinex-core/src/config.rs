//! Serializable application configuration, portable data directory resolution, and atomic I/O.

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{CoreError, CoreResult};

/// Canonical environment variable overriding the isolated profile directory (`--profile`).
pub const ENV_PROFILE: &str = "PINEX_PROFILE";

/// Legacy/alias environment variable overriding the configuration and data directory.
pub const ENV_DATA_DIR: &str = "PINEX_DATA_DIR";

/// Sentinel filename placed next to the executable to activate Portable Mode.
pub const PORTABLE_MARKER_FILE: &str = "portable.json";

/// Subdirectory created alongside the executable when Portable Mode is active.
pub const PORTABLE_DATA_DIR_NAME: &str = "pinex-data";

/// UI language preference.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LanguageSetting {
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "en")]
    En,
    #[serde(rename = "zh-CN")]
    ZhCn,
}

/// UI color theme preference.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeSetting {
    #[default]
    System,
    Light,
    Dark,
}

/// Magnifier color copy format.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorFormat {
    #[default]
    Hex,
    Rgb,
    Hsl,
}

/// Mouse wheel action over an active pinned window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PinScrollAction {
    #[default]
    Zoom,
    Opacity,
}

/// Double-click action over an active pinned window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PinDoubleClickAction {
    #[default]
    Close,
    Collapse,
}

/// Output image file format.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    #[default]
    Png,
    Jpeg,
    Webp,
}

impl ImageFormat {
    /// Lowercase file extension without a leading dot.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
        }
    }

    /// Parses a file extension (with or without leading dot, case-insensitive) into an [`ImageFormat`].
    #[must_use]
    pub fn from_extension(ext: &str) -> Option<Self> {
        let clean = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        match clean.as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "webp" => Some(Self::Webp),
            _ => None,
        }
    }

    /// Detects an [`ImageFormat`] from `path`'s extension, if it is a supported image format.
    #[must_use]
    pub fn from_path(path: &Path) -> Option<Self> {
        path.extension()
            .and_then(|e| e.to_str())
            .and_then(Self::from_extension)
    }

    /// Ensures `path` carries a file extension consistent with `format`.
    ///
    /// - If `path` already ends in an extension matching `format` (e.g. `.jpeg` or `.jpg` for JPEG),
    ///   it is kept unchanged.
    /// - If `path` ends in a different known image extension (e.g. `.png` when JPEG was selected),
    ///   that extension is replaced with `format.extension()`.
    /// - If `path` has no extension or a non-image dot segment (e.g. `release-v1.2`), `.{ext}` is
    ///   appended so user dots in the stem are never truncated.
    #[must_use]
    pub fn ensure_matching_extension(path: PathBuf, format: Self) -> PathBuf {
        match Self::from_path(&path) {
            Some(existing) if existing == format => path,
            Some(_) => {
                let mut updated = path;
                updated.set_extension(format.extension());
                updated
            }
            None => {
                let mut os = path.into_os_string();
                os.push(".");
                os.push(format.extension());
                PathBuf::from(os)
            }
        }
    }

    /// Reconciles a Save-As dialog selection into a final `(path, format)` pair whose file
    /// extension always matches the selected encoder.
    #[must_use]
    pub fn resolve_save_as_target(
        selected_path: PathBuf,
        filter_format: Option<Self>,
        initial_format: Self,
    ) -> (PathBuf, Self) {
        let ext_fmt = Self::from_path(&selected_path);
        let chosen = match (filter_format, ext_fmt) {
            // Explicit filter dropdown change takes priority over a stale suggested extension.
            (Some(filter), _) if filter != initial_format => filter,
            // Otherwise honor an explicit image extension typed by the user.
            (_, Some(ext)) => ext,
            (Some(filter), None) => filter,
            (None, None) => initial_format,
        };
        let final_path = Self::ensure_matching_extension(selected_path, chosen);
        (final_path, chosen)
    }
}

/// Screen recording container format.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecordFormat {
    #[default]
    Mp4,
    Gif,
}

/// Global keyboard shortcuts configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    pub capture_region: String,
    pub capture_last_region: String,
    pub pin_clipboard: String,
    pub toggle_pins_clickthrough: String,
    pub scroll_capture: String,
    pub record_screen: String,
}

impl HotkeyConfig {
    /// Platform-appropriate defaults for macOS.
    #[must_use]
    pub fn defaults_macos() -> Self {
        Self {
            capture_region: "Cmd+Shift+1".to_string(),
            capture_last_region: "Cmd+Shift+2".to_string(),
            pin_clipboard: "Cmd+Shift+P".to_string(),
            toggle_pins_clickthrough: "Cmd+Shift+T".to_string(),
            scroll_capture: "Cmd+Shift+L".to_string(),
            record_screen: "Cmd+Shift+R".to_string(),
        }
    }

    /// Platform-appropriate defaults for Windows and other desktop platforms.
    #[must_use]
    pub fn defaults_windows() -> Self {
        Self {
            capture_region: "Ctrl+Shift+A".to_string(),
            capture_last_region: "Ctrl+Shift+S".to_string(),
            pin_clipboard: "Ctrl+Shift+P".to_string(),
            toggle_pins_clickthrough: "Ctrl+Shift+T".to_string(),
            scroll_capture: "Ctrl+Shift+L".to_string(),
            record_screen: "Ctrl+Shift+R".to_string(),
        }
    }
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::defaults_macos()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self::defaults_windows()
        }
    }
}

/// Region capture and snapping behavior configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureConfig {
    pub window_snap: bool,
    pub element_snap: bool,
    pub magnifier_format: ColorFormat,
    pub copy_on_finish: bool,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            window_snap: true,
            element_snap: true,
            magnifier_format: ColorFormat::Hex,
            copy_on_finish: true,
        }
    }
}

/// Floating pinned image window configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PinConfig {
    pub default_opacity: f32,
    pub scroll_action: PinScrollAction,
    pub double_click_action: PinDoubleClickAction,
    pub compress_idle_after_secs: u64,
    pub show_shadow: bool,
}

impl Default for PinConfig {
    fn default() -> Self {
        Self {
            default_opacity: 1.0,
            scroll_action: PinScrollAction::Zoom,
            double_click_action: PinDoubleClickAction::Close,
            compress_idle_after_secs: 30,
            show_shadow: true,
        }
    }
}

/// File output and Palex-safe clipboard configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputConfig {
    pub save_dir: Option<String>,
    pub filename_template: String,
    pub format: ImageFormat,
    pub jpeg_quality: u8,
    pub palex_compatible_clipboard: bool,
}

impl Default for OutputConfig {
    fn default() -> Self {
        Self {
            save_dir: None,
            filename_template: "pinex_{yyyy}{MM}{dd}_{HH}{mm}{ss}".to_string(),
            format: ImageFormat::Png,
            jpeg_quality: 90,
            palex_compatible_clipboard: true,
        }
    }
}

/// Opt-in local screenshot history ring configuration (disabled by default for zero disk bloat).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryConfig {
    pub enabled: bool,
    pub max_items: usize,
    pub max_disk_mb: u64,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_items: 30,
            max_disk_mb: 64,
        }
    }
}

/// Preferred OCR recognition backend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OcrEnginePreference {
    /// Automatically uses the local PP-OCRv5 ONNX pack when installed, otherwise OS native OCR.
    #[default]
    Auto,
    /// Always uses the built-in OS OCR engine (WinRT on Windows, Apple Vision on macOS).
    Native,
    /// Prefers the local PP-OCRv5 Mobile ONNX pack (falls back to OS native if not installed).
    #[serde(rename = "ppocr_v5", alias = "pp_ocr_v5")]
    PpOcrV5,
}

/// Ephemeral OCR and QR recognition worker configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OcrConfig {
    pub engine: OcrEnginePreference,
    pub preferred_languages: Vec<String>,
    pub worker_idle_ttl_secs: u64,
    pub detect_qr: bool,
}

impl Default for OcrConfig {
    fn default() -> Self {
        Self {
            engine: OcrEnginePreference::Auto,
            preferred_languages: vec!["zh-Hans".to_string(), "en-US".to_string()],
            worker_idle_ttl_secs: 15,
            detect_qr: true,
        }
    }
}

/// Ephemeral screen recording configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordConfig {
    pub format: RecordFormat,
    pub fps: u32,
    pub max_duration_secs: u32,
}

impl Default for RecordConfig {
    fn default() -> Self {
        Self {
            format: RecordFormat::Mp4,
            fps: 30,
            max_duration_secs: 300,
        }
    }
}

fn default_auto_check_updates() -> bool {
    true
}

/// Root persisted application configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub language: LanguageSetting,
    pub theme: ThemeSetting,
    pub launch_at_login: bool,
    #[serde(default = "default_auto_check_updates")]
    pub auto_check_updates: bool,
    pub hotkeys: HotkeyConfig,
    pub capture: CaptureConfig,
    pub pin: PinConfig,
    pub output: OutputConfig,
    pub history: HistoryConfig,
    pub ocr: OcrConfig,
    pub record: RecordConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            language: LanguageSetting::default(),
            theme: ThemeSetting::default(),
            launch_at_login: false,
            auto_check_updates: true,
            hotkeys: HotkeyConfig::default(),
            capture: CaptureConfig::default(),
            pin: PinConfig::default(),
            output: OutputConfig::default(),
            history: HistoryConfig::default(),
            ocr: OcrConfig::default(),
            record: RecordConfig::default(),
        }
    }
}

impl AppConfig {
    /// Clamps numeric fields to safe bounds and restores empty required strings.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.pin.default_opacity = self.pin.default_opacity.clamp(0.15, 1.0);
        self.pin.compress_idle_after_secs = self.pin.compress_idle_after_secs.min(3600);
        self.output.jpeg_quality = self.output.jpeg_quality.clamp(1, 100);
        if self.output.filename_template.trim().is_empty() {
            self.output.filename_template = OutputConfig::default().filename_template;
        }
        self.history.max_items = self.history.max_items.clamp(1, 500);
        self.history.max_disk_mb = self.history.max_disk_mb.clamp(1, 2048);
        self.ocr.worker_idle_ttl_secs = self.ocr.worker_idle_ttl_secs.clamp(1, 300);
        if self.ocr.preferred_languages.is_empty() {
            self.ocr.preferred_languages = OcrConfig::default().preferred_languages;
        }
        self.record.fps = self.record.fps.clamp(1, 120);
        self.record.max_duration_secs = self.record.max_duration_secs.clamp(1, 3600);
        self
    }
}

/// Resolved application data directory and mode metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDirResolution {
    pub path: PathBuf,
    pub portable_mode: bool,
    pub from_env: bool,
}

/// Resolves the active data directory respecting `PINEX_DATA_DIR` and Portable Mode.
pub fn resolve_data_dir() -> CoreResult<PathBuf> {
    Ok(resolve_data_dir_info()?.path)
}

/// Resolves the active data directory along with Portable Mode and env-override metadata.
///
/// Precedence: `PINEX_PROFILE` -> `PINEX_DATA_DIR` -> Portable Mode (`portable.json`) -> OS default.
pub fn resolve_data_dir_info() -> CoreResult<DataDirResolution> {
    let profile_env = env::var(ENV_PROFILE)
        .ok()
        .filter(|s| !s.trim().is_empty());
    let data_dir_env = env::var(ENV_DATA_DIR)
        .ok()
        .filter(|s| !s.trim().is_empty());
    let env_val = profile_env.or(data_dir_env);
    let exe_dir = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    resolve_data_dir_with(env_val.as_deref(), exe_dir.as_deref())
}

/// Returns the daily JSONL log directory inside an active profile/data directory (`<profile>/logs`).
#[must_use]
pub fn log_dir_in(data_dir: &Path) -> PathBuf {
    data_dir.join("logs")
}

/// Returns the profile-scoped desktop single-instance lock file path (`<profile>/pinex.lock`).
#[must_use]
pub fn instance_lock_path_in(data_dir: &Path) -> PathBuf {
    data_dir.join("pinex.lock")
}

/// Deterministic helper for resolving data directory from explicit inputs (testable without global env mutation).
pub fn resolve_data_dir_with(
    env_override: Option<&str>,
    exe_dir: Option<&Path>,
) -> CoreResult<DataDirResolution> {
    if let Some(raw) = env_override {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Ok(DataDirResolution {
                path: PathBuf::from(trimmed),
                portable_mode: false,
                from_env: true,
            });
        }
    }

    if let Some(dir) = exe_dir
        && dir.join(PORTABLE_MARKER_FILE).is_file()
    {
        return Ok(DataDirResolution {
            path: dir.join(PORTABLE_DATA_DIR_NAME),
            portable_mode: true,
            from_env: false,
        });
    }

    let base = default_os_data_dir()?;
    Ok(DataDirResolution {
        path: base,
        portable_mode: false,
        from_env: false,
    })
}

fn default_os_data_dir() -> CoreResult<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = env::var_os("HOME")
            .ok_or_else(|| CoreError::Config("HOME environment variable is unset".to_string()))?;
        Ok(PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("pinex"))
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = env::var_os("APPDATA") {
            return Ok(PathBuf::from(appdata).join("pinex"));
        }
        if let Some(local) = env::var_os("LOCALAPPDATA") {
            return Ok(PathBuf::from(local).join("pinex"));
        }
        Err(CoreError::Config(
            "APPDATA and LOCALAPPDATA environment variables are unset".to_string(),
        ))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if let Some(xdg) = env::var_os("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return Ok(PathBuf::from(xdg).join("pinex"));
        }
        let home = env::var_os("HOME")
            .ok_or_else(|| CoreError::Config("HOME environment variable is unset".to_string()))?;
        Ok(PathBuf::from(home).join(".config").join("pinex"))
    }
}

/// Returns the canonical `config.json` path inside a data directory.
#[must_use]
pub fn config_path_in(data_dir: &Path) -> PathBuf {
    data_dir.join("config.json")
}

/// Loads `config.json` from `data_dir`, returning defaults if the file does not yet exist.
pub fn load_config_from(data_dir: &Path) -> CoreResult<AppConfig> {
    let path = config_path_in(data_dir);
    if !path.exists() {
        return Ok(AppConfig::default());
    }
    let raw = fs::read_to_string(&path)?;
    let parsed: AppConfig = serde_json::from_str(&raw)?;
    Ok(parsed.sanitized())
}

/// Atomically writes `config.json` into `data_dir` via a sibling temporary file and rename.
pub fn save_config_to(data_dir: &Path, config: &AppConfig) -> CoreResult<()> {
    let clean = config.clone().sanitized();
    fs::create_dir_all(data_dir)?;
    let payload = serde_json::to_string_pretty(&clean)?;
    let target = config_path_in(data_dir);
    atomic_write_bytes(&target, payload.as_bytes())
}

/// Loads the application configuration from the resolved active data directory.
pub fn load_config() -> CoreResult<AppConfig> {
    let dir = resolve_data_dir()?;
    load_config_from(&dir)
}

/// Saves the application configuration atomically into the resolved active data directory.
pub fn save_config(config: &AppConfig) -> CoreResult<()> {
    let dir = resolve_data_dir()?;
    save_config_to(&dir, config)
}

/// Atomically replaces `target` with `tmp_path` without ever pre-removing `target`.
///
/// On Windows, uses Win32 `MoveFileExW` with `MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH`
/// so an existing `target` remains intact if the swap fails or the process terminates mid-save.
pub fn replace_file_atomic(tmp_path: &Path, target: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        };

        let src_wide: Vec<u16> = tmp_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let dst_wide: Vec<u16> = target
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: Both pointers reference valid null-terminated UTF-16 slices for the call duration.
        let ok = unsafe {
            MoveFileExW(
                src_wide.as_ptr(),
                dst_wide.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        fs::rename(tmp_path, target)
    }
}

/// Atomically writes bytes to `target` by flushing a temporary sibling file and replacing
/// `target` via `swap_fn` without deleting `target` beforehand.
pub fn atomic_write_bytes_with_swap<F>(target: &Path, bytes: &[u8], swap_fn: F) -> CoreResult<()>
where
    F: FnOnce(&Path, &Path) -> std::io::Result<()>,
{
    let parent = target
        .parent()
        .ok_or_else(|| CoreError::Config(format!("path has no parent: {}", target.display())))?;
    fs::create_dir_all(parent)?;

    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}", Uuid::new_v4()));

    let write_res = (|| -> CoreResult<()> {
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = swap_fn(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(CoreError::Io(err));
    }
    Ok(())
}

/// Atomically writes bytes to `target` by flushing a temporary sibling file and performing an
/// atomic overwrite replacement.
pub fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> CoreResult<()> {
    atomic_write_bytes_with_swap(target, bytes, replace_file_atomic)
}

/// Formats a filename from a template (`{yyyy}`, `{MM}`, `{dd}`, `{HH}`, `{mm}`, `{ss}`)
/// and a UTC Unix timestamp in seconds.
#[must_use]
pub fn format_filename(template: &str, unix_secs: u64, extension: &str) -> String {
    let (year, month, day, hour, minute, second) = unix_secs_to_utc(unix_secs);
    format_filename_parts(template, year, month, day, hour, minute, second, extension)
}

/// Formats a filename using the host OS local wall-clock date/time so saved screenshots and
/// screen recordings match the user's local clock.
#[must_use]
pub fn format_filename_local(template: &str, extension: &str) -> String {
    let (year, month, day, hour, minute, second) = current_local_datetime();
    format_filename_parts(template, year, month, day, hour, minute, second, extension)
}

#[allow(clippy::too_many_arguments)]
fn format_filename_parts(
    template: &str,
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    extension: &str,
) -> String {
    let base = template
        .replace("{yyyy}", &format!("{year:04}"))
        .replace("{MM}", &format!("{month:02}"))
        .replace("{dd}", &format!("{day:02}"))
        .replace("{HH}", &format!("{hour:02}"))
        .replace("{mm}", &format!("{minute:02}"))
        .replace("{ss}", &format!("{second:02}"));

    let sanitized: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = sanitized.trim();
    let stem = if trimmed.is_empty() {
        "pinex_capture"
    } else {
        trimmed
    };
    let ext = extension.trim_start_matches('.');
    format!("{stem}.{ext}")
}

fn current_local_datetime() -> (i64, u32, u32, u32, u32, u32) {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;

        let mut st = SYSTEMTIME {
            wYear: 0,
            wMonth: 0,
            wDayOfWeek: 0,
            wDay: 0,
            wHour: 0,
            wMinute: 0,
            wSecond: 0,
            wMilliseconds: 0,
        };
        // SAFETY: `st` is a valid writable `SYSTEMTIME` struct passed to `GetLocalTime`.
        unsafe {
            GetLocalTime(&mut st);
        }
        if st.wYear >= 1970 && (1..=12).contains(&st.wMonth) && (1..=31).contains(&st.wDay) {
            return (
                i64::from(st.wYear),
                u32::from(st.wMonth),
                u32::from(st.wDay),
                u32::from(st.wHour),
                u32::from(st.wMinute),
                u32::from(st.wSecond),
            );
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        let unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as libc::time_t)
            .unwrap_or(0);
        // SAFETY: zero-initialized `libc::tm` populated by POSIX `localtime_r`.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let res = unsafe { libc::localtime_r(&unix, &mut tm) };
        if !res.is_null() {
            return (
                i64::from(tm.tm_year) + 1900,
                (tm.tm_mon + 1).max(1) as u32,
                tm.tm_mday.max(1) as u32,
                tm.tm_hour.clamp(0, 23) as u32,
                tm.tm_min.clamp(0, 59) as u32,
                tm.tm_sec.clamp(0, 59) as u32,
            );
        }
    }

    let unix_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    unix_secs_to_utc(unix_secs)
}

/// Howard Hinnant civil-from-days algorithm for zero-dependency UTC date decomposition.
fn unix_secs_to_utc(unix_secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (unix_secs / 86_400) as i64;
    let secs_of_day = (unix_secs % 86_400) as u32;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);

    (year, m as u32, d as u32, hour, minute, second)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn default_config_roundtrips_json_and_matches_schema() {
        let cfg = AppConfig::default();
        assert!(!cfg.history.enabled);
        assert_eq!(cfg.history.max_items, 30);
        assert_eq!(cfg.history.max_disk_mb, 64);
        assert_eq!(cfg.ocr.worker_idle_ttl_secs, 15);
        assert!(cfg.ocr.detect_qr);
        assert_eq!(cfg.record.fps, 30);
        assert_eq!(cfg.record.max_duration_secs, 300);

        let json = serde_json::to_string_pretty(&cfg).unwrap();
        assert!(json.contains("\"language\": \"auto\""));
        assert!(json.contains("\"theme\": \"system\""));
        assert!(json.contains("\"palex_compatible_clipboard\": true"));

        let decoded: AppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, cfg);

        let dir = TempDir::new().unwrap();
        assert_eq!(log_dir_in(dir.path()), dir.path().join("logs"));
        assert_eq!(instance_lock_path_in(dir.path()), dir.path().join("pinex.lock"));
    }

    #[test]
    fn partial_json_deserializes_with_defaults_and_sanitizes() {
        let partial = r#"{"language":"zh-CN","pin":{"default_opacity":0.01},"output":{"jpeg_quality":250}}"#;
        let parsed: AppConfig = serde_json::from_str(partial).unwrap();
        let clean = parsed.sanitized();
        assert_eq!(clean.language, LanguageSetting::ZhCn);
        assert!((clean.pin.default_opacity - 0.15).abs() < f32::EPSILON);
        assert_eq!(clean.output.jpeg_quality, 100);
        assert!(!clean.history.enabled);
    }

    #[test]
    fn resolve_data_dir_supports_env_override_and_portable_mode() {
        let tmp = TempDir::new().unwrap();
        let exe_dir = tmp.path();

        // Without portable.json, env override takes precedence.
        let env_dir = tmp.path().join("custom-env");
        let resolved_env =
            resolve_data_dir_with(Some(env_dir.to_str().unwrap()), Some(exe_dir)).unwrap();
        assert_eq!(resolved_env.path, env_dir);
        assert!(resolved_env.from_env);
        assert!(!resolved_env.portable_mode);

        // Creating portable.json activates ./pinex-data/.
        fs::write(exe_dir.join(PORTABLE_MARKER_FILE), "{}").unwrap();
        let resolved_portable = resolve_data_dir_with(None, Some(exe_dir)).unwrap();
        assert_eq!(resolved_portable.path, exe_dir.join(PORTABLE_DATA_DIR_NAME));
        assert!(resolved_portable.portable_mode);
        assert!(!resolved_portable.from_env);

        // PINEX_DATA_DIR still wins over portable.json for isolated tests.
        let resolved_override =
            resolve_data_dir_with(Some(env_dir.to_str().unwrap()), Some(exe_dir)).unwrap();
        assert_eq!(resolved_override.path, env_dir);
        assert!(resolved_override.from_env);
    }

    #[test]
    fn atomic_save_and_load_config() {
        let tmp = TempDir::new().unwrap();
        let cfg = AppConfig {
            language: LanguageSetting::En,
            theme: ThemeSetting::Dark,
            history: HistoryConfig {
                enabled: true,
                ..HistoryConfig::default()
            },
            output: OutputConfig {
                jpeg_quality: 85,
                ..OutputConfig::default()
            },
            ..AppConfig::default()
        };

        save_config_to(tmp.path(), &cfg).unwrap();
        let loaded = load_config_from(tmp.path()).unwrap();
        assert_eq!(loaded, cfg);

        // Ensure no leftover temporary files remain after atomic rename.
        let entries: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(entries, vec!["config.json"]);
    }

    #[test]
    fn failed_atomic_swap_preserves_existing_file_and_cleans_temp() {
        let tmp = TempDir::new().unwrap();
        let target = config_path_in(tmp.path());
        atomic_write_bytes(&target, b"{\"version\":1}").unwrap();

        let err = atomic_write_bytes_with_swap(&target, b"{\"version\":2}", |_src, _dst| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "simulated swap error",
            ))
        })
        .expect_err("swap failure must propagate");
        assert!(err.to_string().contains("simulated swap error"));
        assert_eq!(fs::read_to_string(&target).unwrap(), "{\"version\":1}");

        let entries: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(entries, vec!["config.json"]);
    }

    #[test]
    fn filename_template_formats_utc_date() {
        // 2026-01-15 08:05:09 UTC = 1768464309
        let name = format_filename("pinex_{yyyy}{MM}{dd}_{HH}{mm}{ss}", 1_768_464_309, "png");
        assert_eq!(name, "pinex_20260115_080509.png");
    }

    #[test]
    fn resolve_save_as_target_keeps_extension_consistent_with_encoder() {
        // Switching filter dropdown from PNG to JPEG replaces stale .png extension.
        let (path, fmt) = ImageFormat::resolve_save_as_target(
            PathBuf::from("capture.png"),
            Some(ImageFormat::Jpeg),
            ImageFormat::Png,
        );
        assert_eq!(fmt, ImageFormat::Jpeg);
        assert_eq!(path, PathBuf::from("capture.jpg"));

        // Typing .jpeg directly with unchanged PNG filter selects JPEG and preserves .jpeg.
        let (path, fmt) = ImageFormat::resolve_save_as_target(
            PathBuf::from("email.jpeg"),
            Some(ImageFormat::Png),
            ImageFormat::Png,
        );
        assert_eq!(fmt, ImageFormat::Jpeg);
        assert_eq!(path, PathBuf::from("email.jpeg"));

        // Non-image dot in filename stem is preserved when appending the chosen extension.
        let (path, fmt) = ImageFormat::resolve_save_as_target(
            PathBuf::from("release-v1.2"),
            Some(ImageFormat::Webp),
            ImageFormat::Png,
        );
        assert_eq!(fmt, ImageFormat::Webp);
        assert_eq!(path, PathBuf::from("release-v1.2.webp"));

        // Missing extension falls back to filter/initial format.
        let (path, fmt) = ImageFormat::resolve_save_as_target(
            PathBuf::from("plain_name"),
            None,
            ImageFormat::Png,
        );
        assert_eq!(fmt, ImageFormat::Png);
        assert_eq!(path, PathBuf::from("plain_name.png"));
    }

    #[test]
    fn ocr_engine_preference_wire_contract_matches_frontend() {
        assert_eq!(
            serde_json::to_string(&OcrEnginePreference::Auto).expect("serialize auto"),
            "\"auto\""
        );
        assert_eq!(
            serde_json::to_string(&OcrEnginePreference::Native).expect("serialize native"),
            "\"native\""
        );
        assert_eq!(
            serde_json::to_string(&OcrEnginePreference::PpOcrV5).expect("serialize ppocr_v5"),
            "\"ppocr_v5\""
        );
        let parsed: OcrEnginePreference =
            serde_json::from_str("\"ppocr_v5\"").expect("deserialize ppocr_v5");
        assert_eq!(parsed, OcrEnginePreference::PpOcrV5);
    }
}
