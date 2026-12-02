//! Native Windows Win32 zero-WebView floating OCR Result sheet (`OcrResultHwnd`).
//!
//! Crisp Fluent `02-fluent-win11` elevated sheet matching the macOS `PinexOcrPanel`:
//! pure white (`#FFFFFF`) light canvas and deep `#222327` dark canvas, subtle header/footer
//! strips with 1px hairlines, dynamic content height, smart Join Lines toggle, and Copy button.

#![cfg(target_os = "windows")]

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Once;

use pinex_canvas::doc::ColorRgba;
use pinex_core::geometry::{PointI32, RectI32};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, Transform,
};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreateSolidBrush, DIB_RGB_COLORS, DEFAULT_CHARSET, DEFAULT_PITCH, DeleteDC, DeleteObject,
    DrawTextW, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, EndPaint, FF_SWISS,
    FW_MEDIUM, FW_NORMAL, FW_SEMIBOLD, HBRUSH, HDC, HFONT, HGDIOBJ, InvalidateRect,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, SRCCOPY, SelectObject, SetBkColor, SetBkMode,
    SetDIBitsToDevice, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_CONTROL, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow,
    ES_AUTOVSCROLL, ES_LEFT, ES_MULTILINE, GWLP_USERDATA, GWLP_WNDPROC, GetClientRect, GetParent,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, HTCAPTION, HTCLIENT, IDC_ARROW,
    IDC_HAND, LoadCursorW, MoveWindow, PostMessageW, RegisterClassW, SW_SHOW, SWP_NOACTIVATE,
    SWP_NOZORDER, SendMessageW, SetCursor, SetWindowDisplayAffinity, SetWindowLongPtrW,
    SetWindowPos, SetWindowTextW, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_CHAR,
    WM_CTLCOLOREDIT, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE,
    WM_NCDESTROY, WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WM_SETFONT, WNDCLASSW, WNDPROC, WS_CHILD,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE, WS_VSCROLL,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::events::{OcrPanelAction, OcrPanelCallback, OcrPanelStatus};
use crate::toolbar::{UiLocale, UiTheme};

const PANEL_W: i32 = 448;
const PANEL_MIN_H: i32 = 216;
const PANEL_MAX_H: i32 = 460;
const HEADER_H: i32 = 38;
const FOOTER_H: i32 = 42;
const SCREEN_MARGIN: i32 = 12;
const WM_MOUSELEAVE: u32 = 0x02A3;
const EM_SETSEL: u32 = 0x00B1;
const WM_APP_OCR_CLOSE: u32 = WM_APP + 11;
const OCR_CLASS: PCWSTR = w!("PinexOcrResultClass");

fn scale_i32(logical: i32, dpi_scale: f32) -> i32 {
    ((logical as f32) * dpi_scale).round().max(1.0) as i32
}

fn scale_f32(logical: f32, dpi_scale: f32) -> f32 {
    logical * dpi_scale
}

static REGISTER_OCR_CLASS: Once = Once::new();

#[derive(Clone, Copy)]
struct SheetColors {
    canvas: ColorRgba,
    chrome_bar: ColorRgba,
    hairline: ColorRgba,
    outer_border: ColorRgba,
    ink: ColorRgba,
    muted: ColorRgba,
    ghost_fill: ColorRgba,
    ghost_hover: ColorRgba,
    ghost_border: ColorRgba,
    accent: ColorRgba,
    accent_hover: ColorRgba,
    on_accent: ColorRgba,
    danger: ColorRgba,
}

impl SheetColors {
    fn for_theme(theme: UiTheme) -> Self {
        match theme {
            UiTheme::Light => Self {
                canvas: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0xFF),
                chrome_bar: ColorRgba::rgba(0xF8, 0xF9, 0xFA, 0xFF),
                hairline: ColorRgba::rgba(0x00, 0x00, 0x00, 0x16),
                outer_border: ColorRgba::rgba(0x00, 0x00, 0x00, 0x22),
                ink: ColorRgba::rgba(0x1A, 0x1A, 0x1C, 0xFF),
                muted: ColorRgba::rgba(0x6E, 0x73, 0x7D, 0xFF),
                ghost_fill: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0xFF),
                ghost_hover: ColorRgba::rgba(0x00, 0x00, 0x00, 0x0D),
                ghost_border: ColorRgba::rgba(0x00, 0x00, 0x00, 0x22),
                accent: ColorRgba::rgba(0x00, 0x67, 0xC0, 0xFF),
                accent_hover: ColorRgba::rgba(0x00, 0x5A, 0xA8, 0xFF),
                on_accent: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0xFF),
                danger: ColorRgba::rgba(0xC4, 0x2B, 0x1C, 0xFF),
            },
            UiTheme::Dark => Self {
                canvas: ColorRgba::rgba(0x22, 0x23, 0x27, 0xFF),
                chrome_bar: ColorRgba::rgba(0x1B, 0x1C, 0x20, 0xFF),
                hairline: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0x16),
                outer_border: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0x24),
                ink: ColorRgba::rgba(0xF3, 0xF4, 0xF6, 0xFF),
                muted: ColorRgba::rgba(0x9A, 0xA0, 0xAC, 0xFF),
                ghost_fill: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0x0D),
                ghost_hover: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0x18),
                ghost_border: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0x22),
                accent: ColorRgba::rgba(0x60, 0xCD, 0xFF, 0xFF),
                accent_hover: ColorRgba::rgba(0x78, 0xD6, 0xFF, 0xFF),
                on_accent: ColorRgba::rgba(0x0A, 0x0A, 0x0A, 0xFF),
                danger: ColorRgba::rgba(0xFF, 0x99, 0xA4, 0xFF),
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnKind {
    CloseTop,
    JoinLines,
    CopyAll,
}

