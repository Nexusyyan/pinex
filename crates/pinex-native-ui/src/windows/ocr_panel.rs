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
use pinex_core::geometry::RectI32;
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
    TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, ES_AUTOVSCROLL,
    ES_LEFT, ES_MULTILINE, GWLP_USERDATA, GetClientRect, GetWindowLongPtrW, GetWindowTextLengthW,
    GetWindowTextW, HTCAPTION, HTCLIENT, IDC_ARROW, IDC_HAND, LoadCursorW, MoveWindow,
    RegisterClassW, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SendMessageW, SetCursor,
    SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    WDA_EXCLUDEFROMCAPTURE, WM_CTLCOLOREDIT, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_MOUSEMOVE, WM_NCDESTROY, WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WM_SETFONT, WNDCLASSW,
    WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE, WS_VSCROLL,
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
const OCR_CLASS: PCWSTR = w!("PinexOcrResultClass");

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
        let rect = compute_ocr_panel_rect(anchor_region, safe_bounds, PANEL_MIN_H);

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

        let edit_w = (rect.width - 28).max(80);
        let edit_h = (rect.height - HEADER_H - FOOTER_H - 20).max(60);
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
                14,
                HEADER_H + 10,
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

        let edit_font = create_ui_font(15, FW_NORMAL.0 as i32);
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
            let _ = SetWindowTextW(edit_hwnd, &wide_init);
        }

        let state = Box::new(OcrHwndState {
            status: OcrPanelStatus::Loading,
            colors,
            locale,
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
            let next_rc = compute_ocr_panel_rect(st.anchor_region, st.safe_bounds, target_h);
            let _ = SetWindowPos(
                self.hwnd,
                None,
                next_rc.x,
                next_rc.y,
                next_rc.width,
                next_rc.height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = MoveWindow(
                st.edit_hwnd,
                14,
                HEADER_H + 10,
                (next_rc.width - 28).max(80),
                (next_rc.height - HEADER_H - FOOTER_H - 20).max(60),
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

fn compute_ocr_panel_rect(anchor: RectI32, screen: RectI32, desired_h: i32) -> RectI32 {
    let max_avail_h = (screen.height - SCREEN_MARGIN * 2).max(PANEL_MIN_H);
    let h = desired_h.clamp(PANEL_MIN_H, PANEL_MAX_H.min(max_avail_h));
    let min_x = screen.x + SCREEN_MARGIN;
    let max_x = (screen.right() - SCREEN_MARGIN - PANEL_W).max(min_x);
    let min_y = screen.y + SCREEN_MARGIN;
    let max_y = (screen.bottom() - SCREEN_MARGIN - h).max(min_y);
    let right_x = anchor.right() + 14;
    let left_x = anchor.x - 14 - PANEL_W;
    let x = if right_x + PANEL_W <= screen.right() - SCREEN_MARGIN {
        right_x
    } else if left_x >= min_x {
        left_x
    } else {
        (anchor.x + (anchor.width - PANEL_W) / 2).clamp(min_x, max_x)
    };
    let y = anchor.y.clamp(min_y, max_y);
    RectI32::new(x, y, PANEL_W, h)
}

fn chrome_buttons(w: f32, h: f32) -> [WinBtn; 3] {
    let close_top = WinBtn {
        kind: BtnKind::CloseTop,
        x: w - 33.0,
        y: (HEADER_H as f32 - 24.0) * 0.5,
        w: 24.0,
        h: 24.0,
    };
    let btn_h = 26.0_f32;
    let btn_y = h - (FOOTER_H as f32) + ((FOOTER_H as f32) - btn_h) * 0.5;
    let copy_w = 66.0;
    let join_w = 72.0;
    let copy_x = w - 12.0 - copy_w;
    let join_x = copy_x - 8.0 - join_w;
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
            if (0..HEADER_H).contains(&ly) && lx < w - 40 {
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
    pixmap.fill(to_skia(st.colors.canvas));

    // Utility header & footer strips.
    fill_round_rect(&mut pixmap, 0.0, 0.0, w as f32, HEADER_H as f32, 0.0, st.colors.chrome_bar);
    fill_round_rect(
        &mut pixmap,
        0.0,
        (h as i32 - FOOTER_H) as f32,
        w as f32,
        FOOTER_H as f32,
        0.0,
        st.colors.chrome_bar,
    );

    // 1px structural hairlines.
    for y in [HEADER_H as f32, (h as i32 - FOOTER_H) as f32] {
        let mut sep = PathBuilder::new();
        sep.move_to(0.0, y);
        sep.line_to(w as f32, y);
        if let Some(p) = sep.finish() {
            stroke_path(&mut pixmap, &p, st.colors.hairline, 1.0);
        }
    }

    // Crisp 13x13 scan glyph in header.
    draw_scan_glyph(&mut pixmap, 14.0, (HEADER_H as f32 - 13.0) * 0.5, st.colors.accent);

    let mut texts: Vec<TextRun> = Vec::with_capacity(5);
    let title = match st.locale {
        UiLocale::ZhCn => "\u{6587}\u{5b57}\u{8bc6}\u{522b}",
        UiLocale::En => "Text Recognition",
    };
    texts.push(TextRun {
        text: title.to_string(),
        rect: RectI32::new(33, 0, 120, HEADER_H),
        color: st.colors.ink,
        font_px: 13,
        weight: FW_SEMIBOLD.0 as i32,
        centered: false,
    });

    let meta = format_meta_caption(&st.status, st.locale);
    let meta_x = if st.locale == UiLocale::ZhCn { 96 } else { 150 };
    texts.push(TextRun {
        text: meta,
        rect: RectI32::new(meta_x, 0, 200, HEADER_H),
        color: match &st.status {
            OcrPanelStatus::Error(_) => st.colors.danger,
            _ => st.colors.muted,
        },
        font_px: 12,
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
            14.0,
            (h as i32 - FOOTER_H) as f32 + FOOTER_H as f32 * 0.5,
            st.colors.accent,
        );
        28
    } else {
        14
    };
    texts.push(TextRun {
        text: footer_note.to_string(),
        rect: RectI32::new(note_x, h as i32 - FOOTER_H, 260, FOOTER_H),
        color: st.colors.muted,
        font_px: 12,
        weight: FW_NORMAL.0 as i32,
        centered: false,
    });

    let has_text = matches!(st.status, OcrPanelStatus::Ready { .. });
    for btn in chrome_buttons(w as f32, h as f32) {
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
                let mut pb = PathBuilder::new();
                pb.move_to(cx - 3.6, cy - 3.6);
                pb.line_to(cx + 3.6, cy + 3.6);
                pb.move_to(cx + 3.6, cy - 3.6);
                pb.line_to(cx - 3.6, cy + 3.6);
                if let Some(p) = pb.finish() {
                    stroke_path(&mut pixmap, &p, fg, 1.35);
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
                        6.0,
                        ColorRgba::rgba(st.colors.accent.r, st.colors.accent.g, st.colors.accent.b, 36),
                    );
                    stroke_round_rect(
                        &mut pixmap,
                        btn.x,
                        btn.y,
                        btn.w,
                        btn.h,
                        6.0,
                        ColorRgba::rgba(st.colors.accent.r, st.colors.accent.g, st.colors.accent.b, 120),
                        1.0,
                    );
                } else {
                    fill_round_rect(
                        &mut pixmap,
                        btn.x,
                        btn.y,
                        btn.w,
                        btn.h,
                        6.0,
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
                        6.0,
                        st.colors.ghost_border,
                        1.0,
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
                    font_px: 12,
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
                fill_round_rect(&mut pixmap, btn.x, btn.y, btn.w, btn.h, 6.0, fill);
                let label = match st.locale {
                    UiLocale::ZhCn => "\u{590d}\u{5236}",
                    UiLocale::En => "Copy",
                };
                texts.push(TextRun {
                    text: label.to_string(),
                    rect: RectI32::new(btn.x as i32, btn.y as i32, btn.w as i32, btn.h as i32),
                    color: fg,
                    font_px: 12,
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
        8.0,
        st.colors.outer_border,
        1.0,
    );

    present_pixmap(hdc, pixmap.data(), w, h, &texts, &mut st.scratch_bgra);
}

fn draw_scan_glyph(pixmap: &mut Pixmap, x: f32, y: f32, color: ColorRgba) {
    let s = 13.0_f32;
    let c = 3.2_f32;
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
    pb.move_to(x + 3.2, y + 5.0);
    pb.line_to(x + s - 3.2, y + 5.0);
    pb.move_to(x + 3.2, y + 8.2);
    pb.line_to(x + s - 4.8, y + 8.2);
    if let Some(p) = pb.finish() {
        stroke_path(pixmap, &p, color, 1.35);
    }
}

fn draw_mini_check(pixmap: &mut Pixmap, x: f32, cy: f32, color: ColorRgba) {
    let mut pb = PathBuilder::new();
    pb.move_to(x + 1.0, cy + 0.2);
    pb.line_to(x + 3.8, cy + 3.0);
    pb.line_to(x + 9.2, cy - 2.8);
    if let Some(p) = pb.finish() {
        stroke_path(pixmap, &p, color, 1.5);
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
                ..
            },
            UiLocale::ZhCn,
        ) => {
            if *qr_count > 0 && *line_count == 0 {
                format!("{qr_count} QR \u{00B7} {elapsed_ms}ms")
            } else if *qr_count > 0 {
                format!("{line_count} \u{884c} + {qr_count} QR \u{00B7} {elapsed_ms}ms")
            } else {
                format!("{line_count} \u{884c} \u{00B7} {elapsed_ms}ms")
            }
        }
        (
            OcrPanelStatus::Ready {
                line_count,
                qr_count,
                elapsed_ms,
                ..
            },
            UiLocale::En,
        ) => {
            if *qr_count > 0 && *line_count == 0 {
                format!("{qr_count} QR \u{00B7} {elapsed_ms}ms")
            } else {
                format!("{line_count} lines \u{00B7} {elapsed_ms}ms")
            }
        }
        (OcrPanelStatus::Empty { .. }, UiLocale::ZhCn) => "\u{672a}\u{68c0}\u{6d4b}\u{5230}\u{6587}\u{5b57}".to_string(),
        (OcrPanelStatus::Empty { .. }, UiLocale::En) => "No text".to_string(),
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
