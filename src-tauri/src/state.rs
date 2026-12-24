//! Shared thread-safe desktop host state, atomic config persistence, clipboard/file output,
//! history archiving, and ephemeral OCR/Scroll/Record supervisors.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use pinex_capture::{CaptureBackend, PermissionStatus};
use pinex_core::clipboard::{
    read_clipboard_image, write_clipboard_image_rgba, write_clipboard_text,
};
use pinex_core::config::{
    AppConfig, DataDirResolution, ImageFormat, LanguageSetting, OcrEnginePreference,
    RecordFormat as CoreRecordFormat, ThemeSetting, atomic_write_bytes_with_swap, config_path_in,
    format_filename_local, replace_file_atomic,
};
use pinex_core::geometry::RectI32;
use pinex_core::history::{
    HistoryEntry, HistoryOriginalState, HistoryPreview, HistoryStore,
};
use pinex_core::image_buf::RgbaBuffer;
use pinex_core::memory::{MemorySnapshot, MemoryTracker};
use pinex_native_ui::{PinManager, PinSummary, RecordHudAction, UiLocale, UiTheme};
use pinex_ocr::{
    MAX_FRAME_BYTES, OcrEngineMode, OcrImageFormat, OcrRequest, OcrResponse, OcrSupervisor,
};
use pinex_record::{
    RecordConfig as WorkerRecordConfig, RecordFormat as WorkerRecordFormat, RecordRegion,
    RecordSupervisor, RecordWorkerSummary,
};
use pinex_scroll::{
    ScrollCaptureLoop, ScrollCaptureMode, ScrollDirection, ScrollLoopConfig, ScrollStepAction,
    ScrollWheelTrigger, send_scroll_wheel,
};
use serde::{Deserialize, Serialize};
use tauri_plugin_global_shortcut::Shortcut;
use uuid::Uuid;

use crate::save_dialog::{NativeSaveAsDialog, SaveAsDialog, SaveAsResult};

/// Scroll capture preferences exposed to the Settings UI alongside [`AppConfig`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScrollSettings {
    pub mode: ScrollCaptureMode,
}

/// Complete serializable desktop host configuration aligning 1:1 with the Settings frontend.
///
/// Flattens [`pinex_core::config::AppConfig`] so `config.json` remains 100% readable by both
/// `pinex-core` and the Settings UI.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostAppConfig {
    #[serde(flatten)]
    pub core: AppConfig,
    pub scroll: ScrollSettings,
}

impl HostAppConfig {
    /// Sanitizes embedded core configuration bounds.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.core = self.core.sanitized();
        self
    }
}

/// Action bound to a registered global keyboard shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyAction {
    CaptureRegion,
    CaptureLastRegion,
    PinClipboard,
    TogglePinsClickThrough,
    ScrollCapture,
    RecordScreen,
}

/// Platform metadata returned by `get_platform_info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformInfoDto {
    pub os: String,
    pub arch: String,
    pub app_version: String,
    pub portable_mode: bool,
    pub data_dir: String,
}

/// Aggregated live status snapshot consumed by the ephemeral Custom Tray Popover.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrayStatusDto {
    pub memory: MemorySnapshot,
    pub permissions: PermissionStatus,
    pub recording: bool,
    pub all_pins_click_through: bool,
    pub platform: PlatformInfoDto,
    #[serde(default)]
    pub available_update_version: Option<String>,
}

/// Receipt returned after re-copying or re-pinning an original image from History.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryActionResult {
    pub id: String,
    pub width: u32,
    pub height: u32,
    pub pin_id: Option<u64>,
    pub path: Option<String>,
}

/// Loads `HostAppConfig` from `data_dir/config.json`, falling back to sanitized defaults if absent.
pub fn load_host_config_from(data_dir: &Path) -> Result<HostAppConfig, String> {
    let path = config_path_in(data_dir);
    if !path.exists() {
        return Ok(HostAppConfig::default());
    }
    let raw = fs::read_to_string(&path)
        .map_err(|err| format!("failed to read config '{}': {err}", path.display()))?;
    let parsed: HostAppConfig = serde_json::from_str(&raw)
        .map_err(|err| format!("failed to parse config '{}': {err}", path.display()))?;
    Ok(parsed.sanitized())
}

/// Loads `HostAppConfig` on startup; if an existing `config.json` is corrupt or unreadable,
/// preserves a timestamped backup (`config.json.corrupt.<ts>`) and emits a warning instead of
/// silently overwriting user configuration.
pub fn load_host_config_or_recover(data_dir: &Path) -> (HostAppConfig, Option<String>) {
    match load_host_config_from(data_dir) {
        Ok(cfg) => (cfg, None),
        Err(err) => {
            let path = config_path_in(data_dir);
            let backup_note = if path.exists() {
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let mut backup = data_dir.join(format!("config.json.corrupt.{ts}"));
                if backup.exists() {
                    backup = data_dir.join(format!(
                        "config.json.corrupt.{ts}.{}",
                        Uuid::new_v4().simple()
                    ));
                }
                match fs::rename(&path, &backup) {
                    Ok(()) => Some(backup.display().to_string()),
                    Err(_) => match fs::copy(&path, &backup) {
                        Ok(_) => Some(backup.display().to_string()),
                        Err(copy_err) => {
                            tracing::warn!(
                                error = %copy_err,
                                path = %path.display(),
                                "failed to back up corrupt config.json"
                            );
                            None
                        }
                    },
                }
            } else {
                None
            };

            let warning = match backup_note {
                Some(ref bak) => format!(
                    "config.json failed to load ({err}); backed up corrupt file to '{bak}' and fell back to defaults"
                ),
                None => format!(
                    "config.json failed to load ({err}); fell back to defaults without overwriting"
                ),
            };
            tracing::warn!(error = %err, backup = ?backup_note, "{warning}");
            (HostAppConfig::default(), Some(warning))
        }
    }
}

/// Atomically persists `HostAppConfig` to `data_dir/config.json`.
pub fn save_host_config_to(data_dir: &Path, config: &HostAppConfig) -> Result<HostAppConfig, String> {
    save_host_config_to_with_swap(data_dir, config, replace_file_atomic)
}

/// Testable variant of [`save_host_config_to`] accepting a custom atomic file replacement hook.
pub(crate) fn save_host_config_to_with_swap<F>(
    data_dir: &Path,
    config: &HostAppConfig,
    swap_fn: F,
) -> Result<HostAppConfig, String>
where
    F: FnOnce(&Path, &Path) -> std::io::Result<()>,
{
    let clean = config.clone().sanitized();
    let payload = serde_json::to_string_pretty(&clean)
        .map_err(|err| format!("failed to serialize config: {err}"))?;
    let path = config_path_in(data_dir);
    write_bytes_atomic_with_swap(&path, payload.as_bytes(), swap_fn)?;
    Ok(clean)
}

/// Encodes `image` using one of Pinex's three built-in encoders (PNG, JPEG, or WebP).
pub fn encode_image_for_format(
    image: &RgbaBuffer,
    format: ImageFormat,
    jpeg_quality: u8,
) -> Result<Vec<u8>, String> {
    match format {
        ImageFormat::Png => image.encode_png(),
        ImageFormat::Jpeg => image.encode_jpeg(jpeg_quality),
        ImageFormat::Webp => image.encode_webp(),
    }
    .map_err(|err| err.to_string())
}

/// Atomically writes `bytes` to `target` via a unique sibling temporary file and atomic overwrite
/// replacement (never pre-deleting `target` on Windows).
pub fn write_bytes_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
    write_bytes_atomic_with_swap(target, bytes, replace_file_atomic)
}

