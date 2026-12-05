//! Native Windows Win32 zero-WebView live Screen Recording HUD (`RecordHudHwnd`).
//!
//! Renders two lightweight borderless topmost HWNDs (both protected with
//! `WDA_EXCLUDEFROMCAPTURE` so GDI / WGC recordings never include the HUD):
//! 1. Click-through crimson recording border framed 6px outside the selected region
//!    (or flush inside monitor edges for full-screen recordings).
//! 2. Draggable, non-activating Fluent control pill anchored inside `MONITORINFO.rcWork`
//!    showing live pulsing REC indicator, elapsed duration (`MM:SS`), format/FPS badge,
//!    Cancel (discard), and Stop (finalize & save) buttons.

#![cfg(target_os = "windows")]

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Once;

use pinex_canvas::doc::ColorRgba;
use pinex_core::geometry::{PointI32, RectI32};
use tiny_skia::{Color, FillRule, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, Transform};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DIB_RGB_COLORS, DEFAULT_CHARSET, DEFAULT_PITCH, DeleteDC, DeleteObject,
    DrawTextW, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    EndPaint, FF_SWISS, FW_MEDIUM, FW_SEMIBOLD, FillRect, HDC, HFONT, HGDIOBJ, InvalidateRect,
    LineTo, MoveToEx, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, SelectObject, SetBkMode,
    SetDIBitsToDevice, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetClientRect, GetCursorPos, GetWindowLongPtrW, GetWindowRect, IDC_ARROW, IDC_HAND,
    IDC_SIZEALL, LWA_COLORKEY, LoadCursorW, MA_NOACTIVATE, RegisterClassW, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetCursor, SetLayeredWindowAttributes,
    SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE,
    WM_CAPTURECHANGED, WM_DPICHANGED, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCDESTROY, WM_PAINT, WM_SETCURSOR, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::events::{RecordHudAction, RecordHudCallback, RecordHudSnapshot};
use crate::toolbar::{HudPalette, UiLocale, UiPlatform, UiTheme, hud_labels};

const FRAME_OUTSET: i32 = 6;
const CONTROL_W: i32 = 374;
const CONTROL_H: i32 = 42;
const SCREEN_MARGIN: i32 = 12;
const COLORKEY_MAGENTA: u32 = 0x00FF_00FF;
const WM_MOUSELEAVE: u32 = 0x02A3;

const FRAME_CLASS: PCWSTR = w!("PinexRecordBorderClass");
const CONTROL_CLASS: PCWSTR = w!("PinexRecordControlClass");

static REGISTER_RECORD_HUD_CLASSES: Once = Once::new();

#[inline]
fn scale_i32(logical: i32, dpi_scale: f32) -> i32 {
    ((logical as f32) * dpi_scale).round().max(1.0) as i32
}

#[inline]
fn scale_f32(logical: f32, dpi_scale: f32) -> f32 {
    logical * dpi_scale
}

#[derive(Clone, Copy)]
struct HudBtn {
    action: RecordHudAction,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    primary: bool,
}

impl HudBtn {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

struct ControlHwndState {
    snapshot: RecordHudSnapshot,
    palette: HudPalette,
    theme: UiTheme,
    locale: UiLocale,
    dpi_scale: f32,
    hovered: Option<RecordHudAction>,
    tracking_leave: bool,
    dragging: bool,
    drag_offset: PointI32,
    callback: RecordHudCallback,
    scratch_bgra: Vec<u8>,
}

/// Native Win32 live Screen Recording HUD handle (border + draggable Fluent control pill).
pub struct RecordHudHwnd {
    frame_hwnd: HWND,
    control_hwnd: HWND,
    control_rect: RectI32,
}

impl RecordHudHwnd {
    /// Opens the live recording border and draggable non-activating control pill.
    pub fn open(
        region: RectI32,
        screen_bounds: RectI32,
        initial: RecordHudSnapshot,
        theme: UiTheme,
        locale: UiLocale,
        callback: RecordHudCallback,
    ) -> Result<Self, String> {
        ensure_classes_registered();
        let hinstance = unsafe { GetModuleHandleW(None) }
            .map_err(|err| format!("GetModuleHandleW failed: {err}"))?;
        let palette = HudPalette::for_platform(UiPlatform::Windows, theme);
        let safe_bounds = resolve_work_area_for_rect(region, screen_bounds);
        let region_center = PointI32::new(
            region.x + region.width / 2,
            region.y + region.height / 2,
        );
        let dpi_scale = pinex_capture::windows::dpi_scale_for_point(region_center) as f32;
        let outset = scale_i32(FRAME_OUTSET, dpi_scale);

        // 1. Click-through crimson recording border framed outside the region (or flush on full screen).
        let border_rect = compute_border_rect(region, screen_bounds, outset);
        let frame_hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT,
                FRAME_CLASS,
                w!("Pinex Record Border"),
                WS_POPUP,
                border_rect.x,
                border_rect.y,
                border_rect.width,
                border_rect.height,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
        }
        .map_err(|err| format!("CreateWindowExW(record frame) failed: {err}"))?;
        unsafe {
            SetWindowLongPtrW(frame_hwnd, GWLP_USERDATA, dpi_scale.to_bits() as usize as isize);
            let _ = SetLayeredWindowAttributes(
                frame_hwnd,
                COLORREF(COLORKEY_MAGENTA),
                255,
                LWA_COLORKEY,
            );
            let _ = SetWindowDisplayAffinity(frame_hwnd, WDA_EXCLUDEFROMCAPTURE);
            let _ = ShowWindow(frame_hwnd, SW_SHOWNOACTIVATE);
        }

