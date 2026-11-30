//! Native Windows Win32 zero-WebView live Scroll Capture HUD (`ScrollHudHwnd`).
//!
//! Renders three lightweight borderless topmost HWNDs (all protected with
//! `WDA_EXCLUDEFROMCAPTURE` so GDI / WGC captures never include the HUD):
//! 1. Click-through emerald capture border framed 6px outside the selected scroll region.
//! 2. Non-activating Fluent control pill anchored inside `MONITORINFO.rcWork` (above Taskbar),
//!    showing live stitched height, frame count, Auto/Pause, Pin, Save, Cancel, and Done/Copy.
//! 3. Click-through floating side preview strip showing the stitched long screenshot growing live.

#![cfg(target_os = "windows")]

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Once;

use pinex_canvas::doc::ColorRgba;
use pinex_core::geometry::{PointI32, RectI32};
use pinex_core::image_buf::RgbaBuffer;
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, Transform,
};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DIB_RGB_COLORS, DEFAULT_CHARSET, DEFAULT_PITCH, DeleteDC, DeleteObject,
    DrawTextW, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, EndPaint, FF_SWISS,
    FW_MEDIUM, FW_SEMIBOLD, FillRect, HDC, HFONT, HGDIOBJ, InvalidateRect, LineTo, MoveToEx,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, SelectObject, SetBkMode, SetDIBitsToDevice,
    SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE, VK_RETURN, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetClientRect, GetWindowLongPtrW, IDC_ARROW, IDC_HAND, LWA_COLORKEY, LoadCursorW,
    MA_NOACTIVATE, RegisterClassW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SetCursor,
    SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, WDA_EXCLUDEFROMCAPTURE, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCDESTROY, WM_PAINT, WM_SETCURSOR, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::events::{ScrollHudAction, ScrollHudCallback, ScrollHudSnapshot};
use crate::toolbar::{HudPalette, UiLocale, UiPlatform, UiTheme};

const FRAME_OUTSET: i32 = 6;
const CONTROL_W: i32 = 486;
const CONTROL_H: i32 = 42;
const PREVIEW_W: i32 = 168;
const PREVIEW_HEADER_H: i32 = 26;
const SCREEN_MARGIN: i32 = 10;
const COLORKEY_MAGENTA: u32 = 0x00FF_00FF;
const WM_MOUSELEAVE: u32 = 0x02A3;

fn scale_i32(logical: i32, dpi_scale: f32) -> i32 {
    ((logical as f32) * dpi_scale).round().max(1.0) as i32
}

fn scale_f32(logical: f32, dpi_scale: f32) -> f32 {
    logical * dpi_scale
}

const FRAME_CLASS: PCWSTR = w!("PinexScrollBorderClass");
const CONTROL_CLASS: PCWSTR = w!("PinexScrollControlClass");
const PREVIEW_CLASS: PCWSTR = w!("PinexScrollPreviewClass");

static REGISTER_SCROLL_HUD_CLASSES: Once = Once::new();

#[derive(Clone, Copy)]
struct HudBtn {
    action: ScrollHudAction,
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
    snapshot: ScrollHudSnapshot,
    palette: HudPalette,
    locale: UiLocale,
    dpi_scale: f32,
    hovered: Option<ScrollHudAction>,
    tracking_leave: bool,
    callback: ScrollHudCallback,
    scratch_bgra: Vec<u8>,
}

struct PreviewHwndState {
    stitched_width: u32,
    stitched_height: u32,
    frames_stitched: u32,
    locale: UiLocale,
    dpi_scale: f32,
    preview_rgba: Option<RgbaBuffer>,
    scratch_bgra: Vec<u8>,
}

/// Native Win32 live Scroll Capture HUD handle (border + control pill + side preview strip).
pub struct ScrollHudHwnd {
    frame_hwnd: HWND,
    control_hwnd: HWND,
    preview_hwnd: HWND,
    control_rect: RectI32,
}

