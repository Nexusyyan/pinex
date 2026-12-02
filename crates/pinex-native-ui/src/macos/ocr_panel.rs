//! Native macOS zero-WebView floating OCR Result sheet (`PinexOcrPanel`).
//!
//! Crisp Apple / Fluent-aligned elevated sheet: pure white (`#FFFFFF`) light canvas and deep
//! obsidian (`#222327`) dark canvas with subtle utility header/footer hairlines, dynamic
//! content-driven height (`200..460pt`), smart Join Lines toggle, native Cmd+A/C/X/V & Esc
//! editing, and 0 MB residual RAM once closed.

#![cfg(target_os = "macos")]

use std::cell::RefCell;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSBorderType, NSColor, NSCursor, NSEvent,
    NSEventModifierFlags, NSFloatingWindowLevel, NSFont, NSFontAttributeName, NSFontWeightMedium,
    NSFontWeightRegular, NSFontWeightSemibold, NSForegroundColorAttributeName, NSGraphicsContext,
    NSLineCapStyle, NSLineJoinStyle, NSMutableParagraphStyle, NSPanel, NSScreen, NSScrollView,
    NSStringDrawing, NSTextView, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGSize};
use objc2_foundation::{MainThreadMarker, NSDictionary, NSPoint, NSRect, NSSize, NSString};
use pinex_canvas::doc::ColorRgba;
use pinex_core::geometry::RectI32;

use crate::events::{OcrPanelAction, OcrPanelCallback, OcrPanelStatus};
use crate::macos::overlay_hud::{ns_color, ns_color_with_alpha};
use crate::macos::{cg_rect_to_appkit_rect, primary_display_height, visible_work_area_for_rect};
use crate::toolbar::{UiLocale, UiTheme};

const PANEL_W: i32 = 448;
const PANEL_MIN_H: i32 = 216;
const PANEL_MAX_H: i32 = 460;
const HEADER_H: f64 = 38.0;
const FOOTER_H: f64 = 42.0;
const CARD_RADIUS: CGFloat = 10.0;
const SCREEN_MARGIN: i32 = 12;

/// Visual palette tailored specifically for the crisp OCR document sheet (Light + Dark).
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
                canvas: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0xFA),
                chrome_bar: ColorRgba::rgba(0xF8, 0xF9, 0xFA, 0xFA),
                hairline: ColorRgba::rgba(0x00, 0x00, 0x00, 0x13),
                outer_border: ColorRgba::rgba(0x00, 0x00, 0x00, 0x1E),
                ink: ColorRgba::rgba(0x1A, 0x1A, 0x1C, 0xFF),
                muted: ColorRgba::rgba(0x6E, 0x73, 0x7D, 0xFF),
                ghost_fill: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0xFF),
                ghost_hover: ColorRgba::rgba(0x00, 0x00, 0x00, 0x0C),
                ghost_border: ColorRgba::rgba(0x00, 0x00, 0x00, 0x20),
                accent: ColorRgba::rgba(0x00, 0x67, 0xC0, 0xFF),
                accent_hover: ColorRgba::rgba(0x00, 0x5A, 0xA8, 0xFF),
                on_accent: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0xFF),
                danger: ColorRgba::rgba(0xC4, 0x2B, 0x1C, 0xFF),
            },
            UiTheme::Dark => Self {
                canvas: ColorRgba::rgba(0x22, 0x23, 0x27, 0xFA),
                chrome_bar: ColorRgba::rgba(0x1B, 0x1C, 0x20, 0xFA),
                hairline: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0x15),
                outer_border: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0x22),
                ink: ColorRgba::rgba(0xF3, 0xF4, 0xF6, 0xFF),
                muted: ColorRgba::rgba(0x9A, 0xA0, 0xAC, 0xFF),
                ghost_fill: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0x0D),
                ghost_hover: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0x18),
                ghost_border: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0x20),
                accent: ColorRgba::rgba(0x60, 0xCD, 0xFF, 0xFF),
                accent_hover: ColorRgba::rgba(0x78, 0xD6, 0xFF, 0xFF),
                on_accent: ColorRgba::rgba(0x0A, 0x0A, 0x0A, 0xFF),
                danger: ColorRgba::rgba(0xFF, 0x99, 0xA4, 0xFF),
            },
        }
    }
}

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "PinexOcrFloatingPanel"]
    struct PinexOcrFloatingPanel;

    impl PinexOcrFloatingPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(constrainFrameRect:toScreen:))]
        fn constrain_frame_rect_to_screen(
            &self,
            frame_rect: NSRect,
            _screen: Option<&NSScreen>,
        ) -> NSRect {
            frame_rect
        }
    }
);

struct OcrTextIvars {
    callback: RefCell<OcrPanelCallback>,
}

