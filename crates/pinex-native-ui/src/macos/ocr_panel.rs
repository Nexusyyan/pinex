//! Native macOS zero-WebView floating OCR Result panel (`PinexOcrPanel`).
//!
//! Displays live OCR/QR recognition status, selectable & editable recognized text inside a
//! scrollable `NSTextView` (with native Cmd+A/C/X/V and Esc shortcuts even in Accessory mode),
//! auto-copy confirmation, and Copy All / Close buttons with 0 MB idle residual RAM once closed.

#![cfg(target_os = "macos")]

use std::cell::RefCell;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSBorderType, NSColor, NSCursor, NSEvent,
    NSEventModifierFlags, NSFloatingWindowLevel, NSFont, NSFontAttributeName, NSFontWeightMedium,
    NSFontWeightSemibold, NSForegroundColorAttributeName, NSLineCapStyle, NSPanel, NSScreen,
    NSScrollView, NSStringDrawing, NSTextView, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGSize};
use objc2_foundation::{MainThreadMarker, NSDictionary, NSPoint, NSRect, NSSize, NSString};
use pinex_canvas::doc::ColorRgba;
use pinex_core::geometry::RectI32;

use crate::events::{OcrPanelAction, OcrPanelCallback, OcrPanelStatus};
use crate::macos::overlay_hud::{ns_color, ns_color_with_alpha};
use crate::macos::{cg_rect_to_appkit_rect, primary_display_height, visible_work_area_for_rect};
use crate::toolbar::{HudPalette, UiLocale, UiPlatform, UiTheme};