#[derive(Clone, Copy)]
struct WinBtn {
    kind: BtnKind,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl WinBtn {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

struct OcrHwndState {
    status: OcrPanelStatus,
    colors: SheetColors,
    locale: UiLocale,
    dpi_scale: f32,
    hovered: Option<BtnKind>,
    tracking_leave: bool,
    copied_flash: bool,
    lines_joined: bool,
    original_text: String,
    anchor_region: RectI32,
    safe_bounds: RectI32,
    edit_hwnd: HWND,
    edit_font: HFONT,
    edit_bg_brush: HBRUSH,
    callback: OcrPanelCallback,
    scratch_bgra: Vec<u8>,
}

/// Native Win32 zero-WebView floating OCR Result sheet handle.
pub struct OcrResultHwnd {
    hwnd: HWND,
}

unsafe extern "system" fn ocr_edit_wnd_proc(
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
            if vk == VK_ESCAPE.0 {
                if let Ok(parent) = unsafe { GetParent(hwnd) } {
                    unsafe {
                        let _ = PostMessageW(Some(parent), WM_APP_OCR_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
                return LRESULT(0);
            }
            let ctrl_down =
                unsafe { (GetKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000) != 0 };
            if ctrl_down && vk == b'A' as u16 {
                unsafe {
                    let _ = SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                }
                return LRESULT(0);
            }
        }
        WM_CHAR => {
            let ch = wparam.0 as u32;
            // Suppress Win32 EDIT warning bell on Ctrl+A (0x01) and Escape (0x1B).
            if ch == 1 || ch == 27 {
                return LRESULT(0);
            }
        }
        _ => {}
    }

    unsafe { CallWindowProcW(orig, hwnd, msg, wparam, lparam) }
}

impl OcrResultHwnd {
    /// Opens the floating OCR Result sheet beside `anchor_region` (clamped inside monitor work area).
    pub fn open(
        anchor_region: RectI32,
        screen_bounds: RectI32,
        theme: UiTheme,
        locale: UiLocale,
        callback: OcrPanelCallback,
    ) -> Result<Self, String> {
        ensure_class_registered();
        let hinstance = unsafe { GetModuleHandleW(None) }
            .map_err(|err| format!("GetModuleHandleW failed: {err}"))?;
        let colors = SheetColors::for_theme(theme);
        let safe_bounds = resolve_work_area(anchor_region, screen_bounds);
        let anchor_center = PointI32::new(
            anchor_region.x + anchor_region.width / 2,
            anchor_region.y + anchor_region.height / 2,
        );
        let dpi_scale = pinex_capture::windows::dpi_scale_for_point(anchor_center) as f32;
        let rect = compute_ocr_panel_rect(anchor_region, safe_bounds, PANEL_MIN_H, dpi_scale);

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                OCR_CLASS,
                w!("Pinex OCR"),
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
        .map_err(|err| format!("CreateWindowExW(ocr) failed: {err}"))?;

        let header_px = scale_i32(HEADER_H, dpi_scale);
        let footer_px = scale_i32(FOOTER_H, dpi_scale);
        let pad_x = scale_i32(14, dpi_scale);
        let pad_y = scale_i32(10, dpi_scale);
        let edit_w = (rect.width - pad_x * 2).max(80);
        let edit_h = (rect.height - header_px - footer_px - pad_y * 2).max(60);
        let edit_style = WS_CHILD
            | WS_VISIBLE
            | WS_VSCROLL
            | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                (ES_MULTILINE | ES_AUTOVSCROLL | ES_LEFT) as u32,
            );
        let edit_hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                w!(""),
                edit_style,
                pad_x,
                header_px + pad_y,
                edit_w,
                edit_h,
                Some(hwnd),
                None,
                Some(hinstance.into()),
                None,
            )
        }
        .map_err(|err| {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            format!("CreateWindowExW(ocr edit) failed: {err}")
        })?;

        let edit_font = create_ui_font(scale_i32(15, dpi_scale), FW_NORMAL.0 as i32);
        let bg_rgb = COLORREF(
            u32::from(colors.canvas.r)
                | (u32::from(colors.canvas.g) << 8)
                | (u32::from(colors.canvas.b) << 16),
        );
        let edit_bg_brush = unsafe { CreateSolidBrush(bg_rgb) };
        let initial_text = match locale {
            UiLocale::ZhCn => "\u{6b63}\u{5728}\u{8bc6}\u{522b}\u{6587}\u{5b57}...",
            UiLocale::En => "Recognizing text...",
        };
        let wide_init = HSTRING::from(initial_text);
        unsafe {
            let _ = SendMessageW(
                edit_hwnd,
                WM_SETFONT,
                Some(WPARAM(edit_font.0 as usize)),
                Some(LPARAM(1)),
            );
            let orig_proc = SetWindowLongPtrW(
                edit_hwnd,
                GWLP_WNDPROC,
                ocr_edit_wnd_proc as *const () as usize as isize,
            );
            SetWindowLongPtrW(edit_hwnd, GWLP_USERDATA, orig_proc);
            let _ = SetWindowTextW(edit_hwnd, &wide_init);
        }

        let state = Box::new(OcrHwndState {
            status: OcrPanelStatus::Loading,
            colors,
            locale,
            dpi_scale,
            hovered: None,
            tracking_leave: false,
            copied_flash: false,
            lines_joined: false,
            original_text: String::new(),
            anchor_region,
            safe_bounds,
            edit_hwnd,
            edit_font,
            edit_bg_brush,
            callback,
            scratch_bgra: Vec::new(),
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
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            let _ = ShowWindow(hwnd, SW_SHOW);
        }

        Ok(Self { hwnd })
    }

    /// Updates the floating OCR sheet status, resizes height cleanly to fit content, and updates text.
    pub fn set_status(&mut self, status: OcrPanelStatus) {
        if self.hwnd.is_invalid() {
            return;
        }
        let ptr = unsafe { GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) } as *mut OcrHwndState;
        if ptr.is_null() {
            return;
        }
        unsafe {
            let st = &mut *ptr;
            st.copied_flash = matches!(status, OcrPanelStatus::Ready { copied: true, .. });
            st.lines_joined = false;
            let body = match &status {
                OcrPanelStatus::Loading => match st.locale {
                    UiLocale::ZhCn => "\u{6b63}\u{5728}\u{8bc6}\u{522b}\u{6587}\u{5b57}...".to_string(),
                    UiLocale::En => "Recognizing text...".to_string(),
                },
                OcrPanelStatus::Ready { text, .. } => {
                    st.original_text = text.clone();
                    text.clone()
                }
                OcrPanelStatus::Empty { .. } => {
                    st.original_text.clear();
                    match st.locale {
                        UiLocale::ZhCn => "\u{672a}\u{8bc6}\u{522b}\u{5230}\u{6587}\u{5b57}\u{6216}\u{4e8c}\u{7ef4}\u{7801}\u{3002}".to_string(),
                        UiLocale::En => "No text or QR code detected.".to_string(),
                    }
                }
                OcrPanelStatus::Error(msg) => {
                    st.original_text.clear();
                    match st.locale {
                        UiLocale::ZhCn => format!("\u{8bc6}\u{522b}\u{5931}\u{8d25}\u{ff1a}{msg}"),
                        UiLocale::En => format!("OCR failed: {msg}"),
                    }
                }
            };
            let target_h = estimate_panel_height(&body);
            let dpi_scale = st.dpi_scale;
            let next_rc =
                compute_ocr_panel_rect(st.anchor_region, st.safe_bounds, target_h, dpi_scale);
            let _ = SetWindowPos(
                self.hwnd,
                None,
                next_rc.x,
                next_rc.y,
                next_rc.width,
                next_rc.height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let header_px = scale_i32(HEADER_H, dpi_scale);
            let footer_px = scale_i32(FOOTER_H, dpi_scale);
            let pad_x = scale_i32(14, dpi_scale);
            let pad_y = scale_i32(10, dpi_scale);
            let _ = MoveWindow(
                st.edit_hwnd,
                pad_x,
                header_px + pad_y,
                (next_rc.width - pad_x * 2).max(80),
                (next_rc.height - header_px - footer_px - pad_y * 2).max(60),
                true,
            );
            st.status = status;
            let wide = HSTRING::from(body.replace('\n', "\r\n"));
            let _ = SetWindowTextW(st.edit_hwnd, &wide);
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// Destroys the OCR window and immediately frees all native handles.
    pub fn close(&mut self) {
        if !self.hwnd.is_invalid() {
            let h = self.hwnd;
            self.hwnd = HWND::default();
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
    }
}

impl Drop for OcrResultHwnd {
    fn drop(&mut self) {
        self.close();
    }
}

fn join_ocr_lines(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !out.ends_with("\n\n") && !out.is_empty() {
                out.push_str("\n\n");
            }
            continue;
        }
        if !out.is_empty() && !out.ends_with('\n') {
            let prev_cjk = out.chars().last().is_some_and(is_cjk_char);
            let next_cjk = trimmed.chars().next().is_some_and(is_cjk_char);
            if !(prev_cjk && next_cjk) {
                out.push(' ');
            }
        }
        out.push_str(trimmed);
    }
    out
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x303F
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFF00..=0xFFEF
    )
}

fn estimate_panel_height(text: &str) -> i32 {
    let mut visual_lines: usize = 0;
    for line in text.lines() {
        let weighted: usize = line
            .chars()
            .map(|c| if is_cjk_char(c) { 2 } else { 1 })
            .sum();
        visual_lines += (weighted.max(1)).div_ceil(52);
    }
    let body_h = (visual_lines.max(3) as i32) * 23 + 30;
    (HEADER_H + FOOTER_H + body_h).clamp(PANEL_MIN_H, PANEL_MAX_H)
}

fn ensure_class_registered() {
    REGISTER_OCR_CLASS.call_once(|| unsafe {
        let Ok(hinstance) = GetModuleHandleW(None) else {
            return;
        };
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(ocr_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: cursor,
            lpszClassName: OCR_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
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

fn compute_ocr_panel_rect(
    anchor: RectI32,
    screen: RectI32,
    desired_logical_h: i32,
    dpi_scale: f32,
) -> RectI32 {
    let margin = scale_i32(SCREEN_MARGIN, dpi_scale);
    let panel_w = scale_i32(PANEL_W, dpi_scale).min((screen.width - margin * 2).max(260));
    let min_h = scale_i32(PANEL_MIN_H, dpi_scale);
    let max_h = scale_i32(PANEL_MAX_H, dpi_scale);
    let desired_h = scale_i32(desired_logical_h, dpi_scale);
    let max_avail_h = (screen.height - margin * 2).max(min_h.min(screen.height.max(160)));
    let h = desired_h.clamp(min_h.min(max_avail_h), max_h.min(max_avail_h));
    let gap = scale_i32(14, dpi_scale);
    let min_x = screen.x + margin;
    let max_x = (screen.right() - margin - panel_w).max(min_x);
    let min_y = screen.y + margin;
    let max_y = (screen.bottom() - margin - h).max(min_y);
    let right_x = anchor.right() + gap;
    let left_x = anchor.x - gap - panel_w;
    let x = if right_x + panel_w <= screen.right() - margin {
        right_x
    } else if left_x >= min_x {
        left_x
    } else {
        (anchor.x + (anchor.width - panel_w) / 2).clamp(min_x, max_x)
    };
    let y = anchor.y.clamp(min_y, max_y);
    RectI32::new(x, y, panel_w, h)
}

fn chrome_buttons(w: f32, h: f32, dpi_scale: f32) -> [WinBtn; 3] {
    let header_h = scale_f32(HEADER_H as f32, dpi_scale);
    let footer_h = scale_f32(FOOTER_H as f32, dpi_scale);
    let close_sz = scale_f32(24.0, dpi_scale);
    let close_top = WinBtn {
        kind: BtnKind::CloseTop,
        x: w - scale_f32(33.0, dpi_scale),
        y: (header_h - close_sz) * 0.5,
        w: close_sz,
        h: close_sz,
    };
    let btn_h = scale_f32(26.0, dpi_scale);
    let btn_y = h - footer_h + (footer_h - btn_h) * 0.5;
    let copy_w = scale_f32(66.0, dpi_scale);
    let join_w = scale_f32(72.0, dpi_scale);
    let copy_x = w - scale_f32(12.0, dpi_scale) - copy_w;
    let join_x = copy_x - scale_f32(8.0, dpi_scale) - join_w;
    [
        close_top,
        WinBtn {
            kind: BtnKind::JoinLines,
            x: join_x,
            y: btn_y,
            w: join_w,
            h: btn_h,
        },
        WinBtn {
            kind: BtnKind::CopyAll,
            x: copy_x,
            y: btn_y,
            w: copy_w,
            h: btn_h,
        },
    ]
}

fn read_edit_text(edit_hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(edit_hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let copied = GetWindowTextW(edit_hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..copied as usize]).replace("\r\n", "\n")
    }
}

unsafe extern "system" fn ocr_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut OcrHwndState;
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_CTLCOLOREDIT if !ptr.is_null() => unsafe {
            let st = &*ptr;
            let hdc = HDC(wparam.0 as *mut c_void);
            let fg = COLORREF(
                u32::from(st.colors.ink.r)
                    | (u32::from(st.colors.ink.g) << 8)
                    | (u32::from(st.colors.ink.b) << 16),
            );
            let bg = COLORREF(
                u32::from(st.colors.canvas.r)
                    | (u32::from(st.colors.canvas.g) << 8)
                    | (u32::from(st.colors.canvas.b) << 16),
            );
            let _ = SetTextColor(hdc, fg);
            let _ = SetBkColor(hdc, bg);
            LRESULT(st.edit_bg_brush.0 as isize)
        },
        WM_NCHITTEST => {
            let mut rc = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut rc) };
            let screen_x = (lparam.0 & 0xFFFF) as i16 as i32;
            let screen_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut wr = RECT::default();
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut wr)
            };
            let lx = screen_x - wr.left;
            let ly = screen_y - wr.top;
            let w = (rc.right - rc.left).max(1);
            let dpi_scale = if !ptr.is_null() {
                unsafe { (*ptr).dpi_scale }
            } else {
                1.0
            };
            let header_px = scale_i32(HEADER_H, dpi_scale);
            let close_guard = scale_i32(40, dpi_scale);
            if (0..header_px).contains(&ly) && lx < w - close_guard {
                return LRESULT(HTCAPTION as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_SETCURSOR if !ptr.is_null() => unsafe {
            let st = &*ptr;
            let cursor_id = if st.hovered.is_some() {
                IDC_HAND
            } else {
                IDC_ARROW
            };
            if let Ok(cur) = LoadCursorW(None, cursor_id) {
                SetCursor(Some(cur));
            }
            LRESULT(1)
        },
        WM_MOUSEMOVE if !ptr.is_null() => unsafe {
            let st = &mut *ptr;
            if !st.tracking_leave {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut tme).is_ok() {
                    st.tracking_leave = true;
                }
            }
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let btns = chrome_buttons(
                (rc.right - rc.left).max(1) as f32,
                (rc.bottom - rc.top).max(1) as f32,
                st.dpi_scale,
            );
            let next_hover = btns.iter().find(|b| b.contains(x, y)).map(|b| b.kind);
            if st.hovered != next_hover {
                st.hovered = next_hover;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        },
        WM_MOUSELEAVE if !ptr.is_null() => unsafe {
            let st = &mut *ptr;
            st.tracking_leave = false;
            if st.hovered.take().is_some() {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        },
        WM_LBUTTONDOWN if !ptr.is_null() => unsafe {
            let st = &mut *ptr;
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let btns = chrome_buttons(
                (rc.right - rc.left).max(1) as f32,
                (rc.bottom - rc.top).max(1) as f32,
                st.dpi_scale,
            );
            if let Some(btn) = btns.iter().find(|b| b.contains(x, y)) {
                match btn.kind {
                    BtnKind::CloseTop => {
                        let cb = st.callback.clone();
                        cb(OcrPanelAction::Close);
                    }
                    BtnKind::JoinLines => {
                        if matches!(st.status, OcrPanelStatus::Ready { .. }) {
                            st.lines_joined = !st.lines_joined;
                            st.copied_flash = true;
                            let text = if st.lines_joined {
                                join_ocr_lines(&st.original_text)
                            } else {
                                st.original_text.clone()
                            };
                            let wide = HSTRING::from(text.replace('\n', "\r\n"));
                            let _ = SetWindowTextW(st.edit_hwnd, &wide);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                            let cb = st.callback.clone();
                            cb(OcrPanelAction::CopyText(text));
                        }
                    }
                    BtnKind::CopyAll => {
                        let text = read_edit_text(st.edit_hwnd);
                        if !text.trim().is_empty() {
                            st.copied_flash = true;
                            let _ = InvalidateRect(Some(hwnd), None, false);
                            let cb = st.callback.clone();
                            cb(OcrPanelAction::CopyText(text));
                        }
                    }
                }
            }
            LRESULT(0)
        },
        WM_KEYDOWN if !ptr.is_null() => unsafe {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                let cb = (*ptr).callback.clone();
                cb(OcrPanelAction::Close);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        },
        WM_APP_OCR_CLOSE if !ptr.is_null() => unsafe {
            let cb = (*ptr).callback.clone();
            cb(OcrPanelAction::Close);
            LRESULT(0)
        },
        WM_DPICHANGED if !ptr.is_null() => unsafe {
            let st = &mut *ptr;
            let new_dpi = (wparam.0 & 0xFFFF) as f32;
            if new_dpi > 0.0 {
                st.dpi_scale = (new_dpi / 96.0).clamp(1.0, 4.0);
                let new_font = create_ui_font(scale_i32(15, st.dpi_scale), FW_NORMAL.0 as i32);
                if !new_font.is_invalid() {
                    let _ = SendMessageW(
                        st.edit_hwnd,
                        WM_SETFONT,
                        Some(WPARAM(new_font.0 as usize)),
                        Some(LPARAM(1)),
                    );
                    let old_font = std::mem::replace(&mut st.edit_font, new_font);
                    if !old_font.is_invalid() {
                        let _ = DeleteObject(HGDIOBJ(old_font.0));
                    }
                }
            }
            if lparam.0 != 0 {
                let suggested = *(lparam.0 as *const RECT);
                let sw = (suggested.right - suggested.left).max(200);
                let sh = (suggested.bottom - suggested.top).max(140);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    sw,
                    sh,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let header_px = scale_i32(HEADER_H, st.dpi_scale);
                let footer_px = scale_i32(FOOTER_H, st.dpi_scale);
                let pad_x = scale_i32(14, st.dpi_scale);
                let pad_y = scale_i32(10, st.dpi_scale);
                let _ = MoveWindow(
                    st.edit_hwnd,
                    pad_x,
                    header_px + pad_y,
                    (sw - pad_x * 2).max(80),
                    (sh - header_px - footer_px - pad_y * 2).max(60),
                    true,
                );
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        },
        WM_PAINT if !ptr.is_null() => unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let w = (rc.right - rc.left).max(1) as u32;
            let h = (rc.bottom - rc.top).max(1) as u32;
            paint_ocr_window(hdc, &mut *ptr, w, h);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        },
        WM_NCDESTROY => unsafe {
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let boxed = Box::from_raw(ptr);
                let _ = DeleteObject(HGDIOBJ(boxed.edit_font.0));
                let _ = DeleteObject(HGDIOBJ(boxed.edit_bg_brush.0));
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        },
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

struct TextRun {
    text: String,
    rect: RectI32,
    color: ColorRgba,
    font_px: i32,
    weight: i32,
    centered: bool,
}

fn paint_ocr_window(hdc: HDC, st: &mut OcrHwndState, w: u32, h: u32) {
    let Some(mut pixmap) = Pixmap::new(w, h) else {
        return;
    };
    let s = st.dpi_scale;
    let header_px = scale_i32(HEADER_H, s);
    let footer_px = scale_i32(FOOTER_H, s);
    pixmap.fill(to_skia(st.colors.canvas));

    // Utility header & footer strips.
    fill_round_rect(
        &mut pixmap,
        0.0,
        0.0,
        w as f32,
        header_px as f32,
        0.0,
        st.colors.chrome_bar,
    );
    fill_round_rect(
        &mut pixmap,
        0.0,
        (h as i32 - footer_px) as f32,
        w as f32,
        footer_px as f32,
        0.0,
        st.colors.chrome_bar,
    );

    // Structural hairlines.
    for y in [header_px as f32, (h as i32 - footer_px) as f32] {
        let mut sep = PathBuilder::new();
        sep.move_to(0.0, y);
        sep.line_to(w as f32, y);
        if let Some(p) = sep.finish() {
            stroke_path(&mut pixmap, &p, st.colors.hairline, scale_f32(1.0, s).max(1.0));
        }
    }

    // Crisp vector scan glyph in header.
    let glyph_sz = scale_f32(13.0, s);
    draw_scan_glyph(
        &mut pixmap,
        scale_f32(14.0, s),
        (header_px as f32 - glyph_sz) * 0.5,
        s,
        st.colors.accent,
    );

    let mut texts: Vec<TextRun> = Vec::with_capacity(5);
    let title = match st.locale {
        UiLocale::ZhCn => "\u{6587}\u{5b57}\u{8bc6}\u{522b}",
        UiLocale::En => "Text Recognition",
    };
    texts.push(TextRun {
        text: title.to_string(),
        rect: RectI32::new(scale_i32(33, s), 0, scale_i32(120, s), header_px),
        color: st.colors.ink,
        font_px: scale_i32(13, s),
        weight: FW_SEMIBOLD.0 as i32,
        centered: false,
    });

    let meta = format_meta_caption(&st.status, st.locale);
    let meta_x = scale_i32(if st.locale == UiLocale::ZhCn { 96 } else { 150 }, s);
    texts.push(TextRun {
        text: meta,
        rect: RectI32::new(meta_x, 0, scale_i32(200, s), header_px),
        color: match &st.status {
            OcrPanelStatus::Error(_) => st.colors.danger,
            _ => st.colors.muted,
        },
        font_px: scale_i32(12, s),
        weight: FW_NORMAL.0 as i32,
        centered: false,
    });

    let footer_note = match (&st.status, st.copied_flash, st.locale) {
        (OcrPanelStatus::Ready { .. }, true, UiLocale::ZhCn) => {
            "\u{5df2}\u{81ea}\u{52a8}\u{590d}\u{5236}\u{5230}\u{526a}\u{8d34}\u{677f} \u{00B7} Esc \u{5173}\u{95ed}"
        }
        (OcrPanelStatus::Ready { .. }, true, UiLocale::En) => {
            "Auto-copied to clipboard \u{00B7} Esc to close"
        }
        (_, _, UiLocale::ZhCn) => "\u{53ef}\u{76f4}\u{63a5}\u{9009}\u{4e2d}\u{7f16}\u{8f91} \u{00B7} Esc \u{5173}\u{95ed}",
        (_, _, UiLocale::En) => "Editable \u{00B7} Esc to close",
    };
    let note_x = if matches!(st.status, OcrPanelStatus::Ready { .. }) && st.copied_flash {
        draw_mini_check(
            &mut pixmap,
            scale_f32(14.0, s),
            (h as i32 - footer_px) as f32 + footer_px as f32 * 0.5,
            s,
            st.colors.accent,
        );
        scale_i32(28, s)
    } else {
        scale_i32(14, s)
    };
    texts.push(TextRun {
        text: footer_note.to_string(),
        rect: RectI32::new(note_x, h as i32 - footer_px, scale_i32(260, s), footer_px),
        color: st.colors.muted,
        font_px: scale_i32(12, s),
        weight: FW_NORMAL.0 as i32,
        centered: false,
    });

    let has_text = matches!(st.status, OcrPanelStatus::Ready { .. });
    let btn_radius = scale_f32(6.0, s);
    let btn_stroke = scale_f32(1.0, s).max(1.0);
    for btn in chrome_buttons(w as f32, h as f32, s) {
        let hovered = st.hovered == Some(btn.kind);
        match btn.kind {
            BtnKind::CloseTop => {
                if hovered {
                    fill_circle(
                        &mut pixmap,
                        btn.x + btn.w * 0.5,
                        btn.y + btn.h * 0.5,
                        btn.w * 0.5,
                        st.colors.ghost_hover,
                    );
                }
                let fg = if hovered { st.colors.ink } else { st.colors.muted };
                let cx = btn.x + btn.w * 0.5;
                let cy = btn.y + btn.h * 0.5;
                let arm = scale_f32(3.6, s);
                let mut pb = PathBuilder::new();
                pb.move_to(cx - arm, cy - arm);
                pb.line_to(cx + arm, cy + arm);
                pb.move_to(cx + arm, cy - arm);
                pb.line_to(cx - arm, cy + arm);
                if let Some(p) = pb.finish() {
                    stroke_path(&mut pixmap, &p, fg, scale_f32(1.35, s));
                }
            }
            BtnKind::JoinLines => {
                if !has_text {
                    continue;
                }
                if st.lines_joined {
                    fill_round_rect(
                        &mut pixmap,
                        btn.x,
                        btn.y,
                        btn.w,
                        btn.h,
                        btn_radius,
                        ColorRgba::rgba(st.colors.accent.r, st.colors.accent.g, st.colors.accent.b, 36),
                    );
                    stroke_round_rect(
                        &mut pixmap,
                        btn.x,
                        btn.y,
                        btn.w,
                        btn.h,
                        btn_radius,
                        ColorRgba::rgba(st.colors.accent.r, st.colors.accent.g, st.colors.accent.b, 120),
                        btn_stroke,
                    );
                } else {
                    fill_round_rect(
                        &mut pixmap,
                        btn.x,
                        btn.y,
                        btn.w,
                        btn.h,
                        btn_radius,
                        if hovered {
                            st.colors.ghost_hover
                        } else {
                            st.colors.ghost_fill
                        },
                    );
                    stroke_round_rect(
                        &mut pixmap,
                        btn.x,
                        btn.y,
                        btn.w,
                        btn.h,
                        btn_radius,
                        st.colors.ghost_border,
                        btn_stroke,
                    );
                }
                let label = match st.locale {
                    UiLocale::ZhCn => {
                        if st.lines_joined {
                            "\u{6062}\u{590d}\u{6362}\u{884c}"
                        } else {
                            "\u{5408}\u{5e76}\u{6362}\u{884c}"
                        }
                    }
                    UiLocale::En => {
                        if st.lines_joined {
                            "Original"
                        } else {
                            "Join Lines"
                        }
                    }
                };
                texts.push(TextRun {
                    text: label.to_string(),
                    rect: RectI32::new(btn.x as i32, btn.y as i32, btn.w as i32, btn.h as i32),
                    color: if st.lines_joined {
                        st.colors.accent
                    } else {
                        st.colors.ink
                    },
                    font_px: scale_i32(12, s),
                    weight: FW_MEDIUM.0 as i32,
                    centered: true,
                });
            }
            BtnKind::CopyAll => {
                let (fill, fg) = if !has_text {
                    (st.colors.ghost_hover, st.colors.muted)
                } else if hovered {
                    (st.colors.accent_hover, st.colors.on_accent)
                } else {
                    (st.colors.accent, st.colors.on_accent)
                };
                fill_round_rect(&mut pixmap, btn.x, btn.y, btn.w, btn.h, btn_radius, fill);
                let label = match st.locale {
                    UiLocale::ZhCn => "\u{590d}\u{5236}",
                    UiLocale::En => "Copy",
                };
                texts.push(TextRun {
                    text: label.to_string(),
                    rect: RectI32::new(btn.x as i32, btn.y as i32, btn.w as i32, btn.h as i32),
                    color: fg,
                    font_px: scale_i32(12, s),
                    weight: FW_SEMIBOLD.0 as i32,
                    centered: true,
                });
            }
        }
    }

    stroke_round_rect(
        &mut pixmap,
        0.5,
        0.5,
        (w as f32 - 1.0).max(1.0),
        (h as f32 - 1.0).max(1.0),
        scale_f32(8.0, s),
        st.colors.outer_border,
        btn_stroke,
    );

    present_pixmap(hdc, pixmap.data(), w, h, &texts, &mut st.scratch_bgra);
}

fn draw_scan_glyph(pixmap: &mut Pixmap, x: f32, y: f32, dpi_scale: f32, color: ColorRgba) {
    let s = scale_f32(13.0, dpi_scale);
    let c = scale_f32(3.2, dpi_scale);
    let mut pb = PathBuilder::new();
    pb.move_to(x, y + c);
    pb.line_to(x, y);
    pb.line_to(x + c, y);
    pb.move_to(x + s - c, y);
    pb.line_to(x + s, y);
    pb.line_to(x + s, y + c);
    pb.move_to(x, y + s - c);
    pb.line_to(x, y + s);
    pb.line_to(x + c, y + s);
    pb.move_to(x + s - c, y + s);
    pb.line_to(x + s, y + s);
    pb.line_to(x + s, y + s - c);
    pb.move_to(x + scale_f32(3.2, dpi_scale), y + scale_f32(5.0, dpi_scale));
    pb.line_to(
        x + s - scale_f32(3.2, dpi_scale),
        y + scale_f32(5.0, dpi_scale),
    );
    pb.move_to(x + scale_f32(3.2, dpi_scale), y + scale_f32(8.2, dpi_scale));
    pb.line_to(
        x + s - scale_f32(4.8, dpi_scale),
        y + scale_f32(8.2, dpi_scale),
    );
    if let Some(p) = pb.finish() {
        stroke_path(pixmap, &p, color, scale_f32(1.35, dpi_scale));
    }
}

fn draw_mini_check(pixmap: &mut Pixmap, x: f32, cy: f32, dpi_scale: f32, color: ColorRgba) {
    let mut pb = PathBuilder::new();
    pb.move_to(x + scale_f32(1.0, dpi_scale), cy + scale_f32(0.2, dpi_scale));
    pb.line_to(x + scale_f32(3.8, dpi_scale), cy + scale_f32(3.0, dpi_scale));
    pb.line_to(x + scale_f32(9.2, dpi_scale), cy - scale_f32(2.8, dpi_scale));
    if let Some(p) = pb.finish() {
        stroke_path(pixmap, &p, color, scale_f32(1.5, dpi_scale));
    }
}

fn format_meta_caption(status: &OcrPanelStatus, locale: UiLocale) -> String {
    match (status, locale) {
        (OcrPanelStatus::Loading, UiLocale::ZhCn) => "\u{8bc6}\u{522b}\u{4e2d}...".to_string(),
        (OcrPanelStatus::Loading, UiLocale::En) => "Scanning...".to_string(),
        (
            OcrPanelStatus::Ready {
                line_count,
                qr_count,
                elapsed_ms,
                engine_label,
                ..
            },
            UiLocale::ZhCn,
        ) => {
            let prefix = if engine_label.is_empty() {
                String::new()
            } else {
                format!("{engine_label} \u{00B7} ")
            };
            if *qr_count > 0 && *line_count == 0 {
                format!("{prefix}{qr_count} QR \u{00B7} {elapsed_ms}ms")
            } else if *qr_count > 0 {
                format!("{prefix}{line_count} \u{884c} + {qr_count} QR \u{00B7} {elapsed_ms}ms")
            } else {
                format!("{prefix}{line_count} \u{884c} \u{00B7} {elapsed_ms}ms")
            }
        }
        (
            OcrPanelStatus::Ready {
                line_count,
                qr_count,
                elapsed_ms,
                engine_label,
                ..
            },
            UiLocale::En,
        ) => {
            let prefix = if engine_label.is_empty() {
                String::new()
            } else {
                format!("{engine_label} \u{00B7} ")
            };
            if *qr_count > 0 && *line_count == 0 {
                format!("{prefix}{qr_count} QR \u{00B7} {elapsed_ms}ms")
            } else {
                format!("{prefix}{line_count} lines \u{00B7} {elapsed_ms}ms")
            }
        }
        (OcrPanelStatus::Empty { engine_label, .. }, UiLocale::ZhCn) => {
            if engine_label.is_empty() {
                "\u{672a}\u{68c0}\u{6d4b}\u{5230}\u{6587}\u{5b57}".to_string()
            } else {
                format!("{engine_label} \u{00B7} \u{672a}\u{68c0}\u{6d4b}\u{5230}\u{6587}\u{5b57}")
            }
        }
        (OcrPanelStatus::Empty { engine_label, .. }, UiLocale::En) => {
            if engine_label.is_empty() {
                "No text".to_string()
            } else {
                format!("{engine_label} \u{00B7} No text")
            }
        }
        (OcrPanelStatus::Error(_), UiLocale::ZhCn) => "\u{8bc6}\u{522b}\u{5931}\u{8d25}".to_string(),
        (OcrPanelStatus::Error(_), UiLocale::En) => "Failed".to_string(),
    }
}

fn present_pixmap(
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
            let font = create_ui_font(item.font_px, item.weight);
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

fn create_ui_font(pixel_height: i32, weight: i32) -> HFONT {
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

fn to_skia(c: ColorRgba) -> Color {
    Color::from_rgba8(c.r, c.g, c.b, c.a)
}

fn fill_round_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, color: ColorRgba) {
    let Some(path) = round_rect_path(x, y, w, h, r) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(to_skia(color));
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
    paint.set_color(to_skia(color));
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
    paint.set_color(to_skia(color));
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