define_class!(
    #[unsafe(super(NSTextView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = OcrTextIvars]
    #[name = "PinexOcrTextView"]
    struct PinexOcrTextView;

    impl PinexOcrTextView {
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            autoreleasepool(|_| {
                if event.keyCode() == 53 {
                    let cb = self.ivars().callback.borrow().clone();
                    cb(OcrPanelAction::Close);
                    return true;
                }
                let mods = event.modifierFlags();
                if mods.contains(NSEventModifierFlags::Command)
                    && let Some(chars) = event.charactersIgnoringModifiers()
                {
                    let lower = chars.to_string().to_lowercase();
                    match lower.as_str() {
                        "c" => {
                            let _: () = unsafe {
                                msg_send![self, copy: std::ptr::null::<AnyObject>()]
                            };
                            return true;
                        }
                        "a" => {
                            let _: () = unsafe {
                                msg_send![self, selectAll: std::ptr::null::<AnyObject>()]
                            };
                            return true;
                        }
                        "x" => {
                            let _: () = unsafe {
                                msg_send![self, cut: std::ptr::null::<AnyObject>()]
                            };
                            return true;
                        }
                        "v" => {
                            let _: () = unsafe {
                                msg_send![self, paste: std::ptr::null::<AnyObject>()]
                            };
                            return true;
                        }
                        _ => {}
                    }
                }
                unsafe { msg_send![super(self), performKeyEquivalent: event] }
            })
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if event.keyCode() == 53 {
                let cb = self.ivars().callback.borrow().clone();
                cb(OcrPanelAction::Close);
                return;
            }
            let _: () = unsafe { msg_send![super(self), keyDown: event] };
        }
    }
);

impl PinexOcrTextView {
    fn new(mtm: MainThreadMarker, frame: NSRect, callback: OcrPanelCallback) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(OcrTextIvars {
            callback: RefCell::new(callback),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChromeBtnKind {
    CloseTop,
    JoinLines,
    CopyAll,
}

#[derive(Clone, Copy)]
struct ChromeBtn {
    kind: ChromeBtnKind,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl ChromeBtn {
    fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

struct OcrChromeState {
    status: OcrPanelStatus,
    colors: SheetColors,
    locale: UiLocale,
    hovered: Option<ChromeBtnKind>,
    copied_flash: bool,
    lines_joined: bool,
    original_text: String,
    callback: OcrPanelCallback,
}

struct OcrChromeIvars {
    state: RefCell<OcrChromeState>,
    text_view: Retained<PinexOcrTextView>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = OcrChromeIvars]
    #[name = "PinexOcrChromeView"]
    struct PinexOcrChromeView;

    impl PinexOcrChromeView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            autoreleasepool(|_| {
                let st = self.ivars().state.borrow();
                draw_ocr_chrome(&st, self.bounds());
            });
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                let local = self.convertPoint_fromView(event.locationInWindow(), None);
                let btns = chrome_buttons(self.bounds());
                let next_hover = btns
                    .iter()
                    .find(|b| b.contains(local.x, local.y))
                    .map(|b| b.kind);
                if next_hover.is_some() {
                    NSCursor::pointingHandCursor().set();
                } else {
                    NSCursor::arrowCursor().set();
                }
                let changed = {
                    let mut st = self.ivars().state.borrow_mut();
                    let diff = st.hovered != next_hover;
                    st.hovered = next_hover;
                    diff
                };
                if changed {
                    self.setNeedsDisplay(true);
                }
            });
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                let local = self.convertPoint_fromView(event.locationInWindow(), None);
                let btns = chrome_buttons(self.bounds());
                if let Some(btn) = btns.iter().find(|b| b.contains(local.x, local.y)) {
                    match btn.kind {
                        ChromeBtnKind::CloseTop => {
                            let cb = self.ivars().state.borrow().callback.clone();
                            cb(OcrPanelAction::Close);
                        }
                        ChromeBtnKind::JoinLines => {
                            let next_payload = {
                                let mut st = self.ivars().state.borrow_mut();
                                if !matches!(st.status, OcrPanelStatus::Ready { .. }) {
                                    None
                                } else {
                                    st.lines_joined = !st.lines_joined;
                                    st.copied_flash = true;
                                    let text = if st.lines_joined {
                                        join_ocr_lines(&st.original_text)
                                    } else {
                                        st.original_text.clone()
                                    };
                                    Some((text, st.colors, st.callback.clone()))
                                }
                            };
                            if let Some((text, colors, cb)) = next_payload {
                                self.ivars().text_view.setString(&NSString::from_str(&text));
                                configure_text_view(&self.ivars().text_view, colors);
                                self.setNeedsDisplay(true);
                                cb(OcrPanelAction::CopyText(text));
                            }
                        }
                        ChromeBtnKind::CopyAll => {
                            let text = self.ivars().text_view.string().to_string();
                            if !text.trim().is_empty() {
                                {
                                    let mut st = self.ivars().state.borrow_mut();
                                    st.copied_flash = true;
                                }
                                self.setNeedsDisplay(true);
                                let cb = self.ivars().state.borrow().callback.clone();
                                cb(OcrPanelAction::CopyText(text));
                            }
                        }
                    }
                    return;
                }

                // Dragging the header moves the floating OCR sheet smoothly.
                if local.y <= HEADER_H
                    && let Some(win) = self.window()
                {
                    let _: () = unsafe { msg_send![&*win, performWindowDragWithEvent: event] };
                }
            });
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if event.keyCode() == 53 {
                let cb = self.ivars().state.borrow().callback.clone();
                cb(OcrPanelAction::Close);
            }
        }
    }
);

