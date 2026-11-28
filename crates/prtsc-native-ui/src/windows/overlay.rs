//! Native Win32 zero-WebView full-screen capture overlay (`OverlayHwnd`).
//!
//! Uses `WS_POPUP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW`, DIB 32-bit compositing,
//! Fluent 02-fluent-win11 toolbar rendering, and a native Win32 child `EDIT`
//! control for full CJK IME text input.

#![cfg(target_os = "windows")]

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::OnceLock;

use prtsc_canvas::render::render_annotated;
use prtsc_capture::CaptureSession;
use prtsc_core::geometry::{PointI32, RectI32};
use prtsc_core::image_buf::RgbaBuffer;
use tracing::debug;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CreateSolidBrush, DIB_RGB_COLORS,
    DeleteObject, EndPaint, FillRect, FrameRect, HBRUSH, HDC, HGDIOBJ, InvalidateRect,
    PAINTSTRUCT, SetDIBitsToDevice,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN,
    VK_ESCAPE, VK_LEFT, VK_MENU, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW,
    GetWindowTextW, IDC_CROSS, LoadCursorW, RegisterClassExW, SW_HIDE, SW_SHOW, SWP_NOACTIVATE,
    SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, ShowWindow, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_PAINT, WM_RBUTTONDOWN, WNDCLASSEXW, WS_BORDER, WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use crate::events::{CaptureCommitAction, NativeUiCallback, NativeUiEvent};
use crate::state::{CaptureController, ControllerOutcome, KeyCode, Modifiers, MouseButton};
use crate::toolbar::{HudPalette, UiLocale, UiPlatform, UiTheme};

const OVERLAY_CLASS_NAME: PCWSTR = w!("PrtscToolsOverlayHwnd");
static OVERLAY_CLASS_REGISTERED: OnceLock<bool> = OnceLock::new();

struct OverlayWindowState {
    controller: CaptureController,
    session: Option<CaptureSession>,
    backdrop_bgra: Vec<u8>,
    backdrop_w: u32,
    backdrop_h: u32,
    palette: HudPalette,
    edit_hwnd: Option<HWND>,
    callback: Option<NativeUiCallback>,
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
        ensure_overlay_class_registered()?;

        let bounds = session.virtual_bounds();
        let (backdrop_bgra, backdrop_w, backdrop_h) = build_bgra_backdrop(&session);

        let mut controller = CaptureController::new(bounds);
        let candidates = session.snap_candidates().to_vec();
        controller.begin_session(bounds, candidates, window_snap, element_snap, locale);

        let state = Box::new(OverlayWindowState {
            controller,
            session: Some(session),
            backdrop_bgra,
            backdrop_w,
            backdrop_h,
            palette: HudPalette::for_platform(UiPlatform::Windows, theme),
            edit_hwnd: None,
            callback,
        });
        let state_ptr = Box::into_raw(state);

        let hinstance = unsafe { GetModuleHandleW(None) }
            .map_err(|e| format!("GetModuleHandleW failed: {e}"))?;

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                OVERLAY_CLASS_NAME,
                w!("prtsc-tools capture overlay"),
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
                    drop(Box::from_raw(state_ptr));
                }
                return Err(format!("CreateWindowExW failed: {err}"));
            }
        };

        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            // Apply optional Windows 11 DWM Acrylic transient backdrop for floating chrome.
            let backdrop = DWMSBT_TRANSIENTWINDOW;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&backdrop as *const _).cast::<c_void>(),
                size_of::<i32>() as u32,
            );
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetFocus(Some(hwnd));
        }

        debug!(?hwnd, ?bounds, "opened Win32 OverlayHwnd");
        Ok(Self { hwnd, state_ptr })
    }

    /// Returns the raw Win32 `HWND`.
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Cancels and destroys the overlay window, immediately releasing the `CaptureSession`.
    pub fn close(&mut self) {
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
        lpfnWndProc: Some(overlay_wnd_proc),
        hInstance: hinstance.into(),
        hCursor: cursor,
        lpszClassName: OVERLAY_CLASS_NAME,
        ..Default::default()
    };
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        return Err("RegisterClassExW(PrtscToolsOverlayHwnd) failed".to_string());
    }
    let _ = OVERLAY_CLASS_REGISTERED.set(true);
    Ok(())
}

