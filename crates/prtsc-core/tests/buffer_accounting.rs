//! Isolated process-level verification of exact `RgbaBuffer` atomic Drop byte accounting.

use prtsc_core::{RectI32, RgbaBuffer, live_buffer_bytes};

#[test]
fn drop_accounting_tracks_exact_bytes_across_create_clone_crop_and_drop() {
    assert_eq!(live_buffer_bytes(), 0);

    let buf = RgbaBuffer::new_solid(100, 50, [10, 20, 30, 255]).unwrap();
    let buf_bytes = (100 * 50 * 4) as u64;
    assert_eq!(live_buffer_bytes(), buf_bytes);

    let cloned = buf.clone();
    assert_eq!(live_buffer_bytes(), buf_bytes * 2);

    let cropped = cloned.crop(&RectI32::new(10, 10, 20, 10)).unwrap();
    let crop_bytes = (20 * 10 * 4) as u64;
    assert_eq!(live_buffer_bytes(), buf_bytes * 2 + crop_bytes);
    assert_eq!(cropped.get_pixel(0, 0), Some([10, 20, 30, 255]));

    drop(cropped);
    assert_eq!(live_buffer_bytes(), buf_bytes * 2);

    drop(cloned);
    assert_eq!(live_buffer_bytes(), buf_bytes);

    let pixels = buf.into_pixels();
    assert_eq!(pixels.len(), buf_bytes as usize);
    assert_eq!(live_buffer_bytes(), 0);
}
