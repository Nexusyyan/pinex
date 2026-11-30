//! Native macOS CoreGraphics / AppKit PixPin-grade capture HUD rendering.
//!
//! Draws crisp 2x Retina selection borders, circular resize handles, dimension badges,
//! the PixPin magnifier loupe + HEX/RGB color inspector card, the floating vibrant
//! capture toolbar with 19 geometric vector icons, the secondary style bar, tooltips,
//! and complete live + committed annotation previews (including arrowheads, step
//! numbers, text, and live sampled mosaic/blur previews).

#![cfg(target_os = "macos")]

use std::f64::consts::PI;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSBezierPath, NSColor, NSFont, NSFontAttributeName, NSFontWeightMedium, NSFontWeightSemibold,
    NSForegroundColorAttributeName, NSGraphicsContext, NSLineCapStyle, NSLineJoinStyle,
    NSStringDrawing,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGSize};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};
use pinex_canvas::doc::{AnnotationId, AnnotationOp, AnnotationTool, ColorRgba, PointF32};
use pinex_canvas::loupe::MagnifierSampler;
use pinex_capture::{CaptureSession, DisplayFrame, SnapCandidate, VisualSnapIndex};
use pinex_core::geometry::{PointI32, RectI32};

use crate::state::{CaptureController, CapturePhase, resize_handle_centers};
use crate::toolbar::{
    HudPalette, StyleOption, ToolbarAction, ToolbarButton, ToolbarLayout, ToolbarPlacement,
    hud_labels,
};

/// Shared runtime state rendered by the capture overlay and its floating HUD chrome views.
pub(crate) struct OverlayRuntimeState {
    pub controller: CaptureController,
    pub session: Option<CaptureSession>,
    pub visual_snap: Option<VisualSnapIndex>,
    pub palette: HudPalette,
    pub callback: Option<crate::events::NativeUiCallback>,
    pub hovered_action: Option<ToolbarAction>,
    pub hovered_style_index: Option<usize>,
    pub last_ax_owner_pid: i32,
    pub last_ax_elements: Vec<SnapCandidate>,
    pub submitted_ax_gen: u64,
    pub applied_ax_gen: u64,
    pub animated_snap_rect: Option<[f64; 4]>,
    pub last_anim_tick: Option<std::time::Instant>,
}

pub(crate) fn ns_color(c: ColorRgba) -> Retained<NSColor> {
    NSColor::colorWithRed_green_blue_alpha(
        f64::from(c.r) / 255.0,
        f64::from(c.g) / 255.0,
        f64::from(c.b) / 255.0,
        f64::from(c.a) / 255.0,
    )
}

