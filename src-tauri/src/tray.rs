//! Custom cross-platform system tray icon state machine and zero-idle-RAM popover launcher.
//!
//! Matches the custom tray ergonomics of sibling apps (Bypax / Palex) while strictly preserving
//! Pinex's < 20 MB idle footprint:
//! - Dynamically switches between 7 status tray icon variants (macOS monochrome template +
//!   light/dark taskbar x idle / emerald active / amber permission-warn).
//! - Renders a custom frameless bilingual popover (`index.html?view=tray`) inside an ephemeral
//!   `--worker tray` child process anchored cleanly under the macOS menu bar or above the Windows
//!   taskbar. On blur, Esc, or action execution the worker exits so idle WebView RAM stays 0.0 MB.

use std::sync::Arc;

use pinex_capture::PermissionStatus;
use pinex_core::memory::MemorySnapshot;
use tauri::image::Image;
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, PhysicalPosition};

#[cfg(not(target_os = "macos"))]
use crate::commands;
use crate::state::HostState;

/// Stable Tauri tray icon identifier.
pub const TRAY_ID: &str = "pinex-tray";

/// Window label for the ephemeral custom tray popover.
pub const TRAY_POPUP_LABEL: &str = "tray-popup";

/// Logical width of the custom tray popover in CSS pixels.
pub const TRAY_POPUP_WIDTH: f64 = 340.0;

/// Logical height of the custom tray popover when permissions are ready.
pub const TRAY_POPUP_HEIGHT: f64 = 432.0;

/// Logical height on Windows where the card fills the native DWM window edge-to-edge without outer padding.
pub const TRAY_POPUP_HEIGHT_WINDOWS: f64 = 418.0;

/// Logical height of the custom tray popover when the macOS permission banner is displayed.
pub const TRAY_POPUP_HEIGHT_ALERT: f64 = 510.0;

/// Resolves the ideal logical popover height for the current permission state.
#[must_use]
pub fn tray_popup_height(perms: PermissionStatus) -> f64 {
    if cfg!(target_os = "macos") {
        if !perms.screen_recording {
            TRAY_POPUP_HEIGHT_ALERT
        } else {
            TRAY_POPUP_HEIGHT
        }
    } else {
        TRAY_POPUP_HEIGHT_WINDOWS
    }
}

const TRAY_ANCHOR_MARGIN_LOGICAL: f64 = 8.0;

#[cfg(target_os = "macos")]
const TRAY_TEMPLATE_IDLE: &[u8] = include_bytes!("../icons/tray-template.png");

#[cfg(not(target_os = "macos"))]
const TRAY_LIGHT_IDLE: &[u8] = include_bytes!("../icons/tray-light.png");
const TRAY_LIGHT_ACTIVE: &[u8] = include_bytes!("../icons/tray-light-active.png");
const TRAY_LIGHT_WARN: &[u8] = include_bytes!("../icons/tray-light-warn.png");

#[cfg(not(target_os = "macos"))]
const TRAY_DARK_IDLE: &[u8] = include_bytes!("../icons/tray-dark.png");
const TRAY_DARK_ACTIVE: &[u8] = include_bytes!("../icons/tray-dark-active.png");
const TRAY_DARK_WARN: &[u8] = include_bytes!("../icons/tray-dark-warn.png");

/// Maps current runtime status to `(active, warn)` tray icon indicator flags.
#[must_use]
pub fn tray_icon_state(
    snap: &MemorySnapshot,
    is_recording: bool,
    perms: PermissionStatus,
) -> (bool, bool) {
    let warn = cfg!(target_os = "macos") && !perms.screen_recording;
    let active = is_recording || snap.active_pins > 0;
    (active, warn)
}

/// Formats a concise tooltip for the tray icon.
#[must_use]
pub fn format_tray_tooltip(
    snap: &MemorySnapshot,
    is_recording: bool,
    perms: PermissionStatus,
) -> String {
    let rss_mb = (snap.rss_bytes as f64) / (1024.0 * 1024.0);
    if cfg!(target_os = "macos") && !perms.screen_recording {
        format!("Pinex - Permission Needed ({rss_mb:.1} MB)")
    } else if is_recording {
        format!("Pinex - Recording ({rss_mb:.1} MB)")
    } else if snap.active_pins == 1 {
        format!("Pinex - 1 pin ({rss_mb:.1} MB)")
    } else if snap.active_pins > 1 {
        format!("Pinex - {} pins ({rss_mb:.1} MB)", snap.active_pins)
    } else {
        format!("Pinex ({rss_mb:.1} MB)")
    }
}

