//! Native macOS zero-WebView capture overlay (`PrtscOverlayPanel`).
//!
//! Uses a borderless `NSPanel` at `NSScreenSaverWindowLevel` with
//! `CanJoinAllSpaces | FullScreenAuxiliary`, a static frozen `CGImage` `CALayer`
//! backdrop, a custom drawing `NSView` for scrim/selection/annotations/loupe,
//! an `NSVisualEffectView` (`HUDWindow`) floating toolbar, and an inline native
//! `NSTextField` for CJK IME text input.

#![cfg(target_os = "macos")]

use std::cell::RefCell;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSColor, NSEvent, NSEventModifierFlags, NSFocusRingType,
    NSPanel, NSScreenSaverWindowLevel, NSTextField, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::CALayer;
use prtsc_canvas::doc::{AnnotationOp, ColorRgba};
use prtsc_canvas::loupe::MagnifierSampler;
use prtsc_canvas::render::render_annotated;
use prtsc_capture::CaptureSession;
use prtsc_core::geometry::{PointI32, RectI32};
use tracing::debug;

use crate::events::{CaptureCommitAction, NativeUiCallback, NativeUiEvent};
use crate::macos::rgba_buffer_to_cg_image;
use crate::state::{
    CaptureController, CapturePhase, ControllerOutcome, KeyCode, Modifiers, MouseButton,
    resize_handle_centers,
};
use crate::toolbar::{HudPalette, UiLocale, UiPlatform, UiTheme};

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "PrtscOverlayKeyPanel"]
    struct PrtscOverlayKeyPanel;

    impl PrtscOverlayKeyPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            true
        }
    }
);

struct OverlayViewIvars {
    state: RefCell<OverlayRuntimeState>,
    toolbar_view: Retained<NSVisualEffectView>,
    text_field: Retained<NSTextField>,
    backdrop_layer: Retained<CALayer>,
}

struct OverlayRuntimeState {
    controller: CaptureController,
    session: Option<CaptureSession>,
    palette: HudPalette,
    callback: Option<NativeUiCallback>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = OverlayViewIvars]
    #[name = "PrtscOverlayCanvasView"]
    struct PrtscOverlayCanvasView;

    impl PrtscOverlayCanvasView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            autoreleasepool(|_| {
                let state = self.ivars().state.borrow();
                draw_overlay_surface(&state, self.bounds());
            });
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                let pt = self.event_virtual_point(event);
                let outcome = {
                    let mut state = self.ivars().state.borrow_mut();
                    update_hovered_hex_color(&mut state, pt);
                    state.controller.on_mouse_move(pt)
                };
                self.apply_outcome(outcome);
            });
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                let pt = self.event_virtual_point(event);
                let mods = event_modifiers(event);
                let outcome = self
                    .ivars()
                    .state
                    .borrow_mut()
                    .controller
                    .on_mouse_down(pt, MouseButton::Left, mods);
                self.apply_outcome(outcome);
            });
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                let pt = self.event_virtual_point(event);
                let outcome = {
                    let mut state = self.ivars().state.borrow_mut();
                    update_hovered_hex_color(&mut state, pt);
                    state.controller.on_mouse_move(pt)
                };
                self.apply_outcome(outcome);
            });
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                let pt = self.event_virtual_point(event);
                let outcome = self
                    .ivars()
                    .state
                    .borrow_mut()
                    .controller
                    .on_mouse_up(pt, MouseButton::Left);
                self.apply_outcome(outcome);
            });
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                let pt = self.event_virtual_point(event);
                let mods = event_modifiers(event);
                let outcome = self
                    .ivars()
                    .state
                    .borrow_mut()
                    .controller
                    .on_mouse_down(pt, MouseButton::Right, mods);
                self.apply_outcome(outcome);
            });
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                if let Some(key) = translate_ns_key(event) {
                    let mods = event_modifiers(event);
                    let outcome = self
                        .ivars()
                        .state
                        .borrow_mut()
                        .controller
                        .on_key_down(key, mods);
                    self.apply_outcome(outcome);
                }
            });
        }
    }
);