fn build_bgra_backdrop(session: &CaptureSession) -> (Vec<u8>, u32, u32) {
    let Some(frame) = session.primary_frame() else {
        return (Vec::new(), 0, 0);
    };
    let mut bgra = frame.buffer.pixels().to_vec();
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    (bgra, frame.buffer.width(), frame.buffer.height())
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
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            paint_overlay(hdc, state);
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let pt = lparam_to_virtual_point(lparam, state.controller.virtual_bounds());
            if let ControllerOutcome::NeedsRedraw = state.controller.on_mouse_move(pt) {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            unsafe {
                let _ = SetCapture(hwnd);
            }
            let pt = lparam_to_virtual_point(lparam, state.controller.virtual_bounds());
            let outcome = state
                .controller
                .on_mouse_down(pt, MouseButton::Left, read_modifiers());
            handle_overlay_outcome(hwnd, state, outcome);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            unsafe {
                let _ = ReleaseCapture();
            }
            let pt = lparam_to_virtual_point(lparam, state.controller.virtual_bounds());
            let outcome = state.controller.on_mouse_up(pt, MouseButton::Left);
            handle_overlay_outcome(hwnd, state, outcome);
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            let pt = lparam_to_virtual_point(lparam, state.controller.virtual_bounds());
            let outcome = state
                .controller
                .on_mouse_down(pt, MouseButton::Right, read_modifiers());
            handle_overlay_outcome(hwnd, state, outcome);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if let Some(key) = vk_to_key_code(wparam.0 as u16) {
                let outcome = state.controller.on_key_down(key, read_modifiers());
                handle_overlay_outcome(hwnd, state, outcome);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            state.session = None;
            state.backdrop_bgra.clear();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn handle_overlay_outcome(
    hwnd: HWND,
    state: &mut OverlayWindowState,
    outcome: ControllerOutcome,
) {
    match outcome {
        ControllerOutcome::None => {}
        ControllerOutcome::NeedsRedraw => unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        },
        ControllerOutcome::BeginTextInput { anchor } => {
            open_inline_edit_control(hwnd, state, anchor);
        }
        ControllerOutcome::CommitTextInput => {
            if let Some(edit) = state.edit_hwnd.take() {
                let mut buf = [0_u16; 1024];
                let len = unsafe { GetWindowTextW(edit, &mut buf) };
                let text = if len > 0 {
                    String::from_utf16_lossy(&buf[..len as usize])
                } else {
                    String::new()
                };
                unsafe {
                    let _ = DestroyWindow(edit);
                    let _ = SetFocus(Some(hwnd));
                }
                state.controller.commit_text_edit(text);
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
        }
        ControllerOutcome::CancelTextInput => {
            if let Some(edit) = state.edit_hwnd.take() {
                unsafe {
                    let _ = DestroyWindow(edit);
                    let _ = SetFocus(Some(hwnd));
                }
            }
            state.controller.cancel_text_edit();
        }
        ControllerOutcome::CopyHexColor { hex, point } => {
            if let Some(cb) = &state.callback {
                cb(NativeUiEvent::CaptureHexColorCopied { hex, point });
            }
        }
        ControllerOutcome::Committed(action) => {
            emit_committed_event(state, action);
            state.session = None;
            state.backdrop_bgra.clear();
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
        ControllerOutcome::Cancelled => {
            state.session = None;
            state.backdrop_bgra.clear();
            if let Some(cb) = &state.callback {
                cb(NativeUiEvent::CaptureCancelled);
            }
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
}

fn open_inline_edit_control(
    parent: HWND,
    state: &mut OverlayWindowState,
    anchor: PointI32,
) {
    if let Some(prev) = state.edit_hwnd.take() {
        unsafe {
            let _ = DestroyWindow(prev);
        }
    }
    let bounds = state.controller.virtual_bounds();
    let x = anchor.x - bounds.x;
    let y = anchor.y - bounds.y;
    let Ok(edit) = (unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | WS_BORDER.0),
            x,
            y,
            240,
            28,
            Some(parent),
            None,
            None,
            None,
        )
    }) else {
        return;
    };
    unsafe {
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            edit,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const _).cast::<c_void>(),
            size_of::<i32>() as u32,
        );
        let _ = SetWindowPos(edit, None, x, y, 240, 28, SWP_NOZORDER | SWP_NOACTIVATE);
        let _ = SetFocus(Some(edit));
    }
    state.edit_hwnd = Some(edit);
}

fn emit_committed_event(state: &mut OverlayWindowState, action: CaptureCommitAction) {
    let Some(cb) = &state.callback else {
        return;
    };
    let Some(region) = state.controller.selection() else {
        return;
    };
    match action {
        CaptureCommitAction::ScrollCapture => {
            cb(NativeUiEvent::ScrollCaptureRequested { region });
            return;
        }
        CaptureCommitAction::Record => {
            cb(NativeUiEvent::RecordRequested { region });
            return;
        }
        _ => {}
    }

    let Some(session) = state.session.as_ref() else {
        return;
    };
    let Ok(cropped) = session.crop_virtual_rect(&region) else {
        return;
    };
    let scale = session
        .primary_frame()
        .map_or(1.0_f32, |f| f.effective_scale_x() as f32);
    let baked: RgbaBuffer = if state.controller.doc().is_empty() {
        cropped
    } else {
        render_annotated(&cropped, state.controller.doc(), scale).unwrap_or(cropped)
    };

    if matches!(action, CaptureCommitAction::Ocr) {
        cb(NativeUiEvent::OcrRequested {
            region,
            image: baked,
        });
    } else {
        cb(NativeUiEvent::CaptureCommitted {
            action,
            region,
            image: baked,
        });
    }
}

fn paint_overlay(hdc: HDC, state: &OverlayWindowState) {
    if !state.backdrop_bgra.is_empty() && state.backdrop_w > 0 && state.backdrop_h > 0 {
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: state.backdrop_w as i32,
            biHeight: -(state.backdrop_h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        unsafe {
            let _ = SetDIBitsToDevice(
                hdc,
                0,
                0,
                state.backdrop_w,
                state.backdrop_h,
                0,
                0,
                0,
                state.backdrop_h,
                state.backdrop_bgra.as_ptr().cast::<c_void>(),
                &bmi,
                DIB_RGB_COLORS,
            );
        }
    }

    let vb = state.controller.virtual_bounds();
    let accent = state.palette.selection_border;
    let accent_color = COLORREF(
        u32::from(accent.r) | (u32::from(accent.g) << 8) | (u32::from(accent.b) << 16),
    );
    let accent_brush = unsafe { CreateSolidBrush(accent_color) };

    if let Some(sel) = state.controller.selection() {
        let r = RECT {
            left: sel.x - vb.x,
            top: sel.y - vb.y,
            right: sel.x - vb.x + sel.width,
            bottom: sel.y - vb.y + sel.height,
        };
        unsafe {
            let _ = FrameRect(hdc, &r, accent_brush);
        }
    } else if let Some(snap) = state.controller.hover_snap() {
        let r = RECT {
            left: snap.bounds.x - vb.x,
            top: snap.bounds.y - vb.y,
            right: snap.bounds.x - vb.x + snap.bounds.width,
            bottom: snap.bounds.y - vb.y + snap.bounds.height,
        };
        unsafe {
            let _ = FrameRect(hdc, &r, accent_brush);
        }
    }

    if let Some(layout) = state.controller.toolbar_layout() {
        let surf = state.palette.surface;
        let surf_color = COLORREF(
            u32::from(surf.r) | (u32::from(surf.g) << 8) | (u32::from(surf.b) << 16),
        );
        let surf_brush: HBRUSH = unsafe { CreateSolidBrush(surf_color) };
        let bar_rect = RECT {
            left: layout.main_bar.x - vb.x,
            top: layout.main_bar.y - vb.y,
            right: layout.main_bar.x - vb.x + layout.main_bar.width,
            bottom: layout.main_bar.y - vb.y + layout.main_bar.height,
        };
        unsafe {
            let _ = FillRect(hdc, &bar_rect, surf_brush);
            let _ = FrameRect(hdc, &bar_rect, accent_brush);
            let _ = DeleteObject(HGDIOBJ(surf_brush.0));
        }
    }

    unsafe {
        let _ = DeleteObject(HGDIOBJ(accent_brush.0));
    }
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
    if (b'A'..=b'Z').contains(&(vk as u8)) || (b'0'..=b'9').contains(&(vk as u8)) {
        return Some(KeyCode::Char((vk as u8 as char).to_ascii_lowercase()));
    }
    None
}
