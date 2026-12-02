//! Native Windows Win32 zero-WebView transient feedback toast (`FeedbackToastHwnd`).
//!
//! Displays non-blocking, click-through, non-activating Fluent confirmation pills after Copy,
//! Quick Save, Save As, and HEX Color Pick actions so users get immediate visual reassurance
//! without ever delaying `Ctrl+V` or stealing window focus. Auto-fades and destroys itself after
//! ~1.35s so zero memory remains resident.

#![cfg(target_os = "windows")]

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Once;
use std::time::Instant;

use pinex_canvas::doc::ColorRgba;
use pinex_core::geometry::{PointI32, RectI32};
use tiny_skia::{Color, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, DIB_RGB_COLORS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DeleteDC, DeleteObject, DrawTextW, DT_CALCRECT,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, EndPaint, FF_SWISS,
    FW_NORMAL, FW_SEMIBOLD, GetDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS, PAINTSTRUCT, ReleaseDC,
    SRCCOPY, SelectObject, SetBkMode, SetDIBitsToDevice, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetClientRect, GetWindowLongPtrW, IsWindow, KillTimer, LWA_ALPHA, RegisterClassW,
    SW_SHOWNOACTIVATE, SetLayeredWindowAttributes, SetTimer, SetWindowDisplayAffinity,
    SetWindowLongPtrW, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WM_ERASEBKGND, WM_NCDESTROY, WM_PAINT,
    WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::events::{FeedbackToastKind, FeedbackToastPayload};
use crate::toolbar::UiTheme;
use crate::windows::overlay_hud::{fill_circle, fill_rect_color, stroke_circle, to_skia_color};

const TOAST_CLASS: PCWSTR = w!("PinexFeedbackToastClass");
const TIMER_TOAST_TICK: usize = 1;
const TICK_INTERVAL_MS: u32 = 16;
const HOLD_MS: u64 = 1050;
const FADE_MS: u64 = 320;
const TOTAL_MS: u64 = HOLD_MS + FADE_MS;
const TOAST_HEIGHT_LOGICAL: i32 = 40;
const TOAST_MIN_W_LOGICAL: i32 = 176;
const TOAST_MAX_W_LOGICAL: i32 = 460;
const SCREEN_MARGIN_LOGICAL: i32 = 16;

static REGISTER_TOAST_CLASS: Once = Once::new();

#[inline]
fn scale_i32(logical: i32, dpi_scale: f32) -> i32 {
    ((logical as f32) * dpi_scale).round().max(1.0) as i32
}

#[inline]
fn scale_f32(logical: f32, dpi_scale: f32) -> f32 {
    logical * dpi_scale
}

#[derive(Clone, Copy)]
struct ToastColors {
    canvas: ColorRgba,
    ink: ColorRgba,
    muted: ColorRgba,
    success_fg: ColorRgba,
    success_soft: ColorRgba,
    error_fg: ColorRgba,
    error_soft: ColorRgba,
    swatch_ring: ColorRgba,
}

impl ToastColors {
    fn for_theme(theme: UiTheme) -> Self {
        match theme {
            UiTheme::Light => Self {
                canvas: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0xFF),
                ink: ColorRgba::rgba(0x1A, 0x1A, 0x1C, 0xFF),
                muted: ColorRgba::rgba(0x5E, 0x64, 0x6E, 0xFF),
                success_fg: ColorRgba::rgba(0x05, 0x96, 0x69, 0xFF),
                success_soft: ColorRgba::rgba(0x10, 0xB9, 0x81, 0x26),
                error_fg: ColorRgba::rgba(0xC4, 0x2B, 0x1C, 0xFF),
                error_soft: ColorRgba::rgba(0xC4, 0x2B, 0x1C, 0x20),
                swatch_ring: ColorRgba::rgba(0x00, 0x00, 0x00, 0x38),
            },
            UiTheme::Dark => Self {
                canvas: ColorRgba::rgba(0x2B, 0x2B, 0x2E, 0xFF),
                ink: ColorRgba::rgba(0xF5, 0xF6, 0xF8, 0xFF),
                muted: ColorRgba::rgba(0xA6, 0xAC, 0xB8, 0xFF),
                success_fg: ColorRgba::rgba(0x34, 0xD3, 0x99, 0xFF),
                success_soft: ColorRgba::rgba(0x10, 0xB9, 0x81, 0x34),
                error_fg: ColorRgba::rgba(0xFF, 0x99, 0xA4, 0xFF),
                error_soft: ColorRgba::rgba(0xFF, 0x99, 0xA4, 0x28),
                swatch_ring: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0x55),
            },
        }
    }
}