pub(crate) fn ns_color_with_alpha(c: ColorRgba, alpha: f64) -> Retained<NSColor> {
    NSColor::colorWithRed_green_blue_alpha(
        f64::from(c.r) / 255.0,
        f64::from(c.g) / 255.0,
        f64::from(c.b) / 255.0,
        alpha.clamp(0.0, 1.0),
    )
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

/// Renders the full overlay surface: scrim, selection border, dimension badge, live and
/// committed annotations, 8 circular resize handles, magnifier loupe card, and hover tooltip.
pub(crate) fn draw_overlay_surface(state: &OverlayRuntimeState, view_bounds: NSRect) {
    let vb = state.controller.virtual_bounds();
    let scrim = ns_color_with_alpha(state.palette.scrim, 0.42);
    let active_rect = state
        .controller
        .selection()
        .or_else(|| state.controller.hover_snap().map(|s| s.bounds));

    let draw_rect_f = if let Some(sel) = state.controller.selection() {
        Some([
            f64::from(sel.x),
            f64::from(sel.y),
            f64::from(sel.width),
            f64::from(sel.height),
        ])
    } else {
        state.controller.hover_snap().map(|snap| {
            state.animated_snap_rect.unwrap_or([
                f64::from(snap.bounds.x),
                f64::from(snap.bounds.y),
                f64::from(snap.bounds.width),
                f64::from(snap.bounds.height),
            ])
        })
    };

    scrim.setFill();
    if let (Some(sel), Some([rx, ry, rw, rh])) = (active_rect, draw_rect_f) {
        let sx = rx - f64::from(vb.x);
        let sy = ry - f64::from(vb.y);
        let sw = rw;
        let sh = rh;
        let vw = view_bounds.size.width;
        let vh = view_bounds.size.height;

        // Top, bottom, left, right dimmed scrim strips leaving the selection crystal clear.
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

        // Draw committed and in-progress non-destructive vector annotations clipped inside selection.
        if *state.controller.phase() == CapturePhase::Annotating && sel.width > 0 && sel.height > 0 {
            NSGraphicsContext::saveGraphicsState_class();
            let clip_rect = NSBezierPath::bezierPathWithRect(NSRect::new(
                NSPoint::new(sx, sy),
                NSSize::new(sw, sh),
            ));
            clip_rect.addClip();

            for op in state.controller.doc().ops() {
                draw_vector_op_preview(state.session.as_ref(), sel, op, sx, sy);
            }
            if let Some(preview_op) = build_live_preview_op(&state.controller) {
                draw_vector_op_preview(state.session.as_ref(), sel, &preview_op, sx, sy);
            }
            NSGraphicsContext::restoreGraphicsState_class();
        }

        // Prominent high-contrast selection/snap border: dark outer halo + 2.5pt vivid accent
        // stroke + crisp white inner edge so the frame stands out on light, dark, and colored UIs.
        if sw > 0.0 && sh > 0.0 {
            NSColor::colorWithRed_green_blue_alpha(0.0, 0.0, 0.0, 0.62).setStroke();
            let outer = NSBezierPath::bezierPathWithRect(NSRect::new(
                NSPoint::new(sx - 1.5, sy - 1.5),
                NSSize::new(sw + 3.0, sh + 3.0),
            ));
            outer.setLineWidth(2.0);
            outer.stroke();

            ns_color(state.palette.selection_border).setStroke();
            let border = NSBezierPath::bezierPathWithRect(NSRect::new(
                NSPoint::new(sx, sy),
                NSSize::new(sw.max(1.0), sh.max(1.0)),
            ));
            border.setLineWidth(2.5);
            border.stroke();

            if sw >= 8.0 && sh >= 8.0 {
                NSColor::colorWithRed_green_blue_alpha(1.0, 1.0, 1.0, 0.65).setStroke();
                let inner = NSBezierPath::bezierPathWithRect(NSRect::new(
                    NSPoint::new(sx + 1.5, sy + 1.5),
                    NSSize::new((sw - 3.0).max(1.0), (sh - 3.0).max(1.0)),
                ));
                inner.setLineWidth(0.9);
                inner.stroke();
            }

            // Crisp corner L-brackets during HoverSnap so snapped window/element bounds pop out.
            if *state.controller.phase() == CapturePhase::HoverSnap && sw >= 24.0 && sh >= 24.0 {
                let corner = 14.0_f64.min(sw * 0.25).min(sh * 0.25);
                let draw_brackets = |width: f64| {
                    let bp = NSBezierPath::bezierPath();
                    bp.setLineWidth(width);
                    bp.setLineCapStyle(NSLineCapStyle::Round);
                    bp.setLineJoinStyle(NSLineJoinStyle::Round);
                    // Top-left
                    bp.moveToPoint(NSPoint::new(sx, sy + corner));
                    bp.lineToPoint(NSPoint::new(sx, sy));
                    bp.lineToPoint(NSPoint::new(sx + corner, sy));
                    // Top-right
                    bp.moveToPoint(NSPoint::new(sx + sw - corner, sy));
                    bp.lineToPoint(NSPoint::new(sx + sw, sy));
                    bp.lineToPoint(NSPoint::new(sx + sw, sy + corner));
                    // Bottom-left
                    bp.moveToPoint(NSPoint::new(sx, sy + sh - corner));
                    bp.lineToPoint(NSPoint::new(sx, sy + sh));
                    bp.lineToPoint(NSPoint::new(sx + corner, sy + sh));
                    // Bottom-right
                    bp.moveToPoint(NSPoint::new(sx + sw - corner, sy + sh));
                    bp.lineToPoint(NSPoint::new(sx + sw, sy + sh));
                    bp.lineToPoint(NSPoint::new(sx + sw, sy + sh - corner));
                    bp.stroke();
                };
                NSColor::colorWithRed_green_blue_alpha(0.0, 0.0, 0.0, 0.55).setStroke();
                draw_brackets(4.8);
                NSColor::whiteColor().setStroke();
                draw_brackets(2.6);
            }

            // Dimension badge (W x H in true captured pixels).
            draw_dimension_badge(state, sel, sx, sy, view_bounds);
        }

        // 8 crisp circular resize handles in Annotating phase.
        if *state.controller.phase() == CapturePhase::Annotating && sw >= 16.0 && sh >= 16.0 {
            for (_, center) in resize_handle_centers(sel) {
                let hx = f64::from(center.x - vb.x) - 4.75;
                let hy = f64::from(center.y - vb.y) - 4.75;
                let shadow_rect = NSRect::new(NSPoint::new(hx - 1.0, hy - 1.0), NSSize::new(11.5, 11.5));
                NSColor::colorWithRed_green_blue_alpha(0.0, 0.0, 0.0, 0.35).setFill();
                NSBezierPath::bezierPathWithOvalInRect(shadow_rect).fill();

                let handle_rect = NSRect::new(NSPoint::new(hx, hy), NSSize::new(9.5, 9.5));
                let dot = NSBezierPath::bezierPathWithOvalInRect(handle_rect);
                NSColor::whiteColor().setFill();
                dot.fill();
                ns_color(state.palette.selection_border).setStroke();
                dot.setLineWidth(2.0);
                dot.stroke();
            }
        }
    } else {
        NSBezierPath::fillRect(view_bounds);
    }

    // PixPin magnifier loupe + HEX/RGB/coord HUD during HoverSnap and DragSelecting.
    if matches!(
        state.controller.phase(),
        CapturePhase::HoverSnap | CapturePhase::DragSelecting
    ) {
        draw_loupe_hud(state, vb, view_bounds);
    }

    // Clear top-center banner when opened in Scroll Capture region-picker mode.
    if state.controller.is_scroll_pick_mode() {
        draw_scroll_pick_banner(state, view_bounds);
    }

    // Floating hover tooltip pill above/below the hovered toolbar button.
    if *state.controller.phase() == CapturePhase::Annotating
        && let Some(hovered_action) = state.hovered_action
        && let Some(layout) = state.controller.toolbar_layout()
        && let Some(btn) = layout.buttons.iter().find(|b| b.action == hovered_action)
    {
        draw_button_tooltip(btn, &layout, vb, view_bounds);
    }
}

/// Renders the 19 crisp vector icons, separators, and active/hover/primary pills inside
/// the floating vibrant `main_bar` container.
pub(crate) fn draw_toolbar_chrome(state: &OverlayRuntimeState, bounds: NSRect) {
    let Some(layout) = state.controller.toolbar_layout() else {
        return;
    };
    let origin_x = f64::from(layout.main_bar.x);
    let origin_y = f64::from(layout.main_bar.y);
    let radius = CGFloat::from(state.palette.container_radius.min(8));

    // Translucent tinted glass surface + crisp 1pt hairline border over NSVisualEffectView.
    let bg = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, radius, radius);
    ns_color(state.palette.surface).setFill();
    bg.fill();
    let border_rect = NSRect::new(
        NSPoint::new(0.5, 0.5),
        NSSize::new((bounds.size.width - 1.0).max(1.0), (bounds.size.height - 1.0).max(1.0)),
    );
    let border_path =
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(border_rect, radius, radius);
    ns_color(state.palette.border).setStroke();
    border_path.setLineWidth(1.0);
    border_path.stroke();

    let btn_radius = CGFloat::from(state.palette.control_radius);

    for (idx, btn) in layout.buttons.iter().enumerate() {
        let bx = f64::from(btn.rect.x) - origin_x;
        let by = f64::from(btn.rect.y) - origin_y;
        let bw = f64::from(btn.rect.width);
        let bh = f64::from(btn.rect.height);

        // Draw subtle 1pt vertical dividers before Undo (idx 10) and before OCR (idx 12).
        if idx == 10 || idx == 12 {
            let sep_x = bx - 6.5;
            ns_color(state.palette.border).setStroke();
            let sep = NSBezierPath::bezierPath();
            sep.setLineWidth(1.0);
            sep.moveToPoint(NSPoint::new(sep_x, 9.0));
            sep.lineToPoint(NSPoint::new(sep_x, bounds.size.height - 9.0));
            sep.stroke();
        }

        let rect = NSRect::new(NSPoint::new(bx, by), NSSize::new(bw, bh));
        let is_hovered = btn.enabled && state.hovered_action == Some(btn.action);
        let pill =
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, btn_radius, btn_radius);

        let icon_color = if btn.primary {
            // Pinex signature emerald primary Copy/Done button (familiar PixPin green checkmark).
            let fill = if is_hovered {
                ColorRgba::rgba(0x05, 0x96, 0x69, 0xFF)
            } else {
                ColorRgba::rgba(0x10, 0xB9, 0x81, 0xFF)
            };
            ns_color(fill).setFill();
            pill.fill();
            NSColor::whiteColor()
        } else if btn.active {
            ns_color(state.palette.accent).setFill();
            pill.fill();
            ns_color(state.palette.on_accent)
        } else if is_hovered {
            if btn.action == ToolbarAction::Cancel {
                ns_color_with_alpha(state.palette.danger, 0.14).setFill();
                pill.fill();
                ns_color(state.palette.danger)
            } else {
                ns_color(state.palette.surface_hover).setFill();
                pill.fill();
                ns_color(state.palette.ink)
            }
        } else if !btn.enabled {
            ns_color_with_alpha(state.palette.ink, 0.30)
        } else {
            ns_color(state.palette.ink)
        };

        let cx = bx + bw * 0.5;
        let cy = by + bh * 0.5;
        draw_toolbar_icon(btn.action, cx, cy, &icon_color, btn.active || btn.primary, &state.palette);
    }
}

