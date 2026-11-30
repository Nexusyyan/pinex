//! Native Windows Win32 zero-WebView floating OCR Result window (`OcrResultHwnd`).
//!
//! Displays live OCR/QR recognition status, a native multiline scrollable `EDIT` box for
//! selecting/editing recognized text, auto-copy confirmation, and Copy All / Close buttons.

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
    FW_MEDIUM, FW_SEMIBOLD, HBRUSH, HDC, HFONT, HGDIOBJ, InvalidateRect, OUT_DEFAULT_PRECIS,
    PAINTSTRUCT, SRCCOPY, SelectObject, SetBkColor, SetBkMode, SetDIBitsToDevice, SetTextColor,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, ES_AUTOVSCROLL,
    ES_LEFT, ES_MULTILINE, GWLP_USERDATA, GetClientRect, GetWindowLongPtrW, GetWindowTextLengthW,
    GetWindowTextW, HTCAPTION, HTCLIENT, IDC_ARROW, IDC_HAND, LoadCursorW, RegisterClassW,
    SW_SHOW, SendMessageW, SetCursor, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowTextW,
    ShowWindow, WDA_EXCLUDEFROMCAPTURE, WM_CTLCOLOREDIT, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_MOUSEMOVE, WM_NCDESTROY, WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WM_SETFONT, WNDCLASSW,
    WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE, WS_VSCROLL,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::events::{OcrPanelAction, OcrPanelCallback, OcrPanelStatus};
use crate::toolbar::{HudPalette, UiLocale, UiPlatform, UiTheme};

const PANEL_W: i32 = 396;
const PANEL_H: i32 = 288;
const HEADER_H: i32 = 38;
const FOOTER_H: i32 = 44;
const BODY_PAD: i32 = 10;
const SCREEN_MARGIN: i32 = 12;
const WM_MOUSELEAVE: u32 = 0x02A3;
const OCR_CLASS: PCWSTR = w!("PinexOcrResultClass");

static REGISTER_OCR_CLASS: Once = Once::new();

#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnKind {
    CloseTop,
    CopyAll,
    CloseBottom,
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
    palette: HudPalette,
    locale: UiLocale,
    hovered: Option<BtnKind>,
    tracking_leave: bool,
    copied_flash: bool,
    edit_hwnd: HWND,
    edit_font: HFONT,
    edit_bg_brush: HBRUSH,
    callback: OcrPanelCallback,
    scratch_bgra: Vec<u8>,
}

/// Native Win32 zero-WebView floating OCR Result window handle.
pub struct OcrResultHwnd {
    hwnd: HWND,
}

impl OcrResultHwnd {
    /// Opens the floating OCR Result window beside `anchor_region` (clamped inside monitor work area).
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
        let palette = HudPalette::for_platform(UiPlatform::Windows, theme);
        let safe_bounds = resolve_work_area(anchor_region, screen_bounds);
        let rect = compute_ocr_panel_rect(anchor_region, safe_bounds);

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

        let edit_w = (rect.width - BODY_PAD * 2 - 4).max(80);
        let edit_h = (rect.height - HEADER_H - FOOTER_H - 16).max(60);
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
                BODY_PAD + 2,
                HEADER_H + 8,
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

        let edit_font = create_ui_font(15, false);
        let bg_rgb = COLORREF(
            u32::from(palette.surface.r)
                | (u32::from(palette.surface.g) << 8)
                | (u32::from(palette.surface.b) << 16),
        );
        let edit_bg_brush = unsafe { CreateSolidBrush(bg_rgb) };
        let initial_text = match locale {
            UiLocale::ZhCn => "\u{6b63}\u{5728}\u{8bc6}\u{522b}\u{6587}\u{5b57}...",
            UiLocale::En => "Recognizing text...",
        };
        let wide_init = HSTRING::from(initial_text);
        unsafe {
            let _ = SendMessageW(edit_hwnd, WM_SETFONT, Some(WPARAM(edit_font.0 as usize)), Some(LPARAM(1)));
            let _ = SetWindowTextW(edit_hwnd, &wide_init);
        }