pub(crate) fn write_bytes_atomic_with_swap<F>(
    target: &Path,
    bytes: &[u8],
    swap_fn: F,
) -> Result<(), String>
where
    F: FnOnce(&Path, &Path) -> std::io::Result<()>,
{
    atomic_write_bytes_with_swap(target, bytes, swap_fn)
        .map_err(|err| format!("failed to atomically write '{}': {err}", target.display()))
}

/// Central application state managed by the Tauri v2 desktop host.
pub struct HostState {
    pub data_dir: PathBuf,
    pub portable_mode: bool,
    pub from_env: bool,
    config: RwLock<HostAppConfig>,
    history: Mutex<HistoryStore>,
    pub memory_tracker: Arc<MemoryTracker>,
    pub pin_manager: Mutex<PinManager>,
    pub settings_supervisor: crate::settings_worker::SettingsSupervisor,
    pub tray_supervisor: crate::settings_worker::TraySupervisor,
    pub updater: crate::updater::UpdaterManager,
    pub ocr_models: Arc<crate::ocr_models::OcrModelManager>,
    ocr_supervisor: Mutex<OcrSupervisor>,
    record_supervisor: RecordSupervisor,
    capture_backend: Box<dyn CaptureBackend>,
    shortcut_map: RwLock<HashMap<Shortcut, HotkeyAction>>,
    last_region: Mutex<Option<RectI32>>,
    scroll_active: AtomicBool,
    record_session_active: AtomicBool,
    record_pending_action: Mutex<Option<RecordHudAction>>,
    last_error: Mutex<Option<String>>,
    quitting: AtomicBool,
}

impl HostState {
    /// Initializes host state from a resolved data directory and loaded configuration.
    pub fn new(
        resolution: DataDirResolution,
        config: HostAppConfig,
        capture_backend: Box<dyn CaptureBackend>,
    ) -> Self {
        let history = HistoryStore::new(&resolution.path, config.core.history.clone());
        let ocr_ttl = config.core.ocr.worker_idle_ttl_secs;
        let ocr_models = Arc::new(crate::ocr_models::OcrModelManager::new(&resolution.path));
        Self {
            data_dir: resolution.path,
            portable_mode: resolution.portable_mode,
            from_env: resolution.from_env,
            config: RwLock::new(config),
            history: Mutex::new(history),
            memory_tracker: Arc::new(MemoryTracker::new()),
            pin_manager: Mutex::new(PinManager::new()),
            settings_supervisor: crate::settings_worker::SettingsSupervisor::new(),
            tray_supervisor: crate::settings_worker::TraySupervisor::new(),
            updater: crate::updater::UpdaterManager::new(
                env!("CARGO_PKG_VERSION"),
                resolution.portable_mode,
            ),
            ocr_models,
            ocr_supervisor: Mutex::new(OcrSupervisor::new(ocr_ttl)),
            record_supervisor: RecordSupervisor::new(),
            capture_backend,
            shortcut_map: RwLock::new(HashMap::new()),
            last_region: Mutex::new(None),
            scroll_active: AtomicBool::new(false),
            record_session_active: AtomicBool::new(false),
            record_pending_action: Mutex::new(None),
            last_error: Mutex::new(None),
            quitting: AtomicBool::new(false),
        }
    }

    /// Records the most recent runtime error/warning string for diagnostics (`status`).
    pub fn record_last_error(&self, message: impl Into<String>) {
        if let Ok(mut guard) = self.last_error.lock() {
            *guard = Some(message.into());
        }
    }