const PANEL_W: i32 = 396;
const PANEL_H: i32 = 288;
const HEADER_H: f64 = 38.0;
const FOOTER_H: f64 = 44.0;
const BODY_PAD: f64 = 10.0;
const SCREEN_MARGIN: i32 = 12;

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
                            let _: () = unsafe { msg_send![self, copy: std::ptr::null::<AnyObject>()] };
                            return true;
                        }
                        "a" => {
                            let _: () = unsafe {
                                msg_send![self, selectAll: std::ptr::null::<AnyObject>()]
                            };
                            return true;
                        }
                        "x" => {
                            let _: () = unsafe { msg_send![self, cut: std::ptr::null::<AnyObject>()] };
                            return true;
                        }
                        "v" => {
                            let _: () = unsafe { msg_send![self, paste: std::ptr::null::<AnyObject>()] };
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
    CopyAll,
    CloseBottom,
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
    palette: HudPalette,
    locale: UiLocale,
    hovered: Option<ChromeBtnKind>,
    copied_flash: bool,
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
                        ChromeBtnKind::CloseTop | ChromeBtnKind::CloseBottom => {
                            let cb = self.ivars().state.borrow().callback.clone();
                            cb(OcrPanelAction::Close);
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

                // Dragging the header moves the floating OCR panel smoothly.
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

/// Native macOS zero-WebView floating OCR Result panel handle.
pub struct PinexOcrPanel {
    panel: Retained<PinexOcrFloatingPanel>,
    chrome_view: Retained<PinexOcrChromeView>,
    text_view: Retained<PinexOcrTextView>,
}

impl PinexOcrPanel {
    /// Opens the floating OCR Result panel anchored cleanly beside `anchor_region` (above Dock).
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
            let palette = HudPalette::for_platform(UiPlatform::MacOs, theme);
            let safe_bounds = visible_work_area_for_rect(mtm, anchor_region, screen_bounds);
            let panel_cg = compute_ocr_panel_rect(anchor_region, safe_bounds);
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
            let effect = NSVisualEffectView::initWithFrame(mtm.alloc(), local);
            effect.setMaterial(NSVisualEffectMaterial::HUDWindow);
            effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            effect.setState(NSVisualEffectState::Active);
            effect.setWantsLayer(true);
            if let Some(layer) = effect.layer() {
                layer.setCornerRadius(8.0);
                layer.setMasksToBounds(true);
            }

            let scroll_rect = NSRect::new(
                NSPoint::new(BODY_PAD, HEADER_H + 6.0),
                NSSize::new(
                    (local.size.width - BODY_PAD * 2.0).max(80.0),
                    (local.size.height - HEADER_H - FOOTER_H - 12.0).max(60.0),
                ),
            );
            let text_frame = NSRect::new(NSPoint::new(0.0, 0.0), scroll_rect.size);
            let text_view = PinexOcrTextView::new(mtm, text_frame, callback.clone());
            text_view.setEditable(true);
            text_view.setSelectable(true);
            text_view.setDrawsBackground(false);
            text_view.setHorizontallyResizable(false);
            text_view.setVerticallyResizable(true);
            text_view.setTextContainerInset(NSSize::new(8.0, 8.0));
            text_view.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, unsafe {
                NSFontWeightMedium
            })));
            let ink = ns_color(palette.ink);
            text_view.setTextColor(Some(&ink));
            text_view.setInsertionPointColor(Some(&ink));
            let initial_placeholder = match locale {
                UiLocale::ZhCn => "\u{6b63}\u{5728}\u{8bc6}\u{522b}\u{6587}\u{5b57}...",
                UiLocale::En => "Recognizing text...",
            };
            text_view.setString(&NSString::from_str(initial_placeholder));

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
                    palette,
                    locale,
                    hovered: None,
                    copied_flash: false,
                    callback,
                },
                text_view.clone(),
            );
            chrome_view.addSubview(&scroll_view);
            effect.addSubview(&chrome_view);
            panel.setContentView(Some(&effect));

            let scale = panel.backingScaleFactor().max(1.0);
            if let Some(layer) = chrome_view.layer() {
                layer.setContentsScale(scale);
            }
            panel.makeKeyAndOrderFront(None);

            Ok(Self {
                panel,
                chrome_view,
                text_view,
            })
        })
    }

    /// Updates the panel with completed OCR/QR recognition status and recognized text.
    pub fn set_status(&self, status: OcrPanelStatus) {
        autoreleasepool(|_| {
            let (body_text, palette) = {
                let mut st = self.chrome_view.ivars().state.borrow_mut();
                st.copied_flash = matches!(status, OcrPanelStatus::Ready { copied: true, .. });
                let locale = st.locale;
                let palette = st.palette;
                let body = match &status {
                    OcrPanelStatus::Loading => match locale {
                        UiLocale::ZhCn => "\u{6b63}\u{5728}\u{8bc6}\u{522b}\u{6587}\u{5b57}...".to_string(),
                        UiLocale::En => "Recognizing text...".to_string(),
                    },
                    OcrPanelStatus::Ready { text, .. } => text.clone(),
                    OcrPanelStatus::Empty { .. } => match locale {
                        UiLocale::ZhCn => "\u{672a}\u{8bc6}\u{522b}\u{5230}\u{6587}\u{5b57}\u{6216}\u{4e8c}\u{7ef4}\u{7801}\u{3002}\n\u{8bf7}\u{5c1d}\u{8bd5}\u{653e}\u{5927}\u{622a}\u{56fe}\u{533a}\u{57df}\u{6216}\u{786e}\u{8ba4}\u{6587}\u{5b57}\u{6e05}\u{6670}\u{3002}".to_string(),
                        UiLocale::En => "No text or QR code detected in the selected region.".to_string(),
                    },
                    OcrPanelStatus::Error(msg) => match locale {
                        UiLocale::ZhCn => format!("\u{8bc6}\u{522b}\u{5931}\u{8d25}\u{ff1a}{msg}"),
                        UiLocale::En => format!("OCR failed: {msg}"),
                    },
                };
                st.status = status;
                (body, palette)
            };

            self.text_view.setString(&NSString::from_str(&body_text));
            let ink = ns_color(palette.ink);
            self.text_view.setTextColor(Some(&ink));
            self.text_view
                .setFont(Some(&NSFont::systemFontOfSize_weight(13.0, unsafe {
                    NSFontWeightMedium
                })));
            let _ = self.panel.makeFirstResponder(Some(&self.text_view));
            self.chrome_view.setNeedsDisplay(true);
        });
    }

    /// Closes the floating OCR panel and immediately frees native views.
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

fn chrome_buttons(bounds: NSRect) -> [ChromeBtn; 3] {
    let w = bounds.size.width;
    let h = bounds.size.height;
    let close_top = ChromeBtn {
        kind: ChromeBtnKind::CloseTop,
        x: w - 34.0,
        y: 7.0,
        w: 24.0,
        h: 24.0,
    };
    let btn_h = 28.0;
    let btn_y = h - FOOTER_H + (FOOTER_H - btn_h) * 0.5;
    let close_w = 60.0;
    let copy_w = 88.0;
    let close_x = w - 10.0 - close_w;
    let copy_x = close_x - 8.0 - copy_w;
    [
        close_top,
        ChromeBtn {
            kind: ChromeBtnKind::CopyAll,
            x: copy_x,
            y: btn_y,
            w: copy_w,
            h: btn_h,
        },
        ChromeBtn {
            kind: ChromeBtnKind::CloseBottom,
            x: close_x,
            y: btn_y,
            w: close_w,
            h: btn_h,
        },
    ]
}

