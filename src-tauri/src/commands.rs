//! Tauri v2 IPC commands, ephemeral Settings window lifecycle, and global shortcut registration.

use std::collections::HashMap;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::thread;

use pinex_capture::{PermissionKind, PermissionStatus};
use pinex_core::config::{HotkeyConfig, PinDoubleClickAction};
use pinex_core::geometry::RectI32;
use pinex_core::history::HistoryItem;
use pinex_core::image_buf::RgbaBuffer;
use pinex_core::memory::MemorySnapshot;
use pinex_native_ui::PinSummary;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut};

use crate::autostart;
use crate::native_bridge;
use crate::state::{HostAppConfig, HostState, HotkeyAction, PlatformInfoDto, TrayStatusDto};
use crate::tray;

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

/// Registers all configured global shortcuts gracefully (logging conflicts without panicking).
pub fn register_all_hotkeys(app: &AppHandle, state: &HostState, hotkeys: &HotkeyConfig) {
    let manager = app.global_shortcut();
    let _ = manager.unregister_all();

    let entries: [(&str, HotkeyAction, &str); 6] = [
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
    ];

    let mut map = HashMap::new();
    for (name, action, accel) in entries {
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

/// Reveals `Pinex.app` in Finder (macOS) or `pinex.exe` in Explorer (Windows).
pub fn reveal_app_in_finder_action() -> Result<(), String> {
    let target = resolve_app_bundle_or_exe()
        .ok_or_else(|| "failed to resolve application bundle path".to_string())?;
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("/usr/bin/open")
            .arg("-R")
            .arg(&target)
            .status()
            .map_err(|err| format!("failed to reveal app in Finder: {err}"))?;
        if !status.success() {
            return Err(format!("open -R exited with {status}"));
        }
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        let arg = format!("/select,{}", target.display());
        std::process::Command::new("explorer.exe")
            .arg(arg)
            .spawn()
            .map_err(|err| format!("failed to reveal app in Explorer: {err}"))?;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = target;
        Ok(())
    }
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
    native_bridge::open_capture_overlay(
        app,
        session,
        cfg.core.capture.window_snap,
        cfg.core.capture.element_snap,
        theme,
        locale,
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
        state.copy_image(&cropped, "last-region")?;
    } else {
        let _ = state.save_image(&cropped, "last-region")?;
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
    let width = image.width().clamp(64, 1200) as i32;
    let height = image.height().clamp(64, 900) as i32;
    let bounds = RectI32::new(140, 140, width, height);
    let _ = create_pin_from_image(app, &state, bounds, image)?;
    Ok(())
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

/// Launches a background scrolling capture session without blocking the UI thread.
pub fn start_scroll_capture_background(app: &AppHandle, region: Option<RectI32>) {
    let Some(state) = app.try_state::<Arc<HostState>>() else {
        return;
    };
    if ensure_screen_recording_or_guide(app, &state).is_err() {
        return;
    }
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

/// Starts or stops the isolated `--worker record` subprocess and updates the tray icon.
pub fn toggle_recording_action(app: &AppHandle, region: Option<RectI32>) {
    let Some(state) = app.try_state::<Arc<HostState>>() else {
        return;
    };
    if !state.is_recording() && ensure_screen_recording_or_guide(app, &state).is_err() {
        return;
    }
    let shared = Arc::clone(state.inner());
    let app_handle = app.clone();
    let _ = thread::Builder::new()
        .name("pinex-record-toggle".to_string())
        .spawn(move || {
            match shared.toggle_recording(region) {
                Ok(Some(summary)) => {
                    tracing::info!(
                        output = %summary.output_path,
                        encoded = summary.metrics.frames_encoded,
                        dropped = summary.metrics.frames_dropped,
                        "screen recording finalized"
                    );
                }
                Ok(None) => {
                    tracing::info!("ephemeral screen recording started");
                }
                Err(err) => {
                    tracing::warn!(error = %err, "recording toggle failed");
                }
            }
            tray::refresh_tray_status(&app_handle);
        });
}

/// Gracefully shuts down all workers/pins and terminates the application.
pub fn quit_application(app: &AppHandle) {
    native_bridge::close_capture_overlay(app);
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
    let (prev, saved) = state.save_config(config)?;
    if saved.core.hotkeys != prev.core.hotkeys {
        register_all_hotkeys(&app, &state, &saved.core.hotkeys);
    }
    if saved.core.launch_at_login != prev.core.launch_at_login
        && let Err(err) = autostart::sync_launch_at_login(saved.core.launch_at_login)
    {
        tracing::warn!(error = %err, "failed to sync launch_at_login");
    }
    tray::refresh_tray_status(&app);
    Ok(saved)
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
pub fn get_history_items(state: State<'_, Arc<HostState>>) -> Result<Vec<HistoryItem>, String> {
    state.get_history_items()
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
}