    /// Returns the most recently recorded runtime error/warning, if any.
    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|g| g.clone())
    }

    /// Returns a cloned snapshot of the active configuration.
    pub fn get_config(&self) -> Result<HostAppConfig, String> {
        self.config
            .read()
            .map(|guard| guard.clone())
            .map_err(|_| "config lock poisoned".to_string())
    }

    /// Saves updated configuration atomically, updating dependent subsystems.
    pub fn save_config(&self, next: HostAppConfig) -> Result<(HostAppConfig, HostAppConfig), String> {
        let prev = self.get_config()?;
        let saved = save_host_config_to(&self.data_dir, &next)?;
        {
            let mut guard = self
                .config
                .write()
                .map_err(|_| "config lock poisoned".to_string())?;
            *guard = saved.clone();
        }
        if let Ok(mut hist) = self.history.lock() {
            hist.set_config(saved.core.history.clone());
        }
        if saved.core.ocr.worker_idle_ttl_secs != prev.core.ocr.worker_idle_ttl_secs
            && let Ok(mut sup) = self.ocr_supervisor.lock()
        {
            sup.shutdown();
            *sup = OcrSupervisor::new(saved.core.ocr.worker_idle_ttl_secs);
        }
        Ok((prev, saved))
    }

    /// Returns static + runtime platform metadata for the Settings UI.
    #[must_use]
    pub fn platform_info(&self) -> PlatformInfoDto {
        let os = if cfg!(target_os = "macos") {
            "macos"
        } else {
            "windows"
        };
        PlatformInfoDto {
            os: os.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            portable_mode: self.portable_mode,
            data_dir: self.data_dir.to_string_lossy().into_owned(),
        }
    }

    /// Non-blocking OS permission query via the active capture backend.
    #[must_use]
    pub fn check_permissions(&self) -> PermissionStatus {
        self.capture_backend.check_permissions()
    }

    /// Accesses the active capture backend.
    #[must_use]
    pub fn capture_backend(&self) -> &dyn CaptureBackend {
        self.capture_backend.as_ref()
    }

    /// Synchronizes pin and worker liveness counters into `MemoryTracker` and samples OS RSS.
    #[must_use]
    pub fn memory_snapshot(&self) -> MemorySnapshot {
        if let Ok(pins) = self.pin_manager.lock() {
            self.memory_tracker
                .set_pin_stats(pins.active_count(), pins.total_pixel_bytes());
        }
        let ocr_running = self
            .ocr_supervisor
            .lock()
            .map(|sup| sup.is_worker_running())
            .unwrap_or(false);
        self.memory_tracker.set_ocr_worker_running(ocr_running);
        self.memory_tracker
            .set_record_worker_running(self.record_supervisor.is_worker_running());
        self.memory_tracker
            .set_settings_webview_open(self.settings_supervisor.is_open());
        self.memory_tracker.snapshot()
    }

    /// Lists all active floating pins for Settings / Memory Diagnostics.
    pub fn list_active_pins(&self) -> Result<Vec<PinSummary>, String> {
        let pins = self
            .pin_manager
            .lock()
            .map_err(|_| "pin manager lock poisoned".to_string())?;
        Ok(pins.summaries())
    }

    /// Immediately compresses all uncompressed pin buffers to reclaim raw RGBA memory.
    pub fn release_idle_pin_caches(&self) -> Result<MemorySnapshot, String> {
        {
            let mut pins = self
                .pin_manager
                .lock()
                .map_err(|_| "pin manager lock poisoned".to_string())?;
            let _ = pins.compress_all_now();
        }
        Ok(self.memory_snapshot())
    }

    /// Compresses pins that have been idle longer than `config.pin.compress_idle_after_secs`.
    pub fn sweep_idle_pins(&self) -> usize {
        let idle_secs = self
            .get_config()
            .map(|cfg| cfg.core.pin.compress_idle_after_secs)
            .unwrap_or(30);
        if idle_secs == 0 {
            return 0;
        }
        let compressed = self
            .pin_manager
            .lock()
            .map(|mut pins| pins.compress_idle_pins(Duration::from_secs(idle_secs)))
            .unwrap_or(0);
        let _ = self.memory_snapshot();
        compressed
    }

    /// Lists recorded history entries with live original/missing/thumbnail status
    /// (always empty with zero disk touches when history is disabled).
    pub fn get_history_items(&self) -> Result<Vec<HistoryEntry>, String> {
        let hist = self
            .history
            .lock()
            .map_err(|_| "history lock poisoned".to_string())?;
        hist.list_entries().map_err(|err| err.to_string())
    }

    /// Loads the inline thumbnail/fallback preview for a single history entry without disk writes.
    pub fn get_history_preview(&self, id: &str) -> Result<HistoryPreview, String> {
        let hist = self
            .history
            .lock()
            .map_err(|_| "history lock poisoned".to_string())?;
        hist.load_preview(id).map_err(|err| err.to_string())
    }

    /// Resolves and verifies the on-disk original file path for a history entry.
    pub fn resolve_history_original_path(&self, id: &str) -> Result<PathBuf, String> {
        let entry = {
            let hist = self
                .history
                .lock()
                .map_err(|_| "history lock poisoned".to_string())?;
            hist.get_entry(id)
                .map_err(|err| err.to_string())?
                .ok_or_else(|| format!("history entry '{id}' was not found"))?
        };
        match entry.original_state {
            HistoryOriginalState::OriginalAvailable => {
                let raw = entry
                    .item
                    .saved_path
                    .as_deref()
                    .filter(|p| !p.trim().is_empty())
                    .ok_or_else(|| format!("history entry '{id}' has no original file path"))?;
                Ok(PathBuf::from(raw))
            }
            HistoryOriginalState::ThumbnailOnly => Err(
                "history entry is thumbnail-only and has no saved original file".to_string(),
            ),
            HistoryOriginalState::OriginalMissing => {
                Err("original image file was moved or deleted from disk".to_string())
            }
        }
    }

    /// Loads and decodes the full-resolution original image referenced by history entry `id`.
    pub fn load_history_original(&self, id: &str) -> Result<(HistoryEntry, RgbaBuffer), String> {
        let hist = self
            .history
            .lock()
            .map_err(|_| "history lock poisoned".to_string())?;
        hist.load_original_image(id).map_err(|err| err.to_string())
    }

    /// Re-copies the full-resolution original image from history entry `id` via a custom clipboard
    /// writer (without recording a duplicate history item or writing extra disk files).
    pub fn copy_history_original_with<F>(
        &self,
        id: &str,
        writer: F,
    ) -> Result<HistoryActionResult, String>
    where
        F: FnOnce(&RgbaBuffer) -> Result<(), String>,
    {
        let (entry, rgba) = self.load_history_original(id)?;
        writer(&rgba)?;
        Ok(HistoryActionResult {
            id: entry.item.id,
            width: rgba.width(),
            height: rgba.height(),
            pin_id: None,
            path: entry.item.saved_path,
        })
    }

    /// Re-copies the full-resolution original image from history entry `id` to the OS clipboard.
    pub fn copy_history_original(&self, id: &str) -> Result<HistoryActionResult, String> {
        self.copy_history_original_with(id, |img| self.copy_image_without_history(img))
    }

    /// Loads the full-resolution original image from history entry `id` and inserts a pin into
    /// `PinManager` (testable pure host-state path without native OS window creation).
    pub fn pin_history_original_in_state(
        &self,
        id: &str,
        bounds: RectI32,
    ) -> Result<(HistoryActionResult, RgbaBuffer), String> {
        let (entry, rgba) = self.load_history_original(id)?;
        let width = rgba.width();
        let height = rgba.height();
        let cfg = self.get_config()?;
        let opacity = cfg.core.pin.default_opacity;
        let display_image = rgba.clone();

        let pin_id = {
            let mut pins = self
                .pin_manager
                .lock()
                .map_err(|_| "pin manager lock poisoned".to_string())?;
            pins.create_pin(bounds, rgba, opacity)
        };
        let _ = self.memory_snapshot();

        Ok((
            HistoryActionResult {
                id: entry.item.id,
                width,
                height,
                pin_id: Some(pin_id),
                path: entry.item.saved_path,
            },
            display_image,
        ))
    }

    /// Exports an existing saved history original via `dialog` (one-off Save As without mutating
    /// default Quick Save settings).
    pub fn save_history_item_as_with_dialog<D: SaveAsDialog>(
        &self,
        id: &str,
        dialog: &D,
    ) -> Result<Option<SaveAsResult>, String> {
        let (_entry, rgba) = self.load_history_original(id)?;
        self.save_image_as_with_dialog(&rgba, "history-export", dialog)
    }

    /// Exports an active floating pin via `dialog` (one-off Save As without mutating defaults).
    pub fn save_pin_as_with_dialog<D: SaveAsDialog>(
        &self,
        pin_id: u64,
        dialog: &D,
    ) -> Result<Option<SaveAsResult>, String> {
        let baked = self
            .pin_manager
            .lock()
            .map_err(|_| "pin manager lock poisoned".to_string())?
            .get_mut(pin_id)
            .ok_or_else(|| format!("active pin #{pin_id} was not found"))?
            .render_baked_rgba()
            .map_err(|err| err.to_string())?;
        self.save_image_as_with_dialog(&baked, "pin", dialog)
    }

    /// Clears all archived history thumbnails and metadata.
    pub fn clear_history(&self) -> Result<(), String> {
        let hist = self
            .history
            .lock()
            .map_err(|_| "history lock poisoned".to_string())?;
        hist.clear().map_err(|err| err.to_string())?;
        tracing::info!(target: "audit", source = "gui", action = "clear_history");
        Ok(())
    }

    /// Records the most recently captured logical region for Repeat Last Region capture.
    pub fn set_last_region(&self, region: RectI32) {
        if let Ok(mut guard) = self.last_region.lock() {
            *guard = Some(region);
        }
    }

    /// Returns the most recently captured logical region, if any.
    #[must_use]
    pub fn last_region(&self) -> Option<RectI32> {
        self.last_region.lock().ok().and_then(|g| *g)
    }

    /// Stores the active global shortcut-to-action lookup table.
    pub fn replace_shortcut_map(&self, map: HashMap<Shortcut, HotkeyAction>) {
        if let Ok(mut guard) = self.shortcut_map.write() {
            *guard = map;
        }
    }

    /// Returns a cloned snapshot of the currently registered global shortcuts.
    #[must_use]
    pub fn shortcut_map_snapshot(&self) -> HashMap<Shortcut, HotkeyAction> {
        self.shortcut_map
            .read()
            .map(|map| map.clone())
            .unwrap_or_default()
    }

    /// Resolves a pressed global shortcut to its configured [`HotkeyAction`].
    #[must_use]
    pub fn resolve_shortcut(&self, shortcut: &Shortcut) -> Option<HotkeyAction> {
        self.shortcut_map
            .read()
            .ok()
            .and_then(|map| map.get(shortcut).copied())
    }

    /// Writes `image` to the OS clipboard in Palex-compatible public PNG/CF_DIBV5 formats.
    pub fn copy_image(&self, image: &RgbaBuffer, label: &str) -> Result<(), String> {
        self.copy_image_without_history(image)?;
        self.record_history_best_effort(image, None, Some(label.to_string()));
        Ok(())
    }

    /// Writes `image` to the OS clipboard without creating an additional history archive entry.
    pub fn copy_image_without_history(&self, image: &RgbaBuffer) -> Result<(), String> {
        write_clipboard_image_rgba(image).map_err(|err| err.to_string())
    }

    /// Writes UTF-8 text (e.g., OCR output or sampled HEX color) to the OS clipboard.
    pub fn copy_text(&self, text: &str) -> Result<(), String> {
        write_clipboard_text(text).map_err(|err| err.to_string())
    }

    /// Reads an RGBA image from the OS clipboard, if present.
    pub fn read_clipboard_image(&self) -> Result<Option<RgbaBuffer>, String> {
        read_clipboard_image().map_err(|err| err.to_string())
    }

    /// Encodes and atomically saves `image` into the configured output directory (Quick Save).
    pub fn save_image(&self, image: &RgbaBuffer, label: &str) -> Result<PathBuf, String> {
        let cfg = self.get_config()?;
        let output_dir = self.resolve_output_dir(&cfg);
        let ext = cfg.core.output.format.extension();
        let filename = format_filename_local(&cfg.core.output.filename_template, ext);
        let target = unique_output_path(&output_dir, &filename);

        let encoded =
            encode_image_for_format(image, cfg.core.output.format, cfg.core.output.jpeg_quality)?;
        write_bytes_atomic(&target, &encoded)?;
        self.record_history_best_effort(
            image,
            Some(target.to_string_lossy().into_owned()),
            Some(label.to_string()),
        );
        Ok(target)
    }

    /// Encodes and atomically saves `image` to an explicit one-off `target` path and `format`
    /// without ever mutating saved default output format or directory settings.
    pub fn save_image_to_path(
        &self,
        image: &RgbaBuffer,
        target: &Path,
        format: ImageFormat,
        label: &str,
    ) -> Result<SaveAsResult, String> {
        let cfg = self.get_config()?;
        let final_path = ImageFormat::ensure_matching_extension(target.to_path_buf(), format);
        let encoded = encode_image_for_format(image, format, cfg.core.output.jpeg_quality)?;
        write_bytes_atomic(&final_path, &encoded)?;
        let path_str = final_path.to_string_lossy().into_owned();
        self.record_history_best_effort(image, Some(path_str.clone()), Some(label.to_string()));
        Ok(SaveAsResult {
            path: path_str,
            format,
            bytes_written: encoded.len(),
        })
    }

    /// Prompts `dialog` for a one-off Save-As destination and format, writing only on confirmation
    /// and never modifying saved default Quick Save settings.
    pub fn save_image_as_with_dialog<D: SaveAsDialog>(
        &self,
        image: &RgbaBuffer,
        label: &str,
        dialog: &D,
    ) -> Result<Option<SaveAsResult>, String> {
        let cfg = self.get_config()?;
        let initial_dir = self.resolve_output_dir(&cfg);
        let suggested = format_filename_local(
            &cfg.core.output.filename_template,
            cfg.core.output.format.extension(),
        );
        let Some(selection) = dialog.prompt_save_as(
            initial_dir.is_dir().then_some(initial_dir.as_path()),
            &suggested,
            cfg.core.output.format,
        )?
        else {
            return Ok(None);
        };

        let (final_path, chosen_format) = ImageFormat::resolve_save_as_target(
            selection.path,
            selection.filter_format,
            cfg.core.output.format,
        );
        self.save_image_to_path(image, &final_path, chosen_format, label)
            .map(Some)
    }

    /// Prompts the native OS Save-As dialog to export `image` once without changing defaults.
    pub fn save_image_as(
        &self,
        image: &RgbaBuffer,
        label: &str,
    ) -> Result<Option<SaveAsResult>, String> {
        self.save_image_as_with_dialog(image, label, &NativeSaveAsDialog)
    }

    /// Stops any live ephemeral `--worker ocr` child process (e.g. before removing model DLLs).
    pub fn shutdown_ocr_worker(&self) {
        if let Ok(sup) = self.ocr_supervisor.lock() {
            sup.shutdown();
        }
        self.memory_tracker.set_ocr_worker_running(false);
    }

    /// Runs ephemeral OCR + QR recognition via `OcrSupervisor` without touching OS UI/clipboard.
    pub fn run_ocr_raw(&self, image: &RgbaBuffer) -> Result<OcrResponse, String> {
        let cfg = self.get_config()?;
        let engine = match cfg.core.ocr.engine {
            OcrEnginePreference::Auto => OcrEngineMode::Auto,
            OcrEnginePreference::Native => OcrEngineMode::Native,
            OcrEnginePreference::PpOcrV5 => OcrEngineMode::PpOcrV5,
        };
        let model_dir = Some(self.ocr_models.model_dir().to_string_lossy().into_owned());
        let req = if image.pixels().len() <= MAX_FRAME_BYTES {
            OcrRequest::from_rgba(
                image.width(),
                image.height(),
                image.pixels().to_vec(),
                cfg.core.ocr.preferred_languages,
                cfg.core.ocr.detect_qr,
                engine,
                model_dir,
            )
        } else {
            let png_bytes = image.encode_png().map_err(|err| err.to_string())?;
            OcrRequest {
                width: image.width(),
                height: image.height(),
                png_bytes,
                image_format: OcrImageFormat::Png,
                languages: cfg.core.ocr.preferred_languages,
                detect_qr: cfg.core.ocr.detect_qr,
                engine,
                model_dir,
            }
        };

        let response = {
            let sup = self
                .ocr_supervisor
                .lock()
                .map_err(|_| "ocr supervisor lock poisoned".to_string())?;
            sup.recognize(&req).map_err(|err| err.to_string())?
        };

        let _ = self.memory_snapshot();
        Ok(response)
    }

    /// Runs ephemeral OCR + QR recognition via `OcrSupervisor` and copies recognized output.
    pub fn run_ocr(&self, image: &RgbaBuffer) -> Result<OcrResponse, String> {
        let response = self.run_ocr_raw(image)?;
        let mut combined = response.full_text();
        if combined.trim().is_empty() && !response.qr_codes.is_empty() {
            combined = response
                .qr_codes
                .iter()
                .map(|q| q.payload.as_str())
                .collect::<Vec<_>>()
                .join("\n");
        }
        if !combined.trim().is_empty()
            && let Err(err) = write_clipboard_text(&combined)
        {
            tracing::warn!(error = %err, "failed to copy OCR result to clipboard");
            self.record_last_error(format!("OCR clipboard write failed: {err}"));
        }
        Ok(response)
    }

    /// Returns `true` when an interactive recording session or ephemeral recorder worker is active.
    #[must_use]
    pub fn is_recording(&self) -> bool {
        self.record_session_active.load(Ordering::Acquire)
            || self.record_supervisor.is_worker_running()
    }

    /// Returns `true` while the isolated `--worker record` child process itself is alive.
    #[must_use]
    pub fn is_record_worker_running(&self) -> bool {
        self.record_supervisor.is_worker_running()
    }

    /// Atomically marks an interactive recording session active and clears stale control signals.
    #[must_use]
    pub fn try_begin_record_session(&self) -> bool {
        if self
            .record_session_active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            if let Ok(mut pending) = self.record_pending_action.lock() {
                *pending = None;
            }
            true
        } else {
            false
        }
    }

    /// Releases the active recording session lock and clears any queued HUD action.
    pub fn end_record_session(&self) {
        if let Ok(mut pending) = self.record_pending_action.lock() {
            *pending = None;
        }
        self.record_session_active.store(false, Ordering::Release);
    }

    /// Queues a Stop or Cancel request for the currently active recording monitor thread.
    pub fn request_record_action(&self, action: RecordHudAction) {
        if let Ok(mut pending) = self.record_pending_action.lock()
            && pending.is_none()
        {
            *pending = Some(action);
        }
    }

    /// Consumes the pending Stop or Cancel request for the active recording monitor, if any.
    #[must_use]
    pub fn take_pending_record_action(&self) -> Option<RecordHudAction> {
        self.record_pending_action.lock().ok().and_then(|mut g| g.take())
    }

    /// Spawns a fresh isolated `--worker record` subprocess for `region` and returns its
    /// resolved `(output_path, format, fps, max_duration_secs)`.
    pub fn start_recording_worker(
        &self,
        region: Option<RectI32>,
    ) -> Result<(PathBuf, WorkerRecordFormat, u32, u32), String> {
        let cfg = self.get_config()?;
        let format = match cfg.core.record.format {
            CoreRecordFormat::Mp4 => WorkerRecordFormat::Mp4,
            CoreRecordFormat::Gif => WorkerRecordFormat::Gif,
        };
        let ext = match format {
            WorkerRecordFormat::Mp4 => "mp4",
            WorkerRecordFormat::Gif => "gif",
        };
        let output_dir = self.resolve_output_dir(&cfg);
        fs::create_dir_all(&output_dir).map_err(|err| {
            format!(
                "failed to create recording directory '{}': {err}",
                output_dir.display()
            )
        })?;
        let filename = format_filename_local(&cfg.core.output.filename_template, ext);
        let output_path = unique_output_path(&output_dir, &filename);

        let rec_cfg = WorkerRecordConfig {
            format,
            output_path: output_path.clone(),
            region: region.map(RecordRegion::from),
            fps: cfg.core.record.fps,
            max_duration_secs: cfg.core.record.max_duration_secs,
        };

        self.record_supervisor
            .start(&rec_cfg)
            .map_err(|err| err.to_string())?;
        let _ = self.memory_snapshot();
        Ok((output_path, format, rec_cfg.fps, rec_cfg.max_duration_secs))
    }

    /// Gracefully stops the running recorder worker and returns its finalization summary.
    pub fn stop_recording_worker(&self) -> Result<RecordWorkerSummary, String> {
        let summary = self
            .record_supervisor
            .stop()
            .map_err(|err| err.to_string())?;
        let _ = self.memory_snapshot();
        Ok(summary)
    }

    /// Cancels the running recorder worker, instructing it to discard any partial output file.
    pub fn cancel_recording_worker(&self) -> Result<RecordWorkerSummary, String> {
        let summary = self
            .record_supervisor
            .cancel()
            .map_err(|err| err.to_string())?;
        let _ = self.memory_snapshot();
        Ok(summary)
    }

    /// Collects the result of a recorder worker that already exited on its own (e.g. error or max duration).
    pub fn take_finished_recording_worker(&self) -> Option<Result<RecordWorkerSummary, String>> {
        let finished = self.record_supervisor.take_finished_result()?;
        let _ = self.memory_snapshot();
        Some(finished.map_err(|err| err.to_string()))
    }

    /// Starts or stops the ephemeral `--worker record` subprocess.
    /// Returns `Ok(Some(summary))` when stopping an active recording, or `Ok(None)` when started.
    pub fn toggle_recording(
        &self,
        region: Option<RectI32>,
    ) -> Result<Option<RecordWorkerSummary>, String> {
        if self.record_supervisor.is_worker_running() {
            return self.stop_recording_worker().map(Some);
        }
        if let Some(finished) = self.take_finished_recording_worker() {
            return finished.map(Some);
        }
        let _ = self.start_recording_worker(region)?;
        Ok(None)
    }

    /// Executes a scrolling capture session over `region` (or primary display center if omitted),
    /// stitching frames with bounded memory and saving the final lossless PNG.
    pub fn run_scroll_capture(&self, region: Option<RectI32>) -> Result<PathBuf, String> {
        if self
            .scroll_active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err("scroll capture is already in progress".to_string());
        }
        let _guard = ScrollActiveGuard(&self.scroll_active);

        let cfg = self.get_config()?;
        let target_region = match region.or_else(|| self.last_region()) {
            Some(r) if r.width > 0 && r.height > 0 => r,
            _ => {
                let displays = self
                    .capture_backend
                    .list_displays()
                    .map_err(|err| err.to_string())?;
                let primary = displays
                    .iter()
                    .find(|d| d.is_primary)
                    .or_else(|| displays.first())
                    .ok_or_else(|| "no active display found for scroll capture".to_string())?;
                primary.bounds
            }
        };

        let loop_cfg = ScrollLoopConfig {
            mode: cfg.scroll.mode,
            direction: ScrollDirection::Vertical,
            ..ScrollLoopConfig::default()
        };
        let step_delay = loop_cfg.step_delay;
        let scroll_delta = loop_cfg.scroll_delta_lines;
        let max_steps = loop_cfg.max_frames.min(40);

        let mut scroll_loop = ScrollCaptureLoop::new(loop_cfg);
        scroll_loop.start().map_err(|err| err.to_string())?;
        let trigger = ScrollWheelTrigger::from_explicit_user_action();

        for _ in 0..max_steps {
            let session = self
                .capture_backend
                .capture_all_displays(&[], false)
                .map_err(|err| err.to_string())?;
            let frame = session
                .crop_virtual_rect(&target_region)
                .map_err(|err| err.to_string())?;
            drop(session);

            match scroll_loop.push_frame(&frame).map_err(|err| err.to_string())? {
                ScrollStepAction::Continue {
                    should_send_scroll, ..
                } => {
                    if should_send_scroll {
                        let _ =
                            send_scroll_wheel(&trigger, ScrollDirection::Vertical, scroll_delta);
                    }
                    std::thread::sleep(step_delay);
                }
                ScrollStepAction::AutoStopped { .. }
                | ScrollStepAction::MaxFramesReached { .. } => {
                    break;
                }
            }
        }

        let output_dir = self.resolve_output_dir(&cfg);
        fs::create_dir_all(&output_dir).map_err(|err| {
            format!(
                "failed to create output directory '{}': {err}",
                output_dir.display()
            )
        })?;
        let filename = format_filename_local(&cfg.core.output.filename_template, "png");
        let output_path = unique_output_path(&output_dir, &filename);

        scroll_loop
            .finish_to_png(&output_path)
            .map_err(|err| err.to_string())?;

        if cfg.core.capture.copy_on_finish
            && let Ok(bytes) = fs::read(&output_path)
            && let Ok(decoded) = RgbaBuffer::decode_png(&bytes)
        {
            if let Err(err) = write_clipboard_image_rgba(&decoded) {
                tracing::warn!(error = %err, "failed to copy stitched scroll image to clipboard");
                self.record_last_error(format!("scroll capture clipboard write failed: {err}"));
            }
            self.record_history_best_effort(
                &decoded,
                Some(output_path.to_string_lossy().into_owned()),
                Some("scroll".to_string()),
            );
        }

        Ok(output_path)
    }

    /// Marks the scroll capture session active if no other scroll session is running.
    #[must_use]
    pub fn try_begin_scroll_session(&self) -> bool {
        self.scroll_active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Returns `true` while an interactive or background scroll capture session is running.
    #[must_use]
    pub fn is_scroll_active(&self) -> bool {
        self.scroll_active.load(Ordering::Acquire)
    }

    /// Releases the active scroll capture session lock.
    pub fn end_scroll_session(&self) {
        self.scroll_active.store(false, Ordering::Release);
    }

    /// Ensures the configured output directory exists and returns a unique PNG path for scroll captures.
    pub fn allocate_scroll_output_path(&self) -> Result<PathBuf, String> {
        let cfg = self.get_config()?;
        let output_dir = self.resolve_output_dir(&cfg);
        fs::create_dir_all(&output_dir).map_err(|err| {
            format!(
                "failed to create output directory '{}': {err}",
                output_dir.display()
            )
        })?;
        let filename = format_filename_local(&cfg.core.output.filename_template, "png");
        Ok(unique_output_path(&output_dir, &filename))
    }

    /// Records a finished scroll capture into opt-in history without failing the user workflow.
    pub fn record_saved_scroll_history(&self, image: &RgbaBuffer, saved_path: Option<PathBuf>) {
        self.record_history_best_effort(
            image,
            saved_path.map(|p| p.to_string_lossy().into_owned()),
            Some("scroll".to_string()),
        );
    }

    /// Resolves effective UI locale for native HUD overlays and menus.
    #[must_use]
    pub fn resolve_ui_locale(&self) -> UiLocale {
        let lang = self
            .get_config()
            .map(|c| c.core.language)
            .unwrap_or(LanguageSetting::Auto);
        match lang {
            LanguageSetting::ZhCn => UiLocale::ZhCn,
            LanguageSetting::En => UiLocale::En,
            LanguageSetting::Auto => detect_os_ui_locale(),
        }
    }

    /// Resolves effective UI theme for native HUD overlays.
    #[must_use]
    pub fn resolve_ui_theme(&self) -> UiTheme {
        let theme = self
            .get_config()
            .map(|c| c.core.theme)
            .unwrap_or(ThemeSetting::System);
        match theme {
            ThemeSetting::Light => UiTheme::Light,
            ThemeSetting::Dark => UiTheme::Dark,
            ThemeSetting::System => {
                if crate::tray::is_os_apps_dark_mode() {
                    UiTheme::Dark
                } else {
                    UiTheme::Light
                }
            }
        }
    }

    /// Returns whether all active pins are currently in click-through mode.
    #[must_use]
    pub fn are_all_pins_click_through(&self) -> bool {
        self.pin_manager
            .lock()
            .map(|pins| {
                let list = pins.summaries();
                !list.is_empty() && list.iter().all(|p| p.click_through)
            })
            .unwrap_or(false)
    }

    /// Aggregates live status consumed by the custom tray popover.
    #[must_use]
    pub fn tray_status(&self) -> TrayStatusDto {
        TrayStatusDto {
            memory: self.memory_snapshot(),
            permissions: self.check_permissions(),
            recording: self.is_recording(),
            all_pins_click_through: self.are_all_pins_click_through(),
            platform: self.platform_info(),
            available_update_version: self.updater.available_version(),
        }
    }

    /// Marks the app as explicitly quitting so `RunEvent::ExitRequested` permits termination.
    pub fn mark_quitting(&self) {
        self.quitting.store(true, Ordering::SeqCst);
    }

    /// Returns `true` when explicit app quit has been initiated.
    #[must_use]
    pub fn is_quitting(&self) -> bool {
        self.quitting.load(Ordering::SeqCst)
    }

    /// Tears down all ephemeral workers and releases pin buffers before process exit.
    pub fn shutdown(&self) {
        self.mark_quitting();
        self.tray_supervisor.shutdown();
        self.settings_supervisor.shutdown();
        if let Ok(sup) = self.ocr_supervisor.lock() {
            sup.shutdown();
        }
        if self.record_supervisor.is_worker_running() {
            let _ = self.record_supervisor.stop();
        }
        if let Ok(mut pins) = self.pin_manager.lock() {
            let _ = pins.close_all();
        }
        self.memory_tracker.set_pin_stats(0, 0);
        self.memory_tracker.set_ocr_worker_running(false);
        self.memory_tracker.set_record_worker_running(false);
        self.memory_tracker.set_settings_webview_open(false);
    }

    fn resolve_output_dir(&self, cfg: &HostAppConfig) -> PathBuf {
        if let Some(ref custom) = cfg.core.output.save_dir {
            let trimmed = custom.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
        if self.from_env || self.portable_mode {
            return self.data_dir.join("captures");
        }
        default_pictures_dir().unwrap_or_else(|| self.data_dir.join("captures"))
    }

    fn record_history_best_effort(
        &self,
        image: &RgbaBuffer,
        saved_path: Option<String>,
        label: Option<String>,
    ) {
        if let Ok(hist) = self.history.lock() {
            let _ = hist.record_capture(image, saved_path, label);
        }
    }
}

struct ScrollActiveGuard<'a>(&'a AtomicBool);

