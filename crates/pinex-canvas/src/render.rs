//! Full-DPI tiny-skia vector renderer, block mosaic, and separable Gaussian blur.

use pinex_core::{RectI32, RgbaBuffer, normalize_rect};
use tiny_skia::{
    BlendMode, Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PixmapMut,
    Rect, Stroke, Transform,
};

use crate::doc::{AnnotationDoc, AnnotationOp, ColorRgba, PointF32, ToolStyle};
use crate::error::{CanvasError, CanvasResult};
use crate::text;

/// Crops `full_capture` to `crop_rect` and bakes all vector annotations onto the cropped buffer.
pub fn render_cropped(
    full_capture: &RgbaBuffer,
    crop_rect: &RectI32,
    doc: &AnnotationDoc,
) -> CanvasResult<RgbaBuffer> {
    let cropped = full_capture.crop(crop_rect)?;
    render_annotated(&cropped, doc, 1.0)
}

/// Renders all annotations in `doc` onto a copy of `base` at the given DPI `scale` factor.
///
/// Annotation coordinates and visual style metrics are both multiplied by `scale` so
/// logical-space vectors bake crisply onto Retina / HiDPI physical-pixel buffers.
pub fn render_annotated(
    base: &RgbaBuffer,
    doc: &AnnotationDoc,
    scale: f32,
) -> CanvasResult<RgbaBuffer> {
    render_annotated_with_scales(base, doc, scale, scale)
}

/// Renders all annotations in `doc` onto a copy of `base` with independent coordinate and
/// visual-style scale factors.
///
/// On macOS, selection-local coordinates are logical points so `coord_scale == style_scale == 2.0`.
/// On Per-Monitor-DPI-Aware Windows, selection-local coordinates are already physical pixels
/// (`coord_scale == 1.0`), while logical style metrics (stroke width, font size, step badge radius,
/// mosaic block size, blur sigma) still scale by `style_scale` (e.g. `2.25` at 225% DPI).
pub fn render_annotated_with_scales(
    base: &RgbaBuffer,
    doc: &AnnotationDoc,
    coord_scale: f32,
    style_scale: f32,
) -> CanvasResult<RgbaBuffer> {
    if !coord_scale.is_finite() || coord_scale <= 0.0 {
        return Err(CanvasError::InvalidScale(coord_scale));
    }
    if !style_scale.is_finite() || style_scale <= 0.0 {
        return Err(CanvasError::InvalidScale(style_scale));
    }
    if doc.is_empty() {
        return Ok(base.clone());
    }

    let width = base.width();
    let height = base.height();
    let mut pixmap = Pixmap::new(width, height)
        .ok_or(CanvasError::PixmapAllocation { width, height })?;
    straight_to_premul(base.pixels(), pixmap.data_mut());

    for op in doc.ops() {
        render_op(&mut pixmap.as_mut(), op, coord_scale, style_scale);
    }

    let mut out = vec![0u8; base.byte_len()];
    premul_to_straight(pixmap.data(), &mut out);
    Ok(RgbaBuffer::from_raw(width, height, out)?)
}

/// Renders a single annotation op onto an existing premultiplied `PixmapMut` (used by live HUD previews).
pub fn render_op_onto_pixmap(
    pixmap: &mut PixmapMut<'_>,
    op: &AnnotationOp,
    coord_scale: f32,
    style_scale: f32,
) {
    if !coord_scale.is_finite() || coord_scale <= 0.0 || !style_scale.is_finite() || style_scale <= 0.0 {
        return;
    }
    render_op(pixmap, op, coord_scale, style_scale);
}

/// Applies an in-place block pixelation mosaic inside `bounds` on a premultiplied or straight RGBA buffer.
pub fn apply_mosaic_in_place(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    bounds: RectI32,
    block_size: u32,
) {
    let Some(clipped) = clip_to_image(bounds, width, height) else {
        return;
    };
    let block = block_size.max(2) as usize;
    let w = width as usize;
    let x0 = clipped.x as usize;
    let y0 = clipped.y as usize;
    let x1 = clipped.right() as usize;
    let y1 = clipped.bottom() as usize;

    let mut by = y0;
    while by < y1 {
        let by_end = (by + block).min(y1);
        let mut bx = x0;
        while bx < x1 {
            let bx_end = (bx + block).min(x1);
            let mut sums = [0u64; 4];
            let mut count = 0u64;
            for y in by..by_end {
                let row = y * w * 4;
                for x in bx..bx_end {
                    let idx = row + x * 4;
                    sums[0] += u64::from(pixels[idx]);
                    sums[1] += u64::from(pixels[idx + 1]);
                    sums[2] += u64::from(pixels[idx + 2]);
                    sums[3] += u64::from(pixels[idx + 3]);
                    count += 1;
                }
            }
            if let Some(r) = sums[0].checked_div(count) {
                let avg = [
                    r as u8,
                    (sums[1] / count) as u8,
                    (sums[2] / count) as u8,
                    (sums[3] / count) as u8,
                ];
                for y in by..by_end {
                    let row = y * w * 4;
                    for x in bx..bx_end {
                        let idx = row + x * 4;
                        pixels[idx..idx + 4].copy_from_slice(&avg);
                    }
                }
            }
            bx = bx_end;
        }
        by = by_end;
    }
}