impl PrtscOverlayCanvasView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        runtime: OverlayRuntimeState,
        backdrop_layer: Retained<CALayer>,
    ) -> Retained<Self> {
        let toolbar_view = NSVisualEffectView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0)),
        );
        toolbar_view.setMaterial(NSVisualEffectMaterial::HUDWindow);
        toolbar_view.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
        toolbar_view.setState(NSVisualEffectState::Active);
        toolbar_view.setWantsLayer(true);
        if let Some(layer) = toolbar_view.layer() {
            layer.setCornerRadius(CGFloat::from(runtime.palette.container_radius));
            layer.setMasksToBounds(true);
        }
        toolbar_view.setHidden(true);

        let text_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(220.0, 28.0)),
        );
        text_field.setEditable(true);
        text_field.setSelectable(true);
        text_field.setBezeled(false);
        text_field.setDrawsBackground(true);
        text_field.setFocusRingType(NSFocusRingType::None);
        text_field.setHidden(true);

        let this = mtm.alloc::<Self>().set_ivars(OverlayViewIvars {
            state: RefCell::new(runtime),
            toolbar_view: toolbar_view.clone(),
            text_field: text_field.clone(),
            backdrop_layer,
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.addSubview(&toolbar_view);
        view.addSubview(&text_field);
        view
    }

    fn event_virtual_point(&self, event: &NSEvent) -> PointI32 {
        let win_pt = event.locationInWindow();
        let local = self.convertPoint_fromView(win_pt, None);
        let vb = self.ivars().state.borrow().controller.virtual_bounds();
        PointI32::new(
            vb.x + local.x.round() as i32,
            vb.y + local.y.round() as i32,
        )
    }

    fn sync_toolbar_frame(&self) {
        let state = self.ivars().state.borrow();
        let vb = state.controller.virtual_bounds();
        if let Some(layout) = state.controller.toolbar_layout() {
            let rect = NSRect::new(
                NSPoint::new(f64::from(layout.main_bar.x - vb.x), f64::from(layout.main_bar.y - vb.y)),
                NSSize::new(f64::from(layout.main_bar.width), f64::from(layout.main_bar.height)),
            );
            self.ivars().toolbar_view.setFrame(rect);
            self.ivars().toolbar_view.setHidden(false);
        } else {
            self.ivars().toolbar_view.setHidden(true);
        }
    }

    fn apply_outcome(&self, outcome: ControllerOutcome) {
        match outcome {
            ControllerOutcome::None => {}
            ControllerOutcome::NeedsRedraw => {
                self.sync_toolbar_frame();
                self.setNeedsDisplay(true);
            }
            ControllerOutcome::BeginTextInput { anchor } => {
                let vb = self.ivars().state.borrow().controller.virtual_bounds();
                let rect = NSRect::new(
                    NSPoint::new(f64::from(anchor.x - vb.x), f64::from(anchor.y - vb.y)),
                    NSSize::new(240.0, 28.0),
                );
                let tf = &self.ivars().text_field;
                tf.setStringValue(&NSString::from_str(""));
                tf.setFrame(rect);
                tf.setHidden(false);
                if let Some(win) = self.window() {
                    let _ = win.makeFirstResponder(Some(tf));
                }
            }
            ControllerOutcome::CommitTextInput => {
                let tf = &self.ivars().text_field;
                let entered = tf.stringValue().to_string();
                tf.setHidden(true);
                if let Some(win) = self.window() {
                    let _ = win.makeFirstResponder(Some(self));
                }
                self.ivars()
                    .state
                    .borrow_mut()
                    .controller
                    .commit_text_edit(entered);
                self.setNeedsDisplay(true);
            }
            ControllerOutcome::CancelTextInput => {
                self.ivars().text_field.setHidden(true);
                if let Some(win) = self.window() {
                    let _ = win.makeFirstResponder(Some(self));
                }
                self.ivars()
                    .state
                    .borrow_mut()
                    .controller
                    .cancel_text_edit();
                self.setNeedsDisplay(true);
            }
            ControllerOutcome::CopyHexColor { hex, point } => {
                let cb = self.ivars().state.borrow().callback.clone();
                if let Some(callback) = cb {
                    callback(NativeUiEvent::CaptureHexColorCopied { hex, point });
                }
            }
            ControllerOutcome::Committed(action) => {
                self.emit_committed(action);
                self.release_buffers();
                if let Some(win) = self.window() {
                    win.orderOut(None);
                }
            }
            ControllerOutcome::Cancelled => {
                let cb = self.ivars().state.borrow().callback.clone();
                self.release_buffers();
                if let Some(win) = self.window() {
                    win.orderOut(None);
                }
                if let Some(callback) = cb {
                    callback(NativeUiEvent::CaptureCancelled);
                }
            }
        }
    }

    fn emit_committed(&self, action: CaptureCommitAction) {
        let state = self.ivars().state.borrow();
        let Some(callback) = &state.callback else {
            return;
        };
        let Some(region) = state.controller.selection() else {
            return;
        };
        match action {
            CaptureCommitAction::ScrollCapture => {
                callback(NativeUiEvent::ScrollCaptureRequested { region });
                return;
            }
            CaptureCommitAction::Record => {
                callback(NativeUiEvent::RecordRequested { region });
                return;
            }
            _ => {}
        }

        let Some(session) = state.session.as_ref() else {
            return;
        };
        let Ok(cropped) = session.crop_virtual_rect(&region) else {
            return;
        };
        let scale = session
            .primary_frame()
            .map_or(1.0_f32, |f| f.effective_scale_x() as f32);
        let baked = if state.controller.doc().is_empty() {
            cropped
        } else {
            render_annotated(&cropped, state.controller.doc(), scale).unwrap_or(cropped)
        };

        if matches!(action, CaptureCommitAction::Ocr) {
            callback(NativeUiEvent::OcrRequested {
                region,
                image: baked,
            });
        } else {
            callback(NativeUiEvent::CaptureCommitted {
                action,
                region,
                image: baked,
            });
        }
    }

    fn release_buffers(&self) {
        unsafe {
            self.ivars().backdrop_layer.setContents(None);
        }
        self.ivars().state.borrow_mut().session = None;
    }
}

