//! Native Win32 anti-aliased PixPin-grade capture HUD renderer (`tiny-skia` + GDI ClearType).
//!
//! Renders into a double-buffered 32-bit DIB section for flicker-free 120Hz updates:
//! - Multi-monitor frozen desktop composite backdrop
//! - Translucent dark scrim with smoothly morphing selection cutout
//! - Live + committed non-destructive vector annotations via `pinex_canvas`
//! - 19-icon Fluent 02-fluent-win11 floating toolbar + secondary style bar + tooltips
//! - PixPin magnifier loupe + `#HEX` inspector card and top scroll-pick banner
//! - Crisp ClearType bilingual text via Win32 GDI `DrawTextW`

#![cfg(target_os = "windows")]

use std::ffi::c_void;
use std::mem::size_of;

use pinex_canvas::doc::{AnnotationId, AnnotationOp, AnnotationTool, ColorRgba, PointF32};
use pinex_canvas::loupe::MagnifierSampler;
use pinex_canvas::render::render_annotated;
use pinex_capture::{CaptureSession, DisplayFrame, SnapCandidate, VisualSnapIndex};
use pinex_core::geometry::{PointI32, RectI32};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PixmapMut, Rect, Stroke,
    Transform,
};
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, DIB_RGB_COLORS, DEFAULT_CHARSET,
    DEFAULT_PITCH, DeleteDC, DeleteObject, DrawTextW, DT_CENTER, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, FF_SWISS, FW_MEDIUM, FW_SEMIBOLD, HDC, HFONT, HGDIOBJ,
    OUT_DEFAULT_PRECIS, SRCCOPY, SelectObject, SetBkMode, SetDIBitsToDevice, SetTextColor,
    TRANSPARENT,
};
use windows::core::PCWSTR;

use crate::state::{CaptureController, CapturePhase, resize_handle_centers};
use crate::toolbar::{
    HudPalette, StyleOption, ToolbarAction, ToolbarButton, ToolbarLayout, ToolbarPlacement,
    UiLocale, hud_labels,
};

/// Shared runtime state held by the Win32 capture overlay HWND.
pub(crate) struct OverlayWindowState {
    pub controller: CaptureController,
    pub session: Option<CaptureSession>,
    pub visual_snap: Option<VisualSnapIndex>,
    pub backdrop_rgba: Vec<u8>,
    pub backdrop_w: u32,
    pub backdrop_h: u32,
    pub scratch_bgra: Vec<u8>,
    pub palette: HudPalette,
    pub edit_hwnd: Option<windows::Win32::Foundation::HWND>,
    pub callback: Option<crate::events::NativeUiCallback>,
    pub hovered_action: Option<ToolbarAction>,
    pub hovered_style_index: Option<usize>,
    pub last_uia_owner_pid: i32,
    pub last_uia_elements: Vec<SnapCandidate>,
    pub submitted_uia_gen: u64,
    pub applied_uia_gen: u64,
    pub animated_snap_rect: Option<[f64; 4]>,
    pub last_anim_tick: Option<std::time::Instant>,
    pub timer_active: bool,
    pub uia_worker: Option<crate::windows::overlay::AsyncUiaWorker>,
}

struct PendingText {
    text: String,
    rect: RectI32,
    color: ColorRgba,
    font_px: i32,
    semibold: bool,
    centered: bool,
}

/// Composites all captured display frames into a single virtual-desktop premultiplied RGBA backdrop.
pub(crate) fn build_virtual_backdrop_rgba(session: &CaptureSession) -> (Vec<u8>, u32, u32) {
    let vb = session.virtual_bounds();
    let w = vb.width.max(1) as u32;
    let h = vb.height.max(1) as u32;
    let Some(byte_len) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
    else {
        return (Vec::new(), 0, 0);
    };
    let mut out = vec![0u8; byte_len];
    // Initialize opaque dark background for any non-rectangular multi-monitor gaps.
    for px in out.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }

    for frame in session.frames() {
        blit_display_frame_into_virtual(&mut out, w, h, vb, frame);
    }
    (out, w, h)
}

fn blit_display_frame_into_virtual(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    vb: RectI32,
    frame: &DisplayFrame,
) {
    let src_w = frame.buffer.width();
    let src_h = frame.buffer.height();
    let dw = frame.display.bounds.width.max(0) as u32;
    let dh = frame.display.bounds.height.max(0) as u32;
    if src_w == 0 || src_h == 0 || dw == 0 || dh == 0 {
        return;
    }
    let ox = (frame.display.bounds.x - vb.x).max(0) as u32;
    let oy = (frame.display.bounds.y - vb.y).max(0) as u32;
    let copy_w = dw.min(dst_w.saturating_sub(ox));
    let copy_h = dh.min(dst_h.saturating_sub(oy));
    let src = frame.buffer.pixels();

    if src_w == dw && src_h == dh {
        let row_bytes = (copy_w as usize) * 4;
        for y in 0..copy_h {
            let s_off = ((y as usize) * (src_w as usize)) * 4;
            let d_off = (((oy + y) as usize) * (dst_w as usize) + (ox as usize)) * 4;
            dst[d_off..d_off + row_bytes].copy_from_slice(&src[s_off..s_off + row_bytes]);
        }
    } else {
        let sx = f64::from(src_w) / f64::from(dw);
        let sy = f64::from(src_h) / f64::from(dh);
        for y in 0..copy_h {
            let src_y = ((f64::from(y) * sy).floor() as u32).min(src_h - 1);
            let s_row = (src_y as usize) * (src_w as usize) * 4;
            let d_row = ((oy + y) as usize) * (dst_w as usize) * 4;
            for x in 0..copy_w {
                let src_x = ((f64::from(x) * sx).floor() as u32).min(src_w - 1);
                let s_off = s_row + (src_x as usize) * 4;
                let d_off = d_row + ((ox + x) as usize) * 4;
                dst[d_off..d_off + 4].copy_from_slice(&src[s_off..s_off + 4]);
            }
        }
    }
}