        let state = Box::new(OcrHwndState {
            status: OcrPanelStatus::Loading,
            palette,
            locale,
            hovered: None,
            tracking_leave: false,
            copied_flash: false,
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

    /// Updates the floating OCR window status and text content on the UI thread.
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
            let body = match &status {
                OcrPanelStatus::Loading => match st.locale {
                    UiLocale::ZhCn => "\u{6b63}\u{5728}\u{8bc6}\u{522b}\u{6587}\u{5b57}...".to_string(),
                    UiLocale::En => "Recognizing text...".to_string(),
                },
                OcrPanelStatus::Ready { text, .. } => text.replace('\n', "\r\n"),
                OcrPanelStatus::Empty { .. } => match st.locale {
                    UiLocale::ZhCn => "\u{672a}\u{8bc6}\u{522b}\u{5230}\u{6587}\u{5b57}\u{6216}\u{4e8c}\u{7ef4}\u{7801}\u{3002}".to_string(),
                    UiLocale::En => "No text or QR code detected.".to_string(),
                },
                OcrPanelStatus::Error(msg) => match st.locale {
                    UiLocale::ZhCn => format!("\u{8bc6}\u{522b}\u{5931}\u{8d25}\u{ff1a}{msg}"),
                    UiLocale::En => format!("OCR failed: {msg}"),
                },
            };
            st.status = status;
            let wide = HSTRING::from(body);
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

fn compute_ocr_panel_rect(anchor: RectI32, screen: RectI32) -> RectI32 {
    let min_x = screen.x + SCREEN_MARGIN;
    let max_x = (screen.right() - SCREEN_MARGIN - PANEL_W).max(min_x);
    let min_y = screen.y + SCREEN_MARGIN;
    let max_y = (screen.bottom() - SCREEN_MARGIN - PANEL_H).max(min_y);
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
    RectI32::new(x, y, PANEL_W, PANEL_H)
}

fn chrome_buttons(w: f32, h: f32) -> [WinBtn; 3] {
    let close_top = WinBtn {
        kind: BtnKind::CloseTop,
        x: w - 34.0,
        y: 7.0,
        w: 24.0,
        h: 24.0,
    };
    let btn_h = 28.0_f32;
    let btn_y = h - (FOOTER_H as f32) + ((FOOTER_H as f32) - btn_h) * 0.5;
    let close_w = 60.0;
    let copy_w = 88.0;
    let close_x = w - 10.0 - close_w;
    let copy_x = close_x - 8.0 - copy_w;
    [
        close_top,
        WinBtn {
            kind: BtnKind::CopyAll,
            x: copy_x,
            y: btn_y,
            w: copy_w,
            h: btn_h,
        },
        WinBtn {
            kind: BtnKind::CloseBottom,
            x: close_x,
            y: btn_y,
            w: close_w,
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
                u32::from(st.palette.ink.r)
                    | (u32::from(st.palette.ink.g) << 8)
                    | (u32::from(st.palette.ink.b) << 16),
            );
            let bg = COLORREF(
                u32::from(st.palette.surface.r)
                    | (u32::from(st.palette.surface.g) << 8)
                    | (u32::from(st.palette.surface.b) << 16),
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
            let btns = chrome_buttons((rc.right - rc.left).max(1) as f32, (rc.bottom - rc.top).max(1) as f32);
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
            let btns = chrome_buttons((rc.right - rc.left).max(1) as f32, (rc.bottom - rc.top).max(1) as f32);
            if let Some(btn) = btns.iter().find(|b| b.contains(x, y)) {
                match btn.kind {
                    BtnKind::CloseTop | BtnKind::CloseBottom => {
                        let cb = st.callback.clone();
                        cb(OcrPanelAction::Close);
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
    semibold: bool,
    centered: bool,
}

fn paint_ocr_window(hdc: HDC, st: &mut OcrHwndState, w: u32, h: u32) {
    let Some(mut pixmap) = Pixmap::new(w, h) else {
        return;
    };
    pixmap.fill(to_skia(ColorRgba::rgba(
        st.palette.surface.r,
        st.palette.surface.g,
        st.palette.surface.b,
        255,
    )));
    stroke_round_rect(
        &mut pixmap,
        0.5,
        0.5,
        (w as f32 - 1.0).max(1.0),
        (h as f32 - 1.0).max(1.0),
        8.0,
        st.palette.border,
        1.0,
    );

    let dot_color = match &st.status {
        OcrPanelStatus::Loading => ColorRgba::rgba(0xF5, 0x9E, 0x0B, 0xFF),
        OcrPanelStatus::Ready { .. } => ColorRgba::rgba(0x10, 0xB9, 0x81, 0xFF),
        OcrPanelStatus::Empty { .. } => ColorRgba::rgba(0x94, 0xA3, 0xB8, 0xFF),
        OcrPanelStatus::Error(_) => st.palette.danger,
    };
    fill_circle(&mut pixmap, 16.0, HEADER_H as f32 * 0.5, 4.0, dot_color);

    let mut sep = PathBuilder::new();
    sep.move_to(10.0, HEADER_H as f32);
    sep.line_to((w as f32 - 10.0).max(10.0), HEADER_H as f32);
    if let Some(p) = sep.finish() {
        stroke_path(
            &mut pixmap,
            &p,
            ColorRgba::rgba(st.palette.border.r, st.palette.border.g, st.palette.border.b, 140),
            1.0,
        );
    }

    let mut texts: Vec<TextRun> = Vec::with_capacity(4);
    let header_title = format_header_title(&st.status, st.locale, st.copied_flash);
    texts.push(TextRun {
        text: header_title,
        rect: RectI32::new(26, 0, (w as i32 - 66).max(40), HEADER_H),
        color: st.palette.ink,
        font_px: 13,
        semibold: true,
        centered: false,
    });

    let hint = match st.locale {
        UiLocale::ZhCn => "\u{53ef}\u{76f4}\u{63a5}\u{9009}\u{4e2d}\u{7f16}\u{8f91} \u{00B7} Esc \u{5173}\u{95ed}",
        UiLocale::En => "Editable \u{00B7} Esc to close",
    };
    texts.push(TextRun {
        text: hint.to_string(),
        rect: RectI32::new(12, h as i32 - FOOTER_H, 190, FOOTER_H),
        color: ColorRgba::rgba(st.palette.ink.r, st.palette.ink.g, st.palette.ink.b, 165),
        font_px: 12,
        semibold: false,
        centered: false,
    });

    let has_text = matches!(st.status, OcrPanelStatus::Ready { .. });
    for btn in chrome_buttons(w as f32, h as f32) {
        let hovered = st.hovered == Some(btn.kind);
        match btn.kind {
            BtnKind::CloseTop => {
                let fg = if hovered {
                    fill_round_rect(
                        &mut pixmap,
                        btn.x,
                        btn.y,
                        btn.w,
                        btn.h,
                        5.0,
                        ColorRgba::rgba(st.palette.danger.r, st.palette.danger.g, st.palette.danger.b, 42),
                    );
                    st.palette.danger
                } else {
                    st.palette.ink
                };
                let cx = btn.x + btn.w * 0.5;
                let cy = btn.y + btn.h * 0.5;
                let mut pb = PathBuilder::new();
                pb.move_to(cx - 4.0, cy - 4.0);
                pb.line_to(cx + 4.0, cy + 4.0);
                pb.move_to(cx + 4.0, cy - 4.0);
                pb.line_to(cx - 4.0, cy + 4.0);
                if let Some(p) = pb.finish() {
                    stroke_path(&mut pixmap, &p, fg, 1.6);
                }
            }
            BtnKind::CopyAll => {
                let fill = if !has_text {
                    st.palette.surface_hover
                } else if hovered {
                    ColorRgba::rgba(0x05, 0x96, 0x69, 0xFF)
                } else {
                    ColorRgba::rgba(0x10, 0xB9, 0x81, 0xFF)
                };
                fill_round_rect(&mut pixmap, btn.x, btn.y, btn.w, btn.h, 5.0, fill);
                let label = match st.locale {
                    UiLocale::ZhCn => {
                        if st.copied_flash {
                            "\u{5df2}\u{590d}\u{5236} \u{2713}"
                        } else {
                            "\u{590d}\u{5236}\u{5168}\u{90e8}"
                        }
                    }
                    UiLocale::En => {
                        if st.copied_flash {
                            "Copied \u{2713}"
                        } else {
                            "Copy All"
                        }
                    }
                };
                texts.push(TextRun {
                    text: label.to_string(),
                    rect: RectI32::new(btn.x as i32, btn.y as i32, btn.w as i32, btn.h as i32),
                    color: if has_text {
                        ColorRgba::rgba(255, 255, 255, 255)
                    } else {
                        st.palette.ink
                    },
                    font_px: 13,
                    semibold: true,
                    centered: true,
                });
            }
            BtnKind::CloseBottom => {
                if hovered {
                    fill_round_rect(&mut pixmap, btn.x, btn.y, btn.w, btn.h, 5.0, st.palette.surface_hover);
                } else {
                    stroke_round_rect(&mut pixmap, btn.x, btn.y, btn.w, btn.h, 5.0, st.palette.border, 1.0);
                }
                let label = match st.locale {
                    UiLocale::ZhCn => "\u{5173}\u{95ed}",
                    UiLocale::En => "Close",
                };
                texts.push(TextRun {
                    text: label.to_string(),
                    rect: RectI32::new(btn.x as i32, btn.y as i32, btn.w as i32, btn.h as i32),
                    color: st.palette.ink,
                    font_px: 13,
                    semibold: true,
                    centered: true,
                });
            }
        }
    }

    present_pixmap(hdc, pixmap.data(), w, h, &texts, &mut st.scratch_bgra);
}

fn format_header_title(status: &OcrPanelStatus, locale: UiLocale, copied_flash: bool) -> String {
    match (status, locale) {
        (OcrPanelStatus::Loading, UiLocale::ZhCn) => {
            "OCR \u{6587}\u{5b57}\u{8bc6}\u{522b} \u{00B7} \u{8bc6}\u{522b}\u{4e2d}...".to_string()
        }
        (OcrPanelStatus::Loading, UiLocale::En) => "OCR \u{00B7} Recognizing...".to_string(),
        (
            OcrPanelStatus::Ready {
                line_count,
                qr_count,
                elapsed_ms,
                ..
            },
            UiLocale::ZhCn,
        ) => {
            let suffix = if copied_flash {
                "\u{5df2}\u{590d}\u{5236}"
            } else {
                "\u{5df2}\u{5b8c}\u{6210}"
            };
            if *qr_count > 0 && *line_count == 0 {
                format!("OCR \u{00B7} {qr_count}\u{4e2a}\u{4e8c}\u{7ef4}\u{7801} \u{00B7} {suffix} ({elapsed_ms}ms)")
            } else {
                format!("OCR \u{00B7} {line_count}\u{884c} \u{00B7} {suffix} ({elapsed_ms}ms)")
            }
        }
        (
            OcrPanelStatus::Ready {
                line_count,
                elapsed_ms,
                ..
            },
            UiLocale::En,
        ) => {
            let suffix = if copied_flash { "Copied" } else { "Done" };
            format!("OCR \u{00B7} {line_count} lines \u{00B7} {suffix} ({elapsed_ms}ms)")
        }
        (OcrPanelStatus::Empty { elapsed_ms }, UiLocale::ZhCn) => {
            format!("OCR \u{00B7} \u{672a}\u{8bc6}\u{522b}\u{5230}\u{6587}\u{5b57} ({elapsed_ms}ms)")
        }
        (OcrPanelStatus::Empty { elapsed_ms }, UiLocale::En) => {
            format!("OCR \u{00B7} No text found ({elapsed_ms}ms)")
        }
        (OcrPanelStatus::Error(_), UiLocale::ZhCn) => {
            "OCR \u{00B7} \u{8bc6}\u{522b}\u{5931}\u{8d25}".to_string()
        }
        (OcrPanelStatus::Error(_), UiLocale::En) => "OCR \u{00B7} Failed".to_string(),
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
