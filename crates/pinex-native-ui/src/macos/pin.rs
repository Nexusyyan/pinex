//! Native macOS zero-WebView floating pinned image window (`PinexPinPanel`).
//!
//! Uses a non-activating floating `NSPanel` (`NSFloatingWindowLevel`, `hasShadow`),
//! drag-to-move, `scrollWheel` zoom, Shift+scroll opacity, `ignoresMouseEvents`
//! click-through with dashed border indicator, double-click close/collapse, and a
//! native `NSMenu` context menu.

#![cfg(target_os = "macos")]

use std::cell::RefCell;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSColor, NSEvent, NSEventModifierFlags,
    NSFloatingWindowLevel, NSMenu, NSMenuItem, NSPanel, NSView, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{MainThreadMarker, NSInteger, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{CALayer, kCAFilterLinear, kCAGravityResize};
use pinex_core::config::PinScrollAction;
use pinex_core::geometry::RectI32;
use pinex_core::image_buf::RgbaBuffer;
use tracing::debug;

use crate::events::{NativeUiCallback, NativeUiEvent, PinContextAction};
use crate::macos::{cg_rect_to_appkit_rect, primary_display_height, rgba_buffer_to_cg_image};
use crate::pin_manager::{
    MAX_PIN_OPACITY, MAX_PIN_SCALE, MIN_PIN_OPACITY, MIN_PIN_SCALE, PinId,
    resolve_pin_wheel_action,
};
use crate::toolbar::{UiLocale, hud_labels};

const TAG_COPY: NSInteger = 1;
const TAG_SAVE: NSInteger = 2;
const TAG_SAVE_AS: NSInteger = 15;
const TAG_ANNOTATE: NSInteger = 3;
const TAG_OCR: NSInteger = 4;
const TAG_OPACITY_100: NSInteger = 5;
const TAG_OPACITY_75: NSInteger = 6;
const TAG_OPACITY_50: NSInteger = 7;
const TAG_CLICK_THROUGH: NSInteger = 8;
const TAG_ROTATE_CW: NSInteger = 9;
const TAG_FLIP_H: NSInteger = 10;
const TAG_FLIP_V: NSInteger = 11;
const TAG_COLLAPSE: NSInteger = 12;
const TAG_CLOSE: NSInteger = 13;
const TAG_CLOSE_ALL: NSInteger = 14;

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "PinexPinFloatingPanel"]
    struct PinexPinFloatingPanel;

    impl PinexPinFloatingPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }
    }
);

struct PinViewState {
    pin_id: PinId,
    scale: f32,
    opacity: f32,
    click_through: bool,
    double_click_closes: bool,
    scroll_action: PinScrollAction,
    locale: UiLocale,
    callback: Option<NativeUiCallback>,
}