struct ToastState {
    payload: FeedbackToastPayload,
    colors: ToastColors,
    dpi_scale: f32,
    opened_at: Instant,
    title_w: i32,
}

/// Handle to a native Win32 zero-WebView transient feedback toast window.
pub struct FeedbackToastHwnd {
    hwnd: HWND,
}

impl FeedbackToastHwnd {
    /// Opens a click-through, non-activating Fluent feedback toast anchored near `payload.anchor_region`.
    pub fn show(
        payload: FeedbackToastPayload,
        screen_bounds: RectI32,
        theme: UiTheme,
    ) -> Result<Self, String> {
        ensure_class_registered();
        let hinstance = unsafe { GetModuleHandleW(None) }
            .map_err(|err| format!("GetModuleHandleW failed: {err}"))?;

        let anchor_center = PointI32::new(
            payload.anchor_region.x + payload.anchor_region.width / 2,
            payload.anchor_region.y + payload.anchor_region.height / 2,
        );
        let dpi_scale = (pinex_capture::windows::dpi_scale_for_point(anchor_center) as f32)
            .clamp(1.0, 4.0);
        let work_area = resolve_work_area(payload.anchor_region, screen_bounds);

        let title_font_px = scale_i32(13, dpi_scale);
        let detail_font_px = scale_i32(12, dpi_scale);
        let title_w = measure_text_px(&payload.title, title_font_px, true);
        let detail_text = payload
            .detail
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|d| format!(" \u{00B7} {d}"));
        let detail_w = detail_text
            .as_deref()
            .map_or(0, |d| measure_text_px(d, detail_font_px, false));

        let pad_left = scale_i32(12, dpi_scale);
        let icon_d = scale_i32(20, dpi_scale);
        let icon_gap = scale_i32(9, dpi_scale);
        let pad_right = scale_i32(14, dpi_scale);
        let content_w = pad_left + icon_d + icon_gap + title_w + detail_w + pad_right;
        let min_w = scale_i32(TOAST_MIN_W_LOGICAL, dpi_scale);
        let max_w = scale_i32(TOAST_MAX_W_LOGICAL, dpi_scale)
            .min((work_area.width - scale_i32(SCREEN_MARGIN_LOGICAL, dpi_scale) * 2).max(min_w));
        let toast_w = content_w.clamp(min_w, max_w.max(min_w));
        let toast_h = scale_i32(TOAST_HEIGHT_LOGICAL, dpi_scale);
        let rect = compute_toast_rect(payload.anchor_region, work_area, toast_w, toast_h, dpi_scale);

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE,
                TOAST_CLASS,
                w!("Pinex Feedback"),
                WS_POPUP,
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
        }
        .map_err(|err| format!("CreateWindowExW(feedback toast) failed: {err}"))?;

        let state = Box::new(ToastState {
            payload,
            colors: ToastColors::for_theme(theme),
            dpi_scale,
            opened_at: Instant::now(),
            title_w,
        });

        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
            let pref = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                std::ptr::from_ref(&pref).cast::<c_void>(),
                size_of::<windows::Win32::Graphics::Dwm::DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            );
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 248, LWA_ALPHA);
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = SetTimer(Some(hwnd), TIMER_TOAST_TICK, TICK_INTERVAL_MS, None);
        }

        Ok(Self { hwnd })
    }

    /// Immediately closes and destroys the toast if it has not already auto-dismissed.
    pub fn close(&mut self) {
        if !self.hwnd.is_invalid() {
            unsafe {
                if IsWindow(Some(self.hwnd)).as_bool() {
                    let _ = KillTimer(Some(self.hwnd), TIMER_TOAST_TICK);
                    let _ = DestroyWindow(self.hwnd);
                }
            }
            self.hwnd = HWND(std::ptr::null_mut());
        }
    }
}

