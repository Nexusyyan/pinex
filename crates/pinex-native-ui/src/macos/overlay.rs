//! Native macOS zero-WebView PixPin-grade capture overlay (`PinexOverlayPanel`).
//!
//! Uses a borderless `NSPanel` at `NSScreenSaverWindowLevel` with
//! `CanJoinAllSpaces | FullScreenAuxiliary`, per-display static Retina `CGImage`
//! `CALayer` backdrops, a custom drawing `NSView` for scrim/selection/annotations/loupe,
//! passthrough `NSVisualEffectView` (`HUDWindow`) containers with crisp vector chrome
//! for both the floating main toolbar and secondary style bar, and an inline native
//! `NSTextField` with `NSTextFieldDelegate` for CJK IME text annotation input.

#![cfg(target_os = "macos")]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSControl, NSControlTextEditingDelegate, NSCursor, NSEvent,
    NSEventModifierFlags, NSFocusRingType, NSFont, NSPanel, NSScreen, NSScreenSaverWindowLevel,
    NSTextField, NSTextFieldDelegate, NSTextView, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{
    MainThreadMarker, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSTimer,
};
use objc2_quartz_core::{CALayer, kCAFilterLinear, kCAFilterNearest, kCAGravityResize};
use pinex_canvas::doc::AnnotationTool;
use pinex_canvas::render::render_annotated;
use pinex_capture::{CaptureSession, VisualSnapIndex};
use pinex_core::geometry::{PointI32, RectI32};
use tracing::debug;

use crate::events::{CaptureCommitAction, NativeUiCallback, NativeUiEvent};
use crate::macos::overlay_hud::{
    OverlayRuntimeState, draw_overlay_surface, draw_stylebar_chrome, draw_toolbar_chrome,
    ns_color,
};
use crate::macos::{
    cg_rect_to_appkit_rect, primary_display_height, rgba_buffer_to_cg_image, visible_work_areas,
};
use crate::pin_manager::PinId;
use crate::state::{
    CaptureController, CapturePhase, ControllerOutcome, KeyCode, Modifiers, MouseButton,
    OverlayPickMode, hit_test_resize_handle,
};
use crate::toolbar::{HudPalette, UiLocale, UiPlatform, UiTheme};

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "PinexOverlayKeyPanel"]
    struct PinexOverlayKeyPanel;

    impl PinexOverlayKeyPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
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

// Vibrant HUD backdrop container that forwards all pointer hit-testing to `PinexOverlayCanvasView`.
define_class!(
    #[unsafe(super(NSVisualEffectView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PinexPassthroughEffectView"]
    struct PinexPassthroughEffectView;

    impl PinexPassthroughEffectView {
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

impl PinexPassthroughEffectView {
    fn new(mtm: MainThreadMarker, radius: CGFloat) -> Retained<Self> {
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
        let view: Retained<Self> =
            unsafe { msg_send![mtm.alloc::<Self>(), initWithFrame: frame] };
        view.setMaterial(NSVisualEffectMaterial::HUDWindow);
        view.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
        view.setState(NSVisualEffectState::Active);
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.setCornerRadius(radius);
            layer.setMasksToBounds(true);
        }
        view.setHidden(true);
        view
    }
}

struct HudChromeIvars {
    state: Rc<RefCell<OverlayRuntimeState>>,
}

// Crisp vector toolbar chrome rendered on top of the main vibrant HUD container.
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HudChromeIvars]
    #[name = "PinexToolbarChromeView"]
    struct PinexToolbarChromeView;

    impl PinexToolbarChromeView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            autoreleasepool(|_| {
                let state = self.ivars().state.borrow();
                draw_toolbar_chrome(&state, self.bounds());
            });
        }
    }
);

impl PinexToolbarChromeView {
    fn new(mtm: MainThreadMarker, state: Rc<RefCell<OverlayRuntimeState>>) -> Retained<Self> {
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
        let this = mtm.alloc::<Self>().set_ivars(HudChromeIvars { state });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view
    }
}

// Crisp vector secondary style-bar chrome rendered on top of the style HUD container.
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HudChromeIvars]
    #[name = "PinexStyleBarChromeView"]
    struct PinexStyleBarChromeView;

    impl PinexStyleBarChromeView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            autoreleasepool(|_| {
                let state = self.ivars().state.borrow();
                draw_stylebar_chrome(&state, self.bounds());
            });
        }
    }
);

impl PinexStyleBarChromeView {
    fn new(mtm: MainThreadMarker, state: Rc<RefCell<OverlayRuntimeState>>) -> Retained<Self> {
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
        let this = mtm.alloc::<Self>().set_ivars(HudChromeIvars { state });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view
    }
}

struct AxQueryReq {
    generation: u64,
    owner_pid: i32,
    pt: PointI32,
    bounds: RectI32,
    app_name: String,
    z_order: i32,
}

struct AxQueryResp {
    generation: u64,
    owner_pid: i32,
    elements: Vec<pinex_capture::SnapCandidate>,
}

struct AxMailbox {
    pending: Option<AxQueryReq>,
    latest_result: Option<AxQueryResp>,
    shutdown: bool,
}

/// Non-blocking 1-slot latest-wins background Accessibility hit-test worker.
/// Ensures AppKit main-thread `mouseMoved:` and 120Hz morph animations never block on AX IPC.
struct AsyncAxWorker {
    shared: Arc<(Mutex<AxMailbox>, Condvar)>,
}

