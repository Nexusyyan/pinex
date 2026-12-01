//! Native Win32 zero-WebView floating pinned image window (`PinHwnd`).
//!
//! Uses `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED`, toggles
//! `WS_EX_TRANSPARENT` for click-through mode, applies `SetLayeredWindowAttributes`
//! opacity and DWM rounded corners, and presents a native `TrackPopupMenuEx` menu.

#![cfg(target_os = "windows")]

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::OnceLock;

use pinex_core::config::PinScrollAction;
use pinex_core::geometry::{PointI32, RectI32};
use pinex_core::image_buf::RgbaBuffer;
use tracing::debug;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    CreateFontW, CreatePen, CreateSolidBrush, DIB_RGB_COLORS, DEFAULT_CHARSET, DEFAULT_PITCH,
    DeleteObject, DrawTextW, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    EndPaint, FF_SWISS, FW_SEMIBOLD, FillRect, HALFTONE, HGDIOBJ, InvalidateRect, LineTo,
    MoveToEx, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, SelectObject, SetBkMode,
    SetBrushOrgEx, SetStretchBltMode, SetTextColor, StretchDIBits, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_CONTROL, VK_ESCAPE, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CS_DBLCLKS, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, GWL_EXSTYLE, GWLP_USERDATA, GetClientRect, GetCursorPos, GetWindowLongPtrW,
    GetWindowLongW, GetWindowRect, HTCAPTION, IDC_ARROW, LWA_ALPHA, LoadCursorW, MF_SEPARATOR,
    MF_STRING, PostMessageW, RegisterClassExW, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow,
    SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowLongW, SetWindowPos, ShowWindow,
    TPM_LEFTALIGN, TPM_RETURNCMD, TPM_TOPALIGN, TrackPopupMenuEx, WINDOW_EX_STYLE, WM_CONTEXTMENU,
    WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_KEYDOWN, WM_LBUTTONDBLCLK,
    WM_MOUSEWHEEL, WM_NCLBUTTONDBLCLK, WM_NCHITTEST, WM_NCRBUTTONUP, WM_NULL, WM_PAINT,
    WM_RBUTTONUP, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::events::{NativeUiCallback, NativeUiEvent, PinContextAction};
use crate::pin_manager::{
    MAX_PIN_OPACITY, MAX_PIN_SCALE, MIN_PIN_OPACITY, MIN_PIN_SCALE, PinId,
    resolve_pin_wheel_action,
};
use crate::toolbar::{UiLocale, hud_labels};

const PIN_CLASS_NAME: PCWSTR = w!("PinexToolsPinHwnd");
static PIN_CLASS_REGISTERED: OnceLock<bool> = OnceLock::new();

const CMD_COPY: u32 = 1001;
const CMD_SAVE: u32 = 1002;
const CMD_SAVE_AS: u32 = 1015;
const CMD_ANNOTATE: u32 = 1003;
const CMD_OCR: u32 = 1004;
const CMD_OPACITY_100: u32 = 1005;
const CMD_OPACITY_75: u32 = 1006;
const CMD_OPACITY_50: u32 = 1014;
const CMD_CLICK_THROUGH: u32 = 1007;
const CMD_ROTATE_CW: u32 = 1008;
const CMD_FLIP_H: u32 = 1009;
const CMD_FLIP_V: u32 = 1010;
const CMD_COLLAPSE: u32 = 1011;
const CMD_CLOSE: u32 = 1012;
const CMD_CLOSE_ALL: u32 = 1013;

