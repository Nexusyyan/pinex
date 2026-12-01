//! Tauri v2 IPC commands, ephemeral Settings window lifecycle, and global shortcut registration.

use std::collections::HashMap;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::sync::Mutex;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::time::Duration;

use pinex_capture::{PermissionKind, PermissionStatus};
use pinex_core::config::{HotkeyConfig, PinDoubleClickAction};
use pinex_core::geometry::RectI32;
use pinex_core::history::HistoryItem;
use pinex_core::image_buf::RgbaBuffer;
use pinex_core::memory::MemorySnapshot;
use pinex_native_ui::PinSummary;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use pinex_native_ui::{ScrollHudAction, ScrollHudSnapshot};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use pinex_scroll::{
    ScrollCaptureLoop, ScrollCaptureMode, ScrollDirection, ScrollLoopConfig, ScrollLoopState,
    ScrollStepAction, ScrollWheelTrigger, StitchConfig, StitchFrameOutcome,
    current_cursor_position, is_escape_key_pressed, send_scroll_wheel_pixels,
};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut};

use crate::autostart;
use crate::native_bridge;
use crate::state::{HostAppConfig, HostState, HotkeyAction, PlatformInfoDto, TrayStatusDto};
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
    open_overlay_with_mode(app, false)
}

/// Captures all displays and opens the capture overlay in scroll-region-picker mode.
pub fn start_scroll_region_picker(app: &AppHandle) -> Result<(), String> {
    open_overlay_with_mode(app, true)
}

fn open_overlay_with_mode(app: &AppHandle, scroll_pick_mode: bool) -> Result<(), String> {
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
    native_bridge::open_capture_overlay_with_mode(
        app,
        session,
        cfg.core.capture.window_snap,
        cfg.core.capture.element_snap,
        theme,
        locale,
        scroll_pick_mode,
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
                if let Err(err) = state.copy_image(&img, "scroll") {
                    tracing::warn!(error = %err, "failed to copy stitched scroll image");
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to finalize stitched scroll buffer");
            }
        },
        ScrollHudAction::FinishSave => match state.allocate_scroll_output_path() {
            Ok(output_path) => match scroll_loop.finish_to_png(&output_path) {
                Ok(_) => {
                    tracing::info!(path = %output_path.display(), "scroll capture saved");
                    let copy_also = state
                        .get_config()
                        .map(|c| c.core.capture.copy_on_finish)
                        .unwrap_or(true);
                    if let Ok(bytes) = std::fs::read(&output_path)
                        && let Ok(decoded) = RgbaBuffer::decode_png(&bytes)
                    {
                        if copy_also {
                            let _ = pinex_core::clipboard::write_clipboard_image_rgba(&decoded);
                        }
                        state.record_saved_scroll_history(&decoded, Some(output_path));
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "failed to write stitched scroll PNG");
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
    native_bridge::close_scroll_hud(app);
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
    let (prev, saved) = state.save_config(config)?;
    if saved.core.hotkeys != prev.core.hotkeys {
        register_all_hotkeys(&app, &state, &saved.core.hotkeys);
    }
    if saved.core.pin.scroll_action != prev.core.pin.scroll_action {
        native_bridge::set_all_pin_windows_scroll_action(&app, saved.core.pin.scroll_action);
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
pub async fn open_releases_page() -> Result<(), String> {
    updater::open_releases_page()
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