/// Renders the secondary style bar (stroke width dots + 7 color swatches, or Mosaic/Blur chips).
pub(crate) fn draw_stylebar_chrome(state: &OverlayRuntimeState, bounds: NSRect) {
    let Some(layout) = state.controller.toolbar_layout() else {
        return;
    };
    let Some(style_bar) = layout.style_bar else {
        return;
    };

    let origin_x = f64::from(style_bar.x);
    let origin_y = f64::from(style_bar.y);
    let radius = CGFloat::from(state.palette.container_radius.min(8));

    let bg = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, radius, radius);
    ns_color(state.palette.surface).setFill();
    bg.fill();
    let border_rect = NSRect::new(
        NSPoint::new(0.5, 0.5),
        NSSize::new((bounds.size.width - 1.0).max(1.0), (bounds.size.height - 1.0).max(1.0)),
    );
    let border_path =
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(border_rect, radius, radius);
    ns_color(state.palette.border).setStroke();
    border_path.setLineWidth(1.0);
    border_path.stroke();

    let style = state.controller.tool_style();
    let chip_font = NSFont::monospacedSystemFontOfSize_weight(11.0, unsafe { NSFontWeightMedium });
    let mut drew_divider = false;

    for (idx, (rect, opt)) in layout.style_swatches.iter().enumerate() {
        let rx = f64::from(rect.x) - origin_x;
        let ry = f64::from(rect.y) - origin_y;
        let rw = f64::from(rect.width);
        let rh = f64::from(rect.height);
        let cx = rx + rw * 0.5;
        let cy = ry + rh * 0.5;
        let hovered = state.hovered_style_index == Some(idx);

        match *opt {
            StyleOption::StrokeWidth(w) => {
                let selected = if w <= 2.5 {
                    style.stroke_width <= 2.5
                } else if w <= 5.5 {
                    style.stroke_width > 2.5 && style.stroke_width <= 5.5
                } else {
                    style.stroke_width > 5.5
                };
                if hovered && !selected {
                    let pill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                        NSRect::new(NSPoint::new(rx, ry), NSSize::new(rw, rh)),
                        4.0,
                        4.0,
                    );
                    ns_color(state.palette.surface_hover).setFill();
                    pill.fill();
                }
                let dot_d = if w <= 2.5 {
                    5.0
                } else if w <= 5.0 {
                    7.5
                } else {
                    10.5
                };
                if selected {
                    let ring = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                        NSPoint::new(cx - 8.5, cy - 8.5),
                        NSSize::new(17.0, 17.0),
                    ));
                    ns_color_with_alpha(state.palette.accent, 0.22).setFill();
                    ring.fill();
                    ns_color(state.palette.accent).setStroke();
                    ring.setLineWidth(1.4);
                    ring.stroke();
                }
                let dot = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                    NSPoint::new(cx - dot_d * 0.5, cy - dot_d * 0.5),
                    NSSize::new(dot_d, dot_d),
                ));
                if selected {
                    ns_color(state.palette.accent).setFill();
                } else {
                    ns_color(state.palette.ink).setFill();
                }
                dot.fill();
            }
            StyleOption::Color(swatch) => {
                if !drew_divider {
                    drew_divider = true;
                    let sep_x = rx - 6.0;
                    ns_color(state.palette.border).setStroke();
                    let sep = NSBezierPath::bezierPath();
                    sep.setLineWidth(1.0);
                    sep.moveToPoint(NSPoint::new(sep_x, 7.0));
                    sep.lineToPoint(NSPoint::new(sep_x, bounds.size.height - 7.0));
                    sep.stroke();
                }
                let selected = style.color.r == swatch.r
                    && style.color.g == swatch.g
                    && style.color.b == swatch.b;
                if selected || hovered {
                    let ring = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                        NSPoint::new(cx - 9.0, cy - 9.0),
                        NSSize::new(18.0, 18.0),
                    ));
                    if selected {
                        ns_color(state.palette.accent).setStroke();
                        ring.setLineWidth(1.8);
                    } else {
                        ns_color_with_alpha(state.palette.ink, 0.35).setStroke();
                        ring.setLineWidth(1.2);
                    }
                    ring.stroke();
                }
                let disc = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                    NSPoint::new(cx - 6.5, cy - 6.5),
                    NSSize::new(13.0, 13.0),
                ));
                ns_color(swatch).setFill();
                disc.fill();
                let disc_stroke = if state.palette.surface.r < 128 {
                    NSColor::colorWithRed_green_blue_alpha(1.0, 1.0, 1.0, 0.32)
                } else {
                    NSColor::colorWithRed_green_blue_alpha(0.0, 0.0, 0.0, 0.22)
                };
                disc_stroke.setStroke();
                disc.setLineWidth(0.85);
                disc.stroke();
            }
            StyleOption::MosaicBlockSize(sz) => {
                let selected = style.mosaic_block_size == sz;
                draw_style_chip(
                    &format!("{sz}"),
                    NSRect::new(NSPoint::new(rx, ry), NSSize::new(rw, rh)),
                    selected,
                    hovered,
                    &chip_font,
                    &state.palette,
                );
            }
            StyleOption::BlurSigma(sigma) => {
                let selected = (style.blur_sigma - sigma).abs() < 0.6;
                draw_style_chip(
                    &format!("{}", sigma.round() as i32),
                    NSRect::new(NSPoint::new(rx, ry), NSSize::new(rw, rh)),
                    selected,
                    hovered,
                    &chip_font,
                    &state.palette,
                );
            }
        }
    }
}

fn draw_style_chip(
    label: &str,
    rect: NSRect,
    selected: bool,
    hovered: bool,
    font: &NSFont,
    palette: &HudPalette,
) {
    let pill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 4.0, 4.0);
    let text_color = if selected {
        ns_color(palette.accent).setFill();
        pill.fill();
        ns_color(palette.on_accent)
    } else if hovered {
        ns_color(palette.surface_hover).setFill();
        pill.fill();
        ns_color(palette.ink)
    } else {
        ns_color_with_alpha(palette.border, 0.35).setStroke();
        pill.setLineWidth(1.0);
        pill.stroke();
        ns_color(palette.ink)
    };
    let sz = measure_text(label, font, &text_color);
    let tx = rect.origin.x + (rect.size.width - sz.width) * 0.5;
    let ty = rect.origin.y + (rect.size.height - sz.height) * 0.5;
    draw_text_at(label, tx, ty, font, &text_color);
}

fn draw_dimension_badge(
    state: &OverlayRuntimeState,
    sel: RectI32,
    sx: f64,
    sy: f64,
    view_bounds: NSRect,
) {
    let scale = state
        .session
        .as_ref()
        .map_or(1.0, |s| s.effective_scale_for_rect(&sel));
    let px_w = (f64::from(sel.width) * scale).round().max(1.0) as i32;
    let px_h = (f64::from(sel.height) * scale).round().max(1.0) as i32;
    let mut text = format!("{px_w} \u{00D7} {px_h}");
    if *state.controller.phase() == CapturePhase::HoverSnap
        && let Some(snap) = state.controller.hover_snap()
    {
        let label = if !snap.app_name.is_empty() {
            snap.app_name.as_str()
        } else {
            snap.title.as_str()
        };
        let stack_len = state.controller.snap_stack_len();
        if state.controller.is_window_only_snap() && !label.is_empty() {
            let mode_tag = match state.controller.locale() {
                crate::toolbar::UiLocale::ZhCn => "\u{7a97}\u{53e3}",
                crate::toolbar::UiLocale::En => "Window",
            };
            text = format!("{label} \u{00B7} {px_w} \u{00D7} {px_h} \u{00B7} {mode_tag}");
        } else if !label.is_empty() && stack_len > 1 {
            let idx = state.controller.snap_stack_index() + 1;
            text = format!("{label} \u{00B7} {px_w} \u{00D7} {px_h} \u{00B7} Tab {idx}/{stack_len}");
        } else if !label.is_empty() {
            text = format!("{label} \u{00B7} {px_w} \u{00D7} {px_h}");
        }
    }

    let font = NSFont::monospacedSystemFontOfSize_weight(11.0, unsafe { NSFontWeightMedium });
    let fg = NSColor::whiteColor();
    let text_sz = measure_text(&text, &font, &fg);
    let pad_x = 8.0;
    let pill_w = text_sz.width + pad_x * 2.0;
    let pill_h = 22.0;

    let mut bx = sx.clamp(6.0, (view_bounds.size.width - pill_w - 6.0).max(6.0));
    let mut by = sy - pill_h - 6.0;
    if by < 6.0 {
        by = sy + 6.0;
        bx = (sx + 6.0).clamp(6.0, (view_bounds.size.width - pill_w - 6.0).max(6.0));
    }

    let rect = NSRect::new(NSPoint::new(bx, by), NSSize::new(pill_w, pill_h));
    let pill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 5.0, 5.0);
    NSColor::colorWithRed_green_blue_alpha(0.09, 0.10, 0.12, 0.86).setFill();
    pill.fill();
    NSColor::colorWithRed_green_blue_alpha(1.0, 1.0, 1.0, 0.16).setStroke();
    pill.setLineWidth(0.75);
    pill.stroke();

    draw_text_at(
        &text,
        bx + pad_x,
        by + (pill_h - text_sz.height) * 0.5,
        &font,
        &fg,
    );
}