/// Native macOS zero-WebView capture overlay panel handle.
pub struct PrtscOverlayPanel {
    panel: Retained<PrtscOverlayKeyPanel>,
    canvas_view: Retained<PrtscOverlayCanvasView>,
}

impl PrtscOverlayPanel {
    /// Creates and presents a full-screen frozen capture overlay panel on the main thread.
    pub fn open(
        mtm: MainThreadMarker,
        session: CaptureSession,
        window_snap: bool,
        element_snap: bool,
        theme: UiTheme,
        locale: UiLocale,
        callback: Option<NativeUiCallback>,
    ) -> Result<Self, String> {
        autoreleasepool(|_| {
            let bounds = session.virtual_bounds();
            if bounds.width <= 0 || bounds.height <= 0 {
                return Err("capture session has empty virtual bounds".to_string());
            }

            let content_rect = NSRect::new(
                NSPoint::new(f64::from(bounds.x), f64::from(bounds.y)),
                NSSize::new(f64::from(bounds.width), f64::from(bounds.height)),
            );

            let panel: Retained<PrtscOverlayKeyPanel> = unsafe {
                msg_send![
                    mtm.alloc::<PrtscOverlayKeyPanel>(),
                    initWithContentRect: content_rect,
                    styleMask: NSWindowStyleMask::Borderless,
                    backing: NSBackingStoreType::Buffered,
                    defer: false
                ]
            };

            panel.setLevel(NSScreenSaverWindowLevel);
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            panel.setOpaque(false);
            panel.setHasShadow(false);
            panel.setBackgroundColor(Some(&NSColor::clearColor()));
            panel.setAcceptsMouseMovedEvents(true);
            panel.setHidesOnDeactivate(false);

            // Build static frozen CGImage CALayer backdrop so redraws never re-upload 4K buffers.
            let backdrop_layer = CALayer::new();
            backdrop_layer.setFrame(CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(f64::from(bounds.width), f64::from(bounds.height)),
            ));
            if let Some(frame) = session.primary_frame() {
                backdrop_layer.setContentsScale(frame.effective_scale_x());
                if let Some(cg_img) = rgba_buffer_to_cg_image(&frame.buffer) {
                    let obj: &AnyObject =
                        unsafe { &*(objc2_core_foundation::CFRetained::as_ptr(&cg_img).as_ptr().cast::<AnyObject>()) };
                    unsafe {
                        backdrop_layer.setContents(Some(obj));
                    }
                }
            }

            let mut controller = CaptureController::new(bounds);
            let candidates = session.snap_candidates().to_vec();
            controller.begin_session(bounds, candidates, window_snap, element_snap, locale);

            let runtime = OverlayRuntimeState {
                controller,
                session: Some(session),
                palette: HudPalette::for_platform(UiPlatform::MacOs, theme),
                callback,
            };

            let view_rect = NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(f64::from(bounds.width), f64::from(bounds.height)),
            );
            let root_view = NSView::initWithFrame(mtm.alloc(), view_rect);
            root_view.setWantsLayer(true);
            if let Some(root_layer) = root_view.layer() {
                root_layer.addSublayer(&backdrop_layer);
            }

            let canvas_view =
                PrtscOverlayCanvasView::new(mtm, view_rect, runtime, backdrop_layer);
            root_view.addSubview(&canvas_view);

            panel.setContentView(Some(&root_view));
            let _ = panel.makeFirstResponder(Some(&canvas_view));
            panel.makeKeyAndOrderFront(None);
            panel.orderFrontRegardless();

            debug!(?bounds, "opened macOS PrtscOverlayPanel");
            Ok(Self { panel, canvas_view })
        })
    }

    /// Returns the OS window number for ScreenCaptureKit exclusion filtering.
    pub fn window_number(&self) -> u32 {
        self.panel.windowNumber().max(0) as u32
    }

    /// Closes the overlay panel and immediately releases the frozen capture buffers.
    pub fn close(&self) {
        autoreleasepool(|_| {
            self.canvas_view.release_buffers();
            self.panel.orderOut(None);
            self.panel.close();
        });
    }
}