/// Paints the entire PixPin-grade Win32 capture overlay flicker-free into `hdc`.
pub(crate) fn paint_overlay_frame(hdc: HDC, state: &mut OverlayWindowState) {
    let w = state.backdrop_w;
    let h = state.backdrop_h;
    if w == 0 || h == 0 || state.backdrop_rgba.len() != (w as usize) * (h as usize) * 4 {
        return;
    }

    let mut scratch = std::mem::take(&mut state.scratch_bgra);
    if scratch.len() != state.backdrop_rgba.len() {
        scratch.resize(state.backdrop_rgba.len(), 0);
    }
    scratch.copy_from_slice(&state.backdrop_rgba);

    let mut texts: Vec<PendingText> = Vec::with_capacity(12);
    if let Some(mut pixmap) = PixmapMut::from_bytes(&mut scratch, w, h) {
        draw_overlay_vector_hud(&mut pixmap, state, &mut texts);
    }

    // Swizzle premultiplied RGBA -> BGRA for Win32 32-bit BI_RGB DIB.
    for px in scratch.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    state.scratch_bgra = scratch;

    // Double-buffer via an offscreen memory DC so ClearType text + DIB blit atomically.
    let mem_dc = unsafe { CreateCompatibleDC(Some(hdc)) };
    if mem_dc.is_invalid() {
        blit_bgra_dib(hdc, &state.scratch_bgra, w, h);
        return;
    }
    let bmp = unsafe { CreateCompatibleBitmap(hdc, w as i32, h as i32) };
    if bmp.is_invalid() {
        unsafe {
            let _ = DeleteDC(mem_dc);
        }
        blit_bgra_dib(hdc, &state.scratch_bgra, w, h);
        return;
    }

    let prev_bmp = unsafe { SelectObject(mem_dc, HGDIOBJ(bmp.0)) };
    blit_bgra_dib(mem_dc, &state.scratch_bgra, w, h);
    render_pending_texts(mem_dc, &texts);

    unsafe {
        let _ = BitBlt(hdc, 0, 0, w as i32, h as i32, Some(mem_dc), 0, 0, SRCCOPY);
        let _ = SelectObject(mem_dc, prev_bmp);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem_dc);
    }
}

fn blit_bgra_dib(hdc: HDC, bgra: &[u8], w: u32, h: u32) {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let _ = SetDIBitsToDevice(
            hdc,
            0,
            0,
            w,
            h,
            0,
            0,
            0,
            h,
            bgra.as_ptr().cast::<c_void>(),
            &bmi,
            DIB_RGB_COLORS,
        );
    }
}

