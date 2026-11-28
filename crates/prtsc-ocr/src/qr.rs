use crate::OcrError;
use crate::protocol::QrDetection;

/// Decodes all QR codes present in a PNG (or image) payload using pure-Rust `rqrr`.
pub fn decode_qr_from_png(png_bytes: &[u8]) -> Result<Vec<QrDetection>, OcrError> {
    if png_bytes.is_empty() {
        return Ok(Vec::new());
    }
    let dyn_img = image::load_from_memory(png_bytes)
        .map_err(|err| OcrError::Backend(format!("failed to decode image for QR scan: {err}")))?;
    let gray = dyn_img.to_luma8();
    let (width, height) = gray.dimensions();
    if width == 0 || height == 0 {
        return Ok(Vec::new());
    }

    let raw = gray.as_raw();
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(
        width as usize,
        height as usize,
        |x, y| raw[y * (width as usize) + x],
    );

    let grids = prepared.detect_grids();
    let w_f = width as f32;
    let h_f = height as f32;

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

    Ok(detections)
}
