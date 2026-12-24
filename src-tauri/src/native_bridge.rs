//! Main-thread bridge managing native zero-WebView capture overlays and floating pin windows.

use std::collections::HashMap;
use std::sync::Arc;
use std::thread;

use pinex_canvas::doc::AnnotationDoc;
use pinex_capture::{CaptureBackend, CaptureSession, DisplayFrame};
use pinex_core::config::PinScrollAction;
use pinex_core::geometry::{DisplayInfo, RectI32};
use pinex_core::image_buf::RgbaBuffer;
use pinex_native_ui::{
    CaptureCommitAction, FeedbackToastKind, FeedbackToastPayload, NativeUiCallback, NativeUiEvent,
    OcrPanelAction, OcrPanelCallback, OcrPanelStatus, OverlayPickMode, PinContextAction, PinId,
    RecordHudCallback, RecordHudSnapshot, ScrollHudCallback, ScrollHudSnapshot, UiLocale, UiTheme,
    hud_labels,
};
use tauri::{AppHandle, Manager};

use crate::commands;
use crate::state::HostState;
use crate::tray;

#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::cell::RefCell;

#[cfg(target_os = "macos")]
thread_local! {
    static MAC_OVERLAY: RefCell<Option<pinex_native_ui::macos::PinexOverlayPanel>> =
        const { RefCell::new(None) };
    static MAC_PINS: RefCell<HashMap<PinId, pinex_native_ui::macos::PinexPinPanel>> =
        RefCell::new(HashMap::new());
    static MAC_SCROLL_HUD: RefCell<Option<pinex_native_ui::macos::PinexScrollHud>> =
        const { RefCell::new(None) };
    static MAC_RECORD_HUD: RefCell<Option<pinex_native_ui::macos::PinexRecordHud>> =
        const { RefCell::new(None) };
    static MAC_OCR_PANEL: RefCell<Option<pinex_native_ui::macos::PinexOcrPanel>> =
        const { RefCell::new(None) };
    static MAC_FEEDBACK_TOAST: RefCell<Option<pinex_native_ui::macos::PinexFeedbackToast>> =
        const { RefCell::new(None) };
}

#[cfg(target_os = "windows")]
thread_local! {
    static WIN_OVERLAY: RefCell<Option<pinex_native_ui::windows::OverlayHwnd>> =
        const { RefCell::new(None) };
    static WIN_PINS: RefCell<HashMap<PinId, pinex_native_ui::windows::PinHwnd>> =
        RefCell::new(HashMap::new());
    static WIN_SCROLL_HUD: RefCell<Option<pinex_native_ui::windows::ScrollHudHwnd>> =
        const { RefCell::new(None) };
    static WIN_RECORD_HUD: RefCell<Option<pinex_native_ui::windows::RecordHudHwnd>> =
        const { RefCell::new(None) };
    static WIN_OCR_PANEL: RefCell<Option<pinex_native_ui::windows::OcrResultHwnd>> =
        const { RefCell::new(None) };
    static WIN_FEEDBACK_TOAST: RefCell<Option<pinex_native_ui::windows::FeedbackToastHwnd>> =
        const { RefCell::new(None) };
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
#[allow(dead_code)]
fn _unused_map_marker(_: &HashMap<PinId, ()>) {}

/// Builds the thread-safe callback wired into native capture overlays and floating pin windows.
pub fn make_native_ui_callback(app: AppHandle) -> NativeUiCallback {
    Arc::new(move |event: NativeUiEvent| {
        handle_native_ui_event(&app, event);
    })
}

/// Opens the native zero-WebView capture overlay on the OS main thread.
pub fn open_capture_overlay(
    app: &AppHandle,
    session: CaptureSession,
    window_snap: bool,
    element_snap: bool,
    theme: UiTheme,
    locale: UiLocale,
) -> Result<(), String> {
    open_capture_overlay_with_mode(
        app,
        session,
        window_snap,
        element_snap,
        theme,
        locale,
        false,
    )
}

/// Opens the native zero-WebView capture overlay, optionally in scroll-capture region-picker mode.
pub fn open_capture_overlay_with_mode(
    app: &AppHandle,
    session: CaptureSession,
    window_snap: bool,
    element_snap: bool,
    theme: UiTheme,
    locale: UiLocale,
    scroll_pick_mode: bool,
) -> Result<(), String> {
    let pick_mode = if scroll_pick_mode {
        OverlayPickMode::ScrollCapture
    } else {
        OverlayPickMode::Capture
    };
    open_capture_overlay_with_pick_mode(
        app,
        session,
        window_snap,
        element_snap,
        theme,
        locale,
        pick_mode,
    )
}

/// Opens the native zero-WebView capture overlay in an explicit [`OverlayPickMode`].
pub fn open_capture_overlay_with_pick_mode(
    app: &AppHandle,
    session: CaptureSession,
    window_snap: bool,
    element_snap: bool,
    theme: UiTheme,
    locale: UiLocale,
    pick_mode: OverlayPickMode,
) -> Result<(), String> {
    let app_handle = app.clone();
    let callback = make_native_ui_callback(app.clone());

    #[cfg(target_os = "macos")]
    {
        app_handle
            .run_on_main_thread(move || {
                let Some(mtm) = objc2::MainThreadMarker::new() else {
                    tracing::warn!("open_capture_overlay invoked off macOS main thread");
                    return;
                };
                MAC_OVERLAY.with(|slot| {
                    if let Some(existing) = slot.borrow_mut().take() {
                        existing.close();
                    }
                    match pinex_native_ui::macos::PinexOverlayPanel::open_with_pick_mode(
                        mtm,
                        session,
                        window_snap,
                        element_snap,
                        theme,
                        locale,
                        pick_mode,
                        Some(callback),
                    ) {
                        Ok(panel) => {
                            *slot.borrow_mut() = Some(panel);
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "failed to open macOS capture overlay");
                        }
                    }
                });
            })
            .map_err(|err| format!("failed to dispatch capture overlay to main thread: {err}"))
    }

    #[cfg(target_os = "windows")]
    {
        app_handle
            .run_on_main_thread(move || {
                WIN_OVERLAY.with(|slot| {
                    if let Some(mut existing) = slot.borrow_mut().take() {
                        existing.close();
                    }
                    match pinex_native_ui::windows::OverlayHwnd::open_with_pick_mode(
                        session,
                        window_snap,
                        element_snap,
                        theme,
                        locale,
                        pick_mode,
                        Some(callback),
                    ) {
                        Ok(hwnd) => {
                            *slot.borrow_mut() = Some(hwnd);
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "failed to open Windows capture overlay");
                        }
                    }
                });
            })
            .map_err(|err| format!("failed to dispatch capture overlay to main thread: {err}"))
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (
            app_handle,
            session,
            window_snap,
            element_snap,
            theme,
            locale,
            pick_mode,
            callback,
        );
        Ok(())
    }
}

/// Opens the native zero-WebView annotation overlay locked onto an existing pin window.
pub fn open_pin_annotation_overlay(
    app: &AppHandle,
    session: CaptureSession,
    pin_id: PinId,
    pin_bounds: RectI32,
    theme: UiTheme,
    locale: UiLocale,
) -> Result<(), String> {
    let app_handle = app.clone();
    let callback = make_native_ui_callback(app.clone());

    #[cfg(target_os = "macos")]
    {
        app_handle
            .run_on_main_thread(move || {
                let Some(mtm) = objc2::MainThreadMarker::new() else {
                    tracing::warn!("open_pin_annotation_overlay invoked off macOS main thread");
                    return;
                };
                MAC_OVERLAY.with(|slot| {
                    if let Some(existing) = slot.borrow_mut().take() {
                        existing.close();
                    }
                    match pinex_native_ui::macos::PinexOverlayPanel::open_pin_annotation(
                        mtm,
                        session,
                        pin_id,
                        pin_bounds,
                        theme,
                        locale,
                        Some(callback),
                    ) {
                        Ok(panel) => {
                            *slot.borrow_mut() = Some(panel);
                        }
                        Err(err) => {
                            tracing::warn!(
                                pin_id,
                                error = %err,
                                "failed to open macOS pin annotation overlay"
                            );
                        }
                    }
                });
            })
            .map_err(|err| {
                format!("failed to dispatch pin annotation overlay to main thread: {err}")
            })
    }

    #[cfg(target_os = "windows")]
    {
        app_handle
            .run_on_main_thread(move || {
                WIN_OVERLAY.with(|slot| {
                    if let Some(mut existing) = slot.borrow_mut().take() {
                        existing.close();
                    }
                    match pinex_native_ui::windows::OverlayHwnd::open_pin_annotation(
                        session,
                        pin_id,
                        pin_bounds,
                        theme,
                        locale,
                        Some(callback),
                    ) {
                        Ok(hwnd) => {
                            *slot.borrow_mut() = Some(hwnd);
                        }
                        Err(err) => {
                            tracing::warn!(
                                pin_id,
                                error = %err,
                                "failed to open Windows pin annotation overlay"
                            );
                        }
                    }
                });
            })
            .map_err(|err| {
                format!("failed to dispatch pin annotation overlay to main thread: {err}")
            })
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app_handle, session, pin_id, pin_bounds, theme, locale, callback);
        Ok(())
    }
}

