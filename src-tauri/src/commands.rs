//! Tauri v2 IPC commands, ephemeral Settings window lifecycle, and global shortcut registration.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::sync::Mutex;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use pinex_capture::{PermissionKind, PermissionStatus};
use pinex_core::config::{HotkeyConfig, PinDoubleClickAction, RecordFormat as CoreRecordFormat};
use pinex_core::geometry::RectI32;
use pinex_core::history::{HistoryEntry, HistoryPreview};
use pinex_core::image_buf::RgbaBuffer;
use pinex_core::memory::MemorySnapshot;
use pinex_native_ui::{
    OverlayPickMode, PinSummary, RecordHudAction, RecordHudCallback, RecordHudSnapshot,
};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use pinex_native_ui::{ScrollHudAction, ScrollHudSnapshot};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use pinex_scroll::{
    ScrollCaptureLoop, ScrollCaptureMode, ScrollDirection, ScrollLoopConfig, ScrollLoopState,
    ScrollStepAction, ScrollWheelTrigger, StitchConfig, StitchFrameOutcome,
    current_cursor_position, is_escape_key_pressed, send_scroll_wheel_pixels,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut};

use crate::autostart;
use crate::native_bridge;
use crate::ocr_models::OcrModelStatusDto;
use crate::save_dialog::{NativeSaveAsDialog, SaveAsResult};
use crate::state::{
    HistoryActionResult, HostAppConfig, HostState, HotkeyAction, PlatformInfoDto, TrayStatusDto,
};
use crate::tray;
use crate::updater::{self, UpdateStatusDto};

/// Window label for the ephemeral, hard-destroyed Settings WebView window.
pub const SETTINGS_WINDOW_LABEL: &str = "settings";

pub(crate) fn sanitize_settings_guide(guide: Option<&str>) -> Option<&'static str> {
    match guide.map(str::trim) {
        Some("permissions") => Some("permissions"),
        _ => None,
    }
}

pub(crate) fn sanitize_settings_section(section: Option<&str>) -> Option<&'static str> {
    match section.map(str::trim) {
        Some("general") => Some("general"),
        Some("hotkeys") => Some("hotkeys"),
        Some("capture-pin") => Some("capture-pin"),
        Some("output-palex") => Some("output-palex"),
        Some("ocr-scroll") => Some("ocr-scroll"),
        Some("recording") => Some("recording"),
        Some("memory") => Some("memory"),
        _ => None,
    }
}

/// Normalizes a shortcut accelerator string into the format accepted by `tauri-plugin-global-shortcut`.
#[must_use]
pub fn normalize_shortcut_for_plugin(raw: &str) -> String {
    raw.split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| match part.to_ascii_lowercase().as_str() {
            "opt" | "option" => "Alt",
            "commandorcontrol" | "cmdorctrl" | "cmdorcontrol" => "CmdOrControl",
            "cmd" | "command" | "meta" => "Super",
            "ctrl" | "control" => "Control",
            "shift" => "Shift",
            "alt" => "Alt",
            _ => part,
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// Parses a configured hotkey accelerator string into a Tauri global [`Shortcut`].
pub fn parse_shortcut_accelerator(raw: &str) -> Result<Shortcut, String> {
    let normalized = normalize_shortcut_for_plugin(raw);
    if normalized.is_empty() {
        return Err("shortcut accelerator is empty".to_string());
    }
    Shortcut::from_str(&normalized)
        .map_err(|err| format!("invalid shortcut '{raw}' (normalized '{normalized}'): {err}"))
}

/// Category of hotkey validation or OS registration conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyErrorKind {
    Invalid,
    Duplicate,
    Occupied,
}

/// Structured conflict error returned to the Settings UI when validating or binding hotkeys fails.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyConflictError {
    pub code: String,
    pub kind: HotkeyErrorKind,
    pub action: String,
    pub accelerator: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflicting_action: Option<String>,
    pub message: String,
}

impl HotkeyConflictError {
    #[must_use]
    pub fn new(
        kind: HotkeyErrorKind,
        action: impl Into<String>,
        accelerator: impl Into<String>,
        conflicting_action: Option<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code: "hotkey_conflict".to_string(),
            kind,
            action: action.into(),
            accelerator: accelerator.into(),
            conflicting_action,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn to_json_string(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| self.message.clone())
    }
}

/// Abstraction over OS global shortcut registration for transactional binding and unit testing.
pub trait ShortcutRegistrar {
    fn register_shortcut(&mut self, shortcut: Shortcut) -> Result<(), String>;
    fn unregister_shortcut(&mut self, shortcut: Shortcut) -> Result<(), String>;
}

struct TauriShortcutRegistrar<'a>(&'a tauri_plugin_global_shortcut::GlobalShortcut<tauri::Wry>);

impl ShortcutRegistrar for TauriShortcutRegistrar<'_> {
    fn register_shortcut(&mut self, shortcut: Shortcut) -> Result<(), String> {
        self.0.register(shortcut).map_err(|err| err.to_string())
    }

    fn unregister_shortcut(&mut self, shortcut: Shortcut) -> Result<(), String> {
        self.0.unregister(shortcut).map_err(|err| err.to_string())
    }
}

