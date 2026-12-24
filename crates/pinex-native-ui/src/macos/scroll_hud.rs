//! Native macOS zero-WebView live Scroll Capture HUD (`PinexScrollHud`).
//!
//! Renders three lightweight borderless `NSPanel`s (all excluded from ScreenCaptureKit):
//! 1. Click-through emerald capture border framed outside the selected scroll region.
//! 2. Vibrant floating control pill showing live stitched height, frame count, Auto/Pause,
//!    Pin, Save, Cancel, and Done/Copy actions.
//! 3. Live floating side preview strip showing the stitched long screenshot growing in real time.

#![cfg(target_os = "macos")]

use std::cell::RefCell;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSColor, NSCursor, NSEvent, NSFont, NSFontAttributeName,
    NSFontWeightMedium, NSFontWeightSemibold, NSForegroundColorAttributeName, NSGraphicsContext,
    NSLineCapStyle, NSLineJoinStyle, NSPanel, NSScreen, NSStatusWindowLevel, NSStringDrawing,
    NSTrackingArea, NSTrackingAreaOptions, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGContext, CGImage, CGInterpolationQuality};
use objc2_foundation::{MainThreadMarker, NSDictionary, NSPoint, NSRect, NSSize, NSString};
use pinex_canvas::doc::ColorRgba;
use pinex_core::geometry::RectI32;
use pinex_core::image_buf::RgbaBuffer;

use crate::events::{ScrollHudAction, ScrollHudCallback, ScrollHudSnapshot};
use crate::macos::overlay_hud::{ns_color, ns_color_with_alpha};
use crate::macos::{
    cg_rect_to_appkit_rect, primary_display_height, rgba_buffer_to_cg_image,
    visible_work_area_for_rect,
};
use crate::toolbar::{HudPalette, UiLocale, UiPlatform, UiTheme};

const FRAME_OUTSET: i32 = 6;
const CONTROL_W: i32 = 486;
const CONTROL_H: i32 = 42;
const PREVIEW_W: i32 = 168;
const PREVIEW_HEADER_H: f64 = 26.0;
const SCREEN_MARGIN: i32 = 10;

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "PinexScrollHudPanel"]
    struct PinexScrollHudPanel;

    impl PinexScrollHudPanel {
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

// Click-through emerald border view drawn 4pt outside the scroll capture region.
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PinexScrollBorderView"]
    struct PinexScrollBorderView;

    impl PinexScrollBorderView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            autoreleasepool(|_| {
                let bounds = self.bounds();
                let w = bounds.size.width;
                let h = bounds.size.height;
                let inset = 1.5;
                let rect = NSRect::new(
                    NSPoint::new(inset, inset),
                    NSSize::new((w - inset * 2.0).max(1.0), (h - inset * 2.0).max(1.0)),
                );

                // Subtle dark halo for legibility on white pages.
                NSColor::colorWithRed_green_blue_alpha(0.0, 0.0, 0.0, 0.30).setStroke();
                let halo = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 3.0, 3.0);
                halo.setLineWidth(4.0);
                halo.stroke();

                // Crisp emerald outer capture frame.
                ns_color(ColorRgba::rgba(0x10, 0xB9, 0x81, 0xFF)).setStroke();
                let border = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 3.0, 3.0);
                border.setLineWidth(2.2);
                border.stroke();

                // Corner brackets for unmistakable live capture affordance.
                let corner = 12.0_f64.min(w * 0.25).min(h * 0.25);
                let accent = NSBezierPath::bezierPath();
                accent.setLineWidth(3.0);
                accent.setLineCapStyle(NSLineCapStyle::Round);
                // Top-left
                accent.moveToPoint(NSPoint::new(inset, inset + corner));
                accent.lineToPoint(NSPoint::new(inset, inset));
                accent.lineToPoint(NSPoint::new(inset + corner, inset));
                // Top-right
                accent.moveToPoint(NSPoint::new(w - inset - corner, inset));
                accent.lineToPoint(NSPoint::new(w - inset, inset));
                accent.lineToPoint(NSPoint::new(w - inset, inset + corner));
                // Bottom-left
                accent.moveToPoint(NSPoint::new(inset, h - inset - corner));
                accent.lineToPoint(NSPoint::new(inset, h - inset));
                accent.lineToPoint(NSPoint::new(inset + corner, h - inset));
                // Bottom-right
                accent.moveToPoint(NSPoint::new(w - inset - corner, h - inset));
                accent.lineToPoint(NSPoint::new(w - inset, h - inset));
                accent.lineToPoint(NSPoint::new(w - inset, h - inset - corner));
                NSColor::whiteColor().setStroke();
                accent.stroke();
            });
        }
    }
);