/// Opens the native zero-WebView live Scroll Capture HUD and returns its OS window IDs for capture exclusion.
pub fn open_scroll_hud(
    app: &AppHandle,
    region: RectI32,
    screen_bounds: RectI32,
    initial: ScrollHudSnapshot,
    theme: UiTheme,
    locale: UiLocale,
    callback: ScrollHudCallback,
) -> Result<(Vec<u32>, RectI32), String> {
    #[cfg(target_os = "macos")]
    {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Result<(Vec<u32>, RectI32), String>>(1);
        app.run_on_main_thread(move || {
            let Some(mtm) = objc2::MainThreadMarker::new() else {
                let _ = tx.send(Err("open_scroll_hud invoked off macOS main thread".to_string()));
                return;
            };
            MAC_SCROLL_HUD.with(|slot| {
                if let Some(existing) = slot.borrow_mut().take() {
                    existing.close();
                }
                match pinex_native_ui::macos::PinexScrollHud::open(
                    mtm,
                    region,
                    screen_bounds,
                    initial,
                    theme,
                    locale,
                    callback,
                ) {
                    Ok(hud) => {
                        let ids = hud.window_numbers();
                        let ctrl_rect = hud.control_rect();
                        *slot.borrow_mut() = Some(hud);
                        let _ = tx.send(Ok((ids, ctrl_rect)));
                    }
                    Err(err) => {
                        let _ = tx.send(Err(err));
                    }
                }
            });
        })
        .map_err(|err| format!("failed to dispatch scroll HUD to main thread: {err}"))?;

        rx.recv_timeout(std::time::Duration::from_secs(2))
            .map_err(|err| format!("timed out waiting for scroll HUD creation: {err}"))?
    }

    #[cfg(target_os = "windows")]
    {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Result<(Vec<u32>, RectI32), String>>(1);
        app.run_on_main_thread(move || {
            WIN_SCROLL_HUD.with(|slot| {
                if let Some(mut existing) = slot.borrow_mut().take() {
                    existing.close();
                }
                match pinex_native_ui::windows::ScrollHudHwnd::open(
                    region,
                    screen_bounds,
                    initial,
                    theme,
                    locale,
                    callback,
                ) {
                    Ok(hud) => {
                        let ids = hud.window_numbers();
                        let ctrl_rect = hud.control_rect();
                        *slot.borrow_mut() = Some(hud);
                        let _ = tx.send(Ok((ids, ctrl_rect)));
                    }
                    Err(err) => {
                        let _ = tx.send(Err(err));
                    }
                }
            });
        })
        .map_err(|err| format!("failed to dispatch scroll HUD to main thread: {err}"))?;

        rx.recv_timeout(std::time::Duration::from_secs(2))
            .map_err(|err| format!("timed out waiting for scroll HUD creation: {err}"))?
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, region, screen_bounds, initial, theme, locale, callback);
        Ok((Vec::new(), RectI32::new(0, 0, 0, 0)))
    }
}

/// Updates the native live Scroll Capture HUD counters, mode pill, and optional stitched preview thumbnail.
pub fn update_scroll_hud(
    app: &AppHandle,
    snapshot: ScrollHudSnapshot,
    preview: Option<RgbaBuffer>,
) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(move || {
            MAC_SCROLL_HUD.with(|slot| {
                if let Some(hud) = slot.borrow().as_ref() {
                    hud.update(snapshot, preview.as_ref());
                }
            });
        });
    }

    #[cfg(target_os = "windows")]
    {
        let _ = app.run_on_main_thread(move || {
            WIN_SCROLL_HUD.with(|slot| {
                if let Some(hud) = slot.borrow_mut().as_mut() {
                    hud.update(snapshot, preview);
                }
            });
        });
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, snapshot, preview);
    }
}

/// Closes any open native live Scroll Capture HUD on the OS main thread.
pub fn close_scroll_hud(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(|| {
            MAC_SCROLL_HUD.with(|slot| {
                if let Some(existing) = slot.borrow_mut().take() {
                    existing.close();
                }
            });
        });
    }

    #[cfg(target_os = "windows")]
    {
        let _ = app.run_on_main_thread(|| {
            WIN_SCROLL_HUD.with(|slot| {
                if let Some(mut existing) = slot.borrow_mut().take() {
                    existing.close();
                }
            });
        });
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = app;
    }
}

/// Opens the native zero-WebView live Screen Recording HUD (click-through border + draggable control pill).
pub fn open_record_hud(
    app: &AppHandle,
    region: RectI32,
    screen_bounds: RectI32,
    initial: RecordHudSnapshot,
    theme: UiTheme,
    locale: UiLocale,
    callback: RecordHudCallback,
) -> Result<(Vec<u32>, RectI32), String> {
    #[cfg(target_os = "macos")]
    {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Result<(Vec<u32>, RectI32), String>>(1);
        app.run_on_main_thread(move || {
            let Some(mtm) = objc2::MainThreadMarker::new() else {
                let _ = tx.send(Err("open_record_hud invoked off macOS main thread".to_string()));
                return;
            };
            MAC_RECORD_HUD.with(|slot| {
                if let Some(existing) = slot.borrow_mut().take() {
                    existing.close();
                }
                match pinex_native_ui::macos::PinexRecordHud::open(
                    mtm,
                    region,
                    screen_bounds,
                    initial,
                    theme,
                    locale,
                    callback,
                ) {
                    Ok(hud) => {
                        let ids = hud.window_numbers();
                        let ctrl_rect = hud.control_rect();
                        *slot.borrow_mut() = Some(hud);
                        let _ = tx.send(Ok((ids, ctrl_rect)));
                    }
                    Err(err) => {
                        let _ = tx.send(Err(err));
                    }
                }
            });
        })
        .map_err(|err| format!("failed to dispatch record HUD to main thread: {err}"))?;

        rx.recv_timeout(std::time::Duration::from_secs(2))
            .map_err(|err| format!("timed out waiting for record HUD creation: {err}"))?
    }

    #[cfg(target_os = "windows")]
    {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Result<(Vec<u32>, RectI32), String>>(1);
        app.run_on_main_thread(move || {
            WIN_RECORD_HUD.with(|slot| {
                if let Some(mut existing) = slot.borrow_mut().take() {
                    existing.close();
                }
                match pinex_native_ui::windows::RecordHudHwnd::open(
                    region,
                    screen_bounds,
                    initial,
                    theme,
                    locale,
                    callback,
                ) {
                    Ok(hud) => {
                        let ids = hud.window_numbers();
                        let ctrl_rect = hud.control_rect();
                        *slot.borrow_mut() = Some(hud);
                        let _ = tx.send(Ok((ids, ctrl_rect)));
                    }
                    Err(err) => {
                        let _ = tx.send(Err(err));
                    }
                }
            });
        })
        .map_err(|err| format!("failed to dispatch record HUD to main thread: {err}"))?;

        rx.recv_timeout(std::time::Duration::from_secs(2))
            .map_err(|err| format!("timed out waiting for record HUD creation: {err}"))?
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, region, screen_bounds, initial, theme, locale, callback);
        Ok((Vec::new(), RectI32::new(0, 0, 0, 0)))
    }
}

/// Updates the native live Screen Recording HUD timer and finalizing state on the OS main thread.
pub fn update_record_hud(app: &AppHandle, snapshot: RecordHudSnapshot) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(move || {
            MAC_RECORD_HUD.with(|slot| {
                if let Some(hud) = slot.borrow().as_ref() {
                    hud.update(snapshot);
                }
            });
        });
    }

    #[cfg(target_os = "windows")]
    {
        let _ = app.run_on_main_thread(move || {
            WIN_RECORD_HUD.with(|slot| {
                if let Some(hud) = slot.borrow_mut().as_mut() {
                    hud.update(snapshot);
                }
            });
        });
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, snapshot);
    }
}