impl PinexOcrChromeView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        state: OcrChromeState,
        text_view: Retained<PinexOcrTextView>,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(OcrChromeIvars {
            state: RefCell::new(state),
            text_view,
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);

        let tracking_opts = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let tracking = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                view.bounds(),
                tracking_opts,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&tracking);
        view
    }
}

/// Native macOS zero-WebView floating OCR Result sheet handle.
pub struct PinexOcrPanel {
    panel: Retained<PinexOcrFloatingPanel>,
    chrome_view: Retained<PinexOcrChromeView>,
    scroll_view: Retained<NSScrollView>,
    text_view: Retained<PinexOcrTextView>,
    anchor_region: RectI32,
    safe_bounds: RectI32,
    primary_h: f64,
}

impl PinexOcrPanel {
    /// Opens the floating OCR Result sheet anchored cleanly beside `anchor_region` (above Dock).
    pub fn open(
        mtm: MainThreadMarker,
        anchor_region: RectI32,
        screen_bounds: RectI32,
        theme: UiTheme,
        locale: UiLocale,
        callback: OcrPanelCallback,
    ) -> Result<Self, String> {
        autoreleasepool(|_| {
            let primary_h = primary_display_height(mtm);
            let colors = SheetColors::for_theme(theme);
            let safe_bounds = visible_work_area_for_rect(mtm, anchor_region, screen_bounds);
            let panel_cg = compute_ocr_panel_rect(anchor_region, safe_bounds, PANEL_MIN_H);
            let panel_rect = cg_rect_to_appkit_rect(panel_cg, primary_h);

            let panel: Retained<PinexOcrFloatingPanel> = unsafe {
                msg_send![
                    mtm.alloc::<PinexOcrFloatingPanel>(),
                    initWithContentRect: panel_rect,
                    styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                    backing: NSBackingStoreType::Buffered,
                    defer: false
                ]
            };
            panel.setLevel(NSFloatingWindowLevel);
            panel.setFloatingPanel(true);
            panel.setBecomesKeyOnlyIfNeeded(false);
            panel.setHidesOnDeactivate(false);
            panel.setOpaque(false);
            panel.setHasShadow(true);
            panel.setBackgroundColor(Some(&NSColor::clearColor()));
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            panel.setFrame_display(panel_rect, false);

            let local = NSRect::new(NSPoint::new(0.0, 0.0), panel_rect.size);
            let scroll_rect = body_canvas_rect(local);
            let text_frame = NSRect::new(NSPoint::new(0.0, 0.0), scroll_rect.size);
            let text_view = PinexOcrTextView::new(mtm, text_frame, callback.clone());
            configure_text_view(&text_view, colors);

            let initial_placeholder = match locale {
                UiLocale::ZhCn => "\u{6b63}\u{5728}\u{8bc6}\u{522b}\u{6587}\u{5b57}...",
                UiLocale::En => "Recognizing text...",
            };
            text_view.setString(&NSString::from_str(initial_placeholder));
            text_view.setTextColor(Some(&ns_color(colors.muted)));

            let scroll_view = NSScrollView::initWithFrame(mtm.alloc(), scroll_rect);
            scroll_view.setBorderType(NSBorderType::NoBorder);
            scroll_view.setDrawsBackground(false);
            scroll_view.setHasVerticalScroller(true);
            scroll_view.setDocumentView(Some(&text_view));

            let chrome_view = PinexOcrChromeView::new(
                mtm,
                local,
                OcrChromeState {
                    status: OcrPanelStatus::Loading,
                    colors,
                    locale,
                    hovered: None,
                    copied_flash: false,
                    lines_joined: false,
                    original_text: String::new(),
                    callback,
                },
                text_view.clone(),
            );
            if let Some(layer) = chrome_view.layer() {
                layer.setCornerRadius(CARD_RADIUS);
                layer.setMasksToBounds(true);
                layer.setContentsScale(panel.backingScaleFactor().max(1.0));
            }
            chrome_view.addSubview(&scroll_view);
            panel.setContentView(Some(&chrome_view));
            panel.makeKeyAndOrderFront(None);

            Ok(Self {
                panel,
                chrome_view,
                scroll_view,
                text_view,
                anchor_region,
                safe_bounds,
                primary_h,
            })
        })
    }