impl Drop for PrtscOverlayPanel {
    fn drop(&mut self) {
        self.close();
    }
}

fn ns_color(c: ColorRgba) -> Retained<NSColor> {
    NSColor::colorWithRed_green_blue_alpha(
        f64::from(c.r) / 255.0,
        f64::from(c.g) / 255.0,
        f64::from(c.b) / 255.0,
        f64::from(c.a) / 255.0,
    )
}

fn draw_overlay_surface(state: &OverlayRuntimeState, view_bounds: NSRect) {
    let vb = state.controller.virtual_bounds();
    let scrim = ns_color(state.palette.scrim);
    let active_rect = state
        .controller
        .selection()
        .or_else(|| state.controller.hover_snap().map(|s| s.bounds));

    scrim.setFill();
    if let Some(sel) = active_rect {
        let sx = f64::from(sel.x - vb.x);
        let sy = f64::from(sel.y - vb.y);
        let sw = f64::from(sel.width);
        let sh = f64::from(sel.height);
        let vw = view_bounds.size.width;
        let vh = view_bounds.size.height;

        // Top, bottom, left, right dimmed scrim strips leaving selection crystal-clear.
        NSBezierPath::fillRect(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(vw, sy.max(0.0))));
        NSBezierPath::fillRect(NSRect::new(
            NSPoint::new(0.0, sy + sh),
            NSSize::new(vw, (vh - sy - sh).max(0.0)),
        ));
        NSBezierPath::fillRect(NSRect::new(
            NSPoint::new(0.0, sy),
            NSSize::new(sx.max(0.0), sh.max(0.0)),
        ));
        NSBezierPath::fillRect(NSRect::new(
            NSPoint::new(sx + sw, sy),
            NSSize::new((vw - sx - sw).max(0.0), sh.max(0.0)),
        ));

        // Selection accent border.
        ns_color(state.palette.selection_border).setStroke();
        let border = NSBezierPath::bezierPathWithRect(NSRect::new(
            NSPoint::new(sx, sy),
            NSSize::new(sw, sh),
        ));
        border.setLineWidth(2.0);
        border.stroke();

        // 8 resize handles in Annotating phase.
        if *state.controller.phase() == CapturePhase::Annotating {
            for (_, center) in resize_handle_centers(sel) {
                let hx = f64::from(center.x - vb.x) - 4.0;
                let hy = f64::from(center.y - vb.y) - 4.0;
                let r = NSRect::new(NSPoint::new(hx, hy), NSSize::new(8.0, 8.0));
                NSColor::whiteColor().setFill();
                NSBezierPath::fillRect(r);
                ns_color(state.palette.selection_border).setStroke();
                NSBezierPath::strokeRect(r);
            }

            // Draw live non-destructive vector ops inside selection.
            for op in state.controller.doc().ops() {
                draw_vector_op_preview(op, sx, sy);
            }
        }
    } else {
        NSBezierPath::fillRect(view_bounds);
    }

    // Draw magnifier loupe box during HoverSnap and DragSelecting.
    if matches!(
        state.controller.phase(),
        CapturePhase::HoverSnap | CapturePhase::DragSelecting
    ) {
        draw_loupe_preview(state, vb, view_bounds);
    }
}