/// Applies an in-place separable Gaussian blur inside `bounds` with edge clamping.
pub fn apply_gaussian_blur_in_place(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    bounds: RectI32,
    sigma: f32,
) {
    if !sigma.is_finite() || sigma <= 0.1 {
        return;
    }
    let Some(clipped) = clip_to_image(bounds, width, height) else {
        return;
    };

    let radius = ((sigma * 2.5).ceil() as usize).clamp(1, 32);
    let kernel = build_gaussian_kernel(sigma, radius);

    let img_w = width as usize;
    let x0 = clipped.x as usize;
    let y0 = clipped.y as usize;
    let rw = clipped.width as usize;
    let rh = clipped.height as usize;

    // Horizontal pass into region-sized scratch buffer.
    let mut temp = vec![0u8; rw * rh * 4];
    for ry in 0..rh {
        let src_row = (y0 + ry) * img_w * 4;
        let dst_row = ry * rw * 4;
        for rx in 0..rw {
            let mut acc = [0.0f32; 4];
            for (k_idx, &weight) in kernel.iter().enumerate() {
                let offset = (k_idx as isize) - (radius as isize);
                let sx = (rx as isize + offset).clamp(0, (rw - 1) as isize) as usize;
                let idx = src_row + (x0 + sx) * 4;
                acc[0] += f32::from(pixels[idx]) * weight;
                acc[1] += f32::from(pixels[idx + 1]) * weight;
                acc[2] += f32::from(pixels[idx + 2]) * weight;
                acc[3] += f32::from(pixels[idx + 3]) * weight;
            }
            let out_idx = dst_row + rx * 4;
            temp[out_idx] = acc[0].round().clamp(0.0, 255.0) as u8;
            temp[out_idx + 1] = acc[1].round().clamp(0.0, 255.0) as u8;
            temp[out_idx + 2] = acc[2].round().clamp(0.0, 255.0) as u8;
            temp[out_idx + 3] = acc[3].round().clamp(0.0, 255.0) as u8;
        }
    }

    // Vertical pass from scratch buffer back into `pixels`.
    for ry in 0..rh {
        let dst_row = (y0 + ry) * img_w * 4;
        for rx in 0..rw {
            let mut acc = [0.0f32; 4];
            for (k_idx, &weight) in kernel.iter().enumerate() {
                let offset = (k_idx as isize) - (radius as isize);
                let sy = (ry as isize + offset).clamp(0, (rh - 1) as isize) as usize;
                let idx = (sy * rw + rx) * 4;
                acc[0] += f32::from(temp[idx]) * weight;
                acc[1] += f32::from(temp[idx + 1]) * weight;
                acc[2] += f32::from(temp[idx + 2]) * weight;
                acc[3] += f32::from(temp[idx + 3]) * weight;
            }
            let out_idx = dst_row + (x0 + rx) * 4;
            pixels[out_idx] = acc[0].round().clamp(0.0, 255.0) as u8;
            pixels[out_idx + 1] = acc[1].round().clamp(0.0, 255.0) as u8;
            pixels[out_idx + 2] = acc[2].round().clamp(0.0, 255.0) as u8;
            pixels[out_idx + 3] = acc[3].round().clamp(0.0, 255.0) as u8;
        }
    }
}