    /// Updates the sheet with completed OCR/QR status and smoothly adapts height to content.
    pub fn set_status(&self, status: OcrPanelStatus) {
        autoreleasepool(|_| {
            let (body_text, muted_body, colors, target_h) = {
                let mut st = self.chrome_view.ivars().state.borrow_mut();
                st.copied_flash = matches!(status, OcrPanelStatus::Ready { copied: true, .. });
                st.lines_joined = false;
                let locale = st.locale;
                let colors = st.colors;
                let (body, muted) = match &status {
                    OcrPanelStatus::Loading => (
                        match locale {
                            UiLocale::ZhCn => "\u{6b63}\u{5728}\u{8bc6}\u{522b}\u{6587}\u{5b57}...".to_string(),
                            UiLocale::En => "Recognizing text...".to_string(),
                        },
                        true,
                    ),
                    OcrPanelStatus::Ready { text, .. } => {
                        st.original_text = text.clone();
                        (text.clone(), false)
                    }
                    OcrPanelStatus::Empty { .. } => {
                        st.original_text.clear();
                        (
                            match locale {
                                UiLocale::ZhCn => "\u{672a}\u{8bc6}\u{522b}\u{5230}\u{6587}\u{5b57}\u{6216}\u{4e8c}\u{7ef4}\u{7801}\u{3002}\n\u{53ef}\u{5c1d}\u{8bd5}\u{653e}\u{5927}\u{9009}\u{533a}\u{540e}\u{91cd}\u{8bd5}\u{3002}".to_string(),
                                UiLocale::En => "No text or QR code detected.".to_string(),
                            },
                            true,
                        )
                    }
                    OcrPanelStatus::Error(msg) => {
                        st.original_text.clear();
                        (
                            match locale {
                                UiLocale::ZhCn => format!("\u{8bc6}\u{522b}\u{5931}\u{8d25}\u{ff1a}{msg}"),
                                UiLocale::En => format!("OCR failed: {msg}"),
                            },
                            true,
                        )
                    }
                };
                let target_h = estimate_panel_height(&body);
                st.status = status;
                (body, muted, colors, target_h)
            };

            // Resize panel height smoothly to fit multi-line OCR results without cramping.
            let next_cg = compute_ocr_panel_rect(self.anchor_region, self.safe_bounds, target_h);
            let next_appkit = cg_rect_to_appkit_rect(next_cg, self.primary_h);
            let next_local = NSRect::new(NSPoint::new(0.0, 0.0), next_appkit.size);
            self.panel.setFrame_display(next_appkit, true);
            self.chrome_view.setFrame(next_local);
            let next_scroll = body_canvas_rect(next_local);
            self.scroll_view.setFrame(next_scroll);
            self.text_view.setFrame(NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(next_scroll.size.width, next_scroll.size.height),
            ));

            self.text_view.setString(&NSString::from_str(&body_text));
            configure_text_view(&self.text_view, colors);
            if muted_body {
                self.text_view.setTextColor(Some(&ns_color(colors.muted)));
            }
            let _ = self.panel.makeFirstResponder(Some(&self.text_view));
            self.chrome_view.setNeedsDisplay(true);
        });
    }

    /// Closes the floating OCR sheet and immediately frees native views.
    pub fn close(&self) {
        autoreleasepool(|_| {
            NSCursor::arrowCursor().set();
            self.panel.orderOut(None);
            self.panel.close();
        });
    }
}

impl Drop for PinexOcrPanel {
    fn drop(&mut self) {
        self.close();
    }
}

/// Joins hard OCR line breaks cleanly: CJK neighbors join without extra space while Latin/digit
/// neighbors join with a single space, preserving blank-line paragraph breaks.
pub(crate) fn join_ocr_lines(raw: &str) -> String {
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
    (HEADER_H as i32 + FOOTER_H as i32 + body_h).clamp(PANEL_MIN_H, PANEL_MAX_H)
}