/// Computes the physical `(x, y)` top-left anchor for the custom tray popover within a monitor
/// work area. Places the popover below top-edge menu bars (macOS) and above bottom-edge taskbars
/// (Windows), clamping cleanly inside `work_area` with a DPI-scaled margin.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn compute_tray_popup_position(
    click_x: f64,
    click_y: f64,
    work_x: i32,
    work_y: i32,
    work_w: u32,
    work_h: u32,
    scale: f64,
    popup_height_logical: f64,
) -> (i32, i32) {
    let effective_scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let margin = (TRAY_ANCHOR_MARGIN_LOGICAL * effective_scale).round() as i32;
    let pop_w = (TRAY_POPUP_WIDTH * effective_scale).round() as i32;
    let pop_h = (popup_height_logical * effective_scale).round() as i32;

    let min_x = work_x + margin;
    let max_x = (work_x + work_w as i32 - pop_w - margin).max(min_x);
    let desired_x = click_x.round() as i32 - pop_w / 2;
    let x = desired_x.clamp(min_x, max_x);

    let min_y = work_y + margin;
    let max_y = (work_y + work_h as i32 - pop_h - margin).max(min_y);
    let mid_y = work_y + (work_h as i32) / 2;
    let desired_y = if (click_y.round() as i32) >= mid_y {
        max_y.min(click_y.round() as i32 - pop_h - margin)
    } else {
        min_y.max(click_y.round() as i32 + margin)
    };
    let y = desired_y.clamp(min_y, max_y);

    (x, y)
}

/// Returns `true` when the OS taskbar / menu bar chrome currently uses dark appearance.
#[must_use]
pub fn is_os_dark_mode() -> bool {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("defaults")
            .args(["read", "-g", "AppleInterfaceStyle"])
            .output()
            .map(|out| {
                out.status.success()
                    && String::from_utf8_lossy(&out.stdout)
                        .trim()
                        .eq_ignore_ascii_case("Dark")
            })
            .unwrap_or(false)
    }

    #[cfg(target_os = "windows")]
    {
        read_windows_personalize_dark("SystemUsesLightTheme").unwrap_or(true)
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        true
    }
}

/// Returns `true` when OS application surfaces use dark appearance.
///
/// On Windows 10/11 users frequently pair a dark taskbar (`SystemUsesLightTheme = 0`) with light
/// applications (`AppsUseLightTheme = 1`), so application HUDs and windows query
/// `AppsUseLightTheme` rather than the taskbar setting.
#[must_use]
pub fn is_os_apps_dark_mode() -> bool {
    #[cfg(target_os = "windows")]
    {
        read_windows_personalize_dark("AppsUseLightTheme")
            .or_else(|| read_windows_personalize_dark("SystemUsesLightTheme"))
            .unwrap_or(true)
    }

    #[cfg(not(target_os = "windows"))]
    {
        is_os_dark_mode()
    }
}

#[cfg(target_os = "windows")]
fn read_windows_personalize_dark(value_name: &str) -> Option<bool> {
    use std::ptr;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_DWORD, RegCloseKey, RegOpenKeyExW,
        RegQueryValueExW,
    };

    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
        .encode_utf16()
        .collect();
    let val_name: Vec<u16> = value_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let mut hkey: HKEY = ptr::null_mut();
    // SAFETY: `subkey` is NUL-terminated UTF-16 and `hkey` receives the opened registry key.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        )
    };
    if status != ERROR_SUCCESS || hkey.is_null() {
        return None;
    }

    let mut data: u32 = 1;
    let mut data_len = std::mem::size_of::<u32>() as u32;
    let mut reg_type: u32 = 0;
    // SAFETY: `hkey` is live and `data` has exact byte size `data_len`.
    let query_status = unsafe {
        RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            ptr::null(),
            &mut reg_type,
            (&mut data as *mut u32).cast::<u8>(),
            &mut data_len,
        )
    };
    // SAFETY: Closes `hkey` once.
    unsafe {
        let _ = RegCloseKey(hkey);
    }

    if query_status == ERROR_SUCCESS && reg_type == REG_DWORD {
        Some(data == 0)
    } else {
        None
    }
}