fn draw_scroll_pick_banner(state: &OverlayRuntimeState, view_bounds: NSRect) {
    let text = match state.controller.locale() {
        crate::toolbar::UiLocale::ZhCn => {
            "\u{6eda}\u{52a8}\u{957f}\u{622a}\u{56fe}\u{ff1a}\u{70b9}\u{51fb}\u{7a97}\u{53e3}\u{6216}\u{62d6}\u{62fd}\u{6846}\u{9009}\u{533a}\u{57df} \u{00B7} Tab \u{5207}\u{6362}\u{5c42}\u{7ea7} \u{00B7} Esc \u{53d6}\u{6d88}"
        }
        crate::toolbar::UiLocale::En => {
            "Scroll Capture: click a window or drag a region \u{00B7} Tab cycle \u{00B7} Esc cancel"
        }
    };
    let font = NSFont::systemFontOfSize_weight(12.5, unsafe { NSFontWeightSemibold });
    let fg = NSColor::whiteColor();
    let sz = measure_text(text, &font, &fg);
    let pad_x = 14.0;
    let pill_w = sz.width + pad_x * 2.0 + 14.0;
    let pill_h = 30.0;
    let bx = ((view_bounds.size.width - pill_w) * 0.5).max(8.0);
    let by = 46.0;

    let rect = NSRect::new(NSPoint::new(bx, by), NSSize::new(pill_w, pill_h));
    let pill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 8.0, 8.0);
    NSColor::colorWithRed_green_blue_alpha(0.08, 0.10, 0.12, 0.90).setFill();
    pill.fill();
    ns_color_with_alpha(ColorRgba::rgba(0x10, 0xB9, 0x81, 0xFF), 0.72).setStroke();
    pill.setLineWidth(1.2);
    pill.stroke();

    // Emerald live status dot.
    let dot = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
        NSPoint::new(bx + 11.0, by + (pill_h - 7.0) * 0.5),
        NSSize::new(7.0, 7.0),
    ));
    ns_color(ColorRgba::rgba(0x10, 0xB9, 0x81, 0xFF)).setFill();
    dot.fill();

    draw_text_at(
        text,
        bx + 24.0,
        by + (pill_h - sz.height) * 0.5,
        &font,
        &fg,
    );
}

fn draw_button_tooltip(
    btn: &ToolbarButton,
    layout: &ToolbarLayout,
    vb: RectI32,
    view_bounds: NSRect,
) {
    let shortcut = format_macos_shortcut(btn.shortcut);
    let label = if shortcut.is_empty() {
        btn.label.clone()
    } else {
        format!("{} ({shortcut})", btn.label)
    };
    let font = NSFont::systemFontOfSize_weight(11.0, unsafe { NSFontWeightMedium });
    let fg = NSColor::whiteColor();
    let text_sz = measure_text(&label, &font, &fg);
    let pad_x = 8.0;
    let pill_w = text_sz.width + pad_x * 2.0;
    let pill_h = 22.0;

    let btn_cx = f64::from(btn.rect.x - vb.x) + f64::from(btn.rect.width) * 0.5;
    let bar_top = f64::from(layout.main_bar.y - vb.y);
    let bar_bottom = bar_top + f64::from(layout.main_bar.height);

    // Anchor tooltip on the free side of main_bar (avoiding overlap with style_bar).
    let mut ty = match layout.placement {
        ToolbarPlacement::BelowSelection => bar_top - pill_h - 6.0,
        ToolbarPlacement::AboveSelection | ToolbarPlacement::InsideBottomRight => bar_bottom + 6.0,
    };
    if ty < 6.0 {
        ty = bar_bottom + 6.0;
    } else if ty + pill_h > view_bounds.size.height - 6.0 {
        ty = (bar_top - pill_h - 6.0).max(6.0);
    }
    let tx = (btn_cx - pill_w * 0.5).clamp(6.0, (view_bounds.size.width - pill_w - 6.0).max(6.0));

    let rect = NSRect::new(NSPoint::new(tx, ty), NSSize::new(pill_w, pill_h));
    let pill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 5.0, 5.0);
    NSColor::colorWithRed_green_blue_alpha(0.09, 0.10, 0.12, 0.90).setFill();
    pill.fill();
    NSColor::colorWithRed_green_blue_alpha(1.0, 1.0, 1.0, 0.16).setStroke();
    pill.setLineWidth(0.75);
    pill.stroke();

    draw_text_at(
        &label,
        tx + pad_x,
        ty + (pill_h - text_sz.height) * 0.5,
        &font,
        &fg,
    );
}

fn format_macos_shortcut(raw: &str) -> String {
    match raw {
        "Ctrl+Z" => "\u{2318}Z".to_string(),
        "Ctrl+Shift+Z" => "\u{21E7}\u{2318}Z".to_string(),
        other => other.to_string(),
    }
}