        // 2. Draggable non-activating Fluent control pill anchored inside monitor work area.
        let ctrl_rect = compute_control_rect(region, safe_bounds, dpi_scale);
        let control_hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CONTROL_CLASS,
                w!("Pinex Record Control"),
                WS_POPUP,
                ctrl_rect.x,
                ctrl_rect.y,
                ctrl_rect.width,
                ctrl_rect.height,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
        }
        .map_err(|err| {
            unsafe {
                let _ = DestroyWindow(frame_hwnd);
            }
            format!("CreateWindowExW(record control) failed: {err}")
        })?;

        let ctrl_state = Box::new(ControlHwndState {
            snapshot: initial,
            palette,
            theme,
            locale,
            dpi_scale,
            hovered: None,
            tracking_leave: false,
            dragging: false,
            drag_offset: PointI32::new(0, 0),
            callback,
            scratch_bgra: Vec::new(),
        });
        unsafe {
            SetWindowLongPtrW(control_hwnd, GWLP_USERDATA, Box::into_raw(ctrl_state) as isize);
            apply_dwm_round_corners(control_hwnd);
            let _ = SetWindowDisplayAffinity(control_hwnd, WDA_EXCLUDEFROMCAPTURE);
            let _ = ShowWindow(control_hwnd, SW_SHOWNOACTIVATE);
        }

        Ok(Self {
            frame_hwnd,
            control_hwnd,
            control_rect: ctrl_rect,
        })
    }

    /// Returns the initial interactive control bar rect in screen coordinates.
    #[must_use]
    pub fn control_rect(&self) -> RectI32 {
        self.control_rect
    }

    /// Returns Win32 HWND handles cast to `u32`.
    #[must_use]
    pub fn window_numbers(&self) -> Vec<u32> {
        [self.frame_hwnd, self.control_hwnd]
            .into_iter()
            .filter(|h| !h.is_invalid())
            .map(|h| h.0 as usize as u32)
            .collect()
    }

    /// Updates live elapsed timer and finalizing state on the UI thread.
    pub fn update(&mut self, snapshot: RecordHudSnapshot) {
        if !self.control_hwnd.is_invalid() {
            let ptr = unsafe { GetWindowLongPtrW(self.control_hwnd, GWLP_USERDATA) }
                as *mut ControlHwndState;
            if !ptr.is_null() {
                unsafe {
                    (*ptr).snapshot = snapshot;
                    if (*ptr).snapshot.finalizing {
                        (*ptr).hovered = None;
                    }
                    let _ = InvalidateRect(Some(self.control_hwnd), None, false);
                }
            }
        }
    }

    /// Destroys both HUD windows immediately and frees all associated resources.
    pub fn close(&mut self) {
        for hwnd in [&mut self.control_hwnd, &mut self.frame_hwnd] {
            if !hwnd.is_invalid() {
                let handle = *hwnd;
                *hwnd = HWND::default();
                unsafe {
                    let _ = DestroyWindow(handle);
                }
            }
        }
    }
}

impl Drop for RecordHudHwnd {
    fn drop(&mut self) {
        self.close();
    }
}

fn ensure_classes_registered() {
    REGISTER_RECORD_HUD_CLASSES.call_once(|| unsafe {
        let Ok(hinstance) = GetModuleHandleW(None) else {
            return;
        };
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        for (class_name, proc_fn) in [
            (
                FRAME_CLASS,
                frame_wnd_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
            ),
            (
                CONTROL_CLASS,
                control_wnd_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
            ),
        ] {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(proc_fn),
                hInstance: hinstance.into(),
                hCursor: cursor,
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }
    });
}

fn apply_dwm_round_corners(hwnd: HWND) {
    let pref = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            std::ptr::from_ref(&pref).cast::<c_void>(),
            size_of::<windows::Win32::Graphics::Dwm::DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
    }
}