/// Closes any open native live Screen Recording HUD on the OS main thread.
pub fn close_record_hud(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(|| {
            MAC_RECORD_HUD.with(|slot| {
                if let Some(existing) = slot.borrow_mut().take() {
                    existing.close();
                }
            });
        });
    }

    #[cfg(target_os = "windows")]
    {
        let _ = app.run_on_main_thread(|| {
            WIN_RECORD_HUD.with(|slot| {
                if let Some(mut existing) = slot.borrow_mut().take() {
                    existing.close();
                }
            });
        });
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = app;
    }
}

/// Opens or replaces the native floating OCR Result panel on the OS main thread.
pub fn open_ocr_panel(
    app: &AppHandle,
    anchor_region: RectI32,
    screen_bounds: RectI32,
    theme: UiTheme,
    locale: UiLocale,
    callback: OcrPanelCallback,
) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(move || {
            let Some(mtm) = objc2::MainThreadMarker::new() else {
                tracing::warn!("open_ocr_panel invoked off macOS main thread");
                return;
            };
            MAC_OCR_PANEL.with(|slot| {
                if let Some(existing) = slot.borrow_mut().take() {
                    existing.close();
                }
                match pinex_native_ui::macos::PinexOcrPanel::open(
                    mtm,
                    anchor_region,
                    screen_bounds,
                    theme,
                    locale,
                    callback,
                ) {
                    Ok(panel) => {
                        *slot.borrow_mut() = Some(panel);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to open macOS OCR panel");
                    }
                }
            });
        });
    }

    #[cfg(target_os = "windows")]
    {
        let _ = app.run_on_main_thread(move || {
            WIN_OCR_PANEL.with(|slot| {
                if let Some(mut existing) = slot.borrow_mut().take() {
                    existing.close();
                }
                match pinex_native_ui::windows::OcrResultHwnd::open(
                    anchor_region,
                    screen_bounds,
                    theme,
                    locale,
                    callback,
                ) {
                    Ok(hwnd) => {
                        *slot.borrow_mut() = Some(hwnd);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to open Windows OCR panel");
                    }
                }
            });
        });
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, anchor_region, screen_bounds, theme, locale, callback);
    }
}

/// Updates the native floating OCR Result panel and optionally copies recognized text on the OS main thread.
pub fn update_ocr_panel(
    app: &AppHandle,
    status: OcrPanelStatus,
    auto_copy_text: Option<String>,
) {
    let _ = app.run_on_main_thread(move || {
        if let Some(text) = auto_copy_text
            && !text.trim().is_empty()
            && let Err(err) = pinex_core::clipboard::write_clipboard_text(&text)
        {
            tracing::warn!(error = %err, "failed to write OCR result to clipboard on main thread");
        }

        #[cfg(target_os = "macos")]
        MAC_OCR_PANEL.with(|slot| {
            if let Some(panel) = slot.borrow().as_ref() {
                panel.set_status(status);
            }
        });

        #[cfg(target_os = "windows")]
        WIN_OCR_PANEL.with(|slot| {
            if let Some(hwnd) = slot.borrow_mut().as_mut() {
                hwnd.set_status(status);
            }
        });

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let _ = status;
    });
}

/// Closes any open native floating OCR Result panel on the OS main thread.
pub fn close_ocr_panel(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(|| {
            MAC_OCR_PANEL.with(|slot| {
                if let Some(existing) = slot.borrow_mut().take() {
                    existing.close();
                }
            });
        });
    }

    #[cfg(target_os = "windows")]
    {
        let _ = app.run_on_main_thread(|| {
            WIN_OCR_PANEL.with(|slot| {
                if let Some(mut existing) = slot.borrow_mut().take() {
                    existing.close();
                }
            });
        });
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = app;
    }
}

/// Displays a transient native zero-WebView feedback toast near `payload.anchor_region`.
pub fn show_feedback_toast(app: &AppHandle, state: &HostState, payload: FeedbackToastPayload) {
    let theme = state.resolve_ui_theme();
    let screen_bounds = resolve_screen_bounds_for_region(state, payload.anchor_region);

    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(move || {
            let Some(mtm) = objc2::MainThreadMarker::new() else {
                return;
            };
            MAC_FEEDBACK_TOAST.with(|slot| {
                if let Some(existing) = slot.borrow_mut().take() {
                    existing.close();
                }
                match pinex_native_ui::macos::PinexFeedbackToast::show(
                    mtm,
                    payload,
                    screen_bounds,
                    theme,
                ) {
                    Ok(toast) => {
                        *slot.borrow_mut() = Some(toast);
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, "failed to show macOS feedback toast");
                    }
                }
            });
        });
    }

    #[cfg(target_os = "windows")]
    {
        let _ = app.run_on_main_thread(move || {
            WIN_FEEDBACK_TOAST.with(|slot| {
                if let Some(mut existing) = slot.borrow_mut().take() {
                    existing.close();
                }
                match pinex_native_ui::windows::FeedbackToastHwnd::show(
                    payload,
                    screen_bounds,
                    theme,
                ) {
                    Ok(toast) => {
                        *slot.borrow_mut() = Some(toast);
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, "failed to show Windows feedback toast");
                    }
                }
            });
        });
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, theme, screen_bounds, payload);
    }
}

fn resolve_screen_bounds_for_region(state: &HostState, region: RectI32) -> RectI32 {
    state
        .capture_backend()
        .list_displays()
        .ok()
        .and_then(|displays| {
            let cx = region.x + region.width / 2;
            let cy = region.y + region.height / 2;
            displays
                .iter()
                .find(|d| {
                    cx >= d.bounds.x
                        && cy >= d.bounds.y
                        && cx < d.bounds.right()
                        && cy < d.bounds.bottom()
                })
                .or_else(|| displays.first())
                .map(|d| d.bounds)
        })
        .unwrap_or_else(|| RectI32::new(0, 0, 1440, 900))
}

fn parse_hex_rgb(hex: &str) -> Option<[u8; 3]> {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
    let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
    let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
    Some([r, g, b])
}

pub fn notify_copy_image_result(
    app: &AppHandle,
    state: &HostState,
    region: RectI32,
    image: &RgbaBuffer,
    result: &Result<(), String>,
) {
    let labels = hud_labels(state.resolve_ui_locale());
    let payload = match result {
        Ok(()) => FeedbackToastPayload {
            title: labels.toast_copied.clone(),
            detail: Some(format!("{} \u{00D7} {}", image.width(), image.height())),
            kind: FeedbackToastKind::Success,
            anchor_region: region,
        },
        Err(err) => FeedbackToastPayload {
            title: labels.toast_copy_failed.clone(),
            detail: Some(err.clone()),
            kind: FeedbackToastKind::Error,
            anchor_region: region,
        },
    };
    show_feedback_toast(app, state, payload);
}

pub fn notify_save_path_result(
    app: &AppHandle,
    state: &HostState,
    region: RectI32,
    is_save_as: bool,
    result: Result<&std::path::Path, &str>,
) {
    let labels = hud_labels(state.resolve_ui_locale());
    let payload = match result {
        Ok(path) => {
            let file_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .map(str::to_string);
            FeedbackToastPayload {
                title: if is_save_as {
                    labels.toast_saved_as.clone()
                } else {
                    labels.toast_saved.clone()
                },
                detail: file_name,
                kind: FeedbackToastKind::Success,
                anchor_region: region,
            }
        }
        Err(err) => FeedbackToastPayload {
            title: labels.toast_save_failed.clone(),
            detail: Some(err.to_string()),
            kind: FeedbackToastKind::Error,
            anchor_region: region,
        },
    };
    show_feedback_toast(app, state, payload);
}

fn notify_copy_hex_result(
    app: &AppHandle,
    state: &HostState,
    anchor_region: RectI32,
    hex: &str,
    result: &Result<(), String>,
) {
    let labels = hud_labels(state.resolve_ui_locale());
    let payload = match result {
        Ok(()) => FeedbackToastPayload {
            title: labels.toast_color_copied.clone(),
            detail: Some(hex.to_string()),
            kind: parse_hex_rgb(hex).map_or(FeedbackToastKind::Success, FeedbackToastKind::ColorSwatch),
            anchor_region,
        },
        Err(err) => FeedbackToastPayload {
            title: labels.toast_copy_failed.clone(),
            detail: Some(err.clone()),
            kind: FeedbackToastKind::Error,
            anchor_region,
        },
    };
    show_feedback_toast(app, state, payload);
}

pub fn notify_record_saved(
    app: &AppHandle,
    state: &HostState,
    region: RectI32,
    output_path: &std::path::Path,
    elapsed_ms: u64,
) {
    let labels = hud_labels(state.resolve_ui_locale());
    let file_name = output_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("recording");
    let secs = (elapsed_ms as f64) / 1000.0;
    let detail = if secs >= 0.1 {
        format!("{file_name} \u{00B7} {secs:.1}s")
    } else {
        file_name.to_string()
    };
    show_feedback_toast(
        app,
        state,
        FeedbackToastPayload {
            title: labels.toast_record_saved.clone(),
            detail: Some(detail),
            kind: FeedbackToastKind::Success,
            anchor_region: region,
        },
    );
}

