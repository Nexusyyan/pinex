//! Native Win32 zero-WebView PixPin-grade full-screen capture overlay (`OverlayHwnd`).
//!
//! Uses `WS_POPUP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW`, double-buffered anti-aliased
//! `tiny-skia` + ClearType rendering, instant `VisualSnapIndex` + non-blocking background
//! Windows UI Automation (`IUIAutomation`) snapping, 120Hz `WM_TIMER` morphing animation,
//! taskbar-safe `MONITORINFO.rcWork` toolbar clamping, and a native Win32 child `EDIT`
//! control for full CJK IME text annotation input.

#![cfg(target_os = "windows")]

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;

use pinex_canvas::doc::{AnnotationTool, ColorRgba};
use pinex_canvas::render::render_annotated_with_scales;
use pinex_capture::{CaptureSession, SnapCandidate, VisualSnapIndex};
use pinex_core::geometry::{PointI32, RectI32, ResizeHandle};
use pinex_core::image_buf::RgbaBuffer;
use tracing::debug;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush,
    DEFAULT_CHARSET, DEFAULT_PITCH, DeleteObject, EndPaint, FF_SWISS, FW_MEDIUM, HDC, HGDIOBJ,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, SetBkColor, SetTextColor,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN,
    VK_ESCAPE, VK_LEFT, VK_MENU, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CS_DBLCLKS, CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow,
    ES_AUTOHSCROLL, GWLP_USERDATA, GWLP_WNDPROC, GetCursorPos, GetForegroundWindow, GetParent,
    GetWindowLongPtrW, GetWindowTextW, GetWindowThreadProcessId, HCURSOR, HWND_TOPMOST, IDC_ARROW,
    IDC_CROSS, IDC_HAND, IDC_IBEAM, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE,
    IDC_SIZEWE, LoadCursorW, MSG, PM_NOREMOVE, PeekMessageW, PostMessageW, RegisterClassExW,
    SW_HIDE, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SendMessageW, SetCursor,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, WA_INACTIVE,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_APP, WM_CAPTURECHANGED, WM_CHAR,
    WM_CTLCOLOREDIT, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SETCURSOR, WM_SETFONT, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSEXW, WNDPROC,
    WS_BORDER, WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use crate::events::{CaptureCommitAction, NativeUiCallback, NativeUiEvent};
use crate::pin_manager::PinId;
use crate::state::{
    CaptureController, CapturePhase, ControllerOutcome, KeyCode, Modifiers, MouseButton,
    OverlayPickMode, hit_test_resize_handle_scaled,
};
use crate::toolbar::{HudPalette, UiLocale, UiPlatform, UiTheme};
use crate::windows::overlay_hud::{
    OverlayWindowState, build_virtual_backdrops_bgra, present_overlay_incremental,
    present_overlay_wm_paint,
};

const OVERLAY_CLASS_NAME: PCWSTR = w!("PinexToolsOverlayHwnd");
const WM_APP_COMMIT_TEXT: u32 = WM_APP + 1;
const WM_APP_CANCEL_TEXT: u32 = WM_APP + 2;
const WM_APP_UIA_READY: u32 = WM_APP + 3;
static OVERLAY_CLASS_REGISTERED: OnceLock<bool> = OnceLock::new();

pub(crate) struct UiaQueryReq {
    pub generation: u64,
    pub window_handle: u64,
    pub owner_pid: i32,
    pub pt: PointI32,
    pub bounds: RectI32,
    pub app_name: String,
    pub z_order: i32,
}

pub(crate) struct UiaQueryResp {
    pub generation: u64,
    pub owner_pid: i32,
    pub elements: Vec<SnapCandidate>,
}

struct UiaMailbox {
    pending: Option<UiaQueryReq>,
    latest_result: Option<UiaQueryResp>,
    shutdown: bool,
}

/// Non-blocking 1-slot latest-wins background Windows UI Automation hit-test worker.
///
/// Posts `WM_APP_UIA_READY` straight to the overlay HWND upon completion for 0ms wakeup latency
/// instead of polling on a 15.6ms Win32 timer.
pub(crate) struct AsyncUiaWorker {
    shared: Arc<(Mutex<UiaMailbox>, Condvar)>,
    notify_hwnd: Arc<AtomicUsize>,
}