fn draw_loupe_hud(state: &OverlayRuntimeState, vb: RectI32, view_bounds: NSRect) {
    let cursor = state.controller.cursor_pos();
    let Some(frame) = state
        .session
        .as_ref()
        .and_then(|session| session.frame_at_point(cursor))
    else {
        return;
    };
    let px_x = ((f64::from(cursor.x - frame.display.bounds.x) * frame.effective_scale_x()).round()
        as i32)
        .max(0);
    let px_y = ((f64::from(cursor.y - frame.display.bounds.y) * frame.effective_scale_y()).round()
        as i32)
        .max(0);
    let sample = MagnifierSampler::sample(&frame.buffer, PointI32::new(px_x, px_y), 13);

    let cell = 10.0;
    let grid_px = cell * (sample.grid_size as f64);
    let info_h = 44.0;
    let card_w = grid_px;
    let card_h = grid_px + info_h;

    let mut lx = f64::from(cursor.x - vb.x) + 20.0;
    let mut ly = f64::from(cursor.y - vb.y) + 20.0;
    if lx + card_w > view_bounds.size.width - 10.0 {
        lx = f64::from(cursor.x - vb.x) - card_w - 20.0;
    }
    if ly + card_h > view_bounds.size.height - 10.0 {
        ly = f64::from(cursor.y - vb.y) - card_h - 20.0;
    }
    lx = lx.clamp(8.0, (view_bounds.size.width - card_w - 8.0).max(8.0));
    ly = ly.clamp(8.0, (view_bounds.size.height - card_h - 8.0).max(8.0));

    let card_rect = NSRect::new(NSPoint::new(lx, ly), NSSize::new(card_w, card_h));
    let card_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(card_rect, 8.0, 8.0);

    NSGraphicsContext::saveGraphicsState_class();
    card_path.addClip();

    // Dark HUD card base.
    NSColor::colorWithRed_green_blue_alpha(0.09, 0.10, 0.12, 0.92).setFill();
    NSBezierPath::fillRect(card_rect);

    // Magnified pixel grid.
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

    // Subtle pixel gridlines.
    NSColor::colorWithRed_green_blue_alpha(1.0, 1.0, 1.0, 0.08).setStroke();
    let grid_lines = NSBezierPath::bezierPath();
    grid_lines.setLineWidth(0.5);
    for i in 1..sample.grid_size {
        let offset = (i as f64) * cell;
        grid_lines.moveToPoint(NSPoint::new(lx + offset, ly));
        grid_lines.lineToPoint(NSPoint::new(lx + offset, ly + grid_px));
        grid_lines.moveToPoint(NSPoint::new(lx, ly + offset));
        grid_lines.lineToPoint(NSPoint::new(lx + grid_px, ly + offset));
    }
    grid_lines.stroke();

    // Crosshair bands & highlighted center pixel cell.
    let mid = (sample.grid_size / 2) as f64;
    let mid_x = lx + mid * cell;
    let mid_y = ly + mid * cell;
    ns_color_with_alpha(state.palette.accent, 0.28).setFill();
    NSBezierPath::fillRect(NSRect::new(NSPoint::new(mid_x, ly), NSSize::new(cell, grid_px)));
    NSBezierPath::fillRect(NSRect::new(NSPoint::new(lx, mid_y), NSSize::new(grid_px, cell)));

    // Re-fill true center pixel cleanly so crosshair tint never distorts center color.
    let center_color = sample
        .pixel_at(sample.grid_size / 2, sample.grid_size / 2)
        .unwrap_or(ColorRgba::rgba(0, 0, 0, 255));
    ns_color(center_color).setFill();
    NSBezierPath::fillRect(NSRect::new(NSPoint::new(mid_x, mid_y), NSSize::new(cell, cell)));

    NSColor::whiteColor().setStroke();
    let center_box = NSBezierPath::bezierPathWithRect(NSRect::new(
        NSPoint::new(mid_x + 0.5, mid_y + 0.5),
        NSSize::new(cell - 1.0, cell - 1.0),
    ));
    center_box.setLineWidth(1.5);
    center_box.stroke();

    // Divider between pixel grid and color readout footer.
    NSColor::colorWithRed_green_blue_alpha(1.0, 1.0, 1.0, 0.14).setStroke();
    let sep = NSBezierPath::bezierPath();
    sep.setLineWidth(1.0);
    sep.moveToPoint(NSPoint::new(lx, ly + grid_px + 0.5));
    sep.lineToPoint(NSPoint::new(lx + card_w, ly + grid_px + 0.5));
    sep.stroke();

    // Info footer Row 1: color swatch + #HEX + pixel coordinate.
    let info_y = ly + grid_px;
    let swatch_rect = NSRect::new(NSPoint::new(lx + 8.0, info_y + 8.0), NSSize::new(11.0, 11.0));
    let swatch_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(swatch_rect, 2.5, 2.5);
    ns_color(center_color).setFill();
    swatch_path.fill();
    NSColor::colorWithRed_green_blue_alpha(1.0, 1.0, 1.0, 0.65).setStroke();
    swatch_path.setLineWidth(0.75);
    swatch_path.stroke();

    let hex_font = NSFont::monospacedSystemFontOfSize_weight(10.5, unsafe { NSFontWeightSemibold });
    let fg = NSColor::whiteColor();
    let hex_str = state.controller.hovered_hex_color();
    draw_text_at(hex_str, lx + 24.0, info_y + 6.5, &hex_font, &fg);

    // Info footer Row 2: localized copy-color hint.
    let hint_font = NSFont::systemFontOfSize(9.5);
    let muted = NSColor::colorWithRed_green_blue_alpha(1.0, 1.0, 1.0, 0.66);
    let hint = &hud_labels(state.controller.locale()).hint_copy_color;
    draw_text_at(hint, lx + 8.0, info_y + 24.0, &hint_font, &muted);

    NSGraphicsContext::restoreGraphicsState_class();

    // Crisp outer card border.
    NSColor::colorWithRed_green_blue_alpha(1.0, 1.0, 1.0, 0.22).setStroke();
    card_path.setLineWidth(1.0);
    card_path.stroke();
}

fn build_live_preview_op(controller: &CaptureController) -> Option<AnnotationOp> {
    let pts = controller.drawing_points();
    if pts.is_empty() {
        return None;
    }
    let first = *pts.first()?;
    let last = *pts.last()?;
    let bounds = RectI32::from_points(first, last);
    let style = controller.tool_style().clone();

    match controller.active_tool() {
        AnnotationTool::Rect if bounds.width >= 1 && bounds.height >= 1 => Some(AnnotationOp::Rect {
            id: AnnotationId(0),
            bounds,
            style,
        }),
        AnnotationTool::Ellipse if bounds.width >= 1 && bounds.height >= 1 => {
            Some(AnnotationOp::Ellipse {
                id: AnnotationId(0),
                bounds,
                style,
            })
        }
        AnnotationTool::Arrow if first != last => Some(AnnotationOp::Arrow {
            id: AnnotationId(0),
            start: PointF32::new(first.x as f32, first.y as f32),
            end: PointF32::new(last.x as f32, last.y as f32),
            style,
        }),
        AnnotationTool::Line if first != last => Some(AnnotationOp::Line {
            id: AnnotationId(0),
            start: PointF32::new(first.x as f32, first.y as f32),
            end: PointF32::new(last.x as f32, last.y as f32),
            style,
        }),
        AnnotationTool::Freehand if pts.len() >= 2 => Some(AnnotationOp::Freehand {
            id: AnnotationId(0),
            points: pts
                .iter()
                .map(|p| PointF32::new(p.x as f32, p.y as f32))
                .collect(),
            style,
        }),
        AnnotationTool::Highlighter if pts.len() >= 2 => {
            let mut hl = style;
            hl.opacity = 0.45;
            hl.stroke_width = (hl.stroke_width * 4.0).max(14.0);
            Some(AnnotationOp::Highlighter {
                id: AnnotationId(0),
                points: pts
                    .iter()
                    .map(|p| PointF32::new(p.x as f32, p.y as f32))
                    .collect(),
                style: hl,
            })
        }
        AnnotationTool::Mosaic if bounds.width >= 2 && bounds.height >= 2 => {
            Some(AnnotationOp::Mosaic {
                id: AnnotationId(0),
                bounds,
                block_size: style.mosaic_block_size,
            })
        }
        AnnotationTool::Blur if bounds.width >= 2 && bounds.height >= 2 => {
            Some(AnnotationOp::Blur {
                id: AnnotationId(0),
                bounds,
                sigma: style.blur_sigma,
            })
        }
        _ => None,
    }
}