fn hotkey_entries(hotkeys: &HotkeyConfig) -> [(&'static str, HotkeyAction, &str); 6] {
    [
        ("capture_region", HotkeyAction::CaptureRegion, &hotkeys.capture_region),
        (
            "capture_last_region",
            HotkeyAction::CaptureLastRegion,
            &hotkeys.capture_last_region,
        ),
        ("pin_clipboard", HotkeyAction::PinClipboard, &hotkeys.pin_clipboard),
        (
            "toggle_pins_clickthrough",
            HotkeyAction::TogglePinsClickThrough,
            &hotkeys.toggle_pins_clickthrough,
        ),
        ("scroll_capture", HotkeyAction::ScrollCapture, &hotkeys.scroll_capture),
        ("record_screen", HotkeyAction::RecordScreen, &hotkeys.record_screen),
    ]
}

fn hotkey_value_for(hotkeys: &HotkeyConfig, action: HotkeyAction) -> &str {
    match action {
        HotkeyAction::CaptureRegion => &hotkeys.capture_region,
        HotkeyAction::CaptureLastRegion => &hotkeys.capture_last_region,
        HotkeyAction::PinClipboard => &hotkeys.pin_clipboard,
        HotkeyAction::TogglePinsClickThrough => &hotkeys.toggle_pins_clickthrough,
        HotkeyAction::ScrollCapture => &hotkeys.scroll_capture,
        HotkeyAction::RecordScreen => &hotkeys.record_screen,
    }
}

/// Validates, deduplicates, and transactionally binds `next_hotkeys` via `registrar` BEFORE
/// any configuration persistence occurs.
///
/// On parse error, duplicate shortcut, or OS registration conflict, all newly registered
/// shortcuts are rolled back while previously working shortcuts in `prev_map` remain bound.
pub fn validate_and_bind_hotkeys_with_registrar<R: ShortcutRegistrar>(
    registrar: &mut R,
    prev_hotkeys: &HotkeyConfig,
    prev_map: &HashMap<Shortcut, HotkeyAction>,
    next_hotkeys: &HotkeyConfig,
) -> Result<HashMap<Shortcut, HotkeyAction>, Box<HotkeyConflictError>> {
    struct ParsedEntry {
        name: &'static str,
        action: HotkeyAction,
        accel: String,
        shortcut: Shortcut,
        changed: bool,
    }

    let mut desired: Vec<ParsedEntry> = Vec::new();
    let mut seen: HashMap<Shortcut, (&'static str, bool)> = HashMap::new();

    // 1. Parse and deduplicate before touching any live OS registrations.
    for (name, action, raw_accel) in hotkey_entries(next_hotkeys) {
        let trimmed = raw_accel.trim();
        if trimmed.is_empty() {
            continue;
        }
        let shortcut = parse_shortcut_accelerator(trimmed).map_err(|err| {
            Box::new(HotkeyConflictError::new(
                HotkeyErrorKind::Invalid,
                name,
                trimmed,
                None,
                err,
            ))
        })?;
        let changed = normalize_shortcut_for_plugin(trimmed)
            != normalize_shortcut_for_plugin(hotkey_value_for(prev_hotkeys, action).trim());

        if let Some(&(existing_name, existing_changed)) = seen.get(&shortcut) {
            let (offending, other) = if changed && !existing_changed {
                (name, existing_name)
            } else if !changed && existing_changed {
                (existing_name, name)
            } else {
                (name, existing_name)
            };
            return Err(Box::new(HotkeyConflictError::new(
                HotkeyErrorKind::Duplicate,
                offending,
                trimmed,
                Some(other.to_string()),
                format!(
                    "shortcut '{trimmed}' for '{offending}' duplicates '{other}'"
                ),
            )));
        }

        seen.insert(shortcut, (name, changed));
        desired.push(ParsedEntry {
            name,
            action,
            accel: trimmed.to_string(),
            shortcut,
            changed,
        });
    }

    // 2. Register only shortcuts not already owned by `prev_map` (trying changed entries first).
    // Because existing working shortcuts are NOT unregistered beforehand, any failure leaves all
    // previous bindings continuously active after rolling back only newly registered entries.
    let mut to_register: Vec<&ParsedEntry> = desired
        .iter()
        .filter(|entry| !prev_map.contains_key(&entry.shortcut))
        .collect();
    to_register.sort_by_key(|entry| !entry.changed);

    let mut newly_registered: Vec<Shortcut> = Vec::new();
    for entry in to_register {
        if let Err(err) = registrar.register_shortcut(entry.shortcut) {
            for rollback in newly_registered.into_iter().rev() {
                let _ = registrar.unregister_shortcut(rollback);
            }
            return Err(Box::new(HotkeyConflictError::new(
                HotkeyErrorKind::Occupied,
                entry.name,
                entry.accel.clone(),
                None,
                format!(
                    "shortcut '{}' for '{}' could not be registered: {err}",
                    entry.accel, entry.name
                ),
            )));
        }
        newly_registered.push(entry.shortcut);
    }

    // 3. Unregister retired shortcuts that are no longer part of `desired`.
    let next_map: HashMap<Shortcut, HotkeyAction> = desired
        .iter()
        .map(|entry| (entry.shortcut, entry.action))
        .collect();
    for &old_shortcut in prev_map.keys() {
        if !next_map.contains_key(&old_shortcut) {
            let _ = registrar.unregister_shortcut(old_shortcut);
        }
    }

    Ok(next_map)
}

/// Validates and binds any changed hotkeys BEFORE persisting `next_config` to `state`,
/// rolling back OS registrations if disk persistence fails.
pub fn save_config_with_registrar<R: ShortcutRegistrar>(
    state: &HostState,
    next_config: HostAppConfig,
    registrar: &mut R,
) -> Result<(HostAppConfig, HostAppConfig), String> {
    let prev = state.get_config()?;
    let clean = next_config.sanitized();
    let hotkeys_changed = clean.core.hotkeys != prev.core.hotkeys;

    if !hotkeys_changed {
        return state.save_config(clean);
    }

    let prev_map = state.shortcut_map_snapshot();
    let next_map = validate_and_bind_hotkeys_with_registrar(
        registrar,
        &prev.core.hotkeys,
        &prev_map,
        &clean.core.hotkeys,
    )
    .map_err(|err| err.to_json_string())?;

    match state.save_config(clean) {
        Ok((prev_saved, saved)) => {
            state.replace_shortcut_map(next_map);
            Ok((prev_saved, saved))
        }
        Err(save_err) => {
            // Roll back OS shortcut bindings to restore the exact prior working set.
            for &added in next_map.keys() {
                if !prev_map.contains_key(&added) {
                    let _ = registrar.unregister_shortcut(added);
                }
            }
            for &removed in prev_map.keys() {
                if !next_map.contains_key(&removed) {
                    let _ = registrar.register_shortcut(removed);
                }
            }
            Err(save_err)
        }
    }
}

/// Shared config-save pipeline used by both direct Tauri commands and the ephemeral Settings worker.
///
/// Validates and binds hotkeys BEFORE saving `config.json`, propagates `scroll_action` updates
/// to all live native pin windows, syncs launch-at-login, and refreshes tray telemetry.
pub fn apply_and_save_config(
    app: &AppHandle,
    state: &HostState,
    config: HostAppConfig,
) -> Result<HostAppConfig, String> {
    let manager = app.global_shortcut();
    let mut registrar = TauriShortcutRegistrar(manager);
    let (prev, saved) = save_config_with_registrar(state, config, &mut registrar)?;

    if saved.core.pin.scroll_action != prev.core.pin.scroll_action {
        native_bridge::set_all_pin_windows_scroll_action(app, saved.core.pin.scroll_action);
    }
    if saved.core.launch_at_login != prev.core.launch_at_login
        && let Err(err) = autostart::sync_launch_at_login(saved.core.launch_at_login)
    {
        tracing::warn!(error = %err, "failed to sync launch_at_login");
    }
    tracing::info!(target: "audit", source = "gui", action = "save_config");
    tray::refresh_tray_status(app);
    Ok(saved)
}

/// Registers all configured global shortcuts gracefully on startup (logging conflicts without panicking).
pub fn register_all_hotkeys(app: &AppHandle, state: &HostState, hotkeys: &HotkeyConfig) {
    let manager = app.global_shortcut();
    let _ = manager.unregister_all();

    let mut map = HashMap::new();
    for (name, action, accel) in hotkey_entries(hotkeys) {
        let trimmed = accel.trim();
        if trimmed.is_empty() {
            continue;
        }
        match parse_shortcut_accelerator(trimmed) {
            Ok(shortcut) => {
                if map.contains_key(&shortcut) {
                    tracing::warn!(
                        hotkey = name,
                        accelerator = trimmed,
                        "skipping duplicate global shortcut binding"
                    );
                    continue;
                }
                match manager.register(shortcut) {
                    Ok(()) => {
                        map.insert(shortcut, action);
                    }
                    Err(err) => {
                        tracing::warn!(
                            hotkey = name,
                            accelerator = trimmed,
                            error = %err,
                            "global shortcut registration conflict; continuing without crash"
                        );
                    }
                }
            }
            Err(err) => {
                tracing::warn!(hotkey = name, error = %err, "ignoring malformed shortcut");
            }
        }
    }

    state.replace_shortcut_map(map);
}

/// Handles a triggered global shortcut action.
pub fn dispatch_hotkey_action(app: &AppHandle, action: HotkeyAction) {
    match action {
        HotkeyAction::CaptureRegion => {
            if let Err(err) = start_capture_overlay(app) {
                tracing::warn!(error = %err, "hotkey capture_region failed");
            }
        }
        HotkeyAction::CaptureLastRegion => {
            if let Err(err) = capture_last_region(app) {
                tracing::warn!(error = %err, "hotkey capture_last_region failed");
            }
        }
        HotkeyAction::PinClipboard => {
            if let Err(err) = pin_from_clipboard(app) {
                tracing::warn!(error = %err, "hotkey pin_clipboard failed");
            }
        }
        HotkeyAction::TogglePinsClickThrough => {
            toggle_all_pins_clickthrough_action(app);
        }
        HotkeyAction::ScrollCapture => {
            start_scroll_capture_background(app, None);
        }
        HotkeyAction::RecordScreen => {
            toggle_recording_action(app, None);
        }
    }
}

/// Lazily launches the isolated ephemeral Settings WebView child process (`--worker settings`),
/// or focuses it when already open.
///
/// Closing the Settings window exits the child process completely so the OS immediately reclaims
/// 100% of WebKit/WebView2/CoreUI/Metal memory while the tray daemon stays at ~13 MB forever.
pub fn open_or_focus_settings(app: &AppHandle, section: Option<&str>) -> Result<(), String> {
    open_or_focus_settings_with_guide(app, section, None, None)
}

/// Variant of [`open_or_focus_settings`] supporting `--audit-close-secs` in isolated `PINEX_DATA_DIR` QA.
pub fn open_or_focus_settings_with_audit(
    app: &AppHandle,
    section: Option<&str>,
    audit_close_after_secs: Option<u64>,
) -> Result<(), String> {
    open_or_focus_settings_with_guide(app, section, None, audit_close_after_secs)
}

/// Opens or focuses Settings with an optional contextual onboarding guide (e.g., `"permissions"`).
pub fn open_or_focus_settings_with_guide(
    app: &AppHandle,
    section: Option<&str>,
    guide: Option<&str>,
    audit_close_after_secs: Option<u64>,
) -> Result<(), String> {
    let state = app
        .try_state::<Arc<HostState>>()
        .ok_or_else(|| "host state unavailable".to_string())?;
    state
        .settings_supervisor
        .open_or_focus(app, section, guide, audit_close_after_secs)
}

/// Checks macOS Screen Recording permission before capture/scroll/record.
/// When missing, automatically opens Settings to the guided permission setup card.
fn ensure_screen_recording_or_guide(app: &AppHandle, state: &HostState) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        if !state.check_permissions().screen_recording {
            tray::hide_tray_popup(app);
            let _ = open_or_focus_settings_with_guide(
                app,
                Some("general"),
                Some("permissions"),
                None,
            );
            return Err("screen recording permission required; opened setup guide".to_string());
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, state);
    }
    Ok(())
}

/// Registers Pinex in macOS TCC permission settings and opens the matching System Settings pane.
pub fn request_permission_action(
    app: &AppHandle,
    kind: PermissionKind,
) -> Result<PermissionStatus, String> {
    let status = pinex_capture::request_permission(kind)?;
    tray::refresh_tray_status(app);
    Ok(status)
}

/// Opens the OS System Settings privacy pane for the requested permission kind.
pub fn open_permission_settings_action(kind: PermissionKind) -> Result<(), String> {
    pinex_capture::open_permission_settings(kind)
}

/// Resolves the enclosing `.app` bundle on macOS, or the executable path otherwise.
#[must_use]
pub fn resolve_app_bundle_or_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    #[cfg(target_os = "macos")]
    {
        for ancestor in exe.ancestors() {
            if ancestor
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
            {
                return Some(ancestor.to_path_buf());
            }
        }
    }
    Some(exe)
}

/// Reveals an existing file or bundle in Finder (macOS) or Explorer (Windows).
pub fn reveal_path_in_file_manager(target: &Path) -> Result<(), String> {
    if !target.exists() {
        return Err(format!("file no longer exists on disk: '{}'", target.display()));
    }
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("/usr/bin/open")
            .arg("-R")
            .arg(target)
            .status()
            .map_err(|err| format!("failed to reveal file in Finder: {err}"))?;
        if !status.success() {
            return Err(format!("open -R exited with {status}"));
        }
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(target.as_os_str());
        std::process::Command::new("explorer.exe")
            .arg(arg)
            .spawn()
            .map_err(|err| format!("failed to reveal file in Explorer: {err}"))?;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = target;
        Ok(())
    }
}

/// Reveals `Pinex.app` in Finder (macOS) or `pinex.exe` in Explorer (Windows).
pub fn reveal_app_in_finder_action() -> Result<(), String> {
    let target = resolve_app_bundle_or_exe()
        .ok_or_else(|| "failed to resolve application bundle path".to_string())?;
    reveal_path_in_file_manager(&target)
}

/// Reveals a saved capture history entry's original image file in Finder or File Explorer.
pub fn reveal_history_item_action(state: &HostState, id: &str) -> Result<(), String> {
    let path = state.resolve_history_original_path(id)?;
    reveal_path_in_file_manager(&path)
}

/// Loads the full-resolution original image for a history entry and opens it as a floating pin.
pub fn pin_history_original_action(
    app: &AppHandle,
    state: &HostState,
    id: &str,
) -> Result<HistoryActionResult, String> {
    let (entry, rgba) = state.load_history_original(id)?;
    let width = rgba.width();
    let height = rgba.height();
    let bounds = compute_clipboard_pin_bounds(state, width, height);
    let pin_id = create_pin_from_image(app, state, bounds, rgba)?;
    Ok(HistoryActionResult {
        id: entry.item.id,
        width,
        height,
        pin_id: Some(pin_id),
        path: entry.item.saved_path,
    })
}