fn render_op(pixmap: &mut PixmapMut<'_>, op: &AnnotationOp, coord_scale: f32, style_scale: f32) {
    match op {
        AnnotationOp::Rect { bounds, style, .. } => {
            draw_rect(pixmap, *bounds, style, coord_scale, style_scale)
        }
        AnnotationOp::Ellipse { bounds, style, .. } => {
            draw_ellipse(pixmap, *bounds, style, coord_scale, style_scale)
        }
        AnnotationOp::Line {
            start, end, style, ..
        } => draw_line(pixmap, *start, *end, style, coord_scale, style_scale),
        AnnotationOp::Arrow {
            start, end, style, ..
        } => draw_arrow(pixmap, *start, *end, style, coord_scale, style_scale),
        AnnotationOp::Freehand { points, style, .. } => {
            draw_polyline(pixmap, points, style, coord_scale, style_scale, false)
        }
        AnnotationOp::Highlighter { points, style, .. } => {
            draw_polyline(pixmap, points, style, coord_scale, style_scale, true)
        }
        AnnotationOp::StepBadge {
            center,
            number,
            radius,
            style,
            ..
        } => draw_step_badge(pixmap, *center, *number, *radius, style, coord_scale, style_scale),
        AnnotationOp::Text {
            origin,
            text: content,
            max_width,
            style,
            ..
        } => {
            let scaled_origin = PointF32::new(origin.x * coord_scale, origin.y * coord_scale);
            let color = style.color.with_opacity(style.opacity);
            let _ = text::draw_text(
                pixmap,
                scaled_origin,
                content,
                style.font_size * style_scale,
                max_width.map(|mw| mw * coord_scale),
                color,
            );
        }
        AnnotationOp::Mosaic {
            bounds, block_size, ..
        } => {
            let scaled = scale_rect(*bounds, coord_scale);
            let scaled_block = ((f32::from((*block_size).min(u32::from(u16::MAX)) as u16)
                * style_scale)
                .round() as u32)
                .max(2);
            let w = pixmap.width();
            let h = pixmap.height();
            apply_mosaic_in_place(pixmap.data_mut(), w, h, scaled, scaled_block);
        }
        AnnotationOp::Blur { bounds, sigma, .. } => {
            let scaled = scale_rect(*bounds, coord_scale);
            let w = pixmap.width();
            let h = pixmap.height();
            apply_gaussian_blur_in_place(pixmap.data_mut(), w, h, scaled, sigma * style_scale);
        }
    }
}