fn draw_ocr_chrome(st: &OcrChromeState, bounds: NSRect) {
    let radius: CGFloat = 8.0;
    let bg = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, radius, radius);
    ns_color(st.palette.surface).setFill();
    bg.fill();

    // Header status dot + live status text.
    let dot_color = match &st.status {
        OcrPanelStatus::Loading => ColorRgba::rgba(0xF5, 0x9E, 0x0B, 0xFF),
        OcrPanelStatus::Ready { .. } => ColorRgba::rgba(0x10, 0xB9, 0x81, 0xFF),
        OcrPanelStatus::Empty { .. } => ColorRgba::rgba(0x94, 0xA3, 0xB8, 0xFF),
        OcrPanelStatus::Error(_) => st.palette.danger,
    };
    let dot = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
        NSPoint::new(12.0, (HEADER_H - 8.0) * 0.5),
        NSSize::new(8.0, 8.0),
    ));
    ns_color(dot_color).setFill();
    dot.fill();

    let header_title = format_header_title(&st.status, st.locale, st.copied_flash);
    let title_font = NSFont::systemFontOfSize_weight(12.0, unsafe { NSFontWeightSemibold });
    let ink = ns_color(st.palette.ink);
    let tsz = measure_text(&header_title, &title_font, &ink);
    draw_text_at(
        &header_title,
        26.0,
        (HEADER_H - tsz.height) * 0.5,
        &title_font,
        &ink,
    );

    // Subtle header divider.
    ns_color_with_alpha(st.palette.border, 0.55).setStroke();
    let sep_top = NSBezierPath::bezierPath();
    sep_top.setLineWidth(0.75);
    sep_top.moveToPoint(NSPoint::new(10.0, HEADER_H));
    sep_top.lineToPoint(NSPoint::new(bounds.size.width - 10.0, HEADER_H));
    sep_top.stroke();

    // Inner text well background.
    let well_rect = NSRect::new(
        NSPoint::new(BODY_PAD, HEADER_H + 6.0),
        NSSize::new(
            (bounds.size.width - BODY_PAD * 2.0).max(80.0),
            (bounds.size.height - HEADER_H - FOOTER_H - 12.0).max(60.0),
        ),
    );
    let well = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(well_rect, 6.0, 6.0);
    ns_color_with_alpha(st.palette.surface_hover, 0.45).setFill();
    well.fill();
    ns_color_with_alpha(st.palette.border, 0.45).setStroke();
    well.setLineWidth(0.75);
    well.stroke();

    // Footer hint text.
    let hint = match st.locale {
        UiLocale::ZhCn => "\u{53ef}\u{76f4}\u{63a5}\u{9009}\u{4e2d}\u{7f16}\u{8f91} \u{00B7} Esc \u{5173}\u{95ed}",
        UiLocale::En => "Editable \u{00B7} Esc to close",
    };
    let hint_font = NSFont::systemFontOfSize_weight(11.0, unsafe { NSFontWeightMedium });
    let hint_fg = ns_color_with_alpha(st.palette.ink, 0.62);
    let hsz = measure_text(hint, &hint_font, &hint_fg);
    draw_text_at(
        hint,
        12.0,
        bounds.size.height - FOOTER_H + (FOOTER_H - hsz.height) * 0.5,
        &hint_font,
        &hint_fg,
    );

    // Chrome buttons (top close X, bottom Copy All + Close).
    let btns = chrome_buttons(bounds);
    let btn_font = NSFont::systemFontOfSize_weight(11.5, unsafe { NSFontWeightSemibold });
    let has_text = matches!(st.status, OcrPanelStatus::Ready { .. });

    for btn in btns {
        let rect = NSRect::new(NSPoint::new(btn.x, btn.y), NSSize::new(btn.w, btn.h));
        let pill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 5.0, 5.0);
        let hovered = st.hovered == Some(btn.kind);

        match btn.kind {
            ChromeBtnKind::CloseTop => {
                let fg = if hovered {
                    ns_color_with_alpha(st.palette.danger, 0.16).setFill();
                    pill.fill();
                    ns_color(st.palette.danger)
                } else {
                    ns_color_with_alpha(st.palette.ink, 0.72)
                };
                let cx = btn.x + btn.w * 0.5;
                let cy = btn.y + btn.h * 0.5;
                fg.setStroke();
                let xp = NSBezierPath::bezierPath();
                xp.setLineWidth(1.6);
                xp.setLineCapStyle(NSLineCapStyle::Round);
                xp.moveToPoint(NSPoint::new(cx - 4.0, cy - 4.0));
                xp.lineToPoint(NSPoint::new(cx + 4.0, cy + 4.0));
                xp.moveToPoint(NSPoint::new(cx + 4.0, cy - 4.0));
                xp.lineToPoint(NSPoint::new(cx - 4.0, cy + 4.0));
                xp.stroke();
            }
            ChromeBtnKind::CopyAll => {
                let fill = if !has_text {
                    ns_color_with_alpha(st.palette.surface_hover, 0.55)
                } else if hovered {
                    ns_color(ColorRgba::rgba(0x05, 0x96, 0x69, 0xFF))
                } else {
                    ns_color(ColorRgba::rgba(0x10, 0xB9, 0x81, 0xFF))
                };
                fill.setFill();
                pill.fill();
                let fg = if has_text {
                    NSColor::whiteColor()
                } else {
                    ns_color_with_alpha(st.palette.ink, 0.42)
                };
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
                let sz = measure_text(label, &btn_font, &fg);
                draw_text_at(
                    label,
                    btn.x + (btn.w - sz.width) * 0.5,
                    btn.y + (btn.h - sz.height) * 0.5,
                    &btn_font,
                    &fg,
                );
            }
            ChromeBtnKind::CloseBottom => {
                if hovered {
                    ns_color(st.palette.surface_hover).setFill();
                    pill.fill();
                } else {
                    ns_color_with_alpha(st.palette.border, 0.55).setStroke();
                    pill.setLineWidth(0.9);
                    pill.stroke();
                }
                let label = match st.locale {
                    UiLocale::ZhCn => "\u{5173}\u{95ed}",
                    UiLocale::En => "Close",
                };
                let sz = measure_text(label, &btn_font, &ink);
                draw_text_at(
                    label,
                    btn.x + (btn.w - sz.width) * 0.5,
                    btn.y + (btn.h - sz.height) * 0.5,
                    &btn_font,
                    &ink,
                );
            }
        }
    }

    // Outer card border.
    let border_rect = NSRect::new(
        NSPoint::new(0.5, 0.5),
        NSSize::new(
            (bounds.size.width - 1.0).max(1.0),
            (bounds.size.height - 1.0).max(1.0),
        ),
    );
    let border =
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(border_rect, radius, radius);
    ns_color(st.palette.border).setStroke();
    border.setLineWidth(1.0);
    border.stroke();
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
            } else if *qr_count > 0 {
                format!(
                    "OCR \u{00B7} {line_count}\u{884c}+{qr_count}QR \u{00B7} {suffix} ({elapsed_ms}ms)"
                )
            } else {
                format!("OCR \u{00B7} {line_count}\u{884c} \u{00B7} {suffix} ({elapsed_ms}ms)")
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
            let suffix = if copied_flash { "Copied" } else { "Done" };
            if *qr_count > 0 && *line_count == 0 {
                format!("OCR \u{00B7} {qr_count} QR \u{00B7} {suffix} ({elapsed_ms}ms)")
            } else {
                format!("OCR \u{00B7} {line_count} lines \u{00B7} {suffix} ({elapsed_ms}ms)")
            }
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

/// Offscreen 2x Retina rendering verification helper for `PinexOcrChromeView`.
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
    let w_pt = PANEL_W as u32;
    let h_pt = PANEL_H as u32;
    let frame = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(f64::from(w_pt), f64::from(h_pt)),
    );
    let scroll_rect = NSRect::new(
        NSPoint::new(BODY_PAD, HEADER_H + 6.0),
        NSSize::new(
            (frame.size.width - BODY_PAD * 2.0).max(80.0),
            (frame.size.height - HEADER_H - FOOTER_H - 12.0).max(60.0),
        ),
    );
    let cb: OcrPanelCallback = Arc::new(|_| {});
    let palette = HudPalette::for_platform(UiPlatform::MacOs, UiTheme::Dark);
    let text_view = PinexOcrTextView::new(
        mtm,
        NSRect::new(NSPoint::new(0.0, 0.0), scroll_rect.size),
        cb.clone(),
    );
    text_view.setEditable(true);
    text_view.setSelectable(true);
    text_view.setDrawsBackground(false);
    text_view.setTextContainerInset(NSSize::new(8.0, 8.0));
    text_view.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, unsafe {
        NSFontWeightMedium
    })));
    let ink = ns_color(palette.ink);
    text_view.setTextColor(Some(&ink));
    text_view.setString(&NSString::from_str(
        "Pinex OCR \u{6587}\u{5b57}\u{8bc6}\u{522b}\u{7ed3}\u{679c}\nLine 2: Hello macOS Vision 2026\n[QR] https://github.com/Nexusyyan/pinex",
    ));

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
                text: text_view.string().to_string(),
                line_count: 2,
                qr_count: 1,
                elapsed_ms: 215,
                copied: true,
            },
            palette,
            locale: UiLocale::ZhCn,
            hovered: None,
            copied_flash: true,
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
    let bitmap_info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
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
        std::fs::write(dir.join("ocr_panel_ready.png"), png).expect("write OCR QA png");
    }
    // Verify emerald primary Copy All button background is visibly painted in the footer.
    // Copy button is at x=[230..318]pt -> [460..636]px, y=[252..280]pt -> [504..560]px.
    let copy_btn_px = rendered.get_pixel(476, 514).expect("copy button pixel");
    assert!(
        copy_btn_px[1] > 140 && copy_btn_px[0] < 80,
        "OCR panel Copy All primary pill must render emerald, got {copy_btn_px:?}"
    );
}