fn resolve_work_area_for_rect(region: RectI32, fallback: RectI32) -> RectI32 {
    let areas = pinex_capture::windows::list_work_areas();
    if areas.is_empty() {
        return fallback;
    }
    let cx = region.x + region.width / 2;
    let cy = region.y + region.height / 2;
    if let Some(area) = areas
        .iter()
        .find(|r| cx >= r.x && cy >= r.y && cx < r.right() && cy < r.bottom())
    {
        return *area;
    }
    areas
        .into_iter()
        .max_by_key(|r| {
            let x0 = r.x.max(region.x);
            let y0 = r.y.max(region.y);
            let x1 = r.right().min(region.right());
            let y1 = r.bottom().min(region.bottom());
            i64::from((x1 - x0).max(0)) * i64::from((y1 - y0).max(0))
        })
        .unwrap_or(fallback)
}

fn compute_border_rect(region: RectI32, screen: RectI32, outset: i32) -> RectI32 {
    let covers_screen = region.width >= screen.width.saturating_sub(outset * 2)
        && region.height >= screen.height.saturating_sub(outset * 2);
    if covers_screen {
        return RectI32::new(
            region.x.max(screen.x),
            region.y.max(screen.y),
            region.width.min(screen.width).max(16),
            region.height.min(screen.height).max(16),
        );
    }
    let left = (region.x - outset).max(screen.x);
    let top = (region.y - outset).max(screen.y);
    let right = (region.right() + outset).min(screen.right());
    let bottom = (region.bottom() + outset).min(screen.bottom());
    RectI32::new(left, top, (right - left).max(16), (bottom - top).max(16))
}

fn compute_control_rect(region: RectI32, screen: RectI32, dpi_scale: f32) -> RectI32 {
    let margin = scale_i32(SCREEN_MARGIN, dpi_scale);
    let ctrl_w = scale_i32(CONTROL_W, dpi_scale).min((screen.width - margin * 2).max(260));
    let ctrl_h = scale_i32(CONTROL_H, dpi_scale);
    let gap = scale_i32(12, dpi_scale);
    let min_x = screen.x + margin;
    let max_x = (screen.right() - margin - ctrl_w).max(min_x);
    let x = (region.x + (region.width - ctrl_w) / 2).clamp(min_x, max_x);

    let below_y = region.bottom() + gap;
    let above_y = region.y - gap - ctrl_h;
    let y = if below_y + ctrl_h <= screen.bottom() - margin {
        below_y
    } else if above_y >= screen.y + margin {
        above_y
    } else {
        (screen.bottom() - margin - ctrl_h).max(screen.y + margin)
    };
    RectI32::new(x, y, ctrl_w, ctrl_h)
}

fn control_buttons(total_w: f32, total_h: f32, dpi_scale: f32) -> [HudBtn; 2] {
    let btn_h = scale_f32(28.0, dpi_scale);
    let y = ((total_h - btn_h) * 0.5).max(1.0);
    let gap = scale_f32(6.0, dpi_scale);
    let pad_r = scale_f32(8.0, dpi_scale);
    let stop_w = scale_f32(76.0, dpi_scale);
    let cancel_w = scale_f32(60.0, dpi_scale);

    let stop_x = total_w - pad_r - stop_w;
    let cancel_x = stop_x - gap - cancel_w;

    [
        HudBtn {
            action: RecordHudAction::Cancel,
            x: cancel_x,
            y,
            w: cancel_w,
            h: btn_h,
            primary: false,
        },
        HudBtn {
            action: RecordHudAction::Stop,
            x: stop_x,
            y,
            w: stop_w,
            h: btn_h,
            primary: true,
        },
    ]
}