fn draw_overlay_vector_hud(
    pixmap: &mut PixmapMut<'_>,
    state: &OverlayWindowState,
    texts: &mut Vec<PendingText>,
) {
    let vb = state.controller.virtual_bounds();
    let vw = pixmap.width() as f32;
    let vh = pixmap.height() as f32;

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

    let scrim_color = Color::from_rgba8(
        state.palette.scrim.r,
        state.palette.scrim.g,
        state.palette.scrim.b,
        108,
    );

    if let (Some(sel), Some([rx, ry, rw, rh])) = (active_rect, draw_rect_f) {
        let sx = (rx - f64::from(vb.x)) as f32;
        let sy = (ry - f64::from(vb.y)) as f32;
        let sw = rw as f32;
        let sh = rh as f32;

        // 1. Live + committed vector annotations baked inside selection before scrim/border.
        if *state.controller.phase() == CapturePhase::Annotating && sel.width > 0 && sel.height > 0 {
            draw_annotations_in_selection(pixmap, state, sel, vb);
        }

        // 2. Dimmed scrim strips leaving the selection crystal clear.
        fill_rect_color(pixmap, 0.0, 0.0, vw, sy.max(0.0), scrim_color);
        fill_rect_color(pixmap, 0.0, sy + sh, vw, (vh - sy - sh).max(0.0), scrim_color);
        fill_rect_color(pixmap, 0.0, sy, sx.max(0.0), sh.max(0.0), scrim_color);
        fill_rect_color(
            pixmap,
            sx + sw,
            sy,
            (vw - sx - sw).max(0.0),
            sh.max(0.0),
            scrim_color,
        );

        // 3. Prominent high-contrast Fluent selection/snap border + dark halo + inner bright edge.
        if sw > 0.0 && sh > 0.0 {
            stroke_rect_color(
                pixmap,
                sx - 1.5,
                sy - 1.5,
                sw + 3.0,
                sh + 3.0,
                2.0,
                Color::from_rgba8(0, 0, 0, 158),
            );
            stroke_rect_color(
                pixmap,
                sx,
                sy,
                sw.max(1.0),
                sh.max(1.0),
                2.5,
                to_skia_color(state.palette.selection_border),
            );
            if sw >= 8.0 && sh >= 8.0 {
                stroke_rect_color(
                    pixmap,
                    sx + 1.5,
                    sy + 1.5,
                    (sw - 3.0).max(1.0),
                    (sh - 3.0).max(1.0),
                    1.0,
                    Color::from_rgba8(255, 255, 255, 165),
                );
            }

            if *state.controller.phase() == CapturePhase::HoverSnap && sw >= 24.0 && sh >= 24.0 {
                let corner = 14.0_f32.min(sw * 0.25).min(sh * 0.25);
                let mut pb = PathBuilder::new();
                pb.move_to(sx, sy + corner);
                pb.line_to(sx, sy);
                pb.line_to(sx + corner, sy);
                pb.move_to(sx + sw - corner, sy);
                pb.line_to(sx + sw, sy);
                pb.line_to(sx + sw, sy + corner);
                pb.move_to(sx, sy + sh - corner);
                pb.line_to(sx, sy + sh);
                pb.line_to(sx + corner, sy + sh);
                pb.move_to(sx + sw - corner, sy + sh);
                pb.line_to(sx + sw, sy + sh);
                pb.line_to(sx + sw, sy + sh - corner);
                if let Some(path) = pb.finish() {
                    let mut halo_paint = Paint::default();
                    halo_paint.set_color(Color::from_rgba8(0, 0, 0, 140));
                    halo_paint.anti_alias = true;
                    let halo_stroke = Stroke {
                        width: 4.8,
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(
                        &path,
                        &halo_paint,
                        &halo_stroke,
                        Transform::identity(),
                        None,
                    );
                    let mut white_paint = Paint::default();
                    white_paint.set_color(Color::WHITE);
                    white_paint.anti_alias = true;
                    let white_stroke = Stroke {
                        width: 2.6,
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(
                        &path,
                        &white_paint,
                        &white_stroke,
                        Transform::identity(),
                        None,
                    );
                }
            }

            // Dimension + snap badge pill.
            draw_dimension_badge(pixmap, state, sel, sx, sy, vw, vh, texts);
        }

        // 4. 8 crisp circular resize handles in Annotating phase.
        if *state.controller.phase() == CapturePhase::Annotating && sw >= 16.0 && sh >= 16.0 {
            let border_col = to_skia_color(state.palette.selection_border);
            for (_, center) in resize_handle_centers(sel) {
                let cx = (center.x - vb.x) as f32;
                let cy = (center.y - vb.y) as f32;
                fill_circle(pixmap, cx, cy, 5.75, Color::from_rgba8(0, 0, 0, 90));
                fill_circle(pixmap, cx, cy, 4.75, Color::WHITE);
                stroke_circle(pixmap, cx, cy, 4.75, 2.0, border_col);
            }
        }
    } else {
        fill_rect_color(pixmap, 0.0, 0.0, vw, vh, scrim_color);
    }

    // 5. Floating 19-icon Fluent toolbar + secondary style bar + hover tooltip.
    if *state.controller.phase() == CapturePhase::Annotating
        && let Some(layout) = state.controller.toolbar_layout()
    {
        draw_toolbar(pixmap, state, &layout, vb, texts);
        if layout.style_bar.is_some() {
            draw_style_bar(pixmap, state, &layout, vb, texts);
        }
        if let Some(hovered_action) = state.hovered_action
            && let Some(btn) = layout.buttons.iter().find(|b| b.action == hovered_action)
        {
            draw_button_tooltip(pixmap, btn, &layout, vb, vw, vh, texts);
        }
    }

    // 6. PixPin magnifier loupe + #HEX inspector card during HoverSnap / DragSelecting.
    if matches!(
        state.controller.phase(),
        CapturePhase::HoverSnap | CapturePhase::DragSelecting
    ) {
        draw_loupe_hud(pixmap, state, vb, vw, vh, texts);
    }

    // 7. Top-center emerald Scroll Capture guidance banner when in scroll-pick mode.
    if state.controller.is_scroll_pick_mode() {
        draw_scroll_pick_banner(pixmap, state.controller.locale(), vw, texts);
    }
}

fn draw_annotations_in_selection(
    pixmap: &mut PixmapMut<'_>,
    state: &OverlayWindowState,
    sel: RectI32,
    vb: RectI32,
) {
    let preview_op = build_live_preview_op(&state.controller);
    if state.controller.doc().is_empty() && preview_op.is_none() {
        return;
    }
    let Some(session) = state.session.as_ref() else {
        return;
    };
    let Ok(cropped) = session.crop_virtual_rect(&sel) else {
        return;
    };
    let scale = session.effective_scale_for_rect(&sel) as f32;
    let mut temp_doc = state.controller.doc().clone();
    if let Some(op) = preview_op {
        temp_doc.push_op(op);
    }
    let Ok(rendered) = render_annotated(&cropped, &temp_doc, scale) else {
        return;
    };

    let dst_w = pixmap.width();
    let dst_h = pixmap.height();
    let ox = (sel.x - vb.x).max(0) as u32;
    let oy = (sel.y - vb.y).max(0) as u32;
    let rw = (sel.width.max(0) as u32).min(dst_w.saturating_sub(ox));
    let rh = (sel.height.max(0) as u32).min(dst_h.saturating_sub(oy));
    let src_w = rendered.width();
    let src_h = rendered.height();
    if rw == 0 || rh == 0 || src_w == 0 || src_h == 0 {
        return;
    }
    let src = rendered.pixels();
    let dst = pixmap.data_mut();
    let sx = f64::from(src_w) / f64::from(rw);
    let sy = f64::from(src_h) / f64::from(rh);
    for y in 0..rh {
        let src_y = ((f64::from(y) * sy).floor() as u32).min(src_h - 1);
        let s_row = (src_y as usize) * (src_w as usize) * 4;
        let d_row = ((oy + y) as usize) * (dst_w as usize) * 4;
        for x in 0..rw {
            let src_x = ((f64::from(x) * sx).floor() as u32).min(src_w - 1);
            let s_off = s_row + (src_x as usize) * 4;
            let d_off = d_row + ((ox + x) as usize) * 4;
            dst[d_off..d_off + 4].copy_from_slice(&src[s_off..s_off + 4]);
        }
    }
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
    let id = AnnotationId(u64::MAX);

    match controller.active_tool() {
        AnnotationTool::Rect if bounds.width >= 2 && bounds.height >= 2 => {
            Some(AnnotationOp::Rect { id, bounds, style })
        }
        AnnotationTool::Ellipse if bounds.width >= 2 && bounds.height >= 2 => {
            Some(AnnotationOp::Ellipse { id, bounds, style })
        }
        AnnotationTool::Arrow if first != last => Some(AnnotationOp::Arrow {
            id,
            start: PointF32::new(first.x as f32, first.y as f32),
            end: PointF32::new(last.x as f32, last.y as f32),
            style,
        }),
        AnnotationTool::Line if first != last => Some(AnnotationOp::Line {
            id,
            start: PointF32::new(first.x as f32, first.y as f32),
            end: PointF32::new(last.x as f32, last.y as f32),
            style,
        }),
        AnnotationTool::Freehand if pts.len() >= 2 => Some(AnnotationOp::Freehand {
            id,
            points: pts.iter().map(|p| PointF32::new(p.x as f32, p.y as f32)).collect(),
            style,
        }),
        AnnotationTool::Highlighter if pts.len() >= 2 => {
            let mut hl = style;
            hl.opacity = 0.45;
            hl.stroke_width = (hl.stroke_width * 4.0).max(14.0);
            Some(AnnotationOp::Highlighter {
                id,
                points: pts.iter().map(|p| PointF32::new(p.x as f32, p.y as f32)).collect(),
                style: hl,
            })
        }
        AnnotationTool::Mosaic if bounds.width >= 4 && bounds.height >= 4 => {
            Some(AnnotationOp::Mosaic {
                id,
                bounds,
                block_size: style.mosaic_block_size,
            })
        }
        AnnotationTool::Blur if bounds.width >= 4 && bounds.height >= 4 => {
            Some(AnnotationOp::Blur {
                id,
                bounds,
                sigma: style.blur_sigma,
            })
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_dimension_badge(
    pixmap: &mut PixmapMut<'_>,
    state: &OverlayWindowState,
    sel: RectI32,
    sx: f32,
    sy: f32,
    vw: f32,
    vh: f32,
    texts: &mut Vec<PendingText>,
) {
    let scale = state
        .session
        .as_ref()
        .map_or(1.0, |s| s.effective_scale_for_rect(&sel));
    let px_w = (f64::from(sel.width) * scale).round().max(1.0) as i32;
    let px_h = (f64::from(sel.height) * scale).round().max(1.0) as i32;
    let mut text = format!("{px_w} x {px_h}");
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
            let tag = match state.controller.locale() {
                UiLocale::ZhCn => "\u{7a97}\u{53e3}",
                UiLocale::En => "Window",
            };
            text = format!("{label} \u{00B7} {px_w} \u{00D7} {px_h} \u{00B7} {tag}");
        } else if !label.is_empty() && stack_len > 1 {
            let idx = state.controller.snap_stack_index() + 1;
            text = format!("{label} \u{00B7} {px_w} \u{00D7} {px_h} \u{00B7} Tab {idx}/{stack_len}");
        } else if !label.is_empty() {
            text = format!("{label} \u{00B7} {px_w} \u{00D7} {px_h}");
        }
    }

    let badge_w = estimate_text_width(&text, 12) + 18;
    let badge_h = 22i32;
    let bx = (sx.round() as i32).clamp(6, (vw as i32 - badge_w - 6).max(6));
    let by = if (sy.round() as i32) >= badge_h + 8 {
        sy.round() as i32 - badge_h - 6
    } else {
        (sy.round() as i32 + 8).min((vh as i32 - badge_h - 6).max(6))
    };

    fill_rounded_rect(
        pixmap,
        bx as f32,
        by as f32,
        badge_w as f32,
        badge_h as f32,
        4.0,
        Color::from_rgba8(20, 22, 26, 228),
    );
    stroke_rounded_rect(
        pixmap,
        bx as f32 + 0.5,
        by as f32 + 0.5,
        (badge_w - 1) as f32,
        (badge_h - 1) as f32,
        4.0,
        1.0,
        Color::from_rgba8(255, 255, 255, 42),
    );
    texts.push(PendingText {
        text,
        rect: RectI32::new(bx, by, badge_w, badge_h),
        color: ColorRgba::rgba(0xF5, 0xF7, 0xFA, 0xFF),
        font_px: 13,
        semibold: true,
        centered: true,
    });
}

fn draw_toolbar(
    pixmap: &mut PixmapMut<'_>,
    state: &OverlayWindowState,
    layout: &ToolbarLayout,
    vb: RectI32,
    _texts: &mut Vec<PendingText>,
) {
    let bx = (layout.main_bar.x - vb.x) as f32;
    let by = (layout.main_bar.y - vb.y) as f32;
    let bw = layout.main_bar.width as f32;
    let bh = layout.main_bar.height as f32;
    let radius = state.palette.container_radius.min(8) as f32;

    // Subtle elevation drop shadow + Fluent surface + hairline border + Win11 bottom stroke.
    fill_rounded_rect(
        pixmap,
        bx,
        by + 2.0,
        bw,
        bh,
        radius,
        Color::from_rgba8(0, 0, 0, 72),
    );
    fill_rounded_rect(
        pixmap,
        bx,
        by,
        bw,
        bh,
        radius,
        to_skia_color_alpha(state.palette.surface, 242),
    );
    stroke_rounded_rect(
        pixmap,
        bx + 0.5,
        by + 0.5,
        (bw - 1.0).max(1.0),
        (bh - 1.0).max(1.0),
        radius,
        1.0,
        to_skia_color(state.palette.border),
    );
    fill_rect_color(
        pixmap,
        bx + radius,
        by + bh - 1.0,
        (bw - radius * 2.0).max(1.0),
        1.0,
        to_skia_color(state.palette.bottom_stroke),
    );

    let btn_r = state.palette.control_radius as f32;
    for (idx, btn) in layout.buttons.iter().enumerate() {
        let rx = (btn.rect.x - vb.x) as f32;
        let ry = (btn.rect.y - vb.y) as f32;
        let rw = btn.rect.width as f32;
        let rh = btn.rect.height as f32;

        if idx == 10 || idx == 12 {
            let sep_x = rx - 5.0;
            fill_rect_color(
                pixmap,
                sep_x,
                by + 9.0,
                1.0,
                (bh - 18.0).max(4.0),
                to_skia_color_alpha(state.palette.border, 150),
            );
        }

        let hovered = state.hovered_action == Some(btn.action);
        let icon_color = if btn.primary {
            let fill = if hovered {
                Color::from_rgba8(0x05, 0x96, 0x69, 255)
            } else {
                Color::from_rgba8(0x10, 0xB9, 0x81, 255)
            };
            fill_rounded_rect(pixmap, rx, ry, rw, rh, btn_r, fill);
            Color::WHITE
        } else if btn.active {
            fill_rounded_rect(
                pixmap,
                rx,
                ry,
                rw,
                rh,
                btn_r,
                to_skia_color(state.palette.accent),
            );
            to_skia_color(state.palette.on_accent)
        } else if hovered && btn.enabled {
            let fill = if btn.action == ToolbarAction::Cancel {
                to_skia_color_alpha(state.palette.danger, 48)
            } else {
                to_skia_color(state.palette.surface_hover)
            };
            fill_rounded_rect(pixmap, rx, ry, rw, rh, btn_r, fill);
            if btn.action == ToolbarAction::Cancel {
                to_skia_color(state.palette.danger)
            } else {
                to_skia_color(state.palette.ink)
            }
        } else if !btn.enabled {
            to_skia_color_alpha(state.palette.muted, 115)
        } else if btn.action == ToolbarAction::Record {
            to_skia_color(state.palette.danger)
        } else {
            to_skia_color(state.palette.ink)
        };

        draw_toolbar_icon(pixmap, btn.action, rx + rw * 0.5, ry + rh * 0.5, icon_color);
    }
}

fn draw_style_bar(
    pixmap: &mut PixmapMut<'_>,
    state: &OverlayWindowState,
    layout: &ToolbarLayout,
    vb: RectI32,
    texts: &mut Vec<PendingText>,
) {
    let Some(bar) = layout.style_bar else {
        return;
    };
    let bx = (bar.x - vb.x) as f32;
    let by = (bar.y - vb.y) as f32;
    let bw = bar.width as f32;
    let bh = bar.height as f32;
    let radius = state.palette.control_radius.max(4) as f32;

    fill_rounded_rect(
        pixmap,
        bx,
        by + 2.0,
        bw,
        bh,
        radius,
        Color::from_rgba8(0, 0, 0, 64),
    );
    fill_rounded_rect(
        pixmap,
        bx,
        by,
        bw,
        bh,
        radius,
        to_skia_color_alpha(state.palette.surface, 242),
    );
    stroke_rounded_rect(
        pixmap,
        bx + 0.5,
        by + 0.5,
        (bw - 1.0).max(1.0),
        (bh - 1.0).max(1.0),
        radius,
        1.0,
        to_skia_color(state.palette.border),
    );

    let style = state.controller.tool_style();
    for (idx, (rect, opt)) in layout.style_swatches.iter().enumerate() {
        let rx = (rect.x - vb.x) as f32;
        let ry = (rect.y - vb.y) as f32;
        let rw = rect.width as f32;
        let rh = rect.height as f32;
        let hovered = state.hovered_style_index == Some(idx);

        match *opt {
            StyleOption::StrokeWidth(width) => {
                let selected = (style.stroke_width - width).abs() < 0.8;
                if selected {
                    fill_rounded_rect(
                        pixmap,
                        rx,
                        ry,
                        rw,
                        rh,
                        4.0,
                        to_skia_color_alpha(state.palette.accent, 58),
                    );
                } else if hovered {
                    fill_rounded_rect(
                        pixmap,
                        rx,
                        ry,
                        rw,
                        rh,
                        4.0,
                        to_skia_color(state.palette.surface_hover),
                    );
                }
                let r = (width * 0.72 + 1.4).clamp(2.2, 6.2);
                let dot_color = if selected {
                    to_skia_color(state.palette.accent)
                } else {
                    to_skia_color(state.palette.ink)
                };
                fill_circle(pixmap, rx + rw * 0.5, ry + rh * 0.5, r, dot_color);
            }
            StyleOption::Color(col) => {
                let selected = style.color == col;
                let cx = rx + rw * 0.5;
                let cy = ry + rh * 0.5;
                if selected {
                    stroke_circle(
                        pixmap,
                        cx,
                        cy,
                        rw * 0.5 - 0.5,
                        1.8,
                        to_skia_color(state.palette.accent),
                    );
                }
                let swatch_r = if selected { rw * 0.5 - 3.0 } else { rw * 0.5 - 2.0 };
                fill_circle(pixmap, cx, cy, swatch_r, to_skia_color(col));
                let luma = 0.299 * f32::from(col.r)
                    + 0.587 * f32::from(col.g)
                    + 0.114 * f32::from(col.b);
                if luma < 60.0 {
                    stroke_circle(
                        pixmap,
                        cx,
                        cy,
                        swatch_r,
                        1.0,
                        Color::from_rgba8(255, 255, 255, 140),
                    );
                }
            }
            StyleOption::MosaicBlockSize(block) => {
                let selected = style.mosaic_block_size == block;
                draw_style_chip(
                    pixmap,
                    RectI32::new(rect.x - vb.x, rect.y - vb.y, rect.width, rect.height),
                    &format!("{block}"),
                    selected,
                    hovered,
                    &state.palette,
                    texts,
                );
            }
            StyleOption::BlurSigma(sigma) => {
                let selected = (style.blur_sigma - sigma).abs() < 0.6;
                draw_style_chip(
                    pixmap,
                    RectI32::new(rect.x - vb.x, rect.y - vb.y, rect.width, rect.height),
                    &format!("{}", sigma.round() as i32),
                    selected,
                    hovered,
                    &state.palette,
                    texts,
                );
            }
        }
    }
}

fn draw_style_chip(
    pixmap: &mut PixmapMut<'_>,
    rect: RectI32,
    label: &str,
    selected: bool,
    hovered: bool,
    palette: &HudPalette,
    texts: &mut Vec<PendingText>,
) {
    let fg = if selected {
        fill_rounded_rect(
            pixmap,
            rect.x as f32,
            rect.y as f32,
            rect.width as f32,
            rect.height as f32,
            4.0,
            to_skia_color(palette.accent),
        );
        palette.on_accent
    } else if hovered {
        fill_rounded_rect(
            pixmap,
            rect.x as f32,
            rect.y as f32,
            rect.width as f32,
            rect.height as f32,
            4.0,
            to_skia_color(palette.surface_hover),
        );
        palette.ink
    } else {
        stroke_rounded_rect(
            pixmap,
            rect.x as f32 + 0.5,
            rect.y as f32 + 0.5,
            (rect.width - 1) as f32,
            (rect.height - 1) as f32,
            4.0,
            1.0,
            to_skia_color_alpha(palette.border, 110),
        );
        palette.ink
    };
    texts.push(PendingText {
        text: label.to_string(),
        rect,
        color: fg,
        font_px: 12,
        semibold: true,
        centered: true,
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_button_tooltip(
    pixmap: &mut PixmapMut<'_>,
    btn: &ToolbarButton,
    layout: &ToolbarLayout,
    vb: RectI32,
    vw: f32,
    vh: f32,
    texts: &mut Vec<PendingText>,
) {
    let text = if btn.shortcut.is_empty() {
        btn.label.clone()
    } else {
        format!("{} ({})", btn.label, btn.shortcut)
    };
    let tip_w = estimate_text_width(&text, 12) + 16;
    let tip_h = 22i32;
    let cx = btn.rect.x - vb.x + btn.rect.width / 2;
    let tx = (cx - tip_w / 2).clamp(8, (vw as i32 - tip_w - 8).max(8));
    let bar_top = layout.main_bar.y - vb.y;
    let bar_bot = bar_top + layout.main_bar.height;
    let ty = match layout.placement {
        ToolbarPlacement::BelowSelection => (bar_top - tip_h - 6).max(8),
        ToolbarPlacement::AboveSelection | ToolbarPlacement::InsideBottomRight => {
            if bar_bot + tip_h + 6 <= vh as i32 - 8 {
                bar_bot + 6
            } else {
                (bar_top - tip_h - 6).max(8)
            }
        }
    };

    fill_rounded_rect(
        pixmap,
        tx as f32,
        ty as f32,
        tip_w as f32,
        tip_h as f32,
        4.0,
        Color::from_rgba8(20, 22, 26, 232),
    );
    texts.push(PendingText {
        text,
        rect: RectI32::new(tx, ty, tip_w, tip_h),
        color: ColorRgba::rgba(0xF5, 0xF7, 0xFA, 0xFF),
        font_px: 12,
        semibold: false,
        centered: true,
    });
}

fn draw_loupe_hud(
    pixmap: &mut PixmapMut<'_>,
    state: &OverlayWindowState,
    vb: RectI32,
    vw: f32,
    vh: f32,
    texts: &mut Vec<PendingText>,
) {
    let pt = state.controller.cursor_pos();
    let Some(frame) = state.session.as_ref().and_then(|s| s.frame_at_point(pt)) else {
        return;
    };
    let px_x = ((f64::from(pt.x - frame.display.bounds.x) * frame.effective_scale_x()).round()
        as i32)
        .max(0);
    let px_y = ((f64::from(pt.y - frame.display.bounds.y) * frame.effective_scale_y()).round()
        as i32)
        .max(0);
    let sample = MagnifierSampler::sample(&frame.buffer, PointI32::new(px_x, px_y), 11);
    let grid = sample.grid_size as i32;
    let cell = 11i32;
    let grid_px = grid * cell; // 121px
    let footer_h = 38i32;
    let card_w = grid_px;
    let card_h = grid_px + footer_h;

    let cursor_x = pt.x - vb.x;
    let cursor_y = pt.y - vb.y;
    let lx = if cursor_x + 22 + card_w <= vw as i32 - 8 {
        cursor_x + 22
    } else {
        (cursor_x - 22 - card_w).max(8)
    };
    let ly = if cursor_y + 22 + card_h <= vh as i32 - 8 {
        cursor_y + 22
    } else {
        (cursor_y - 22 - card_h).max(8)
    };

    fill_rounded_rect(
        pixmap,
        lx as f32,
        (ly + 2) as f32,
        card_w as f32,
        card_h as f32,
        6.0,
        Color::from_rgba8(0, 0, 0, 88),
    );
    fill_rounded_rect(
        pixmap,
        lx as f32,
        ly as f32,
        card_w as f32,
        card_h as f32,
        6.0,
        Color::from_rgba8(24, 26, 30, 240),
    );

    // Magnified 11x11 pixel cells.
    for row in 0..grid {
        for col in 0..grid {
            let idx = (row * grid + col) as usize;
            let px = sample.pixels[idx];
            fill_rect_color(
                pixmap,
                (lx + col * cell) as f32,
                (ly + row * cell) as f32,
                cell as f32,
                cell as f32,
                Color::from_rgba8(px.r, px.g, px.b, 255),
            );
        }
    }

    // Center crosshair bands.
    let mid = grid / 2;
    let band_col = Color::from_rgba8(96, 205, 255, 115);
    fill_rect_color(
        pixmap,
        lx as f32,
        (ly + mid * cell) as f32,
        grid_px as f32,
        cell as f32,
        band_col,
    );
    fill_rect_color(
        pixmap,
        (lx + mid * cell) as f32,
        ly as f32,
        cell as f32,
        grid_px as f32,
        band_col,
    );
    stroke_rect_color(
        pixmap,
        (lx + mid * cell) as f32 + 0.5,
        (ly + mid * cell) as f32 + 0.5,
        (cell - 1) as f32,
        (cell - 1) as f32,
        1.5,
        Color::from_rgba8(96, 205, 255, 255),
    );

    // Outer border around loupe card.
    stroke_rounded_rect(
        pixmap,
        lx as f32 + 0.5,
        ly as f32 + 0.5,
        (card_w - 1) as f32,
        (card_h - 1) as f32,
        6.0,
        1.0,
        Color::from_rgba8(255, 255, 255, 48),
    );

    // Swatch + #HEX + copy hint in footer.
    let fy = ly + grid_px;
    let center = sample.center_color;
    fill_rounded_rect(
        pixmap,
        (lx + 8) as f32,
        (fy + 6) as f32,
        10.0,
        10.0,
        2.0,
        Color::from_rgba8(center.r, center.g, center.b, 255),
    );
    stroke_rounded_rect(
        pixmap,
        (lx + 8) as f32,
        (fy + 6) as f32,
        10.0,
        10.0,
        2.0,
        0.8,
        Color::from_rgba8(255, 255, 255, 130),
    );
    texts.push(PendingText {
        text: MagnifierSampler::format_hex(center),
        rect: RectI32::new(lx + 23, fy + 3, card_w - 28, 16),
        color: ColorRgba::rgba(0xF8, 0xFA, 0xFC, 0xFF),
        font_px: 12,
        semibold: true,
        centered: false,
    });
    let hint = hud_labels(state.controller.locale()).hint_copy_color.as_str();
    texts.push(PendingText {
        text: hint.to_string(),
        rect: RectI32::new(lx + 8, fy + 19, card_w - 14, 15),
        color: ColorRgba::rgba(0xB4, 0xBC, 0xC8, 0xFF),
        font_px: 11,
        semibold: false,
        centered: false,
    });
}

fn draw_scroll_pick_banner(
    pixmap: &mut PixmapMut<'_>,
    locale: UiLocale,
    vw: f32,
    texts: &mut Vec<PendingText>,
) {
    let text = match locale {
        UiLocale::ZhCn => {
            "\u{6eda}\u{52a8}\u{957f}\u{622a}\u{56fe}\u{ff1a}\u{70b9}\u{51fb}\u{7a97}\u{53e3}\u{6216}\u{62d6}\u{62fd}\u{6846}\u{9009}\u{533a}\u{57df} \u{00B7} Tab/Space \u{5207}\u{6362}\u{5c42}\u{7ea7} \u{00B7} Esc \u{53d6}\u{6d88}"
        }
        UiLocale::En => {
            "Scroll Capture: Click a window or drag a region \u{00B7} Tab/Space cycle \u{00B7} Esc cancel"
        }
    };
    let bw = (estimate_text_width(text, 13) + 34).min((vw as i32 - 32).max(240));
    let bh = 30i32;
    let bx = ((vw as i32 - bw) / 2).max(12);
    let by = 18i32;

    fill_rounded_rect(
        pixmap,
        bx as f32,
        by as f32,
        bw as f32,
        bh as f32,
        8.0,
        Color::from_rgba8(14, 24, 22, 232),
    );
    stroke_rounded_rect(
        pixmap,
        bx as f32 + 0.5,
        by as f32 + 0.5,
        (bw - 1) as f32,
        (bh - 1) as f32,
        8.0,
        1.2,
        Color::from_rgba8(16, 185, 129, 230),
    );
    fill_circle(
        pixmap,
        (bx + 14) as f32,
        (by + bh / 2) as f32,
        4.0,
        Color::from_rgba8(16, 185, 129, 255),
    );
    texts.push(PendingText {
        text: text.to_string(),
        rect: RectI32::new(bx + 24, by, bw - 30, bh),
        color: ColorRgba::rgba(0xF0, 0xFD, 0xF4, 0xFF),
        font_px: 13,
        semibold: true,
        centered: false,
    });
}

fn draw_toolbar_icon(
    pixmap: &mut PixmapMut<'_>,
    action: ToolbarAction,
    cx: f32,
    cy: f32,
    color: Color,
) {
    match action {
        ToolbarAction::SelectTool(AnnotationTool::Rect) => {
            stroke_rounded_rect(pixmap, cx - 6.5, cy - 5.0, 13.0, 10.0, 1.5, 1.6, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::Ellipse) => {
            stroke_ellipse(pixmap, cx, cy, 6.8, 5.2, 1.6, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::Arrow) => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 5.5, cy + 5.5);
            pb.line_to(cx + 5.5, cy - 5.5);
            pb.move_to(cx + 0.5, cy - 5.5);
            pb.line_to(cx + 5.5, cy - 5.5);
            pb.line_to(cx + 5.5, cy - 0.5);
            stroke_path(pixmap, pb.finish(), 1.6, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::Line) => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 6.0, cy + 5.0);
            pb.line_to(cx + 6.0, cy - 5.0);
            stroke_path(pixmap, pb.finish(), 1.7, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::Freehand) => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 5.5, cy + 4.5);
            pb.line_to(cx - 3.5, cy + 5.5);
            pb.line_to(cx + 5.5, cy - 3.5);
            pb.line_to(cx + 3.5, cy - 5.5);
            pb.close();
            stroke_path(pixmap, pb.finish(), 1.5, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::Highlighter) => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 5.5, cy + 3.0);
            pb.line_to(cx + 2.5, cy - 5.0);
            pb.line_to(cx + 5.5, cy - 2.0);
            pb.line_to(cx - 2.5, cy + 6.0);
            pb.close();
            stroke_path(pixmap, pb.finish(), 1.5, color);
            fill_rect_color(pixmap, cx - 6.0, cy + 5.5, 12.0, 1.6, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::Text) => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 5.5, cy - 5.5);
            pb.line_to(cx + 5.5, cy - 5.5);
            pb.move_to(cx, cy - 5.5);
            pb.line_to(cx, cy + 6.0);
            pb.move_to(cx - 2.5, cy + 6.0);
            pb.line_to(cx + 2.5, cy + 6.0);
            stroke_path(pixmap, pb.finish(), 1.7, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::Mosaic) => {
            let cell = 3.2;
            let start_x = cx - 5.6;
            let start_y = cy - 5.6;
            for r in 0..3 {
                for c in 0..3 {
                    if (r + c) % 2 == 0 {
                        fill_rect_color(
                            pixmap,
                            start_x + (c as f32) * 4.0,
                            start_y + (r as f32) * 4.0,
                            cell,
                            cell,
                            color,
                        );
                    }
                }
            }
        }
        ToolbarAction::SelectTool(AnnotationTool::Blur) => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx, cy - 6.2);
            pb.cubic_to(cx + 5.5, cy - 0.5, cx + 5.2, cy + 6.0, cx, cy + 6.0);
            pb.cubic_to(cx - 5.2, cy + 6.0, cx - 5.5, cy - 0.5, cx, cy - 6.2);
            pb.close();
            stroke_path(pixmap, pb.finish(), 1.6, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::StepBadge) => {
            stroke_circle(pixmap, cx, cy, 6.5, 1.5, color);
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 1.5, cy - 2.0);
            pb.line_to(cx + 0.3, cy - 3.4);
            pb.line_to(cx + 0.3, cy + 3.4);
            stroke_path(pixmap, pb.finish(), 1.5, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::Select) => {
            stroke_circle(pixmap, cx, cy, 4.0, 1.5, color);
        }
        ToolbarAction::Undo => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 5.5, cy - 1.5);
            pb.line_to(cx - 2.5, cy - 4.5);
            pb.move_to(cx - 5.5, cy - 1.5);
            pb.line_to(cx - 2.5, cy + 1.5);
            pb.move_to(cx - 5.0, cy - 1.5);
            pb.line_to(cx + 2.5, cy - 1.5);
            pb.cubic_to(cx + 6.0, cy - 1.5, cx + 6.0, cy + 4.5, cx + 1.5, cy + 4.5);
            pb.line_to(cx - 2.0, cy + 4.5);
            stroke_path(pixmap, pb.finish(), 1.5, color);
        }
        ToolbarAction::Redo => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx + 5.5, cy - 1.5);
            pb.line_to(cx + 2.5, cy - 4.5);
            pb.move_to(cx + 5.5, cy - 1.5);
            pb.line_to(cx + 2.5, cy + 1.5);
            pb.move_to(cx + 5.0, cy - 1.5);
            pb.line_to(cx - 2.5, cy - 1.5);
            pb.cubic_to(cx - 6.0, cy - 1.5, cx - 6.0, cy + 4.5, cx - 1.5, cy + 4.5);
            pb.line_to(cx + 2.0, cy + 4.5);
            stroke_path(pixmap, pb.finish(), 1.5, color);
        }
        ToolbarAction::Ocr => {
            let mut pb = PathBuilder::new();
            // Corner brackets + horizontal text bars.
            pb.move_to(cx - 6.0, cy - 2.5);
            pb.line_to(cx - 6.0, cy - 6.0);
            pb.line_to(cx - 2.5, cy - 6.0);
            pb.move_to(cx + 2.5, cy - 6.0);
            pb.line_to(cx + 6.0, cy - 6.0);
            pb.line_to(cx + 6.0, cy - 2.5);
            pb.move_to(cx - 6.0, cy + 2.5);
            pb.line_to(cx - 6.0, cy + 6.0);
            pb.line_to(cx - 2.5, cy + 6.0);
            pb.move_to(cx + 2.5, cy + 6.0);
            pb.line_to(cx + 6.0, cy + 6.0);
            pb.line_to(cx + 6.0, cy + 2.5);
            pb.move_to(cx - 3.2, cy - 1.5);
            pb.line_to(cx + 3.2, cy - 1.5);
            pb.move_to(cx - 3.2, cy + 1.8);
            pb.line_to(cx + 1.8, cy + 1.8);
            stroke_path(pixmap, pb.finish(), 1.4, color);
        }
        ToolbarAction::ScrollCapture => {
            stroke_rounded_rect(pixmap, cx - 5.5, cy - 6.0, 11.0, 12.0, 2.0, 1.4, color);
            let mut pb = PathBuilder::new();
            pb.move_to(cx, cy - 3.0);
            pb.line_to(cx, cy + 3.0);
            pb.move_to(cx - 2.6, cy + 0.6);
            pb.line_to(cx, cy + 3.2);
            pb.line_to(cx + 2.6, cy + 0.6);
            stroke_path(pixmap, pb.finish(), 1.5, color);
        }
        ToolbarAction::Record => {
            stroke_circle(pixmap, cx, cy, 6.2, 1.5, color);
            fill_circle(pixmap, cx, cy, 2.8, color);
        }
        ToolbarAction::Pin => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 1.0, cy - 6.0);
            pb.line_to(cx + 5.5, cy + 0.5);
            pb.move_to(cx + 0.5, cy - 4.5);
            pb.line_to(cx - 2.8, cy - 0.8);
            pb.line_to(cx + 0.8, cy + 2.8);
            pb.line_to(cx + 4.5, cy - 0.5);
            pb.move_to(cx - 1.0, cy + 1.0);
            pb.line_to(cx - 5.8, cy + 5.8);
            stroke_path(pixmap, pb.finish(), 1.5, color);
        }
        ToolbarAction::Save => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx, cy - 5.8);
            pb.line_to(cx, cy + 2.2);
            pb.move_to(cx - 3.2, cy - 0.8);
            pb.line_to(cx, cy + 2.5);
            pb.line_to(cx + 3.2, cy - 0.8);
            pb.move_to(cx - 5.8, cy + 3.0);
            pb.line_to(cx - 5.8, cy + 5.5);
            pb.line_to(cx + 5.8, cy + 5.5);
            pb.line_to(cx + 5.8, cy + 3.0);
            stroke_path(pixmap, pb.finish(), 1.5, color);
        }
        ToolbarAction::Cancel => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 4.8, cy - 4.8);
            pb.line_to(cx + 4.8, cy + 4.8);
            pb.move_to(cx + 4.8, cy - 4.8);
            pb.line_to(cx - 4.8, cy + 4.8);
            stroke_path(pixmap, pb.finish(), 1.7, color);
        }
        ToolbarAction::Copy => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 5.2, cy + 0.4);
            pb.line_to(cx - 1.4, cy + 4.2);
            pb.line_to(cx + 5.6, cy - 4.2);
            stroke_path(pixmap, pb.finish(), 2.0, color);
        }
    }
}