impl AsyncAxWorker {
    fn spawn(prewarm_pids: Vec<i32>) -> Self {
        let shared = Arc::new((
            Mutex::new(AxMailbox {
                pending: None,
                latest_result: None,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let worker_shared = Arc::clone(&shared);
        let _ = thread::Builder::new()
            .name("pinex-ax-snap".to_string())
            .spawn(move || {
                // Prewarm Chromium/Electron AX trees off the main thread immediately on open.
                for pid in prewarm_pids.into_iter().take(2) {
                    pinex_capture::macos::prewarm_ax_pid(pid);
                }
                let (lock, cvar) = &*worker_shared;
                loop {
                    let req = {
                        let Ok(mut guard) = lock.lock() else {
                            break;
                        };
                        while !guard.shutdown && guard.pending.is_none() {
                            guard = match cvar.wait(guard) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        if guard.shutdown {
                            break;
                        }
                        guard.pending.take()
                    };
                    let Some(req) = req else {
                        continue;
                    };
                    let rects = pinex_capture::macos::hit_test_ax_hierarchy(
                        req.owner_pid,
                        req.pt,
                        req.bounds,
                    );
                    let elements = rects
                        .into_iter()
                        .map(|(bounds, title)| pinex_capture::SnapCandidate {
                            bounds,
                            title,
                            app_name: req.app_name.clone(),
                            z_order: req.z_order,
                            is_element: true,
                            owner_pid: req.owner_pid,
                            window_handle: 0,
                        })
                        .collect();
                    if let Ok(mut guard) = lock.lock() {
                        if guard.shutdown {
                            break;
                        }
                        guard.latest_result = Some(AxQueryResp {
                            generation: req.generation,
                            owner_pid: req.owner_pid,
                            elements,
                        });
                    }
                }
            });
        Self { shared }
    }

    fn submit(&self, req: AxQueryReq) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut guard) = lock.lock()
            && !guard.shutdown
        {
            guard.pending = Some(req);
            cvar.notify_one();
        }
    }

    fn take_latest(&self) -> Option<AxQueryResp> {
        let (lock, _) = &*self.shared;
        lock.lock().ok().and_then(|mut g| g.latest_result.take())
    }

    fn shutdown(&self) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut guard) = lock.lock() {
            guard.shutdown = true;
            guard.pending = None;
            guard.latest_result = None;
            cvar.notify_all();
        }
    }
}

struct OverlayViewIvars {
    state: Rc<RefCell<OverlayRuntimeState>>,
    toolbar_backdrop: Retained<PinexPassthroughEffectView>,
    toolbar_chrome: Retained<PinexToolbarChromeView>,
    stylebar_backdrop: Retained<PinexPassthroughEffectView>,
    stylebar_chrome: Retained<PinexStyleBarChromeView>,
    text_field: Retained<NSTextField>,
    backdrop_layers: Vec<Retained<CALayer>>,
    anim_timer: RefCell<Option<Retained<NSTimer>>>,
    ax_worker: RefCell<Option<AsyncAxWorker>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = OverlayViewIvars]
    #[name = "PinexOverlayCanvasView"]
    struct PinexOverlayCanvasView;

    unsafe impl NSObjectProtocol for PinexOverlayCanvasView {}

    unsafe impl NSControlTextEditingDelegate for PinexOverlayCanvasView {
        #[unsafe(method(control:textView:doCommandBySelector:))]
        unsafe fn control_text_view_do_command_by_selector(
            &self,
            _control: &NSControl,
            _text_view: &NSTextView,
            command_selector: Sel,
        ) -> bool {
            if command_selector == sel!(insertNewline:) {
                self.apply_outcome(ControllerOutcome::CommitTextInput);
                true
            } else if command_selector == sel!(cancelOperation:) {
                self.apply_outcome(ControllerOutcome::CancelTextInput);
                true
            } else {
                false
            }
        }
    }

    unsafe impl NSTextFieldDelegate for PinexOverlayCanvasView {}

    impl PinexOverlayCanvasView {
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

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            false
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            autoreleasepool(|_| {
                let state = self.ivars().state.borrow();
                draw_overlay_surface(&state, self.bounds());
            });
        }

