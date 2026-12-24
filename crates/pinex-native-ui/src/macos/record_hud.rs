//! Native macOS zero-WebView live Screen Recording HUD (`PinexRecordHud`).
//!
//! Renders two lightweight borderless `NSPanel`s (both marked `NSWindowSharingNone`
//! so ScreenCaptureKit automatically excludes them from recorded video):
//! 1. Click-through crimson recording border framed outside the selected region.
//! 2. Draggable vibrant floating control pill showing live pulsing REC dot,
//!    elapsed timer (`MM:SS`), format/FPS badge, Cancel (discard), and Stop buttons.

#![cfg(target_os = "macos")]

use std::cell::RefCell;

use objc2::rc::{Retained, autoreleasepool};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSColor, NSCursor, NSEvent, NSFont, NSFontAttributeName,
    NSFontWeightMedium, NSFontWeightSemibold, NSForegroundColorAttributeName, NSLineCapStyle,
    NSPanel, NSScreen, NSStatusWindowLevel, NSStringDrawing, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::CGFloat;
use objc2_foundation::{MainThreadMarker, NSDictionary, NSPoint, NSRect, NSSize, NSString};
use pinex_canvas::doc::ColorRgba;
use pinex_core::geometry::RectI32;

use crate::events::{RecordHudAction, RecordHudCallback, RecordHudSnapshot};
use crate::macos::overlay_hud::{ns_color, ns_color_with_alpha};
use crate::macos::{cg_rect_to_appkit_rect, primary_display_height, visible_work_area_for_rect};
use crate::toolbar::{HudPalette, UiLocale, UiPlatform, UiTheme, hud_labels};

const FRAME_OUTSET: i32 = 6;
const CONTROL_W: i32 = 374;
const CONTROL_H: i32 = 42;
const SCREEN_MARGIN: i32 = 12;

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "PinexRecordHudPanel"]
    struct PinexRecordHudPanel;

    impl PinexRecordHudPanel {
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

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PinexRecordBorderView"]
    struct PinexRecordBorderView;

    impl PinexRecordBorderView {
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

                NSColor::colorWithRed_green_blue_alpha(0.0, 0.0, 0.0, 0.30).setStroke();
                let halo = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 3.0, 3.0);
                halo.setLineWidth(4.0);
                halo.stroke();

                ns_color(ColorRgba::rgba(0xEF, 0x44, 0x44, 0xFF)).setStroke();
                let border = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 3.0, 3.0);
                border.setLineWidth(2.2);
                border.stroke();

                let corner = 12.0_f64.min(w * 0.25).min(h * 0.25);
                let accent = NSBezierPath::bezierPath();
                accent.setLineWidth(3.0);
                accent.setLineCapStyle(NSLineCapStyle::Round);
                accent.moveToPoint(NSPoint::new(inset, inset + corner));
                accent.lineToPoint(NSPoint::new(inset, inset));
                accent.lineToPoint(NSPoint::new(inset + corner, inset));
                accent.moveToPoint(NSPoint::new(w - inset - corner, inset));
                accent.lineToPoint(NSPoint::new(w - inset, inset));
                accent.lineToPoint(NSPoint::new(w - inset, inset + corner));
                accent.moveToPoint(NSPoint::new(inset, h - inset - corner));
                accent.lineToPoint(NSPoint::new(inset, h - inset));
                accent.lineToPoint(NSPoint::new(inset + corner, h - inset));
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
    action: RecordHudAction,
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
    snapshot: RecordHudSnapshot,
    palette: HudPalette,
    locale: UiLocale,
    hovered: Option<RecordHudAction>,
    callback: RecordHudCallback,
}

struct ControlBarIvars {
    state: RefCell<ControlBarState>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ControlBarIvars]
    #[name = "PinexRecordControlView"]
    struct PinexRecordControlView;

    impl PinexRecordControlView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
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
                let mut st = self.ivars().state.borrow_mut();
                let next_hover = if st.snapshot.finalizing {
                    None
                } else {
                    control_buttons(self.bounds().size.width)
                        .iter()
                        .find(|b| b.contains(local.x, local.y))
                        .map(|b| b.action)
                };
                if st.hovered != next_hover {
                    st.hovered = next_hover;
                    drop(st);
                    self.setNeedsDisplay(true);
                }
                if next_hover.is_some() {
                    NSCursor::pointingHandCursor().set();
                } else {
                    NSCursor::arrowCursor().set();
                }
            });
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            autoreleasepool(|_| {
                let mut st = self.ivars().state.borrow_mut();
                if st.hovered.is_some() {
                    st.hovered = None;
                    drop(st);
                    self.setNeedsDisplay(true);
                }
                NSCursor::arrowCursor().set();
            });
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                let local = self.convertPoint_fromView(event.locationInWindow(), None);
                let st = self.ivars().state.borrow();
                if !st.snapshot.finalizing
                    && let Some(btn) = control_buttons(self.bounds().size.width)
                        .iter()
                        .find(|b| b.contains(local.x, local.y))
                {
                    let cb = st.callback.clone();
                    let action = btn.action;
                    drop(st);
                    cb(action);
                }
            });
        }
    }
);