fn draw_vector_op_preview(
    session: Option<&CaptureSession>,
    selection: RectI32,
    op: &AnnotationOp,
    ox: f64,
    oy: f64,
) {
    match op {
        AnnotationOp::Rect { bounds, style, .. } => {
            ns_color_with_alpha(style.color, f64::from(style.opacity)).setStroke();
            let p = NSBezierPath::bezierPathWithRect(NSRect::new(
                NSPoint::new(ox + f64::from(bounds.x), oy + f64::from(bounds.y)),
                NSSize::new(f64::from(bounds.width), f64::from(bounds.height)),
            ));
            p.setLineWidth(f64::from(style.stroke_width));
            p.setLineJoinStyle(NSLineJoinStyle::Round);
            p.stroke();
        }
        AnnotationOp::Ellipse { bounds, style, .. } => {
            ns_color_with_alpha(style.color, f64::from(style.opacity)).setStroke();
            let p = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(ox + f64::from(bounds.x), oy + f64::from(bounds.y)),
                NSSize::new(f64::from(bounds.width), f64::from(bounds.height)),
            ));
            p.setLineWidth(f64::from(style.stroke_width));
            p.stroke();
        }
        AnnotationOp::Line {
            start, end, style, ..
        } => {
            ns_color_with_alpha(style.color, f64::from(style.opacity)).setStroke();
            let p = NSBezierPath::bezierPath();
            p.setLineWidth(f64::from(style.stroke_width));
            p.setLineCapStyle(NSLineCapStyle::Round);
            p.moveToPoint(NSPoint::new(ox + f64::from(start.x), oy + f64::from(start.y)));
            p.lineToPoint(NSPoint::new(ox + f64::from(end.x), oy + f64::from(end.y)));
            p.stroke();
        }
        AnnotationOp::Arrow {
            start, end, style, ..
        } => {
            let x1 = ox + f64::from(start.x);
            let y1 = oy + f64::from(start.y);
            let x2 = ox + f64::from(end.x);
            let y2 = oy + f64::from(end.y);
            let sw = f64::from(style.stroke_width).max(2.0);
            let color = ns_color_with_alpha(style.color, f64::from(style.opacity));
            color.setStroke();
            color.setFill();

            let angle = (y2 - y1).atan2(x2 - x1);
            let head_len = (sw * 4.2).clamp(11.0, 26.0);
            let head_angle = PI / 6.5;

            let shaft_end_x = x2 - head_len * 0.65 * angle.cos();
            let shaft_end_y = y2 - head_len * 0.65 * angle.sin();
            let shaft = NSBezierPath::bezierPath();
            shaft.setLineWidth(sw);
            shaft.setLineCapStyle(NSLineCapStyle::Round);
            shaft.moveToPoint(NSPoint::new(x1, y1));
            shaft.lineToPoint(NSPoint::new(shaft_end_x, shaft_end_y));
            shaft.stroke();

            let head = NSBezierPath::bezierPath();
            head.moveToPoint(NSPoint::new(x2, y2));
            head.lineToPoint(NSPoint::new(
                x2 - head_len * (angle - head_angle).cos(),
                y2 - head_len * (angle - head_angle).sin(),
            ));
            head.lineToPoint(NSPoint::new(
                x2 - head_len * (angle + head_angle).cos(),
                y2 - head_len * (angle + head_angle).sin(),
            ));
            head.closePath();
            head.fill();
        }
        AnnotationOp::Freehand { points, style, .. }
        | AnnotationOp::Highlighter { points, style, .. } => {
            if points.len() >= 2 {
                ns_color_with_alpha(style.color, f64::from(style.opacity)).setStroke();
                let p = NSBezierPath::bezierPath();
                p.setLineWidth(f64::from(style.stroke_width));
                p.setLineCapStyle(NSLineCapStyle::Round);
                p.setLineJoinStyle(NSLineJoinStyle::Round);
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
            number,
            radius,
            style,
            ..
        } => {
            let r = f64::from(*radius);
            let cx = ox + f64::from(center.x);
            let cy = oy + f64::from(center.y);
            let circle = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(cx - r, cy - r),
                NSSize::new(r * 2.0, r * 2.0),
            ));
            ns_color(style.color).setFill();
            circle.fill();
            NSColor::whiteColor().setStroke();
            circle.setLineWidth(1.5);
            circle.stroke();

            let num_str = number.to_string();
            let font = NSFont::boldSystemFontOfSize((r * 1.0).clamp(11.0, 18.0));
            let fg = NSColor::whiteColor();
            let sz = measure_text(&num_str, &font, &fg);
            draw_text_at(&num_str, cx - sz.width * 0.5, cy - sz.height * 0.5, &font, &fg);
        }
        AnnotationOp::Text {
            origin,
            text,
            style,
            ..
        } => {
            if !text.is_empty() {
                let font = NSFont::systemFontOfSize_weight(
                    f64::from(style.font_size).clamp(12.0, 48.0),
                    unsafe { NSFontWeightMedium },
                );
                let fg = ns_color_with_alpha(style.color, f64::from(style.opacity));
                draw_text_at(
                    text,
                    ox + f64::from(origin.x),
                    oy + f64::from(origin.y),
                    &font,
                    &fg,
                );
            }
        }
        AnnotationOp::Mosaic {
            bounds, block_size, ..
        } => {
            draw_sampled_mosaic_preview(session, selection, *bounds, (*block_size).max(4), ox, oy);
        }
        AnnotationOp::Blur { bounds, sigma, .. } => {
            let cell = (sigma.round() as u32).clamp(4, 16);
            draw_sampled_mosaic_preview(session, selection, *bounds, cell, ox, oy);
        }
    }
}

fn draw_sampled_mosaic_preview(
    session: Option<&CaptureSession>,
    selection: RectI32,
    bounds: RectI32,
    block_size: u32,
    ox: f64,
    oy: f64,
) {
    let bx = ox + f64::from(bounds.x);
    let by = oy + f64::from(bounds.y);
    let bw = f64::from(bounds.width);
    let bh = f64::from(bounds.height);

    if let Some(frame) = session.and_then(|s| {
        let mid = PointI32::new(
            selection.x + bounds.x + bounds.width / 2,
            selection.y + bounds.y + bounds.height / 2,
        );
        s.frame_at_point(mid)
    }) {
        draw_frame_blocks(frame, selection, bounds, block_size as f64, ox, oy);
    } else {
        NSColor::colorWithRed_green_blue_alpha(0.5, 0.5, 0.5, 0.55).setFill();
        NSBezierPath::fillRect(NSRect::new(NSPoint::new(bx, by), NSSize::new(bw, bh)));
    }
}

fn draw_frame_blocks(
    frame: &DisplayFrame,
    selection: RectI32,
    bounds: RectI32,
    block_pt: f64,
    ox: f64,
    oy: f64,
) {
    // Keep live preview responsive even on large rectangles.
    let step = block_pt.max(6.0);
    let sx = frame.effective_scale_x();
    let sy = frame.effective_scale_y();
    let max_x = frame.buffer.width().saturating_sub(1);
    let max_y = frame.buffer.height().saturating_sub(1);

    let mut y = 0.0;
    while y < f64::from(bounds.height) {
        let cell_h = step.min(f64::from(bounds.height) - y);
        let sample_vy = f64::from(selection.y + bounds.y) + y + cell_h * 0.5;
        let py = (((sample_vy - f64::from(frame.display.bounds.y)) * sy).round() as i64)
            .clamp(0, i64::from(max_y)) as u32;

        let mut x = 0.0;
        while x < f64::from(bounds.width) {
            let cell_w = step.min(f64::from(bounds.width) - x);
            let sample_vx = f64::from(selection.x + bounds.x) + x + cell_w * 0.5;
            let px = (((sample_vx - f64::from(frame.display.bounds.x)) * sx).round() as i64)
                .clamp(0, i64::from(max_x)) as u32;
            if let Some([r, g, b, a]) = frame.buffer.get_pixel(px, py) {
                ns_color(ColorRgba::rgba(r, g, b, a)).setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(ox + f64::from(bounds.x) + x, oy + f64::from(bounds.y) + y),
                    NSSize::new(cell_w, cell_h),
                ));
            }
            x += step;
        }
        y += step;
    }
}