impl Drop for ScrollActiveGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn unique_output_path(dir: &Path, filename: &str) -> PathBuf {
    let candidate = dir.join(filename);
    if !candidate.exists() {
        return candidate;
    }
    let stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("pinex");
    let ext = Path::new(filename)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("png");
    for suffix in 1..1000u32 {
        let next = dir.join(format!("{stem}_{suffix}.{ext}"));
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{stem}_{}.{ext}", Uuid::new_v4()))
}

fn detect_os_ui_locale() -> UiLocale {
    #[cfg(target_os = "macos")]
    {
        if let Ok(output) = std::process::Command::new("/usr/bin/defaults")
            .args(["read", "-g", "AppleLanguages"])
            .output()
            && output.status.success()
        {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines() {
                let cleaned = line
                    .trim()
                    .trim_matches(|ch: char| ch == '(' || ch == ')' || ch == ',' || ch == '"')
                    .trim();
                if !cleaned.is_empty() {
                    return UiLocale::from_tag(cleaned);
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;

        let mut buf = [0_u16; 85];
        // SAFETY: `buf` is a writable UTF-16 buffer of exact capacity `buf.len()` (LOCALE_NAME_MAX_LENGTH = 85).
        let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
        if len > 1 {
            let tag = String::from_utf16_lossy(&buf[..(len as usize - 1)]);
            let trimmed = tag.trim();
            if !trimmed.is_empty() {
                return UiLocale::from_tag(trimmed);
            }
        }
    }
    if let Ok(env_lang) = std::env::var("LANG") {
        UiLocale::from_tag(&env_lang)
    } else {
        UiLocale::En
    }
}

fn default_pictures_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Pictures").join("pinex"))
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("USERPROFILE")
            .map(|h| PathBuf::from(h).join("Pictures").join("pinex"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Pictures").join("pinex"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pinex_capture::mock::MockCaptureBackend;

    #[test]
    fn corrupt_config_load_backs_up_file_and_returns_warning() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = config_path_in(dir.path());
        fs::write(&cfg_path, b"{ invalid json !!!").expect("write corrupt config");

        let (cfg, warning) = load_host_config_or_recover(dir.path());
        assert_eq!(cfg, HostAppConfig::default());
        let warn_msg = warning.expect("corrupt config must emit warning");
        assert!(warn_msg.contains("config.json.corrupt."), "unexpected warning: {warn_msg}");
        assert!(!cfg_path.exists(), "corrupt config.json should be moved aside to backup");

        let backups: Vec<_> = fs::read_dir(dir.path())
            .expect("read_dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("config.json.corrupt."))
            .collect();
        assert_eq!(backups.len(), 1, "expected exactly one corrupt backup");
        assert_eq!(
            fs::read(backups[0].path()).expect("read backup"),
            b"{ invalid json !!!"
        );
    }

    #[test]
    fn host_config_roundtrips_with_scroll_and_core_fields() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut cfg = HostAppConfig::default();
        cfg.core.output.jpeg_quality = 250;
        cfg.scroll.mode = ScrollCaptureMode::Manual;

        let saved = save_host_config_to(dir.path(), &cfg).expect("save host config");
        assert_eq!(saved.core.output.jpeg_quality, 100);
        assert_eq!(saved.scroll.mode, ScrollCaptureMode::Manual);

        let reloaded = load_host_config_from(dir.path()).expect("reload host config");
        assert_eq!(reloaded, saved);

        // Verify pinex-core can also load the exact same file cleanly.
        let core_only = pinex_core::config::load_config_from(dir.path()).expect("core load");
        assert_eq!(core_only, saved.core);
    }

    #[test]
    fn failed_atomic_config_swap_preserves_previous_valid_config() {
        use pinex_core::config::PinScrollAction;
        use std::io;

        let dir = tempfile::tempdir().expect("tempdir");
        let mut initial = HostAppConfig::default();
        initial.core.output.jpeg_quality = 77;
        initial.core.pin.scroll_action = PinScrollAction::Opacity;
        initial.core.output.filename_template = "custom_keep_{yyyy}".to_string();
        initial.scroll.mode = ScrollCaptureMode::Auto;

        let saved_initial = save_host_config_to(dir.path(), &initial).expect("save initial config");
        assert_eq!(load_host_config_from(dir.path()).unwrap(), saved_initial);

        // Inject a failure on the final atomic swap step while attempting to save a new config.
        let mut next = saved_initial.clone();
        next.core.output.jpeg_quality = 42;
        next.core.pin.scroll_action = PinScrollAction::Zoom;
        next.core.output.filename_template = "should_not_persist".to_string();

        let err = save_host_config_to_with_swap(dir.path(), &next, |_tmp, _target| {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "injected final swap failure",
            ))
        })
        .expect_err("injected swap failure must return Err");
        assert!(err.contains("injected final swap failure"), "unexpected error: {err}");

        // Next startup load MUST still read the exact intact previous config (never defaults!).
        let reloaded = load_host_config_from(dir.path()).expect("reload after failed swap");
        assert_eq!(reloaded, saved_initial);

        // Temporary sibling file must have been cleaned up.
        let leftover_tmps: Vec<_> = fs::read_dir(dir.path())
            .expect("read_dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(
            leftover_tmps.is_empty(),
            "leftover temp files found: {:?}",
            leftover_tmps
        );

        // Real atomic overwrite replacement succeeds over existing config.json without pre-removing it.
        let overwritten = save_host_config_to(dir.path(), &next).expect("real atomic overwrite");
        assert_eq!(load_host_config_from(dir.path()).unwrap(), overwritten);

        // On Windows, verify real Win32 MoveFileExW also preserves the prior valid file if the
        // target is exclusively locked against delete/replace.
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_SHARE_READ: u32 = 0x0000_0001;

            let cfg_path = config_path_in(dir.path());
            let lock_handle = fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(&cfg_path)
                .expect("lock config.json without FILE_SHARE_DELETE");

            let mut blocked = overwritten.clone();
            blocked.core.output.jpeg_quality = 15;
            let lock_err = save_host_config_to(dir.path(), &blocked)
                .expect_err("MoveFileExW must fail cleanly when target denies delete sharing");
            assert!(
                !lock_err.is_empty(),
                "expected OS error on locked atomic swap"
            );
            drop(lock_handle);

            let still_intact = load_host_config_from(dir.path()).expect("reload intact config");
            assert_eq!(still_intact, overwritten);
        }
    }

    #[test]
    fn memory_snapshot_tracks_pins_and_idle_cache_release() {
        let dir = tempfile::tempdir().expect("tempdir");
        let resolution = DataDirResolution {
            path: dir.path().to_path_buf(),
            portable_mode: false,
            from_env: true,
        };
        let state = HostState::new(
            resolution,
            HostAppConfig::default(),
            Box::new(MockCaptureBackend::new_4k()),
        );

        let buf = RgbaBuffer::new_solid(256, 256, [40, 120, 220, 255]).expect("solid buf");
        let raw_bytes = buf.byte_len() as u64;
        {
            let mut pins = state.pin_manager.lock().expect("pin lock");
            pins.create_pin(RectI32::new(10, 10, 256, 256), buf, 1.0);
        }

        let before = state.memory_snapshot();
        assert_eq!(before.active_pins, 1);
        assert_eq!(before.pin_pixel_bytes, raw_bytes);
        assert!(!before.settings_webview_open);

        let after = state
            .release_idle_pin_caches()
            .expect("release idle caches");
        assert_eq!(after.active_pins, 1);
        assert!(after.pin_pixel_bytes < raw_bytes / 10);

        state.shutdown();
        let final_snap = state.memory_snapshot();
        assert_eq!(final_snap.active_pins, 0);
        assert_eq!(final_snap.pin_pixel_bytes, 0);
    }

    struct StubSaveAsDialog {
        selection: Option<crate::save_dialog::SaveAsSelection>,
    }

    impl SaveAsDialog for StubSaveAsDialog {
        fn prompt_save_as(
            &self,
            _initial_dir: Option<&Path>,
            _suggested_filename: &str,
            _default_format: ImageFormat,
        ) -> Result<Option<crate::save_dialog::SaveAsSelection>, String> {
            Ok(self.selection.clone())
        }
    }

    fn make_patterned_image(width: u32, height: u32) -> RgbaBuffer {
        let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];
        for y in 0..height {
            let row = (y as usize) * (width as usize) * 4;
            for x in 0..width {
                let idx = row + (x as usize) * 4;
                pixels[idx] = ((x * 255) / width.max(1)) as u8;
                pixels[idx + 1] = ((y * 255) / height.max(1)) as u8;
                pixels[idx + 2] = (((x ^ y) & 0xFF) as u8).wrapping_add(37);
                pixels[idx + 3] = 255;
            }
        }
        let mut buf = RgbaBuffer::from_raw(width, height, pixels).expect("patterned buf");
        // Stamp unmistakable corner & center markers for exact pixel verification.
        buf.set_pixel(0, 0, [250, 12, 34, 255]);
        buf.set_pixel(width - 1, 0, [12, 240, 56, 255]);
        buf.set_pixel(0, height - 1, [34, 56, 245, 255]);
        buf.set_pixel(width / 2, height / 2, [245, 210, 15, 255]);
        buf
    }