fn render_pending_texts(hdc: HDC, texts: &[PendingText]) {
    if texts.is_empty() {
        return;
    }
    unsafe {
        SetBkMode(hdc, TRANSPARENT);
    }
    for item in texts {
        let weight = if item.semibold {
            FW_SEMIBOLD.0 as i32
        } else {
            FW_MEDIUM.0 as i32
        };
        let font = create_ui_font(item.font_px, weight);
        let prev = if !font.is_invalid() {
            unsafe { Some(SelectObject(hdc, HGDIOBJ(font.0))) }
        } else {
            None
        };
        let col = COLORREF(
            u32::from(item.color.r)
                | (u32::from(item.color.g) << 8)
                | (u32::from(item.color.b) << 16),
        );
        unsafe {
            SetTextColor(hdc, col);
        }
        let mut wide: Vec<u16> = item.text.encode_utf16().collect();
        let mut r = RECT {
            left: item.rect.x,
            top: item.rect.y,
            right: item.rect.right(),
            bottom: item.rect.bottom(),
        };
        let flags = if item.centered {
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX
        } else {
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX
        };
        unsafe {
            let _ = DrawTextW(hdc, &mut wide, &mut r, flags);
            if let Some(old) = prev {
                let _ = SelectObject(hdc, old);
            }
            if !font.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
        }
    }
}