#[derive(Clone, Copy)]
struct HudBtn {
    action: ScrollHudAction,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    primary: bool,
}

impl HudBtn {
    fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

struct ControlBarState {
    snapshot: ScrollHudSnapshot,
    palette: HudPalette,
    locale: UiLocale,
    hovered: Option<ScrollHudAction>,
    callback: ScrollHudCallback,
}

struct ControlBarIvars {
    state: RefCell<ControlBarState>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ControlBarIvars]
    #[name = "PinexScrollControlView"]
    struct PinexScrollControlView;

    impl PinexScrollControlView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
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
                draw_control_bar(&st, self.bounds());
            });
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                let local = self.convertPoint_fromView(event.locationInWindow(), None);
                let buttons = control_buttons(self.bounds().size.width);
                let next_hover = buttons
                    .iter()
                    .find(|b| b.contains(local.x, local.y))
                    .map(|b| b.action);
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
                let buttons = control_buttons(self.bounds().size.width);
                if let Some(btn) = buttons.iter().find(|b| b.contains(local.x, local.y)) {
                    let cb = self.ivars().state.borrow().callback.clone();
                    cb(btn.action);
                }
            });
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                let action = match event.keyCode() {
                    53 => Some(ScrollHudAction::Cancel),
                    36 | 76 => Some(ScrollHudAction::FinishCopy),
                    49 => Some(ScrollHudAction::ToggleAuto),
                    _ => None,
                };
                if let Some(act) = action {
                    let cb = self.ivars().state.borrow().callback.clone();
                    cb(act);
                }
            });
        }
    }
);