fn draw_vector_op_preview(op: &AnnotationOp, ox: f64, oy: f64) {
    match op {
        AnnotationOp::Rect { bounds, style, .. } => {
            ns_color(style.color).setStroke();
            let p = NSBezierPath::bezierPathWithRect(NSRect::new(
                NSPoint::new(ox + f64::from(bounds.x), oy + f64::from(bounds.y)),
                NSSize::new(f64::from(bounds.width), f64::from(bounds.height)),
            ));
            p.setLineWidth(f64::from(style.stroke_width));
            p.stroke();
        }
        AnnotationOp::Ellipse { bounds, style, .. } => {
            ns_color(style.color).setStroke();
            let p = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(ox + f64::from(bounds.x), oy + f64::from(bounds.y)),
                NSSize::new(f64::from(bounds.width), f64::from(bounds.height)),
            ));
            p.setLineWidth(f64::from(style.stroke_width));
            p.stroke();
        }
        AnnotationOp::Line { start, end, style, .. }
        | AnnotationOp::Arrow { start, end, style, .. } => {
            ns_color(style.color).setStroke();
            let p = NSBezierPath::bezierPath();
            p.setLineWidth(f64::from(style.stroke_width));
            p.moveToPoint(NSPoint::new(ox + f64::from(start.x), oy + f64::from(start.y)));
            p.lineToPoint(NSPoint::new(ox + f64::from(end.x), oy + f64::from(end.y)));
            p.stroke();
        }
        AnnotationOp::Freehand { points, style, .. }
        | AnnotationOp::Highlighter { points, style, .. } => {
            if points.len() >= 2 {
                ns_color(style.color).setStroke();
                let p = NSBezierPath::bezierPath();
                p.setLineWidth(f64::from(style.stroke_width));
                p.moveToPoint(NSPoint::new(
                    ox + f64::from(points[0].x),
                    oy + f64::from(points[0].y),
                ));
                for pt in &points[1..] {
                    p.lineToPoint(NSPoint::new(ox + f64::from(pt.x), oy + f64::from(pt.y)));
                }
                p.stroke();
            }
        }
        AnnotationOp::StepBadge {
            center,
            radius,
            style,
            ..
        } => {
            ns_color(style.color).setFill();
            let r = f64::from(*radius);
            let p = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(ox + f64::from(center.x) - r, oy + f64::from(center.y) - r),
                NSSize::new(r * 2.0, r * 2.0),
            ));
            p.fill();
        }
        AnnotationOp::Mosaic { bounds, .. } | AnnotationOp::Blur { bounds, .. } => {
            ns_color(ColorRgba::rgba(255, 255, 255, 160)).setStroke();
            NSBezierPath::strokeRect(NSRect::new(
                NSPoint::new(ox + f64::from(bounds.x), oy + f64::from(bounds.y)),
                NSSize::new(f64::from(bounds.width), f64::from(bounds.height)),
            ));
        }
        AnnotationOp::Text { .. } => {}
    }
}

