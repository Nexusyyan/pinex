//! Main-thread bridge managing native zero-WebView capture overlays and floating pin windows.

use std::collections::HashMap;
use std::sync::Arc;
use std::thread;

use pinex_capture::CaptureSession;
use pinex_core::geometry::RectI32;
use pinex_core::image_buf::RgbaBuffer;
use pinex_native_ui::{
    CaptureCommitAction, NativeUiCallback, NativeUiEvent, OcrPanelAction, OcrPanelCallback,
    OcrPanelStatus, PinContextAction, PinId, ScrollHudCallback, ScrollHudSnapshot, UiLocale,
    UiTheme,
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
    static MAC_OCR_PANEL: RefCell<Option<pinex_native_ui::macos::PinexOcrPanel>> =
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
    static WIN_OCR_PANEL: RefCell<Option<pinex_native_ui::windows::OcrResultHwnd>> =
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
                    match pinex_native_ui::macos::PinexOverlayPanel::open_with_mode(
                        mtm,
                        session,
                        window_snap,
                        element_snap,
                        theme,
                        locale,
                        scroll_pick_mode,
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
                    match pinex_native_ui::windows::OverlayHwnd::open_with_mode(
                        session,
                        window_snap,
                        element_snap,
                        theme,
                        locale,
                        scroll_pick_mode,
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
            scroll_pick_mode,
            callback,
        );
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
pub fn open_pin_window(
    app: &AppHandle,
    pin_id: PinId,
    bounds: RectI32,
    image: RgbaBuffer,
    opacity: f32,
    locale: UiLocale,
    double_click_closes: bool,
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
                    if let Err(err) = state.copy_image(&image, "capture") {
                        tracing::warn!(error = %err, "failed to copy captured image");
                    }
                }
                CaptureCommitAction::Save => {
                    let copy_also = state
                        .get_config()
                        .map(|c| c.core.capture.copy_on_finish)
                        .unwrap_or(true);
                    if let Err(err) = state.save_image(&image, "capture") {
                        tracing::warn!(error = %err, "failed to save captured image");
                    }
                    if copy_also {
                        let _ = state.copy_image(&image, "capture");
                    }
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
                    let _ = state.copy_text(&hex);
                }
            }
            tray::refresh_tray_status(app);
        }
        NativeUiEvent::CaptureHexColorCopied { hex, .. } => {
            let _ = state.copy_text(&hex);
            close_capture_overlay(app);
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
                    if combined.trim().is_empty() {
                        update_ocr_panel(
                            &app,
                            OcrPanelStatus::Empty {
                                elapsed_ms: resp.elapsed_ms,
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
            let baked = state
                .pin_manager
                .lock()
                .ok()
                .and_then(|mut pins| pins.get_mut(pin_id)?.render_baked_rgba().ok());
            if let Some(img) = baked {
                let _ = state.copy_image(&img, "pin");
            }
        }
        PinContextAction::Save => {
            let baked = state
                .pin_manager
                .lock()
                .ok()
                .and_then(|mut pins| pins.get_mut(pin_id)?.render_baked_rgba().ok());
            if let Some(img) = baked {
                let _ = state.save_image(&img, "pin");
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
            if let Ok(mut pins) = state.pin_manager.lock()
                && let Some(pin) = pins.get_mut(pin_id)
            {
                pin.annotating = !pin.annotating;
                pin.touch();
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
            if let Ok(mut pins) = state.pin_manager.lock() {
                pins.destroy_pin(pin_id);
            }
            close_pin_window(app, pin_id);
        }
        PinContextAction::CloseAll => {
            if let Ok(mut pins) = state.pin_manager.lock() {
                let _ = pins.close_all();
            }
            close_all_pin_windows(app);
        }
    }
}