pub(crate) fn create_ui_font(height_px: i32, weight: i32) -> HFONT {
    let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
    unsafe {
        CreateFontW(
            -height_px.max(10),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(face.as_ptr()),
        )
    }
}

pub(crate) fn estimate_text_width(text: &str, font_px: i32) -> i32 {
    let mut units = 0.0_f32;
    for ch in text.chars() {
        units += if ch.is_ascii() { 0.56 } else { 1.05 };
    }
    (units * (font_px as f32)).ceil() as i32
}

pub(crate) fn to_skia_color(c: ColorRgba) -> Color {
    Color::from_rgba8(c.r, c.g, c.b, c.a)
}

pub(crate) fn to_skia_color_alpha(c: ColorRgba, alpha: u8) -> Color {
    Color::from_rgba8(c.r, c.g, c.b, alpha)
}

pub(crate) fn fill_rect_color(
    pixmap: &mut PixmapMut<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: Color,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let Some(rect) = Rect::from_xywh(x, y, w, h) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = false;
    pixmap.fill_rect(rect, &paint, Transform::identity(), None);
}

pub(crate) fn stroke_rect_color(
    pixmap: &mut PixmapMut<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    line_width: f32,
    color: Color,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let Some(rect) = Rect::from_xywh(x, y, w, h) else {
        return;
    };
    let path = PathBuilder::from_rect(rect);
    stroke_path(pixmap, Some(path), line_width, color);
}