impl ScrollHudHwnd {
    /// Opens the live scroll capture border, non-activating control pill, and growing side preview.
    pub fn open(
        region: RectI32,
        screen_bounds: RectI32,
        initial: ScrollHudSnapshot,
        theme: UiTheme,
        locale: UiLocale,
        callback: ScrollHudCallback,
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

        // 1. Click-through emerald border framed outside the scroll capture region.
        let border_rect = RectI32::new(
            region.x - outset,
            region.y - outset,
            (region.width + outset * 2).max(16),
            (region.height + outset * 2).max(16),
        );
        let frame_hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT,
                FRAME_CLASS,
                w!("Pinex Scroll Border"),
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
        .map_err(|err| format!("CreateWindowExW(frame) failed: {err}"))?;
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

        // 2. Non-activating Fluent control pill anchored inside monitor work area (above Taskbar).
        let ctrl_rect = compute_control_rect(region, safe_bounds, dpi_scale);
        let control_hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CONTROL_CLASS,
                w!("Pinex Scroll Control"),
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
            format!("CreateWindowExW(control) failed: {err}")
        })?;
        let ctrl_state = Box::new(ControlHwndState {
            snapshot: initial.clone(),
            palette,
            locale,
            dpi_scale,
            hovered: None,
            tracking_leave: false,
            callback,
            scratch_bgra: Vec::new(),
        });
        unsafe {
            SetWindowLongPtrW(control_hwnd, GWLP_USERDATA, Box::into_raw(ctrl_state) as isize);
            apply_dwm_round_corners(control_hwnd);
            let _ = SetWindowDisplayAffinity(control_hwnd, WDA_EXCLUDEFROMCAPTURE);
            let _ = ShowWindow(control_hwnd, SW_SHOWNOACTIVATE);
        }

        // 3. Click-through live side preview strip beside the scroll region (above Taskbar).
        let prev_rect = compute_preview_rect(region, safe_bounds, ctrl_rect, dpi_scale);
        let preview_hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                PREVIEW_CLASS,
                w!("Pinex Scroll Preview"),
                WS_POPUP,
                prev_rect.x,
                prev_rect.y,
                prev_rect.width,
                prev_rect.height,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
        }
        .map_err(|err| {
            unsafe {
                let _ = DestroyWindow(control_hwnd);
                let _ = DestroyWindow(frame_hwnd);
            }
            format!("CreateWindowExW(preview) failed: {err}")
        })?;
        let prev_state = Box::new(PreviewHwndState {
            stitched_width: initial.stitched_width,
            stitched_height: initial.stitched_height,
            frames_stitched: initial.frames_stitched,
            locale,
            dpi_scale,
            preview_rgba: None,
            scratch_bgra: Vec::new(),
        });
        unsafe {
            SetWindowLongPtrW(preview_hwnd, GWLP_USERDATA, Box::into_raw(prev_state) as isize);
            apply_dwm_round_corners(preview_hwnd);
            let _ = SetWindowDisplayAffinity(preview_hwnd, WDA_EXCLUDEFROMCAPTURE);
            let _ = ShowWindow(preview_hwnd, SW_SHOWNOACTIVATE);
        }

        Ok(Self {
            frame_hwnd,
            control_hwnd,
            preview_hwnd,
            control_rect: ctrl_rect,
        })
    }

    /// Returns the interactive control bar rect in screen coordinates.
    #[must_use]
    pub fn control_rect(&self) -> RectI32 {
        self.control_rect
    }

    /// Returns Win32 HWND handles cast to `u32` (Windows also excludes them via `WDA_EXCLUDEFROMCAPTURE`).
    #[must_use]
    pub fn window_numbers(&self) -> Vec<u32> {
        [self.frame_hwnd, self.control_hwnd, self.preview_hwnd]
            .into_iter()
            .filter(|h| !h.is_invalid())
            .map(|h| h.0 as usize as u32)
            .collect()
    }

    /// Updates live status text, counters, and growing stitched preview image on the UI thread.
    pub fn update(&mut self, snapshot: ScrollHudSnapshot, preview: Option<RgbaBuffer>) {
        if !self.control_hwnd.is_invalid() {
            let ptr = unsafe { GetWindowLongPtrW(self.control_hwnd, GWLP_USERDATA) }
                as *mut ControlHwndState;
            if !ptr.is_null() {
                unsafe {
                    (*ptr).snapshot = snapshot.clone();
                    let _ = InvalidateRect(Some(self.control_hwnd), None, false);
                }
            }
        }
        if !self.preview_hwnd.is_invalid() {
            let ptr = unsafe { GetWindowLongPtrW(self.preview_hwnd, GWLP_USERDATA) }
                as *mut PreviewHwndState;
            if !ptr.is_null() {
                unsafe {
                    (*ptr).stitched_width = snapshot.stitched_width;
                    (*ptr).stitched_height = snapshot.stitched_height;
                    (*ptr).frames_stitched = snapshot.frames_stitched;
                    if let Some(buf) = preview {
                        (*ptr).preview_rgba = Some(buf);
                    }
                    let _ = InvalidateRect(Some(self.preview_hwnd), None, false);
                }
            }
        }
    }

    /// Destroys all HUD windows and immediately releases any cached preview `RgbaBuffer`.
    pub fn close(&mut self) {
        for hwnd in [
            &mut self.preview_hwnd,
            &mut self.control_hwnd,
            &mut self.frame_hwnd,
        ] {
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

impl Drop for ScrollHudHwnd {
    fn drop(&mut self) {
        self.close();
    }
}

fn ensure_classes_registered() {
    REGISTER_SCROLL_HUD_CLASSES.call_once(|| unsafe {
        let Ok(hinstance) = GetModuleHandleW(None) else {
            return;
        };
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        for (class_name, proc_fn) in [
            (FRAME_CLASS, frame_wnd_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT),
            (CONTROL_CLASS, control_wnd_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT),
            (PREVIEW_CLASS, preview_wnd_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT),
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
    if let Some(area) = areas.iter().find(|r| {
        cx >= r.x && cy >= r.y && cx < r.right() && cy < r.bottom()
    }) {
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

fn compute_control_rect(region: RectI32, screen: RectI32, dpi_scale: f32) -> RectI32 {
    let margin = scale_i32(SCREEN_MARGIN, dpi_scale);
    let ctrl_w = scale_i32(CONTROL_W, dpi_scale).min((screen.width - margin * 2).max(280));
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

fn compute_preview_rect(
    region: RectI32,
    screen: RectI32,
    ctrl_rect: RectI32,
    dpi_scale: f32,
) -> RectI32 {
    let margin = scale_i32(SCREEN_MARGIN, dpi_scale);
    let prev_w = scale_i32(PREVIEW_W, dpi_scale);
    let gap = scale_i32(12, dpi_scale);
    let pad = scale_i32(8, dpi_scale);
    let max_h = (screen.height - margin * 2).max(scale_i32(160, dpi_scale));
    let mut h = region
        .height
        .clamp(scale_i32(200, dpi_scale), scale_i32(540, dpi_scale))
        .min(max_h);
    let right_x = region.right() + gap;
    let left_x = region.x - gap - prev_w;
    let x = if right_x + prev_w <= screen.right() - margin {
        right_x
    } else if left_x >= screen.x + margin {
        left_x
    } else {
        (screen.right() - margin - prev_w).max(screen.x + margin)
    };
    let max_y = (screen.bottom() - margin - h).max(screen.y + margin);
    let mut y = region.y.clamp(screen.y + margin, max_y);
    let horiz_overlap = x < ctrl_rect.right() + pad && x + prev_w > ctrl_rect.x - pad;
    let vert_overlap = y < ctrl_rect.bottom() + pad && y + h > ctrl_rect.y - pad;
    if horiz_overlap && vert_overlap {
        let above_space = ctrl_rect.y - pad - (screen.y + margin);
        if above_space >= scale_i32(150, dpi_scale) {
            h = h.min(above_space);
            y = (ctrl_rect.y - pad - h).max(screen.y + margin);
        }
    }
    RectI32::new(x, y, prev_w, h)
}

fn control_buttons(total_w: f32, total_h: f32, dpi_scale: f32) -> [HudBtn; 5] {
    let h = scale_f32(28.0, dpi_scale);
    let y = (total_h - h) * 0.5;
    let gap = scale_f32(5.0, dpi_scale);
    let pad_r = scale_f32(8.0, dpi_scale);

    let copy_w = scale_f32(34.0, dpi_scale);
    let cancel_w = scale_f32(28.0, dpi_scale);
    let save_w = scale_f32(46.0, dpi_scale);
    let pin_w = scale_f32(46.0, dpi_scale);
    let auto_w = scale_f32(50.0, dpi_scale);

    let copy_x = total_w - pad_r - copy_w;
    let cancel_x = copy_x - gap - cancel_w;
    let save_x = cancel_x - gap - save_w;
    let pin_x = save_x - gap - pin_w;
    let auto_x = pin_x - gap - auto_w;

    [
        HudBtn {
            action: ScrollHudAction::ToggleAuto,
            x: auto_x,
            y,
            w: auto_w,
            h,
            primary: false,
        },
        HudBtn {
            action: ScrollHudAction::FinishPin,
            x: pin_x,
            y,
            w: pin_w,
            h,
            primary: false,
        },
        HudBtn {
            action: ScrollHudAction::FinishSave,
            x: save_x,
            y,
            w: save_w,
            h,
            primary: false,
        },
        HudBtn {
            action: ScrollHudAction::Cancel,
            x: cancel_x,
            y,
            w: cancel_w,
            h,
            primary: false,
        },
        HudBtn {
            action: ScrollHudAction::FinishCopy,
            x: copy_x,
            y,
            w: copy_w,
            h,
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
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as f32;
            if new_dpi > 0.0 {
                let next_scale = (new_dpi / 96.0).clamp(1.0, 4.0);
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, next_scale.to_bits() as usize as isize);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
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
                // Fill with colorkey magenta so the interior is 100% transparent & click-through.
                let key_brush = CreateSolidBrush(COLORREF(COLORKEY_MAGENTA));
                FillRect(hdc, &rc, key_brush);
                let _ = DeleteObject(HGDIOBJ(key_brush.0));

                // DPI-scaled dark halo + crisp emerald outer border (no AA fringing).
                let halo_w = scale_i32(4, dpi_scale);
                let emerald_w = scale_i32(2, dpi_scale);
                let white_w = scale_i32(3, dpi_scale);
                let inset = (halo_w / 2).max(2);
                let right = (w - 1 - inset).max(inset);
                let bottom = (h - 1 - inset).max(inset);

                let halo_pen = CreatePen(PS_SOLID, halo_w, COLORREF(0x001E_1E1E));
                let emerald_pen = CreatePen(PS_SOLID, emerald_w, COLORREF(0x0081_B910)); // BGR for #10B981
                let white_pen = CreatePen(PS_SOLID, white_w, COLORREF(0x00FF_FFFF));

                let old_pen = SelectObject(hdc, HGDIOBJ(halo_pen.0));
                draw_rect_outline(hdc, inset, inset, right, bottom);
                SelectObject(hdc, HGDIOBJ(emerald_pen.0));
                draw_rect_outline(hdc, inset, inset, right, bottom);

                // Crisp white corner brackets.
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
                let _ = DeleteObject(HGDIOBJ(emerald_pen.0));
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
                        (suggested.right - suggested.left).max(120),
                        (suggested.bottom - suggested.top).max(28),
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let cursor_id = if st.hovered.is_some() {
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
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let mut rc = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut rc) };
            let w = (rc.right - rc.left).max(1) as f32;
            let h = (rc.bottom - rc.top).max(1) as f32;
            let next_hover = control_buttons(w, h, st.dpi_scale)
                .iter()
                .find(|b| b.contains(x, y))
                .map(|b| b.action);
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
            if let Some(btn) = control_buttons(w, h, st.dpi_scale)
                .iter()
                .find(|b| b.contains(x, y))
            {
                let cb = st.callback.clone();
                cb(btn.action);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let action = if vk == VK_ESCAPE.0 {
                Some(ScrollHudAction::Cancel)
            } else if vk == VK_RETURN.0 {
                Some(ScrollHudAction::FinishCopy)
            } else if vk == VK_SPACE.0 {
                Some(ScrollHudAction::ToggleAuto)
            } else {
                None
            };
            if let Some(act) = action {
                let cb = st.callback.clone();
                cb(act);
            }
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

unsafe extern "system" fn preview_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PreviewHwndState;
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
                        (suggested.right - suggested.left).max(120),
                        (suggested.bottom - suggested.top).max(28),
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            let mut rc = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut rc) };
            let w = (rc.right - rc.left).max(1) as u32;
            let h = (rc.bottom - rc.top).max(1) as u32;
            paint_preview_strip(hdc, st, w, h);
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
}

fn paint_control_bar(hdc: HDC, st: &mut ControlHwndState, w: u32, h: u32) {
    let Some(mut pixmap) = Pixmap::new(w, h) else {
        return;
    };
    let s = st.dpi_scale;
    let mut texts: Vec<TextRun> = Vec::with_capacity(6);

    // Opaque Fluent card background + border.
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

    // Left emerald/accent live status dot.
    let dot_color = if st.snapshot.at_bottom {
        st.palette.accent
    } else {
        ColorRgba::rgba(0x10, 0xB9, 0x81, 0xFF)
    };
    fill_circle(
        &mut pixmap,
        scale_f32(16.0, s),
        h as f32 * 0.5,
        scale_f32(4.0, s),
        dot_color,
    );

    let buttons = control_buttons(w as f32, h as f32, s);
    let status_x = scale_i32(26, s);
    let status_max_w = (buttons[0].x as i32 - scale_i32(30, s)).max(40);
    texts.push(TextRun {
        text: format_status_text(&st.snapshot, st.locale),
        rect: RectI32::new(status_x, 0, status_max_w, h as i32),
        color: st.palette.ink,
        font_px: scale_i32(13, s),
        semibold: false,
        centered: false,
    });

    let btn_r = scale_f32(5.0, s);
    let btn_stroke = scale_f32(1.0, s).max(1.0);
    for btn in &buttons {
        let hovered = st.hovered == Some(btn.action);
        if btn.primary {
            let fill = if hovered {
                ColorRgba::rgba(0x05, 0x96, 0x69, 0xFF)
            } else {
                ColorRgba::rgba(0x10, 0xB9, 0x81, 0xFF)
            };
            fill_round_rect(&mut pixmap, btn.x, btn.y, btn.w, btn.h, btn_r, fill);
            let cx = btn.x + btn.w * 0.5;
            let cy = btn.y + btn.h * 0.5;
            let mut pb = PathBuilder::new();
            pb.move_to(cx - scale_f32(5.2, s), cy + scale_f32(0.5, s));
            pb.line_to(cx - scale_f32(1.4, s), cy + scale_f32(4.3, s));
            pb.line_to(cx + scale_f32(5.6, s), cy - scale_f32(4.0, s));
            if let Some(path) = pb.finish() {
                stroke_path(
                    &mut pixmap,
                    &path,
                    ColorRgba::rgba(255, 255, 255, 255),
                    scale_f32(2.0, s),
                );
            }
            continue;
        }

        if btn.action == ScrollHudAction::Cancel {
            let fg = if hovered {
                fill_round_rect(
                    &mut pixmap,
                    btn.x,
                    btn.y,
                    btn.w,
                    btn.h,
                    btn_r,
                    ColorRgba::rgba(st.palette.danger.r, st.palette.danger.g, st.palette.danger.b, 42),
                );
                st.palette.danger
            } else {
                st.palette.ink
            };
            let cx = btn.x + btn.w * 0.5;
            let cy = btn.y + btn.h * 0.5;
            let arm = scale_f32(4.5, s);
            let mut pb = PathBuilder::new();
            pb.move_to(cx - arm, cy - arm);
            pb.line_to(cx + arm, cy + arm);
            pb.move_to(cx + arm, cy - arm);
            pb.line_to(cx - arm, cy + arm);
            if let Some(path) = pb.finish() {
                stroke_path(&mut pixmap, &path, fg, scale_f32(1.7, s));
            }
            continue;
        }

        let is_active = btn.action == ScrollHudAction::ToggleAuto && st.snapshot.auto_scroll;
        let fg = if is_active {
            fill_round_rect(&mut pixmap, btn.x, btn.y, btn.w, btn.h, btn_r, st.palette.accent);
            st.palette.on_accent
        } else if hovered {
            fill_round_rect(
                &mut pixmap,
                btn.x,
                btn.y,
                btn.w,
                btn.h,
                btn_r,
                st.palette.surface_hover,
            );
            st.palette.ink
        } else {
            stroke_round_rect(
                &mut pixmap,
                btn.x + 0.5,
                btn.y + 0.5,
                (btn.w - 1.0).max(1.0),
                (btn.h - 1.0).max(1.0),
                btn_r,
                ColorRgba::rgba(st.palette.border.r, st.palette.border.g, st.palette.border.b, 140),
                btn_stroke,
            );
            st.palette.ink
        };

        let label = match (btn.action, st.locale) {
            (ScrollHudAction::ToggleAuto, UiLocale::ZhCn) => {
                if st.snapshot.auto_scroll {
                    "\u{6682}\u{505c}"
                } else {
                    "\u{81ea}\u{52a8}"
                }
            }
            (ScrollHudAction::ToggleAuto, UiLocale::En) => {
                if st.snapshot.auto_scroll {
                    "Pause"
                } else {
                    "Auto"
                }
            }
            (ScrollHudAction::FinishPin, UiLocale::ZhCn) => "\u{8d34}\u{56fe}",
            (ScrollHudAction::FinishPin, UiLocale::En) => "Pin",
            (ScrollHudAction::FinishSave, UiLocale::ZhCn) => "\u{4fdd}\u{5b58}",
            (ScrollHudAction::FinishSave, UiLocale::En) => "Save",
            _ => "",
        };
        texts.push(TextRun {
            text: label.to_string(),
            rect: RectI32::new(btn.x as i32, btn.y as i32, btn.w as i32, btn.h as i32),
            color: fg,
            font_px: scale_i32(13, s),
            semibold: true,
            centered: true,
        });
    }

    present_pixmap_with_texts(hdc, pixmap.data(), w, h, &texts, &mut st.scratch_bgra);
}

fn paint_preview_strip(hdc: HDC, st: &mut PreviewHwndState, w: u32, h: u32) {
    let Some(mut pixmap) = Pixmap::new(w, h) else {
        return;
    };
    let s = st.dpi_scale;
    let header_px = scale_i32(PREVIEW_HEADER_H, s);
    let pad = scale_i32(6, s);
    pixmap.fill(to_skia_color(ColorRgba::rgba(0x17, 0x1A, 0x1F, 0xFF)));
    stroke_round_rect(
        &mut pixmap,
        0.5,
        0.5,
        (w as f32 - 1.0).max(1.0),
        (h as f32 - 1.0).max(1.0),
        scale_f32(8.0, s),
        ColorRgba::rgba(255, 255, 255, 42),
        scale_f32(1.0, s).max(1.0),
    );

    // Header divider.
    let mut sep = PathBuilder::new();
    sep.move_to(pad as f32, header_px as f32);
    sep.line_to((w as f32 - pad as f32).max(pad as f32), header_px as f32);
    if let Some(path) = sep.finish() {
        stroke_path(
            &mut pixmap,
            &path,
            ColorRgba::rgba(255, 255, 255, 32),
            scale_f32(1.0, s).max(1.0),
        );
    }

    // Dark inner well framing the live full-width preview strip.
    let body_x = pad as u32;
    let body_y = (header_px + pad) as u32;
    let avail_w = (w as i32 - pad * 2).max(1) as f32;
    let avail_h = (h as i32 - header_px - pad * 2).max(1) as f32;
    fill_round_rect(
        &mut pixmap,
        body_x as f32,
        body_y as f32,
        avail_w,
        avail_h,
        scale_f32(4.0, s),
        ColorRgba::rgba(0x0B, 0x0D, 0x12, 0xFF),
    );

    // Blit full-width downsampled preview strip inside the body: grows downward while short,
    // and auto-scrolls cleanly to the latest bottom edge once taller than the preview well.
    let mut texts: Vec<TextRun> = Vec::with_capacity(2);
    if let Some(buf) = st.preview_rgba.as_ref() {
        let aspect = buf.width().max(1) as f32 / buf.height().max(1) as f32;
        let full_draw_h = (avail_w / aspect).max(1.0);
        let img_taller = full_draw_h > avail_h + 0.5;
        let total_scaled_h = if st.stitched_width > 0 && st.stitched_height > 0 {
            avail_w * (st.stitched_height as f32 / st.stitched_width as f32)
        } else {
            full_draw_h
        };
        let scrolled_past_top = img_taller || total_scaled_h > avail_h + 1.0;

        let visible_h = full_draw_h.min(avail_h);
        let src_y0 = if img_taller {
            (buf.height() as f32) * (1.0 - avail_h / full_draw_h)
        } else {
            0.0
        };
        let src_y1 = buf.height() as f32;
        let dw = avail_w.round().max(1.0) as u32;
        let dh = visible_h.round().max(1.0) as u32;
        blit_scaled_rgba_bilinear(
            pixmap.data_mut(),
            w,
            h,
            body_x,
            body_y,
            dw,
            dh,
            src_y0,
            src_y1,
            buf,
        );

        if scrolled_past_top {
            for (band_idx, alpha) in [118_u8, 72, 36, 14].into_iter().enumerate() {
                fill_round_rect(
                    &mut pixmap,
                    body_x as f32,
                    body_y as f32 + (band_idx as f32) * 3.5,
                    avail_w,
                    3.6,
                    0.0,
                    ColorRgba::rgba(0x0B, 0x0D, 0x12, alpha),
                );
            }
            let track_pad = 4.0_f32;
            let track_h = (avail_h - track_pad * 2.0).max(14.0);
            let visible_frac = (avail_h / total_scaled_h.max(avail_h)).clamp(0.08, 1.0);
            let thumb_h = (track_h * visible_frac).clamp(16.0, track_h);
            let thumb_x = body_x as f32 + avail_w - 5.5;
            let thumb_y = body_y as f32 + avail_h - track_pad - thumb_h;
            fill_round_rect(
                &mut pixmap,
                thumb_x - 0.75,
                thumb_y - 0.75,
                4.5,
                thumb_h + 1.5,
                2.2,
                ColorRgba::rgba(0, 0, 0, 115),
            );
            fill_round_rect(
                &mut pixmap,
                thumb_x,
                thumb_y,
                3.0,
                thumb_h,
                1.5,
                ColorRgba::rgba(0x29, 0xD1, 0x94, 230),
            );
        }

        stroke_round_rect(
            &mut pixmap,
            body_x as f32,
            body_y as f32,
            avail_w,
            visible_h,
            4.0,
            ColorRgba::rgba(255, 255, 255, 36),
            1.0,
        );
    } else {
        let hint = match st.locale {
            UiLocale::ZhCn => "\u{7b49}\u{5f85}\u{6eda}\u{52a8}...",
            UiLocale::En => "Waiting...",
        };
        texts.push(TextRun {
            text: hint.to_string(),
            rect: RectI32::new(body_x as i32, body_y as i32, avail_w as i32, avail_h as i32),
            color: ColorRgba::rgba(158, 168, 184, 215),
            font_px: scale_i32(12, s),
            semibold: false,
            centered: true,
        });
    }

    let title = match st.locale {
        UiLocale::ZhCn => {
            if st.stitched_height > 0 {
                format!("\u{957f}\u{56fe} {}px", st.stitched_height)
            } else {
                "\u{957f}\u{56fe}\u{9884}\u{89c8}".to_string()
            }
        }
        UiLocale::En => {
            if st.stitched_height > 0 {
                format!("Long {}px", st.stitched_height)
            } else {
                "Preview".to_string()
            }
        }
    };
    texts.push(TextRun {
        text: title,
        rect: RectI32::new(4, 0, (w as i32 - 8).max(1), header_px),
        color: ColorRgba::rgba(245, 247, 250, 245),
        font_px: scale_i32(12, s),
        semibold: true,
        centered: true,
    });

    present_pixmap_with_texts(hdc, pixmap.data(), w, h, &texts, &mut st.scratch_bgra);
}

#[allow(clippy::too_many_arguments)]
fn blit_scaled_rgba_bilinear(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    ox: u32,
    oy: u32,
    dw: u32,
    dh: u32,
    src_y0: f32,
    src_y1: f32,
    src_buf: &RgbaBuffer,
) {
    let sw = src_buf.width();
    let sh = src_buf.height();
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return;
    }
    let src = src_buf.pixels();
    let copy_w = dw.min(dst_w.saturating_sub(ox));
    let copy_h = dh.min(dst_h.saturating_sub(oy));
    let y_span = (src_y1 - src_y0).max(1.0);
    let max_sx = (sw - 1) as f32;
    let max_sy = (sh - 1) as f32;

    for y in 0..copy_h {
        let sy_f = (src_y0 + ((y as f32 + 0.5) * y_span / (dh as f32)) - 0.5).clamp(0.0, max_sy);
        let y0 = sy_f.floor() as usize;
        let y1 = (y0 + 1).min(sh as usize - 1);
        let fy = sy_f - (y0 as f32);
        let dy = (oy + y) as usize;
        for x in 0..copy_w {
            let sx_f = (((x as f32 + 0.5) * (sw as f32) / (dw as f32)) - 0.5).clamp(0.0, max_sx);
            let x0 = sx_f.floor() as usize;
            let x1 = (x0 + 1).min(sw as usize - 1);
            let fx = sx_f - (x0 as f32);

            let i00 = (y0 * sw as usize + x0) * 4;
            let i10 = (y0 * sw as usize + x1) * 4;
            let i01 = (y1 * sw as usize + x0) * 4;
            let i11 = (y1 * sw as usize + x1) * 4;
            let di = (dy * dst_w as usize + (ox + x) as usize) * 4;
            if i11 + 3 < src.len() && di + 3 < dst.len() {
                let w00 = (1.0 - fx) * (1.0 - fy);
                let w10 = fx * (1.0 - fy);
                let w01 = (1.0 - fx) * fy;
                let w11 = fx * fy;
                for c in 0..3 {
                    let v = (src[i00 + c] as f32) * w00
                        + (src[i10 + c] as f32) * w10
                        + (src[i01 + c] as f32) * w01
                        + (src[i11 + c] as f32) * w11;
                    dst[di + c] = v.round().clamp(0.0, 255.0) as u8;
                }
                dst[di + 3] = 255;
            }
        }
    }
}

fn present_pixmap_with_texts(
    hdc: HDC,
    rgba: &[u8],
    w: u32,
    h: u32,
    texts: &[TextRun],
    scratch_bgra: &mut Vec<u8>,
) {
    let expected = (w as usize) * (h as usize) * 4;
    if rgba.len() < expected {
        return;
    }
    scratch_bgra.resize(expected, 0);
    for (dst, src) in scratch_bgra
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(rgba[..expected].as_chunks::<4>().0.iter())
    {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = 255;
    }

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

        let _ = SetBkMode(mem_dc, TRANSPARENT);
        for item in texts {
            let font = create_ui_font(item.font_px, item.semibold);
            let old_font = SelectObject(mem_dc, HGDIOBJ(font.0));
            let colorref = COLORREF(
                u32::from(item.color.r)
                    | (u32::from(item.color.g) << 8)
                    | (u32::from(item.color.b) << 16),
            );
            let _ = SetTextColor(mem_dc, colorref);
            let mut wide: Vec<u16> = item.text.encode_utf16().collect();
            let mut rc = RECT {
                left: item.rect.x,
                top: item.rect.y,
                right: item.rect.right(),
                bottom: item.rect.bottom(),
            };
            let flags = DT_SINGLELINE
                | DT_VCENTER
                | DT_NOPREFIX
                | if item.centered { DT_CENTER } else { DT_LEFT };
            let _ = DrawTextW(mem_dc, &mut wide, &mut rc, flags);
            SelectObject(mem_dc, old_font);
            let _ = DeleteObject(HGDIOBJ(font.0));
        }

        let _ = BitBlt(hdc, 0, 0, w as i32, h as i32, Some(mem_dc), 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem_dc);
    }
}

fn create_ui_font(pixel_height: i32, semibold: bool) -> HFONT {
    let weight = if semibold {
        FW_SEMIBOLD.0 as i32
    } else {
        FW_MEDIUM.0 as i32
    };
    let mut face = [0u16; 32];
    for (dst, ch) in face
        .iter_mut()
        .zip("Segoe UI Variable Text".encode_utf16())
    {
        *dst = ch;
    }
    unsafe {
        CreateFontW(
            -pixel_height,
            0,
            0,
            0,
            weight,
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

fn format_status_text(snap: &ScrollHudSnapshot, locale: UiLocale) -> String {
    let h = snap.stitched_height;
    let f = snap.frames_stitched;
    match locale {
        UiLocale::ZhCn => {
            if !snap.ax_trusted && !snap.auto_scroll && snap.waiting_for_cursor {
                "\u{9700}\u{5f00}\u{542f}\u{8f85}\u{52a9}\u{529f}\u{80fd}\u{6743}\u{9650}".to_string()
            } else if snap.at_bottom {
                format!("\u{5df2}\u{5230}\u{5e95}\u{90e8} \u{00B7} {h}px ({f}\u{5e27})")
            } else if snap.auto_scroll && snap.waiting_for_cursor {
                format!("\u{79fb}\u{5165}\u{6846}\u{5185}\u{505c}\u{7a33}\u{81ea}\u{52a8}\u{6eda} \u{00B7} {h}px")
            } else if snap.auto_scroll {
                format!("\u{81ea}\u{52a8}\u{6eda}\u{52a8} \u{00B7} {h}px ({f}\u{5e27})")
            } else {
                format!("\u{5411}\u{4e0b}\u{6eda}\u{52a8}\u{9875}\u{9762} \u{00B7} {h}px ({f}\u{5e27})")
            }
        }
        UiLocale::En => {
            if !snap.ax_trusted && !snap.auto_scroll && snap.waiting_for_cursor {
                "Accessibility needed".to_string()
            } else if snap.at_bottom {
                format!("End \u{00B7} {h}px ({f}f)")
            } else if snap.auto_scroll && snap.waiting_for_cursor {
                format!("Rest inside \u{00B7} {h}px")
            } else if snap.auto_scroll {
                format!("Auto \u{00B7} {h}px ({f}f)")
            } else {
                format!("Scroll down \u{00B7} {h}px ({f}f)")
            }
        }
    }
}

fn to_skia_color(c: ColorRgba) -> Color {
    Color::from_rgba8(c.r, c.g, c.b, c.a)
}

fn fill_round_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, color: ColorRgba) {
    let Some(path) = round_rect_path(x, y, w, h, r) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(to_skia_color(color));
    paint.anti_alias = true;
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
    let Some(path) = round_rect_path(x, y, w, h, r) else {
        return;
    };
    stroke_path(pixmap, &path, color, width);
}

fn stroke_path(pixmap: &mut Pixmap, path: &Path, color: ColorRgba, width: f32) {
    let mut paint = Paint::default();
    paint.set_color(to_skia_color(color));
    paint.anti_alias = true;
    let stroke = Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    pixmap.stroke_path(path, &paint, &stroke, Transform::identity(), None);
}

fn fill_circle(pixmap: &mut Pixmap, cx: f32, cy: f32, r: f32, color: ColorRgba) {
    let Some(path) = PathBuilder::from_circle(cx, cy, r) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(to_skia_color(color));
    paint.anti_alias = true;
    pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
}

fn round_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let rad = r.min(w * 0.5).min(h * 0.5).max(0.0);
    if rad <= 0.05 {
        return Some(PathBuilder::from_rect(Rect::from_xywh(x, y, w, h)?));
    }
    let k = rad * 0.552_284_8;
    let x1 = x + w;
    let y1 = y + h;
    let mut pb = PathBuilder::new();
    pb.move_to(x + rad, y);
    pb.line_to(x1 - rad, y);
    pb.cubic_to(x1 - rad + k, y, x1, y + rad - k, x1, y + rad);
    pb.line_to(x1, y1 - rad);
    pb.cubic_to(x1, y1 - rad + k, x1 - rad + k, y1, x1 - rad, y1);
    pb.line_to(x + rad, y1);
    pb.cubic_to(x + rad - k, y1, x, y1 - rad + k, x, y1 - rad);
    pb.line_to(x, y + rad);
    pb.cubic_to(x, y + rad - k, x + rad - k, y, x + rad, y);
    pb.close();
    pb.finish()
}