struct PinViewIvars {
    state: RefCell<PinViewState>,
    image_layer: Retained<CALayer>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PinViewIvars]
    #[name = "PinexPinContentView"]
    struct PinexPinContentView;

    impl PinexPinContentView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            autoreleasepool(|_| {
                let state = self.ivars().state.borrow();
                if state.click_through {
                    let bounds = self.bounds();
                    let inset = NSRect::new(
                        NSPoint::new(bounds.origin.x + 1.5, bounds.origin.y + 1.5),
                        NSSize::new(
                            (bounds.size.width - 3.0).max(1.0),
                            (bounds.size.height - 3.0).max(1.0),
                        ),
                    );
                    let path = NSBezierPath::bezierPathWithRect(inset);
                    let pattern: [CGFloat; 2] = [6.0, 4.0];
                    unsafe {
                        path.setLineDash_count_phase(pattern.as_ptr(), 2, 0.0);
                    }
                    path.setLineWidth(2.0);
                    NSColor::colorWithRed_green_blue_alpha(0.04, 0.52, 1.0, 0.92).setStroke();
                    path.stroke();
                }
            });
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                if event.clickCount() == 2 {
                    let (pin_id, action, cb) = {
                        let st = self.ivars().state.borrow();
                        let act = if st.double_click_closes {
                            PinContextAction::Close
                        } else {
                            PinContextAction::ToggleCollapse
                        };
                        (st.pin_id, act, st.callback.clone())
                    };
                    if let Some(callback) = cb {
                        callback(NativeUiEvent::PinActionRequested { pin_id, action });
                    }
                }
            });
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                let delta = event.scrollingDeltaY() as f32;
                if delta.abs() < f32::EPSILON {
                    return;
                }
                let shift = event.modifierFlags().contains(NSEventModifierFlags::Shift);
                let effective_action = {
                    let default_action = self.ivars().state.borrow().scroll_action;
                    resolve_pin_wheel_action(default_action, shift)
                };
                if effective_action == PinScrollAction::Opacity {
                    let (pin_id, next_opacity, cb) = {
                        let mut st = self.ivars().state.borrow_mut();
                        let step = if delta > 0.0 { 0.05 } else { -0.05 };
                        st.opacity = (st.opacity + step).clamp(MIN_PIN_OPACITY, MAX_PIN_OPACITY);
                        (st.pin_id, st.opacity, st.callback.clone())
                    };
                    if let Some(win) = self.window() {
                        win.setAlphaValue(f64::from(next_opacity));
                    }
                    if let Some(callback) = cb {
                        callback(NativeUiEvent::PinActionRequested {
                            pin_id,
                            action: PinContextAction::SetOpacity(next_opacity),
                        });
                    }
                } else if let Some(win) = self.window() {
                    let factor = if delta > 0.0 { 1.08_f32 } else { 1.0 / 1.08_f32 };
                    let ratio = {
                        let mut st = self.ivars().state.borrow_mut();
                        let prev = st.scale;
                        st.scale = (st.scale * factor).clamp(MIN_PIN_SCALE, MAX_PIN_SCALE);
                        st.scale / prev
                    };
                    let frame = win.frame();
                    let next_w = (frame.size.width * f64::from(ratio)).max(32.0);
                    let next_h = (frame.size.height * f64::from(ratio)).max(32.0);
                    let cx = frame.origin.x + frame.size.width * 0.5;
                    let cy = frame.origin.y + frame.size.height * 0.5;
                    let next_frame = NSRect::new(
                        NSPoint::new(cx - next_w * 0.5, cy - next_h * 0.5),
                        NSSize::new(next_w, next_h),
                    );
                    win.setFrame_display(next_frame, true);
                    self.ivars().image_layer.setFrame(CGRect::new(
                        CGPoint::new(0.0, 0.0),
                        CGSize::new(next_w, next_h),
                    ));
                }
            });
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            autoreleasepool(|_| {
                let mtm = MainThreadMarker::from(self);
                let menu = self.build_context_menu(mtm);
                NSMenu::popUpContextMenu_withEvent_forView(&menu, event, self);
            });
        }

        #[unsafe(method(onPinMenuItem:))]
        fn on_pin_menu_item(&self, sender: &NSMenuItem) {
            autoreleasepool(|_| {
                let tag = sender.tag();
                let action = match tag {
                    TAG_COPY => Some(PinContextAction::Copy),
                    TAG_SAVE => Some(PinContextAction::Save),
                    TAG_SAVE_AS => Some(PinContextAction::SaveAs),
                    TAG_ANNOTATE => Some(PinContextAction::ToggleAnnotate),
                    TAG_OCR => Some(PinContextAction::Ocr),
                    TAG_OPACITY_100 => Some(PinContextAction::SetOpacity(1.0)),
                    TAG_OPACITY_75 => Some(PinContextAction::SetOpacity(0.75)),
                    TAG_OPACITY_50 => Some(PinContextAction::SetOpacity(0.50)),
                    TAG_CLICK_THROUGH => Some(PinContextAction::ToggleClickThrough),
                    TAG_ROTATE_CW => Some(PinContextAction::RotateCw),
                    TAG_FLIP_H => Some(PinContextAction::FlipHorizontal),
                    TAG_FLIP_V => Some(PinContextAction::FlipVertical),
                    TAG_COLLAPSE => Some(PinContextAction::ToggleCollapse),
                    TAG_CLOSE => Some(PinContextAction::Close),
                    TAG_CLOSE_ALL => Some(PinContextAction::CloseAll),
                    _ => None,
                };
                if let Some(action) = action {
                    let (pin_id, cb) = {
                        let st = self.ivars().state.borrow();
                        (st.pin_id, st.callback.clone())
                    };
                    if let Some(callback) = cb {
                        callback(NativeUiEvent::PinActionRequested { pin_id, action });
                    }
                }
            });
        }
    }
);