impl PinexScrollControlView {
    fn new(mtm: MainThreadMarker, frame: NSRect, state: ControlBarState) -> Retained<Self> {
        let this = mtm
            .alloc::<Self>()
            .set_ivars(ControlBarIvars {
                state: RefCell::new(state),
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

struct PreviewChromeState {
    stitched_width: u32,
    stitched_height: u32,
    frames_stitched: u32,
    locale: UiLocale,
    preview_image: Option<CFRetained<CGImage>>,
    preview_w: u32,
    preview_h: u32,
}

struct PreviewChromeIvars {
    state: RefCell<PreviewChromeState>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PreviewChromeIvars]
    #[name = "PinexScrollPreviewView"]
    struct PinexScrollPreviewView;

    impl PinexScrollPreviewView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            autoreleasepool(|_| {
                let st = self.ivars().state.borrow();
                let bounds = self.bounds();

                let bg = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, 8.0, 8.0);
                NSColor::colorWithRed_green_blue_alpha(0.09, 0.10, 0.12, 0.92).setFill();
                bg.fill();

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
                let font = NSFont::monospacedSystemFontOfSize_weight(10.5, unsafe {
                    NSFontWeightSemibold
                });
                let fg = NSColor::colorWithRed_green_blue_alpha(0.96, 0.97, 0.98, 0.95);
                let sz = measure_text(&title, &font, &fg);
                draw_text_at(
                    &title,
                    (bounds.size.width - sz.width) * 0.5,
                    (PREVIEW_HEADER_H - sz.height) * 0.5,
                    &font,
                    &fg,
                );

                // Subtle header divider.
                NSColor::colorWithRed_green_blue_alpha(1.0, 1.0, 1.0, 0.12).setStroke();
                let sep = NSBezierPath::bezierPath();
                sep.setLineWidth(0.75);
                sep.moveToPoint(NSPoint::new(6.0, PREVIEW_HEADER_H));
                sep.lineToPoint(NSPoint::new(bounds.size.width - 6.0, PREVIEW_HEADER_H));
                sep.stroke();

                // Dark inner well framing the live full-width preview strip.
                let body_rect = NSRect::new(
                    NSPoint::new(6.0, PREVIEW_HEADER_H + 6.0),
                    NSSize::new(
                        (bounds.size.width - 12.0).max(16.0),
                        (bounds.size.height - PREVIEW_HEADER_H - 12.0).max(16.0),
                    ),
                );
                let well =
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(body_rect, 4.0, 4.0);
                NSColor::colorWithRed_green_blue_alpha(0.04, 0.05, 0.07, 0.92).setFill();
                well.fill();

                if let Some(cg_img) = st.preview_image.as_ref() {
                    let avail_w = body_rect.size.width;
                    let avail_h = body_rect.size.height;
                    let aspect = f64::from(st.preview_w.max(1)) / f64::from(st.preview_h.max(1));
                    let draw_w = avail_w;
                    let draw_h = (draw_w / aspect).max(1.0);
                    let img_taller = draw_h > avail_h + 0.5;
                    let total_scaled_h = if st.stitched_width > 0 && st.stitched_height > 0 {
                        avail_w * f64::from(st.stitched_height) / f64::from(st.stitched_width)
                    } else {
                        draw_h
                    };
                    let scrolled_past_top = img_taller || total_scaled_h > avail_h + 1.0;
                    // Grow downward from top while short; pin latest bottom edge once taller.
                    let draw_y = if img_taller {
                        body_rect.origin.y + avail_h - draw_h
                    } else {
                        body_rect.origin.y
                    };
                    let visible_h = draw_h.min(avail_h);

                    let visible_rect =
                        NSRect::new(body_rect.origin, NSSize::new(avail_w, visible_h));

                    NSGraphicsContext::saveGraphicsState_class();
                    let clip_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                        visible_rect,
                        4.0,
                        4.0,
                    );
                    clip_path.addClip();
                    if let Some(ns_ctx) = NSGraphicsContext::currentContext() {
                        let cg_ctx = ns_ctx.CGContext();
                        // Compensate for flipped NSView (+Y down) so row 0 renders at the top.
                        CGContext::translate_ctm(
                            Some(&cg_ctx),
                            body_rect.origin.x,
                            draw_y + draw_h,
                        );
                        CGContext::scale_ctm(Some(&cg_ctx), 1.0, -1.0);
                        CGContext::set_interpolation_quality(
                            Some(&cg_ctx),
                            CGInterpolationQuality::High,
                        );
                        CGContext::draw_image(
                            Some(&cg_ctx),
                            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(draw_w, draw_h)),
                            Some(cg_img),
                        );
                    }
                    NSGraphicsContext::restoreGraphicsState_class();

                    // When scrolled past the preview well height, draw a subtle top fade veil
                    // and a bottom-pinned right-edge mini scrollbar thumb showing total length.
                    if scrolled_past_top {
                        NSGraphicsContext::saveGraphicsState_class();
                        let fade_clip = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                            body_rect,
                            4.0,
                            4.0,
                        );
                        fade_clip.addClip();
                        for (band_idx, alpha) in [0.46_f64, 0.28, 0.14, 0.05].into_iter().enumerate()
                        {
                            NSColor::colorWithRed_green_blue_alpha(0.04, 0.05, 0.07, alpha)
                                .setFill();
                            let band = NSRect::new(
                                NSPoint::new(
                                    body_rect.origin.x,
                                    body_rect.origin.y + (band_idx as f64) * 3.5,
                                ),
                                NSSize::new(avail_w, 3.6),
                            );
                            NSBezierPath::fillRect(band);
                        }

                        let track_pad = 4.0;
                        let track_h = (avail_h - track_pad * 2.0).max(14.0);
                        let visible_frac =
                            (avail_h / total_scaled_h.max(avail_h)).clamp(0.08, 1.0);
                        let thumb_h = (track_h * visible_frac).clamp(16.0, track_h);
                        let thumb_rect = NSRect::new(
                            NSPoint::new(
                                body_rect.origin.x + avail_w - 5.5,
                                body_rect.origin.y + avail_h - track_pad - thumb_h,
                            ),
                            NSSize::new(3.0, thumb_h),
                        );
                        let thumb_halo = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                            NSRect::new(
                                NSPoint::new(thumb_rect.origin.x - 0.75, thumb_rect.origin.y - 0.75),
                                NSSize::new(thumb_rect.size.width + 1.5, thumb_rect.size.height + 1.5),
                            ),
                            2.2,
                            2.2,
                        );
                        NSColor::colorWithRed_green_blue_alpha(0.0, 0.0, 0.0, 0.45).setFill();
                        thumb_halo.fill();
                        let thumb = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                            thumb_rect,
                            1.5,
                            1.5,
                        );
                        NSColor::colorWithRed_green_blue_alpha(0.16, 0.82, 0.58, 0.90).setFill();
                        thumb.fill();
                        NSGraphicsContext::restoreGraphicsState_class();
                    }

                    // Crisp subtle frame around the rendered preview strip.
                    let img_outline = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                        NSRect::new(body_rect.origin, NSSize::new(avail_w, visible_h)),
                        4.0,
                        4.0,
                    );
                    NSColor::colorWithRed_green_blue_alpha(1.0, 1.0, 1.0, 0.14).setStroke();
                    img_outline.setLineWidth(0.75);
                    img_outline.stroke();
                } else {
                    let hint = match st.locale {
                        UiLocale::ZhCn => "\u{7b49}\u{5f85}\u{6eda}\u{52a8}...",
                        UiLocale::En => "Waiting...",
                    };
                    let hint_font = NSFont::systemFontOfSize_weight(10.5, unsafe {
                        NSFontWeightMedium
                    });
                    let hint_fg = NSColor::colorWithRed_green_blue_alpha(0.62, 0.66, 0.72, 0.85);
                    let hsz = measure_text(hint, &hint_font, &hint_fg);
                    draw_text_at(
                        hint,
                        body_rect.origin.x + (body_rect.size.width - hsz.width) * 0.5,
                        body_rect.origin.y + (body_rect.size.height - hsz.height) * 0.5,
                        &hint_font,
                        &hint_fg,
                    );
                }

                // Crisp outer card stroke.
                let outer_border = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    NSRect::new(
                        NSPoint::new(0.5, 0.5),
                        NSSize::new(
                            (bounds.size.width - 1.0).max(1.0),
                            (bounds.size.height - 1.0).max(1.0),
                        ),
                    ),
                    8.0,
                    8.0,
                );
                NSColor::colorWithRed_green_blue_alpha(1.0, 1.0, 1.0, 0.18).setStroke();
                outer_border.setLineWidth(1.0);
                outer_border.stroke();
            });
        }
    }
);

