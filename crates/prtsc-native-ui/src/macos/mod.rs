//! Native macOS AppKit / QuartzCore zero-WebView capture overlay and floating pin panels.

#![cfg(target_os = "macos")]

pub mod overlay;
pub mod pin;

use std::ffi::c_void;

use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use prtsc_core::image_buf::RgbaBuffer;

pub use overlay::PrtscOverlayPanel;
pub use pin::PrtscPinPanel;

/// Converts a straight-alpha `RgbaBuffer` into an immutable `CGImage` backed by
/// premultiplied RGBA8 pixels for zero-copy `CALayer` presentation.
pub(crate) fn rgba_buffer_to_cg_image(buf: &RgbaBuffer) -> Option<CFRetained<CGImage>> {
    let width = buf.width() as usize;
    let height = buf.height() as usize;
    if width == 0 || height == 0 {
        return None;
    }
    let bytes_per_row = width.checked_mul(4)?;
    let total_bytes = bytes_per_row.checked_mul(height)?;

    let mut premul = vec![0_u8; total_bytes];
    for (src, dst) in buf
        .pixels()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(premul.as_chunks_mut::<4>().0.iter_mut())
    {
        let a = u16::from(src[3]);
        if a == 255 {
            dst.copy_from_slice(src);
        } else if a == 0 {
            dst.copy_from_slice(&[0, 0, 0, 0]);
        } else {
            dst[0] = ((u16::from(src[0]) * a + 127) / 255) as u8;
            dst[1] = ((u16::from(src[1]) * a + 127) / 255) as u8;
            dst[2] = ((u16::from(src[2]) * a + 127) / 255) as u8;
            dst[3] = src[3];
        }
    }

    let color_space = CGColorSpace::new_device_rgb()?;
    let bitmap_info =
        CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;

    let ctx = unsafe {
        CGBitmapContextCreate(
            premul.as_mut_ptr().cast::<c_void>(),
            width,
            height,
            8,
            bytes_per_row,
            Some(&color_space),
            bitmap_info,
        )
    }?;
    CGBitmapContextCreateImage(Some(&ctx))
}