pub fn notify_record_cancelled(app: &AppHandle, state: &HostState, region: RectI32) {
    let labels = hud_labels(state.resolve_ui_locale());
    show_feedback_toast(
        app,
        state,
        FeedbackToastPayload {
            title: labels.toast_record_cancelled.clone(),
            detail: None,
            kind: FeedbackToastKind::Success,
            anchor_region: region,
        },
    );
}

pub fn notify_record_failed(app: &AppHandle, state: &HostState, region: RectI32, err: &str) {
    let labels = hud_labels(state.resolve_ui_locale());
    show_feedback_toast(
        app,
        state,
        FeedbackToastPayload {
            title: labels.toast_record_failed.clone(),
            detail: Some(err.to_string()),
            kind: FeedbackToastKind::Error,
            anchor_region: region,
        },
    );
}

/// Surfaces a bilingual zero-WebView toast after consuming a startup `last-update-result.json`.
pub fn notify_update_apply_result(
    app: &AppHandle,
    state: &HostState,
    result: &crate::updater::UpdateApplyResult,
) {
    let labels = hud_labels(state.resolve_ui_locale());
    let anchor = state
        .capture_backend()
        .list_displays()
        .ok()
        .and_then(|displays| {
            displays
                .iter()
                .find(|d| d.is_primary)
                .or_else(|| displays.first())
                .map(|d| {
                    let w = 320.min(d.bounds.width.max(1));
                    let h = 64.min(d.bounds.height.max(1));
                    RectI32::new(
                        d.bounds.x + (d.bounds.width - w) / 2,
                        d.bounds.y + 48,
                        w,
                        h,
                    )
                })
        })
        .unwrap_or_else(|| RectI32::new(560, 48, 320, 64));

    let payload = if result.success {
        FeedbackToastPayload {
            title: labels.toast_update_applied.clone(),
            detail: Some(format!("v{} -> v{}", result.from_version, result.to_version)),
            kind: FeedbackToastKind::Success,
            anchor_region: anchor,
        }
    } else {
        FeedbackToastPayload {
            title: labels.toast_update_failed.clone(),
            detail: result.error.clone().or_else(|| {
                Some(format!("v{} -> v{}", result.from_version, result.to_version))
            }),
            kind: FeedbackToastKind::Error,
            anchor_region: anchor,
        }
    };
    show_feedback_toast(app, state, payload);
}

/// Closes any currently open native capture overlay on the OS main thread.
pub fn close_capture_overlay(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(|| {
            MAC_OVERLAY.with(|slot| {
                if let Some(existing) = slot.borrow_mut().take() {
                    existing.close();
                }
            });
        });
    }
    #[cfg(target_os = "windows")]
    {
        let _ = app.run_on_main_thread(|| {
            WIN_OVERLAY.with(|slot| {
                if let Some(mut existing) = slot.borrow_mut().take() {
                    existing.close();
                }
            });
        });
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = app;
    }
}

/// Creates a native floating pin window for `(pin_id, bounds, image)` on the OS main thread.
#[allow(clippy::too_many_arguments)]
pub fn open_pin_window(
    app: &AppHandle,
    pin_id: PinId,
    bounds: RectI32,
    image: RgbaBuffer,
    opacity: f32,
    locale: UiLocale,
    double_click_closes: bool,
    scroll_action: PinScrollAction,
) -> Result<(), String> {
    let callback = make_native_ui_callback(app.clone());

    #[cfg(target_os = "macos")]
    {
        app.run_on_main_thread(move || {
            let Some(mtm) = objc2::MainThreadMarker::new() else {
                tracing::warn!(pin_id, "open_pin_window invoked off macOS main thread");
                return;
            };
            MAC_PINS.with(|map| {
                match pinex_native_ui::macos::PinexPinPanel::create(
                    mtm,
                    pin_id,
                    bounds,
                    &image,
                    opacity,
                    locale,
                    double_click_closes,
                    scroll_action,
                    Some(callback),
                ) {
                    Ok(panel) => {
                        map.borrow_mut().insert(pin_id, panel);
                    }
                    Err(err) => {
                        tracing::warn!(pin_id, error = %err, "failed to create macOS pin panel");
                    }
                }
            });
        })
        .map_err(|err| format!("failed to dispatch pin panel creation: {err}"))
    }

    #[cfg(target_os = "windows")]
    {
        app.run_on_main_thread(move || {
            WIN_PINS.with(|map| {
                match pinex_native_ui::windows::PinHwnd::create(
                    pin_id,
                    bounds,
                    &image,
                    opacity,
                    locale,
                    double_click_closes,
                    scroll_action,
                    Some(callback),
                ) {
                    Ok(hwnd) => {
                        map.borrow_mut().insert(pin_id, hwnd);
                    }
                    Err(err) => {
                        tracing::warn!(pin_id, error = %err, "failed to create Windows pin HWND");
                    }
                }
            });
        })
        .map_err(|err| format!("failed to dispatch pin window creation: {err}"))
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (
            app,
            pin_id,
            bounds,
            image,
            opacity,
            locale,
            double_click_closes,
            scroll_action,
            callback,
        );
        Ok(())
    }
}

/// Closes a single native floating pin window on the OS main thread.
pub fn close_pin_window(app: &AppHandle, pin_id: PinId) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(move || {
            MAC_PINS.with(|map| {
                if let Some(panel) = map.borrow_mut().remove(&pin_id) {
                    panel.close();
                }
            });
        });
    }
    #[cfg(target_os = "windows")]
    {
        let _ = app.run_on_main_thread(move || {
            WIN_PINS.with(|map| {
                if let Some(mut hwnd) = map.borrow_mut().remove(&pin_id) {
                    hwnd.close();
                }
            });
        });
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, pin_id);
    }
}

/// Closes every active native floating pin window on the OS main thread.
pub fn close_all_pin_windows(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(|| {
            MAC_PINS.with(|map| {
                for (_, panel) in map.borrow_mut().drain() {
                    panel.close();
                }
            });
        });
    }
    #[cfg(target_os = "windows")]
    {
        let _ = app.run_on_main_thread(|| {
            WIN_PINS.with(|map| {
                for (_, mut hwnd) in map.borrow_mut().drain() {
                    hwnd.close();
                }
            });
        });
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = app;
    }
}

/// Synchronizes opacity for a native pin window.
pub fn set_pin_window_opacity(app: &AppHandle, pin_id: PinId, opacity: f32) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(move || {
            MAC_PINS.with(|map| {
                if let Some(panel) = map.borrow().get(&pin_id) {
                    panel.set_opacity(opacity);
                }
            });
        });
    }
    #[cfg(target_os = "windows")]
    {
        let _ = app.run_on_main_thread(move || {
            WIN_PINS.with(|map| {
                if let Some(hwnd) = map.borrow_mut().get_mut(&pin_id) {
                    hwnd.set_opacity(opacity);
                }
            });
        });
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, pin_id, opacity);
    }
}

/// Synchronizes click-through state for a native pin window.
pub fn set_pin_window_click_through(app: &AppHandle, pin_id: PinId, enabled: bool) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(move || {
            MAC_PINS.with(|map| {
                if let Some(panel) = map.borrow().get(&pin_id) {
                    panel.set_click_through(enabled);
                }
            });
        });
    }
    #[cfg(target_os = "windows")]
    {
        let _ = app.run_on_main_thread(move || {
            WIN_PINS.with(|map| {
                if let Some(hwnd) = map.borrow_mut().get_mut(&pin_id) {
                    hwnd.set_click_through(enabled);
                }
            });
        });
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, pin_id, enabled);
    }
}

/// Synchronizes click-through state for ALL native pin windows.
pub fn set_all_pin_windows_click_through(app: &AppHandle, enabled: bool) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(move || {
            MAC_PINS.with(|map| {
                for panel in map.borrow().values() {
                    panel.set_click_through(enabled);
                }
            });
        });
    }
    #[cfg(target_os = "windows")]
    {
        let _ = app.run_on_main_thread(move || {
            WIN_PINS.with(|map| {
                for hwnd in map.borrow_mut().values_mut() {
                    hwnd.set_click_through(enabled);
                }
            });
        });
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, enabled);
    }
}