fn draw_rect(
    pixmap: &mut PixmapMut<'_>,
    bounds: RectI32,
    style: &ToolStyle,
    coord_scale: f32,
    style_scale: f32,
) {
    let r = normalize_rect(bounds);
    if r.is_empty() {
        return;
    }
    let Some(sk_rect) = Rect::from_xywh(
        (r.x as f32) * coord_scale,
        (r.y as f32) * coord_scale,
        (r.width as f32) * coord_scale,
        (r.height as f32) * coord_scale,
    ) else {
        return;
    };
    let path = PathBuilder::from_rect(sk_rect);
    let paint = make_paint(style.color.with_opacity(style.opacity), BlendMode::SourceOver);
    if style.fill {
        pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    } else {
        let stroke = make_stroke(
            style.stroke_width * style_scale,
            LineCap::Square,
            LineJoin::Miter,
        );
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_ellipse(
    pixmap: &mut PixmapMut<'_>,
    bounds: RectI32,
    style: &ToolStyle,
    coord_scale: f32,
    style_scale: f32,
) {
    let r = normalize_rect(bounds);
    if r.is_empty() {
        return;
    }
    let Some(sk_rect) = Rect::from_xywh(
        (r.x as f32) * coord_scale,
        (r.y as f32) * coord_scale,
        (r.width as f32) * coord_scale,
        (r.height as f32) * coord_scale,
    ) else {
        return;
    };
    let Some(path) = PathBuilder::from_oval(sk_rect) else {
        return;
    };
    let paint = make_paint(style.color.with_opacity(style.opacity), BlendMode::SourceOver);
    if style.fill {
        pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    } else {
        let stroke = make_stroke(
            style.stroke_width * style_scale,
            LineCap::Round,
            LineJoin::Round,
        );
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_line(
    pixmap: &mut PixmapMut<'_>,
    start: PointF32,
    end: PointF32,
    style: &ToolStyle,
    coord_scale: f32,
    style_scale: f32,
) {
    let mut pb = PathBuilder::new();
    pb.move_to(start.x * coord_scale, start.y * coord_scale);
    pb.line_to(end.x * coord_scale, end.y * coord_scale);
    let Some(path) = pb.finish() else {
        return;
    };
    let paint = make_paint(style.color.with_opacity(style.opacity), BlendMode::SourceOver);
    let stroke = make_stroke(
        style.stroke_width * style_scale,
        LineCap::Round,
        LineJoin::Round,
    );
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn draw_arrow(
    pixmap: &mut PixmapMut<'_>,
    start: PointF32,
    end: PointF32,
    style: &ToolStyle,
    coord_scale: f32,
    style_scale: f32,
) {
    let sx = start.x * coord_scale;
    let sy = start.y * coord_scale;
    let ex = end.x * coord_scale;
    let ey = end.y * coord_scale;
    let dx = ex - sx;
    let dy = ey - sy;
    let len = (dx * dx + dy * dy).sqrt();
    if len <= 0.5 {
        return;
    }

    let sw = (style.stroke_width * style_scale).max(1.0);
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;

    let max_head = (len * 0.65).max(1.0);
    let min_head = (10.0 * style_scale).min(max_head);
    let head_len = (sw * 4.0).clamp(min_head, max_head);
    let head_half_w = head_len * 0.48;
    let shaft_end_x = ex - ux * (head_len * 0.72);
    let shaft_end_y = ey - uy * (head_len * 0.72);

    let paint = make_paint(style.color.with_opacity(style.opacity), BlendMode::SourceOver);

    // Shaft
    let mut shaft_pb = PathBuilder::new();
    shaft_pb.move_to(sx, sy);
    shaft_pb.line_to(shaft_end_x, shaft_end_y);
    if let Some(shaft_path) = shaft_pb.finish() {
        let stroke = make_stroke(sw, LineCap::Round, LineJoin::Round);
        pixmap.stroke_path(&shaft_path, &paint, &stroke, Transform::identity(), None);
    }

    // Crisp triangular arrowhead
    let base_x = ex - ux * head_len;
    let base_y = ey - uy * head_len;
    let mut head_pb = PathBuilder::new();
    head_pb.move_to(ex, ey);
    head_pb.line_to(base_x + px * head_half_w, base_y + py * head_half_w);
    head_pb.line_to(base_x - px * head_half_w, base_y - py * head_half_w);
    head_pb.close();
    if let Some(head_path) = head_pb.finish() {
        pixmap.fill_path(&head_path, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_polyline(
    pixmap: &mut PixmapMut<'_>,
    points: &[PointF32],
    style: &ToolStyle,
    coord_scale: f32,
    style_scale: f32,
    is_highlighter: bool,
) {
    if points.is_empty() {
        return;
    }
    let width = if is_highlighter {
        (style.stroke_width * 3.5 * style_scale).max(8.0 * style_scale)
    } else {
        (style.stroke_width * style_scale).max(1.0)
    };
    let color = if is_highlighter {
        style.color.with_opacity((style.opacity * 0.35).min(0.45))
    } else {
        style.color.with_opacity(style.opacity)
    };
    let paint = make_paint(color, BlendMode::SourceOver);

    if points.len() == 1 {
        let p = points[0];
        if let Some(circle) =
            PathBuilder::from_circle(p.x * coord_scale, p.y * coord_scale, width * 0.5)
        {
            pixmap.fill_path(&circle, &paint, FillRule::Winding, Transform::identity(), None);
        }
        return;
    }

    if let Some(path) = build_smooth_path(points, coord_scale) {
        let stroke = make_stroke(width, LineCap::Round, LineJoin::Round);
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn build_smooth_path(points: &[PointF32], scale: f32) -> Option<Path> {
    let mut pb = PathBuilder::new();
    pb.move_to(points[0].x * scale, points[0].y * scale);
    if points.len() == 2 {
        pb.line_to(points[1].x * scale, points[1].y * scale);
    } else {
        for i in 1..(points.len() - 1) {
            let p0 = points[i];
            let p1 = points[i + 1];
            let mid_x = (p0.x + p1.x) * 0.5 * scale;
            let mid_y = (p0.y + p1.y) * 0.5 * scale;
            pb.quad_to(p0.x * scale, p0.y * scale, mid_x, mid_y);
        }
        let last = points[points.len() - 1];
        pb.line_to(last.x * scale, last.y * scale);
    }
    pb.finish()
}

fn draw_step_badge(
    pixmap: &mut PixmapMut<'_>,
    center: PointF32,
    number: u32,
    radius: f32,
    style: &ToolStyle,
    coord_scale: f32,
    style_scale: f32,
) {
    let cx = center.x * coord_scale;
    let cy = center.y * coord_scale;
    let r = (radius * style_scale).max(6.0);

    if let Some(circle) = PathBuilder::from_circle(cx, cy, r) {
        let fill_paint = make_paint(style.color.with_opacity(style.opacity), BlendMode::SourceOver);
        pixmap.fill_path(
            &circle,
            &fill_paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );

        let halo_paint = make_paint(ColorRgba::WHITE.with_opacity(style.opacity), BlendMode::SourceOver);
        let halo_stroke = make_stroke((1.5 * style_scale).max(1.0), LineCap::Round, LineJoin::Round);
        pixmap.stroke_path(&circle, &halo_paint, &halo_stroke, Transform::identity(), None);
    }

    let label = number.to_string();
    let font_size = if label.len() >= 2 { r * 0.95 } else { r * 1.15 };
    text::draw_text_centered(
        pixmap,
        PointF32::new(cx, cy),
        &label,
        font_size,
        ColorRgba::WHITE.with_opacity(style.opacity),
    );
}

fn make_paint(color: ColorRgba, blend_mode: BlendMode) -> Paint<'static> {
    let mut paint = Paint {
        anti_alias: true,
        blend_mode,
        ..Paint::default()
    };
    paint.set_color(Color::from_rgba8(color.r, color.g, color.b, color.a));
    paint
}

fn make_stroke(width: f32, line_cap: LineCap, line_join: LineJoin) -> Stroke {
    Stroke {
        width: width.max(0.5),
        line_cap,
        line_join,
        ..Stroke::default()
    }
}

fn scale_rect(rect: RectI32, scale: f32) -> RectI32 {
    let r = normalize_rect(rect);
    RectI32::new(
        ((r.x as f32) * scale).floor() as i32,
        ((r.y as f32) * scale).floor() as i32,
        ((r.width as f32) * scale).ceil() as i32,
        ((r.height as f32) * scale).ceil() as i32,
    )
}

fn clip_to_image(bounds: RectI32, width: u32, height: u32) -> Option<RectI32> {
    let norm = normalize_rect(bounds);
    let img = RectI32::new(
        0,
        0,
        i32::try_from(width).unwrap_or(i32::MAX),
        i32::try_from(height).unwrap_or(i32::MAX),
    );
    norm.intersect(img)
}

fn build_gaussian_kernel(sigma: f32, radius: usize) -> Vec<f32> {
    let mut kernel = Vec::with_capacity(radius * 2 + 1);
    let two_sigma_sq = 2.0 * sigma * sigma;
    let mut sum = 0.0f32;
    for i in 0..=(radius * 2) {
        let x = (i as f32) - (radius as f32);
        let v = (-(x * x) / two_sigma_sq).exp();
        kernel.push(v);
        sum += v;
    }
    if sum > 0.0 {
        for w in &mut kernel {
            *w /= sum;
        }
    }
    kernel
}

fn straight_to_premul(src: &[u8], dst: &mut [u8]) {
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0.iter_mut())
    {
        let a = u16::from(s[3]);
        if a == 255 {
            d.copy_from_slice(s);
        } else if a == 0 {
            d.copy_from_slice(&[0, 0, 0, 0]);
        } else {
            d[0] = ((u16::from(s[0]) * a + 127) / 255) as u8;
            d[1] = ((u16::from(s[1]) * a + 127) / 255) as u8;
            d[2] = ((u16::from(s[2]) * a + 127) / 255) as u8;
            d[3] = s[3];
        }
    }
}

fn premul_to_straight(src: &[u8], dst: &mut [u8]) {
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0.iter_mut())
    {
        match s[3] {
            255 => d.copy_from_slice(s),
            0 => d.copy_from_slice(&[0, 0, 0, 0]),
            alpha => {
                let a = u16::from(alpha);
                let half = a / 2;
                d[0] = (u16::from(s[0]) * 255 + half)
                    .checked_div(a)
                    .unwrap_or(0)
                    .min(255) as u8;
                d[1] = (u16::from(s[1]) * 255 + half)
                    .checked_div(a)
                    .unwrap_or(0)
                    .min(255) as u8;
                d[2] = (u16::from(s[2]) * 255 + half)
                    .checked_div(a)
                    .unwrap_or(0)
                    .min(255) as u8;
                d[3] = alpha;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_all_vector_shapes_mosaic_and_blur() {
        // Checkerboard base image so mosaic and blur produce measurable pixel changes.
        let mut base = RgbaBuffer::new_blank(160, 120).unwrap();
        for y in 0..120 {
            for x in 0..160 {
                let c = if ((x / 4) + (y / 4)) % 2 == 0 {
                    [240, 240, 240, 255]
                } else {
                    [20, 20, 20, 255]
                };
                base.set_pixel(x, y, c);
            }
        }

        let mut doc = AnnotationDoc::new();
        let id = doc.alloc_id();
        doc.push_op(AnnotationOp::Mosaic {
            id,
            bounds: RectI32::new(8, 8, 40, 40),
            block_size: 8,
        });
        let id = doc.alloc_id();
        doc.push_op(AnnotationOp::Blur {
            id,
            bounds: RectI32::new(56, 8, 40, 40),
            sigma: 3.0,
        });
        let id = doc.alloc_id();
        doc.push_op(AnnotationOp::Rect {
            id,
            bounds: RectI32::new(104, 8, 44, 36),
            style: ToolStyle {
                color: ColorRgba::FLUENT_BLUE,
                stroke_width: 3.0,
                ..ToolStyle::default()
            },
        });
        let id = doc.alloc_id();
        doc.push_op(AnnotationOp::Ellipse {
            id,
            bounds: RectI32::new(10, 60, 40, 40),
            style: ToolStyle {
                color: ColorRgba::GREEN,
                fill: true,
                ..ToolStyle::default()
            },
        });
        let id = doc.alloc_id();
        doc.push_op(AnnotationOp::Arrow {
            id,
            start: PointF32::new(60.0, 70.0),
            end: PointF32::new(140.0, 100.0),
            style: ToolStyle::default(),
        });
        let id = doc.alloc_id();
        doc.push_op(AnnotationOp::Freehand {
            id,
            points: vec![
                PointF32::new(60.0, 55.0),
                PointF32::new(80.0, 62.0),
                PointF32::new(100.0, 52.0),
            ],
            style: ToolStyle::default(),
        });
        let id = doc.alloc_id();
        doc.push_op(AnnotationOp::Highlighter {
            id,
            points: vec![PointF32::new(10.0, 110.0), PointF32::new(140.0, 110.0)],
            style: ToolStyle {
                color: ColorRgba::YELLOW,
                stroke_width: 4.0,
                ..ToolStyle::default()
            },
        });

        let baked = render_annotated(&base, &doc, 1.0).unwrap();
        assert_eq!(baked.size(), base.size());

        // Mosaic tile (8..16, 8..16) should now be uniform across all pixels inside the tile.
        let mosaic_sample = baked.get_pixel(8, 8).unwrap();
        assert_eq!(baked.get_pixel(15, 15).unwrap(), mosaic_sample);

        // Blur region should smooth sharp 20/240 contrast into intermediate gray values.
        let blur_mid = baked.get_pixel(72, 24).unwrap();
        assert!(blur_mid[0] > 30 && blur_mid[0] < 230);

        // Filled green ellipse center should be green.
        assert_eq!(baked.get_pixel(30, 80).unwrap(), [67, 160, 71, 255]);
    }

    #[test]
    fn renders_step_badge_and_cropped_region() {
        let base = RgbaBuffer::new_solid(200, 150, [255, 255, 255, 255]).unwrap();
        let mut doc = AnnotationDoc::new();
        let id = doc.alloc_id();
        doc.push_op(AnnotationOp::StepBadge {
            id,
            center: PointF32::new(40.0, 40.0),
            number: 1,
            radius: 14.0,
            style: ToolStyle {
                color: ColorRgba::RED,
                ..ToolStyle::default()
            },
        });

        let cropped = render_cropped(&base, &RectI32::new(20, 20, 100, 80), &doc).unwrap();
        assert_eq!(cropped.width(), 100);
        assert_eq!(cropped.height(), 80);
        // Perimeter of badge should differ from solid white.
        assert_ne!(cropped.get_pixel(32, 40).unwrap(), [255, 255, 255, 255]);
    }

    #[test]
    fn short_arrow_at_225_percent_style_scale_does_not_panic() {
        let base = RgbaBuffer::new_solid(120, 120, [255, 255, 255, 255]).unwrap();
        let mut doc = AnnotationDoc::new();
        let id = doc.alloc_id();
        doc.push_op(AnnotationOp::Arrow {
            id,
            start: PointF32::new(40.0, 40.0),
            end: PointF32::new(48.0, 46.0),
            style: ToolStyle {
                color: ColorRgba::RED,
                stroke_width: 4.0,
                ..ToolStyle::default()
            },
        });
        let baked = render_annotated_with_scales(&base, &doc, 1.0, 2.25).unwrap();
        assert_eq!(baked.size(), base.size());
    }
}