impl PinexPinContentView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        state: PinViewState,
        image_layer: Retained<CALayer>,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(PinViewIvars {
            state: RefCell::new(state),
            image_layer: image_layer.clone(),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        if let Some(root_layer) = view.layer() {
            root_layer.addSublayer(&image_layer);
        }
        view
    }

    fn build_context_menu(&self, mtm: MainThreadMarker) -> Retained<NSMenu> {
        let locale = self.ivars().state.borrow().locale;
        let labels = hud_labels(locale);
        let menu = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str("Pin"));

        let add_item = |title: &str, tag: NSInteger| {
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc(),
                    &NSString::from_str(title),
                    Some(sel!(onPinMenuItem:)),
                    &NSString::from_str(""),
                )
            };
            unsafe {
                item.setTarget(Some(self));
            }
            item.setTag(tag);
            menu.addItem(&item);
        };

        add_item(&labels.pin_copy, TAG_COPY);
        add_item(&labels.pin_save, TAG_SAVE);
        add_item(&labels.pin_save_as, TAG_SAVE_AS);
        add_item(&labels.pin_annotate, TAG_ANNOTATE);
        add_item(&labels.pin_ocr, TAG_OCR);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item(&format!("{} 100%", labels.pin_opacity), TAG_OPACITY_100);
        add_item(&format!("{} 75%", labels.pin_opacity), TAG_OPACITY_75);
        add_item(&format!("{} 50%", labels.pin_opacity), TAG_OPACITY_50);
        add_item(&labels.pin_click_through, TAG_CLICK_THROUGH);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item(&labels.pin_rotate_cw, TAG_ROTATE_CW);
        add_item(&labels.pin_flip_h, TAG_FLIP_H);
        add_item(&labels.pin_flip_v, TAG_FLIP_V);
        add_item(&labels.pin_collapse, TAG_COLLAPSE);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item(&labels.pin_close, TAG_CLOSE);
        add_item(&labels.pin_close_all, TAG_CLOSE_ALL);

        menu
    }

    fn clear_image_layer(&self) {
        unsafe {
            self.ivars().image_layer.setContents(None);
        }
    }
}

/// Native macOS zero-WebView floating pinned image panel handle.
pub struct PinexPinPanel {
    pin_id: PinId,
    panel: Retained<PinexPinFloatingPanel>,
    content_view: Retained<PinexPinContentView>,
}