        #[unsafe(method(onSnapAnimTick:))]
        fn on_snap_anim_tick(&self, _timer: &NSTimer) {
            autoreleasepool(|_| {
                let mut should_stop = false;
                let mut needs_redraw = false;
                {
                    let mut state = self.ivars().state.borrow_mut();

                    // Drain any completed non-blocking background AX result and fuse with visual snap.
                    let ax_resp = self
                        .ivars()
                        .ax_worker
                        .borrow()
                        .as_ref()
                        .and_then(AsyncAxWorker::take_latest);
                    if let Some(resp) = ax_resp {
                        state.applied_ax_gen = state.applied_ax_gen.max(resp.generation);
                        if *state.controller.phase() == CapturePhase::HoverSnap
                            && resp.owner_pid == state.last_ax_owner_pid
                        {
                            state.last_ax_elements = resp.elements;
                            let pt = state.controller.cursor_pos();
                            if fuse_and_apply_dynamic_elements(&mut state, pt) {
                                needs_redraw = true;
                            }
                        }
                    }

                    let ax_in_flight = state.applied_ax_gen < state.submitted_ax_gen;

                    if *state.controller.phase() != CapturePhase::HoverSnap {
                        state.animated_snap_rect = None;
                        state.last_anim_tick = None;
                        should_stop = true;
                    } else if let Some(snap) = state.controller.hover_snap().cloned() {
                        let target = [
                            f64::from(snap.bounds.x),
                            f64::from(snap.bounds.y),
                            f64::from(snap.bounds.width),
                            f64::from(snap.bounds.height),
                        ];
                        let now = std::time::Instant::now();
                        let dt = state
                            .last_anim_tick
                            .map(|prev| now.duration_since(prev).as_secs_f64().clamp(0.001, 0.05))
                            .unwrap_or(0.008);
                        state.last_anim_tick = Some(now);
                        let alpha = 1.0 - (-dt * 32.0).exp();
                        let cur = state.animated_snap_rect.unwrap_or(target);
                        let next = [
                            cur[0] + (target[0] - cur[0]) * alpha,
                            cur[1] + (target[1] - cur[1]) * alpha,
                            cur[2] + (target[2] - cur[2]) * alpha,
                            cur[3] + (target[3] - cur[3]) * alpha,
                        ];
                        let max_diff = (next[0] - target[0])
                            .abs()
                            .max((next[1] - target[1]).abs())
                            .max((next[2] - target[2]).abs())
                            .max((next[3] - target[3]).abs());
                        if max_diff < 0.6 {
                            if state.animated_snap_rect != Some(target) {
                                state.animated_snap_rect = Some(target);
                                needs_redraw = true;
                            }
                            state.last_anim_tick = None;
                            if !ax_in_flight {
                                should_stop = true;
                            }
                        } else {
                            state.animated_snap_rect = Some(next);
                            needs_redraw = true;
                        }
                    } else {
                        state.animated_snap_rect = None;
                        state.last_anim_tick = None;
                        if !ax_in_flight {
                            should_stop = true;
                        }
                    }
                }
                if should_stop {
                    self.stop_snap_anim_timer();
                }
                if needs_redraw {
                    self.setNeedsDisplay(true);
                }
            });
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                let pt = self.event_virtual_point(event);
                let (mut outcome, hover_changed, ax_req) = {
                    let mut state = self.ivars().state.borrow_mut();
                    if matches!(
                        state.controller.phase(),
                        CapturePhase::HoverSnap | CapturePhase::DragSelecting
                    ) {
                        update_hovered_hex_color(&mut state, pt);
                    }
                    let outcome = state.controller.on_mouse_move(pt);
                    let (snap_updated, ax_req) =
                        if *state.controller.phase() == CapturePhase::HoverSnap {
                            refresh_visual_and_queue_ax(&mut state, pt)
                        } else {
                            (false, None)
                        };
                    let hover_changed = update_toolbar_hover(&mut state, pt);
                    let merged = if snap_updated && matches!(outcome, ControllerOutcome::None) {
                        ControllerOutcome::NeedsRedraw
                    } else {
                        outcome
                    };
                    (merged, hover_changed, ax_req)
                };
                if let Some(req) = ax_req
                    && let Some(worker) = self.ivars().ax_worker.borrow().as_ref()
                {
                    worker.submit(req);
                }
                if hover_changed && matches!(outcome, ControllerOutcome::None) {
                    outcome = ControllerOutcome::NeedsRedraw;
                }
                self.update_cursor_for_point(pt);
                if hover_changed {
                    self.ivars().toolbar_chrome.setNeedsDisplay(true);
                    self.ivars().stylebar_chrome.setNeedsDisplay(true);
                }
                self.apply_outcome(outcome);
            });
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                let delta = event.scrollingDeltaY();
                if delta.abs() < 0.25 {
                    return;
                }
                let step = if delta > 0.0 { -1 } else { 1 };
                let outcome = self
                    .ivars()
                    .state
                    .borrow_mut()
                    .controller
                    .cycle_snap_level(step);
                self.apply_outcome(outcome);
            });
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                {
                    let state = self.ivars().state.borrow();
                    if state.pending_left_up_outcome.is_some()
                        || state.pending_right_up_outcome.is_some()
                    {
                        return;
                    }
                }
                let pt = self.event_virtual_point(event);
                let mods = event_modifiers(event);

                // Double-click inside selection in Select mode immediately copies (PixPin UX).
                // Defer hiding/committing until mouseUp so the release event cannot leak through
                // to the underlying application.
                if event.clickCount() == 2 && self.should_double_click_copy(pt) {
                    let deferred = {
                        let mut state = self.ivars().state.borrow_mut();
                        let outcome = state
                            .controller
                            .on_key_down(KeyCode::Enter, Modifiers::default());
                        if outcome.closes_overlay() {
                            state.pending_left_up_outcome = Some(outcome);
                            None
                        } else {
                            Some(outcome)
                        }
                    };
                    if let Some(outcome) = deferred {
                        self.apply_outcome(outcome);
                    }
                    return;
                }

                let immediate = {
                    let mut state = self.ivars().state.borrow_mut();
                    let outcome = state.controller.on_mouse_down(pt, MouseButton::Left, mods);
                    let _ = update_toolbar_hover(&mut state, pt);
                    if outcome.closes_overlay() {
                        state.pending_left_up_outcome = Some(outcome);
                        None
                    } else {
                        Some(outcome)
                    }
                };
                if let Some(outcome) = immediate {
                    self.apply_outcome(outcome);
                }
            });
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                {
                    let state = self.ivars().state.borrow();
                    if state.pending_left_up_outcome.is_some()
                        || state.pending_right_up_outcome.is_some()
                    {
                        return;
                    }
                }
                let pt = self.event_virtual_point(event);
                let outcome = {
                    let mut state = self.ivars().state.borrow_mut();
                    if matches!(
                        state.controller.phase(),
                        CapturePhase::HoverSnap | CapturePhase::DragSelecting
                    ) {
                        update_hovered_hex_color(&mut state, pt);
                    }
                    state.controller.on_mouse_move(pt)
                };
                self.apply_outcome(outcome);
            });
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                let pending = self
                    .ivars()
                    .state
                    .borrow_mut()
                    .pending_left_up_outcome
                    .take();
                if let Some(outcome) = pending {
                    self.apply_outcome(outcome);
                    return;
                }
                let pt = self.event_virtual_point(event);
                let outcome = {
                    let mut state = self.ivars().state.borrow_mut();
                    let outcome = state.controller.on_mouse_up(pt, MouseButton::Left);
                    let _ = update_toolbar_hover(&mut state, pt);
                    outcome
                };
                self.update_cursor_for_point(pt);
                self.apply_outcome(outcome);
            });
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                {
                    let state = self.ivars().state.borrow();
                    if state.pending_left_up_outcome.is_some()
                        || state.pending_right_up_outcome.is_some()
                    {
                        return;
                    }
                }
                let pt = self.event_virtual_point(event);
                let mods = event_modifiers(event);
                let immediate = {
                    let mut state = self.ivars().state.borrow_mut();
                    state.hovered_action = None;
                    state.hovered_style_index = None;
                    let outcome = state.controller.on_mouse_down(pt, MouseButton::Right, mods);
                    if outcome.closes_overlay() {
                        state.pending_right_up_outcome = Some(outcome);
                        None
                    } else {
                        Some(outcome)
                    }
                };
                if let Some(outcome) = immediate {
                    self.update_cursor_for_point(pt);
                    self.apply_outcome(outcome);
                }
            });
        }

        #[unsafe(method(rightMouseDragged:))]
        fn right_mouse_dragged(&self, _event: &NSEvent) {}

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, _event: &NSEvent) {
            autoreleasepool(|_| {
                let pending = self
                    .ivars()
                    .state
                    .borrow_mut()
                    .pending_right_up_outcome
                    .take();
                if let Some(outcome) = pending {
                    self.apply_outcome(outcome);
                }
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

        #[unsafe(method(flagsChanged:))]
        fn flags_changed(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                let alt_held = event.modifierFlags().contains(NSEventModifierFlags::Option);
                let outcome = self
                    .ivars()
                    .state
                    .borrow_mut()
                    .controller
                    .set_window_only_snap(alt_held);
                self.apply_outcome(outcome);
            });
        }
    }
);

