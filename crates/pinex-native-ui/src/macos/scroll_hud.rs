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
    NSFontWeightMedium, NSFontWeightSemibold, NSForegroundColorAttributeName, NSLineCapStyle,
    NSLineJoinStyle, NSPanel, NSScreen, NSStatusWindowLevel, NSStringDrawing, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{MainThreadMarker, NSDictionary, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{CALayer, CATransaction, kCAFilterLinear, kCAGravityResize};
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
const PREVIEW_W: i32 = 136;
const PREVIEW_HEADER_H: f64 = 24.0;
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
    stitched_height: u32,
    frames_stitched: u32,
    locale: UiLocale,
}

struct PreviewChromeIvars {
    state: RefCell<PreviewChromeState>,
    image_host: Retained<NSView>,
    image_layer: Retained<CALayer>,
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
                NSColor::colorWithRed_green_blue_alpha(0.09, 0.10, 0.12, 0.90).setFill();
                bg.fill();
                NSColor::colorWithRed_green_blue_alpha(1.0, 1.0, 1.0, 0.16).setStroke();
                bg.setLineWidth(1.0);
                bg.stroke();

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
            });
        }
    }
);

impl PinexScrollPreviewView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        locale: UiLocale,
        scale: CGFloat,
    ) -> Retained<Self> {
        // Host a dedicated child CALayer inside an unflipped NSView so AppKit never clears
        // layer.contents and Core Animation always renders the stitched strip right-side-up.
        let img_rect = NSRect::new(
            NSPoint::new(6.0, PREVIEW_HEADER_H + 6.0),
            NSSize::new(
                (frame.size.width - 12.0).max(16.0),
                (frame.size.height - PREVIEW_HEADER_H - 12.0).max(16.0),
            ),
        );
        let image_host = NSView::initWithFrame(mtm.alloc(), img_rect);
        image_host.setWantsLayer(true);

        let image_layer = CALayer::new();
        image_layer.setFrame(CGRect::new(
            CGPoint::new(0.0, img_rect.size.height),
            CGSize::new(img_rect.size.width, 0.0),
        ));
        image_layer.setContentsScale(scale);
        image_layer.setContentsGravity(unsafe { kCAGravityResize });
        image_layer.setMinificationFilter(unsafe { kCAFilterLinear });
        image_layer.setMagnificationFilter(unsafe { kCAFilterLinear });
        image_layer.setCornerRadius(4.0);
        image_layer.setMasksToBounds(true);

        if let Some(host_layer) = image_host.layer() {
            host_layer.setContentsScale(scale);
            host_layer.addSublayer(&image_layer);
        }

        let this = mtm.alloc::<Self>().set_ivars(PreviewChromeIvars {
            state: RefCell::new(PreviewChromeState {
                stitched_height: 0,
                frames_stitched: 0,
                locale,
            }),
            image_host: image_host.clone(),
            image_layer,
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.addSubview(&image_host);
        view
    }

    fn set_preview_cg_image(&self, cg_img: &objc2_core_graphics::CGImage, img_w: u32, img_h: u32) {
        let host_bounds = self.ivars().image_host.bounds();
        let avail_w = host_bounds.size.width.max(1.0);
        let avail_h = host_bounds.size.height.max(1.0);
        let aspect = f64::from(img_w.max(1)) / f64::from(img_h.max(1));
        let mut draw_w = avail_w;
        let mut draw_h = draw_w / aspect;
        if draw_h > avail_h {
            draw_h = avail_h;
            draw_w = draw_h * aspect;
        }
        let x = ((avail_w - draw_w) * 0.5).floor();
        let y = (avail_h - draw_h).floor();

        let obj: &AnyObject = unsafe { &*(std::ptr::from_ref(cg_img).cast::<AnyObject>()) };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let layer = &self.ivars().image_layer;
        layer.setFrame(CGRect::new(CGPoint::new(x, y), CGSize::new(draw_w, draw_h)));
        unsafe {
            layer.setContents(Some(obj));
        }
        CATransaction::commit();
    }

    fn clear_preview(&self) {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        unsafe {
            self.ivars().image_layer.setContents(None);
        }
        CATransaction::commit();
    }
}

/// Native macOS live Scroll Capture HUD handle (click-through region frame + control pill + side preview).
pub struct PinexScrollHud {
    frame_panel: Retained<PinexScrollHudPanel>,
    control_panel: Retained<PinexScrollHudPanel>,
    control_view: Retained<PinexScrollControlView>,
    preview_panel: Retained<PinexScrollHudPanel>,
    preview_view: Retained<PinexScrollPreviewView>,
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
            let prev_cg = compute_preview_rect(region, safe_bounds);
            let prev_rect = cg_rect_to_appkit_rect(prev_cg, primary_h);
            let preview_panel = make_floating_panel(mtm, prev_rect, true);
            preview_panel.setHasShadow(true);
            let local_prev = NSRect::new(NSPoint::new(0.0, 0.0), prev_rect.size);

            let preview_view = PinexScrollPreviewView::new(mtm, local_prev, locale, scale);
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
            })
        })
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
                prev_st.stitched_height = snapshot.stitched_height;
                prev_st.frames_stitched = snapshot.frames_stitched;
            }
            if let Some(buf) = preview
                && let Some(cg_img) = rgba_buffer_to_cg_image(buf, true)
            {
                self.preview_view
                    .set_preview_cg_image(&cg_img, buf.width(), buf.height());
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
    // Stay strictly above the macOS Dock (layer 20) so bottom controls are never occluded.
    panel.setLevel(NSStatusWindowLevel);
    panel.setFloatingPanel(true);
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

fn compute_preview_rect(region: RectI32, screen: RectI32) -> RectI32 {
    let h = region.height.clamp(180, 440).min(screen.height - SCREEN_MARGIN * 2);
    let right_x = region.right() + 12;
    let left_x = region.x - 12 - PREVIEW_W;
    let x = if right_x + PREVIEW_W <= screen.right() - SCREEN_MARGIN {
        right_x
    } else if left_x >= screen.x + SCREEN_MARGIN {
        left_x
    } else {
        (screen.right() - SCREEN_MARGIN - PREVIEW_W).max(screen.x + SCREEN_MARGIN)
    };
    let y = region
        .y
        .clamp(screen.y + SCREEN_MARGIN, (screen.bottom() - SCREEN_MARGIN - h).max(screen.y + SCREEN_MARGIN));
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
            if snap.at_bottom {
                format!("\u{5df2}\u{5230}\u{5e95}\u{90e8} \u{00B7} {h}px ({f}\u{5e27})")
            } else if snap.auto_scroll && snap.waiting_for_cursor {
                format!("\u{79fb}\u{5165}\u{6846}\u{5185}\u{81ea}\u{52a8}\u{6eda}\u{52a8} \u{00B7} {h}px")
            } else if snap.auto_scroll {
                format!("\u{81ea}\u{52a8}\u{6eda}\u{52a8} \u{00B7} {h}px ({f}\u{5e27})")
            } else {
                format!("\u{5411}\u{4e0b}\u{6eda}\u{52a8}\u{9875}\u{9762} \u{00B7} {h}px ({f}\u{5e27})")
            }
        }
        UiLocale::En => {
            if snap.at_bottom {
                format!("End \u{00B7} {h}px ({f}f)")
            } else if snap.auto_scroll && snap.waiting_for_cursor {
                format!("Move inside \u{00B7} {h}px")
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