impl PinexRecordControlView {
    fn new(mtm: MainThreadMarker, frame: NSRect, state: ControlBarState) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ControlBarIvars {
            state: RefCell::new(state),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        let opts = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                frame,
                opts,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        view
    }
}

/// Native macOS live Screen Recording HUD handle (click-through region frame + draggable control pill).
pub struct PinexRecordHud {
    frame_panel: Retained<PinexRecordHudPanel>,
    control_panel: Retained<PinexRecordHudPanel>,
    control_view: Retained<PinexRecordControlView>,
    control_rect: RectI32,
}

impl PinexRecordHud {
    /// Opens the live recording border and draggable floating control pill.
    pub fn open(
        mtm: MainThreadMarker,
        region: RectI32,
        screen_bounds: RectI32,
        initial: RecordHudSnapshot,
        theme: UiTheme,
        locale: UiLocale,
        callback: RecordHudCallback,
    ) -> Result<Self, String> {
        autoreleasepool(|_| {
            let primary_h = primary_display_height(mtm);
            let palette = HudPalette::for_platform(UiPlatform::MacOs, theme);

            let border_cg = compute_border_rect(region, screen_bounds);
            let frame_rect = cg_rect_to_appkit_rect(border_cg, primary_h);
            let frame_panel = make_floating_panel(mtm, frame_rect, true);
            let border_view_rect = NSRect::new(NSPoint::new(0.0, 0.0), frame_rect.size);
            let border_view: Retained<PinexRecordBorderView> = unsafe {
                msg_send![mtm.alloc::<PinexRecordBorderView>(), initWithFrame: border_view_rect]
            };
            border_view.setWantsLayer(true);
            frame_panel.setContentView(Some(&border_view));
            if let Some(layer) = border_view.layer() {
                layer.setContentsScale(frame_panel.backingScaleFactor().max(1.0));
            }
            frame_panel.orderFrontRegardless();

            let safe_bounds = visible_work_area_for_rect(mtm, region, screen_bounds);
            let ctrl_cg = compute_control_rect(region, safe_bounds);
            let ctrl_rect = cg_rect_to_appkit_rect(ctrl_cg, primary_h);
            let control_panel = make_floating_panel(mtm, ctrl_rect, false);
            control_panel.setHasShadow(true);
            control_panel.setMovableByWindowBackground(true);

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

            let control_view = PinexRecordControlView::new(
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

            Ok(Self {
                frame_panel,
                control_panel,
                control_view,
                control_rect: ctrl_cg,
            })
        })
    }

    /// Returns the interactive control bar rect in CoreGraphics top-left coordinates.
    #[must_use]
    pub fn control_rect(&self) -> RectI32 {
        self.control_rect
    }

    /// Returns all OS window numbers owned by this HUD.
    pub fn window_numbers(&self) -> Vec<u32> {
        [
            self.frame_panel.windowNumber(),
            self.control_panel.windowNumber(),
        ]
        .into_iter()
        .filter(|&n| n > 0)
        .map(|n| n as u32)
        .collect()
    }

    /// Updates live elapsed timer and finalizing state on the main thread.
    pub fn update(&self, snapshot: RecordHudSnapshot) {
        autoreleasepool(|_| {
            {
                let mut ctrl_st = self.control_view.ivars().state.borrow_mut();
                ctrl_st.snapshot = snapshot;
                if ctrl_st.snapshot.finalizing {
                    ctrl_st.hovered = None;
                }
            }
            self.control_view.setNeedsDisplay(true);
        });
    }

    /// Closes both HUD panels immediately.
    pub fn close(&self) {
        autoreleasepool(|_| {
            NSCursor::arrowCursor().set();
            self.frame_panel.orderOut(None);
            self.control_panel.orderOut(None);
            self.frame_panel.close();
            self.control_panel.close();
        });
    }
}

impl Drop for PinexRecordHud {
    fn drop(&mut self) {
        self.close();
    }
}

fn make_floating_panel(
    mtm: MainThreadMarker,
    rect: NSRect,
    click_through: bool,
) -> Retained<PinexRecordHudPanel> {
    let panel: Retained<PinexRecordHudPanel> = unsafe {
        msg_send![
            mtm.alloc::<PinexRecordHudPanel>(),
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
    // Exclude recording HUD from ScreenCaptureKit / screen sharing (`NSWindowSharingNone = 0`).
    let _: () = unsafe { msg_send![&*panel, setSharingType: 0_usize] };
    panel.setFrame_display(rect, false);
    panel
}

fn compute_border_rect(region: RectI32, screen: RectI32) -> RectI32 {
    let covers_screen = region.width >= screen.width.saturating_sub(FRAME_OUTSET * 2)
        && region.height >= screen.height.saturating_sub(FRAME_OUTSET * 2);
    if covers_screen {
        return RectI32::new(
            region.x.max(screen.x),
            region.y.max(screen.y),
            region.width.min(screen.width).max(16),
            region.height.min(screen.height).max(16),
        );
    }
    let left = (region.x - FRAME_OUTSET).max(screen.x);
    let top = (region.y - FRAME_OUTSET).max(screen.y);
    let right = (region.right() + FRAME_OUTSET).min(screen.right());
    let bottom = (region.bottom() + FRAME_OUTSET).min(screen.bottom());
    RectI32::new(left, top, (right - left).max(16), (bottom - top).max(16))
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

fn control_buttons(total_w: f64) -> [HudBtn; 2] {
    let h = 28.0;
    let y = (f64::from(CONTROL_H) - h) * 0.5;
    let gap = 6.0;
    let pad_r = 8.0;
    let stop_w = 76.0;
    let cancel_w = 60.0;
    let stop_x = total_w - pad_r - stop_w;
    let cancel_x = stop_x - gap - cancel_w;

    [
        HudBtn {
            action: RecordHudAction::Cancel,
            x: cancel_x,
            y,
            w: cancel_w,
            h,
            primary: false,
        },
        HudBtn {
            action: RecordHudAction::Stop,
            x: stop_x,
            y,
            w: stop_w,
            h,
            primary: true,
        },
    ]
}

fn format_elapsed(secs: u64) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    format!("{mins:02}:{rem:02}")
}

fn draw_control_bar(st: &ControlBarState, bounds: NSRect) {
    let labels = hud_labels(st.locale);
    let radius: CGFloat = 8.0;
    let bg = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, radius, radius);
    ns_color(st.palette.surface).setFill();
    bg.fill();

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

    // Pulsing crimson REC dot.
    let dot_cy = bounds.size.height * 0.5;
    if st.snapshot.finalizing {
        let dot = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
            NSPoint::new(13.0, dot_cy - 4.0),
            NSSize::new(8.0, 8.0),
        ));
        ns_color(st.palette.accent).setFill();
        dot.fill();
    } else {
        let pulse_bright = st.snapshot.elapsed_secs.is_multiple_of(2);
        let halo_alpha = if pulse_bright { 0.24 } else { 0.10 };
        let core_alpha = if pulse_bright { 1.0 } else { 0.60 };
        let halo = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
            NSPoint::new(10.0, dot_cy - 7.0),
            NSSize::new(14.0, 14.0),
        ));
        ns_color_with_alpha(ColorRgba::rgba(0xEF, 0x44, 0x44, 0xFF), halo_alpha).setFill();
        halo.fill();
        let dot = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
            NSPoint::new(13.0, dot_cy - 4.0),
            NSSize::new(8.0, 8.0),
        ));
        ns_color_with_alpha(ColorRgba::rgba(0xEF, 0x44, 0x44, 0xFF), core_alpha).setFill();
        dot.fill();
    }

    let timer_str = format_elapsed(st.snapshot.elapsed_secs);
    let timer_font = NSFont::systemFontOfSize_weight(12.5, unsafe { NSFontWeightSemibold });
    let ink = ns_color(st.palette.ink);
    let timer_sz = measure_text(&timer_str, &timer_font, &ink);
    draw_text_at(
        &timer_str,
        30.0,
        (bounds.size.height - timer_sz.height) * 0.5,
        &timer_font,
        &ink,
    );

    let meta_str = if st.snapshot.finalizing {
        labels.record_saving.clone()
    } else {
        format!("{} \u{00B7} {} FPS", st.snapshot.format_label, st.snapshot.fps)
    };
    let meta_font = NSFont::systemFontOfSize_weight(11.5, unsafe { NSFontWeightMedium });
    let meta_color = if st.snapshot.finalizing {
        ns_color(st.palette.accent)
    } else {
        ns_color(st.palette.muted)
    };
    let meta_sz = measure_text(&meta_str, &meta_font, &meta_color);
    draw_text_at(
        &meta_str,
        88.0,
        (bounds.size.height - meta_sz.height) * 0.5,
        &meta_font,
        &meta_color,
    );

    if st.snapshot.finalizing {
        return;
    }

    let buttons = control_buttons(bounds.size.width);
    let btn_font = NSFont::systemFontOfSize_weight(11.5, unsafe { NSFontWeightSemibold });
    for btn in &buttons {
        let rect = NSRect::new(NSPoint::new(btn.x, btn.y), NSSize::new(btn.w, btn.h));
        let pill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 5.0, 5.0);
        let hovered = st.hovered == Some(btn.action);
        if btn.primary {
            let fill = if hovered {
                ColorRgba::rgba(0xDC, 0x26, 0x26, 0xFF)
            } else {
                ColorRgba::rgba(0xEF, 0x44, 0x44, 0xFF)
            };
            ns_color(fill).setFill();
            pill.fill();

            let sq = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                NSRect::new(
                    NSPoint::new(btn.x + 11.0, btn.y + (btn.h - 8.0) * 0.5),
                    NSSize::new(8.0, 8.0),
                ),
                1.6,
                1.6,
            );
            NSColor::whiteColor().setFill();
            sq.fill();

            let fg = NSColor::whiteColor();
            let sz = measure_text(&labels.record_stop, &btn_font, &fg);
            let label_area_x = btn.x + 23.0;
            let label_area_w = (btn.w - 28.0).max(12.0);
            draw_text_at(
                &labels.record_stop,
                label_area_x + (label_area_w - sz.width) * 0.5,
                btn.y + (btn.h - sz.height) * 0.5,
                &btn_font,
                &fg,
            );
        } else {
            let fg = if hovered {
                ns_color_with_alpha(st.palette.danger, 0.16).setFill();
                pill.fill();
                ns_color(st.palette.danger)
            } else {
                ns_color_with_alpha(st.palette.border, 0.72).setStroke();
                pill.setLineWidth(1.0);
                pill.stroke();
                ns_color(st.palette.ink)
            };
            let sz = measure_text(&labels.record_cancel, &btn_font, &fg);
            draw_text_at(
                &labels.record_cancel,
                btn.x + (btn.w - sz.width) * 0.5,
                btn.y + (btn.h - sz.height) * 0.5,
                &btn_font,
                &fg,
            );
        }
    }
}