impl PinexScrollPreviewView {
    fn new(mtm: MainThreadMarker, frame: NSRect, locale: UiLocale) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(PreviewChromeIvars {
            state: RefCell::new(PreviewChromeState {
                stitched_width: 0,
                stitched_height: 0,
                frames_stitched: 0,
                locale,
                preview_image: None,
                preview_w: 0,
                preview_h: 0,
            }),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view
    }

    fn set_preview_cg_image(&self, cg_img: CFRetained<CGImage>, img_w: u32, img_h: u32) {
        let mut st = self.ivars().state.borrow_mut();
        st.preview_image = Some(cg_img);
        st.preview_w = img_w;
        st.preview_h = img_h;
    }

    fn clear_preview(&self) {
        {
            let mut st = self.ivars().state.borrow_mut();
            st.preview_image = None;
            st.preview_w = 0;
            st.preview_h = 0;
        }
        self.setNeedsDisplay(true);
    }
}

/// Native macOS live Scroll Capture HUD handle (click-through region frame + control pill + side preview).
pub struct PinexScrollHud {
    frame_panel: Retained<PinexScrollHudPanel>,
    control_panel: Retained<PinexScrollHudPanel>,
    control_view: Retained<PinexScrollControlView>,
    preview_panel: Retained<PinexScrollHudPanel>,
    preview_view: Retained<PinexScrollPreviewView>,
    control_rect: RectI32,
}

impl PinexScrollHud {
    /// Opens the live scroll capture border, control pill, and growing side preview strip.
    pub fn open(
        mtm: MainThreadMarker,
        region: RectI32,
        screen_bounds: RectI32,
        initial: ScrollHudSnapshot,
        theme: UiTheme,
        locale: UiLocale,
        callback: ScrollHudCallback,
    ) -> Result<Self, String> {
        autoreleasepool(|_| {
            let primary_h = primary_display_height(mtm);
            let palette = HudPalette::for_platform(UiPlatform::MacOs, theme);

            // 1. Click-through emerald border framed 4pt OUTSIDE the scroll capture region.
            let border_cg = RectI32::new(
                region.x - FRAME_OUTSET,
                region.y - FRAME_OUTSET,
                region.width + FRAME_OUTSET * 2,
                region.height + FRAME_OUTSET * 2,
            );
            let frame_rect = cg_rect_to_appkit_rect(border_cg, primary_h);
            let frame_panel = make_floating_panel(mtm, frame_rect, true);
            let border_view_rect = NSRect::new(NSPoint::new(0.0, 0.0), frame_rect.size);
            let border_view: Retained<PinexScrollBorderView> = unsafe {
                msg_send![mtm.alloc::<PinexScrollBorderView>(), initWithFrame: border_view_rect]
            };
            border_view.setWantsLayer(true);
            frame_panel.setContentView(Some(&border_view));
            if let Some(layer) = border_view.layer() {
                layer.setContentsScale(frame_panel.backingScaleFactor().max(1.0));
            }
            frame_panel.orderFrontRegardless();

            // 2. Interactive floating control pill anchored inside the usable work area (above Dock).
            let safe_bounds = visible_work_area_for_rect(mtm, region, screen_bounds);
            let ctrl_cg = compute_control_rect(region, safe_bounds);
            let ctrl_rect = cg_rect_to_appkit_rect(ctrl_cg, primary_h);
            let control_panel = make_floating_panel(mtm, ctrl_rect, false);
            control_panel.setHasShadow(true);

            let local_ctrl = NSRect::new(NSPoint::new(0.0, 0.0), ctrl_rect.size);
            let effect = NSVisualEffectView::initWithFrame(mtm.alloc(), local_ctrl);
            effect.setMaterial(NSVisualEffectMaterial::HUDWindow);
            effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            effect.setState(NSVisualEffectState::Active);
            effect.setWantsLayer(true);
            if let Some(layer) = effect.layer() {
                layer.setCornerRadius(8.0);
                layer.setMasksToBounds(true);
            }

            let control_view = PinexScrollControlView::new(
                mtm,
                local_ctrl,
                ControlBarState {
                    snapshot: initial,
                    palette,
                    locale,
                    hovered: None,
                    callback,
                },
            );
            effect.addSubview(&control_view);
            control_panel.setContentView(Some(&effect));
            let scale = control_panel.backingScaleFactor().max(1.0);
            if let Some(layer) = control_view.layer() {
                layer.setContentsScale(scale);
            }
            control_panel.orderFrontRegardless();

            // 3. Live floating side preview strip right beside the scroll region (above Dock).
            let prev_cg = compute_preview_rect(region, safe_bounds, ctrl_cg);
            let prev_rect = cg_rect_to_appkit_rect(prev_cg, primary_h);
            let preview_panel = make_floating_panel(mtm, prev_rect, true);
            preview_panel.setHasShadow(true);
            let local_prev = NSRect::new(NSPoint::new(0.0, 0.0), prev_rect.size);

            let preview_view = PinexScrollPreviewView::new(mtm, local_prev, locale);
            preview_panel.setContentView(Some(&preview_view));
            if let Some(layer) = preview_view.layer() {
                layer.setContentsScale(scale);
            }
            preview_panel.orderFrontRegardless();

            Ok(Self {
                frame_panel,
                control_panel,
                control_view,
                preview_panel,
                preview_view,
                control_rect: ctrl_cg,
            })
        })
    }