impl Drop for FeedbackToastHwnd {
    fn drop(&mut self) {
        self.close();
    }
}

fn ensure_class_registered() {
    REGISTER_TOAST_CLASS.call_once(|| {
        let Ok(hinstance) = (unsafe { GetModuleHandleW(None) }) else {
            return;
        };
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(toast_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: TOAST_CLASS,
            ..Default::default()
        };
        let _ = unsafe { RegisterClassW(&wc) };
    });
}

fn resolve_work_area(region: RectI32, fallback: RectI32) -> RectI32 {
    let areas = pinex_capture::windows::list_work_areas();
    let cx = region.x + region.width / 2;
    let cy = region.y + region.height / 2;
    areas
        .into_iter()
        .find(|r| cx >= r.x && cy >= r.y && cx < r.right() && cy < r.bottom())
        .unwrap_or(fallback)
}

/// Computes the screen-clamped position for the feedback toast near `anchor_region`.
///
/// Prefers placing the pill cleanly below `anchor_region` centered horizontally; if that would
/// cross the taskbar or monitor bottom, anchors inside the lower portion of `anchor_region`
/// (or near the bottom-center of `work_area` for oversized captures).
#[must_use]
pub fn compute_toast_rect(
    anchor_region: RectI32,
    work_area: RectI32,
    toast_w: i32,
    toast_h: i32,
    dpi_scale: f32,
) -> RectI32 {
    let margin = scale_i32(SCREEN_MARGIN_LOGICAL, dpi_scale);
    let gap = scale_i32(14, dpi_scale);
    let min_x = work_area.x + margin;
    let max_x = (work_area.right() - margin - toast_w).max(min_x);
    let min_y = work_area.y + margin;
    let max_y = (work_area.bottom() - margin - toast_h).max(min_y);

    let x = if anchor_region.width > 0 {
        (anchor_region.x + (anchor_region.width - toast_w) / 2).clamp(min_x, max_x)
    } else {
        (work_area.x + (work_area.width - toast_w) / 2).clamp(min_x, max_x)
    };

    let y = if anchor_region.height > 0 {
        let below = anchor_region.bottom() + gap;
        if below <= max_y {
            below.clamp(min_y, max_y)
        } else {
            let inside_bottom = anchor_region.bottom() - toast_h - scale_i32(18, dpi_scale);
            inside_bottom.clamp(min_y, max_y)
        }
    } else {
        (work_area.bottom() - toast_h - scale_i32(28, dpi_scale)).clamp(min_y, max_y)
    };

    RectI32::new(x, y, toast_w, toast_h)
}

/// Computes layered window opacity (`0..=248`) for elapsed milliseconds since toast open.
#[must_use]
pub fn compute_toast_alpha(elapsed_ms: u64) -> Option<u8> {
    if elapsed_ms >= TOTAL_MS {
        return None;
    }
    if elapsed_ms <= HOLD_MS {
        return Some(248);
    }
    let t = ((elapsed_ms - HOLD_MS) as f32 / (FADE_MS as f32)).clamp(0.0, 1.0);
    // Smooth ease-out fade.
    let remain = 1.0 - t;
    let eased = remain * remain;
    Some((248.0 * eased).round().clamp(0.0, 248.0) as u8)
}

fn create_toast_font(height_px: i32, semibold: bool) -> HFONT {
    let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
    let weight = if semibold {
        FW_SEMIBOLD.0 as i32
    } else {
        FW_NORMAL.0 as i32
    };
    unsafe {
        CreateFontW(
            -height_px.max(10),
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

fn measure_text_px(text: &str, font_px: i32, semibold: bool) -> i32 {
    if text.is_empty() {
        return 0;
    }
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return (text.chars().count() as i32) * (font_px / 2).max(6);
        }
        let font = create_toast_font(font_px, semibold);
        let old = if !font.is_invalid() {
            Some(SelectObject(screen_dc, HGDIOBJ(font.0)))
        } else {
            None
        };
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut rc = RECT::default();
        let _ = DrawTextW(
            screen_dc,
            &mut wide,
            &mut rc,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
        );
        if let Some(prev) = old {
            let _ = SelectObject(screen_dc, prev);
        }
        if !font.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(font.0));
        }
        let _ = ReleaseDC(None, screen_dc);
        (rc.right - rc.left).max(1)
    }
}