fn configure_text_view(text_view: &PinexOcrTextView, colors: SheetColors) {
    text_view.setEditable(true);
    text_view.setSelectable(true);
    text_view.setDrawsBackground(false);
    text_view.setHorizontallyResizable(false);
    text_view.setVerticallyResizable(true);
    text_view.setTextContainerInset(NSSize::new(16.0, 14.0));

    let para = NSMutableParagraphStyle::new();
    para.setLineSpacing(5.5);
    text_view.setDefaultParagraphStyle(Some(&para));

    let font = NSFont::systemFontOfSize_weight(13.5, unsafe { NSFontWeightRegular });
    text_view.setFont(Some(&font));
    let ink = ns_color(colors.ink);
    text_view.setTextColor(Some(&ink));
    text_view.setInsertionPointColor(Some(&ns_color(colors.accent)));
}

fn body_canvas_rect(bounds: NSRect) -> NSRect {
    NSRect::new(
        NSPoint::new(0.0, HEADER_H),
        NSSize::new(
            bounds.size.width.max(120.0),
            (bounds.size.height - HEADER_H - FOOTER_H).max(60.0),
        ),
    )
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

fn chrome_buttons(bounds: NSRect) -> [ChromeBtn; 3] {
    let w = bounds.size.width;
    let h = bounds.size.height;
    let close_top = ChromeBtn {
        kind: ChromeBtnKind::CloseTop,
        x: w - 33.0,
        y: (HEADER_H - 24.0) * 0.5,
        w: 24.0,
        h: 24.0,
    };
    let btn_h = 26.0;
    let btn_y = h - FOOTER_H + (FOOTER_H - btn_h) * 0.5;
    let copy_w = 66.0;
    let join_w = 72.0;
    let copy_x = w - 12.0 - copy_w;
    let join_x = copy_x - 8.0 - join_w;
    [
        close_top,
        ChromeBtn {
            kind: ChromeBtnKind::JoinLines,
            x: join_x,
            y: btn_y,
            w: join_w,
            h: btn_h,
        },
        ChromeBtn {
            kind: ChromeBtnKind::CopyAll,
            x: copy_x,
            y: btn_y,
            w: copy_w,
            h: btn_h,
        },
    ]
}

fn draw_ocr_chrome(st: &OcrChromeState, bounds: NSRect) {
    let w = bounds.size.width;
    let h = bounds.size.height;

    // 1. Pure crisp full-bleed document canvas + subtle top/bottom utility strips clipped to card.
    NSGraphicsContext::saveGraphicsState_class();
    let card = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
        bounds,
        CARD_RADIUS,
        CARD_RADIUS,
    );
    card.addClip();
    ns_color(st.colors.canvas).setFill();
    card.fill();

    let header_rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, HEADER_H));
    ns_color(st.colors.chrome_bar).setFill();
    NSBezierPath::fillRect(header_rect);

    let footer_rect = NSRect::new(NSPoint::new(0.0, h - FOOTER_H), NSSize::new(w, FOOTER_H));
    ns_color(st.colors.chrome_bar).setFill();
    NSBezierPath::fillRect(footer_rect);
    NSGraphicsContext::restoreGraphicsState_class();

    // Whisper-fine 0.5pt structural hairlines separating utility strips from the pure text canvas.
    ns_color(st.colors.hairline).setStroke();
    let sep_top = NSBezierPath::bezierPath();
    sep_top.setLineWidth(0.75);
    sep_top.moveToPoint(NSPoint::new(0.0, HEADER_H));
    sep_top.lineToPoint(NSPoint::new(w, HEADER_H));
    sep_top.stroke();

    let sep_bot = NSBezierPath::bezierPath();
    sep_bot.setLineWidth(0.75);
    sep_bot.moveToPoint(NSPoint::new(0.0, h - FOOTER_H));
    sep_bot.lineToPoint(NSPoint::new(w, h - FOOTER_H));
    sep_bot.stroke();

    // 3. Header: refined 13x13pt vector scan icon + crisp title + quiet secondary metadata text.
    draw_scan_glyph(14.0, (HEADER_H - 13.0) * 0.5, st.colors.accent);

    let title = match st.locale {
        UiLocale::ZhCn => "\u{6587}\u{5b57}\u{8bc6}\u{522b}",
        UiLocale::En => "Text Recognition",
    };
    let title_font = NSFont::systemFontOfSize_weight(12.5, unsafe { NSFontWeightSemibold });
    let ink = ns_color(st.colors.ink);
    let tsz = measure_text(title, &title_font, &ink);
    let title_x = 33.0;
    draw_text_at(title, title_x, (HEADER_H - tsz.height) * 0.5, &title_font, &ink);

    let meta = format_meta_caption(&st.status, st.locale);
    let meta_font = NSFont::systemFontOfSize_weight(11.5, unsafe { NSFontWeightRegular });
    let meta_color = match &st.status {
        OcrPanelStatus::Error(_) => ns_color(st.colors.danger),
        _ => ns_color(st.colors.muted),
    };
    let msz = measure_text(&meta, &meta_font, &meta_color);
    draw_text_at(
        &meta,
        title_x + tsz.width + 10.0,
        (HEADER_H - msz.height) * 0.5 + 0.5,
        &meta_font,
        &meta_color,
    );

    // 4. Calm monochrome footer status caption (zero competing green/blue color clash).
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
    let note_font = NSFont::systemFontOfSize_weight(11.0, unsafe { NSFontWeightRegular });
    let muted = ns_color(st.colors.muted);
    let nsz = measure_text(footer_note, &note_font, &muted);
    let note_x = if matches!(st.status, OcrPanelStatus::Ready { .. }) && st.copied_flash {
        draw_mini_check(14.0, h - FOOTER_H + FOOTER_H * 0.5, st.colors.accent);
        28.0
    } else {
        14.0
    };
    draw_text_at(
        footer_note,
        note_x,
        h - FOOTER_H + (FOOTER_H - nsz.height) * 0.5,
        &note_font,
        &muted,
    );

    // 5. Crisp controls: top-right circular X + bottom Join Lines secondary + refined Copy primary.
    let btns = chrome_buttons(bounds);
    let btn_font = NSFont::systemFontOfSize_weight(11.5, unsafe { NSFontWeightMedium });
    let primary_font = NSFont::systemFontOfSize_weight(11.5, unsafe { NSFontWeightSemibold });
    let has_text = matches!(st.status, OcrPanelStatus::Ready { .. });

    for btn in btns {
        let rect = NSRect::new(NSPoint::new(btn.x, btn.y), NSSize::new(btn.w, btn.h));
        let hovered = st.hovered == Some(btn.kind);

        match btn.kind {
            ChromeBtnKind::CloseTop => {
                if hovered {
                    let circle = NSBezierPath::bezierPathWithOvalInRect(rect);
                    ns_color(st.colors.ghost_hover).setFill();
                    circle.fill();
                }
                let fg = if hovered {
                    ns_color(st.colors.ink)
                } else {
                    ns_color(st.colors.muted)
                };
                let cx = btn.x + btn.w * 0.5;
                let cy = btn.y + btn.h * 0.5;
                fg.setStroke();
                let xp = NSBezierPath::bezierPath();
                xp.setLineWidth(1.35);
                xp.setLineCapStyle(NSLineCapStyle::Round);
                xp.moveToPoint(NSPoint::new(cx - 3.6, cy - 3.6));
                xp.lineToPoint(NSPoint::new(cx + 3.6, cy + 3.6));
                xp.moveToPoint(NSPoint::new(cx + 3.6, cy - 3.6));
                xp.lineToPoint(NSPoint::new(cx - 3.6, cy + 3.6));
                xp.stroke();
            }
            ChromeBtnKind::JoinLines => {
                if !has_text {
                    continue;
                }
                let pill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 6.0, 6.0);
                if st.lines_joined {
                    ns_color_with_alpha(st.colors.accent, 0.14).setFill();
                    pill.fill();
                    ns_color_with_alpha(st.colors.accent, 0.45).setStroke();
                    pill.setLineWidth(0.75);
                    pill.stroke();
                } else {
                    let fill = if hovered {
                        ns_color(st.colors.ghost_hover)
                    } else {
                        ns_color(st.colors.ghost_fill)
                    };
                    fill.setFill();
                    pill.fill();
                    ns_color(st.colors.ghost_border).setStroke();
                    pill.setLineWidth(0.75);
                    pill.stroke();
                }
                let fg = if st.lines_joined {
                    ns_color(st.colors.accent)
                } else {
                    ns_color(st.colors.ink)
                };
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
                let sz = measure_text(label, &btn_font, &fg);
                draw_text_at(
                    label,
                    btn.x + (btn.w - sz.width) * 0.5,
                    btn.y + (btn.h - sz.height) * 0.5,
                    &btn_font,
                    &fg,
                );
            }
            ChromeBtnKind::CopyAll => {
                let pill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 6.0, 6.0);
                let (fill, fg) = if !has_text {
                    (
                        ns_color(st.colors.ghost_hover),
                        ns_color_with_alpha(st.colors.muted, 0.7),
                    )
                } else if hovered {
                    (
                        ns_color(st.colors.accent_hover),
                        ns_color(st.colors.on_accent),
                    )
                } else {
                    (ns_color(st.colors.accent), ns_color(st.colors.on_accent))
                };
                fill.setFill();
                pill.fill();

                let label = match st.locale {
                    UiLocale::ZhCn => "\u{590d}\u{5236}",
                    UiLocale::En => "Copy",
                };
                let sz = measure_text(label, &primary_font, &fg);
                draw_text_at(
                    label,
                    btn.x + (btn.w - sz.width) * 0.5,
                    btn.y + (btn.h - sz.height) * 0.5,
                    &primary_font,
                    &fg,
                );
            }
        }
    }

    // 6. Clean outer hairline border framing the rounded sheet.
    let border_rect = NSRect::new(
        NSPoint::new(0.5, 0.5),
        NSSize::new((w - 1.0).max(1.0), (h - 1.0).max(1.0)),
    );
    let border = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
        border_rect,
        CARD_RADIUS - 0.5,
        CARD_RADIUS - 0.5,
    );
    ns_color(st.colors.outer_border).setStroke();
    border.setLineWidth(0.75);
    border.stroke();
}