    /// Returns the interactive control bar rect in CoreGraphics top-left coordinates.
    #[must_use]
    pub fn control_rect(&self) -> RectI32 {
        self.control_rect
    }

    /// Returns all OS window numbers owned by this HUD for ScreenCaptureKit exclusion filtering.
    pub fn window_numbers(&self) -> Vec<u32> {
        [
            self.frame_panel.windowNumber(),
            self.control_panel.windowNumber(),
            self.preview_panel.windowNumber(),
        ]
        .into_iter()
        .filter(|&n| n > 0)
        .map(|n| n as u32)
        .collect()
    }

    /// Updates live status text, counters, and growing stitched preview image on the main thread.
    pub fn update(&self, snapshot: ScrollHudSnapshot, preview: Option<&RgbaBuffer>) {
        autoreleasepool(|_| {
            {
                let mut ctrl_st = self.control_view.ivars().state.borrow_mut();
                ctrl_st.snapshot = snapshot.clone();
            }
            self.control_view.setNeedsDisplay(true);

            {
                let mut prev_st = self.preview_view.ivars().state.borrow_mut();
                prev_st.stitched_width = snapshot.stitched_width;
                prev_st.stitched_height = snapshot.stitched_height;
                prev_st.frames_stitched = snapshot.frames_stitched;
            }
            if let Some(buf) = preview
                && let Some(cg_img) = rgba_buffer_to_cg_image(buf, true)
            {
                self.preview_view
                    .set_preview_cg_image(cg_img, buf.width(), buf.height());
            }
            self.preview_view.setNeedsDisplay(true);
        });
    }

