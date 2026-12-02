use image::imageops::FilterType;
use image::{DynamicImage, RgbaImage};

use crate::OcrError;
use crate::protocol::QrDetection;

/// Maximum image side length fed into `rqrr` QR detection to keep 4K captures fast.
const MAX_QR_SCAN_DIM: u32 = 1600;

/// Decodes all QR codes present in an already-decoded `RgbaImage` using pure-Rust `rqrr`.
///
/// Automatically downsamples oversized (>1600 px) captures before greyscale scanning so 4K
/// screenshots never stall OCR waiting on full-resolution QR finder sweeps.
#[must_use]
pub fn decode_qr_from_rgba(rgba: &RgbaImage) -> Vec<QrDetection> {
    let (orig_w, orig_h) = rgba.dimensions();
    if orig_w == 0 || orig_h == 0 {
        return Vec::new();
    }

    let max_side = orig_w.max(orig_h);
    let (scan_w, scan_h, luma_buf) = if max_side > MAX_QR_SCAN_DIM {
        let scale = f64::from(MAX_QR_SCAN_DIM) / f64::from(max_side);
        let next_w = ((f64::from(orig_w) * scale).round() as u32).clamp(1, MAX_QR_SCAN_DIM);
        let next_h = ((f64::from(orig_h) * scale).round() as u32).clamp(1, MAX_QR_SCAN_DIM);
        let gray_full = rgba_to_luma(rgba);
        let resized = image::imageops::resize(&gray_full, next_w, next_h, FilterType::Triangle);
        (next_w, next_h, resized)
    } else {
        (orig_w, orig_h, rgba_to_luma(rgba))
    };

    let raw = luma_buf.as_raw();
    let stride = scan_w as usize;
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(
        stride,
        scan_h as usize,
        |x, y| raw[y * stride + x],
    );

    let grids = prepared.detect_grids();
    let w_f = scan_w as f32;
    let h_f = scan_h as f32;

    let mut detections = Vec::new();
    for grid in grids {
        if let Ok((_meta, content)) = grid.decode() {
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;

            for pt in &grid.bounds {
                min_x = min_x.min(pt.x as f32);
                min_y = min_y.min(pt.y as f32);
                max_x = max_x.max(pt.x as f32);
                max_y = max_y.max(pt.y as f32);
            }

            let x = (min_x / w_f).clamp(0.0, 1.0);
            let y = (min_y / h_f).clamp(0.0, 1.0);
            let bw = ((max_x - min_x) / w_f).clamp(0.0, 1.0 - x);
            let bh = ((max_y - min_y) / h_f).clamp(0.0, 1.0 - y);

            detections.push(QrDetection {
                payload: content,
                norm_bbox: [x, y, bw, bh],
            });
        }
    }

    detections
}

/// Decodes all QR codes present in a PNG (or image) payload using pure-Rust `rqrr`.
pub fn decode_qr_from_png(png_bytes: &[u8]) -> Result<Vec<QrDetection>, OcrError> {
    if png_bytes.is_empty() {
        return Ok(Vec::new());
    }
    let dyn_img = image::load_from_memory(png_bytes)
        .map_err(|err| OcrError::Backend(format!("failed to decode image for QR scan: {err}")))?;
    Ok(decode_qr_from_rgba(&dyn_img.to_rgba8()))
}

fn rgba_to_luma(rgba: &RgbaImage) -> image::GrayImage {
    let (w, h) = rgba.dimensions();
    let mut out = vec![0u8; (w as usize) * (h as usize)];
    for (dst, px) in out.iter_mut().zip(rgba.as_raw().as_chunks::<4>().0.iter()) {
        // Fast integer Rec.601 luma approximation.
        *dst = ((u32::from(px[0]) * 77 + u32::from(px[1]) * 150 + u32::from(px[2]) * 29) >> 8) as u8;
    }
    image::GrayImage::from_raw(w, h, out)
        .unwrap_or_else(|| DynamicImage::ImageRgba8(rgba.clone()).to_luma8())
}