pub(crate) fn fill_rounded_rect(
    pixmap: &mut PixmapMut<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    color: Color,
) {
    let Some(path) = rounded_rect_path(x, y, w, h, radius) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn stroke_rounded_rect(
    pixmap: &mut PixmapMut<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    line_width: f32,
    color: Color,
) {
    stroke_path(pixmap, rounded_rect_path(x, y, w, h, radius), line_width, color);
}

pub(crate) fn fill_circle(pixmap: &mut PixmapMut<'_>, cx: f32, cy: f32, r: f32, color: Color) {
    let Some(path) = PathBuilder::from_circle(cx, cy, r) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
}

pub(crate) fn stroke_circle(
    pixmap: &mut PixmapMut<'_>,
    cx: f32,
    cy: f32,
    r: f32,
    line_width: f32,
    color: Color,
) {
    stroke_path(pixmap, PathBuilder::from_circle(cx, cy, r), line_width, color);
}

fn stroke_ellipse(
    pixmap: &mut PixmapMut<'_>,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    line_width: f32,
    color: Color,
) {
    let Some(rect) = Rect::from_xywh(cx - rx, cy - ry, rx * 2.0, ry * 2.0) else {
        return;
    };
    stroke_path(pixmap, PathBuilder::from_oval(rect), line_width, color);
}

pub(crate) fn stroke_path(
    pixmap: &mut PixmapMut<'_>,
    path: Option<Path>,
    line_width: f32,
    color: Color,
) {
    let Some(path) = path else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = Stroke {
        width: line_width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    if r <= 0.01 {
        return Rect::from_xywh(x, y, w, h).map(PathBuilder::from_rect);
    }
    let k = r * 0.552_284_8;
    let x1 = x + w;
    let y1 = y + h;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x1 - r, y);
    pb.cubic_to(x1 - r + k, y, x1, y + r - k, x1, y + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
    pb.line_to(x + r, y1);
    pb.cubic_to(x + r - k, y1, x, y1 - r + k, x, y1 - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

/// Keeps `Pixmap` referenced cleanly when helper callers allocate standalone surfaces.
#[allow(dead_code)]
pub(crate) fn allocate_pixmap(w: u32, h: u32) -> Option<Pixmap> {
    Pixmap::new(w.max(1), h.max(1))
}
