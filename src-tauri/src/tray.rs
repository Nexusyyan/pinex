//! Native zero-WebView system tray icon and menu for macOS and Windows.
//!
//! Uses only OS-native tray menus (zero WebView popovers) so idle process RAM stays below 20 MB.

use std::sync::Arc;

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
#[cfg(not(target_os = "macos"))]
use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, Wry};

use crate::commands;
use crate::state::HostState;

/// Stable Tauri tray icon identifier.
pub const TRAY_ID: &str = "prtsc-tools-tray";

pub const MENU_ID_CAPTURE_REGION: &str = "tray_capture_region";
pub const MENU_ID_PIN_CLIPBOARD: &str = "tray_pin_clipboard";
pub const MENU_ID_TOGGLE_CLICKTHROUGH: &str = "tray_toggle_clickthrough";
pub const MENU_ID_SCROLL_CAPTURE: &str = "tray_scroll_capture";
pub const MENU_ID_TOGGLE_RECORDING: &str = "tray_toggle_recording";
pub const MENU_ID_OPEN_SETTINGS: &str = "tray_open_settings";
pub const MENU_ID_MEMORY_STATUS: &str = "tray_memory_status";
pub const MENU_ID_QUIT: &str = "tray_quit";

#[cfg(target_os = "macos")]
const TRAY_TEMPLATE_ICON: &[u8] = include_bytes!("../icons/tray-template.png");

#[cfg(not(target_os = "macos"))]
const TRAY_DARK_ICON: &[u8] = include_bytes!("../icons/tray-dark.png");

#[cfg(not(target_os = "macos"))]
const TRAY_LIGHT_ICON: &[u8] = include_bytes!("../icons/tray-light.png");

/// Handles to dynamic native tray menu items updated as recording or memory footprint changes.
pub struct TrayMenuHandles {
    pub toggle_recording: MenuItem<Wry>,
    pub memory_status: MenuItem<Wry>,
}

/// Formats the live memory readout shown in the native tray menu.
#[must_use]
pub fn format_memory_menu_label(rss_bytes: u64, active_pins: usize) -> String {
    let rss_mb = (rss_bytes as f64) / (1024.0 * 1024.0);
    if active_pins == 1 {
        format!("Memory: {rss_mb:.1} MB (1 pin)")
    } else {
        format!("Memory: {rss_mb:.1} MB ({active_pins} pins)")
    }
}

/// Formats the dynamic Start/Stop Recording menu label.
#[must_use]
pub fn format_recording_menu_label(is_recording: bool) -> &'static str {
    if is_recording {
        "Stop Recording"
    } else {
        "Start Recording"
    }
}

/// Returns `true` when the OS currently uses dark appearance.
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
        read_windows_system_dark().unwrap_or(true)
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        true
    }
}

#[cfg(target_os = "windows")]
fn read_windows_system_dark() -> Option<bool> {
    use std::ptr;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_DWORD, RegCloseKey, RegOpenKeyExW,
        RegQueryValueExW,
    };

    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
        .encode_utf16()
        .collect();
    let val_name: Vec<u16> = "SystemUsesLightTheme\0".encode_utf16().collect();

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

fn load_tray_icon() -> Option<(Image<'static>, bool)> {
    #[cfg(target_os = "macos")]
    {
        Image::from_bytes(TRAY_TEMPLATE_ICON)
            .ok()
            .map(|img| (img, true))
    }

    #[cfg(not(target_os = "macos"))]
    {
        let bytes = if is_os_dark_mode() {
            TRAY_DARK_ICON
        } else {
            TRAY_LIGHT_ICON
        };
        Image::from_bytes(bytes).ok().map(|img| (img, false))
    }
}