/// Synchronizes configured scroll wheel behavior (`Zoom` vs `Opacity`) for ALL native pin windows.
pub fn set_all_pin_windows_scroll_action(app: &AppHandle, scroll_action: PinScrollAction) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(move || {
            MAC_PINS.with(|map| {
                for panel in map.borrow().values() {
                    panel.set_scroll_action(scroll_action);
                }
            });
        });
    }
    #[cfg(target_os = "windows")]
    {
        let _ = app.run_on_main_thread(move || {
            WIN_PINS.with(|map| {
                for hwnd in map.borrow_mut().values_mut() {
                    hwnd.set_scroll_action(scroll_action);
                }
            });
        });
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, scroll_action);
    }
}

/// Synchronizes collapsed thumbnail-bar state for a native pin window.
pub fn set_pin_window_collapsed(app: &AppHandle, pin_id: PinId, collapsed: bool) {
    #[cfg(target_os = "windows")]
    {
        let _ = app.run_on_main_thread(move || {
            WIN_PINS.with(|map| {
                if let Some(hwnd) = map.borrow_mut().get_mut(&pin_id) {
                    hwnd.set_collapsed(collapsed);
                }
            });
        });
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, pin_id, collapsed);
    }
}

/// Updates displayed pixels and bounds for an existing native pin window (e.g. after rotate/flip).
pub fn update_pin_window_image(app: &AppHandle, pin_id: PinId, bounds: RectI32, image: RgbaBuffer) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(move || {
            MAC_PINS.with(|map| {
                if let Some(panel) = map.borrow().get(&pin_id) {
                    panel.update_image(bounds, &image);
                }
            });
        });
    }
    #[cfg(target_os = "windows")]
    {
        let _ = app.run_on_main_thread(move || {
            WIN_PINS.with(|map| {
                if let Some(hwnd) = map.borrow_mut().get_mut(&pin_id) {
                    hwnd.update_image(bounds, &image);
                }
            });
        });
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, pin_id, bounds, image);
    }
}

/// Routes events emitted by native zero-WebView capture overlays and floating pin windows.
pub fn handle_native_ui_event(app: &AppHandle, event: NativeUiEvent) {
    let Some(state) = app.try_state::<Arc<HostState>>() else {
        return;
    };
    let state = Arc::clone(state.inner());

    match event {
        NativeUiEvent::CaptureCommitted {
            action,
            region,
            image,
        } => {
            state.set_last_region(region);
            close_capture_overlay(app);
            match action {
                CaptureCommitAction::Copy => {
                    let res = state.copy_image(&image, "capture");
                    if let Err(ref err) = res {
                        tracing::warn!(error = %err, "failed to copy captured image");
                    }
                    notify_copy_image_result(app, &state, region, &image, &res);
                }
                CaptureCommitAction::Save => {
                    let copy_also = state
                        .get_config()
                        .map(|c| c.core.capture.copy_on_finish)
                        .unwrap_or(true);
                    let res = state.save_image(&image, "capture");
                    match &res {
                        Ok(path) => {
                            if copy_also {
                                let _ = state.copy_image_without_history(&image);
                            }
                            notify_save_path_result(app, &state, region, false, Ok(path.as_path()));
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "failed to save captured image");
                            notify_save_path_result(app, &state, region, false, Err(err.as_str()));
                        }
                    }
                }
                CaptureCommitAction::SaveAs => {
                    let copy_also = state
                        .get_config()
                        .map(|c| c.core.capture.copy_on_finish)
                        .unwrap_or(true);
                    let app_handle = app.clone();
                    let shared = Arc::clone(&state);
                    let _ = thread::Builder::new()
                        .name("pinex-save-as".to_string())
                        .spawn(move || {
                            match shared.save_image_as(&image, "capture") {
                                Ok(Some(saved)) => {
                                    if copy_also {
                                        let _ = shared.copy_image_without_history(&image);
                                    }
                                    notify_save_path_result(
                                        &app_handle,
                                        &shared,
                                        region,
                                        true,
                                        Ok(std::path::Path::new(&saved.path)),
                                    );
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    tracing::warn!(error = %err, "failed to save capture via Save As");
                                    notify_save_path_result(
                                        &app_handle,
                                        &shared,
                                        region,
                                        true,
                                        Err(err.as_str()),
                                    );
                                }
                            }
                            tray::refresh_tray_status(&app_handle);
                        });
                }
                CaptureCommitAction::Pin => {
                    if let Err(err) = commands::create_pin_from_image(app, &state, region, image) {
                        tracing::warn!(error = %err, "failed to pin captured region");
                    }
                }
                CaptureCommitAction::Ocr => {
                    spawn_ocr_job(app.clone(), Arc::clone(&state), region, image);
                }
                CaptureCommitAction::ScrollCapture => {
                    commands::start_scroll_capture_background(app, Some(region));
                }
                CaptureCommitAction::Record => {
                    commands::toggle_recording_action(app, Some(region));
                }
                CaptureCommitAction::CopyHexColor(hex) => {
                    let res = state.copy_text(&hex);
                    notify_copy_hex_result(app, &state, region, &hex, &res);
                }
            }
            tray::refresh_tray_status(app);
        }
        NativeUiEvent::CaptureHexColorCopied { hex, point } => {
            let res = state.copy_text(&hex);
            close_capture_overlay(app);
            notify_copy_hex_result(
                app,
                &state,
                RectI32::new(point.x.saturating_sub(24), point.y.saturating_sub(24), 48, 48),
                &hex,
                &res,
            );
            tray::refresh_tray_status(app);
        }
        NativeUiEvent::CaptureCancelled => {
            close_capture_overlay(app);
            tray::refresh_tray_status(app);
        }
        NativeUiEvent::PinCreated(_) | NativeUiEvent::PinUpdated(_) => {
            tray::refresh_tray_status(app);
        }
        NativeUiEvent::PinBoundsChanged {
            pin_id,
            bounds,
            scale,
        } => {
            if let Ok(mut pins) = state.pin_manager.lock()
                && let Some(pin) = pins.get_mut(pin_id)
            {
                pin.bounds = bounds;
                pin.scale = scale;
                pin.touch();
            }
        }
        NativeUiEvent::PinClosed { pin_id } => {
            if let Ok(mut pins) = state.pin_manager.lock() {
                pins.destroy_pin(pin_id);
            }
            close_pin_window(app, pin_id);
            tray::refresh_tray_status(app);
        }
        NativeUiEvent::PinActionRequested { pin_id, action } => {
            handle_pin_context_action(app, &state, pin_id, action);
            tray::refresh_tray_status(app);
        }
        NativeUiEvent::PinAnnotationCommitted {
            pin_id,
            action,
            doc,
            selection,
            style_scale,
        } => {
            close_capture_overlay(app);
            match commit_pin_annotation_in_state(&state, pin_id, &doc, selection, style_scale) {
                Ok(Some((bounds, updated_image))) => {
                    update_pin_window_image(app, pin_id, bounds, updated_image.clone());
                    match action {
                        CaptureCommitAction::Copy => {
                            let res = state.copy_image(&updated_image, "pin-annotate");
                            if let Err(ref err) = res {
                                tracing::warn!(
                                    pin_id,
                                    error = %err,
                                    "failed to copy annotated pin image"
                                );
                            }
                            notify_copy_image_result(app, &state, bounds, &updated_image, &res);
                        }
                        CaptureCommitAction::Save => {
                            let copy_also = state
                                .get_config()
                                .map(|c| c.core.capture.copy_on_finish)
                                .unwrap_or(true);
                            let res = state.save_image(&updated_image, "pin-annotate");
                            match &res {
                                Ok(path) => {
                                    if copy_also {
                                        let _ = state.copy_image_without_history(&updated_image);
                                    }
                                    notify_save_path_result(
                                        app,
                                        &state,
                                        bounds,
                                        false,
                                        Ok(path.as_path()),
                                    );
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        pin_id,
                                        error = %err,
                                        "failed to save annotated pin image"
                                    );
                                    notify_save_path_result(
                                        app,
                                        &state,
                                        bounds,
                                        false,
                                        Err(err.as_str()),
                                    );
                                }
                            }
                        }
                        CaptureCommitAction::SaveAs => {
                            let copy_also = state
                                .get_config()
                                .map(|c| c.core.capture.copy_on_finish)
                                .unwrap_or(true);
                            let app_handle = app.clone();
                            let shared = Arc::clone(&state);
                            let _ = thread::Builder::new()
                                .name("pinex-pin-annotate-save-as".to_string())
                                .spawn(move || {
                                    match shared.save_image_as(&updated_image, "pin-annotate") {
                                        Ok(Some(saved)) => {
                                            if copy_also {
                                                let _ = shared
                                                    .copy_image_without_history(&updated_image);
                                            }
                                            notify_save_path_result(
                                                &app_handle,
                                                &shared,
                                                bounds,
                                                true,
                                                Ok(std::path::Path::new(&saved.path)),
                                            );
                                        }
                                        Ok(None) => {}
                                        Err(err) => {
                                            tracing::warn!(
                                                pin_id,
                                                error = %err,
                                                "failed to save annotated pin image via Save As"
                                            );
                                            notify_save_path_result(
                                                &app_handle,
                                                &shared,
                                                bounds,
                                                true,
                                                Err(err.as_str()),
                                            );
                                        }
                                    }
                                    tray::refresh_tray_status(&app_handle);
                                });
                        }
                        CaptureCommitAction::Ocr => {
                            spawn_ocr_job(app.clone(), Arc::clone(&state), bounds, updated_image);
                        }
                        CaptureCommitAction::CopyHexColor(hex) => {
                            let res = state.copy_text(&hex);
                            notify_copy_hex_result(app, &state, bounds, &hex, &res);
                        }
                        CaptureCommitAction::Pin
                        | CaptureCommitAction::ScrollCapture
                        | CaptureCommitAction::Record => {}
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(pin_id, error = %err, "failed to commit pin annotation");
                }
            }
            tray::refresh_tray_status(app);
        }
        NativeUiEvent::PinAnnotationCancelled { pin_id } => {
            close_capture_overlay(app);
            cancel_pin_annotation_in_state(&state, pin_id);
            tray::refresh_tray_status(app);
        }
        NativeUiEvent::OcrRequested { region, image } => {
            state.set_last_region(region);
            close_capture_overlay(app);
            spawn_ocr_job(app.clone(), Arc::clone(&state), region, image);
            tray::refresh_tray_status(app);
        }
        NativeUiEvent::ScrollCaptureRequested { region } => {
            state.set_last_region(region);
            close_capture_overlay(app);
            commands::start_scroll_capture_background(app, Some(region));
            tray::refresh_tray_status(app);
        }
        NativeUiEvent::RecordRequested { region } => {
            state.set_last_region(region);
            close_capture_overlay(app);
            commands::toggle_recording_action(app, Some(region));
            tray::refresh_tray_status(app);
        }
    }
}