fn draw_scan_glyph(x: f64, y: f64, color: ColorRgba) {
    let s = 13.0;
    let c = 3.2;
    ns_color(color).setStroke();
    let p = NSBezierPath::bezierPath();
    p.setLineWidth(1.35);
    p.setLineCapStyle(NSLineCapStyle::Round);
    p.setLineJoinStyle(NSLineJoinStyle::Round);
    // 4 subtle corner brackets
    p.moveToPoint(NSPoint::new(x, y + c));
    p.lineToPoint(NSPoint::new(x, y));
    p.lineToPoint(NSPoint::new(x + c, y));
    p.moveToPoint(NSPoint::new(x + s - c, y));
    p.lineToPoint(NSPoint::new(x + s, y));
    p.lineToPoint(NSPoint::new(x + s, y + c));
    p.moveToPoint(NSPoint::new(x, y + s - c));
    p.lineToPoint(NSPoint::new(x, y + s));
    p.lineToPoint(NSPoint::new(x + c, y + s));
    p.moveToPoint(NSPoint::new(x + s - c, y + s));
    p.lineToPoint(NSPoint::new(x + s, y + s));
    p.lineToPoint(NSPoint::new(x + s, y + s - c));
    // 2 tiny text strokes inside
    p.moveToPoint(NSPoint::new(x + 3.2, y + 5.0));
    p.lineToPoint(NSPoint::new(x + s - 3.2, y + 5.0));
    p.moveToPoint(NSPoint::new(x + 3.2, y + 8.2));
    p.lineToPoint(NSPoint::new(x + s - 4.8, y + 8.2));
    p.stroke();
}