    #[test]
    fn save_as_one_off_export_preserves_defaults_validates_jpeg_and_cancel_writes_nothing() {
        let root = tempfile::tempdir().expect("tempdir");
        let data_dir = root.path().join("data");
        let default_dir = root.path().join("default_out");
        let one_off_dir = root.path().join("one_off_out");
        let cancel_dir = root.path().join("cancel_out");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&default_dir).unwrap();
        fs::create_dir_all(&one_off_dir).unwrap();
        fs::create_dir_all(&cancel_dir).unwrap();

        let mut cfg = HostAppConfig::default();
        cfg.core.output.format = ImageFormat::Png;
        cfg.core.output.save_dir = Some(default_dir.to_string_lossy().into_owned());
        cfg.core.history.enabled = false;

        let state = HostState::new(
            DataDirResolution {
                path: data_dir.clone(),
                portable_mode: false,
                from_env: true,
            },
            cfg,
            Box::new(MockCaptureBackend::new_4k()),
        );

        let img = make_patterned_image(160, 96);

        // 1. Default is PNG -> Save As with JPEG filter & stale `.png` name writes valid JPEG `.jpg`.
        let jpeg_dialog = StubSaveAsDialog {
            selection: Some(crate::save_dialog::SaveAsSelection {
                path: one_off_dir.join("email_attachment.png"),
                filter_format: Some(ImageFormat::Jpeg),
            }),
        };
        let jpeg_res = state
            .save_image_as_with_dialog(&img, "capture", &jpeg_dialog)
            .expect("save-as jpeg")
            .expect("confirmed dialog");
        assert_eq!(jpeg_res.format, ImageFormat::Jpeg);
        assert!(jpeg_res.path.ends_with("email_attachment.jpg"));
        let jpeg_bytes = fs::read(&jpeg_res.path).expect("read jpeg file");
        assert!(
            jpeg_bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
            "expected JPEG SOI header bytes"
        );
        let decoded_jpeg = RgbaBuffer::decode_bytes(&jpeg_bytes).expect("decode jpeg");
        assert_eq!((decoded_jpeg.width(), decoded_jpeg.height()), (160, 96));