unsafe extern "system" fn toast_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut ToastState;
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_TIMER if !ptr.is_null() && wparam.0 == TIMER_TOAST_TICK => {
            let elapsed = unsafe { (*ptr).opened_at.elapsed().as_millis() as u64 };
            match compute_toast_alpha(elapsed) {
                Some(alpha) => {
                    unsafe {
                        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
                    }
                }
                None => unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_TOAST_TICK);
                    let _ = DestroyWindow(hwnd);
                },
            }
            LRESULT(0)
        }
        WM_PAINT if !ptr.is_null() => {
            let st = unsafe { &*ptr };
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            let mut rc = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut rc) };
            let w = (rc.right - rc.left).max(1) as u32;
            let h = (rc.bottom - rc.top).max(1) as u32;
            paint_toast(hdc, w, h, st);
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            if !ptr.is_null() {
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn paint_toast(hdc: windows::Win32::Graphics::Gdi::HDC, w: u32, h: u32, st: &ToastState) {
    let Some(mut pm) = Pixmap::new(w, h) else {
        return;
    };
    let s = st.dpi_scale;
    let w_f = w as f32;
    let h_f = h as f32;
    let mut view = pm.as_mut();

    fill_rect_color(&mut view, 0.0, 0.0, w_f, h_f, to_skia_color(st.colors.canvas));

    // Leading status icon (emerald check, sampled color swatch, or error cross).
    let pad_left = scale_f32(12.0, s);
    let icon_r = scale_f32(10.0, s);
    let icon_cx = pad_left + icon_r;
    let icon_cy = h_f * 0.5;
    match st.payload.kind {
        FeedbackToastKind::Success => {
            fill_circle(&mut view, icon_cx, icon_cy, icon_r, to_skia_color(st.colors.success_soft));
            let mut pb = PathBuilder::new();
            pb.move_to(icon_cx - 4.2 * s, icon_cy + 0.3 * s);
            pb.line_to(icon_cx - 1.1 * s, icon_cy + 3.4 * s);
            pb.line_to(icon_cx + 4.5 * s, icon_cy - 3.0 * s);
            if let Some(path) = pb.finish() {
                let mut paint = Paint::default();
                paint.set_color(to_skia_color(st.colors.success_fg));
                paint.anti_alias = true;
                let stroke = Stroke {
                    width: scale_f32(2.0, s).max(1.6),
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                view.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        FeedbackToastKind::ColorSwatch([r, g, b]) => {
            fill_circle(
                &mut view,
                icon_cx,
                icon_cy,
                scale_f32(8.5, s),
                Color::from_rgba8(r, g, b, 255),
            );
            stroke_circle(
                &mut view,
                icon_cx,
                icon_cy,
                scale_f32(8.5, s),
                scale_f32(1.2, s).max(1.0),
                to_skia_color(st.colors.swatch_ring),
            );
        }
        FeedbackToastKind::Error => {
            fill_circle(&mut view, icon_cx, icon_cy, icon_r, to_skia_color(st.colors.error_soft));
            let mut pb = PathBuilder::new();
            pb.move_to(icon_cx - 3.5 * s, icon_cy - 3.5 * s);
            pb.line_to(icon_cx + 3.5 * s, icon_cy + 3.5 * s);
            pb.move_to(icon_cx + 3.5 * s, icon_cy - 3.5 * s);
            pb.line_to(icon_cx - 3.5 * s, icon_cy + 3.5 * s);
            if let Some(path) = pb.finish() {
                let mut paint = Paint::default();
                paint.set_color(to_skia_color(st.colors.error_fg));
                paint.anti_alias = true;
                let stroke = Stroke {
                    width: scale_f32(1.8, s).max(1.5),
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                view.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
    }

    // Swizzle RGBA -> BGRA for GDI blitting.
    let src = pm.data();
    let mut bgra = vec![0u8; src.len()];
    for (d, p) in bgra.as_chunks_mut::<4>().0.iter_mut().zip(src.as_chunks::<4>().0.iter()) {
        d[0] = p[2];
        d[1] = p[1];
        d[2] = p[0];
        d[3] = 255;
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
        let mem_bmp = CreateCompatibleBitmap(hdc, w as i32, h as i32);
        let old_bmp = SelectObject(mem_dc, HGDIOBJ(mem_bmp.0));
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
            bgra.as_ptr().cast::<c_void>(),
            &bmi,
            DIB_RGB_COLORS,
        );

        let _ = SetBkMode(mem_dc, TRANSPARENT);
        let text_x = scale_i32(12 + 20 + 9, s);
        let pad_right = scale_i32(14, s);
        let right_edge = (w as i32 - pad_right).max(text_x + 24);

        let title_font = create_toast_font(scale_i32(13, s), true);
        let old_font = SelectObject(mem_dc, HGDIOBJ(title_font.0));
        let title_col = COLORREF(
            u32::from(st.colors.ink.r)
                | (u32::from(st.colors.ink.g) << 8)
                | (u32::from(st.colors.ink.b) << 16),
        );
        let _ = SetTextColor(mem_dc, title_col);
        let title_right = (text_x + st.title_w + scale_i32(2, s)).min(right_edge);
        let mut title_rc = RECT {
            left: text_x,
            top: 0,
            right: title_right,
            bottom: h as i32,
        };
        let mut title_wide: Vec<u16> = st.payload.title.encode_utf16().collect();
        let _ = DrawTextW(
            mem_dc,
            &mut title_wide,
            &mut title_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(mem_dc, old_font);
        let _ = DeleteObject(HGDIOBJ(title_font.0));

        if let Some(detail) = st.payload.detail.as_deref().filter(|d| !d.trim().is_empty())
            && title_right + scale_i32(16, s) < right_edge
        {
            let detail_str = format!(" \u{00B7} {detail}");
            let detail_font = create_toast_font(scale_i32(12, s), false);
            let old_df = SelectObject(mem_dc, HGDIOBJ(detail_font.0));
            let detail_col = COLORREF(
                u32::from(st.colors.muted.r)
                    | (u32::from(st.colors.muted.g) << 8)
                    | (u32::from(st.colors.muted.b) << 16),
            );
            let _ = SetTextColor(mem_dc, detail_col);
            let mut detail_rc = RECT {
                left: title_right,
                top: 0,
                right: right_edge,
                bottom: h as i32,
            };
            let mut detail_wide: Vec<u16> = detail_str.encode_utf16().collect();
            let _ = DrawTextW(
                mem_dc,
                &mut detail_wide,
                &mut detail_rc,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            SelectObject(mem_dc, old_df);
            let _ = DeleteObject(HGDIOBJ(detail_font.0));
        }

        let _ = BitBlt(hdc, 0, 0, w as i32, h as i32, Some(mem_dc), 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(HGDIOBJ(mem_bmp.0));
        let _ = DeleteDC(mem_dc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_toast_rect_anchors_below_or_clamps_inside_work_area() {
        let work_4k = RectI32::new(0, 0, 3840, 2052);
        let sel = RectI32::new(1000, 400, 800, 500);
        let below = compute_toast_rect(sel, work_4k, 560, 90, 2.25);
        assert!(below.y > sel.bottom());
        assert!(below.bottom() <= work_4k.bottom());
        assert!(below.x >= work_4k.x && below.right() <= work_4k.right());

        // Selection touching taskbar -> anchors inside bottom of selection instead of off-screen.
        let near_bottom = RectI32::new(1000, 1200, 800, 840);
        let inside = compute_toast_rect(near_bottom, work_4k, 560, 90, 2.25);
        assert!(inside.bottom() <= work_4k.bottom());
        assert!(inside.y >= work_4k.y);
    }

    #[test]
    fn compute_toast_alpha_holds_then_fades_smoothly_to_dismiss() {
        assert_eq!(compute_toast_alpha(0), Some(248));
        assert_eq!(compute_toast_alpha(HOLD_MS), Some(248));
        let mid = compute_toast_alpha(HOLD_MS + FADE_MS / 2).expect("fading");
        assert!(mid > 0 && mid < 200);
        assert_eq!(compute_toast_alpha(TOTAL_MS), None);
    }
}