impl AsyncUiaWorker {
    fn spawn() -> Self {
        let shared = Arc::new((
            Mutex::new(UiaMailbox {
                pending: None,
                latest_result: None,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let notify_hwnd = Arc::new(AtomicUsize::new(0));
        let worker_shared = Arc::clone(&shared);
        let worker_hwnd = Arc::clone(&notify_hwnd);
        let _ = thread::Builder::new()
            .name("pinex-uia-snap".to_string())
            .spawn(move || {
                // Initialize COM MTA + IUIAutomation once for the lifetime of this overlay session.
                let uia_session = pinex_capture::windows::UiaSnapSession::new();
                let (lock, cvar) = &*worker_shared;
                loop {
                    let req = {
                        let Ok(mut guard) = lock.lock() else {
                            break;
                        };
                        while !guard.shutdown && guard.pending.is_none() {
                            guard = match cvar.wait(guard) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        if guard.shutdown {
                            break;
                        }
                        guard.pending.take()
                    };
                    let Some(req) = req else {
                        continue;
                    };
                    let rects = uia_session
                        .as_ref()
                        .map(|sess| {
                            sess.hit_test_window_hierarchy(
                                req.window_handle,
                                req.owner_pid,
                                req.pt,
                                req.bounds,
                            )
                        })
                        .unwrap_or_default();
                    let elements = rects
                        .into_iter()
                        .map(|(bounds, title)| SnapCandidate {
                            bounds,
                            title,
                            app_name: req.app_name.clone(),
                            z_order: req.z_order,
                            is_element: true,
                            owner_pid: req.owner_pid,
                            window_handle: 0,
                        })
                        .collect();
                    let should_notify = if let Ok(mut guard) = lock.lock() {
                        if guard.shutdown {
                            break;
                        }
                        guard.latest_result = Some(UiaQueryResp {
                            generation: req.generation,
                            owner_pid: req.owner_pid,
                            elements,
                        });
                        true
                    } else {
                        false
                    };
                    if should_notify {
                        let raw_hwnd = worker_hwnd.load(Ordering::Acquire);
                        if raw_hwnd != 0 {
                            unsafe {
                                let _ = PostMessageW(
                                    Some(HWND(raw_hwnd as *mut c_void)),
                                    WM_APP_UIA_READY,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                }
            });
        Self {
            shared,
            notify_hwnd,
        }
    }

    fn set_notify_hwnd(&self, hwnd: HWND) {
        self.notify_hwnd.store(hwnd.0 as usize, Ordering::Release);
    }

    fn submit(&self, req: UiaQueryReq) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut guard) = lock.lock()
            && !guard.shutdown
        {
            guard.pending = Some(req);
            cvar.notify_one();
        }
    }

    fn take_latest(&self) -> Option<UiaQueryResp> {
        let (lock, _) = &*self.shared;
        lock.lock().ok().and_then(|mut g| g.latest_result.take())
    }

    fn shutdown(&self) {
        self.notify_hwnd.store(0, Ordering::Release);
        let (lock, cvar) = &*self.shared;
        if let Ok(mut guard) = lock.lock() {
            guard.shutdown = true;
            guard.pending = None;
            guard.latest_result = None;
            cvar.notify_all();
        }
    }
}

/// Native Win32 capture overlay HWND (zero WebView).
pub struct OverlayHwnd {
    hwnd: HWND,
    state_ptr: *mut OverlayWindowState,
}

impl OverlayHwnd {
    /// Creates and shows a borderless topmost Win32 capture overlay covering `session.virtual_bounds()`.
    pub fn open(
        session: CaptureSession,
        window_snap: bool,
        element_snap: bool,
        theme: UiTheme,
        locale: UiLocale,
        callback: Option<NativeUiCallback>,
    ) -> Result<Self, String> {
        Self::open_with_mode(
            session,
            window_snap,
            element_snap,
            theme,
            locale,
            false,
            callback,
        )
    }

    /// Creates and shows the Win32 capture overlay, optionally in scroll-region-picker mode.
    #[allow(clippy::too_many_arguments)]
    pub fn open_with_mode(
        session: CaptureSession,
        window_snap: bool,
        element_snap: bool,
        theme: UiTheme,
        locale: UiLocale,
        scroll_pick_mode: bool,
        callback: Option<NativeUiCallback>,
    ) -> Result<Self, String> {
        let pick_mode = if scroll_pick_mode {
            OverlayPickMode::ScrollCapture
        } else {
            OverlayPickMode::Capture
        };
        Self::open_with_pick_mode(
            session,
            window_snap,
            element_snap,
            theme,
            locale,
            pick_mode,
            callback,
        )
    }

    /// Creates and shows the Win32 capture overlay in an explicit [`OverlayPickMode`].
    #[allow(clippy::too_many_arguments)]
    pub fn open_with_pick_mode(
        session: CaptureSession,
        window_snap: bool,
        element_snap: bool,
        theme: UiTheme,
        locale: UiLocale,
        pick_mode: OverlayPickMode,
        callback: Option<NativeUiCallback>,
    ) -> Result<Self, String> {
        Self::open_internal(
            session,
            window_snap,
            element_snap,
            theme,
            locale,
            pick_mode,
            None,
            callback,
        )
    }

    /// Creates and shows the Win32 native annotation overlay locked onto an existing pin window.
    #[allow(clippy::too_many_arguments)]
    pub fn open_pin_annotation(
        session: CaptureSession,
        pin_id: PinId,
        pin_bounds: RectI32,
        theme: UiTheme,
        locale: UiLocale,
        callback: Option<NativeUiCallback>,
    ) -> Result<Self, String> {
        Self::open_internal(
            session,
            false,
            false,
            theme,
            locale,
            OverlayPickMode::Capture,
            Some((pin_id, pin_bounds)),
            callback,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_internal(
        session: CaptureSession,
        window_snap: bool,
        element_snap: bool,
        theme: UiTheme,
        locale: UiLocale,
        pick_mode: OverlayPickMode,
        pin_edit: Option<(PinId, RectI32)>,
        callback: Option<NativeUiCallback>,
    ) -> Result<Self, String> {
        ensure_overlay_class_registered()?;

        let bounds = session.virtual_bounds();
        let display_bounds: Vec<RectI32> = session
            .frames()
            .iter()
            .map(|f| f.display.bounds)
            .collect();
        let (backdrop_bgra, dimmed_bgra, backdrop_w, backdrop_h) =
            build_virtual_backdrops_bgra(&session);
        let visual_snap = if pin_edit.is_none() && element_snap {
            Some(VisualSnapIndex::from_session(&session))
        } else {
            None
        };

        let mut cursor = POINT::default();
        let initial_pt = if unsafe { GetCursorPos(&mut cursor).is_ok() } {
            PointI32::new(cursor.x, cursor.y)
        } else {
            PointI32::new(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2)
        };
        let scale_ref_pt = pin_edit.map_or(initial_pt, |(_, pb)| {
            PointI32::new(pb.x + pb.width / 2, pb.y + pb.height / 2)
        });
        let initial_ui_scale = session.ui_scale_for_point(scale_ref_pt) as f32;

        let mut controller = CaptureController::new(bounds);
        controller.set_display_bounds(display_bounds);
        controller.set_safe_work_areas(pinex_capture::windows::list_work_areas());
        controller.set_ui_scale(initial_ui_scale);
        if let Some((pin_id, pin_bounds)) = pin_edit {
            controller.begin_pin_annotation(pin_id, pin_bounds, locale);
        } else {
            let candidates = session.snap_candidates().to_vec();
            controller.begin_session(bounds, candidates, window_snap, element_snap, locale);
            controller.set_pick_mode(pick_mode);
        }

        let uia_worker = if pin_edit.is_none() && window_snap && element_snap {
            Some(AsyncUiaWorker::spawn())
        } else {
            None
        };

        let mut state = Box::new(OverlayWindowState {
            controller,
            session: Some(session),
            visual_snap,
            backdrop_bgra,
            dimmed_bgra,
            backdrop_w,
            backdrop_h,
            dib_surface: None,
            font_cache: HashMap::new(),
            prev_clear_rect: None,
            prev_hud_rects: Vec::new(),
            prev_ann_sig: None,
            prev_preview_local: None,
            ann_cache: None,
            last_blitted_pixels: 0,
            theme,
            palette: HudPalette::for_platform(UiPlatform::Windows, theme),
            edit_hwnd: None,
            edit_font: None,
            edit_bg_brush: None,
            callback,
            hovered_action: None,
            hovered_style_index: None,
            last_mouse_pos: Some(initial_pt),
            last_cursor_id: 0,
            cached_cursor: HCURSOR::default(),
            last_uia_owner_pid: 0,
            last_uia_elements: Vec::new(),
            submitted_uia_gen: 0,
            applied_uia_gen: 0,
            uia_worker,
            pending_left_up_outcome: None,
            pending_right_up_outcome: None,
        });

        // Seed initial cursor position so window/visual snapping and loupe illuminate immediately.
        update_hovered_hex_color(&mut state, initial_pt);
        let _ = state.controller.on_mouse_move(initial_pt);
        let (_, init_req) = refresh_visual_and_queue_uia(&mut state, initial_pt);

        let state_ptr = Box::into_raw(state);

        let hinstance = unsafe { GetModuleHandleW(None) }
            .map_err(|e| format!("GetModuleHandleW failed: {e}"))?;

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                OVERLAY_CLASS_NAME,
                w!("pinex capture overlay"),
                WS_POPUP,
                bounds.x,
                bounds.y,
                bounds.width.max(1),
                bounds.height.max(1),
                None,
                None,
                Some(hinstance.into()),
                Some(state_ptr.cast::<c_void>()),
            )
        };

        let hwnd = match hwnd {
            Ok(h) => h,
            Err(err) => {
                unsafe {
                    let mut boxed = Box::from_raw(state_ptr);
                    if let Some(worker) = boxed.uia_worker.take() {
                        worker.shutdown();
                    }
                }
                return Err(format!("CreateWindowExW failed: {err}"));
            }
        };

        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            let st = &mut *state_ptr;
            if let Some(worker) = &st.uia_worker {
                worker.set_notify_hwnd(hwnd);
                if let Some(req) = init_req {
                    worker.submit(req);
                }
            }
            activate_overlay_foreground(hwnd, bounds);
            present_overlay_incremental(hwnd, st);
        }

        debug!(?hwnd, ?bounds, ?pick_mode, "opened Win32 OverlayHwnd");
        Ok(Self { hwnd, state_ptr })
    }

    /// Returns the raw Win32 `HWND`.
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Cancels and destroys the overlay window, immediately releasing all buffers and worker threads.
    pub fn close(&mut self) {
        if !self.state_ptr.is_null() {
            unsafe {
                let state = &mut *self.state_ptr;
                release_overlay_resources(self.hwnd, state);
            }
        }
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND(ptr::null_mut());
        }
        if !self.state_ptr.is_null() {
            unsafe {
                drop(Box::from_raw(self.state_ptr));
            }
            self.state_ptr = ptr::null_mut();
        }
    }
}

impl Drop for OverlayHwnd {
    fn drop(&mut self) {
        self.close();
    }
}

fn ensure_overlay_class_registered() -> Result<(), String> {
    if OVERLAY_CLASS_REGISTERED.get().copied().unwrap_or(false) {
        return Ok(());
    }
    let hinstance = unsafe { GetModuleHandleW(None) }
        .map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
    let cursor = unsafe { LoadCursorW(None, IDC_CROSS) }.unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_DBLCLKS,
        lpfnWndProc: Some(overlay_wnd_proc),
        hInstance: hinstance.into(),
        hCursor: cursor,
        lpszClassName: OVERLAY_CLASS_NAME,
        ..Default::default()
    };
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        return Err("RegisterClassExW(PinexToolsOverlayHwnd) failed".to_string());
    }
    let _ = OVERLAY_CLASS_REGISTERED.set(true);
    Ok(())
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut OverlayWindowState;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let state = unsafe { &mut *ptr };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) as u32;
            if active == WA_INACTIVE && state.edit_hwnd.is_none() {
                let pending = state
                    .pending_left_up_outcome
                    .take()
                    .or_else(|| state.pending_right_up_outcome.take());
                unsafe {
                    let _ = ReleaseCapture();
                }
                if let Some(outcome) = pending {
                    handle_overlay_outcome(hwnd, state, outcome);
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if let Some(outcome) = state
                .pending_left_up_outcome
                .take()
                .or_else(|| state.pending_right_up_outcome.take())
            {
                handle_overlay_outcome(hwnd, state, outcome);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            present_overlay_wm_paint(hdc, ps.rcPaint, state);
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            apply_cursor_for_point(state, state.controller.cursor_pos());
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            if state.pending_left_up_outcome.is_some() || state.pending_right_up_outcome.is_some() {
                return LRESULT(0);
            }
            // Input coalescing for high-polling-rate mice (500-1000 Hz): if a newer WM_MOUSEMOVE
            // is already queued, skip this stale intermediate point and render only the freshest one.
            let mut next_msg = MSG::default();
            if unsafe {
                PeekMessageW(&mut next_msg, Some(hwnd), WM_MOUSEMOVE, WM_MOUSEMOVE, PM_NOREMOVE)
                    .as_bool()
            } {
                return LRESULT(0);
            }
            let pt = lparam_to_virtual_point(lparam, state.controller.virtual_bounds());
            if state.last_mouse_pos == Some(pt) {
                return LRESULT(0);
            }
            state.last_mouse_pos = Some(pt);
            sync_controller_ui_scale(state, pt);
            if matches!(
                state.controller.phase(),
                CapturePhase::HoverSnap | CapturePhase::DragSelecting
            ) {
                update_hovered_hex_color(state, pt);
            }
            let mut outcome = state.controller.on_mouse_move(pt);
            if *state.controller.phase() == CapturePhase::HoverSnap {
                let (snap_updated, req) = refresh_visual_and_queue_uia(state, pt);
                if let (Some(worker), Some(req)) = (&state.uia_worker, req) {
                    worker.submit(req);
                }
                if snap_updated && matches!(outcome, ControllerOutcome::None) {
                    outcome = ControllerOutcome::NeedsRedraw;
                }
            }
            if update_toolbar_hover(state, pt) && matches!(outcome, ControllerOutcome::None) {
                outcome = ControllerOutcome::NeedsRedraw;
            }
            apply_cursor_for_point(state, pt);
            handle_overlay_outcome(hwnd, state, outcome);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as u16) as i16;
            if delta != 0 {
                let step = if delta > 0 { -1 } else { 1 };
                let outcome = state.controller.cycle_snap_level(step);
                handle_overlay_outcome(hwnd, state, outcome);
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            if state.pending_left_up_outcome.is_some() || state.pending_right_up_outcome.is_some() {
                return LRESULT(0);
            }
            let pt = lparam_to_virtual_point(lparam, state.controller.virtual_bounds());
            sync_controller_ui_scale(state, pt);
            if should_double_click_copy(state, pt) {
                let outcome = state.controller.on_key_down(KeyCode::Enter, Modifiers::default());
                if outcome.closes_overlay() {
                    unsafe {
                        let _ = SetCapture(hwnd);
                    }
                    state.pending_left_up_outcome = Some(outcome);
                } else {
                    handle_overlay_outcome(hwnd, state, outcome);
                }
                return LRESULT(0);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if state.pending_left_up_outcome.is_some() || state.pending_right_up_outcome.is_some() {
                return LRESULT(0);
            }
            unsafe {
                if GetForegroundWindow() != hwnd {
                    let _ = SetForegroundWindow(hwnd);
                    let _ = SetFocus(Some(hwnd));
                }
                let _ = SetCapture(hwnd);
            }
            let pt = lparam_to_virtual_point(lparam, state.controller.virtual_bounds());
            state.last_mouse_pos = Some(pt);
            sync_controller_ui_scale(state, pt);
            let outcome = state
                .controller
                .on_mouse_down(pt, MouseButton::Left, read_modifiers());
            let _ = update_toolbar_hover(state, pt);
            if outcome.closes_overlay() {
                // Keep capture until WM_LBUTTONUP so the release event cannot leak to apps below.
                state.pending_left_up_outcome = Some(outcome);
            } else {
                handle_overlay_outcome(hwnd, state, outcome);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let pending = state.pending_left_up_outcome.take();
            unsafe {
                let _ = ReleaseCapture();
            }
            if let Some(outcome) = pending {
                handle_overlay_outcome(hwnd, state, outcome);
                return LRESULT(0);
            }
            let pt = lparam_to_virtual_point(lparam, state.controller.virtual_bounds());
            state.last_mouse_pos = Some(pt);
            sync_controller_ui_scale(state, pt);
            let outcome = state.controller.on_mouse_up(pt, MouseButton::Left);
            sync_controller_ui_scale(state, pt);
            let _ = update_toolbar_hover(state, pt);
            apply_cursor_for_point(state, pt);
            handle_overlay_outcome(hwnd, state, outcome);
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            if state.pending_left_up_outcome.is_some() || state.pending_right_up_outcome.is_some() {
                return LRESULT(0);
            }
            let pt = lparam_to_virtual_point(lparam, state.controller.virtual_bounds());
            state.last_mouse_pos = Some(pt);
            sync_controller_ui_scale(state, pt);
            state.hovered_action = None;
            state.hovered_style_index = None;
            let outcome = state
                .controller
                .on_mouse_down(pt, MouseButton::Right, read_modifiers());
            if outcome.closes_overlay() {
                // Keep capture until WM_RBUTTONUP so neither WM_RBUTTONUP nor WM_CONTEXTMENU leaks.
                unsafe {
                    let _ = SetCapture(hwnd);
                }
                state.pending_right_up_outcome = Some(outcome);
            } else {
                handle_overlay_outcome(hwnd, state, outcome);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let pending = state.pending_right_up_outcome.take();
            unsafe {
                let _ = ReleaseCapture();
            }
            if let Some(outcome) = pending {
                handle_overlay_outcome(hwnd, state, outcome);
            }
            LRESULT(0)
        }
        WM_SYSKEYDOWN => {
            if wparam.0 as u16 == VK_MENU.0 {
                let outcome = state.controller.set_window_only_snap(true);
                handle_overlay_outcome(hwnd, state, outcome);
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SYSKEYUP | WM_KEYUP => {
            if wparam.0 as u16 == VK_MENU.0 {
                let outcome = state.controller.set_window_only_snap(false);
                handle_overlay_outcome(hwnd, state, outcome);
                return LRESULT(0);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if let Some(key) = vk_to_key_code(wparam.0 as u16) {
                let outcome = state.controller.on_key_down(key, read_modifiers());
                handle_overlay_outcome(hwnd, state, outcome);
            }
            LRESULT(0)
        }
        WM_APP_COMMIT_TEXT => {
            handle_overlay_outcome(hwnd, state, ControllerOutcome::CommitTextInput);
            LRESULT(0)
        }
        WM_APP_CANCEL_TEXT => {
            handle_overlay_outcome(hwnd, state, ControllerOutcome::CancelTextInput);
            LRESULT(0)
        }
        WM_APP_UIA_READY => {
            handle_uia_ready(hwnd, state);
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            if let Some(brush) = state.edit_bg_brush {
                let hdc = HDC(wparam.0 as *mut c_void);
                let col = state.controller.tool_style().color;
                let fg = COLORREF(
                    u32::from(col.r) | (u32::from(col.g) << 8) | (u32::from(col.b) << 16),
                );
                let bg = inline_edit_bg_colorref(state.theme, col);
                unsafe {
                    let _ = SetTextColor(hdc, fg);
                    let _ = SetBkColor(hdc, bg);
                }
                return LRESULT(brush.0 as isize);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_DESTROY => {
            release_overlay_resources(hwnd, state);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn handle_uia_ready(hwnd: HWND, state: &mut OverlayWindowState) {
    let Some(resp) = state.uia_worker.as_ref().and_then(AsyncUiaWorker::take_latest) else {
        return;
    };
    state.applied_uia_gen = state.applied_uia_gen.max(resp.generation);
    if *state.controller.phase() == CapturePhase::HoverSnap
        && resp.owner_pid == state.last_uia_owner_pid
    {
        state.last_uia_elements = resp.elements;
        let pt = state.controller.cursor_pos();
        if fuse_and_apply_dynamic_elements(state, pt) {
            present_overlay_incremental(hwnd, state);
        }
    }
}

fn activate_overlay_foreground(hwnd: HWND, bounds: RectI32) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            bounds.x,
            bounds.y,
            bounds.width.max(1),
            bounds.height.max(1),
            SWP_SHOWWINDOW,
        );
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = BringWindowToTop(hwnd);
        if !SetForegroundWindow(hwnd).as_bool() {
            let fg = GetForegroundWindow();
            if !fg.is_invalid() && fg != hwnd {
                let fg_tid = GetWindowThreadProcessId(fg, None);
                let cur_tid = GetCurrentThreadId();
                if fg_tid != 0 && fg_tid != cur_tid {
                    let attached = AttachThreadInput(cur_tid, fg_tid, true).as_bool();
                    let _ = SetForegroundWindow(hwnd);
                    let _ = BringWindowToTop(hwnd);
                    if attached {
                        let _ = AttachThreadInput(cur_tid, fg_tid, false);
                    }
                }
            }
        }
        let _ = SetFocus(Some(hwnd));
    }
}

fn sync_controller_ui_scale(state: &mut OverlayWindowState, pt: PointI32) {
    let Some(session) = state.session.as_ref() else {
        return;
    };
    let scale = if let Some(sel) = state.controller.selection() {
        session.ui_scale_for_rect(&sel) as f32
    } else {
        session.ui_scale_for_point(pt) as f32
    };
    state.controller.set_ui_scale(scale);
}

fn inline_edit_bg_colorref(theme: UiTheme, text_color: ColorRgba) -> COLORREF {
    let luma = (u32::from(text_color.r) * 299
        + u32::from(text_color.g) * 587
        + u32::from(text_color.b) * 114)
        / 1000;
    match theme {
        UiTheme::Dark => {
            if luma < 45 {
                // Dark text on dark theme: lift backdrop so text stays legible while typing.
                COLORREF(0x00F4_F4F4) // BGR for #F4F4F4
            } else {
                COLORREF(0x001C_1614) // BGR for #14161C
            }
        }
        UiTheme::Light => {
            if luma > 210 {
                // White/very light text on light theme: use dark pill backdrop for contrast.
                COLORREF(0x0034_2A26) // BGR for #262A34
            } else {
                COLORREF(0x00FF_FFFF) // BGR for #FFFFFF
            }
        }
    }
}

fn destroy_inline_edit_resources(state: &mut OverlayWindowState) {
    if let Some(edit) = state.edit_hwnd.take() {
        unsafe {
            let _ = DestroyWindow(edit);
        }
    }
    if let Some(font) = state.edit_font.take() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(font.0));
        }
    }
    if let Some(brush) = state.edit_bg_brush.take() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(brush.0));
        }
    }
}

fn release_overlay_resources(_hwnd: HWND, state: &mut OverlayWindowState) {
    if let Some(worker) = state.uia_worker.take() {
        worker.shutdown();
    }
    destroy_inline_edit_resources(state);
    state.release_gdi_resources();
    state.session = None;
    state.visual_snap = None;
    state.last_uia_elements.clear();
    state.last_uia_elements.shrink_to_fit();
    state.backdrop_bgra.clear();
    state.backdrop_bgra.shrink_to_fit();
    state.dimmed_bgra.clear();
    state.dimmed_bgra.shrink_to_fit();
    state.last_mouse_pos = None;
    state.last_cursor_id = 0;
    state.cached_cursor = HCURSOR::default();
    state.pending_left_up_outcome = None;
    state.pending_right_up_outcome = None;
}

fn handle_overlay_outcome(
    hwnd: HWND,
    state: &mut OverlayWindowState,
    outcome: ControllerOutcome,
) {
    match outcome {
        ControllerOutcome::None => {}
        ControllerOutcome::NeedsRedraw => {
            present_overlay_incremental(hwnd, state);
        }
        ControllerOutcome::BeginTextInput { anchor } => {
            open_inline_edit_control(hwnd, state, anchor);
        }
        ControllerOutcome::CommitTextInput => {
            if let Some(edit) = state.edit_hwnd {
                let mut buf = [0_u16; 1024];
                let len = unsafe { GetWindowTextW(edit, &mut buf) };
                let text = if len > 0 {
                    String::from_utf16_lossy(&buf[..len as usize])
                } else {
                    String::new()
                };
                destroy_inline_edit_resources(state);
                unsafe {
                    let _ = SetFocus(Some(hwnd));
                }
                state.controller.commit_text_edit(text);
                present_overlay_incremental(hwnd, state);
            }
        }
        ControllerOutcome::CancelTextInput => {
            destroy_inline_edit_resources(state);
            unsafe {
                let _ = SetFocus(Some(hwnd));
            }
            state.controller.cancel_text_edit();
            present_overlay_incremental(hwnd, state);
        }
        ControllerOutcome::CopyHexColor { hex, point } => {
            if let Some(cb) = state.callback.clone() {
                cb(NativeUiEvent::CaptureHexColorCopied { hex, point });
            }
        }
        ControllerOutcome::Committed(action) => {
            // Prepare payload while buffers are alive, then hide & release BEFORE firing callback
            // so ScrollCaptureRequested / RecordRequested never capture the overlay itself.
            let pending_event = prepare_committed_event(state, action);
            let cb = state.callback.clone();
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            release_overlay_resources(hwnd, state);
            if let (Some(callback), Some(ev)) = (cb, pending_event) {
                callback(ev);
            }
        }
        ControllerOutcome::Cancelled => {
            let cancel_event = if let Some(pin_id) = state.controller.pin_edit_id() {
                NativeUiEvent::PinAnnotationCancelled { pin_id }
            } else {
                NativeUiEvent::CaptureCancelled
            };
            let cb = state.callback.clone();
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            release_overlay_resources(hwnd, state);
            if let Some(callback) = cb {
                callback(cancel_event);
            }
        }
    }
}

unsafe extern "system" fn inline_edit_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let orig_raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    let orig: WNDPROC = if orig_raw != 0 {
        Some(unsafe {
            std::mem::transmute::<
                isize,
                unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
            >(orig_raw)
        })
    } else {
        None
    };

    match msg {
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_RETURN.0 {
                if let Ok(parent) = unsafe { GetParent(hwnd) } {
                    unsafe {
                        let _ = PostMessageW(Some(parent), WM_APP_COMMIT_TEXT, WPARAM(0), LPARAM(0));
                    }
                }
                return LRESULT(0);
            }
            if vk == VK_ESCAPE.0 {
                if let Ok(parent) = unsafe { GetParent(hwnd) } {
                    unsafe {
                        let _ = PostMessageW(Some(parent), WM_APP_CANCEL_TEXT, WPARAM(0), LPARAM(0));
                    }
                }
                return LRESULT(0);
            }
        }
        WM_CHAR => {
            let ch = wparam.0 as u32;
            // Suppress single-line EDIT beep on Enter/Escape.
            if ch == 13 || ch == 27 {
                return LRESULT(0);
            }
        }
        _ => {}
    }

    unsafe { CallWindowProcW(orig, hwnd, msg, wparam, lparam) }
}

fn open_inline_edit_control(
    parent: HWND,
    state: &mut OverlayWindowState,
    anchor: PointI32,
) {
    destroy_inline_edit_resources(state);
    let bounds = state.controller.virtual_bounds();
    let dpi_scale = state
        .session
        .as_ref()
        .map(|s| s.ui_scale_for_point(anchor))
        .unwrap_or_else(|| pinex_capture::windows::dpi_scale_for_point(anchor));
    let font_px = ((f64::from(state.controller.tool_style().font_size).clamp(12.0, 48.0))
        * dpi_scale)
        .round() as i32;
    let edit_w = (260.0 * dpi_scale).round() as i32;
    let edit_h =
        (font_px + (12.0 * dpi_scale).round() as i32).max((30.0 * dpi_scale).round() as i32);
    let x = (anchor.x - bounds.x).clamp(0, (bounds.width - edit_w).max(0));
    let y = (anchor.y - bounds.y).clamp(0, (bounds.height - edit_h).max(0));
    let Ok(edit) = (unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | WS_BORDER.0 | (ES_AUTOHSCROLL as u32)),
            x,
            y,
            edit_w,
            edit_h,
            Some(parent),
            None,
            None,
            None,
        )
    }) else {
        return;
    };
    let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
    let font = unsafe {
        CreateFontW(
            -font_px,
            0,
            0,
            0,
            FW_MEDIUM.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(face.as_ptr()),
        )
    };
    let bg_brush = unsafe {
        CreateSolidBrush(inline_edit_bg_colorref(
            state.theme,
            state.controller.tool_style().color,
        ))
    };
    unsafe {
        let _ = SendMessageW(edit, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        let orig_proc = SetWindowLongPtrW(
            edit,
            GWLP_WNDPROC,
            inline_edit_wnd_proc as *const () as usize as isize,
        );
        SetWindowLongPtrW(edit, GWLP_USERDATA, orig_proc);
        let _ = SetWindowPos(
            edit,
            None,
            x,
            y,
            edit_w,
            edit_h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        let _ = SetFocus(Some(edit));
    }
    state.edit_hwnd = Some(edit);
    state.edit_font = Some(font);
    state.edit_bg_brush = Some(bg_brush);
}

fn prepare_committed_event(
    state: &OverlayWindowState,
    action: CaptureCommitAction,
) -> Option<NativeUiEvent> {
    let region = state.controller.selection()?;
    if let Some(pin_id) = state.controller.pin_edit_id() {
        return Some(NativeUiEvent::PinAnnotationCommitted {
            pin_id,
            action,
            doc: state.controller.doc().clone(),
            selection: region,
            style_scale: state.controller.ui_scale(),
        });
    }
    match action {
        CaptureCommitAction::ScrollCapture => {
            return Some(NativeUiEvent::ScrollCaptureRequested { region });
        }
        CaptureCommitAction::Record => {
            return Some(NativeUiEvent::RecordRequested { region });
        }
        _ => {}
    }

    let session = state.session.as_ref()?;
    let cropped = session.crop_virtual_rect(&region).ok()?;
    let coord_scale = session.effective_scale_for_rect(&region) as f32;
    let style_scale = session.ui_scale_for_rect(&region) as f32;
    let baked: RgbaBuffer = if state.controller.doc().is_empty() {
        cropped
    } else {
        render_annotated_with_scales(&cropped, state.controller.doc(), coord_scale, style_scale)
            .unwrap_or(cropped)
    };

    if matches!(action, CaptureCommitAction::Ocr) {
        Some(NativeUiEvent::OcrRequested {
            region,
            image: baked,
        })
    } else {
        Some(NativeUiEvent::CaptureCommitted {
            action,
            region,
            image: baked,
        })
    }
}

fn fuse_and_apply_dynamic_elements(state: &mut OverlayWindowState, pt: PointI32) -> bool {
    let Some((owner_pid, surface_bounds, app_name, z_order)) = state
        .controller
        .topmost_surface_at(pt)
        .map(|w| (w.owner_pid, w.bounds, w.app_name.clone(), w.z_order))
    else {
        state.last_uia_elements.clear();
        state.last_uia_owner_pid = 0;
        return state.controller.set_dynamic_elements(Vec::new());
    };

    let visual_rects = state
        .visual_snap
        .as_ref()
        .map(|idx| idx.query_at(pt, surface_bounds))
        .unwrap_or_default();

    let uia_slice = if owner_pid > 0 && owner_pid == state.last_uia_owner_pid {
        &state.last_uia_elements[..]
    } else {
        &[]
    };

    let fused = CaptureController::fuse_sub_elements_scaled(
        uia_slice,
        &visual_rects,
        pt,
        &app_name,
        z_order,
        owner_pid,
        state.controller.ui_scale(),
    );
    state.controller.set_dynamic_elements(fused)
}

fn refresh_visual_and_queue_uia(
    state: &mut OverlayWindowState,
    pt: PointI32,
) -> (bool, Option<UiaQueryReq>) {
    if !state.controller.window_snap_enabled()
        || !state.controller.element_snap_enabled()
        || state.controller.is_window_only_snap()
    {
        return (false, None);
    }

    let Some((window_handle, owner_pid, surface_bounds, app_name, z_order)) = state
        .controller
        .topmost_surface_at(pt)
        .map(|w| (w.window_handle, w.owner_pid, w.bounds, w.app_name.clone(), w.z_order))
    else {
        state.last_uia_elements.clear();
        state.last_uia_owner_pid = 0;
        return (state.controller.set_dynamic_elements(Vec::new()), None);
    };

    if owner_pid != state.last_uia_owner_pid {
        state.last_uia_elements.clear();
        state.last_uia_owner_pid = owner_pid;
    }

    let updated = fuse_and_apply_dynamic_elements(state, pt);
    let req = if owner_pid > 0 && window_handle != 0 {
        state.submitted_uia_gen = state.submitted_uia_gen.wrapping_add(1);
        Some(UiaQueryReq {
            generation: state.submitted_uia_gen,
            window_handle,
            owner_pid,
            pt,
            bounds: surface_bounds,
            app_name,
            z_order,
        })
    } else {
        None
    };

    (updated, req)
}

fn update_hovered_hex_color(state: &mut OverlayWindowState, pt: PointI32) {
    let Some(frame) = state.session.as_ref().and_then(|s| s.frame_at_point(pt)) else {
        return;
    };
    let px_x = ((f64::from(pt.x - frame.display.bounds.x) * frame.effective_scale_x()).round()
        as i32)
        .max(0);
    let px_y = ((f64::from(pt.y - frame.display.bounds.y) * frame.effective_scale_y()).round()
        as i32)
        .max(0);
    if let Some([r, g, b, _]) = frame.buffer.get_pixel(px_x as u32, px_y as u32) {
        state
            .controller
            .set_hovered_hex_color(format!("#{r:02X}{g:02X}{b:02X}"));
    }
}

fn update_toolbar_hover(state: &mut OverlayWindowState, pt: PointI32) -> bool {
    let (next_action, next_style) = if let Some(layout) = state.controller.toolbar_layout() {
        let act = layout.hit_test(pt);
        let style_idx = layout
            .style_swatches
            .iter()
            .position(|(r, _)| rect_contains(r, pt));
        (act, style_idx)
    } else {
        (None, None)
    };
    let changed =
        state.hovered_action != next_action || state.hovered_style_index != next_style;
    state.hovered_action = next_action;
    state.hovered_style_index = next_style;
    changed
}

fn should_double_click_copy(state: &OverlayWindowState, pt: PointI32) -> bool {
    if *state.controller.phase() != CapturePhase::Annotating
        || state.controller.active_tool() != AnnotationTool::Select
    {
        return false;
    }
    if let Some(layout) = state.controller.toolbar_layout()
        && (layout.hit_test(pt).is_some() || layout.hit_test_style(pt).is_some())
    {
        return false;
    }
    state
        .controller
        .selection()
        .is_some_and(|sel| rect_contains(&sel, pt))
}

fn apply_cursor_for_point(state: &mut OverlayWindowState, pt: PointI32) {
    let cursor_id = match state.controller.phase() {
        CapturePhase::HoverSnap | CapturePhase::DragSelecting => IDC_CROSS,
        CapturePhase::Annotating => {
            if let Some(layout) = state.controller.toolbar_layout()
                && (layout.hit_test(pt).is_some() || layout.hit_test_style(pt).is_some())
            {
                IDC_HAND
            } else if let Some(sel) = state.controller.selection() {
                if state.controller.pin_edit_id().is_none()
                    && let Some(handle) =
                        hit_test_resize_handle_scaled(sel, pt, state.controller.ui_scale())
                {
                    match handle {
                        ResizeHandle::NorthWest | ResizeHandle::SouthEast => IDC_SIZENWSE,
                        ResizeHandle::NorthEast | ResizeHandle::SouthWest => IDC_SIZENESW,
                        ResizeHandle::North | ResizeHandle::South => IDC_SIZENS,
                        ResizeHandle::West | ResizeHandle::East => IDC_SIZEWE,
                    }
                } else if rect_contains(&sel, pt) {
                    match state.controller.active_tool() {
                        AnnotationTool::Select => {
                            if state.controller.pin_edit_id().is_some() {
                                IDC_ARROW
                            } else {
                                IDC_SIZEALL
                            }
                        }
                        AnnotationTool::Text => IDC_IBEAM,
                        _ => IDC_CROSS,
                    }
                } else {
                    IDC_ARROW
                }
            } else {
                IDC_ARROW
            }
        }
        _ => IDC_ARROW,
    };
    let id_key = cursor_id.0 as usize;
    if (state.last_cursor_id != id_key || state.cached_cursor.is_invalid())
        && let Ok(cur) = unsafe { LoadCursorW(None, cursor_id) }
    {
        state.last_cursor_id = id_key;
        state.cached_cursor = cur;
    }
    if !state.cached_cursor.is_invalid() {
        unsafe {
            let _ = SetCursor(Some(state.cached_cursor));
        }
    }
}

fn rect_contains(r: &RectI32, pt: PointI32) -> bool {
    pt.x >= r.x && pt.y >= r.y && pt.x < r.right() && pt.y < r.bottom()
}

fn lparam_to_virtual_point(lparam: LPARAM, virtual_bounds: RectI32) -> PointI32 {
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    PointI32::new(virtual_bounds.x + x, virtual_bounds.y + y)
}

fn read_modifiers() -> Modifiers {
    let is_down = |vk: u16| -> bool { unsafe { (GetKeyState(i32::from(vk)) as u16 & 0x8000) != 0 } };
    Modifiers {
        shift: is_down(VK_SHIFT.0),
        cmd_or_ctrl: is_down(VK_CONTROL.0),
        alt: is_down(VK_MENU.0),
    }
}

fn vk_to_key_code(vk: u16) -> Option<KeyCode> {
    if vk == VK_ESCAPE.0 {
        return Some(KeyCode::Escape);
    }
    if vk == VK_RETURN.0 {
        return Some(KeyCode::Enter);
    }
    if vk == VK_TAB.0 {
        return Some(KeyCode::Tab);
    }
    if vk == VK_SPACE.0 {
        return Some(KeyCode::Space);
    }
    if vk == VK_BACK.0 {
        return Some(KeyCode::Backspace);
    }
    if vk == VK_DELETE.0 {
        return Some(KeyCode::Delete);
    }
    if vk == VK_UP.0 {
        return Some(KeyCode::ArrowUp);
    }
    if vk == VK_DOWN.0 {
        return Some(KeyCode::ArrowDown);
    }
    if vk == VK_LEFT.0 {
        return Some(KeyCode::ArrowLeft);
    }
    if vk == VK_RIGHT.0 {
        return Some(KeyCode::ArrowRight);
    }
    if (vk as u8).is_ascii_uppercase() || (vk as u8).is_ascii_digit() {
        return Some(KeyCode::Char((vk as u8 as char).to_ascii_lowercase()));
    }
    None
}