impl PinexPinPanel {
    /// Creates and displays a floating non-activating `NSPanel` for a pinned image.
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        mtm: MainThreadMarker,
        pin_id: PinId,
        bounds: RectI32,
        image: &RgbaBuffer,
        opacity: f32,
        locale: UiLocale,
        double_click_closes: bool,
        scroll_action: PinScrollAction,
        callback: Option<NativeUiCallback>,
    ) -> Result<Self, String> {
        autoreleasepool(|_| {
            let clamped_bounds = RectI32::new(
                bounds.x,
                bounds.y,
                bounds.width.max(32),
                bounds.height.max(32),
            );
            let w = f64::from(clamped_bounds.width);
            let h = f64::from(clamped_bounds.height);
            let primary_h = primary_display_height(mtm);
            let content_rect = cg_rect_to_appkit_rect(clamped_bounds, primary_h);

            let panel: Retained<PinexPinFloatingPanel> = unsafe {
                msg_send![
                    mtm.alloc::<PinexPinFloatingPanel>(),
                    initWithContentRect: content_rect,
                    styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                    backing: NSBackingStoreType::Buffered,
                    defer: false
                ]
            };

            let clamped_opacity = opacity.clamp(MIN_PIN_OPACITY, MAX_PIN_OPACITY);
            panel.setLevel(NSFloatingWindowLevel);
            panel.setFloatingPanel(true);
            panel.setBecomesKeyOnlyIfNeeded(true);
            panel.setHidesOnDeactivate(false);
            panel.setHasShadow(true);
            panel.setOpaque(false);
            panel.setBackgroundColor(Some(&NSColor::clearColor()));
            panel.setAlphaValue(f64::from(clamped_opacity));
            panel.setMovableByWindowBackground(true);
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );

            let backing_scale = panel.backingScaleFactor().max(1.0);
            let layer_scale = (f64::from(image.width()) / w).max(backing_scale);

            let image_layer = CALayer::new();
            image_layer.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, h)));
            image_layer.setContentsScale(layer_scale);
            image_layer.setContentsGravity(unsafe { kCAGravityResize });
            image_layer.setMinificationFilter(unsafe { kCAFilterLinear });
            image_layer.setMagnificationFilter(unsafe { kCAFilterLinear });
            image_layer.setCornerRadius(5.0);
            image_layer.setMasksToBounds(true);
            image_layer.setBorderWidth(1.0);
            let pin_border = NSColor::colorWithRed_green_blue_alpha(0.45, 0.74, 0.96, 0.56);
            image_layer.setBorderColor(Some(&pin_border.CGColor()));
            if let Some(cg_img) = rgba_buffer_to_cg_image(image, true) {
                let obj: &AnyObject = unsafe {
                    &*(objc2_core_foundation::CFRetained::as_ptr(&cg_img)
                        .as_ptr()
                        .cast::<AnyObject>())
                };
                unsafe {
                    image_layer.setContents(Some(obj));
                }
            }

            let view_state = PinViewState {
                pin_id,
                scale: 1.0,
                opacity: clamped_opacity,
                click_through: false,
                double_click_closes,
                scroll_action,
                locale,
                callback,
            };

            let view_rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h));
            let content_view = PinexPinContentView::new(mtm, view_rect, view_state, image_layer);
            panel.setContentView(Some(&content_view));
            if let Some(root_layer) = content_view.layer() {
                root_layer.setContentsScale(backing_scale);
            }
            panel.orderFrontRegardless();

            debug!(pin_id, ?bounds, layer_scale, "created macOS PinexPinPanel");
            Ok(Self {
                pin_id,
                panel,
                content_view,
            })
        })
    }

    pub fn pin_id(&self) -> PinId {
        self.pin_id
    }

    pub fn window_number(&self) -> u32 {
        self.panel.windowNumber().max(0) as u32
    }

    /// Updates the configured default mouse-wheel action (`Zoom` vs `Opacity`).
    pub fn set_scroll_action(&self, scroll_action: PinScrollAction) {
        self.content_view.ivars().state.borrow_mut().scroll_action = scroll_action;
    }

    /// Sets panel alpha clamped to `[0.15, 1.0]`.
    pub fn set_opacity(&self, opacity: f32) {
        autoreleasepool(|_| {
            let clamped = opacity.clamp(MIN_PIN_OPACITY, MAX_PIN_OPACITY);
            self.content_view.ivars().state.borrow_mut().opacity = clamped;
            self.panel.setAlphaValue(f64::from(clamped));
        });
    }

    /// Toggles `ignoresMouseEvents` click-through mode and updates the border indicator.
    pub fn set_click_through(&self, enabled: bool) {
        autoreleasepool(|_| {
            self.content_view.ivars().state.borrow_mut().click_through = enabled;
            self.panel.setIgnoresMouseEvents(enabled);
            let (border_w, border_color) = if enabled {
                (
                    1.5,
                    NSColor::colorWithRed_green_blue_alpha(0.96, 0.62, 0.04, 0.85),
                )
            } else {
                (
                    1.0,
                    NSColor::colorWithRed_green_blue_alpha(0.45, 0.74, 0.96, 0.56),
                )
            };
            self.content_view
                .ivars()
                .image_layer
                .setBorderWidth(border_w);
            self.content_view
                .ivars()
                .image_layer
                .setBorderColor(Some(&border_color.CGColor()));
            self.content_view.setNeedsDisplay(true);
        });
    }

    /// Replaces the displayed `CGImage` on the `CALayer` and updates panel geometry.
    pub fn update_image(&self, bounds: RectI32, image: &RgbaBuffer) {
        autoreleasepool(|_| {
            let clamped_bounds = RectI32::new(
                bounds.x,
                bounds.y,
                bounds.width.max(32),
                bounds.height.max(32),
            );
            let w = f64::from(clamped_bounds.width);
            let h = f64::from(clamped_bounds.height);
            let mtm = MainThreadMarker::from(&*self.content_view);
            let frame = cg_rect_to_appkit_rect(clamped_bounds, primary_display_height(mtm));
            let layer_scale =
                (f64::from(image.width()) / w).max(self.panel.backingScaleFactor()).max(1.0);

            self.panel.setFrame_display(frame, true);
            let layer = &self.content_view.ivars().image_layer;
            layer.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, h)));
            layer.setContentsScale(layer_scale);
            if let Some(cg_img) = rgba_buffer_to_cg_image(image, true) {
                let obj: &AnyObject = unsafe {
                    &*(objc2_core_foundation::CFRetained::as_ptr(&cg_img)
                        .as_ptr()
                        .cast::<AnyObject>())
                };
                unsafe {
                    layer.setContents(Some(obj));
                }
            }
            self.content_view.setNeedsDisplay(true);
        });
    }

    /// Closes the pin panel and clears its `CGImage` layer backing immediately.
    pub fn close(&self) {
        autoreleasepool(|_| {
            self.content_view.clear_image_layer();
            self.panel.orderOut(None);
            self.panel.close();
        });
    }
}

impl Drop for PinexPinPanel {
    fn drop(&mut self) {
        self.close();
    }
}