    /// Closes all HUD panels and immediately releases the preview `CGImage`.
    pub fn close(&self) {
        autoreleasepool(|_| {
            NSCursor::arrowCursor().set();
            self.preview_view.clear_preview();
            self.frame_panel.orderOut(None);
            self.control_panel.orderOut(None);
            self.preview_panel.orderOut(None);
            self.frame_panel.close();
            self.control_panel.close();
            self.preview_panel.close();
        });
    }
}

impl Drop for PinexScrollHud {
    fn drop(&mut self) {
        self.close();
    }
}

fn make_floating_panel(
    mtm: MainThreadMarker,
    rect: NSRect,
    click_through: bool,
) -> Retained<PinexScrollHudPanel> {
    let panel: Retained<PinexScrollHudPanel> = unsafe {
        msg_send![
            mtm.alloc::<PinexScrollHudPanel>(),
            initWithContentRect: rect,
            styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ]
    };
    // Set floating behavior BEFORE raising to `NSStatusWindowLevel` (25), because AppKit's
    // `-[NSPanel setFloatingPanel:YES]` resets the window level to `NSFloatingWindowLevel` (3).
    panel.setFloatingPanel(true);
    panel.setLevel(NSStatusWindowLevel);
    panel.setBecomesKeyOnlyIfNeeded(true);
    panel.setHidesOnDeactivate(false);
    panel.setOpaque(false);
    panel.setHasShadow(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setIgnoresMouseEvents(click_through);
    panel.setAcceptsMouseMovedEvents(!click_through);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    panel.setFrame_display(rect, false);
    panel
}

fn compute_control_rect(region: RectI32, screen: RectI32) -> RectI32 {
    let min_x = screen.x + SCREEN_MARGIN;
    let max_x = (screen.right() - SCREEN_MARGIN - CONTROL_W).max(min_x);
    let x = (region.x + (region.width - CONTROL_W) / 2).clamp(min_x, max_x);

    let below_y = region.bottom() + 12;
    let above_y = region.y - 12 - CONTROL_H;
    let y = if below_y + CONTROL_H <= screen.bottom() - SCREEN_MARGIN {
        below_y
    } else if above_y >= screen.y + SCREEN_MARGIN {
        above_y
    } else {
        (screen.bottom() - SCREEN_MARGIN - CONTROL_H).max(screen.y + SCREEN_MARGIN)
    };
    RectI32::new(x, y, CONTROL_W, CONTROL_H)
}

fn compute_preview_rect(region: RectI32, screen: RectI32, ctrl_rect: RectI32) -> RectI32 {
    let max_h = (screen.height - SCREEN_MARGIN * 2).max(160);
    let mut h = region.height.clamp(200, 540).min(max_h);
    let right_x = region.right() + 12;
    let left_x = region.x - 12 - PREVIEW_W;
    let x = if right_x + PREVIEW_W <= screen.right() - SCREEN_MARGIN {
        right_x
    } else if left_x >= screen.x + SCREEN_MARGIN {
        left_x
    } else {
        (screen.right() - SCREEN_MARGIN - PREVIEW_W).max(screen.x + SCREEN_MARGIN)
    };
    let mut y = region.y.clamp(
        screen.y + SCREEN_MARGIN,
        (screen.bottom() - SCREEN_MARGIN - h).max(screen.y + SCREEN_MARGIN),
    );
    let horiz_overlap = x < ctrl_rect.right() + 8 && x + PREVIEW_W > ctrl_rect.x - 8;
    let vert_overlap = y < ctrl_rect.bottom() + 8 && y + h > ctrl_rect.y - 8;
    if horiz_overlap && vert_overlap {
        let above_space = ctrl_rect.y - 8 - (screen.y + SCREEN_MARGIN);
        if above_space >= 150 {
            h = h.min(above_space);
            y = (ctrl_rect.y - 8 - h).max(screen.y + SCREEN_MARGIN);
        }
    }
    RectI32::new(x, y, PREVIEW_W, h)
}

fn control_buttons(total_w: f64) -> [HudBtn; 5] {
    let h = 28.0;
    let y = (f64::from(CONTROL_H) - h) * 0.5;
    let gap = 5.0;
    let pad_r = 8.0;

    let copy_w = 34.0;
    let cancel_w = 28.0;
    let save_w = 46.0;
    let pin_w = 46.0;
    let auto_w = 50.0;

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

fn draw_control_bar(st: &ControlBarState, bounds: NSRect) {
    let radius: CGFloat = 8.0;
    let bg = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, radius, radius);
    ns_color(st.palette.surface).setFill();
    bg.fill();
    let border_rect = NSRect::new(
        NSPoint::new(0.5, 0.5),
        NSSize::new((bounds.size.width - 1.0).max(1.0), (bounds.size.height - 1.0).max(1.0)),
    );
    let border =
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(border_rect, radius, radius);
    ns_color(st.palette.border).setStroke();
    border.setLineWidth(1.0);
    border.stroke();

    // Left emerald status dot.
    let dot_color = if st.snapshot.at_bottom {
        st.palette.accent
    } else {
        ColorRgba::rgba(0x10, 0xB9, 0x81, 0xFF)
    };
    let dot = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
        NSPoint::new(12.0, (bounds.size.height - 8.0) * 0.5),
        NSSize::new(8.0, 8.0),
    ));
    ns_color(dot_color).setFill();
    dot.fill();

    // Status text readout.
    let status_text = format_status_text(&st.snapshot, st.locale);
    let status_font = NSFont::systemFontOfSize_weight(11.5, unsafe { NSFontWeightMedium });
    let ink = ns_color(st.palette.ink);
    let sz = measure_text(&status_text, &status_font, &ink);
    draw_text_at(
        &status_text,
        26.0,
        (bounds.size.height - sz.height) * 0.5,
        &status_font,
        &ink,
    );

    let buttons = control_buttons(bounds.size.width);
    let btn_font = NSFont::systemFontOfSize_weight(11.5, unsafe { NSFontWeightSemibold });

    for btn in &buttons {
        let rect = NSRect::new(NSPoint::new(btn.x, btn.y), NSSize::new(btn.w, btn.h));
        let pill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 5.0, 5.0);
        let hovered = st.hovered == Some(btn.action);