fn load_tray_icon(active: bool, warn: bool) -> Option<(Image<'static>, bool)> {
    #[cfg(target_os = "macos")]
    {
        if !active && !warn {
            return Image::from_bytes(TRAY_TEMPLATE_IDLE)
                .ok()
                .map(|img| (img, true));
        }
        let dark_bar = is_os_dark_mode();
        let bytes = match (dark_bar, warn) {
            (true, true) => TRAY_DARK_WARN,
            (true, false) => TRAY_DARK_ACTIVE,
            (false, true) => TRAY_LIGHT_WARN,
            (false, false) => TRAY_LIGHT_ACTIVE,
        };
        Image::from_bytes(bytes).ok().map(|img| (img, false))
    }

    #[cfg(not(target_os = "macos"))]
    {
        let dark_bar = is_os_dark_mode();
        let bytes = match (dark_bar, warn, active) {
            (true, true, _) => TRAY_DARK_WARN,
            (true, false, true) => TRAY_DARK_ACTIVE,
            (true, false, false) => TRAY_DARK_IDLE,
            (false, true, _) => TRAY_LIGHT_WARN,
            (false, false, true) => TRAY_LIGHT_ACTIVE,
            (false, false, false) => TRAY_LIGHT_IDLE,
        };
        Image::from_bytes(bytes).ok().map(|img| (img, false))
    }
}

/// Computes the anchored physical `(x, y)` coordinates for the custom tray popover near `click_pos`.
pub fn resolve_popover_anchor(
    app: &AppHandle,
    click_pos: Option<PhysicalPosition<f64>>,
    popup_height_logical: f64,
) -> (i32, i32) {
    let monitors = app.available_monitors().ok().unwrap_or_default();
    let target_mon = click_pos
        .and_then(|pos| {
            monitors.iter().find(|m| {
                let mp = m.position();
                let ms = m.size();
                pos.x >= mp.x as f64
                    && pos.x <= (mp.x + ms.width as i32) as f64
                    && pos.y >= mp.y as f64
                    && pos.y <= (mp.y + ms.height as i32) as f64
            })
        })
        .cloned()
        .or_else(|| app.primary_monitor().ok().flatten());

    if let Some(mon) = target_mon {
        let scale = mon.scale_factor();
        let work = mon.work_area();
        let anchor = click_pos.unwrap_or_else(|| {
            // Default isolated QA anchor: top-right on macOS, bottom-right on Windows.
            let default_x = work.position.x as f64 + work.size.width as f64 - 80.0 * scale;
            let default_y = if cfg!(target_os = "macos") {
                work.position.y as f64 + 8.0 * scale
            } else {
                work.position.y as f64 + work.size.height as f64 - 8.0 * scale
            };
            PhysicalPosition::new(default_x, default_y)
        });
        let (phys_x, phys_y) = compute_tray_popup_position(
            anchor.x,
            anchor.y,
            work.position.x,
            work.position.y,
            work.size.width,
            work.size.height,
            scale,
            popup_height_logical,
        );
        return (phys_x, phys_y);
    }

    (120, 48)
}

/// Toggles the custom ephemeral tray popover anchored cleanly near `click_pos`.
pub fn toggle_tray_popup(app: &AppHandle, click_pos: Option<PhysicalPosition<f64>>) {
    let Some(state) = app.try_state::<Arc<HostState>>() else {
        return;
    };
    let height = tray_popup_height(state.check_permissions());
    let (x, y) = resolve_popover_anchor(app, click_pos, height);
    if let Err(err) = state
        .tray_supervisor
        .toggle(app, x, y, height.round() as u32, None)
    {
        tracing::warn!(error = %err, "failed to toggle custom tray popover");
    }
}

/// Opens the custom ephemeral tray popover directly (used by isolated `--open-tray` QA).
pub fn open_tray_popup_for_audit(app: &AppHandle, audit_close_after_secs: Option<u64>) {
    let Some(state) = app.try_state::<Arc<HostState>>() else {
        return;
    };
    let height = tray_popup_height(state.check_permissions());
    let (x, y) = resolve_popover_anchor(app, None, height);
    if let Err(err) = state
        .tray_supervisor
        .open(app, x, y, height.round() as u32, audit_close_after_secs)
    {
        tracing::warn!(error = %err, "failed to open custom tray popover for audit");
    }
}

/// Closes any currently open custom tray popover process immediately.
pub fn hide_tray_popup(app: &AppHandle) {
    if let Some(state) = app.try_state::<Arc<HostState>>() {
        state.tray_supervisor.shutdown();
    }
}