fn spawn_ocr_job(app: AppHandle, state: Arc<HostState>, region: RectI32, image: RgbaBuffer) {
    let theme = state.resolve_ui_theme();
    let locale = state.resolve_ui_locale();
    let screen_bounds = state
        .capture_backend()
        .list_displays()
        .ok()
        .and_then(|displays| {
            let cx = region.x + region.width / 2;
            let cy = region.y + region.height / 2;
            displays
                .iter()
                .find(|d| {
                    cx >= d.bounds.x
                        && cy >= d.bounds.y
                        && cx < d.bounds.right()
                        && cy < d.bounds.bottom()
                })
                .or_else(|| displays.first())
                .map(|d| d.bounds)
        })
        .unwrap_or_else(|| RectI32::new(0, 0, 1440, 900));

    let app_cb = app.clone();
    let panel_cb: OcrPanelCallback = Arc::new(move |action: OcrPanelAction| match action {
        OcrPanelAction::CopyText(text) => {
            let _ = app_cb.run_on_main_thread(move || {
                if let Err(err) = pinex_core::clipboard::write_clipboard_text(&text) {
                    tracing::warn!(error = %err, "failed to copy edited OCR text");
                }
            });
        }
        OcrPanelAction::Close => {
            close_ocr_panel(&app_cb);
        }
    });
    open_ocr_panel(&app, region, screen_bounds, theme, locale, panel_cb);

    let _ = thread::Builder::new()
        .name("pinex-ocr-dispatch".to_string())
        .spawn(move || {
            match state.run_ocr_raw(&image) {
                Ok(resp) => {
                    tracing::debug!(
                        blocks = resp.blocks.len(),
                        qr = resp.qr_codes.len(),
                        elapsed_ms = resp.elapsed_ms,
                        "ephemeral OCR completed"
                    );
                    let text_body = resp.full_text();
                    let qr_body = resp
                        .qr_codes
                        .iter()
                        .map(|q| q.payload.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    let combined = match (text_body.trim().is_empty(), qr_body.trim().is_empty()) {
                        (false, true) => text_body,
                        (true, false) => qr_body,
                        (false, false) => format!("{text_body}\n\n[QR]\n{qr_body}"),
                        (true, true) => String::new(),
                    };
                    let engine_label = match resp.engine_used.as_str() {
                        "ppocr-v5" => "PP-OCRv5".to_string(),
                        "winrt" => "WinRT".to_string(),
                        "apple-vision" => "Vision".to_string(),
                        other => other.to_string(),
                    };
                    if combined.trim().is_empty() {
                        update_ocr_panel(
                            &app,
                            OcrPanelStatus::Empty {
                                elapsed_ms: resp.elapsed_ms,
                                engine_label,
                            },
                            None,
                        );
                    } else {
                        update_ocr_panel(
                            &app,
                            OcrPanelStatus::Ready {
                                text: combined.clone(),
                                line_count: resp.blocks.len(),
                                qr_count: resp.qr_codes.len(),
                                elapsed_ms: resp.elapsed_ms,
                                engine_label,
                                copied: true,
                            },
                            Some(combined),
                        );
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "ephemeral OCR failed");
                    update_ocr_panel(&app, OcrPanelStatus::Error(err), None);
                }
            }
            tray::refresh_tray_status(&app);
        });
}

fn handle_pin_context_action(
    app: &AppHandle,
    state: &Arc<HostState>,
    pin_id: PinId,
    action: PinContextAction,
) {
    match action {
        PinContextAction::Copy => {
            let baked = state.pin_manager.lock().ok().and_then(|mut pins| {
                let pin = pins.get_mut(pin_id)?;
                let bounds = pin.bounds;
                let img = pin.render_baked_rgba().ok()?;
                Some((bounds, img))
            });
            if let Some((bounds, img)) = baked {
                let res = state.copy_image(&img, "pin");
                notify_copy_image_result(app, state, bounds, &img, &res);
            }
        }
        PinContextAction::Save => {
            let baked = state.pin_manager.lock().ok().and_then(|mut pins| {
                let pin = pins.get_mut(pin_id)?;
                let bounds = pin.bounds;
                let img = pin.render_baked_rgba().ok()?;
                Some((bounds, img))
            });
            if let Some((bounds, img)) = baked {
                match state.save_image(&img, "pin") {
                    Ok(path) => {
                        notify_save_path_result(app, state, bounds, false, Ok(path.as_path()));
                    }
                    Err(err) => {
                        notify_save_path_result(app, state, bounds, false, Err(err.as_str()));
                    }
                }
            }
        }
        PinContextAction::SaveAs => {
            let baked = state.pin_manager.lock().ok().and_then(|mut pins| {
                let pin = pins.get_mut(pin_id)?;
                let bounds = pin.bounds;
                let img = pin.render_baked_rgba().ok()?;
                Some((bounds, img))
            });
            if let Some((bounds, img)) = baked {
                let app_handle = app.clone();
                let shared = Arc::clone(state);
                let _ = thread::Builder::new()
                    .name("pinex-pin-save-as".to_string())
                    .spawn(move || {
                        match shared.save_image_as(&img, "pin") {
                            Ok(Some(saved)) => {
                                notify_save_path_result(
                                    &app_handle,
                                    &shared,
                                    bounds,
                                    true,
                                    Ok(std::path::Path::new(&saved.path)),
                                );
                            }
                            Ok(None) => {}
                            Err(err) => {
                                tracing::warn!(pin_id, error = %err, "failed to save pin via Save As");
                                notify_save_path_result(
                                    &app_handle,
                                    &shared,
                                    bounds,
                                    true,
                                    Err(err.as_str()),
                                );
                            }
                        }
                        tray::refresh_tray_status(&app_handle);
                    });
            }
        }
        PinContextAction::Ocr => {
            let baked = state.pin_manager.lock().ok().and_then(|mut pins| {
                let pin = pins.get_mut(pin_id)?;
                let bounds = pin.bounds;
                let img = pin.render_baked_rgba().ok()?;
                Some((bounds, img))
            });
            if let Some((bounds, img)) = baked {
                spawn_ocr_job(app.clone(), Arc::clone(state), bounds, img);
            }
        }
        PinContextAction::ToggleAnnotate => {
            match begin_pin_annotation_in_state(state, pin_id) {
                Ok(None) => {
                    close_capture_overlay(app);
                }
                Ok(Some(start)) => {
                    if start.was_collapsed {
                        set_pin_window_collapsed(app, pin_id, false);
                    }
                    let theme = state.resolve_ui_theme();
                    let locale = state.resolve_ui_locale();
                    if let Err(err) = open_pin_annotation_overlay(
                        app,
                        start.session,
                        start.pin_id,
                        start.bounds,
                        theme,
                        locale,
                    ) {
                        tracing::warn!(
                            pin_id,
                            error = %err,
                            "failed to launch pin annotation overlay"
                        );
                        cancel_pin_annotation_in_state(state, pin_id);
                    }
                }
                Err(err) => {
                    tracing::warn!(pin_id, error = %err, "failed to enter pin annotation mode");
                }
            }
        }
        PinContextAction::SetOpacity(opacity) => {
            let clamped = if let Ok(mut pins) = state.pin_manager.lock()
                && let Some(pin) = pins.get_mut(pin_id)
            {
                pin.set_opacity(opacity);
                Some(pin.opacity)
            } else {
                None
            };
            if let Some(op) = clamped {
                set_pin_window_opacity(app, pin_id, op);
            }
        }
        PinContextAction::ToggleClickThrough => {
            let next = if let Ok(mut pins) = state.pin_manager.lock()
                && let Some(pin) = pins.get_mut(pin_id)
            {
                let next_val = !pin.click_through;
                pin.set_click_through(next_val);
                Some(next_val)
            } else {
                None
            };
            if let Some(enabled) = next {
                set_pin_window_click_through(app, pin_id, enabled);
            }
        }
        PinContextAction::RotateCw => {
            let updated = state.pin_manager.lock().ok().and_then(|mut pins| {
                let pin = pins.get_mut(pin_id)?;
                pin.rotate_cw();
                let bounds = pin.bounds;
                let img = pin.render_baked_rgba().ok()?;
                Some((bounds, img))
            });
            if let Some((bounds, img)) = updated {
                update_pin_window_image(app, pin_id, bounds, img);
            }
        }
        PinContextAction::FlipHorizontal => {
            let updated = state.pin_manager.lock().ok().and_then(|mut pins| {
                let pin = pins.get_mut(pin_id)?;
                pin.toggle_flip_h();
                let bounds = pin.bounds;
                let img = pin.render_baked_rgba().ok()?;
                Some((bounds, img))
            });
            if let Some((bounds, img)) = updated {
                update_pin_window_image(app, pin_id, bounds, img);
            }
        }
        PinContextAction::FlipVertical => {
            let updated = state.pin_manager.lock().ok().and_then(|mut pins| {
                let pin = pins.get_mut(pin_id)?;
                pin.toggle_flip_v();
                let bounds = pin.bounds;
                let img = pin.render_baked_rgba().ok()?;
                Some((bounds, img))
            });
            if let Some((bounds, img)) = updated {
                update_pin_window_image(app, pin_id, bounds, img);
            }
        }
        PinContextAction::ToggleCollapse => {
            let next_collapsed = if let Ok(mut pins) = state.pin_manager.lock()
                && let Some(pin) = pins.get_mut(pin_id)
            {
                pin.toggle_collapsed();
                Some(pin.collapsed)
            } else {
                None
            };
            if let Some(collapsed) = next_collapsed {
                set_pin_window_collapsed(app, pin_id, collapsed);
            }
        }
        PinContextAction::Close => {
            let was_annotating = state
                .pin_manager
                .lock()
                .ok()
                .and_then(|pins| pins.get(pin_id).map(|p| p.annotating))
                .unwrap_or(false);
            if let Ok(mut pins) = state.pin_manager.lock() {
                pins.destroy_pin(pin_id);
            }
            if was_annotating {
                close_capture_overlay(app);
            }
            close_pin_window(app, pin_id);
        }
        PinContextAction::CloseAll => {
            let any_annotating = state
                .pin_manager
                .lock()
                .ok()
                .is_some_and(|pins| pins.summaries().iter().any(|s| {
                    pins.get(s.id).is_some_and(|p| p.annotating)
                }));
            if let Ok(mut pins) = state.pin_manager.lock() {
                let _ = pins.close_all();
            }
            if any_annotating {
                close_capture_overlay(app);
            }
            close_all_pin_windows(app);
        }
    }
}

/// Prepared backdrop session and bounds for entering pin annotation mode.
pub struct PinAnnotationSessionStart {
    pub pin_id: PinId,
    pub bounds: RectI32,
    pub was_collapsed: bool,
    pub session: CaptureSession,
}

/// Transitions `pin_id` into or out of interactive annotation mode inside `HostState`.
///
/// Returns `Ok(None)` when toggling off an already-annotating pin (or if `pin_id` does not exist),
/// and `Ok(Some(start))` with a ready `CaptureSession` containing the pin pixels at `bounds`
/// when entering annotation mode.
pub fn begin_pin_annotation_in_state(
    state: &HostState,
    pin_id: PinId,
) -> Result<Option<PinAnnotationSessionStart>, String> {
    let prep = {
        let mut pins = state
            .pin_manager
            .lock()
            .map_err(|_| "pin manager lock poisoned".to_string())?;
        let Some(pin) = pins.get_mut(pin_id) else {
            return Ok(None);
        };
        if pin.annotating {
            pin.cancel_annotation();
            return Ok(None);
        }
        let was_collapsed = pin.collapsed;
        let (bounds, rendered) = pin.begin_annotation().map_err(|e| e.to_string())?;
        pins.clear_other_annotating(Some(pin_id));
        (bounds, rendered, was_collapsed)
    };

    let (bounds, pin_image, was_collapsed) = prep;
    let (session, edit_bounds) =
        build_pin_annotation_session(state.capture_backend(), bounds, &pin_image);
    Ok(Some(PinAnnotationSessionStart {
        pin_id,
        bounds: edit_bounds,
        was_collapsed,
        session,
    }))
}

/// Commits an annotation document onto `pin_id` inside `HostState`, updating its canonical RGBA
/// pixels and returning `(bounds, updated_image)` for native window redraw and Copy/Save.
pub fn commit_pin_annotation_in_state(
    state: &HostState,
    pin_id: PinId,
    doc: &AnnotationDoc,
    selection: RectI32,
    style_scale: f32,
) -> Result<Option<(RectI32, RgbaBuffer)>, String> {
    let mut pins = state
        .pin_manager
        .lock()
        .map_err(|_| "pin manager lock poisoned".to_string())?;
    let Some(pin) = pins.get_mut(pin_id) else {
        return Ok(None);
    };
    let updated = pin
        .commit_annotation_doc(doc, selection, style_scale)
        .map_err(|e| e.to_string())?;
    Ok(Some((pin.bounds, updated)))
}

/// Clears annotation edit state for `pin_id` without altering its pixels.
pub fn cancel_pin_annotation_in_state(state: &HostState, pin_id: PinId) {
    if let Ok(mut pins) = state.pin_manager.lock()
        && let Some(pin) = pins.get_mut(pin_id)
    {
        pin.cancel_annotation();
    }
}

/// Builds a `CaptureSession` suitable for annotating `pin_image` at `pin_bounds`.
///
/// Uses a live desktop capture backdrop when available and covering `pin_bounds`, compositing
/// `pin_image` sharply onto `pin_bounds`; otherwise falls back to a self-contained single-display
/// backdrop padded cleanly around `pin_bounds` so pin annotation works even without OS capture access.
pub fn build_pin_annotation_session(
    backend: &dyn CaptureBackend,
    pin_bounds: RectI32,
    pin_image: &RgbaBuffer,
) -> (CaptureSession, RectI32) {
    let safe_bounds = RectI32::new(
        pin_bounds.x,
        pin_bounds.y,
        pin_bounds.width.max(32),
        pin_bounds.height.max(32),
    );

    if let Ok(mut session) = backend.capture_all_displays(&[], false) {
        let vb = session.virtual_bounds();
        if safe_bounds.x >= vb.x
            && safe_bounds.y >= vb.y
            && safe_bounds.right() <= vb.right()
            && safe_bounds.bottom() <= vb.bottom()
        {
            for frame in session.frames_mut() {
                composite_pin_into_frame(frame, safe_bounds, pin_image);
            }
            return (session, safe_bounds);
        }
    }

    // Fallback: build a self-contained backdrop display enclosing `safe_bounds` with margin for the toolbar.
    let pad = 180;
    let display_bounds = backend
        .list_displays()
        .ok()
        .and_then(|displays| {
            let cx = safe_bounds.x + safe_bounds.width / 2;
            let cy = safe_bounds.y + safe_bounds.height / 2;
            displays
                .iter()
                .find(|d| {
                    cx >= d.bounds.x
                        && cy >= d.bounds.y
                        && cx < d.bounds.right()
                        && cy < d.bounds.bottom()
                })
                .or_else(|| displays.first())
                .map(|d| d.bounds)
        })
        .filter(|b| {
            safe_bounds.x >= b.x
                && safe_bounds.y >= b.y
                && safe_bounds.right() <= b.right()
                && safe_bounds.bottom() <= b.bottom()
        })
        .unwrap_or_else(|| {
            RectI32::new(
                safe_bounds.x - pad,
                safe_bounds.y - pad,
                (safe_bounds.width + pad * 2).max(640),
                (safe_bounds.height + pad * 2).max(400),
            )
        });

    let buf = RgbaBuffer::new_solid(
        display_bounds.width.max(1) as u32,
        display_bounds.height.max(1) as u32,
        [0x1C, 0x1F, 0x24, 0xFF],
    )
    .expect("fallback pin annotation backdrop allocation");

    let mut frame = DisplayFrame {
        display: DisplayInfo {
            id: 1,
            name: "PinAnnotation".to_string(),
            bounds: display_bounds,
            scale_factor: 1.0,
            is_primary: true,
        },
        buffer: buf,
    };
    composite_pin_into_frame(&mut frame, safe_bounds, pin_image);
    (CaptureSession::new(vec![frame], Vec::new()), safe_bounds)
}

fn composite_pin_into_frame(frame: &mut DisplayFrame, target: RectI32, overlay: &RgbaBuffer) {
    let fb = frame.display.bounds;
    let x0 = target.x.max(fb.x);
    let y0 = target.y.max(fb.y);
    let x1 = target.right().min(fb.right());
    let y1 = target.bottom().min(fb.bottom());
    if x1 <= x0 || y1 <= y0 || overlay.width() == 0 || overlay.height() == 0 {
        return;
    }

    let sx = frame.effective_scale_x();
    let sy = frame.effective_scale_y();
    let dst_w = frame.buffer.width();
    let dst_h = frame.buffer.height();
    let px_x0 = (((f64::from(x0 - fb.x)) * sx).floor() as i64).clamp(0, i64::from(dst_w)) as u32;
    let px_y0 = (((f64::from(y0 - fb.y)) * sy).floor() as i64).clamp(0, i64::from(dst_h)) as u32;
    let px_x1 = (((f64::from(x1 - fb.x)) * sx).ceil() as i64).clamp(0, i64::from(dst_w)) as u32;
    let px_y1 = (((f64::from(y1 - fb.y)) * sy).ceil() as i64).clamp(0, i64::from(dst_h)) as u32;

    let src_w = overlay.width();
    let src_h = overlay.height();
    let src_pixels = overlay.pixels();
    let dst_pixels = frame.buffer.pixels_mut();
    let target_w = f64::from(target.width.max(1));
    let target_h = f64::from(target.height.max(1));

    for dy in px_y0..px_y1 {
        let logical_y = f64::from(fb.y) + (f64::from(dy) / sy);
        let rel_y = ((logical_y - f64::from(target.y)) / target_h).clamp(0.0, 0.999_999);
        let src_y = ((rel_y * f64::from(src_h)).floor() as u32).min(src_h - 1);
        let dst_row = (dy as usize) * (dst_w as usize) * 4;
        let src_row = (src_y as usize) * (src_w as usize) * 4;

        for dx in px_x0..px_x1 {
            let logical_x = f64::from(fb.x) + (f64::from(dx) / sx);
            let rel_x = ((logical_x - f64::from(target.x)) / target_w).clamp(0.0, 0.999_999);
            let src_x = ((rel_x * f64::from(src_w)).floor() as u32).min(src_w - 1);
            let s_off = src_row + (src_x as usize) * 4;
            let d_off = dst_row + (dx as usize) * 4;
            dst_pixels[d_off..d_off + 4].copy_from_slice(&src_pixels[s_off..s_off + 4]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pinex_capture::mock::MockCaptureBackend;
    use pinex_core::config::DataDirResolution;
    use pinex_core::geometry::PointI32;
    use pinex_native_ui::{
        CaptureController, ControllerOutcome, KeyCode, Modifiers, MouseButton,
    };

    use crate::state::HostAppConfig;

    fn test_host_state() -> (tempfile::TempDir, HostState) {
        let dir = tempfile::tempdir().expect("tempdir");
        let res = DataDirResolution {
            path: dir.path().to_path_buf(),
            portable_mode: false,
            from_env: true,
        };
        let state = HostState::new(
            res,
            HostAppConfig::default(),
            Box::new(MockCaptureBackend::new_4k()),
        );
        (dir, state)
    }

    #[test]
    fn toggle_annotate_flow_enters_edit_commits_stroke_and_updates_pin_pixels() {
        let (_dir, state) = test_host_state();
        let bounds = RectI32::new(200, 160, 160, 120);
        let original = RgbaBuffer::new_solid(160, 120, [240, 240, 240, 255]).expect("solid pin");

        let pin_id = {
            let mut pins = state.pin_manager.lock().expect("pin lock");
            pins.create_pin(bounds, original.clone(), 1.0)
        };

        // 1. Entering ToggleAnnotate starts a real pin annotation session with pin pixels composited at `bounds`.
        let start = begin_pin_annotation_in_state(&state, pin_id)
            .expect("begin pin annotation")
            .expect("should enter annotation mode");
        assert_eq!(start.pin_id, pin_id);
        assert_eq!(start.bounds, bounds);
        assert!(
            state
                .pin_manager
                .lock()
                .unwrap()
                .get(pin_id)
                .unwrap()
                .annotating
        );

        let cropped_preview = start
            .session
            .crop_virtual_rect(&bounds)
            .expect("pin area must exist in annotation session");
        assert_eq!(
            cropped_preview.get_pixel(10, 10),
            Some([240, 240, 240, 255])
        );

        // 2. Drive the native CaptureController in pin edit mode: draw a stroke and commit with Copy.
        let mut controller = CaptureController::new(start.session.virtual_bounds());
        controller.begin_pin_annotation(pin_id, start.bounds, UiLocale::En);
        let _ = controller.on_mouse_down(
            PointI32::new(bounds.x + 20, bounds.y + 60),
            MouseButton::Left,
            Modifiers::default(),
        );
        let _ = controller.on_mouse_move(PointI32::new(bounds.x + 80, bounds.y + 60));
        let _ = controller.on_mouse_move(PointI32::new(bounds.x + 140, bounds.y + 60));
        let _ = controller.on_mouse_up(
            PointI32::new(bounds.x + 140, bounds.y + 60),
            MouseButton::Left,
        );
        assert_eq!(
            controller.on_key_down(KeyCode::Enter, Modifiers::default()),
            ControllerOutcome::Committed(CaptureCommitAction::Copy)
        );

        // 3. Commit the strokes back onto HostState's pin and compare pixels against original.
        let (updated_bounds, updated_img) = commit_pin_annotation_in_state(
            &state,
            pin_id,
            controller.doc(),
            start.bounds,
            controller.ui_scale(),
        )
        .expect("commit pin annotation")
        .expect("pin must exist");
        assert_eq!(updated_bounds, bounds);
        assert_ne!(updated_img.pixels(), original.pixels());
        assert!(
            !state
                .pin_manager
                .lock()
                .unwrap()
                .get(pin_id)
                .unwrap()
                .annotating
        );

        // Stroke pixel at center (80, 60) changed to red; untouched corner (4, 4) remained light gray.
        let stroke_px = updated_img.get_pixel(80, 60).expect("center pixel");
        assert!(
            stroke_px[0] > 180 && stroke_px[1] < 100 && stroke_px[2] < 100,
            "expected red stroke pixel at (80, 60), got {:?}",
            stroke_px
        );
        assert_eq!(updated_img.get_pixel(4, 4), Some([240, 240, 240, 255]));

        // Pin's baked image (used by Copy / Save / OCR context actions) matches `updated_img` byte-for-byte.
        let baked_for_copy = state
            .pin_manager
            .lock()
            .unwrap()
            .get_mut(pin_id)
            .unwrap()
            .render_baked_rgba()
            .expect("render baked for copy");
        assert_eq!(baked_for_copy.pixels(), updated_img.pixels());

        // 4. Toggling ToggleAnnotate twice enters then cleanly exits without altering pixels.
        let second = begin_pin_annotation_in_state(&state, pin_id)
            .expect("re-enter")
            .expect("should re-enter");
        assert_eq!(second.pin_id, pin_id);
        let toggled_off = begin_pin_annotation_in_state(&state, pin_id).expect("toggle off");
        assert!(toggled_off.is_none());
        assert!(
            !state
                .pin_manager
                .lock()
                .unwrap()
                .get(pin_id)
                .unwrap()
                .annotating
        );
    }
}