        if btn.primary {
            let fill = if hovered {
                ColorRgba::rgba(0x05, 0x96, 0x69, 0xFF)
            } else {
                ColorRgba::rgba(0x10, 0xB9, 0x81, 0xFF)
            };
            ns_color(fill).setFill();
            pill.fill();

            // Crisp white checkmark.
            let cx = btn.x + btn.w * 0.5;
            let cy = btn.y + btn.h * 0.5;
            NSColor::whiteColor().setStroke();
            let ck = NSBezierPath::bezierPath();
            ck.setLineWidth(2.0);
            ck.setLineCapStyle(NSLineCapStyle::Round);
            ck.setLineJoinStyle(NSLineJoinStyle::Round);
            ck.moveToPoint(NSPoint::new(cx - 5.2, cy + 0.5));
            ck.lineToPoint(NSPoint::new(cx - 1.4, cy + 4.3));
            ck.lineToPoint(NSPoint::new(cx + 5.6, cy - 4.0));
            ck.stroke();
            continue;
        }

        if btn.action == ScrollHudAction::Cancel {
            let fg = if hovered {
                ns_color_with_alpha(st.palette.danger, 0.16).setFill();
                pill.fill();
                ns_color(st.palette.danger)
            } else {
                ns_color(st.palette.ink)
            };
            let cx = btn.x + btn.w * 0.5;
            let cy = btn.y + btn.h * 0.5;
            fg.setStroke();
            let x_path = NSBezierPath::bezierPath();
            x_path.setLineWidth(1.7);
            x_path.setLineCapStyle(NSLineCapStyle::Round);
            x_path.moveToPoint(NSPoint::new(cx - 4.5, cy - 4.5));
            x_path.lineToPoint(NSPoint::new(cx + 4.5, cy + 4.5));
            x_path.moveToPoint(NSPoint::new(cx + 4.5, cy - 4.5));
            x_path.lineToPoint(NSPoint::new(cx - 4.5, cy + 4.5));
            x_path.stroke();
            continue;
        }