/// Registers the Pinex system tray icon with custom popover behavior (zero native OS menu).
pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let (initial_snap, is_recording, perms) = app
        .try_state::<Arc<HostState>>()
        .map(|s| (s.memory_snapshot(), s.is_recording(), s.check_permissions()))
        .unwrap_or_default();
    let (active, warn) = tray_icon_state(&initial_snap, is_recording, perms);
    let tooltip = format_tray_tooltip(&initial_snap, is_recording, perms);

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip(&tooltip)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            let app_handle = tray.app_handle();
            match event {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    position,
                    ..
                } => {
                    refresh_tray_status(app_handle);
                    #[cfg(target_os = "macos")]
                    {
                        toggle_tray_popup(app_handle, Some(position));
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        let _ = position;
                        hide_tray_popup(app_handle);
                        if let Err(err) = commands::start_capture_overlay(app_handle) {
                            tracing::warn!(error = %err, "tray left-click capture failed");
                        }
                    }
                }
                TrayIconEvent::Click {
                    button: MouseButton::Right,
                    button_state: MouseButtonState::Up,
                    position,
                    ..
                } => {
                    refresh_tray_status(app_handle);
                    toggle_tray_popup(app_handle, Some(position));
                }
                _ => {}
            }
        });

    if let Some((icon, as_template)) = load_tray_icon(active, warn) {
        builder = builder.icon(icon);
        #[cfg(target_os = "macos")]
        {
            builder = builder.icon_as_template(as_template);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = as_template;
        }
    } else if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }

    builder.build(app)?;
    Ok(())
}

/// Refreshes the dynamic status tray icon variant and tooltip from current host state.
pub fn refresh_tray_status(app: &AppHandle) {
    let Some(state) = app.try_state::<Arc<HostState>>() else {
        return;
    };
    let snap = state.memory_snapshot();
    let recording = state.is_recording();
    let perms = state.check_permissions();
    let (active, warn) = tray_icon_state(&snap, recording, perms);
    let tip = format_tray_tooltip(&snap, recording, perms);

    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        if let Some((icon, as_template)) = load_tray_icon(active, warn) {
            let _ = tray.set_icon(Some(icon));
            #[cfg(target_os = "macos")]
            {
                let _ = tray.set_icon_as_template(as_template);
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = as_template;
            }
        }
        let _ = tray.set_tooltip(Some(tip));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_state_reflects_pins_recording_and_permissions() {
        let mut snap = MemorySnapshot {
            rss_bytes: 13 * 1024 * 1024,
            ..MemorySnapshot::default()
        };
        let granted = PermissionStatus {
            screen_recording: true,
            accessibility: true,
        };
        assert_eq!(tray_icon_state(&snap, false, granted), (false, false));

        snap.active_pins = 2;
        assert_eq!(tray_icon_state(&snap, false, granted), (true, false));

        snap.active_pins = 0;
        assert_eq!(tray_icon_state(&snap, true, granted), (true, false));

        let missing = PermissionStatus {
            screen_recording: false,
            accessibility: false,
        };
        assert_eq!(
            tray_icon_state(&snap, false, missing),
            (false, cfg!(target_os = "macos"))
        );
    }

    #[test]
    fn compute_tray_popup_position_clamps_for_top_and_bottom_bars() {
        // Top menu bar click (macOS 1440x900 @ 2x) with permission alert height
        let (x, y) = compute_tray_popup_position(
            2700.0,
            44.0,
            0,
            50,
            2880,
            1750,
            2.0,
            TRAY_POPUP_HEIGHT_ALERT,
        );
        assert!(x >= 16 && x + (TRAY_POPUP_WIDTH as i32 * 2) <= 2880 - 16);
        assert!(y >= 50 + 16);

        // Bottom taskbar click (Windows 1920x1080 @ 1x) with standard height
        let (wx, wy) = compute_tray_popup_position(
            1800.0,
            1040.0,
            0,
            0,
            1920,
            1040,
            1.0,
            TRAY_POPUP_HEIGHT,
        );
        assert!(wx >= 8 && wx + (TRAY_POPUP_WIDTH as i32) <= 1920 - 8);
        assert!(wy + (TRAY_POPUP_HEIGHT as i32) <= 1040 - 8);
    }

    #[test]
    fn all_embedded_tray_icon_variants_decode_cleanly() {
        assert!(load_tray_icon(false, false).is_some());
        assert!(load_tray_icon(true, false).is_some());
        assert!(load_tray_icon(false, true).is_some());
    }
}