        // Saved default format & save_dir MUST remain completely untouched.
        let cfg_after_save_as = state.get_config().expect("get config");
        assert_eq!(cfg_after_save_as.core.output.format, ImageFormat::Png);
        assert_eq!(
            cfg_after_save_as.core.output.save_dir.as_deref(),
            Some(default_dir.to_string_lossy().as_ref())
        );

        // Zero history writes when history is disabled.
        assert!(
            !data_dir.join("history").exists(),
            "disabled history must write zero files"
        );

        // 2. Save As WebP without extension appends `.webp` and writes valid lossless WebP.
        let webp_dialog = StubSaveAsDialog {
            selection: Some(crate::save_dialog::SaveAsSelection {
                path: one_off_dir.join("release-v1.2"),
                filter_format: Some(ImageFormat::Webp),
            }),
        };
        let webp_res = state
            .save_image_as_with_dialog(&img, "capture", &webp_dialog)
            .expect("save-as webp")
            .expect("confirmed webp");
        assert_eq!(webp_res.format, ImageFormat::Webp);
        assert!(webp_res.path.ends_with("release-v1.2.webp"));
        let webp_bytes = fs::read(&webp_res.path).expect("read webp");
        assert_eq!(&webp_bytes[0..4], b"RIFF");
        assert_eq!(&webp_bytes[8..12], b"WEBP");
        let decoded_webp = RgbaBuffer::decode_bytes(&webp_bytes).expect("decode webp");
        assert_eq!(decoded_webp.pixels(), img.pixels());