/// Opens the native Save-As dialog to export an active pin once without changing defaults.
pub fn save_pin_as_action(state: &HostState, pin_id: u64) -> Result<Option<SaveAsResult>, String> {
    state.save_pin_as_with_dialog(pin_id, &NativeSaveAsDialog)
}

/// Opens the native Save-As dialog to export the current clipboard image once without changing defaults.
pub fn save_clipboard_as_action(state: &HostState) -> Result<Option<SaveAsResult>, String> {
    let Some(image) = state.read_clipboard_image()? else {
        return Err("no image currently in clipboard".to_string());
    };
    state.save_image_as(&image, "clipboard")
}

/// Opens the native Save-As dialog to export a saved history original once without changing defaults.
pub fn save_history_item_as_action(
    state: &HostState,
    id: &str,
) -> Result<Option<SaveAsResult>, String> {
    state.save_history_item_as_with_dialog(id, &NativeSaveAsDialog)
}

/// Cleanly relaunches Pinex (required on macOS after toggling Screen Recording TCC).
/// Becomes a safe no-op when running under isolated `PINEX_DATA_DIR` automated audits.
pub fn relaunch_application(app: &AppHandle) -> Result<(), String> {
    if autostart::is_autostart_isolated() {
        tracing::info!("skipping process relaunch while PINEX_DATA_DIR isolation is active");
        return Ok(());
    }
    let target = resolve_app_bundle_or_exe()
        .ok_or_else(|| "failed to resolve application bundle path".to_string())?;

    #[cfg(target_os = "macos")]
    {
        if target
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        {
            std::process::Command::new("/usr/bin/open")
                .arg("-n")
                .arg(&target)
                .spawn()
                .map_err(|err| format!("failed to relaunch Pinex.app: {err}"))?;
        } else {
            std::process::Command::new(&target)
                .spawn()
                .map_err(|err| format!("failed to relaunch pinex binary: {err}"))?;
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        std::process::Command::new(&target)
            .spawn()
            .map_err(|err| format!("failed to relaunch pinex: {err}"))?;
    }

    let handle = app.clone();
    thread::spawn(move || {
        thread::sleep(std::time::Duration::from_millis(120));
        quit_application(&handle);
    });
    Ok(())
}

/// Captures all displays and opens the native zero-WebView capture overlay.
pub fn start_capture_overlay(app: &AppHandle) -> Result<(), String> {
    open_overlay_with_pick_mode(app, OverlayPickMode::Capture)
}

/// Captures all displays and opens the capture overlay in scroll-region-picker mode.
pub fn start_scroll_region_picker(app: &AppHandle) -> Result<(), String> {
    open_overlay_with_pick_mode(app, OverlayPickMode::ScrollCapture)
}

/// Captures all displays and opens the capture overlay in screen-recording region-picker mode.
pub fn start_record_region_picker(app: &AppHandle) -> Result<(), String> {
    open_overlay_with_pick_mode(app, OverlayPickMode::Record)
}

fn open_overlay_with_pick_mode(app: &AppHandle, pick_mode: OverlayPickMode) -> Result<(), String> {
    let state = app
        .try_state::<Arc<HostState>>()
        .ok_or_else(|| "host state unavailable".to_string())?;
    ensure_screen_recording_or_guide(app, &state)?;
    let cfg = state.get_config()?;
    let session = state
        .capture_backend()
        .capture_all_displays(&[], cfg.core.capture.element_snap)
        .map_err(|err| err.to_string())?;

    let theme = state.resolve_ui_theme();
    let locale = state.resolve_ui_locale();
    native_bridge::open_capture_overlay_with_pick_mode(
        app,
        session,
        cfg.core.capture.window_snap,
        cfg.core.capture.element_snap,
        theme,
        locale,
        pick_mode,
    )
}

/// Immediately re-captures the last selected region and copies/saves it without opening an overlay.
pub fn capture_last_region(app: &AppHandle) -> Result<(), String> {
    let state = app
        .try_state::<Arc<HostState>>()
        .ok_or_else(|| "host state unavailable".to_string())?;
    ensure_screen_recording_or_guide(app, &state)?;
    let Some(region) = state.last_region() else {
        return start_capture_overlay(app);
    };
    let session = state
        .capture_backend()
        .capture_all_displays(&[], false)
        .map_err(|err| err.to_string())?;
    let cropped = session
        .crop_virtual_rect(&region)
        .map_err(|err| err.to_string())?;
    drop(session);

    let cfg = state.get_config()?;
    if cfg.core.capture.copy_on_finish {
        let res = state.copy_image(&cropped, "last-region");
        native_bridge::notify_copy_image_result(app, &state, region, &cropped, &res);
        res?;
    } else {
        let res = state.save_image(&cropped, "last-region");
        match &res {
            Ok(path) => native_bridge::notify_save_path_result(
                app,
                &state,
                region,
                false,
                Ok(path.as_path()),
            ),
            Err(err) => native_bridge::notify_save_path_result(
                app,
                &state,
                region,
                false,
                Err(err.as_str()),
            ),
        }
        let _ = res?;
    }
    tray::refresh_tray_status(app);
    Ok(())
}

/// Creates a floating pin window from an existing [`RgbaBuffer`].
pub fn create_pin_from_image(
    app: &AppHandle,
    state: &HostState,
    bounds: RectI32,
    image: RgbaBuffer,
) -> Result<u64, String> {
    let cfg = state.get_config()?;
    let opacity = cfg.core.pin.default_opacity;
    let double_click_closes = cfg.core.pin.double_click_action == PinDoubleClickAction::Close;
    let scroll_action = cfg.core.pin.scroll_action;
    let locale = state.resolve_ui_locale();
    let display_image = image.clone();

    let pin_id = {
        let mut pins = state
            .pin_manager
            .lock()
            .map_err(|_| "pin manager lock poisoned".to_string())?;
        pins.create_pin(bounds, image, opacity)
    };

    native_bridge::open_pin_window(
        app,
        pin_id,
        bounds,
        display_image,
        opacity,
        locale,
        double_click_closes,
        scroll_action,
    )?;
    let _ = state.memory_snapshot();
    tray::refresh_tray_status(app);
    Ok(pin_id)
}

/// Reads an image from the OS clipboard and pins it as a native floating window.
pub fn pin_from_clipboard(app: &AppHandle) -> Result<(), String> {
    let state = app
        .try_state::<Arc<HostState>>()
        .ok_or_else(|| "host state unavailable".to_string())?;
    let Some(image) = state.read_clipboard_image()? else {
        return Err("no image currently in clipboard".to_string());
    };
    let bounds = compute_clipboard_pin_bounds(&state, image.width(), image.height());
    let _ = create_pin_from_image(app, &state, bounds, image)?;
    Ok(())
}

fn compute_clipboard_pin_bounds(state: &HostState, img_w: u32, img_h: u32) -> RectI32 {
    let displays = state.capture_backend().list_displays().unwrap_or_default();
    let target_display = displays
        .iter()
        .find(|d| d.is_primary)
        .or_else(|| displays.first());
    let (screen_bounds, scale) = match target_display {
        Some(d) => (d.bounds, d.scale_factor.clamp(1.0, 4.0)),
        None => (RectI32::new(0, 0, 1440, 900), 1.0),
    };

    // On macOS, window bounds are in logical points while retina clipboard images may be 2x;
    // on Windows PMv2, window bounds are in physical pixels matching the clipboard pixel grid.
    let src_w = if cfg!(target_os = "macos") {
        f64::from(img_w.max(1)) / scale
    } else {
        f64::from(img_w.max(1))
    };
    let src_h = if cfg!(target_os = "macos") {
        f64::from(img_h.max(1)) / scale
    } else {
        f64::from(img_h.max(1))
    };

    let max_w = (f64::from(screen_bounds.width) * 0.65).max(320.0);
    let max_h = (f64::from(screen_bounds.height) * 0.65).max(240.0);
    let fit = (max_w / src_w).min(max_h / src_h).min(1.0);
    let min_dim = (64.0 * if cfg!(target_os = "windows") { scale } else { 1.0 }).round() as i32;
    let width = ((src_w * fit).round() as i32).max(min_dim);
    let height = ((src_h * fit).round() as i32).max(min_dim);

    let x = screen_bounds.x + ((screen_bounds.width - width) / 2).max(0);
    let y = screen_bounds.y + ((screen_bounds.height - height) / 2).max(0);
    RectI32::new(x, y, width, height)
}

/// Toggles click-through mode across all active floating pins.
pub fn toggle_all_pins_clickthrough_action(app: &AppHandle) {
    let Some(state) = app.try_state::<Arc<HostState>>() else {
        return;
    };
    let enabled = match state.pin_manager.lock() {
        Ok(mut pins) => pins.toggle_all_click_through(),
        Err(_) => return,
    };
    native_bridge::set_all_pin_windows_click_through(app, enabled);
    tray::refresh_tray_status(app);
}

/// Launches a scrolling capture flow:
/// - On macOS/Windows with `region == None`, opens the visual scroll-region picker overlay first.
/// - On macOS/Windows with `region == Some(r)`, runs the live interactive Scroll Capture HUD session
///   (click-through emerald border, floating control pill, and growing side preview strip).
/// - On other platforms, runs the bounded headless background scroll stitcher.
pub fn start_scroll_capture_background(app: &AppHandle, region: Option<RectI32>) {
    let Some(state) = app.try_state::<Arc<HostState>>() else {
        return;
    };
    if ensure_screen_recording_or_guide(app, &state).is_err() {
        return;
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        if state.is_scroll_active() {
            tracing::info!("scroll capture session already active; ignoring duplicate trigger");
            return;
        }
        let Some(target_region) = region else {
            if let Err(err) = start_scroll_region_picker(app) {
                tracing::warn!(error = %err, "failed to open scroll capture region picker");
            }
            return;
        };
        let shared = Arc::clone(state.inner());
        let app_handle = app.clone();
        let _ = thread::Builder::new()
            .name("pinex-scroll-capture".to_string())
            .spawn(move || {
                run_interactive_scroll_session(app_handle, shared, target_region);
            });
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let shared = Arc::clone(state.inner());
        let app_handle = app.clone();
        let _ = thread::Builder::new()
            .name("pinex-scroll-capture".to_string())
            .spawn(move || {
                match shared.run_scroll_capture(region) {
                    Ok(path) => {
                        tracing::info!(path = %path.display(), "scroll capture saved");
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "scroll capture failed");
                    }
                }
                tray::refresh_tray_status(&app_handle);
            });
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
struct InteractiveScrollGuard(Arc<HostState>);

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl Drop for InteractiveScrollGuard {
    fn drop(&mut self) {
        self.0.end_scroll_session();
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
struct ScrollSessionControl {
    auto_scroll: AtomicBool,
    mode_changed: AtomicBool,
    pending_finish: Mutex<Option<ScrollHudAction>>,
    last_snapshot: Mutex<ScrollHudSnapshot>,
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl ScrollSessionControl {
    fn new(initial: ScrollHudSnapshot) -> Self {
        Self {
            auto_scroll: AtomicBool::new(initial.auto_scroll),
            mode_changed: AtomicBool::new(false),
            pending_finish: Mutex::new(None),
            last_snapshot: Mutex::new(initial),
        }
    }

    fn set_pending_finish(&self, action: ScrollHudAction) {
        if let Ok(mut guard) = self.pending_finish.lock()
            && guard.is_none()
        {
            *guard = Some(action);
        }
    }

    fn pending_finish(&self) -> Option<ScrollHudAction> {
        self.pending_finish.lock().ok().and_then(|g| *g)
    }

    fn update_snapshot(&self, snapshot: ScrollHudSnapshot) {
        if let Ok(mut guard) = self.last_snapshot.lock() {
            *guard = snapshot;
        }
    }

    fn current_snapshot(&self) -> ScrollHudSnapshot {
        self.last_snapshot
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn run_interactive_scroll_session(app: AppHandle, state: Arc<HostState>, target_region: RectI32) {
    if !state.try_begin_scroll_session() {
        return;
    }
    let _guard = InteractiveScrollGuard(Arc::clone(&state));

    if target_region.width < 16 || target_region.height < 16 {
        tracing::warn!(?target_region, "ignoring scroll capture region smaller than 16x16");
        return;
    }

    // Allow the preceding capture overlay to finish ordering out before Frame 0.
    thread::sleep(Duration::from_millis(130));

    let Ok(cfg) = state.get_config() else {
        return;
    };
    let (screen_bounds, single_display_id, coord_dpi_scale) =
        resolve_screen_for_region(&state, target_region);
    let ax_trusted = state.check_permissions().accessibility;
    // When Auto mode is configured in Settings and Accessibility is granted, arm Auto mode in
    // safe cursor-wait state: scrolling starts automatically as soon as the pointer rests inside
    // the capture frame (and outside the control pill), never warping or fighting the mouse.
    let initial_auto = cfg.scroll.mode == ScrollCaptureMode::Auto && ax_trusted;
    let initial_snapshot = ScrollHudSnapshot {
        stitched_width: 0,
        stitched_height: 0,
        frames_stitched: 0,
        auto_scroll: initial_auto,
        waiting_for_cursor: initial_auto,
        at_bottom: false,
        ax_trusted,
    };

    let control = Arc::new(ScrollSessionControl::new(initial_snapshot.clone()));
    let control_cb = Arc::clone(&control);
    let state_cb = Arc::clone(&state);
    let app_cb = app.clone();

    let hud_cb: pinex_native_ui::ScrollHudCallback = Arc::new(move |action: ScrollHudAction| {
        match action {
            ScrollHudAction::ToggleAuto => {
                let live_trusted = state_cb.check_permissions().accessibility;
                let was_auto = control_cb.auto_scroll.load(Ordering::Acquire);
                if !was_auto && !live_trusted {
                    let _ = pinex_capture::request_permission(PermissionKind::Accessibility);
                    let mut snap = control_cb.current_snapshot();
                    snap.auto_scroll = false;
                    snap.waiting_for_cursor = true;
                    snap.ax_trusted = false;
                    control_cb.update_snapshot(snap.clone());
                    native_bridge::update_scroll_hud(&app_cb, snap, None);
                    return;
                }
                let next_auto = !was_auto;
                control_cb.auto_scroll.store(next_auto, Ordering::Release);
                control_cb.mode_changed.store(true, Ordering::Release);
                let mut snap = control_cb.current_snapshot();
                snap.auto_scroll = next_auto;
                snap.waiting_for_cursor = next_auto;
                snap.ax_trusted = live_trusted;
                if next_auto {
                    snap.at_bottom = false;
                }
                control_cb.update_snapshot(snap.clone());
                native_bridge::update_scroll_hud(&app_cb, snap, None);
            }
            ScrollHudAction::FinishCopy
            | ScrollHudAction::FinishPin
            | ScrollHudAction::FinishSave
            | ScrollHudAction::Cancel => {
                control_cb.set_pending_finish(action);
            }
        }
    });

    let theme = state.resolve_ui_theme();
    let locale = state.resolve_ui_locale();
    let (hud_window_ids, control_rect) = match native_bridge::open_scroll_hud(
        &app,
        target_region,
        screen_bounds,
        initial_snapshot,
        theme,
        locale,
        hud_cb,
    ) {
        Ok(res) => res,
        Err(err) => {
            tracing::warn!(error = %err, "failed to open live scroll HUD");
            return;
        }
    };

    let loop_cfg = ScrollLoopConfig {
        mode: ScrollCaptureMode::Manual,
        direction: ScrollDirection::Vertical,
        max_frames: 150,
        stitch: StitchConfig {
            max_consecutive_duplicates: 4,
            ..StitchConfig::default()
        },
        ..ScrollLoopConfig::default()
    };

    let mut scroll_loop = ScrollCaptureLoop::new(loop_cfg);
    if let Err(err) = scroll_loop.start() {
        tracing::warn!(error = %err, "failed to start scroll capture loop");
        native_bridge::close_scroll_hud(&app);
        return;
    }

    let trigger = ScrollWheelTrigger::from_explicit_user_action();
    let mut at_bottom = false;
    let mut reached_max = false;
    let mut auto_anchor: Option<(i32, i32)> = None;
    let mut settle_candidate: Option<((i32, i32), std::time::Instant)> = None;
    let mut waiting_for_cursor = initial_auto;
    let mut auto_steps_sent: u32 = 0;
    const MAX_AUTO_STEPS_PER_BURST: u32 = 60;
    let auto_mouse_escape_px = (42.0 * coord_dpi_scale).round().max(42.0) as i32;
    let auto_settle_drift_px = (8.0 * coord_dpi_scale).round().max(8.0) as i32;
    let logical_region_h = f64::from(target_region.height) / coord_dpi_scale.max(1.0);
    const AUTO_SETTLE_MS: u64 = 220;

    while control.pending_finish().is_none() && !state.is_quitting() {
        // Hardware global Escape kill-switch: always aborts immediately regardless of app focus.
        if is_escape_key_pressed() {
            control.set_pending_finish(ScrollHudAction::Cancel);
            break;
        }

        let mut auto_active = control.auto_scroll.load(Ordering::Acquire);
        if control.mode_changed.swap(false, Ordering::AcqRel) {
            auto_steps_sent = 0;
            auto_anchor = None;
            settle_candidate = None;
            if auto_active {
                at_bottom = false;
                waiting_for_cursor = true;
                scroll_loop.reset_stall_counters();
            } else {
                waiting_for_cursor = false;
            }
            let stats = scroll_loop.stats();
            let snap = ScrollHudSnapshot {
                stitched_width: stats.stitched_width,
                stitched_height: stats.stitched_height,
                frames_stitched: stats.frames_stitched,
                auto_scroll: auto_active,
                waiting_for_cursor,
                at_bottom,
                ax_trusted: state.check_permissions().accessibility,
            };
            control.update_snapshot(snap.clone());
            native_bridge::update_scroll_hud(&app, snap, None);
        }

        // Cursor-safety guard for Auto mode:
        // - Never warp the cursor.
        // - Wait until pointer moves inside `target_region` (and OFF `control_rect`) and rests
        //   within <= 8px for 220ms before locking `auto_anchor`.
        // - Once locked, ANY deliberate pointer move (> 42px) or exit immediately pauses Auto.
        if auto_active {
            match (auto_anchor, current_cursor_position()) {
                (None, Some(cur))
                    if cursor_ready_for_auto(cur, target_region, control_rect) =>
                {
                    let now = std::time::Instant::now();
                    let settled = match settle_candidate {
                        Some((prev, since))
                            if (cur.0 - prev.0).abs() <= auto_settle_drift_px
                                && (cur.1 - prev.1).abs() <= auto_settle_drift_px =>
                        {
                            now.duration_since(since) >= Duration::from_millis(AUTO_SETTLE_MS)
                        }
                        _ => {
                            settle_candidate = Some((cur, now));
                            false
                        }
                    };
                    if settled {
                        auto_anchor = Some(cur);
                        settle_candidate = None;
                        waiting_for_cursor = false;
                        at_bottom = false;
                        scroll_loop.reset_stall_counters();
                        scroll_loop.set_mode(ScrollCaptureMode::Auto);
                        let stats = scroll_loop.stats();
                        let snap = ScrollHudSnapshot {
                            stitched_width: stats.stitched_width,
                            stitched_height: stats.stitched_height,
                            frames_stitched: stats.frames_stitched,
                            auto_scroll: true,
                            waiting_for_cursor: false,
                            at_bottom: false,
                            ax_trusted: state.check_permissions().accessibility,
                        };
                        control.update_snapshot(snap.clone());
                        native_bridge::update_scroll_hud(&app, snap, None);

                        // Fire the first smooth scroll glide immediately once Frame 0 is captured
                        // so the very next capture observes fresh scrolled pixels.
                        if stats.frames_stitched >= 1 && !is_escape_key_pressed() {
                            let step_px =
                                -((logical_region_h * 0.32).clamp(140.0, 260.0) as i32);
                            if let Err(err) = send_scroll_wheel_pixels(
                                &trigger,
                                ScrollDirection::Vertical,
                                step_px,
                                None,
                            ) {
                                tracing::warn!(
                                    error = %err,
                                    "initial auto-scroll wheel post failed; pausing auto mode"
                                );
                                auto_active = false;
                                auto_anchor = None;
                                control.auto_scroll.store(false, Ordering::Release);
                                let err_snap = ScrollHudSnapshot {
                                    stitched_width: stats.stitched_width,
                                    stitched_height: stats.stitched_height,
                                    frames_stitched: stats.frames_stitched,
                                    auto_scroll: false,
                                    waiting_for_cursor: true,
                                    at_bottom,
                                    ax_trusted: false,
                                };
                                control.update_snapshot(err_snap.clone());
                                native_bridge::update_scroll_hud(&app, err_snap, None);
                            } else {
                                auto_steps_sent = auto_steps_sent.saturating_add(1);
                                sleep_interruptible(&control, &state, 130);
                                continue;
                            }
                        }
                    } else {
                        waiting_for_cursor = true;
                    }
                }
                (None, _) => {
                    settle_candidate = None;
                    waiting_for_cursor = true;
                }
                (Some((ax, ay)), Some(cur)) => {
                    let moved_away = (cur.0 - ax).abs() > auto_mouse_escape_px
                        || (cur.1 - ay).abs() > auto_mouse_escape_px
                        || !cursor_ready_for_auto(cur, target_region, control_rect);
                    if moved_away || auto_steps_sent >= MAX_AUTO_STEPS_PER_BURST {
                        auto_active = false;
                        auto_anchor = None;
                        settle_candidate = None;
                        waiting_for_cursor = false;
                        control.auto_scroll.store(false, Ordering::Release);
                        let stats = scroll_loop.stats();
                        let snap = ScrollHudSnapshot {
                            stitched_width: stats.stitched_width,
                            stitched_height: stats.stitched_height,
                            frames_stitched: stats.frames_stitched,
                            auto_scroll: false,
                            waiting_for_cursor: false,
                            at_bottom,
                            ax_trusted: state.check_permissions().accessibility,
                        };
                        control.update_snapshot(snap.clone());
                        native_bridge::update_scroll_hud(&app, snap, None);
                    }
                }
                (Some(_), None) => {
                    auto_active = false;
                    auto_anchor = None;
                    settle_candidate = None;
                    waiting_for_cursor = false;
                    control.auto_scroll.store(false, Ordering::Release);
                }
            }
        }

        if reached_max {
            sleep_interruptible(&control, &state, 100);
            continue;
        }

        let effective_auto = auto_active && !waiting_for_cursor && auto_anchor.is_some();
        scroll_loop.set_mode(if effective_auto {
            ScrollCaptureMode::Auto
        } else {
            ScrollCaptureMode::Manual
        });

        let frame = match state.capture_backend().capture_region_fast(
            target_region,
            single_display_id,
            &hud_window_ids,
        ) {
            Ok(f) => f,
            Err(err) => {
                tracing::warn!(error = %err, "scroll region fast capture failed");
                break;
            }
        };

        match scroll_loop.push_frame(&frame) {
            Ok(ScrollStepAction::Continue {
                outcome,
                should_send_scroll,
                stats,
            }) => {
                let grew = matches!(
                    outcome,
                    StitchFrameOutcome::Initialized | StitchFrameOutcome::Appended { .. }
                );
                if grew {
                    at_bottom = false;
                    let preview = scroll_loop.build_preview_thumbnail(312, 1120);
                    let snap = ScrollHudSnapshot {
                        stitched_width: stats.stitched_width,
                        stitched_height: stats.stitched_height,
                        frames_stitched: stats.frames_stitched,
                        auto_scroll: auto_active,
                        waiting_for_cursor,
                        at_bottom: false,
                        ax_trusted: state.check_permissions().accessibility,
                    };
                    control.update_snapshot(snap.clone());
                    native_bridge::update_scroll_hud(&app, snap, preview);
                }

                if should_send_scroll
                    && effective_auto
                    && control.pending_finish().is_none()
                    && !is_escape_key_pressed()
                {
                    // Re-verify pointer has not moved right before injecting a wheel tick.
                    let still_anchored = auto_anchor.zip(current_cursor_position()).is_some_and(
                        |((ax, ay), cur)| {
                            (cur.0 - ax).abs() <= auto_mouse_escape_px
                                && (cur.1 - ay).abs() <= auto_mouse_escape_px
                                && cursor_ready_for_auto(cur, target_region, control_rect)
                        },
                    );
                    if !still_anchored {
                        auto_anchor = None;
                        settle_candidate = None;
                        waiting_for_cursor = false;
                        control.auto_scroll.store(false, Ordering::Release);
                        let snap = ScrollHudSnapshot {
                            stitched_width: stats.stitched_width,
                            stitched_height: stats.stitched_height,
                            frames_stitched: stats.frames_stitched,
                            auto_scroll: false,
                            waiting_for_cursor: false,
                            at_bottom,
                            ax_trusted: state.check_permissions().accessibility,
                        };
                        control.update_snapshot(snap.clone());
                        native_bridge::update_scroll_hud(&app, snap, None);
                    } else {
                        let step_px =
                            -((logical_region_h * 0.32).clamp(140.0, 260.0) as i32);
                        // NEVER pass a cursor warp point: wheel posts cleanly at the user's cursor.
                        if let Err(err) = send_scroll_wheel_pixels(
                            &trigger,
                            ScrollDirection::Vertical,
                            step_px,
                            None,
                        ) {
                            tracing::warn!(
                                error = %err,
                                "synthetic scroll failed; falling back to manual scroll mode"
                            );
                            auto_anchor = None;
                            settle_candidate = None;
                            waiting_for_cursor = false;
                            control.auto_scroll.store(false, Ordering::Release);
                            let snap = ScrollHudSnapshot {
                                stitched_width: stats.stitched_width,
                                stitched_height: stats.stitched_height,
                                frames_stitched: stats.frames_stitched,
                                auto_scroll: false,
                                waiting_for_cursor: true,
                                at_bottom,
                                ax_trusted: false,
                            };
                            control.update_snapshot(snap.clone());
                            native_bridge::update_scroll_hud(&app, snap, None);
                        } else {
                            auto_steps_sent = auto_steps_sent.saturating_add(1);
                        }
                    }
                }
            }
            Ok(ScrollStepAction::AutoStopped { stats }) => {
                auto_anchor = None;
                settle_candidate = None;
                waiting_for_cursor = false;
                control.auto_scroll.store(false, Ordering::Release);
                at_bottom = true;
                scroll_loop.resume_manual_after_autostop();
                let snap = ScrollHudSnapshot {
                    stitched_width: stats.stitched_width,
                    stitched_height: stats.stitched_height,
                    frames_stitched: stats.frames_stitched,
                    auto_scroll: false,
                    waiting_for_cursor: false,
                    at_bottom: true,
                    ax_trusted: state.check_permissions().accessibility,
                };
                control.update_snapshot(snap.clone());
                native_bridge::update_scroll_hud(&app, snap, None);
            }
            Ok(ScrollStepAction::MaxFramesReached { stats }) => {
                auto_anchor = None;
                settle_candidate = None;
                waiting_for_cursor = false;
                control.auto_scroll.store(false, Ordering::Release);
                at_bottom = true;
                reached_max = true;
                let snap = ScrollHudSnapshot {
                    stitched_width: stats.stitched_width,
                    stitched_height: stats.stitched_height,
                    frames_stitched: stats.frames_stitched,
                    auto_scroll: false,
                    waiting_for_cursor: false,
                    at_bottom: true,
                    ax_trusted: state.check_permissions().accessibility,
                };
                control.update_snapshot(snap.clone());
                native_bridge::update_scroll_hud(&app, snap, None);
            }
            Err(err) => {
                tracing::warn!(error = %err, "scroll stitcher error");
                break;
            }
        }

        let delay_ms = if control.auto_scroll.load(Ordering::Acquire) && !waiting_for_cursor {
            130
        } else {
            55
        };
        sleep_interruptible(&control, &state, delay_ms);
    }

    native_bridge::close_scroll_hud(&app);

    let finish_action = if state.is_quitting() {
        ScrollHudAction::Cancel
    } else {
        control.pending_finish().unwrap_or(ScrollHudAction::Cancel)
    };

    if scroll_loop.state() == ScrollLoopState::Idle || scroll_loop.stats().frames_stitched == 0 {
        scroll_loop.cancel();
        tray::refresh_tray_status(&app);
        return;
    }

    match finish_action {
        ScrollHudAction::Cancel | ScrollHudAction::ToggleAuto => {
            scroll_loop.cancel();
        }
        ScrollHudAction::FinishCopy => match scroll_loop.finish_to_buffer() {
            Ok(img) => {
                let res = state.copy_image(&img, "scroll");
                if let Err(ref err) = res {
                    tracing::warn!(error = %err, "failed to copy stitched scroll image");
                }
                native_bridge::notify_copy_image_result(&app, &state, target_region, &img, &res);
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to finalize stitched scroll buffer");
            }
        },
        ScrollHudAction::FinishSave => match state.allocate_scroll_output_path() {
            Ok(output_path) => match scroll_loop.finish_to_png(&output_path) {
                Ok(_) => {
                    tracing::info!(path = %output_path.display(), "scroll capture saved");
                    native_bridge::notify_save_path_result(
                        &app,
                        &state,
                        target_region,
                        false,
                        Ok(output_path.as_path()),
                    );
                    let copy_also = state
                        .get_config()
                        .map(|c| c.core.capture.copy_on_finish)
                        .unwrap_or(true);
                    if let Ok(bytes) = std::fs::read(&output_path)
                        && let Ok(decoded) = RgbaBuffer::decode_png(&bytes)
                    {
                        if copy_also
                            && let Err(err) = pinex_core::clipboard::write_clipboard_image_rgba(&decoded)
                        {
                            tracing::warn!(error = %err, "failed to copy saved scroll image to clipboard");
                            state.record_last_error(format!(
                                "scroll save clipboard write failed: {err}"
                            ));
                        }
                        state.record_saved_scroll_history(&decoded, Some(output_path));
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "failed to write stitched scroll PNG");
                    native_bridge::notify_save_path_result(
                        &app,
                        &state,
                        target_region,
                        false,
                        Err(&err.to_string()),
                    );
                }
            },
            Err(err) => {
                tracing::warn!(error = %err, "failed to allocate scroll output path");
            }
        },
        ScrollHudAction::FinishPin => match scroll_loop.finish_to_buffer() {
            Ok(img) => {
                let scale =
                    (f64::from(img.width()) / f64::from(target_region.width.max(1))).clamp(1.0, 4.0);
                let logical_w = (f64::from(img.width()) / scale).max(64.0);
                let logical_h = (f64::from(img.height()) / scale).max(64.0);
                let max_w = f64::from(target_region.width.clamp(180, 640));
                let max_h = f64::from((screen_bounds.height - 80).clamp(240, 820));
                let fit = (max_w / logical_w).min(max_h / logical_h).min(1.0);
                let pin_w = (logical_w * fit).round().max(120.0) as i32;
                let pin_h = (logical_h * fit).round().max(120.0) as i32;
                let pin_x = target_region.x.clamp(
                    screen_bounds.x + 16,
                    (screen_bounds.right() - pin_w - 16).max(screen_bounds.x + 16),
                );
                let pin_y = target_region.y.clamp(
                    screen_bounds.y + 32,
                    (screen_bounds.bottom() - pin_h - 16).max(screen_bounds.y + 32),
                );
                let pin_bounds = RectI32::new(pin_x, pin_y, pin_w, pin_h);
                if let Err(err) = create_pin_from_image(&app, &state, pin_bounds, img) {
                    tracing::warn!(error = %err, "failed to pin stitched scroll capture");
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to finalize stitched scroll buffer for pin");
            }
        },
    }

    tray::refresh_tray_status(&app);
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn cursor_inside_region(pt: (i32, i32), region: RectI32) -> bool {
    let inset_x = (region.width / 8).clamp(0, 6);
    let inset_y = (region.height / 8).clamp(0, 6);
    pt.0 >= region.x + inset_x
        && pt.0 < region.right() - inset_x
        && pt.1 >= region.y + inset_y
        && pt.1 < region.bottom() - inset_y
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn cursor_ready_for_auto(pt: (i32, i32), region: RectI32, control_rect: RectI32) -> bool {
    if !cursor_inside_region(pt, region) {
        return false;
    }
    if control_rect.width > 0 && control_rect.height > 0 {
        let over_control = pt.0 >= control_rect.x - 6
            && pt.0 < control_rect.right() + 6
            && pt.1 >= control_rect.y - 6
            && pt.1 < control_rect.bottom() + 6;
        if over_control {
            return false;
        }
    }
    true
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn resolve_screen_for_region(state: &HostState, region: RectI32) -> (RectI32, Option<u32>, f64) {
    let cx = region.x + region.width / 2;
    let cy = region.y + region.height / 2;
    let coord_scale_of = |scale: f64| -> f64 {
        if cfg!(target_os = "windows") {
            scale.clamp(1.0, 4.0)
        } else {
            1.0
        }
    };
    if let Ok(displays) = state.capture_backend().list_displays() {
        if let Some(d) = displays.iter().find(|d| {
            region.x >= d.bounds.x
                && region.y >= d.bounds.y
                && region.right() <= d.bounds.right()
                && region.bottom() <= d.bounds.bottom()
        }) {
            return (d.bounds, Some(d.id), coord_scale_of(d.scale_factor));
        }
        if let Some(d) = displays.iter().find(|d| {
            cx >= d.bounds.x
                && cy >= d.bounds.y
                && cx < d.bounds.right()
                && cy < d.bounds.bottom()
        }) {
            return (d.bounds, None, coord_scale_of(d.scale_factor));
        }
        if let Some(primary) = displays
            .iter()
            .find(|d| d.is_primary)
            .or_else(|| displays.first())
        {
            return (primary.bounds, None, coord_scale_of(primary.scale_factor));
        }
    }
    (RectI32::new(0, 0, 1440, 900), None, 1.0)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn sleep_interruptible(control: &ScrollSessionControl, state: &HostState, total_ms: u64) {
    let mut elapsed = 0u64;
    while elapsed < total_ms {
        if is_escape_key_pressed() {
            control.set_pending_finish(ScrollHudAction::Cancel);
            break;
        }
        if control.pending_finish().is_some()
            || state.is_quitting()
            || control.mode_changed.load(Ordering::Acquire)
        {
            break;
        }
        let step = (total_ms - elapsed).min(20);
        thread::sleep(Duration::from_millis(step));
        elapsed += step;
    }
}

struct InteractiveRecordGuard {
    app: AppHandle,
    state: Arc<HostState>,
}

impl Drop for InteractiveRecordGuard {
    fn drop(&mut self) {
        native_bridge::close_record_hud(&self.app);
        self.state.end_record_session();
        tray::refresh_tray_status(&self.app);
    }
}

fn resolve_record_screen_bounds(state: &HostState, region: RectI32) -> RectI32 {
    let cx = region.x + region.width / 2;
    let cy = region.y + region.height / 2;
    if let Ok(displays) = state.capture_backend().list_displays() {
        if let Some(d) = displays.iter().find(|d| {
            region.x >= d.bounds.x
                && region.y >= d.bounds.y
                && region.right() <= d.bounds.right()
                && region.bottom() <= d.bounds.bottom()
        }) {
            return d.bounds;
        }
        if let Some(d) = displays.iter().find(|d| {
            cx >= d.bounds.x
                && cy >= d.bounds.y
                && cx < d.bounds.right()
                && cy < d.bounds.bottom()
        }) {
            return d.bounds;
        }
        if let Some(primary) = displays
            .iter()
            .find(|d| d.is_primary)
            .or_else(|| displays.first())
        {
            return primary.bounds;
        }
    }
    RectI32::new(0, 0, 1440, 900)
}

/// Launches or stops screen recording:
/// - While recording is active, immediately requests Stop & Save (funneling through the live HUD monitor).
/// - When idle with `region == None` (tray button or global hotkey), opens the native region-picker
///   overlay in Record mode so the user can pick a window, drag a region, or press `F` for full screen.
/// - When idle with `region == Some(r)`, starts an interactive recording session with a native
///   zero-WebView HUD (excluded from capture), live timer, Stop/Cancel buttons, and completion toast.
pub fn toggle_recording_action(app: &AppHandle, region: Option<RectI32>) {
    let Some(state) = app.try_state::<Arc<HostState>>() else {
        return;
    };
    if state.is_recording() {
        state.request_record_action(RecordHudAction::Stop);
        return;
    }
    if ensure_screen_recording_or_guide(app, &state).is_err() {
        return;
    }
    let Some(target_region) = region else {
        if let Err(err) = start_record_region_picker(app) {
            tracing::warn!(error = %err, "failed to open screen recording region picker");
            let fallback_anchor = resolve_record_screen_bounds(&state, RectI32::new(0, 0, 1, 1));
            native_bridge::notify_record_failed(app, &state, fallback_anchor, &err);
        }
        return;
    };

    let shared = Arc::clone(state.inner());
    let app_handle = app.clone();
    let _ = thread::Builder::new()
        .name("pinex-record-session".to_string())
        .spawn(move || {
            run_interactive_record_session(app_handle, shared, target_region);
        });
}

fn run_interactive_record_session(app: AppHandle, state: Arc<HostState>, target_region: RectI32) {
    if !state.try_begin_record_session() {
        return;
    }
    let _guard = InteractiveRecordGuard {
        app: app.clone(),
        state: Arc::clone(&state),
    };

    if target_region.width < 16 || target_region.height < 16 {
        tracing::warn!(?target_region, "ignoring record region smaller than 16x16");
        native_bridge::notify_record_failed(
            &app,
            &state,
            target_region,
            "Selected recording area is too small",
        );
        return;
    }

    // Wait briefly so the preceding capture overlay finishes compositing out before Frame 0.
    thread::sleep(Duration::from_millis(110));
    if state.is_quitting() || state.take_pending_record_action().is_some() {
        return;
    }

    let Ok(cfg) = state.get_config() else {
        return;
    };
    let screen_bounds = resolve_record_screen_bounds(&state, target_region);
    let format_label = match cfg.core.record.format {
        CoreRecordFormat::Mp4 => "MP4".to_string(),
        CoreRecordFormat::Gif => "GIF".to_string(),
    };
    let fps = cfg.core.record.fps.clamp(1, 60);
    let width = ((target_region.width.max(2) as u32) & !1).max(2);
    let height = ((target_region.height.max(2) as u32) & !1).max(2);
    let mut snapshot = RecordHudSnapshot {
        elapsed_secs: 0,
        format_label,
        fps,
        width,
        height,
        finalizing: false,
    };

    let cb_state = Arc::clone(&state);
    let hud_cb: RecordHudCallback = Arc::new(move |action: RecordHudAction| {
        cb_state.request_record_action(action);
    });

    let theme = state.resolve_ui_theme();
    let locale = state.resolve_ui_locale();
    if let Err(err) = native_bridge::open_record_hud(
        &app,
        target_region,
        screen_bounds,
        snapshot.clone(),
        theme,
        locale,
        hud_cb,
    ) {
        tracing::warn!(error = %err, "failed to open live screen recording HUD");
    }

    if let Err(err) = state.start_recording_worker(Some(target_region)) {
        tracing::warn!(error = %err, "failed to start screen recording worker");
        native_bridge::close_record_hud(&app);
        native_bridge::notify_record_failed(&app, &state, target_region, &err);
        return;
    }

    tracing::info!(?target_region, fps, "ephemeral screen recording started");
    tray::refresh_tray_status(&app);

    let started = Instant::now();
    let mut last_secs = 0u64;
    let mut worker_exited = false;
    let requested_action = loop {
        if state.is_quitting() {
            break RecordHudAction::Stop;
        }
        if let Some(action) = state.take_pending_record_action() {
            break action;
        }
        if !state.is_record_worker_running() {
            worker_exited = true;
            break RecordHudAction::Stop;
        }
        let elapsed_secs = started.elapsed().as_secs();
        if elapsed_secs != last_secs {
            last_secs = elapsed_secs;
            snapshot.elapsed_secs = elapsed_secs;
            native_bridge::update_record_hud(&app, snapshot.clone());
        }
        thread::sleep(Duration::from_millis(120));
    };

    if requested_action == RecordHudAction::Cancel && !worker_exited {
        let cancel_res = state.cancel_recording_worker();
        native_bridge::close_record_hud(&app);
        match cancel_res {
            Ok(_) => {
                tracing::info!("screen recording cancelled and discarded");
                native_bridge::notify_record_cancelled(&app, &state, target_region);
            }
            Err(err) => {
                tracing::warn!(error = %err, "screen recording cancel encountered error");
                native_bridge::notify_record_cancelled(&app, &state, target_region);
            }
        }
        return;
    }

    if !worker_exited {
        snapshot.elapsed_secs = started.elapsed().as_secs();
        snapshot.finalizing = true;
        native_bridge::update_record_hud(&app, snapshot);
    }

    let outcome = if worker_exited {
        state
            .take_finished_recording_worker()
            .unwrap_or_else(|| state.stop_recording_worker())
    } else {
        state.stop_recording_worker()
    };

    native_bridge::close_record_hud(&app);

    match outcome {
        Ok(summary) if summary.cancelled => {
            tracing::info!("screen recording cancelled");
            native_bridge::notify_record_cancelled(&app, &state, target_region);
        }
        Ok(summary) => {
            let output_path = PathBuf::from(&summary.output_path);
            tracing::info!(
                output = %summary.output_path,
                encoded = summary.metrics.frames_encoded,
                dropped = summary.metrics.frames_dropped,
                elapsed_ms = summary.elapsed_ms,
                "screen recording finalized"
            );
            if output_path.exists() {
                native_bridge::notify_record_saved(
                    &app,
                    &state,
                    target_region,
                    &output_path,
                    summary.elapsed_ms,
                );
                if !autostart::is_autostart_isolated()
                    && !state.is_quitting()
                    && let Err(err) = reveal_path_in_file_manager(&output_path)
                {
                    tracing::warn!(error = %err, "failed to reveal saved recording in file manager");
                }
            } else {
                native_bridge::notify_record_failed(
                    &app,
                    &state,
                    target_region,
                    "No video frames were captured",
                );
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, "screen recording failed");
            native_bridge::notify_record_failed(&app, &state, target_region, &err);
        }
    }
}

/// Gracefully shuts down all workers/pins and terminates the application.
pub fn quit_application(app: &AppHandle) {
    native_bridge::close_capture_overlay(app);
    native_bridge::close_scroll_hud(app);
    native_bridge::close_record_hud(app);
    native_bridge::close_ocr_panel(app);
    native_bridge::close_all_pin_windows(app);
    if let Some(state) = app.try_state::<Arc<HostState>>() {
        state.shutdown();
    }
    app.exit(0);
}

#[tauri::command]
pub fn get_config(state: State<'_, Arc<HostState>>) -> Result<HostAppConfig, String> {
    state.get_config()
}

#[tauri::command]
pub async fn save_config(
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
    config: HostAppConfig,
) -> Result<HostAppConfig, String> {
    apply_and_save_config(&app, &state, config)
}

#[tauri::command]
pub fn get_memory_stats(state: State<'_, Arc<HostState>>) -> MemorySnapshot {
    state.memory_snapshot()
}

#[tauri::command]
pub fn list_active_pins(state: State<'_, Arc<HostState>>) -> Result<Vec<PinSummary>, String> {
    state.list_active_pins()
}

#[tauri::command]
pub async fn close_all_pins(
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<usize, String> {
    let closed = {
        let mut pins = state
            .pin_manager
            .lock()
            .map_err(|_| "pin manager lock poisoned".to_string())?;
        pins.close_all()
    };
    native_bridge::close_all_pin_windows(&app);
    let _ = state.memory_snapshot();
    tray::refresh_tray_status(&app);
    Ok(closed)
}

#[tauri::command]
pub async fn release_idle_pin_caches(
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<MemorySnapshot, String> {
    let snap = state.release_idle_pin_caches()?;
    tray::refresh_tray_status(&app);
    Ok(snap)
}

#[tauri::command]
pub fn get_history_items(state: State<'_, Arc<HostState>>) -> Result<Vec<HistoryEntry>, String> {
    state.get_history_items()
}

#[tauri::command]
pub fn get_history_preview(
    state: State<'_, Arc<HostState>>,
    id: String,
) -> Result<HistoryPreview, String> {
    state.get_history_preview(&id)
}

#[tauri::command]
pub async fn reveal_history_item(
    state: State<'_, Arc<HostState>>,
    id: String,
) -> Result<(), String> {
    reveal_history_item_action(state.inner(), &id)
}

#[tauri::command]
pub async fn copy_history_original(
    state: State<'_, Arc<HostState>>,
    id: String,
) -> Result<HistoryActionResult, String> {
    let shared = Arc::clone(state.inner());
    tauri::async_runtime::spawn_blocking(move || shared.copy_history_original(&id))
        .await
        .map_err(|err| format!("history copy task failed: {err}"))?
}

#[tauri::command]
pub async fn pin_history_original(
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
    id: String,
) -> Result<HistoryActionResult, String> {
    pin_history_original_action(&app, state.inner(), &id)
}

#[tauri::command]
pub async fn save_history_item_as(
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
    id: String,
) -> Result<Option<SaveAsResult>, String> {
    let shared = Arc::clone(state.inner());
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        save_history_item_as_action(&shared, &id)
    })
    .await
    .map_err(|err| format!("history save-as task failed: {err}"))?;
    tray::refresh_tray_status(&app);
    outcome
}

#[tauri::command]
pub async fn save_pin_as(
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
    pin_id: u64,
) -> Result<Option<SaveAsResult>, String> {
    let shared = Arc::clone(state.inner());
    let outcome = tauri::async_runtime::spawn_blocking(move || save_pin_as_action(&shared, pin_id))
        .await
        .map_err(|err| format!("pin save-as task failed: {err}"))?;
    tray::refresh_tray_status(&app);
    outcome
}

#[tauri::command]
pub async fn save_clipboard_as(
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<Option<SaveAsResult>, String> {
    let shared = Arc::clone(state.inner());
    let outcome = tauri::async_runtime::spawn_blocking(move || save_clipboard_as_action(&shared))
        .await
        .map_err(|err| format!("clipboard save-as task failed: {err}"))?;
    tray::refresh_tray_status(&app);
    outcome
}

#[tauri::command]
pub fn clear_history(state: State<'_, Arc<HostState>>) -> Result<(), String> {
    state.clear_history()
}

#[tauri::command]
pub fn get_platform_info(state: State<'_, Arc<HostState>>) -> PlatformInfoDto {
    state.platform_info()
}

#[tauri::command]
pub fn check_permissions(state: State<'_, Arc<HostState>>) -> PermissionStatus {
    state.check_permissions()
}

#[tauri::command]
pub async fn request_permission(
    app: AppHandle,
    kind: PermissionKind,
) -> Result<PermissionStatus, String> {
    request_permission_action(&app, kind)
}

#[tauri::command]
pub async fn open_permission_settings(kind: PermissionKind) -> Result<(), String> {
    open_permission_settings_action(kind)
}

#[tauri::command]
pub async fn reveal_app_in_finder() -> Result<(), String> {
    reveal_app_in_finder_action()
}

#[tauri::command]
pub async fn relaunch_app(app: AppHandle) -> Result<(), String> {
    relaunch_application(&app)
}

#[tauri::command]
pub fn get_tray_status(state: State<'_, Arc<HostState>>) -> TrayStatusDto {
    state.tray_status()
}

#[tauri::command]
pub fn get_update_status(state: State<'_, Arc<HostState>>) -> UpdateStatusDto {
    state.updater.snapshot()
}

#[tauri::command]
pub async fn check_for_updates(
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<UpdateStatusDto, String> {
    Ok(updater::start_check_for_updates(&app, state.inner(), false))
}

#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<UpdateStatusDto, String> {
    updater::start_install_update(&app, state.inner())
}

#[tauri::command]
pub async fn cancel_update_download(
    state: State<'_, Arc<HostState>>,
) -> Result<UpdateStatusDto, String> {
    Ok(updater::cancel_update_download(state.inner()))
}

#[tauri::command]
pub async fn open_releases_page() -> Result<(), String> {
    updater::open_releases_page()
}

#[tauri::command]
pub fn get_ocr_model_status(state: State<'_, Arc<HostState>>) -> OcrModelStatusDto {
    state.ocr_models.snapshot()
}

#[tauri::command]
pub async fn download_ocr_models(
    state: State<'_, Arc<HostState>>,
) -> Result<OcrModelStatusDto, String> {
    state.ocr_models.start_download_background()
}

#[tauri::command]
pub async fn remove_ocr_models(
    state: State<'_, Arc<HostState>>,
) -> Result<OcrModelStatusDto, String> {
    state.shutdown_ocr_worker();
    let res = state.ocr_models.remove_models()?;
    tracing::info!(target: "audit", source = "gui", action = "remove_ocr_models");
    Ok(res)
}

#[tauri::command]
pub async fn trigger_capture(app: AppHandle) -> Result<(), String> {
    tray::hide_tray_popup(&app);
    start_capture_overlay(&app)
}

#[tauri::command]
pub async fn trigger_pin_clipboard(app: AppHandle) -> Result<(), String> {
    tray::hide_tray_popup(&app);
    pin_from_clipboard(&app)
}

#[tauri::command]
pub async fn trigger_scroll_capture(app: AppHandle) -> Result<(), String> {
    tray::hide_tray_popup(&app);
    start_scroll_capture_background(&app, None);
    Ok(())
}

#[tauri::command]
pub async fn toggle_recording(app: AppHandle) -> Result<(), String> {
    tray::hide_tray_popup(&app);
    toggle_recording_action(&app, None);
    Ok(())
}

#[tauri::command]
pub async fn toggle_all_pins_clickthrough(app: AppHandle) -> Result<bool, String> {
    toggle_all_pins_clickthrough_action(&app);
    let enabled = app
        .try_state::<Arc<HostState>>()
        .map(|s| s.are_all_pins_click_through())
        .unwrap_or(false);
    Ok(enabled)
}

#[tauri::command]
pub async fn open_settings_section(
    app: AppHandle,
    section: Option<String>,
    guide: Option<String>,
) -> Result<(), String> {
    tray::hide_tray_popup(&app);
    open_or_focus_settings_with_guide(&app, section.as_deref(), guide.as_deref(), None)
}

#[tauri::command]
pub async fn hide_tray_popup(app: AppHandle) -> Result<(), String> {
    tray::hide_tray_popup(&app);
    Ok(())
}

#[tauri::command]
pub async fn quit_app(app: AppHandle) -> Result<(), String> {
    quit_application(&app);
    Ok(())
}

#[tauri::command]
pub async fn close_settings_window(
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(SETTINGS_WINDOW_LABEL) {
        window
            .close()
            .map_err(|err| format!("failed to close settings window: {err}"))?;
    } else {
        state.settings_supervisor.shutdown();
        state.memory_tracker.set_settings_webview_open(false);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_macos_and_windows_hotkeys_parse_cleanly() {
        for cfg in [HotkeyConfig::defaults_macos(), HotkeyConfig::defaults_windows()] {
            assert!(parse_shortcut_accelerator(&cfg.capture_region).is_ok());
            assert!(parse_shortcut_accelerator(&cfg.capture_last_region).is_ok());
            assert!(parse_shortcut_accelerator(&cfg.pin_clipboard).is_ok());
            assert!(parse_shortcut_accelerator(&cfg.toggle_pins_clickthrough).is_ok());
            assert!(parse_shortcut_accelerator(&cfg.scroll_capture).is_ok());
            assert!(parse_shortcut_accelerator(&cfg.record_screen).is_ok());
        }

        // Verify frontend-recorded CommandOrControl / Option combinations also parse.
        assert!(parse_shortcut_accelerator("CommandOrControl+Shift+A").is_ok());
        assert!(parse_shortcut_accelerator("Option+Shift+1").is_ok());
        assert!(parse_shortcut_accelerator("F6").is_ok());
    }

    struct MockShortcutRegistrar {
        external_occupied: std::collections::HashSet<Shortcut>,
        bound: std::collections::HashSet<Shortcut>,
    }

    impl MockShortcutRegistrar {
        fn new(occupied: &[&str]) -> Self {
            let external_occupied = occupied
                .iter()
                .map(|s| parse_shortcut_accelerator(s).expect("valid occupied shortcut"))
                .collect();
            Self {
                external_occupied,
                bound: std::collections::HashSet::new(),
            }
        }
    }

    impl ShortcutRegistrar for MockShortcutRegistrar {
        fn register_shortcut(&mut self, shortcut: Shortcut) -> Result<(), String> {
            if self.external_occupied.contains(&shortcut) || self.bound.contains(&shortcut) {
                return Err("shortcut already registered by another application".to_string());
            }
            self.bound.insert(shortcut);
            Ok(())
        }

        fn unregister_shortcut(&mut self, shortcut: Shortcut) -> Result<(), String> {
            self.bound.remove(&shortcut);
            Ok(())
        }
    }

    fn setup_state_with_bound_defaults(
        occupied: &[&str],
    ) -> (tempfile::TempDir, HostState, MockShortcutRegistrar) {
        use crate::state::save_host_config_to;
        use pinex_capture::mock::MockCaptureBackend;
        use pinex_core::config::DataDirResolution;

        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = HostAppConfig::default();
        let saved = save_host_config_to(dir.path(), &cfg).expect("seed config.json");
        let state = HostState::new(
            DataDirResolution {
                path: dir.path().to_path_buf(),
                portable_mode: false,
                from_env: true,
            },
            saved.clone(),
            Box::new(MockCaptureBackend::new_4k()),
        );
        let mut registrar = MockShortcutRegistrar::new(occupied);
        let initial_map = validate_and_bind_hotkeys_with_registrar(
            &mut registrar,
            &HotkeyConfig {
                capture_region: String::new(),
                capture_last_region: String::new(),
                pin_clipboard: String::new(),
                toggle_pins_clickthrough: String::new(),
                scroll_capture: String::new(),
                record_screen: String::new(),
            },
            &HashMap::new(),
            &saved.core.hotkeys,
        )
        .expect("bind initial defaults");
        state.replace_shortcut_map(initial_map);
        (dir, state, registrar)
    }

    #[test]
    fn occupied_hotkey_rejects_save_preserves_previous_bindings_and_returns_structured_error() {
        use crate::state::load_host_config_from;

        let (dir, state, mut registrar) = setup_state_with_bound_defaults(&["Ctrl+Shift+X"]);
        let original_cfg = state.get_config().unwrap();
        let original_bound = registrar.bound.clone();
        let original_map = state.shortcut_map_snapshot();

        // Attempt to change capture_region to an OS-occupied shortcut AND record_screen to a free one.
        let mut next_cfg = original_cfg.clone();
        next_cfg.core.hotkeys.capture_region = "Ctrl+Shift+X".to_string();
        next_cfg.core.hotkeys.record_screen = "Ctrl+Shift+Y".to_string();

        let err_raw = save_config_with_registrar(&state, next_cfg, &mut registrar)
            .expect_err("occupied hotkey must fail save");
        let parsed: HotkeyConflictError =
            serde_json::from_str(&err_raw).expect("error must be structured JSON");
        assert_eq!(parsed.code, "hotkey_conflict");
        assert_eq!(parsed.kind, HotkeyErrorKind::Occupied);
        assert_eq!(parsed.action, "capture_region");
        assert_eq!(parsed.accelerator, "Ctrl+Shift+X");

        // Config on disk and in memory must remain unchanged, and previous bindings must stay active.
        assert_eq!(state.get_config().unwrap(), original_cfg);
        assert_eq!(load_host_config_from(dir.path()).unwrap(), original_cfg);
        assert_eq!(registrar.bound, original_bound);
        assert_eq!(state.shortcut_map_snapshot(), original_map);
    }

    #[test]
    fn duplicate_and_invalid_hotkeys_reject_before_persisting_or_unregistering() {
        use crate::state::load_host_config_from;

        let (dir, state, mut registrar) = setup_state_with_bound_defaults(&[]);
        let original_cfg = state.get_config().unwrap();
        let original_bound = registrar.bound.clone();

        // Duplicate: set capture_region to the same accelerator as pin_clipboard.
        let mut dup_cfg = original_cfg.clone();
        dup_cfg.core.hotkeys.capture_region = original_cfg.core.hotkeys.pin_clipboard.clone();

        let dup_err_raw = save_config_with_registrar(&state, dup_cfg, &mut registrar)
            .expect_err("duplicate hotkey must fail");
        let dup_err: HotkeyConflictError =
            serde_json::from_str(&dup_err_raw).expect("structured duplicate error");
        assert_eq!(dup_err.kind, HotkeyErrorKind::Duplicate);
        assert_eq!(dup_err.action, "capture_region");
        assert_eq!(dup_err.conflicting_action.as_deref(), Some("pin_clipboard"));
        assert_eq!(state.get_config().unwrap(), original_cfg);
        assert_eq!(load_host_config_from(dir.path()).unwrap(), original_cfg);
        assert_eq!(registrar.bound, original_bound);

        // Invalid syntax: malformed accelerator.
        let mut bad_cfg = original_cfg.clone();
        bad_cfg.core.hotkeys.scroll_capture = "NotARealKey+++".to_string();
        let bad_err_raw = save_config_with_registrar(&state, bad_cfg, &mut registrar)
            .expect_err("malformed hotkey must fail");
        let bad_err: HotkeyConflictError =
            serde_json::from_str(&bad_err_raw).expect("structured invalid error");
        assert_eq!(bad_err.kind, HotkeyErrorKind::Invalid);
        assert_eq!(bad_err.action, "scroll_capture");
        assert_eq!(state.get_config().unwrap(), original_cfg);
        assert_eq!(registrar.bound, original_bound);

        // Valid update succeeds, binds the new shortcut, unregisters the replaced one, and persists.
        let mut valid_cfg = original_cfg.clone();
        valid_cfg.core.hotkeys.capture_region = "Ctrl+Shift+K".to_string();
        let (_, saved) =
            save_config_with_registrar(&state, valid_cfg.clone(), &mut registrar)
                .expect("valid hotkey update should succeed");
        assert_eq!(saved.core.hotkeys.capture_region, "Ctrl+Shift+K");
        assert_eq!(load_host_config_from(dir.path()).unwrap(), saved);
        let old_sc = parse_shortcut_accelerator(&original_cfg.core.hotkeys.capture_region).unwrap();
        let new_sc = parse_shortcut_accelerator("Ctrl+Shift+K").unwrap();
        assert!(!registrar.bound.contains(&old_sc));
        assert!(registrar.bound.contains(&new_sc));
    }
}