fn draw_mini_check(x: f64, cy: f64, color: ColorRgba) {
    ns_color(color).setStroke();
    let p = NSBezierPath::bezierPath();
    p.setLineWidth(1.5);
    p.setLineCapStyle(NSLineCapStyle::Round);
    p.setLineJoinStyle(NSLineJoinStyle::Round);
    p.moveToPoint(NSPoint::new(x + 1.0, cy + 0.2));
    p.lineToPoint(NSPoint::new(x + 3.8, cy + 3.0));
    p.lineToPoint(NSPoint::new(x + 9.2, cy - 2.8));
    p.stroke();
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

fn text_attrs(
    font: &NSFont,
    color: &NSColor,
) -> Retained<NSDictionary<NSString, AnyObject>> {
    let font_key = unsafe { NSFontAttributeName };
    let color_key = unsafe { NSForegroundColorAttributeName };
    let font_obj: &AnyObject = font.as_ref();
    let color_obj: &AnyObject = color.as_ref();
    NSDictionary::from_slices(&[font_key, color_key], &[font_obj, color_obj])
}

fn measure_text(text: &str, font: &NSFont, color: &NSColor) -> CGSize {
    let ns = NSString::from_str(text);
    let attrs = text_attrs(font, color);
    unsafe { ns.sizeWithAttributes(Some(&attrs)) }
}

fn draw_text_at(text: &str, x: f64, y: f64, font: &NSFont, color: &NSColor) {
    let ns = NSString::from_str(text);
    let attrs = text_attrs(font, color);
    unsafe {
        ns.drawAtPoint_withAttributes(CGPoint::new(x, y), Some(&attrs));
    }
}

/// Offscreen 2x Retina rendering verification helper for `PinexOcrChromeView` (Dark + Light).
#[doc(hidden)]
pub fn verify_ocr_panel_offscreen(mtm: MainThreadMarker, dump_dir: Option<&std::path::Path>) {
    use std::ffi::c_void;
    use std::sync::Arc;

    use objc2_app_kit::{NSApplication, NSGraphicsContext};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo,
        kCGColorSpaceSRGB,
    };
    use pinex_core::image_buf::RgbaBuffer;

    let _app = NSApplication::sharedApplication(mtm);
    let sample_text = "1. \u{957f}\u{622a}\u{56fe}\u{81ea}\u{52a8}\u{6eda}\u{52a8}\u{6539}\u{4e1d}\u{6ed1}\u{7f13}\u{52a8}\u{ff08}capture_loop.rs / commands.rs\u{ff09}\n2. Apple Vision \u{672c}\u{5730}\u{79bb}\u{7ebf}\u{8bc6}\u{522b}\u{ff0c}\u{96f6} WebView \u{5e38}\u{9a7b}\u{5185}\u{5b58}\u{4ec5} 13 MB\u{3002}\n3. \u{652f}\u{6301}\u{4e00}\u{952e}\u{5408}\u{5e76}\u{6362}\u{884c}\u{3001}\u{81ea}\u{7531}\u{9009}\u{4e2d}\u{7f16}\u{8f91}\u{4e0e} Cmd+C \u{590d}\u{5236}\u{3002}\nhttps://github.com/Nexusyyan/pinex";
    let w_pt = PANEL_W as u32;
    let h_pt = estimate_panel_height(sample_text) as u32;
    let frame = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(f64::from(w_pt), f64::from(h_pt)),
    );

    assert_eq!(
        join_ocr_lines("\u{4f60}\u{597d}\n\u{4e16}\u{754c}\nHello\nWorld"),
        "\u{4f60}\u{597d}\u{4e16}\u{754c} Hello World"
    );

    for (theme, filename) in [
        (UiTheme::Light, "ocr_panel_light.png"),
        (UiTheme::Dark, "ocr_panel_dark.png"),
    ] {
        let scroll_rect = body_canvas_rect(frame);
        let cb: OcrPanelCallback = Arc::new(|_| {});
        let colors = SheetColors::for_theme(theme);
        let text_view = PinexOcrTextView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), scroll_rect.size),
            cb.clone(),
        );
        configure_text_view(&text_view, colors);
        text_view.setString(&NSString::from_str(sample_text));

        let scroll_view = NSScrollView::initWithFrame(mtm.alloc(), scroll_rect);
        scroll_view.setBorderType(NSBorderType::NoBorder);
        scroll_view.setDrawsBackground(false);
        scroll_view.setHasVerticalScroller(true);
        scroll_view.setDocumentView(Some(&text_view));

        let chrome = PinexOcrChromeView::new(
            mtm,
            frame,
            OcrChromeState {
                status: OcrPanelStatus::Ready {
                    text: sample_text.to_string(),
                    line_count: 4,
                    qr_count: 0,
                    elapsed_ms: 218,
                    copied: true,
                    engine_label: "Vision".to_string(),
                },
                colors,
                locale: UiLocale::ZhCn,
                hovered: None,
                copied_flash: true,
                lines_joined: false,
                original_text: sample_text.to_string(),
                callback: cb,
            },
            text_view,
        );
        chrome.addSubview(&scroll_view);

        let scale = 2usize;
        let px_w = (w_pt as usize) * scale;
        let px_h = (h_pt as usize) * scale;
        let bytes_per_row = px_w * 4;
        let mut pixels = vec![0u8; px_h * bytes_per_row];
        let color_space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
            .or_else(CGColorSpace::new_device_rgb)
            .expect("sRGB color space");
        let bitmap_info =
            CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
        let cg_ctx = unsafe {
            CGBitmapContextCreate(
                pixels.as_mut_ptr().cast::<c_void>(),
                px_w,
                px_h,
                8,
                bytes_per_row,
                Some(&color_space),
                bitmap_info,
            )
        }
        .expect("bitmap context");
        CGContext::scale_ctm(Some(&cg_ctx), scale as f64, scale as f64);
        let ns_ctx = NSGraphicsContext::graphicsContextWithCGContext_flipped(&cg_ctx, false);
        chrome.displayRectIgnoringOpacity_inContext(chrome.bounds(), &ns_ctx);
        drop(ns_ctx);
        drop(cg_ctx);

        let rendered =
            RgbaBuffer::from_raw(px_w as u32, px_h as u32, pixels).expect("rendered OCR RGBA");
        if let Some(dir) = dump_dir {
            let _ = std::fs::create_dir_all(dir);
            let png = rendered.encode_png().expect("encode OCR QA png");
            std::fs::write(dir.join(filename), png).expect("write OCR QA png");
        }

        // Verify clean crisp canvas background (pure white in Light / clean obsidian in Dark).
        let canvas_px = rendered
            .get_pixel(px_w as u32 - 40, (HEADER_H as u32 + 20) * 2)
            .expect("canvas pixel");
        if theme == UiTheme::Light {
            assert!(
                canvas_px[0] >= 250 && canvas_px[1] >= 250 && canvas_px[2] >= 250,
                "light OCR sheet canvas must be crisp white, got {canvas_px:?}"
            );
        } else {
            assert!(
                canvas_px[0] <= 44 && canvas_px[1] <= 44 && canvas_px[2] <= 48,
                "dark OCR sheet canvas must be deep obsidian, got {canvas_px:?}"
            );
        }
    }
}