impl PinexOverlayCanvasView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        runtime: OverlayRuntimeState,
        backdrop_layers: Vec<Retained<CALayer>>,
        ax_worker: Option<AsyncAxWorker>,
    ) -> Retained<Self> {
        let radius = CGFloat::from(runtime.palette.container_radius.min(8));
        let shared_state = Rc::new(RefCell::new(runtime));

        let toolbar_backdrop = PinexPassthroughEffectView::new(mtm, radius);
        let toolbar_chrome = PinexToolbarChromeView::new(mtm, Rc::clone(&shared_state));
        toolbar_backdrop.addSubview(&toolbar_chrome);

        let stylebar_backdrop = PinexPassthroughEffectView::new(mtm, radius);
        let stylebar_chrome = PinexStyleBarChromeView::new(mtm, Rc::clone(&shared_state));
        stylebar_backdrop.addSubview(&stylebar_chrome);

        let text_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(240.0, 30.0)),
        );
        text_field.setEditable(true);
        text_field.setSelectable(true);
        text_field.setBezeled(false);
        text_field.setDrawsBackground(true);
        text_field.setBackgroundColor(Some(&NSColor::colorWithRed_green_blue_alpha(
            0.08, 0.09, 0.11, 0.78,
        )));
        text_field.setFocusRingType(NSFocusRingType::None);
        text_field.setWantsLayer(true);
        if let Some(layer) = text_field.layer() {
            layer.setCornerRadius(4.0);
            layer.setMasksToBounds(true);
        }
        text_field.setHidden(true);

        let this = mtm.alloc::<Self>().set_ivars(OverlayViewIvars {
            state: shared_state,
            toolbar_backdrop: toolbar_backdrop.clone(),
            toolbar_chrome,
            stylebar_backdrop: stylebar_backdrop.clone(),
            stylebar_chrome,
            text_field: text_field.clone(),
            backdrop_layers,
            anim_timer: RefCell::new(None),
            ax_worker: RefCell::new(ax_worker),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);

        // Install a full-view tracking area so mouseMoved fires reliably across the entire overlay.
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

        let delegate_proto: &ProtocolObject<dyn NSTextFieldDelegate> =
            ProtocolObject::from_ref(&*view);
        unsafe {
            text_field.setDelegate(Some(delegate_proto));
        }

        view.addSubview(&toolbar_backdrop);
        view.addSubview(&stylebar_backdrop);
        view.addSubview(&text_field);
        view
    }

    fn sync_backing_scales(&self, scale: f64) {
        for layer in [
            self.layer(),
            self.ivars().toolbar_backdrop.layer(),
            self.ivars().toolbar_chrome.layer(),
            self.ivars().stylebar_backdrop.layer(),
            self.ivars().stylebar_chrome.layer(),
        ]
        .into_iter()
        .flatten()
        {
            layer.setContentsScale(scale);
        }
    }

    fn should_double_click_copy(&self, pt: PointI32) -> bool {
        let state = self.ivars().state.borrow();
        if *state.controller.phase() != CapturePhase::Annotating
            || state.controller.active_tool() != AnnotationTool::Select
        {
            return false;
        }
        if state
            .controller
            .toolbar_layout()
            .is_some_and(|l| l.contains_point(pt))
        {
            return false;
        }
        let Some(sel) = state.controller.selection() else {
            return false;
        };
        if state.controller.pin_edit_id().is_none() && hit_test_resize_handle(sel, pt).is_some() {
            return false;
        }
        pt.x >= sel.x && pt.y >= sel.y && pt.x < sel.right() && pt.y < sel.bottom()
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

    fn update_cursor_for_point(&self, pt: PointI32) {
        let state = self.ivars().state.borrow();
        match state.controller.phase() {
            CapturePhase::HoverSnap | CapturePhase::DragSelecting => {
                NSCursor::crosshairCursor().set();
            }
            CapturePhase::Annotating => {
                if let Some(layout) = state.controller.toolbar_layout()
                    && layout.contains_point(pt)
                {
                    if layout.hit_test(pt).is_some() || layout.hit_test_style(pt).is_some() {
                        NSCursor::pointingHandCursor().set();
                    } else {
                        NSCursor::arrowCursor().set();
                    }
                    return;
                }
                if let Some(sel) = state.controller.selection() {
                    if state.controller.pin_edit_id().is_none()
                        && hit_test_resize_handle(sel, pt).is_some()
                    {
                        NSCursor::crosshairCursor().set();
                        return;
                    }
                    let inside =
                        pt.x >= sel.x && pt.y >= sel.y && pt.x < sel.right() && pt.y < sel.bottom();
                    if inside {
                        match state.controller.active_tool() {
                            AnnotationTool::Select => {
                                if state.controller.pin_edit_id().is_some() {
                                    NSCursor::arrowCursor().set();
                                } else {
                                    NSCursor::openHandCursor().set();
                                }
                            }
                            AnnotationTool::Text => NSCursor::IBeamCursor().set(),
                            _ => NSCursor::crosshairCursor().set(),
                        }
                        return;
                    }
                }
                NSCursor::arrowCursor().set();
            }
            _ => {
                NSCursor::arrowCursor().set();
            }
        }
    }

    fn sync_toolbar_frames(&self) {
        let state = self.ivars().state.borrow();
        let vb = state.controller.virtual_bounds();
        if let Some(layout) = state.controller.toolbar_layout() {
            let main_rect = NSRect::new(
                NSPoint::new(
                    f64::from(layout.main_bar.x - vb.x),
                    f64::from(layout.main_bar.y - vb.y),
                ),
                NSSize::new(
                    f64::from(layout.main_bar.width),
                    f64::from(layout.main_bar.height),
                ),
            );
            let main_local = NSRect::new(NSPoint::new(0.0, 0.0), main_rect.size);
            self.ivars().toolbar_backdrop.setFrame(main_rect);
            self.ivars().toolbar_chrome.setFrame(main_local);
            self.ivars().toolbar_backdrop.setHidden(false);
            self.ivars().toolbar_chrome.setNeedsDisplay(true);

            if let Some(style_bar) = layout.style_bar {
                let style_rect = NSRect::new(
                    NSPoint::new(
                        f64::from(style_bar.x - vb.x),
                        f64::from(style_bar.y - vb.y),
                    ),
                    NSSize::new(f64::from(style_bar.width), f64::from(style_bar.height)),
                );
                let style_local = NSRect::new(NSPoint::new(0.0, 0.0), style_rect.size);
                self.ivars().stylebar_backdrop.setFrame(style_rect);
                self.ivars().stylebar_chrome.setFrame(style_local);
                self.ivars().stylebar_backdrop.setHidden(false);
                self.ivars().stylebar_chrome.setNeedsDisplay(true);
            } else {
                self.ivars().stylebar_backdrop.setHidden(true);
            }
        } else {
            self.ivars().toolbar_backdrop.setHidden(true);
            self.ivars().stylebar_backdrop.setHidden(true);
        }
    }

    fn stop_snap_anim_timer(&self) {
        if let Some(timer) = self.ivars().anim_timer.borrow_mut().take() {
            timer.invalidate();
        }
    }

    fn sync_snap_animation(&self) {
        let should_run = {
            let mut state = self.ivars().state.borrow_mut();
            let ax_in_flight = state.applied_ax_gen < state.submitted_ax_gen;
            if *state.controller.phase() != CapturePhase::HoverSnap {
                state.animated_snap_rect = None;
                state.last_anim_tick = None;
                false
            } else if let Some(snap) = state.controller.hover_snap().cloned() {
                let target = [
                    f64::from(snap.bounds.x),
                    f64::from(snap.bounds.y),
                    f64::from(snap.bounds.width),
                    f64::from(snap.bounds.height),
                ];
                match state.animated_snap_rect {
                    None => {
                        state.animated_snap_rect = Some(target);
                        state.last_anim_tick = None;
                        ax_in_flight
                    }
                    Some(cur) => {
                        let max_diff = (cur[0] - target[0])
                            .abs()
                            .max((cur[1] - target[1]).abs())
                            .max((cur[2] - target[2]).abs())
                            .max((cur[3] - target[3]).abs());
                        if max_diff >= 0.6 {
                            if state.last_anim_tick.is_none() {
                                state.last_anim_tick = Some(std::time::Instant::now());
                            }
                            true
                        } else {
                            state.animated_snap_rect = Some(target);
                            state.last_anim_tick = None;
                            ax_in_flight
                        }
                    }
                }
            } else {
                state.animated_snap_rect = None;
                state.last_anim_tick = None;
                ax_in_flight
            }
        };

        if should_run {
            let mut slot = self.ivars().anim_timer.borrow_mut();
            if slot.is_none() {
                let target_obj: &AnyObject = self.as_ref();
                let timer = unsafe {
                    NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                        0.008,
                        target_obj,
                        sel!(onSnapAnimTick:),
                        None,
                        true,
                    )
                };
                *slot = Some(timer);
            }
        } else {
            self.stop_snap_anim_timer();
        }
    }

    fn apply_outcome(&self, outcome: ControllerOutcome) {
        match outcome {
            ControllerOutcome::None => {}
            ControllerOutcome::NeedsRedraw => {
                self.sync_snap_animation();
                self.sync_toolbar_frames();
                self.setNeedsDisplay(true);
            }
            ControllerOutcome::BeginTextInput { anchor } => {
                let (vb, font_size, text_color) = {
                    let state = self.ivars().state.borrow();
                    let style = state.controller.tool_style();
                    (
                        state.controller.virtual_bounds(),
                        f64::from(style.font_size).clamp(12.0, 48.0),
                        ns_color(style.color),
                    )
                };
                let rect = NSRect::new(
                    NSPoint::new(f64::from(anchor.x - vb.x), f64::from(anchor.y - vb.y)),
                    NSSize::new(240.0, (font_size + 12.0).max(28.0)),
                );
                let tf = &self.ivars().text_field;
                tf.setFont(Some(&NSFont::systemFontOfSize(font_size)));
                tf.setTextColor(Some(&text_color));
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
                self.sync_toolbar_frames();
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
                // Prepare payload while buffers are still alive, then immediately hide & release
                // the overlay BEFORE invoking callback so scroll/record never capture the overlay.
                let pending_event = self.prepare_committed_event(action);
                let cb = self.ivars().state.borrow().callback.clone();
                self.release_buffers();
                if let Some(win) = self.window() {
                    win.orderOut(None);
                }
                if let (Some(callback), Some(ev)) = (cb, pending_event) {
                    callback(ev);
                }
            }
            ControllerOutcome::Cancelled => {
                let (cancel_event, cb) = {
                    let st = self.ivars().state.borrow();
                    let ev = if let Some(pin_id) = st.controller.pin_edit_id() {
                        NativeUiEvent::PinAnnotationCancelled { pin_id }
                    } else {
                        NativeUiEvent::CaptureCancelled
                    };
                    (ev, st.callback.clone())
                };
                self.release_buffers();
                if let Some(win) = self.window() {
                    win.orderOut(None);
                }
                if let Some(callback) = cb {
                    callback(cancel_event);
                }
            }
        }
    }

    fn prepare_committed_event(&self, action: CaptureCommitAction) -> Option<NativeUiEvent> {
        let state = self.ivars().state.borrow();
        let region = state.controller.selection()?;
        if let Some(pin_id) = state.controller.pin_edit_id() {
            return Some(NativeUiEvent::PinAnnotationCommitted {
                pin_id,
                action,
                doc: state.controller.doc().clone(),
                selection: region,
                style_scale: state.controller.ui_scale(),
            });
        }
        match action {
            CaptureCommitAction::ScrollCapture => {
                return Some(NativeUiEvent::ScrollCaptureRequested { region });
            }
            CaptureCommitAction::Record => {
                return Some(NativeUiEvent::RecordRequested { region });
            }
            _ => {}
        }

        let session = state.session.as_ref()?;
        let cropped = session.crop_virtual_rect(&region).ok()?;
        let scale = session.effective_scale_for_rect(&region) as f32;
        let baked = if state.controller.doc().is_empty() {
            cropped
        } else {
            render_annotated(&cropped, state.controller.doc(), scale).unwrap_or(cropped)
        };

        if matches!(action, CaptureCommitAction::Ocr) {
            Some(NativeUiEvent::OcrRequested {
                region,
                image: baked,
            })
        } else {
            Some(NativeUiEvent::CaptureCommitted {
                action,
                region,
                image: baked,
            })
        }
    }

    fn release_buffers(&self) {
        self.stop_snap_anim_timer();
        if let Some(worker) = self.ivars().ax_worker.borrow_mut().take() {
            worker.shutdown();
        }
        NSCursor::arrowCursor().set();
        self.ivars().toolbar_backdrop.setHidden(true);
        self.ivars().stylebar_backdrop.setHidden(true);
        self.ivars().text_field.setHidden(true);
        unsafe {
            self.ivars().text_field.setDelegate(None);
        }
        for layer in &self.ivars().backdrop_layers {
            unsafe {
                layer.setContents(None);
            }
        }
        let mut state = self.ivars().state.borrow_mut();
        state.session = None;
        state.visual_snap = None;
        state.last_ax_elements.clear();
        state.animated_snap_rect = None;
        state.last_anim_tick = None;
        state.pending_left_up_outcome = None;
        state.pending_right_up_outcome = None;
    }
}