        let is_active = btn.action == ScrollHudAction::ToggleAuto && st.snapshot.auto_scroll;
        let fg = if is_active {
            ns_color(st.palette.accent).setFill();
            pill.fill();
            ns_color(st.palette.on_accent)
        } else if hovered {
            ns_color(st.palette.surface_hover).setFill();
            pill.fill();
            ns_color(st.palette.ink)
        } else {
            ns_color_with_alpha(st.palette.border, 0.55).setStroke();
            pill.setLineWidth(0.9);
            pill.stroke();
            ns_color(st.palette.ink)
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
        let tsz = measure_text(label, &btn_font, &fg);
        draw_text_at(
            label,
            btn.x + (btn.w - tsz.width) * 0.5,
            btn.y + (btn.h - tsz.height) * 0.5,
            &btn_font,
            &fg,
        );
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

/// Offscreen 2x Retina rendering verification helper for `PinexScrollPreviewView`.
///
/// Must be called on the macOS main thread (e.g. from a `harness = false` integration test).
#[doc(hidden)]
pub fn verify_scroll_preview_offscreen(
    mtm: MainThreadMarker,
    dump_dir: Option<&std::path::Path>,
) {
    use std::ffi::c_void;

    use objc2_app_kit::NSApplication;
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGColorSpace, CGImageAlphaInfo, CGImageByteOrderInfo,
        kCGColorSpaceSRGB,
    };

    let _app = NSApplication::sharedApplication(mtm);
    let w_pt = PREVIEW_W as u32;
    let h_pt = 360u32;
    let frame = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(f64::from(w_pt), f64::from(h_pt)),
    );
    if let Some(dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    let render_2x = |view: &PinexScrollPreviewView| -> RgbaBuffer {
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
        view.displayRectIgnoringOpacity_inContext(view.bounds(), &ns_ctx);
        drop(ns_ctx);
        drop(cg_ctx);
        RgbaBuffer::from_raw(px_w as u32, px_h as u32, pixels).expect("rendered RGBA buffer")
    };

    let make_banded = |width: u32, height: u32| -> RgbaBuffer {
        let mut px = vec![0u8; (width as usize) * (height as usize) * 4];
        for y in 0..height {
            let third = height / 3;
            let (r, g, b) = if y < third {
                (230u8, 52u8, 48u8)
            } else if y < third * 2 {
                (42u8, 190u8, 86u8)
            } else {
                (44u8, 118u8, 236u8)
            };
            let stripe = (y % 40) < 3;
            for x in 0..width {
                let off = ((y as usize) * (width as usize) + (x as usize)) * 4;
                let border = x < 4 || x + 4 >= width;
                if stripe || border {
                    px[off] = 248;
                    px[off + 1] = 250;
                    px[off + 2] = 252;
                    px[off + 3] = 255;
                } else {
                    px[off] = r;
                    px[off + 1] = g;
                    px[off + 2] = b;
                    px[off + 3] = 255;
                }
            }
        }
        RgbaBuffer::from_raw(width, height, px).expect("banded preview")
    };

    // 1. Waiting state (before Frame 0 arrives).
    let view = PinexScrollPreviewView::new(mtm, frame, UiLocale::ZhCn);
    let waiting_img = render_2x(&view);
    if let Some(dir) = dump_dir {
        let png = waiting_img.encode_png().expect("encode waiting png");
        std::fs::write(dir.join("preview_waiting.png"), png).expect("write waiting png");
    }

    // 2. Short growing state (312x270 -> 156x135pt top-aligned inside 156x322pt well).
    let short_src = make_banded(312, 270);
    let short_cg = rgba_buffer_to_cg_image(&short_src, true).expect("short cg");
    {
        let mut st = view.ivars().state.borrow_mut();
        st.stitched_width = 2400;
        st.stitched_height = 2080;
        st.frames_stitched = 2;
    }
    view.set_preview_cg_image(short_cg, short_src.width(), short_src.height());
    let short_rendered = render_2x(&view);
    if let Some(dir) = dump_dir {
        let png = short_rendered.encode_png().expect("encode short png");
        std::fs::write(dir.join("preview_short.png"), png).expect("write short png");
    }

    // Verify exact right-side-up orientation at 2x Retina:
    // body starts at y_pt = 26 + 6 = 32pt (y_px = 64); image height = 135pt (270px) -> [64..334].
    let top_px = short_rendered.get_pixel(168, 96).expect("top band pixel");
    let mid_px = short_rendered.get_pixel(168, 198).expect("mid band pixel");
    let bot_px = short_rendered.get_pixel(168, 300).expect("bot band pixel");
    assert!(
        top_px[0] > 170 && top_px[2] < 90,
        "top of short preview must be RED (right-side-up), got {top_px:?}"
    );
    assert!(
        mid_px[1] > 140 && mid_px[0] < 90,
        "middle of short preview must be GREEN, got {mid_px:?}"
    );
    assert!(
        bot_px[2] > 170 && bot_px[0] < 90,
        "bottom of short preview must be BLUE (right-side-up), got {bot_px:?}"
    );

    // 3. Tall scrolled state (312x960 -> 156x480pt > 322pt well).
    let tall_src = make_banded(312, 960);
    let tall_cg = rgba_buffer_to_cg_image(&tall_src, true).expect("tall cg");
    {
        let mut st = view.ivars().state.borrow_mut();
        st.stitched_width = 2400;
        st.stitched_height = 7380;
        st.frames_stitched = 9;
    }
    view.set_preview_cg_image(tall_cg, tall_src.width(), tall_src.height());
    let tall_rendered = render_2x(&view);
    if let Some(dir) = dump_dir {
        let png = tall_rendered.encode_png().expect("encode tall png");
        std::fs::write(dir.join("preview_tall_scrolled.png"), png).expect("write tall png");
    }

    // Bottom of well is y_pt = 360 - 6 = 354pt -> y_px = 708. Sample near left & right interior!
    let left_bot = tall_rendered.get_pixel(36, 660).expect("left bottom px");
    let right_bot = tall_rendered.get_pixel(290, 660).expect("right bottom px");
    assert!(
        left_bot[2] > 170 && right_bot[2] > 170,
        "tall scrolled preview must fill FULL width with BLUE bottom tail (left={left_bot:?}, right={right_bot:?})"
    );
    let visible_top = tall_rendered.get_pixel(168, 120).expect("visible top px");
    assert!(
        visible_top[1] > 120 && visible_top[0] < 100,
        "top of tall scrolled preview must show scrolled-down GREEN content, got {visible_top:?}"
    );

    let probe_panel = make_floating_panel(
        mtm,
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(64.0, 32.0)),
        false,
    );
    assert_eq!(
        probe_panel.level(),
        NSStatusWindowLevel,
        "scroll HUD panel must stay at NSStatusWindowLevel above the Dock"
    );
    probe_panel.close();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_preview_rect_avoids_control_bar_overlap_on_narrow_screen() {
        let screen = RectI32::new(0, 25, 900, 700);
        let region = RectI32::new(30, 60, 840, 640);
        let ctrl = compute_control_rect(region, screen);
        let prev = compute_preview_rect(region, screen, ctrl);

        let horiz_overlap = prev.x < ctrl.right() && prev.right() > ctrl.x;
        let vert_overlap = prev.y < ctrl.bottom() && prev.bottom() > ctrl.y;
        assert!(
            !(horiz_overlap && vert_overlap),
            "preview rect {prev:?} must not overlap control bar {ctrl:?}"
        );
        assert!(prev.height >= 150);
    }
}