struct PinWindowState {
    pin_id: PinId,
    bgra: Vec<u8>,
    width: u32,
    height: u32,
    base_win_w: i32,
    base_win_h: i32,
    scale: f32,
    dpi_scale: f32,
    opacity: f32,
    click_through: bool,
    collapsed: bool,
    menu_open: bool,
    double_click_closes: bool,
    scroll_action: PinScrollAction,
    locale: UiLocale,
    callback: Option<NativeUiCallback>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum PinWheelOutcome {
    Opacity(f32),
    Zoom { scale: f32 },
}

fn apply_wheel_to_pin_state(
    state: &mut PinWindowState,
    wheel_delta: f32,
    shift_down: bool,
) -> Option<PinWheelOutcome> {
    if wheel_delta.abs() <= f32::EPSILON {
        return None;
    }
    match resolve_pin_wheel_action(state.scroll_action, shift_down) {
        PinScrollAction::Opacity => {
            state.opacity = (state.opacity + wheel_delta * 0.05)
                .clamp(MIN_PIN_OPACITY, MAX_PIN_OPACITY);
            Some(PinWheelOutcome::Opacity(state.opacity))
        }
        PinScrollAction::Zoom => {
            if state.collapsed {
                return None;
            }
            let factor = if wheel_delta > 0.0 {
                1.08_f32.powf(wheel_delta.abs().min(4.0))
            } else {
                (1.0 / 1.08_f32).powf(wheel_delta.abs().min(4.0))
            };
            state.scale = (state.scale * factor).clamp(MIN_PIN_SCALE, MAX_PIN_SCALE);
            Some(PinWheelOutcome::Zoom { scale: state.scale })
        }
    }
}

/// Native Win32 floating pinned image HWND (zero WebView).
pub struct PinHwnd {
    pin_id: PinId,
    hwnd: HWND,
    state_ptr: *mut PinWindowState,
}

impl PinHwnd {
    /// Creates a floating layered Win32 pin window displaying `image` at `bounds`.
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        pin_id: PinId,
        bounds: RectI32,
        image: &RgbaBuffer,
        opacity: f32,
        locale: UiLocale,
        double_click_closes: bool,
        scroll_action: PinScrollAction,
        callback: Option<NativeUiCallback>,
    ) -> Result<Self, String> {
        ensure_pin_class_registered()?;

        let mut bgra = image.pixels().to_vec();
        for px in bgra.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }

        let init_w = bounds.width.max(32);
        let init_h = bounds.height.max(32);
        let center = PointI32::new(bounds.x + init_w / 2, bounds.y + init_h / 2);
        let dpi_scale = pinex_capture::windows::dpi_scale_for_point(center) as f32;
        let state = Box::new(PinWindowState {
            pin_id,
            bgra,
            width: image.width(),
            height: image.height(),
            base_win_w: init_w,
            base_win_h: init_h,
            scale: 1.0,
            dpi_scale,
            opacity: opacity.clamp(MIN_PIN_OPACITY, MAX_PIN_OPACITY),
            click_through: false,
            collapsed: false,
            menu_open: false,
            double_click_closes,
            scroll_action,
            locale,
            callback,
        });
        let state_ptr = Box::into_raw(state);