/// Native macOS zero-WebView capture overlay panel handle.
pub struct PinexOverlayPanel {
    panel: Retained<PinexOverlayKeyPanel>,
    canvas_view: Retained<PinexOverlayCanvasView>,
}

impl PinexOverlayPanel {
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
        Self::open_with_mode(
            mtm,
            session,
            window_snap,
            element_snap,
            theme,
            locale,
            false,
            callback,
        )
    }

    /// Creates and presents a capture overlay panel, optionally in `scroll_pick_mode`
    /// where selecting any window or region immediately starts scrolling capture.
    #[allow(clippy::too_many_arguments)]
    pub fn open_with_mode(
        mtm: MainThreadMarker,
        session: CaptureSession,
        window_snap: bool,
        element_snap: bool,
        theme: UiTheme,
        locale: UiLocale,
        scroll_pick_mode: bool,
        callback: Option<NativeUiCallback>,
    ) -> Result<Self, String> {
        let pick_mode = if scroll_pick_mode {
            OverlayPickMode::ScrollCapture
        } else {
            OverlayPickMode::Capture
        };
        Self::open_with_pick_mode(
            mtm,
            session,
            window_snap,
            element_snap,
            theme,
            locale,
            pick_mode,
            callback,
        )
    }

    /// Creates and presents a capture overlay panel in an explicit [`OverlayPickMode`].
    #[allow(clippy::too_many_arguments)]
    pub fn open_with_pick_mode(
        mtm: MainThreadMarker,
        session: CaptureSession,
        window_snap: bool,
        element_snap: bool,
        theme: UiTheme,
        locale: UiLocale,
        pick_mode: OverlayPickMode,
        callback: Option<NativeUiCallback>,
    ) -> Result<Self, String> {
        Self::open_internal(
            mtm,
            session,
            window_snap,
            element_snap,
            theme,
            locale,
            pick_mode,
            None,
            callback,
        )
    }

    /// Creates and presents the macOS native annotation overlay locked onto an existing pin window.
    #[allow(clippy::too_many_arguments)]
    pub fn open_pin_annotation(
        mtm: MainThreadMarker,
        session: CaptureSession,
        pin_id: PinId,
        pin_bounds: RectI32,
        theme: UiTheme,
        locale: UiLocale,
        callback: Option<NativeUiCallback>,
    ) -> Result<Self, String> {
        Self::open_internal(
            mtm,
            session,
            false,
            false,
            theme,
            locale,
            OverlayPickMode::Capture,
            Some((pin_id, pin_bounds)),
            callback,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_internal(
        mtm: MainThreadMarker,
        session: CaptureSession,
        window_snap: bool,
        element_snap: bool,
        theme: UiTheme,
        locale: UiLocale,
        pick_mode: OverlayPickMode,
        pin_edit: Option<(PinId, RectI32)>,
        callback: Option<NativeUiCallback>,
    ) -> Result<Self, String> {
        autoreleasepool(|_| {
            let bounds = session.virtual_bounds();
            if bounds.width <= 0 || bounds.height <= 0 {
                return Err("capture session has empty virtual bounds".to_string());
            }

            let primary_h = session.primary_frame().map_or_else(
                || primary_display_height(mtm),
                |f| f64::from(f.display.bounds.height),
            );
            let content_rect = cg_rect_to_appkit_rect(bounds, primary_h);

            let panel: Retained<PinexOverlayKeyPanel> = unsafe {
                msg_send![
                    mtm.alloc::<PinexOverlayKeyPanel>(),
                    initWithContentRect: content_rect,
                    styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                    backing: NSBackingStoreType::Buffered,
                    defer: false
                ]
            };

            let display_bounds: Vec<RectI32> = session
                .frames()
                .iter()
                .map(|f| f.display.bounds)
                .collect();
            let fully_covered = crate::state::frames_fully_cover_bounds(&display_bounds, bounds);

            // Set floating behavior BEFORE raising to `NSScreenSaverWindowLevel`, because AppKit's
            // `-[NSPanel setFloatingPanel:YES]` resets the window level to `NSFloatingWindowLevel` (3).
            panel.setFloatingPanel(true);
            panel.setLevel(NSScreenSaverWindowLevel);
            panel.setBecomesKeyOnlyIfNeeded(false);
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            if fully_covered {
                panel.setOpaque(true);
                panel.setBackgroundColor(Some(&NSColor::blackColor()));
            } else {
                panel.setOpaque(false);
                panel.setBackgroundColor(Some(&NSColor::clearColor()));
            }
            panel.setHasShadow(false);
            // Explicitly disable click-through and window dragging so WindowServer never falls
            // back to transparent-pixel alpha pass-through on borderless overlay panels.
            panel.setIgnoresMouseEvents(false);
            panel.setMovable(false);
            panel.setMovableByWindowBackground(false);
            panel.setAcceptsMouseMovedEvents(true);
            panel.setHidesOnDeactivate(false);
            panel.setFrame_display(content_rect, false);

            let panel_scale = panel.backingScaleFactor().max(1.0);

            // Build one static frozen CGImage CALayer per captured display so each monitor
            // presents pixel-for-pixel at its native Retina scale without stretching or re-upload.
            let mut backdrop_layers = Vec::with_capacity(session.frames().len());
            for frame in session.frames() {
                let rel_x = f64::from(frame.display.bounds.x - bounds.x);
                let rel_y_top = f64::from(frame.display.bounds.y - bounds.y);
                let frame_w = f64::from(frame.display.bounds.width.max(1));
                let frame_h = f64::from(frame.display.bounds.height.max(1));
                let rel_y_bottom = f64::from(bounds.height) - (rel_y_top + frame_h);

                let layer = CALayer::new();
                layer.setFrame(CGRect::new(
                    CGPoint::new(rel_x, rel_y_bottom),
                    CGSize::new(frame_w, frame_h),
                ));
                layer.setContentsScale(frame.effective_scale_x().max(1.0));
                layer.setContentsGravity(unsafe { kCAGravityResize });
                layer.setMinificationFilter(unsafe { kCAFilterLinear });
                layer.setMagnificationFilter(unsafe { kCAFilterNearest });
                layer.setOpaque(true);
                if let Some(cg_img) = rgba_buffer_to_cg_image(&frame.buffer, false) {
                    let obj: &AnyObject = unsafe {
                        &*(objc2_core_foundation::CFRetained::as_ptr(&cg_img)
                            .as_ptr()
                            .cast::<AnyObject>())
                    };
                    unsafe {
                        layer.setContents(Some(obj));
                    }
                }
                backdrop_layers.push(layer);
            }

            let visual_snap = if pin_edit.is_none() && element_snap {
                Some(VisualSnapIndex::from_session(&session))
            } else {
                None
            };
            let mut controller = CaptureController::new(bounds);
            let candidates = session.snap_candidates().to_vec();
            let prewarm_pids: Vec<i32> = candidates
                .iter()
                .filter(|c| !c.is_element && c.owner_pid > 0)
                .map(|c| c.owner_pid)
                .take(2)
                .collect();
            controller.set_display_bounds(display_bounds);
            controller.set_safe_work_areas(visible_work_areas(mtm));
            if let Some((pin_id, pin_bounds)) = pin_edit {
                controller.begin_pin_annotation(pin_id, pin_bounds, locale);
            } else {
                controller.begin_session(bounds, candidates, window_snap, element_snap, locale);
                controller.set_pick_mode(pick_mode);
            }

            let ax_worker = if pin_edit.is_none() && window_snap && element_snap {
                Some(AsyncAxWorker::spawn(prewarm_pids))
            } else {
                None
            };

            let mut runtime = OverlayRuntimeState {
                controller,
                session: Some(session),
                visual_snap,
                palette: HudPalette::for_platform(UiPlatform::MacOs, theme),
                callback,
                hovered_action: None,
                hovered_style_index: None,
                last_ax_owner_pid: 0,
                last_ax_elements: Vec::new(),
                submitted_ax_gen: 0,
                applied_ax_gen: 0,
                animated_snap_rect: None,
                last_anim_tick: None,
                pending_left_up_outcome: None,
                pending_right_up_outcome: None,
            };

            // Seed initial cursor position from live AppKit pointer so window snapping,
            // visual strip/card detection, async deep AX hit-testing, and the magnifier loupe
            // immediately illuminate the target under the cursor without blocking the main thread.
            let mouse_appkit = NSEvent::mouseLocation();
            let initial_pt = PointI32::new(
                mouse_appkit.x.round() as i32,
                (primary_h - mouse_appkit.y).round() as i32,
            );
            update_hovered_hex_color(&mut runtime, initial_pt);
            let _ = runtime.controller.on_mouse_move(initial_pt);
            let (_, initial_ax_req) = refresh_visual_and_queue_ax(&mut runtime, initial_pt);
            if let (Some(worker), Some(req)) = (&ax_worker, initial_ax_req) {
                worker.submit(req);
            }
            if let Some(snap) = runtime.controller.hover_snap() {
                runtime.animated_snap_rect = Some([
                    f64::from(snap.bounds.x),
                    f64::from(snap.bounds.y),
                    f64::from(snap.bounds.width),
                    f64::from(snap.bounds.height),
                ]);
            }

            let view_rect = NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(f64::from(bounds.width), f64::from(bounds.height)),
            );
            let root_view = NSView::initWithFrame(mtm.alloc(), view_rect);
            root_view.setWantsLayer(true);
            if let Some(root_layer) = root_view.layer() {
                root_layer.setContentsScale(panel_scale);
                for layer in &backdrop_layers {
                    root_layer.addSublayer(layer);
                }
            }

            let canvas_view = PinexOverlayCanvasView::new(
                mtm,
                view_rect,
                runtime,
                backdrop_layers,
                ax_worker,
            );
            root_view.addSubview(&canvas_view);

            panel.setContentView(Some(&root_view));
            canvas_view.sync_backing_scales(panel_scale);
            canvas_view.sync_toolbar_frames();
            canvas_view.sync_snap_animation();
            panel.displayIfNeeded();
            let _ = panel.makeFirstResponder(Some(&canvas_view));
            panel.makeKeyAndOrderFront(None);
            panel.orderFrontRegardless();
            NSCursor::crosshairCursor().set();

            debug!(?bounds, panel_scale, ?initial_pt, "opened macOS PinexOverlayPanel");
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

impl Drop for PinexOverlayPanel {
    fn drop(&mut self) {
        self.close();
    }
}

fn update_toolbar_hover(state: &mut OverlayRuntimeState, pt: PointI32) -> bool {
    let (next_action, next_style_idx) = if let Some(layout) = state.controller.toolbar_layout() {
        let act = layout.hit_test(pt);
        let style_idx = layout
            .style_swatches
            .iter()
            .position(|(rect, _)| rect_contains(rect, pt));
        (act, style_idx)
    } else {
        (None, None)
    };
    let changed =
        state.hovered_action != next_action || state.hovered_style_index != next_style_idx;
    state.hovered_action = next_action;
    state.hovered_style_index = next_style_idx;
    changed
}

fn rect_contains(rect: &RectI32, pt: PointI32) -> bool {
    pt.x >= rect.x
        && pt.y >= rect.y
        && pt.x < rect.x + rect.width
        && pt.y < rect.y + rect.height
}

fn update_hovered_hex_color(state: &mut OverlayRuntimeState, pt: PointI32) {
    let Some(frame) = state
        .session
        .as_ref()
        .and_then(|session| session.frame_at_point(pt))
    else {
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

fn fuse_and_apply_dynamic_elements(state: &mut OverlayRuntimeState, pt: PointI32) -> bool {
    let Some((owner_pid, surface_bounds, app_name, z_order)) = state
        .controller
        .topmost_surface_at(pt)
        .map(|w| (w.owner_pid, w.bounds, w.app_name.clone(), w.z_order))
    else {
        state.last_ax_elements.clear();
        state.last_ax_owner_pid = 0;
        return state.controller.set_dynamic_elements(Vec::new());
    };

    let visual_rects = state
        .visual_snap
        .as_ref()
        .map(|idx| idx.query_at(pt, surface_bounds))
        .unwrap_or_default();

    let ax_slice = if owner_pid > 0 && owner_pid == state.last_ax_owner_pid {
        &state.last_ax_elements[..]
    } else {
        &[]
    };

    let fused = CaptureController::fuse_sub_elements(
        ax_slice,
        &visual_rects,
        pt,
        &app_name,
        z_order,
        owner_pid,
    );
    state.controller.set_dynamic_elements(fused)
}

fn refresh_visual_and_queue_ax(
    state: &mut OverlayRuntimeState,
    pt: PointI32,
) -> (bool, Option<AxQueryReq>) {
    if !state.controller.window_snap_enabled() || !state.controller.element_snap_enabled() {
        return (false, None);
    }
    if state.controller.is_window_only_snap() {
        return (false, None);
    }

    let Some((owner_pid, surface_bounds, app_name, z_order)) = state
        .controller
        .topmost_surface_at(pt)
        .map(|w| (w.owner_pid, w.bounds, w.app_name.clone(), w.z_order))
    else {
        state.last_ax_elements.clear();
        state.last_ax_owner_pid = 0;
        return (state.controller.set_dynamic_elements(Vec::new()), None);
    };

    if owner_pid != state.last_ax_owner_pid {
        state.last_ax_elements.clear();
        state.last_ax_owner_pid = owner_pid;
    }

    let updated = fuse_and_apply_dynamic_elements(state, pt);

    let ax_req = if owner_pid > 0 {
        state.submitted_ax_gen = state.submitted_ax_gen.wrapping_add(1);
        Some(AxQueryReq {
            generation: state.submitted_ax_gen,
            owner_pid,
            pt,
            bounds: surface_bounds,
            app_name,
            z_order,
        })
    } else {
        None
    };

    (updated, ax_req)
}

fn translate_ns_key(event: &NSEvent) -> Option<KeyCode> {
    match event.keyCode() {
        48 => return Some(KeyCode::Tab),
        49 => return Some(KeyCode::Space),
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

/// Verifies macOS `PinexOverlayPanel` level, opacity, non-movability, and explicit mouse-event
/// interception invariants for both single-display and mixed-height dual-display sessions.
pub fn verify_overlay_panel_invariants(mtm: MainThreadMarker) {
    use objc2_app_kit::NSApplication;
    use pinex_capture::DisplayFrame;
    use pinex_core::geometry::DisplayInfo;
    use pinex_core::image_buf::RgbaBuffer;

    let _app = NSApplication::sharedApplication(mtm);

    let single_buf = RgbaBuffer::new_solid(64, 64, [24, 32, 48, 255]).expect("solid buffer");
    let single_frame = DisplayFrame {
        display: DisplayInfo {
            id: 1,
            name: "Single".to_string(),
            bounds: RectI32::new(0, 0, 64, 64),
            scale_factor: 1.0,
            is_primary: true,
        },
        buffer: single_buf,
    };
    let single_session = CaptureSession::new(vec![single_frame], Vec::new());
    let single_overlay = PinexOverlayPanel::open(
        mtm,
        single_session,
        false,
        false,
        UiTheme::Dark,
        UiLocale::En,
        None,
    )
    .expect("open single-display overlay panel");
    assert_eq!(
        single_overlay.panel.level(),
        NSScreenSaverWindowLevel,
        "overlay panel level must stay NSScreenSaverWindowLevel (not clobbered by setFloatingPanel)"
    );
    assert!(single_overlay.panel.isFloatingPanel());
    assert!(
        !single_overlay.panel.ignoresMouseEvents(),
        "overlay panel must explicitly intercept mouse events"
    );
    assert!(
        single_overlay.panel.isOpaque(),
        "single-display overlay panel covering full bounds should be opaque"
    );
    assert!(!single_overlay.panel.isMovable());
    assert!(!single_overlay.panel.isMovableByWindowBackground());
    single_overlay.close();

    let dual_a = DisplayFrame {
        display: DisplayInfo {
            id: 1,
            name: "Left".to_string(),
            bounds: RectI32::new(0, 0, 64, 64),
            scale_factor: 1.0,
            is_primary: true,
        },
        buffer: RgbaBuffer::new_solid(64, 64, [24, 32, 48, 255]).expect("left buffer"),
    };
    let dual_b = DisplayFrame {
        display: DisplayInfo {
            id: 2,
            name: "Right".to_string(),
            bounds: RectI32::new(64, 0, 64, 40),
            scale_factor: 1.0,
            is_primary: false,
        },
        buffer: RgbaBuffer::new_solid(64, 40, [48, 32, 24, 255]).expect("right buffer"),
    };
    let dual_session = CaptureSession::new(vec![dual_a, dual_b], Vec::new());
    let dual_overlay = PinexOverlayPanel::open(
        mtm,
        dual_session,
        false,
        false,
        UiTheme::Dark,
        UiLocale::En,
        None,
    )
    .expect("open mixed-height dual-display overlay panel");
    assert_eq!(dual_overlay.panel.level(), NSScreenSaverWindowLevel);
    assert!(
        !dual_overlay.panel.isOpaque(),
        "mixed-height L-shaped multi-display overlay should keep uncovered dead space transparent"
    );
    assert!(
        !dual_overlay.panel.ignoresMouseEvents(),
        "multi-display overlay must still explicitly block click-through"
    );
    dual_overlay.close();
}