fn draw_loupe_preview(state: &OverlayRuntimeState, vb: RectI32, view_bounds: NSRect) {
    let Some(frame) = state.session.as_ref().and_then(CaptureSession::primary_frame) else {
        return;
    };
    let cursor = state.controller.cursor_pos();
    let px_x = ((f64::from(cursor.x - frame.display.bounds.x) * frame.effective_scale_x()).round()
        as i32)
        .max(0);
    let px_y = ((f64::from(cursor.y - frame.display.bounds.y) * frame.effective_scale_y()).round()
        as i32)
        .max(0);
    let sample = MagnifierSampler::sample(&frame.buffer, PointI32::new(px_x, px_y), 11);

    let cell = 10.0;
    let loupe_size = cell * (sample.grid_size as f64);
    let mut lx = f64::from(cursor.x - vb.x) + 18.0;
    let mut ly = f64::from(cursor.y - vb.y) + 18.0;
    if lx + loupe_size > view_bounds.size.width - 8.0 {
        lx = f64::from(cursor.x - vb.x) - loupe_size - 18.0;
    }
    if ly + loupe_size > view_bounds.size.height - 8.0 {
        ly = f64::from(cursor.y - vb.y) - loupe_size - 18.0;
    }

    for row in 0..sample.grid_size {
        for col in 0..sample.grid_size {
            if let Some(color) = sample.pixel_at(col, row) {
                ns_color(color).setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(lx + (col as f64) * cell, ly + (row as f64) * cell),
                    NSSize::new(cell, cell),
                ));
            }
        }
    }

    // Center pixel crosshair + outer loupe frame.
    let mid = (sample.grid_size / 2) as f64;
    ns_color(state.palette.accent).setStroke();
    NSBezierPath::strokeRect(NSRect::new(
        NSPoint::new(lx + mid * cell, ly + mid * cell),
        NSSize::new(cell, cell),
    ));
    let _cg_border = CGColor::new_srgb(1.0, 1.0, 1.0, 0.85);
    NSColor::whiteColor().setStroke();
    NSBezierPath::strokeRect(NSRect::new(
        NSPoint::new(lx, ly),
        NSSize::new(loupe_size, loupe_size),
    ));
}

fn update_hovered_hex_color(state: &mut OverlayRuntimeState, pt: PointI32) {
    let Some(frame) = state.session.as_ref().and_then(CaptureSession::primary_frame) else {
        return;
    };
    let px_x = ((f64::from(pt.x - frame.display.bounds.x) * frame.effective_scale_x()).round()
        as i32)
        .max(0);
    let px_y = ((f64::from(pt.y - frame.display.bounds.y) * frame.effective_scale_y()).round()
        as i32)
        .max(0);
    if let Some([r, g, b, _]) = frame.buffer.get_pixel(px_x as u32, px_y as u32) {
        state
            .controller
            .set_hovered_hex_color(format!("#{r:02X}{g:02X}{b:02X}"));
    }
}

fn event_modifiers(event: &NSEvent) -> Modifiers {
    let flags = event.modifierFlags();
    Modifiers {
        shift: flags.contains(NSEventModifierFlags::Shift),
        cmd_or_ctrl: flags.contains(NSEventModifierFlags::Command)
            || flags.contains(NSEventModifierFlags::Control),
        alt: flags.contains(NSEventModifierFlags::Option),
    }
}

fn translate_ns_key(event: &NSEvent) -> Option<KeyCode> {
    match event.keyCode() {
        53 => return Some(KeyCode::Escape),
        36 | 76 => return Some(KeyCode::Enter),
        51 => return Some(KeyCode::Backspace),
        117 => return Some(KeyCode::Delete),
        126 => return Some(KeyCode::ArrowUp),
        125 => return Some(KeyCode::ArrowDown),
        123 => return Some(KeyCode::ArrowLeft),
        124 => return Some(KeyCode::ArrowRight),
        _ => {}
    }
    let chars = event.charactersIgnoringModifiers()?.to_string();
    chars.chars().next().map(KeyCode::Char)
}