        let hinstance = unsafe { GetModuleHandleW(None) }
            .map_err(|e| format!("GetModuleHandleW failed: {e}"))?;

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                PIN_CLASS_NAME,
                w!("pinex pin"),
                WS_POPUP,
                bounds.x,
                bounds.y,
                bounds.width.max(32),
                bounds.height.max(32),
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
                return Err(format!("CreateWindowExW(PinHwnd) failed: {err}"));
            }
        };

        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            let alpha = (opacity.clamp(0.15, 1.0) * 255.0).round() as u8;
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                std::ptr::from_ref(&corner).cast::<c_void>(),
                size_of::<i32>() as u32,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }

        debug!(pin_id, ?hwnd, "created Win32 PinHwnd");
        Ok(Self {
            pin_id,
            hwnd,
            state_ptr,
        })
    }

    pub fn pin_id(&self) -> PinId {
        self.pin_id
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Updates the configured default mouse-wheel action (`Zoom` vs `Opacity`).
    pub fn set_scroll_action(&mut self, scroll_action: PinScrollAction) {
        if !self.state_ptr.is_null() {
            unsafe {
                (*self.state_ptr).scroll_action = scroll_action;
            }
        }
    }

    /// Updates window opacity via `SetLayeredWindowAttributes`.
    pub fn set_opacity(&mut self, opacity: f32) {
        let clamped = opacity.clamp(0.15, 1.0);
        if !self.state_ptr.is_null() {
            unsafe {
                (*self.state_ptr).opacity = clamped;
            }
        }
        if !self.hwnd.is_invalid() {
            let alpha = (clamped * 255.0).round() as u8;
            unsafe {
                let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), alpha, LWA_ALPHA);
            }
        }
    }

    /// Toggles `WS_EX_TRANSPARENT` click-through mode cleanly.
    pub fn set_click_through(&mut self, enabled: bool) {
        if !self.state_ptr.is_null() {
            unsafe {
                (*self.state_ptr).click_through = enabled;
            }
        }
        if !self.hwnd.is_invalid() {
            unsafe {
                let current = WINDOW_EX_STYLE(GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32);
                let next = if enabled {
                    current | WS_EX_TRANSPARENT
                } else {
                    WINDOW_EX_STYLE(current.0 & !WS_EX_TRANSPARENT.0)
                };
                SetWindowLongW(self.hwnd, GWL_EXSTYLE, next.0 as i32);
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
    }

    /// Toggles collapsed compact thumbnail-pill mode and resizes the Win32 pin window.
    pub fn set_collapsed(&mut self, collapsed: bool) {
        if self.state_ptr.is_null() || self.hwnd.is_invalid() {
            return;
        }
        let state = unsafe { &mut *self.state_ptr };
        if state.collapsed == collapsed {
            return;
        }
        state.collapsed = collapsed;
        let mut wr = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut wr) }.is_err() {
            return;
        }
        let s = state.dpi_scale.clamp(1.0, 4.0);
        let (next_w, next_h) = if collapsed {
            let full_w = ((state.base_win_w as f32) * state.scale).round().max(32.0) as i32;
            let pill_min_w = (140.0 * s).round() as i32;
            let pill_max_w = (240.0 * s).round() as i32;
            let pill_w = full_w.clamp(pill_min_w, pill_max_w);
            let pill_h = (34.0 * s).round().max(28.0) as i32;
            (pill_w, pill_h)
        } else {
            let full_w = ((state.base_win_w as f32) * state.scale).round().max(32.0) as i32;
            let full_h = ((state.base_win_h as f32) * state.scale).round().max(32.0) as i32;
            (full_w, full_h)
        };
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                wr.left,
                wr.top,
                next_w,
                next_h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// Updates displayed image bytes and requests a repaint.
    pub fn update_image(&mut self, bounds: RectI32, image: &RgbaBuffer) {
        let next_w = bounds.width.max(32);
        let next_h = bounds.height.max(32);
        if !self.state_ptr.is_null() {
            let state = unsafe { &mut *self.state_ptr };
            let mut bgra = image.pixels().to_vec();
            for px in bgra.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
            state.bgra = bgra;
            state.width = image.width();
            state.height = image.height();
            state.base_win_w = next_w;
            state.base_win_h = next_h;
            state.scale = 1.0;
            state.collapsed = false;
        }
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    bounds.x,
                    bounds.y,
                    next_w,
                    next_h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Destroys the Win32 pin window and releases its pixel backing immediately.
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

impl Drop for PinHwnd {
    fn drop(&mut self) {
        self.close();
    }
}

fn ensure_pin_class_registered() -> Result<(), String> {
    if PIN_CLASS_REGISTERED.get().copied().unwrap_or(false) {
        return Ok(());
    }
    let hinstance = unsafe { GetModuleHandleW(None) }
        .map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_DBLCLKS,
        lpfnWndProc: Some(pin_wnd_proc),
        hInstance: hinstance.into(),
        hCursor: cursor,
        lpszClassName: PIN_CLASS_NAME,
        ..Default::default()
    };
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        return Err("RegisterClassExW(PinexToolsPinHwnd) failed".to_string());
    }
    let _ = PIN_CLASS_REGISTERED.set(true);
    Ok(())
}