/// Builds and registers the native OS system tray icon and menu.
pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let initial_snap = app
        .try_state::<Arc<HostState>>()
        .map(|s| s.memory_snapshot())
        .unwrap_or_default();
    let is_recording = app
        .try_state::<Arc<HostState>>()
        .map(|s| s.is_recording())
        .unwrap_or(false);

    let capture_region = MenuItem::with_id(
        app,
        MENU_ID_CAPTURE_REGION,
        "Capture Region",
        true,
        None::<&str>,
    )?;
    let pin_clipboard = MenuItem::with_id(
        app,
        MENU_ID_PIN_CLIPBOARD,
        "Pin Clipboard",
        true,
        None::<&str>,
    )?;
    let toggle_clickthrough = MenuItem::with_id(
        app,
        MENU_ID_TOGGLE_CLICKTHROUGH,
        "Toggle All Pins Click-Through",
        true,
        None::<&str>,
    )?;
    let scroll_capture = MenuItem::with_id(
        app,
        MENU_ID_SCROLL_CAPTURE,
        "Scroll Capture",
        true,
        None::<&str>,
    )?;
    let toggle_recording = MenuItem::with_id(
        app,
        MENU_ID_TOGGLE_RECORDING,
        format_recording_menu_label(is_recording),
        true,
        None::<&str>,
    )?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let open_settings = MenuItem::with_id(
        app,
        MENU_ID_OPEN_SETTINGS,
        "Open Settings...",
        true,
        None::<&str>,
    )?;
    let memory_status = MenuItem::with_id(
        app,
        MENU_ID_MEMORY_STATUS,
        format_memory_menu_label(initial_snap.rss_bytes, initial_snap.active_pins),
        false,
        None::<&str>,
    )?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItem::with_id(app, MENU_ID_QUIT, "Quit prtsc-tools", true, None::<&str>)?;

    let menu = Menu::with_items(
        app,
        &[
            &capture_region,
            &pin_clipboard,
            &toggle_clickthrough,
            &scroll_capture,
            &toggle_recording,
            &sep1,
            &open_settings,
            &memory_status,
            &sep2,
            &quit_item,
        ],
    )?;

    app.manage(TrayMenuHandles {
        toggle_recording,
        memory_status,
    });

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .tooltip("prtsc-tools")
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app_handle, event| {
            let id = event.id().as_ref();
            match id {
                MENU_ID_CAPTURE_REGION => {
                    if let Err(err) = commands::start_capture_overlay(app_handle) {
                        tracing::warn!(error = %err, "tray capture region failed");
                    }
                }
                MENU_ID_PIN_CLIPBOARD => {
                    if let Err(err) = commands::pin_from_clipboard(app_handle) {
                        tracing::warn!(error = %err, "tray pin clipboard failed");
                    }
                }
                MENU_ID_TOGGLE_CLICKTHROUGH => {
                    commands::toggle_all_pins_clickthrough(app_handle);
                }
                MENU_ID_SCROLL_CAPTURE => {
                    commands::start_scroll_capture_background(app_handle, None);
                }
                MENU_ID_TOGGLE_RECORDING => {
                    commands::toggle_recording_action(app_handle, None);
                }
                MENU_ID_OPEN_SETTINGS => {
                    if let Err(err) = commands::open_or_focus_settings(app_handle, None) {
                        tracing::warn!(error = %err, "tray open settings failed");
                    }
                }
                MENU_ID_QUIT => {
                    commands::quit_application(app_handle);
                }
                _ => {}
            }
        })
        .on_tray_icon_event(|tray, event| {
            refresh_tray_status(tray.app_handle());
            #[cfg(not(target_os = "macos"))]
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = commands::start_capture_overlay(tray.app_handle());
            }
            #[cfg(target_os = "macos")]
            let _ = event;
        });

    if let Some((icon, as_template)) = load_tray_icon() {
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

/// Refreshes the dynamic Memory Footprint and Start/Stop Recording tray menu items.
pub fn refresh_tray_status(app: &AppHandle) {
    let Some(state) = app.try_state::<Arc<HostState>>() else {
        return;
    };
    let snap = state.memory_snapshot();
    let recording = state.is_recording();

    if let Some(handles) = app.try_state::<TrayMenuHandles>() {
        let _ = handles
            .memory_status
            .set_text(format_memory_menu_label(snap.rss_bytes, snap.active_pins));
        let _ = handles
            .toggle_recording
            .set_text(format_recording_menu_label(recording));
    }

    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let rss_mb = (snap.rss_bytes as f64) / (1024.0 * 1024.0);
        let tip = if recording {
            format!("prtsc-tools - Recording ({rss_mb:.1} MB)")
        } else {
            format!("prtsc-tools ({rss_mb:.1} MB)")
        };
        let _ = tray.set_tooltip(Some(tip));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_tray_memory_and_recording_labels() {
        assert_eq!(
            format_memory_menu_label(14 * 1024 * 1024 + 512 * 1024, 0),
            "Memory: 14.5 MB (0 pins)"
        );
        assert_eq!(
            format_memory_menu_label(18 * 1024 * 1024, 1),
            "Memory: 18.0 MB (1 pin)"
        );
        assert_eq!(format_recording_menu_label(false), "Start Recording");
        assert_eq!(format_recording_menu_label(true), "Stop Recording");
    }

    #[test]
    fn embedded_tray_icon_decodes_cleanly() {
        assert!(load_tray_icon().is_some());
    }
}
