//! Native macOS AppKit zero-WebView transient feedback toast (`PinexFeedbackToast`).
//!
//! Displays a non-activating, click-through rounded pill near the captured region after Copy,
//! Quick Save, Save As, and HEX Color Pick actions, then smoothly fades out and releases its
//! native panel so zero memory stays resident.

#![cfg(target_os = "macos")]

use std::cell::RefCell;
use std::time::Instant;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSColor, NSFloatingWindowLevel, NSFont, NSFontAttributeName,
    NSFontWeightRegular, NSFontWeightSemibold, NSForegroundColorAttributeName, NSLineCapStyle,
    NSLineJoinStyle, NSPanel, NSScreen, NSStringDrawing, NSView, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_core_foundation::{CGFloat, CGPoint};
use objc2_foundation::{
    MainThreadMarker, NSDictionary, NSPoint, NSRect, NSSize, NSString, NSTimer,
};
use pinex_canvas::doc::ColorRgba;
use pinex_core::geometry::RectI32;

use crate::events::{FeedbackToastKind, FeedbackToastPayload};
use crate::macos::overlay_hud::ns_color;
use crate::macos::{cg_rect_to_appkit_rect, primary_display_height, visible_work_area_for_rect};
use crate::toolbar::UiTheme;

const TOAST_H: i32 = 38;
const TOAST_MIN_W: i32 = 176;
const TOAST_MAX_W: i32 = 440;
const SCREEN_MARGIN: i32 = 16;
const HOLD_MS: u64 = 1050;
const FADE_MS: u64 = 320;
const TOTAL_MS: u64 = HOLD_MS + FADE_MS;

#[derive(Clone, Copy)]
struct MacToastColors {
    canvas: ColorRgba,
    border: ColorRgba,
    ink: ColorRgba,
    muted: ColorRgba,
    success_fg: ColorRgba,
    success_soft: ColorRgba,
    error_fg: ColorRgba,
    error_soft: ColorRgba,
    swatch_ring: ColorRgba,
}

impl MacToastColors {
    fn for_theme(theme: UiTheme) -> Self {
        match theme {
            UiTheme::Light => Self {
                canvas: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0xFA),
                border: ColorRgba::rgba(0x00, 0x00, 0x00, 0x1E),
                ink: ColorRgba::rgba(0x1A, 0x1A, 0x1C, 0xFF),
                muted: ColorRgba::rgba(0x5E, 0x64, 0x6E, 0xFF),
                success_fg: ColorRgba::rgba(0x05, 0x96, 0x69, 0xFF),
                success_soft: ColorRgba::rgba(0x10, 0xB9, 0x81, 0x26),
                error_fg: ColorRgba::rgba(0xC4, 0x2B, 0x1C, 0xFF),
                error_soft: ColorRgba::rgba(0xC4, 0x2B, 0x1C, 0x20),
                swatch_ring: ColorRgba::rgba(0x00, 0x00, 0x00, 0x35),
            },
            UiTheme::Dark => Self {
                canvas: ColorRgba::rgba(0x28, 0x29, 0x2D, 0xFA),
                border: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0x24),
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

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "PinexFeedbackToastPanel"]
    struct PinexFeedbackToastPanel;

    impl PinexFeedbackToastPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            false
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

struct ToastViewIvars {
    payload: FeedbackToastPayload,
    colors: MacToastColors,
    opened_at: Instant,
    timer: RefCell<Option<Retained<NSTimer>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ToastViewIvars]
    #[name = "PinexFeedbackToastView"]
    struct PinexFeedbackToastView;

    impl PinexFeedbackToastView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            autoreleasepool(|_| {
                let b = self.bounds();
                let colors = self.ivars().colors;
                let radius: CGFloat = 8.0;

                let bg = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, radius, radius);
                ns_color(colors.canvas).setFill();
                bg.fill();

                let border_rc = NSRect::new(
                    NSPoint::new(0.5, 0.5),
                    NSSize::new((b.size.width - 1.0).max(1.0), (b.size.height - 1.0).max(1.0)),
                );
                let border = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    border_rc, radius, radius,
                );
                ns_color(colors.border).setStroke();
                border.setLineWidth(1.0);
                border.stroke();

                let cx = 21.0;
                let cy = b.size.height * 0.5;
                match self.ivars().payload.kind {
                    FeedbackToastKind::Success => {
                        let badge = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                            NSPoint::new(cx - 10.0, cy - 10.0),
                            NSSize::new(20.0, 20.0),
                        ));
                        ns_color(colors.success_soft).setFill();
                        badge.fill();