unsafe extern "system" fn pin_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PinWindowState;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let state = unsafe { &mut *ptr };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_NCHITTEST => LRESULT(HTCAPTION as isize),
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as f32;
            if new_dpi > 0.0 {
                state.dpi_scale = (new_dpi / 96.0).clamp(1.0, 4.0);
            }
            if lparam.0 != 0 {
                let suggested = unsafe { *(lparam.0 as *const RECT) };
                let sw = (suggested.right - suggested.left).max(32);
                let sh = (suggested.bottom - suggested.top).max(28);
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        suggested.left,
                        suggested.top,
                        sw,
                        sh,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                emit_pin_bounds_changed(hwnd, state);
            }
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            emit_pin_bounds_changed(hwnd, state);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            let mut rc = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut rc) };
            let dst_w = (rc.right - rc.left).max(1);
            let dst_h = (rc.bottom - rc.top).max(1);
            let s = state.dpi_scale.clamp(1.0, 4.0);
            if !state.bgra.is_empty() && state.width > 0 && state.height > 0 {
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: state.width as i32,
                        biHeight: -(state.height as i32),
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                if state.collapsed {
                    unsafe {
                        let bg_brush = CreateSolidBrush(COLORREF(0x0024_201E));
                        FillRect(hdc, &rc, bg_brush);
                        let _ = DeleteObject(HGDIOBJ(bg_brush.0));

                        let pad = (5.0 * s).round().max(3.0) as i32;
                        let thumb_sz = (dst_h - pad * 2).max(12);
                        let _ = SetStretchBltMode(hdc, HALFTONE);
                        let _ = SetBrushOrgEx(hdc, 0, 0, None);
                        let _ = StretchDIBits(
                            hdc,
                            pad,
                            pad,
                            thumb_sz,
                            thumb_sz,
                            0,
                            0,
                            state.width as i32,
                            state.height as i32,
                            Some(state.bgra.as_ptr().cast::<c_void>()),
                            &bmi,
                            DIB_RGB_COLORS,
                            SRCCOPY,
                        );

                        let label = match state.locale {
                            UiLocale::ZhCn => {
                                format!("Pin {}x{}", state.width, state.height)
                            }
                            UiLocale::En => format!("Pin {}x{}", state.width, state.height),
                        };
                        let font_px = (12.0 * s).round().max(11.0) as i32;
                        let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
                        let font = CreateFontW(
                            -font_px,
                            0,
                            0,
                            0,
                            FW_SEMIBOLD.0 as i32,
                            0,
                            0,
                            0,
                            DEFAULT_CHARSET,
                            OUT_DEFAULT_PRECIS,
                            CLIP_DEFAULT_PRECIS,
                            CLEARTYPE_QUALITY,
                            (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                            PCWSTR(face.as_ptr()),
                        );
                        let old_font = SelectObject(hdc, HGDIOBJ(font.0));
                        let _ = SetBkMode(hdc, TRANSPARENT);
                        let _ = SetTextColor(hdc, COLORREF(0x00F4_F4F4));
                        let mut text_rc = RECT {
                            left: pad * 2 + thumb_sz,
                            top: 0,
                            right: (dst_w - pad).max(pad * 2 + thumb_sz),
                            bottom: dst_h,
                        };
                        let mut wide: Vec<u16> = label.encode_utf16().collect();
                        let _ = DrawTextW(
                            hdc,
                            &mut wide,
                            &mut text_rc,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                        );
                        SelectObject(hdc, old_font);
                        let _ = DeleteObject(HGDIOBJ(font.0));
                    }
                } else {
                    unsafe {
                        let _ = SetStretchBltMode(hdc, HALFTONE);
                        let _ = SetBrushOrgEx(hdc, 0, 0, None);
                        let _ = StretchDIBits(
                            hdc,
                            0,
                            0,
                            dst_w,
                            dst_h,
                            0,
                            0,
                            state.width as i32,
                            state.height as i32,
                            Some(state.bgra.as_ptr().cast::<c_void>()),
                            &bmi,
                            DIB_RGB_COLORS,
                            SRCCOPY,
                        );
                    }
                }
                unsafe {
                    // DPI-scaled subtle border (cool slate-blue normal / soft amber click-through)
                    // pairing cleanly with DWM rounded corners and elevation shadow.
                    let color = if state.click_through {
                        COLORREF(0x0018_9EF5) // BGR for #F59E18
                    } else {
                        COLORREF(0x00D6_A870) // BGR for muted #70A8D6
                    };
                    let pen_w = (1.0 * s).round().max(1.0) as i32;
                    let inset = pen_w / 2;
                    let pen = CreatePen(PS_SOLID, pen_w, color);
                    let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
                    let _ = MoveToEx(hdc, inset, inset, None);
                    let _ = LineTo(hdc, (dst_w - 1 - inset).max(inset), inset);
                    let _ = LineTo(
                        hdc,
                        (dst_w - 1 - inset).max(inset),
                        (dst_h - 1 - inset).max(inset),
                    );
                    let _ = LineTo(hdc, inset, (dst_h - 1 - inset).max(inset));
                    let _ = LineTo(hdc, inset, inset);
                    SelectObject(hdc, old_pen);
                    let _ = DeleteObject(HGDIOBJ(pen.0));
                }
            }
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let wheel_delta = ((wparam.0 >> 16) as u16 as i16) as f32 / 120.0;
            let shift_down = unsafe { (GetKeyState(i32::from(VK_SHIFT.0)) as u16 & 0x8000) != 0 };
            match apply_wheel_to_pin_state(state, wheel_delta, shift_down) {
                Some(PinWheelOutcome::Opacity(next_opacity)) => {
                    let alpha = (next_opacity * 255.0).round() as u8;
                    unsafe {
                        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
                    }
                    if let Some(cb) = &state.callback {
                        cb(NativeUiEvent::PinActionRequested {
                            pin_id: state.pin_id,
                            action: PinContextAction::SetOpacity(next_opacity),
                        });
                    }
                }
                Some(PinWheelOutcome::Zoom { .. }) => {
                    let mut wr = RECT::default();
                    if unsafe { GetWindowRect(hwnd, &mut wr) }.is_ok() {
                        let cx = (wr.left + wr.right) / 2;
                        let cy = (wr.top + wr.bottom) / 2;
                        let next_w =
                            ((state.base_win_w as f32) * state.scale).round().max(32.0) as i32;
                        let next_h =
                            ((state.base_win_h as f32) * state.scale).round().max(32.0) as i32;
                        let next_x = cx - next_w / 2;
                        let next_y = cy - next_h / 2;
                        unsafe {
                            let _ = SetWindowPos(
                                hwnd,
                                None,
                                next_x,
                                next_y,
                                next_w,
                                next_h,
                                SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        emit_pin_bounds_changed(hwnd, state);
                    }
                }
                None => {}
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK | WM_NCLBUTTONDBLCLK => {
            let action = if state.double_click_closes {
                PinContextAction::Close
            } else {
                PinContextAction::ToggleCollapse
            };
            if let Some(cb) = &state.callback {
                cb(NativeUiEvent::PinActionRequested {
                    pin_id: state.pin_id,
                    action,
                });
            }
            LRESULT(0)
        }
        WM_RBUTTONUP | WM_NCRBUTTONUP => {
            show_pin_context_menu(hwnd, state);
            LRESULT(0)
        }
        WM_CONTEXTMENU => {
            // Only open on keyboard-invoked context menu (`lparam == -1`); mouse right-clicks are
            // already handled cleanly by `WM_NCRBUTTONUP` / `WM_RBUTTONUP` without double popups.
            if lparam.0 == -1 {
                show_pin_context_menu(hwnd, state);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl_down =
                unsafe { (GetKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000) != 0 };
            let shift_down =
                unsafe { (GetKeyState(i32::from(VK_SHIFT.0)) as u16 & 0x8000) != 0 };
            let action = if vk == VK_ESCAPE.0 {
                Some(PinContextAction::Close)
            } else if ctrl_down && vk == b'C' as u16 {
                Some(PinContextAction::Copy)
            } else if ctrl_down && shift_down && vk == b'S' as u16 {
                Some(PinContextAction::SaveAs)
            } else if ctrl_down && vk == b'S' as u16 {
                Some(PinContextAction::Save)
            } else {
                None
            };
            if let (Some(action), Some(cb)) = (action, &state.callback) {
                cb(NativeUiEvent::PinActionRequested {
                    pin_id: state.pin_id,
                    action,
                });
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            state.bgra.clear();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn emit_pin_bounds_changed(hwnd: HWND, state: &PinWindowState) {
    let mut wr = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut wr) }.is_err() {
        return;
    }
    let bounds = RectI32::new(
        wr.left,
        wr.top,
        (wr.right - wr.left).max(1),
        (wr.bottom - wr.top).max(1),
    );
    if let Some(cb) = &state.callback {
        cb(NativeUiEvent::PinBoundsChanged {
            pin_id: state.pin_id,
            bounds,
            scale: state.scale,
        });
    }
}

fn show_pin_context_menu(hwnd: HWND, state: &mut PinWindowState) {
    if state.menu_open {
        return;
    }
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
        return;
    };
    state.menu_open = true;
    let labels = hud_labels(state.locale);

    let items: &[(u32, Option<&str>)] = &[
        (CMD_COPY, Some(&labels.pin_copy)),
        (CMD_SAVE, Some(&labels.pin_save)),
        (CMD_SAVE_AS, Some(&labels.pin_save_as)),
        (CMD_ANNOTATE, Some(&labels.pin_annotate)),
        (CMD_OCR, Some(&labels.pin_ocr)),
        (0, None),
        (CMD_OPACITY_100, Some("100%")),
        (CMD_OPACITY_75, Some("75%")),
        (CMD_OPACITY_50, Some("50%")),
        (CMD_CLICK_THROUGH, Some(&labels.pin_click_through)),
        (0, None),
        (CMD_ROTATE_CW, Some(&labels.pin_rotate_cw)),
        (CMD_FLIP_H, Some(&labels.pin_flip_h)),
        (CMD_FLIP_V, Some(&labels.pin_flip_v)),
        (CMD_COLLAPSE, Some(&labels.pin_collapse)),
        (0, None),
        (CMD_CLOSE, Some(&labels.pin_close)),
        (CMD_CLOSE_ALL, Some(&labels.pin_close_all)),
    ];

    for &(cmd, label) in items {
        unsafe {
            match label {
                Some(text) => {
                    let wide = HSTRING::from(text);
                    let _ = AppendMenuW(menu, MF_STRING, cmd as usize, &wide);
                }
                None => {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                }
            }
        }
    }

    let mut pt = POINT::default();
    let _ = unsafe { GetCursorPos(&mut pt) };
    // Win32 TrackPopupMenuEx requires SetForegroundWindow before and WM_NULL after so clicking
    // outside the menu dismisses it reliably instead of leaving it stuck on screen.
    let selected = unsafe {
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(
            menu,
            (TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD).0,
            pt.x,
            pt.y,
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        cmd
    };
    unsafe {
        let _ = DestroyMenu(menu);
    }
    state.menu_open = false;

    let action = match selected.0 as u32 {
        CMD_COPY => Some(PinContextAction::Copy),
        CMD_SAVE => Some(PinContextAction::Save),
        CMD_SAVE_AS => Some(PinContextAction::SaveAs),
        CMD_ANNOTATE => Some(PinContextAction::ToggleAnnotate),
        CMD_OCR => Some(PinContextAction::Ocr),
        CMD_OPACITY_100 => Some(PinContextAction::SetOpacity(1.0)),
        CMD_OPACITY_75 => Some(PinContextAction::SetOpacity(0.75)),
        CMD_OPACITY_50 => Some(PinContextAction::SetOpacity(0.50)),
        CMD_CLICK_THROUGH => Some(PinContextAction::ToggleClickThrough),
        CMD_ROTATE_CW => Some(PinContextAction::RotateCw),
        CMD_FLIP_H => Some(PinContextAction::FlipHorizontal),
        CMD_FLIP_V => Some(PinContextAction::FlipVertical),
        CMD_COLLAPSE => Some(PinContextAction::ToggleCollapse),
        CMD_CLOSE => Some(PinContextAction::Close),
        CMD_CLOSE_ALL => Some(PinContextAction::CloseAll),
        _ => None,
    };

    if let (Some(action), Some(cb)) = (action, &state.callback) {
        cb(NativeUiEvent::PinActionRequested {
            pin_id: state.pin_id,
            action,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_window_state(scroll_action: PinScrollAction) -> PinWindowState {
        PinWindowState {
            pin_id: 1,
            bgra: Vec::new(),
            width: 200,
            height: 100,
            base_win_w: 200,
            base_win_h: 100,
            scale: 1.0,
            dpi_scale: 1.0,
            opacity: 0.8,
            click_through: false,
            collapsed: false,
            menu_open: false,
            double_click_closes: true,
            scroll_action,
            locale: UiLocale::En,
            callback: None,
        }
    }

    #[test]
    fn win_pin_wheel_respects_zoom_and_opacity_modes_with_shift_swap() {
        // Default Zoom mode: plain wheel zooms, Shift+wheel adjusts opacity.
        let mut zoom_state = sample_window_state(PinScrollAction::Zoom);
        let res = apply_wheel_to_pin_state(&mut zoom_state, 1.0, false);
        assert!(matches!(res, Some(PinWheelOutcome::Zoom { scale }) if scale > 1.0));
        assert!((zoom_state.opacity - 0.8).abs() < 1e-4);

        let scale_before_shift = zoom_state.scale;
        let res = apply_wheel_to_pin_state(&mut zoom_state, -2.0, true);
        assert!(matches!(res, Some(PinWheelOutcome::Opacity(op)) if (op - 0.7).abs() < 1e-4));
        assert!((zoom_state.scale - scale_before_shift).abs() < 1e-4);

        // Default Opacity mode: plain wheel adjusts opacity, Shift+wheel zooms.
        let mut opacity_state = sample_window_state(PinScrollAction::Opacity);
        let res = apply_wheel_to_pin_state(&mut opacity_state, -2.0, false);
        assert!(matches!(res, Some(PinWheelOutcome::Opacity(op)) if (op - 0.7).abs() < 1e-4));
        assert!((opacity_state.scale - 1.0).abs() < 1e-4);

        let opacity_before_shift = opacity_state.opacity;
        let res = apply_wheel_to_pin_state(&mut opacity_state, 1.0, true);
        assert!(matches!(res, Some(PinWheelOutcome::Zoom { scale }) if scale > 1.0));
        assert!((opacity_state.opacity - opacity_before_shift).abs() < 1e-4);

        // Collapsed pins still adjust opacity when effective action is Opacity, but skip Zoom.
        opacity_state.collapsed = true;
        assert!(apply_wheel_to_pin_state(&mut opacity_state, 1.0, true).is_none());
        assert!(matches!(
            apply_wheel_to_pin_state(&mut opacity_state, 1.0, false),
            Some(PinWheelOutcome::Opacity(_))
        ));
    }
}