        // 3. Next Quick Save STILL writes a valid PNG into the default directory.
        let quick_path = state.save_image(&img, "capture").expect("quick save png");
        assert_eq!(quick_path.parent(), Some(default_dir.as_path()));
        assert_eq!(
            quick_path.extension().and_then(|e| e.to_str()),
            Some("png")
        );
        let png_bytes = fs::read(&quick_path).expect("read quick-saved png");
        assert_eq!(
            &png_bytes[0..8],
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
        );

        // 4. Cancelling Save As leaves ZERO new files created anywhere on disk.
        let before_default_count = fs::read_dir(&default_dir).unwrap().count();
        let before_one_off_count = fs::read_dir(&one_off_dir).unwrap().count();
        let cancel_dialog = StubSaveAsDialog { selection: None };
        let cancelled = state
            .save_image_as_with_dialog(&img, "capture", &cancel_dialog)
            .expect("cancelled save-as returns Ok(None)");
        assert!(cancelled.is_none());
        assert_eq!(fs::read_dir(&cancel_dir).unwrap().count(), 0);
        assert_eq!(
            fs::read_dir(&default_dir).unwrap().count(),
            before_default_count
        );
        assert_eq!(
            fs::read_dir(&one_off_dir).unwrap().count(),
            before_one_off_count
        );
        assert!(!data_dir.join("history").exists());
    }

    #[test]
    fn history_4k_recopy_repin_missing_and_legacy_thumbnail_acceptance() {
        let root = tempfile::tempdir().expect("tempdir");
        let data_dir = root.path().join("data");
        let out_dir = root.path().join("captures");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();

        let mut cfg = HostAppConfig::default();
        cfg.core.output.format = ImageFormat::Png;
        cfg.core.output.save_dir = Some(out_dir.to_string_lossy().into_owned());
        cfg.core.history.enabled = true;
        cfg.core.history.max_items = 20;
        cfg.core.history.max_disk_mb = 32;

        let state = HostState::new(
            DataDirResolution {
                path: data_dir.clone(),
                portable_mode: false,
                from_env: true,
            },
            cfg,
            Box::new(MockCaptureBackend::new_4k()),
        );

        // 1. Save a genuine 4K (3840x2160) non-uniform capture.
        let img_4k = make_patterned_image(3840, 2160);
        let saved_4k_path = state.save_image(&img_4k, "capture").expect("save 4k png");

        let entries = state.get_history_items().expect("list history");
        assert_eq!(entries.len(), 1);
        let entry_id = entries[0].item.id.clone();
        assert_eq!(
            entries[0].original_state,
            HistoryOriginalState::OriginalAvailable
        );
        assert_eq!((entries[0].item.width, entries[0].item.height), (3840, 2160));
        assert_eq!(entries[0].original_format.as_deref(), Some("png"));
        assert!(entries[0].thumbnail_available);

        // 2. Overwrite simulated clipboard with a tiny 16x16 image, then re-copy original from history.
        let mut clipboard_slot =
            RgbaBuffer::new_solid(16, 16, [255, 0, 0, 255]).expect("overwrite clipboard");
        assert_eq!((clipboard_slot.width(), clipboard_slot.height()), (16, 16));

        let copy_receipt = state
            .copy_history_original_with(&entry_id, |rgba| {
                clipboard_slot = rgba.clone();
                Ok(())
            })
            .expect("re-copy 4k original");
        assert_eq!((copy_receipt.width, copy_receipt.height), (3840, 2160));
        assert_eq!((clipboard_slot.width(), clipboard_slot.height()), (3840, 2160));
        assert_eq!(clipboard_slot.pixels(), img_4k.pixels());
        // Re-copying from history must NOT create a duplicate history record.
        assert_eq!(state.get_history_items().unwrap().len(), 1);

        // 3. Re-pin original 4K image from history and verify pin pixels match original 4K image.
        let (pin_receipt, _display_img) = state
            .pin_history_original_in_state(&entry_id, RectI32::new(40, 40, 1280, 720))
            .expect("re-pin 4k original");
        let pin_id = pin_receipt.pin_id.expect("pin id assigned");
        assert_eq!((pin_receipt.width, pin_receipt.height), (3840, 2160));
        let pinned_rgba = state
            .pin_manager
            .lock()
            .unwrap()
            .get_mut(pin_id)
            .expect("pin exists")
            .render_baked_rgba()
            .expect("render baked 4k pin");
        assert_eq!((pinned_rgba.width(), pinned_rgba.height()), (3840, 2160));
        assert_eq!(pinned_rgba.pixels(), img_4k.pixels());

        // 4. Move the saved 4K original away -> state immediately flips to OriginalMissing while
        // thumbnail preview remains viewable.
        let moved_path = root.path().join("moved_elsewhere.png");
        fs::rename(&saved_4k_path, &moved_path).expect("move original file");

        let after_move = state.get_history_items().expect("list after move");
        assert_eq!(
            after_move[0].original_state,
            HistoryOriginalState::OriginalMissing
        );
        assert!(after_move[0].thumbnail_available);
        assert!(state.resolve_history_original_path(&entry_id).is_err());
        assert!(
            state
                .copy_history_original_with(&entry_id, |_| Ok(()))
                .is_err()
        );
        assert!(
            state
                .pin_history_original_in_state(&entry_id, RectI32::new(0, 0, 200, 200))
                .is_err()
        );
        let missing_preview = state
            .get_history_preview(&entry_id)
            .expect("preview still works when original moved");
        assert!(
            missing_preview
                .data_url
                .as_deref()
                .is_some_and(|u| u.starts_with("data:image/webp;base64,"))
        );
        assert!(missing_preview.preview_width <= 480);
        assert!(missing_preview.preview_height <= 480);

        // 5. Record a thumbnail-only entry (no saved_path) -> clearly marked ThumbnailOnly,
        // preview opens cleanly, original actions reject cleanly.
        let thumb_only_img = make_patterned_image(640, 360);
        state.record_history_best_effort(&thumb_only_img, None, Some("copy".to_string()));
        let all_entries = state.get_history_items().expect("list all entries");
        assert_eq!(all_entries.len(), 2);
        let thumb_entry = &all_entries[0];
        assert_eq!(
            thumb_entry.original_state,
            HistoryOriginalState::ThumbnailOnly
        );
        assert!(thumb_entry.item.saved_path.is_none());
        let thumb_preview = state
            .get_history_preview(&thumb_entry.item.id)
            .expect("thumbnail-only preview opens cleanly");
        assert!(thumb_preview.data_url.is_some());
        assert!(
            state
                .copy_history_original_with(&thumb_entry.item.id, |_| Ok(()))
                .is_err()
        );
    }
}