fn measure_text(text: &str, font: &NSFont, color: &NSColor) -> NSSize {
    let ns_str = NSString::from_str(text);
    let font_key = unsafe { NSFontAttributeName };
    let color_key = unsafe { NSForegroundColorAttributeName };
    let font_obj: &objc2::runtime::AnyObject = font.as_ref();
    let color_obj: &objc2::runtime::AnyObject = color.as_ref();
    let attrs = NSDictionary::from_slices(&[font_key, color_key], &[font_obj, color_obj]);
    unsafe { ns_str.sizeWithAttributes(Some(&attrs)) }
}

fn draw_text_at(text: &str, x: f64, y: f64, font: &NSFont, color: &NSColor) {
    let ns_str = NSString::from_str(text);
    let font_key = unsafe { NSFontAttributeName };
    let color_key = unsafe { NSForegroundColorAttributeName };
    let font_obj: &objc2::runtime::AnyObject = font.as_ref();
    let color_obj: &objc2::runtime::AnyObject = color.as_ref();
    let attrs = NSDictionary::from_slices(&[font_key, color_key], &[font_obj, color_obj]);
    unsafe {
        ns_str.drawAtPoint_withAttributes(NSPoint::new(x, y), Some(&attrs));
    }
}

/// Verifies the macOS Record HUD floating panel preserves `NSStatusWindowLevel` above the Dock.
pub fn verify_record_hud_panel_invariants(mtm: MainThreadMarker) {
    use objc2_app_kit::NSApplication;

    let _app = NSApplication::sharedApplication(mtm);
    let panel = make_floating_panel(
        mtm,
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(64.0, 32.0)),
        false,
    );
    assert_eq!(
        panel.level(),
        NSStatusWindowLevel,
        "record HUD panel must stay at NSStatusWindowLevel above the Dock"
    );
    panel.close();
}