                        let check = NSBezierPath::bezierPath();
                        check.setLineCapStyle(NSLineCapStyle::Round);
                        check.setLineJoinStyle(NSLineJoinStyle::Round);
                        check.setLineWidth(2.0);
                        check.moveToPoint(NSPoint::new(cx - 4.2, cy + 0.3));
                        check.lineToPoint(NSPoint::new(cx - 1.1, cy + 3.4));
                        check.lineToPoint(NSPoint::new(cx + 4.5, cy - 3.0));
                        ns_color(colors.success_fg).setStroke();
                        check.stroke();
                    }
                    FeedbackToastKind::ColorSwatch([r, g, b_ch]) => {
                        let dot = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                            NSPoint::new(cx - 8.5, cy - 8.5),
                            NSSize::new(17.0, 17.0),
                        ));
                        ns_color(ColorRgba::rgb(r, g, b_ch)).setFill();
                        dot.fill();
                        ns_color(colors.swatch_ring).setStroke();
                        dot.setLineWidth(1.0);
                        dot.stroke();
                    }
                    FeedbackToastKind::Error => {
                        let badge = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                            NSPoint::new(cx - 10.0, cy - 10.0),
                            NSSize::new(20.0, 20.0),
                        ));
                        ns_color(colors.error_soft).setFill();
                        badge.fill();

                        let cross = NSBezierPath::bezierPath();
                        cross.setLineCapStyle(NSLineCapStyle::Round);
                        cross.setLineWidth(1.8);
                        cross.moveToPoint(NSPoint::new(cx - 3.5, cy - 3.5));
                        cross.lineToPoint(NSPoint::new(cx + 3.5, cy + 3.5));
                        cross.moveToPoint(NSPoint::new(cx + 3.5, cy - 3.5));
                        cross.lineToPoint(NSPoint::new(cx - 3.5, cy + 3.5));
                        ns_color(colors.error_fg).setStroke();
                        cross.stroke();
                    }
                }

                let title_font = NSFont::systemFontOfSize_weight(13.0, unsafe { NSFontWeightSemibold });
                let title_col = ns_color(colors.ink);
                let title_attrs = text_attrs(&title_font, &title_col);
                let title_ns = NSString::from_str(&self.ivars().payload.title);
                let title_sz = unsafe { title_ns.sizeWithAttributes(Some(&title_attrs)) };
                let text_x = 39.0;
                let title_y = (b.size.height - title_sz.height) * 0.5;
                unsafe {
                    title_ns.drawAtPoint_withAttributes(
                        CGPoint::new(text_x, title_y),
                        Some(&title_attrs),
                    );
                }

                if let Some(detail) = self
                    .ivars()
                    .payload
                    .detail
                    .as_deref()
                    .filter(|d| !d.trim().is_empty())
                {
                    let detail_font =
                        NSFont::systemFontOfSize_weight(12.0, unsafe { NSFontWeightRegular });
                    let detail_col = ns_color(colors.muted);
                    let detail_attrs = text_attrs(&detail_font, &detail_col);
                    let detail_ns = NSString::from_str(&format!(" \u{00B7} {detail}"));
                    let detail_sz = unsafe { detail_ns.sizeWithAttributes(Some(&detail_attrs)) };
                    let detail_y = (b.size.height - detail_sz.height) * 0.5;
                    unsafe {
                        detail_ns.drawAtPoint_withAttributes(
                            CGPoint::new(text_x + title_sz.width + 2.0, detail_y),
                            Some(&detail_attrs),
                        );
                    }
                }
            });
        }

        #[unsafe(method(onToastTick:))]
        fn on_toast_tick(&self, _timer: &NSTimer) {
            autoreleasepool(|_| {
                let elapsed = self.ivars().opened_at.elapsed().as_millis() as u64;
                if elapsed >= TOTAL_MS {
                    if let Some(t) = self.ivars().timer.borrow_mut().take() {
                        t.invalidate();
                    }
                    if let Some(win) = self.window() {
                        win.orderOut(None);
                        win.close();
                    }
                } else if elapsed > HOLD_MS {
                    let frac = ((elapsed - HOLD_MS) as f64 / (FADE_MS as f64)).clamp(0.0, 1.0);
                    let remain = 1.0 - frac;
                    if let Some(win) = self.window() {
                        win.setAlphaValue(remain * remain);
                    }
                }
            });
        }
    }
);