fn draw_toolbar_icon(
    action: ToolbarAction,
    cx: f64,
    cy: f64,
    color: &NSColor,
    inverted: bool,
    palette: &HudPalette,
) {
    color.setStroke();
    color.setFill();

    let stroke_path = |p: &NSBezierPath, width: f64| {
        p.setLineWidth(width);
        p.setLineCapStyle(NSLineCapStyle::Round);
        p.setLineJoinStyle(NSLineJoinStyle::Round);
        p.stroke();
    };

    match action {
        ToolbarAction::SelectTool(AnnotationTool::Rect) => {
            let p = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                NSRect::new(NSPoint::new(cx - 7.0, cy - 5.5), NSSize::new(14.0, 11.0)),
                1.6,
                1.6,
            );
            stroke_path(&p, 1.6);
        }
        ToolbarAction::SelectTool(AnnotationTool::Ellipse) => {
            let p = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(cx - 7.5, cy - 5.5),
                NSSize::new(15.0, 11.0),
            ));
            stroke_path(&p, 1.6);
        }
        ToolbarAction::SelectTool(AnnotationTool::Arrow) => {
            let p = NSBezierPath::bezierPath();
            p.moveToPoint(NSPoint::new(cx - 6.0, cy + 5.5));
            p.lineToPoint(NSPoint::new(cx + 5.5, cy - 5.5));
            p.moveToPoint(NSPoint::new(cx + 0.5, cy - 5.5));
            p.lineToPoint(NSPoint::new(cx + 5.5, cy - 5.5));
            p.lineToPoint(NSPoint::new(cx + 5.5, cy - 0.5));
            stroke_path(&p, 1.6);
        }
        ToolbarAction::SelectTool(AnnotationTool::Line) => {
            let p = NSBezierPath::bezierPath();
            p.moveToPoint(NSPoint::new(cx - 6.5, cy + 5.5));
            p.lineToPoint(NSPoint::new(cx + 6.5, cy - 5.5));
            stroke_path(&p, 1.7);
        }
        ToolbarAction::SelectTool(AnnotationTool::Freehand) => {
            let p = NSBezierPath::bezierPath();
            p.moveToPoint(NSPoint::new(cx - 6.0, cy + 6.0));
            p.lineToPoint(NSPoint::new(cx - 4.8, cy + 1.8));
            p.lineToPoint(NSPoint::new(cx + 3.2, cy - 6.2));
            p.lineToPoint(NSPoint::new(cx + 6.2, cy - 3.2));
            p.lineToPoint(NSPoint::new(cx - 1.8, cy + 4.8));
            p.closePath();
            stroke_path(&p, 1.45);
        }
        ToolbarAction::SelectTool(AnnotationTool::Highlighter) => {
            let body = NSBezierPath::bezierPath();
            body.moveToPoint(NSPoint::new(cx - 5.5, cy + 2.5));
            body.lineToPoint(NSPoint::new(cx + 2.0, cy - 5.5));
            body.lineToPoint(NSPoint::new(cx + 5.8, cy - 1.8));
            body.lineToPoint(NSPoint::new(cx - 1.5, cy + 5.5));
            body.closePath();
            stroke_path(&body, 1.45);

            let line = NSBezierPath::bezierPath();
            line.moveToPoint(NSPoint::new(cx - 6.5, cy + 6.8));
            line.lineToPoint(NSPoint::new(cx + 5.5, cy + 6.8));
            stroke_path(&line, 2.0);
        }
        ToolbarAction::SelectTool(AnnotationTool::Text) => {
            let p = NSBezierPath::bezierPath();
            p.moveToPoint(NSPoint::new(cx - 6.0, cy - 4.5));
            p.lineToPoint(NSPoint::new(cx - 6.0, cy - 6.0));
            p.lineToPoint(NSPoint::new(cx + 6.0, cy - 6.0));
            p.lineToPoint(NSPoint::new(cx + 6.0, cy - 4.5));
            p.moveToPoint(NSPoint::new(cx, cy - 6.0));
            p.lineToPoint(NSPoint::new(cx, cy + 6.2));
            p.moveToPoint(NSPoint::new(cx - 3.0, cy + 6.2));
            p.lineToPoint(NSPoint::new(cx + 3.0, cy + 6.2));
            stroke_path(&p, 1.65);
        }
        ToolbarAction::SelectTool(AnnotationTool::Mosaic) => {
            let cell = 3.6;
            let gap = 1.0;
            let start_x = cx - (cell * 3.0 + gap * 2.0) * 0.5;
            let start_y = cy - (cell * 3.0 + gap * 2.0) * 0.5;
            for r in 0..3 {
                for c in 0..3 {
                    let rx = start_x + (c as f64) * (cell + gap);
                    let ry = start_y + (r as f64) * (cell + gap);
                    let sq = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                        NSRect::new(NSPoint::new(rx, ry), NSSize::new(cell, cell)),
                        0.6,
                        0.6,
                    );
                    if (r + c) % 2 == 0 {
                        color.setFill();
                    } else if inverted {
                        NSColor::colorWithRed_green_blue_alpha(1.0, 1.0, 1.0, 0.35).setFill();
                    } else {
                        ns_color_with_alpha(palette.ink, 0.25).setFill();
                    }
                    sq.fill();
                }
            }
        }
        ToolbarAction::SelectTool(AnnotationTool::Blur) => {
            // Classic droplet outline representing Gaussian blur.
            let drop = NSBezierPath::bezierPath();
            drop.moveToPoint(NSPoint::new(cx, cy - 6.8));
            drop.curveToPoint_controlPoint1_controlPoint2(
                NSPoint::new(cx + 5.6, cy + 1.4),
                NSPoint::new(cx + 4.0, cy - 2.4),
                NSPoint::new(cx + 5.8, cy - 0.6),
            );
            drop.curveToPoint_controlPoint1_controlPoint2(
                NSPoint::new(cx, cy + 6.8),
                NSPoint::new(cx + 5.4, cy + 4.8),
                NSPoint::new(cx + 3.0, cy + 6.8),
            );
            drop.curveToPoint_controlPoint1_controlPoint2(
                NSPoint::new(cx - 5.6, cy + 1.4),
                NSPoint::new(cx - 3.0, cy + 6.8),
                NSPoint::new(cx - 5.4, cy + 4.8),
            );
            drop.curveToPoint_controlPoint1_controlPoint2(
                NSPoint::new(cx, cy - 6.8),
                NSPoint::new(cx - 5.8, cy - 0.6),
                NSPoint::new(cx - 4.0, cy - 2.4),
            );
            drop.closePath();
            stroke_path(&drop, 1.55);

            let dot = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(cx - 2.0, cy + 0.5),
                NSSize::new(4.0, 4.0),
            ));
            if inverted {
                NSColor::colorWithRed_green_blue_alpha(1.0, 1.0, 1.0, 0.45).setFill();
            } else {
                ns_color_with_alpha(palette.ink, 0.35).setFill();
            }
            dot.fill();
        }
        ToolbarAction::SelectTool(AnnotationTool::StepBadge) => {
            let circle = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(cx - 6.8, cy - 6.8),
                NSSize::new(13.6, 13.6),
            ));
            stroke_path(&circle, 1.5);
            let font = NSFont::boldSystemFontOfSize(9.5);
            let sz = measure_text("1", &font, color);
            draw_text_at("1", cx - sz.width * 0.5, cy - sz.height * 0.5, &font, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::Select) => {
            let p = NSBezierPath::bezierPath();
            p.moveToPoint(NSPoint::new(cx - 4.0, cy - 6.0));
            p.lineToPoint(NSPoint::new(cx - 4.0, cy + 5.5));
            p.lineToPoint(NSPoint::new(cx + 0.5, cy + 2.0));
            p.lineToPoint(NSPoint::new(cx + 5.0, cy + 2.0));
            p.closePath();
            stroke_path(&p, 1.5);
        }
        ToolbarAction::Undo => {
            let p = NSBezierPath::bezierPath();
            p.moveToPoint(NSPoint::new(cx - 3.2, cy - 5.5));
            p.lineToPoint(NSPoint::new(cx - 6.8, cy - 2.0));
            p.lineToPoint(NSPoint::new(cx - 3.2, cy + 1.5));
            p.moveToPoint(NSPoint::new(cx - 6.2, cy - 2.0));
            p.lineToPoint(NSPoint::new(cx + 2.2, cy - 2.0));
            p.curveToPoint_controlPoint1_controlPoint2(
                NSPoint::new(cx + 2.2, cy + 5.5),
                NSPoint::new(cx + 6.8, cy - 2.0),
                NSPoint::new(cx + 6.8, cy + 5.5),
            );
            p.lineToPoint(NSPoint::new(cx - 2.5, cy + 5.5));
            stroke_path(&p, 1.55);
        }
        ToolbarAction::Redo => {
            let p = NSBezierPath::bezierPath();
            p.moveToPoint(NSPoint::new(cx + 3.2, cy - 5.5));
            p.lineToPoint(NSPoint::new(cx + 6.8, cy - 2.0));
            p.lineToPoint(NSPoint::new(cx + 3.2, cy + 1.5));
            p.moveToPoint(NSPoint::new(cx + 6.2, cy - 2.0));
            p.lineToPoint(NSPoint::new(cx - 2.2, cy - 2.0));
            p.curveToPoint_controlPoint1_controlPoint2(
                NSPoint::new(cx - 2.2, cy + 5.5),
                NSPoint::new(cx - 6.8, cy - 2.0),
                NSPoint::new(cx - 6.8, cy + 5.5),
            );
            p.lineToPoint(NSPoint::new(cx + 2.5, cy + 5.5));
            stroke_path(&p, 1.55);
        }
        ToolbarAction::Ocr => {
            // Scan frame corners + text lines.
            let p = NSBezierPath::bezierPath();
            // Top-left
            p.moveToPoint(NSPoint::new(cx - 6.5, cy - 3.0));
            p.lineToPoint(NSPoint::new(cx - 6.5, cy - 6.5));
            p.lineToPoint(NSPoint::new(cx - 3.0, cy - 6.5));
            // Top-right
            p.moveToPoint(NSPoint::new(cx + 3.0, cy - 6.5));
            p.lineToPoint(NSPoint::new(cx + 6.5, cy - 6.5));
            p.lineToPoint(NSPoint::new(cx + 6.5, cy - 3.0));
            // Bottom-left
            p.moveToPoint(NSPoint::new(cx - 6.5, cy + 3.0));
            p.lineToPoint(NSPoint::new(cx - 6.5, cy + 6.5));
            p.lineToPoint(NSPoint::new(cx - 3.0, cy + 6.5));
            // Bottom-right
            p.moveToPoint(NSPoint::new(cx + 3.0, cy + 6.5));
            p.lineToPoint(NSPoint::new(cx + 6.5, cy + 6.5));
            p.lineToPoint(NSPoint::new(cx + 6.5, cy + 3.0));
            // Inner text bars
            p.moveToPoint(NSPoint::new(cx - 3.5, cy - 1.5));
            p.lineToPoint(NSPoint::new(cx + 3.5, cy - 1.5));
            p.moveToPoint(NSPoint::new(cx - 3.5, cy + 2.0));
            p.lineToPoint(NSPoint::new(cx + 2.0, cy + 2.0));
            stroke_path(&p, 1.45);
        }
        ToolbarAction::ScrollCapture => {
            // Document outline + downward scroll arrow.
            let frame = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                NSRect::new(NSPoint::new(cx - 5.5, cy - 6.5), NSSize::new(11.0, 10.5)),
                1.5,
                1.5,
            );
            stroke_path(&frame, 1.45);
            let arrow = NSBezierPath::bezierPath();
            arrow.moveToPoint(NSPoint::new(cx, cy - 2.5));
            arrow.lineToPoint(NSPoint::new(cx, cy + 6.8));
            arrow.moveToPoint(NSPoint::new(cx - 2.8, cy + 4.2));
            arrow.lineToPoint(NSPoint::new(cx, cy + 6.8));
            arrow.lineToPoint(NSPoint::new(cx + 2.8, cy + 4.2));
            stroke_path(&arrow, 1.5);
        }
        ToolbarAction::Record => {
            let ring = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(cx - 6.8, cy - 6.8),
                NSSize::new(13.6, 13.6),
            ));
            stroke_path(&ring, 1.5);
            let dot = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(cx - 3.2, cy - 3.2),
                NSSize::new(6.4, 6.4),
            ));
            ns_color(palette.danger).setFill();
            dot.fill();
        }
        ToolbarAction::Pin => {
            // Classic 45-degree pushpin glyph.
            let p = NSBezierPath::bezierPath();
            // Pin cap top-right
            p.moveToPoint(NSPoint::new(cx + 1.0, cy - 6.5));
            p.lineToPoint(NSPoint::new(cx + 6.5, cy - 1.0));
            // Pin body tapering to collar
            p.moveToPoint(NSPoint::new(cx + 2.5, cy - 5.0));
            p.lineToPoint(NSPoint::new(cx - 1.5, cy - 1.0));
            p.moveToPoint(NSPoint::new(cx + 5.0, cy - 2.5));
            p.lineToPoint(NSPoint::new(cx + 1.0, cy + 1.5));
            // Collar bar
            p.moveToPoint(NSPoint::new(cx - 3.5, cy - 2.5));
            p.lineToPoint(NSPoint::new(cx + 2.5, cy + 3.5));
            // Needle tip
            p.moveToPoint(NSPoint::new(cx - 0.5, cy + 0.5));
            p.lineToPoint(NSPoint::new(cx - 6.2, cy + 6.2));
            stroke_path(&p, 1.55);
        }
        ToolbarAction::Save => {
            let p = NSBezierPath::bezierPath();
            // Downward arrow
            p.moveToPoint(NSPoint::new(cx, cy - 6.2));
            p.lineToPoint(NSPoint::new(cx, cy + 2.2));
            p.moveToPoint(NSPoint::new(cx - 3.2, cy - 0.8));
            p.lineToPoint(NSPoint::new(cx, cy + 2.4));
            p.lineToPoint(NSPoint::new(cx + 3.2, cy - 0.8));
            // Bottom tray
            p.moveToPoint(NSPoint::new(cx - 6.2, cy + 2.5));
            p.lineToPoint(NSPoint::new(cx - 6.2, cy + 5.8));
            p.lineToPoint(NSPoint::new(cx + 6.2, cy + 5.8));
            p.lineToPoint(NSPoint::new(cx + 6.2, cy + 2.5));
            stroke_path(&p, 1.55);
        }
        ToolbarAction::Cancel => {
            let p = NSBezierPath::bezierPath();
            p.moveToPoint(NSPoint::new(cx - 4.8, cy - 4.8));
            p.lineToPoint(NSPoint::new(cx + 4.8, cy + 4.8));
            p.moveToPoint(NSPoint::new(cx + 4.8, cy - 4.8));
            p.lineToPoint(NSPoint::new(cx - 4.8, cy + 4.8));
            stroke_path(&p, 1.75);
        }
        ToolbarAction::Copy => {
            let p = NSBezierPath::bezierPath();
            p.moveToPoint(NSPoint::new(cx - 5.5, cy + 0.5));
            p.lineToPoint(NSPoint::new(cx - 1.5, cy + 4.5));
            p.lineToPoint(NSPoint::new(cx + 5.8, cy - 4.2));
            stroke_path(&p, 2.0);
        }
    }
}