unsafe extern "system" fn frame_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            let mut rc = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut rc) };
            let w = (rc.right - rc.left).max(1);
            let h = (rc.bottom - rc.top).max(1);
            let raw_bits = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as usize as u32;
            let dpi_scale = if raw_bits != 0 {
                let s = f32::from_bits(raw_bits);
                if s.is_finite() && s > 0.5 {
                    s.clamp(1.0, 4.0)
                } else {
                    1.0
                }
            } else {
                1.0
            };

            unsafe {
                let key_brush = CreateSolidBrush(COLORREF(COLORKEY_MAGENTA));
                FillRect(hdc, &rc, key_brush);
                let _ = DeleteObject(HGDIOBJ(key_brush.0));

                let halo_w = scale_i32(4, dpi_scale);
                let red_w = scale_i32(2, dpi_scale);
                let white_w = scale_i32(3, dpi_scale);
                let inset = (halo_w / 2).max(2);
                let right = (w - 1 - inset).max(inset);
                let bottom = (h - 1 - inset).max(inset);

                let halo_pen = CreatePen(PS_SOLID, halo_w, COLORREF(0x001E_1E1E));
                let red_pen = CreatePen(PS_SOLID, red_w, COLORREF(0x0044_44EF)); // BGR for #EF4444
                let white_pen = CreatePen(PS_SOLID, white_w, COLORREF(0x00FF_FFFF));

                let old_pen = SelectObject(hdc, HGDIOBJ(halo_pen.0));
                draw_rect_outline(hdc, inset, inset, right, bottom);
                SelectObject(hdc, HGDIOBJ(red_pen.0));
                draw_rect_outline(hdc, inset, inset, right, bottom);

                // Crisp white corner viewfinder brackets.
                let corner = scale_i32(12, dpi_scale)
                    .min(w / 4)
                    .min(h / 4)
                    .max(scale_i32(4, dpi_scale));
                SelectObject(hdc, HGDIOBJ(white_pen.0));
                // Top-left
                let _ = MoveToEx(hdc, inset, inset + corner, None);
                let _ = LineTo(hdc, inset, inset);
                let _ = LineTo(hdc, inset + corner, inset);
                // Top-right
                let _ = MoveToEx(hdc, right - corner, inset, None);
                let _ = LineTo(hdc, right, inset);
                let _ = LineTo(hdc, right, inset + corner);
                // Bottom-left
                let _ = MoveToEx(hdc, inset, bottom - corner, None);
                let _ = LineTo(hdc, inset, bottom);
                let _ = LineTo(hdc, inset + corner, bottom);
                // Bottom-right
                let _ = MoveToEx(hdc, right - corner, bottom, None);
                let _ = LineTo(hdc, right, bottom);
                let _ = LineTo(hdc, right, bottom - corner);

                SelectObject(hdc, old_pen);
                let _ = DeleteObject(HGDIOBJ(halo_pen.0));
                let _ = DeleteObject(HGDIOBJ(red_pen.0));
                let _ = DeleteObject(HGDIOBJ(white_pen.0));
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe fn draw_rect_outline(hdc: HDC, l: i32, t: i32, r: i32, b: i32) {
    unsafe {
        let _ = MoveToEx(hdc, l, t, None);
        let _ = LineTo(hdc, r, t);
        let _ = LineTo(hdc, r, b);
        let _ = LineTo(hdc, l, b);
        let _ = LineTo(hdc, l, t);
    }
}

unsafe extern "system" fn control_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut ControlHwndState;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let st = unsafe { &mut *ptr };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as f32;
            if new_dpi > 0.0 {
                st.dpi_scale = (new_dpi / 96.0).clamp(1.0, 4.0);
            }
            if lparam.0 != 0 {
                let suggested = unsafe { *(lparam.0 as *const RECT) };
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        suggested.left,
                        suggested.top,
                        (suggested.right - suggested.left).max(160),
                        (suggested.bottom - suggested.top).max(28),
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let cursor_id = if st.dragging {
                IDC_SIZEALL
            } else if st.hovered.is_some() {
                IDC_HAND
            } else {
                IDC_ARROW
            };
            if let Ok(cursor) = unsafe { LoadCursorW(None, cursor_id) } {
                unsafe {
                    SetCursor(Some(cursor));
                }
            }
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            if st.dragging {
                let mut pt = POINT::default();
                if unsafe { GetCursorPos(&mut pt) }.is_ok() {
                    let next_x = pt.x - st.drag_offset.x;
                    let next_y = pt.y - st.drag_offset.y;
                    unsafe {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            next_x,
                            next_y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
                return LRESULT(0);
            }
            if !st.tracking_leave {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tme);
                }
                st.tracking_leave = true;
            }
            let next_hover = if st.snapshot.finalizing {
                None
            } else {
                let x = (lparam.0 & 0xFFFF) as i16 as f32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                let mut rc = RECT::default();
                let _ = unsafe { GetClientRect(hwnd, &mut rc) };
                let w = (rc.right - rc.left).max(1) as f32;
                let h = (rc.bottom - rc.top).max(1) as f32;
                control_buttons(w, h, st.dpi_scale)
                    .iter()
                    .find(|b| b.contains(x, y))
                    .map(|b| b.action)
            };
            if st.hovered != next_hover {
                st.hovered = next_hover;
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            st.tracking_leave = false;
            if st.hovered.is_some() {
                st.hovered = None;
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let mut rc = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut rc) };
            let w = (rc.right - rc.left).max(1) as f32;
            let h = (rc.bottom - rc.top).max(1) as f32;
            if !st.snapshot.finalizing
                && let Some(btn) = control_buttons(w, h, st.dpi_scale)
                    .iter()
                    .find(|b| b.contains(x, y))
            {
                let cb = st.callback.clone();
                cb(btn.action);
                return LRESULT(0);
            }
            // Clicking the pill background drags the control bar anywhere on screen.
            let mut pt = POINT::default();
            let mut wrc = RECT::default();
            if unsafe { GetCursorPos(&mut pt) }.is_ok()
                && unsafe { GetWindowRect(hwnd, &mut wrc) }.is_ok()
            {
                st.dragging = true;
                st.drag_offset = PointI32::new(pt.x - wrc.left, pt.y - wrc.top);
                unsafe {
                    let _ = SetCapture(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if st.dragging {
                st.dragging = false;
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            st.dragging = false;
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            let mut rc = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut rc) };
            let w = (rc.right - rc.left).max(1) as u32;
            let h = (rc.bottom - rc.top).max(1) as u32;
            paint_control_bar(hdc, st, w, h);
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

struct TextRun {
    text: String,
    rect: RectI32,
    color: ColorRgba,
    font_px: i32,
    semibold: bool,
    centered: bool,
    mono: bool,
}

fn format_elapsed(secs: u64) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    format!("{mins:02}:{rem:02}")
}

fn paint_control_bar(hdc: HDC, st: &mut ControlHwndState, w: u32, h: u32) {
    let Some(mut pixmap) = Pixmap::new(w, h) else {
        return;
    };
    let s = st.dpi_scale;
    let labels = hud_labels(st.locale);
    let mut texts: Vec<TextRun> = Vec::with_capacity(6);

    // Opaque Fluent WinUI 3 surface + subtle outer border + bottom bevel stroke.
    let bg = ColorRgba::rgba(st.palette.surface.r, st.palette.surface.g, st.palette.surface.b, 255);
    pixmap.fill(to_skia_color(bg));
    stroke_round_rect(
        &mut pixmap,
        0.5,
        0.5,
        (w as f32 - 1.0).max(1.0),
        (h as f32 - 1.0).max(1.0),
        scale_f32(8.0, s),
        st.palette.border,
        scale_f32(1.0, s).max(1.0),
    );

    // Left pulsing crimson REC dot (or Fluent accent while finalizing).
    let dot_cx = scale_f32(17.0, s);
    let dot_cy = h as f32 * 0.5;
    if st.snapshot.finalizing {
        fill_circle(&mut pixmap, dot_cx, dot_cy, scale_f32(4.2, s), st.palette.accent);
    } else {
        let pulse_bright = st.snapshot.elapsed_secs.is_multiple_of(2);
        let halo_alpha = if pulse_bright { 58 } else { 24 };
        let core_alpha = if pulse_bright { 255 } else { 155 };
        fill_circle(
            &mut pixmap,
            dot_cx,
            dot_cy,
            scale_f32(7.2, s),
            ColorRgba::rgba(0xEF, 0x44, 0x44, halo_alpha),
        );
        fill_circle(
            &mut pixmap,
            dot_cx,
            dot_cy,
            scale_f32(4.2, s),
            ColorRgba::rgba(0xEF, 0x44, 0x44, core_alpha),
        );
    }

    let buttons = control_buttons(w as f32, h as f32, s);
    let timer_x = scale_i32(30, s);
    let timer_w = scale_i32(52, s);
    texts.push(TextRun {
        text: format_elapsed(st.snapshot.elapsed_secs),
        rect: RectI32::new(timer_x, 0, timer_w, h as i32),
        color: st.palette.ink,
        font_px: scale_i32(13, s),
        semibold: true,
        centered: false,
        mono: true,
    });

    // Hairline divider between timer and format/status meta.
    let sep_x = scale_f32(84.0, s);
    let sep_pad = scale_f32(12.0, s);
    let mut sep_pb = PathBuilder::new();
    sep_pb.move_to(sep_x, sep_pad);
    sep_pb.line_to(sep_x, (h as f32 - sep_pad).max(sep_pad + 2.0));
    if let Some(path) = sep_pb.finish() {
        stroke_path(
            &mut pixmap,
            &path,
            ColorRgba::rgba(st.palette.border.r, st.palette.border.g, st.palette.border.b, 180),
            scale_f32(1.0, s).max(1.0),
        );
    }

    let meta_x = scale_i32(94, s);
    let meta_right = if st.snapshot.finalizing {
        w as i32 - scale_i32(14, s)
    } else {
        buttons[0].x as i32 - scale_i32(8, s)
    };
    let meta_text = if st.snapshot.finalizing {
        labels.record_saving.clone()
    } else {
        format!("{} \u{00B7} {} FPS", st.snapshot.format_label, st.snapshot.fps)
    };
    texts.push(TextRun {
        text: meta_text,
        rect: RectI32::new(meta_x, 0, (meta_right - meta_x).max(40), h as i32),
        color: if st.snapshot.finalizing {
            st.palette.accent
        } else {
            st.palette.muted
        },
        font_px: scale_i32(12, s),
        semibold: st.snapshot.finalizing,
        centered: false,
        mono: false,
    });

    if !st.snapshot.finalizing {
        let btn_r = scale_f32(4.0, s);
        let btn_stroke = scale_f32(1.0, s).max(1.0);
        for btn in &buttons {
            let hovered = st.hovered == Some(btn.action);
            if btn.primary {
                let fill = match (st.theme, hovered) {
                    (UiTheme::Light, false) => ColorRgba::rgba(0xC4, 0x2B, 0x1C, 0xFF),
                    (UiTheme::Light, true) => ColorRgba::rgba(0xA6, 0x21, 0x14, 0xFF),
                    (UiTheme::Dark, false) => ColorRgba::rgba(0xDC, 0x35, 0x45, 0xFF),
                    (UiTheme::Dark, true) => ColorRgba::rgba(0xEE, 0x4A, 0x59, 0xFF),
                };
                fill_round_rect(&mut pixmap, btn.x, btn.y, btn.w, btn.h, btn_r, fill);

                // Crisp white stop square icon on left of button label.
                let sq_size = scale_f32(8.0, s);
                let sq_x = btn.x + scale_f32(11.0, s);
                let sq_y = btn.y + (btn.h - sq_size) * 0.5;
                fill_round_rect(
                    &mut pixmap,
                    sq_x,
                    sq_y,
                    sq_size,
                    sq_size,
                    scale_f32(1.6, s),
                    ColorRgba::rgba(255, 255, 255, 255),
                );
                let text_x = (sq_x + sq_size + scale_f32(5.0, s)).round() as i32;
                let text_w = ((btn.x + btn.w) as i32 - text_x - scale_i32(6, s)).max(16);
                texts.push(TextRun {
                    text: labels.record_stop.clone(),
                    rect: RectI32::new(text_x, btn.y as i32, text_w, btn.h as i32),
                    color: ColorRgba::rgba(255, 255, 255, 255),
                    font_px: scale_i32(12, s),
                    semibold: true,
                    centered: true,
                    mono: false,
                });
            } else {
                let fg = if hovered {
                    fill_round_rect(
                        &mut pixmap,
                        btn.x,
                        btn.y,
                        btn.w,
                        btn.h,
                        btn_r,
                        ColorRgba::rgba(
                            st.palette.danger.r,
                            st.palette.danger.g,
                            st.palette.danger.b,
                            38,
                        ),
                    );
                    st.palette.danger
                } else {
                    stroke_round_rect(
                        &mut pixmap,
                        btn.x + 0.5,
                        btn.y + 0.5,
                        (btn.w - 1.0).max(1.0),
                        (btn.h - 1.0).max(1.0),
                        btn_r,
                        ColorRgba::rgba(
                            st.palette.border.r,
                            st.palette.border.g,
                            st.palette.border.b,
                            160,
                        ),
                        btn_stroke,
                    );
                    st.palette.ink
                };
                texts.push(TextRun {
                    text: labels.record_cancel.clone(),
                    rect: RectI32::new(btn.x as i32, btn.y as i32, btn.w as i32, btn.h as i32),
                    color: fg,
                    font_px: scale_i32(12, s),
                    semibold: true,
                    centered: true,
                    mono: false,
                });
            }
        }
    }

    present_pixmap_with_texts(hdc, pixmap.data(), w, h, &texts, &mut st.scratch_bgra);
}

fn present_pixmap_with_texts(
    hdc: HDC,
    rgba: &[u8],
    w: u32,
    h: u32,
    texts: &[TextRun],
    scratch_bgra: &mut Vec<u8>,
) {
    let byte_len = (w as usize) * (h as usize) * 4;
    if rgba.len() < byte_len {
        return;
    }
    scratch_bgra.resize(byte_len, 0);
    for (src, dst) in rgba[..byte_len]
        .as_chunks::<4>()
        .0
        .iter()
        .zip(scratch_bgra.as_chunks_mut::<4>().0.iter_mut())
    {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = 255;
    }

    unsafe {
        let mem_dc = CreateCompatibleDC(Some(hdc));
        if mem_dc.is_invalid() {
            return;
        }
        let bmp = CreateCompatibleBitmap(hdc, w as i32, h as i32);
        if bmp.is_invalid() {
            let _ = DeleteDC(mem_dc);
            return;
        }
        let old_bmp = SelectObject(mem_dc, HGDIOBJ(bmp.0));

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let _ = SetDIBitsToDevice(
            mem_dc,
            0,
            0,
            w,
            h,
            0,
            0,
            0,
            h,
            scratch_bgra.as_ptr().cast::<c_void>(),
            &bmi,
            DIB_RGB_COLORS,
        );

        SetBkMode(mem_dc, TRANSPARENT);
        for run in texts {
            let font = create_ui_font(run.font_px, run.semibold, run.mono);
            let old_font = SelectObject(mem_dc, HGDIOBJ(font.0));
            SetTextColor(
                mem_dc,
                COLORREF(
                    u32::from(run.color.r)
                        | (u32::from(run.color.g) << 8)
                        | (u32::from(run.color.b) << 16),
                ),
            );
            let mut wide: Vec<u16> = run.text.encode_utf16().collect();
            let mut rect = RECT {
                left: run.rect.x,
                top: run.rect.y,
                right: run.rect.x + run.rect.width,
                bottom: run.rect.y + run.rect.height,
            };
            let align = if run.centered { DT_CENTER } else { DT_LEFT };
            let _ = DrawTextW(
                mem_dc,
                &mut wide,
                &mut rect,
                align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            SelectObject(mem_dc, old_font);
            let _ = DeleteObject(HGDIOBJ(font.0));
        }

        let _ = BitBlt(hdc, 0, 0, w as i32, h as i32, Some(mem_dc), 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem_dc);
    }
}

unsafe fn create_ui_font(px: i32, semibold: bool, mono: bool) -> HFONT {
    let face_name = if mono { "Cascadia Mono\0" } else { "Segoe UI\0" };
    let face: Vec<u16> = face_name.encode_utf16().collect();
    unsafe {
        CreateFontW(
            -px.max(10),
            0,
            0,
            0,
            if semibold {
                FW_SEMIBOLD.0 as i32
            } else {
                FW_MEDIUM.0 as i32
            },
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
    }
}

fn to_skia_color(c: ColorRgba) -> Color {
    Color::from_rgba8(c.r, c.g, c.b, c.a)
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let rr = r.min(w * 0.5).min(h * 0.5).max(0.0);
    if rr <= 0.01 {
        let mut pb = PathBuilder::new();
        pb.push_rect(Rect::from_xywh(x, y, w, h)?);
        return pb.finish();
    }
    let k = rr * 0.552_284_8;
    let x1 = x + w;
    let y1 = y + h;
    let mut pb = PathBuilder::new();
    pb.move_to(x + rr, y);
    pb.line_to(x1 - rr, y);
    pb.cubic_to(x1 - rr + k, y, x1, y + rr - k, x1, y + rr);
    pb.line_to(x1, y1 - rr);
    pb.cubic_to(x1, y1 - rr + k, x1 - rr + k, y1, x1 - rr, y1);
    pb.line_to(x + rr, y1);
    pb.cubic_to(x + rr - k, y1, x, y1 - rr + k, x, y1 - rr);
    pb.line_to(x, y + rr);
    pb.cubic_to(x, y + rr - k, x + rr - k, y, x + rr, y);
    pb.close();
    pb.finish()
}

fn fill_round_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, color: ColorRgba) {
    let Some(path) = rounded_rect_path(x, y, w, h, r) else {
        return;
    };
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(to_skia_color(color));
    pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
}

#[allow(clippy::too_many_arguments)]
fn stroke_round_rect(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    color: ColorRgba,
    width: f32,
) {
    let Some(path) = rounded_rect_path(x, y, w, h, r) else {
        return;
    };
    stroke_path(pixmap, &path, color, width);
}

fn stroke_path(pixmap: &mut Pixmap, path: &Path, color: ColorRgba, width: f32) {
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(to_skia_color(color));
    let stroke = Stroke {
        width,
        ..Stroke::default()
    };
    pixmap.stroke_path(path, &paint, &stroke, Transform::identity(), None);
}

fn fill_circle(pixmap: &mut Pixmap, cx: f32, cy: f32, r: f32, color: ColorRgba) {
    let Some(path) = PathBuilder::from_circle(cx, cy, r) else {
        return;
    };
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(to_skia_color(color));
    pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_hud_layout_clamps_fullscreen_border_and_formats_timer() {
        let screen = RectI32::new(0, 0, 3840, 2160);
        let sub = RectI32::new(400, 300, 1200, 800);
        let border = compute_border_rect(sub, screen, 14);
        assert_eq!(border, RectI32::new(386, 286, 1228, 828));

        let full_border = compute_border_rect(screen, screen, 14);
        assert_eq!(full_border, screen);

        let work = RectI32::new(0, 0, 3840, 2052);
        let ctrl = compute_control_rect(screen, work, 2.25);
        assert!(ctrl.x >= work.x);
        assert!(ctrl.right() <= work.right());
        assert!(ctrl.bottom() <= work.bottom());

        let btns = control_buttons(ctrl.width as f32, ctrl.height as f32, 2.25);
        assert_eq!(btns[0].action, RecordHudAction::Cancel);
        assert_eq!(btns[1].action, RecordHudAction::Stop);
        assert!(btns[0].x + btns[0].w < btns[1].x);

        assert_eq!(format_elapsed(0), "00:00");
        assert_eq!(format_elapsed(8), "00:08");
        assert_eq!(format_elapsed(125), "02:05");
    }

    #[test]
    #[ignore = "manual local Windows 4K/225% visual audit rendering real RecordHudHwnd GDI+Skia output"]
    fn audit_windows_record_hud_visual_variants() {
        use std::sync::Arc;
        use pinex_core::image_buf::RgbaBuffer;
        use windows::Win32::Graphics::Gdi::{GetDC, GetDIBits, ReleaseDC};

        let dpi_scale = 2.25_f32;
        let card_w = scale_i32(CONTROL_W, dpi_scale) as u32;
        let card_h = scale_i32(CONTROL_H, dpi_scale) as u32;
        let pad = 24_u32;
        let gap = 20_u32;
        let variants: Vec<(UiTheme, UiLocale, RecordHudSnapshot, Option<RecordHudAction>)> = vec![
            (
                UiTheme::Light,
                UiLocale::ZhCn,
                RecordHudSnapshot {
                    elapsed_secs: 8,
                    format_label: "MP4".to_string(),
                    fps: 30,
                    width: 1920,
                    height: 1080,
                    finalizing: false,
                },
                Some(RecordHudAction::Stop),
            ),
            (
                UiTheme::Dark,
                UiLocale::ZhCn,
                RecordHudSnapshot {
                    elapsed_secs: 9,
                    format_label: "MP4".to_string(),
                    fps: 30,
                    width: 2560,
                    height: 1440,
                    finalizing: false,
                },
                None,
            ),
            (
                UiTheme::Dark,
                UiLocale::En,
                RecordHudSnapshot {
                    elapsed_secs: 84,
                    format_label: "GIF".to_string(),
                    fps: 15,
                    width: 1280,
                    height: 720,
                    finalizing: false,
                },
                Some(RecordHudAction::Cancel),
            ),
            (
                UiTheme::Light,
                UiLocale::ZhCn,
                RecordHudSnapshot {
                    elapsed_secs: 12,
                    format_label: "MP4".to_string(),
                    fps: 30,
                    width: 1920,
                    height: 1080,
                    finalizing: true,
                },
                None,
            ),
        ];

        let canvas_w = card_w + pad * 2;
        let canvas_h = pad * 2
            + (variants.len() as u32) * card_h
            + ((variants.len().saturating_sub(1)) as u32) * gap;
        let mut canvas = vec![0_u8; (canvas_w as usize) * (canvas_h as usize) * 4];
        for px in canvas.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[0x1E, 0x29, 0x3B, 0xFF]);
        }

        let screen_dc = unsafe { GetDC(None) };
        let mem_dc = unsafe { CreateCompatibleDC(Some(screen_dc)) };
        let bmp = unsafe { CreateCompatibleBitmap(screen_dc, card_w as i32, card_h as i32) };
        let old = unsafe { SelectObject(mem_dc, HGDIOBJ(bmp.0)) };

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: card_w as i32,
                biHeight: -(card_h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0_u8; (card_w as usize) * (card_h as usize) * 4];

        for (idx, (theme, locale, snap, hovered)) in variants.into_iter().enumerate() {
            let mut st = ControlHwndState {
                snapshot: snap,
                palette: HudPalette::for_platform(UiPlatform::Windows, theme),
                theme,
                locale,
                dpi_scale,
                hovered,
                tracking_leave: false,
                dragging: false,
                drag_offset: PointI32::new(0, 0),
                callback: Arc::new(|_| {}),
                scratch_bgra: Vec::new(),
            };
            paint_control_bar(mem_dc, &mut st, card_w, card_h);
            let lines = unsafe {
                GetDIBits(
                    mem_dc,
                    bmp,
                    0,
                    card_h,
                    Some(bgra.as_mut_ptr().cast::<c_void>()),
                    &mut bmi,
                    DIB_RGB_COLORS,
                )
            };
            assert_eq!(lines as u32, card_h);

            let dst_y0 = pad + (idx as u32) * (card_h + gap);
            for y in 0..card_h {
                for x in 0..card_w {
                    let s_off = ((y * card_w + x) as usize) * 4;
                    let d_off = (((dst_y0 + y) * canvas_w + (pad + x)) as usize) * 4;
                    canvas[d_off] = bgra[s_off + 2];
                    canvas[d_off + 1] = bgra[s_off + 1];
                    canvas[d_off + 2] = bgra[s_off];
                    canvas[d_off + 3] = 255;
                }
            }
        }

        unsafe {
            SelectObject(mem_dc, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
        }

        let buf = RgbaBuffer::from_raw(canvas_w, canvas_h, canvas).expect("audit canvas");
        let png = buf.encode_png().expect("encode audit png");
        let out_path = std::env::var("PINEX_RECORD_HUD_AUDIT_PNG").unwrap_or_else(|_| {
            std::env::temp_dir()
                .join("pinex-record-hud-audit.png")
                .to_string_lossy()
                .into_owned()
        });
        std::fs::write(&out_path, png).expect("write audit png");
        println!("Wrote Record HUD visual audit PNG to {out_path}");
    }
}