impl PinexFeedbackToastView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        payload: FeedbackToastPayload,
        colors: MacToastColors,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ToastViewIvars {
            payload,
            colors,
            opened_at: Instant::now(),
            timer: RefCell::new(None),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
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

/// Native macOS transient feedback toast handle.
pub struct PinexFeedbackToast {
    panel: Retained<PinexFeedbackToastPanel>,
    view: Retained<PinexFeedbackToastView>,
}

impl PinexFeedbackToast {
    /// Opens a click-through, non-activating rounded feedback toast near `payload.anchor_region`.
    pub fn show(
        mtm: MainThreadMarker,
        payload: FeedbackToastPayload,
        screen_bounds: RectI32,
        theme: UiTheme,
    ) -> Result<Self, String> {
        autoreleasepool(|_| {
            let primary_h = primary_display_height(mtm);
            let safe = visible_work_area_for_rect(mtm, payload.anchor_region, screen_bounds);
            let colors = MacToastColors::for_theme(theme);

            let title_font = NSFont::systemFontOfSize_weight(13.0, unsafe { NSFontWeightSemibold });
            let detail_font = NSFont::systemFontOfSize_weight(12.0, unsafe { NSFontWeightRegular });
            let title_attrs = text_attrs(&title_font, &ns_color(colors.ink));
            let detail_attrs = text_attrs(&detail_font, &ns_color(colors.muted));
            let tw = unsafe {
                NSString::from_str(&payload.title)
                    .sizeWithAttributes(Some(&title_attrs))
                    .width
            };
            let dw = payload
                .detail
                .as_deref()
                .filter(|d| !d.trim().is_empty())
                .map_or(0.0, |d| unsafe {
                    NSString::from_str(&format!(" \u{00B7} {d}"))
                        .sizeWithAttributes(Some(&detail_attrs))
                        .width
                });

            let w = (39.0 + tw + dw + 16.0).ceil() as i32;
            let toast_w = w.clamp(TOAST_MIN_W, TOAST_MAX_W.min((safe.width - 32).max(TOAST_MIN_W)));
            let min_x = safe.x + SCREEN_MARGIN;
            let max_x = (safe.right() - SCREEN_MARGIN - toast_w).max(min_x);
            let min_y = safe.y + SCREEN_MARGIN;
            let max_y = (safe.bottom() - SCREEN_MARGIN - TOAST_H).max(min_y);
            let x = if payload.anchor_region.width > 0 {
                (payload.anchor_region.x + (payload.anchor_region.width - toast_w) / 2)
                    .clamp(min_x, max_x)
            } else {
                (safe.x + (safe.width - toast_w) / 2).clamp(min_x, max_x)
            };
            let y = if payload.anchor_region.height > 0 {
                let below = payload.anchor_region.bottom() + 14;
                if below <= max_y {
                    below.clamp(min_y, max_y)
                } else {
                    (payload.anchor_region.bottom() - TOAST_H - 18).clamp(min_y, max_y)
                }
            } else {
                (safe.bottom() - TOAST_H - 28).clamp(min_y, max_y)
            };

            let cg_rect = RectI32::new(x, y, toast_w, TOAST_H);
            let panel_rect = cg_rect_to_appkit_rect(cg_rect, primary_h);

            let panel: Retained<PinexFeedbackToastPanel> = unsafe {
                msg_send![
                    mtm.alloc::<PinexFeedbackToastPanel>(),
                    initWithContentRect: panel_rect,
                    styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                    backing: NSBackingStoreType::Buffered,
                    defer: false
                ]
            };
            panel.setLevel(NSFloatingWindowLevel);
            panel.setFloatingPanel(true);
            panel.setHidesOnDeactivate(false);
            panel.setOpaque(false);
            panel.setHasShadow(true);
            panel.setIgnoresMouseEvents(true);
            panel.setBackgroundColor(Some(&NSColor::clearColor()));
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );

            let local = NSRect::new(NSPoint::new(0.0, 0.0), panel_rect.size);
            let view = PinexFeedbackToastView::new(mtm, local, payload, colors);
            panel.setContentView(Some(&view));
            panel.orderFrontRegardless();

            let target_obj: &AnyObject = view.as_ref();
            let timer = unsafe {
                NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                    0.016,
                    target_obj,
                    sel!(onToastTick:),
                    None,
                    true,
                )
            };
            *view.ivars().timer.borrow_mut() = Some(timer);

            Ok(Self { panel, view })
        })
    }

    /// Immediately dismisses and releases the toast panel.
    pub fn close(&self) {
        if let Some(t) = self.view.ivars().timer.borrow_mut().take() {
            t.invalidate();
        }
        self.panel.orderOut(None);
        self.panel.close();
    }
}
