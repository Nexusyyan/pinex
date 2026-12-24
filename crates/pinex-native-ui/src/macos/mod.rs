//! Native macOS AppKit / QuartzCore zero-WebView capture overlay and floating pin panels.

#![cfg(target_os = "macos")]

pub mod feedback_toast;
pub mod ocr_panel;
pub mod overlay;
mod overlay_hud;
pub mod pin;
pub mod record_hud;
pub mod scroll_hud;

use std::ptr;

use objc2_app_kit::NSScreen;
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize};
use pinex_core::geometry::RectI32;
use pinex_core::image_buf::RgbaBuffer;

pub use feedback_toast::PinexFeedbackToast;
pub use ocr_panel::PinexOcrPanel;
pub use overlay::PinexOverlayPanel;
pub use pin::PinexPinPanel;
pub use record_hud::PinexRecordHud;
pub use scroll_hud::PinexScrollHud;

/// Converts a straight-alpha sRGB `RgbaBuffer` into an immutable `CGImage` backed by an
/// owned `CFData` `CGDataProvider` with premultiplied RGBA8 pixels for crisp `CALayer` display.
pub(crate) fn rgba_buffer_to_cg_image(
    buf: &RgbaBuffer,
    should_interpolate: bool,
) -> Option<CFRetained<CGImage>> {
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

    let cf_data = CFData::from_bytes(&premul);
    let provider = CGDataProvider::with_cf_data(Some(&cf_data))?;
    let color_space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
        .or_else(CGColorSpace::new_device_rgb)?;
    let bitmap_info = CGBitmapInfo::from_bits_retain(
        CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
    );

    unsafe {
        CGImage::new(
            width,
            height,
            8,
            32,
            bytes_per_row,
            Some(&color_space),
            bitmap_info,
            Some(&provider),
            ptr::null(),
            should_interpolate,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

/// Returns the logical point height of the primary macOS display (whose bottom-left is AppKit `(0, 0)`).
pub(crate) fn primary_display_height(mtm: MainThreadMarker) -> f64 {
    let screens = NSScreen::screens(mtm);
    if let Some(primary) = screens.firstObject() {
        return primary.frame().size.height;
    }
    NSScreen::mainScreen(mtm)
        .map(|s| s.frame().size.height)
        .unwrap_or(0.0)
}

/// Returns the usable work area (`NSScreen::visibleFrame`, excluding macOS Dock and Menu Bar)
/// for every connected display in CoreGraphics top-left logical coordinates.
pub(crate) fn visible_work_areas(mtm: MainThreadMarker) -> Vec<RectI32> {
    let primary_h = primary_display_height(mtm);
    let screens = NSScreen::screens(mtm);
    let mut out = Vec::with_capacity(screens.count());
    for screen in screens.iter() {
        let vf = screen.visibleFrame();
        let x = vf.origin.x.round() as i32;
        let w = vf.size.width.round().max(1.0) as i32;
        let h = vf.size.height.round().max(1.0) as i32;
        let y = if primary_h > 0.0 {
            (primary_h - (vf.origin.y + vf.size.height)).round() as i32
        } else {
            vf.origin.y.round() as i32
        };
        out.push(RectI32::new(x, y, w, h));
    }
    out
}

/// Returns the usable work area (`visibleFrame`) of the display containing `rect`,
/// falling back to `fallback` if unavailable.
pub(crate) fn visible_work_area_for_rect(
    mtm: MainThreadMarker,
    rect: RectI32,
    fallback: RectI32,
) -> RectI32 {
    let areas = visible_work_areas(mtm);
    let cx = rect.x + rect.width / 2;
    let cy = rect.y + rect.height / 2;
    areas
        .iter()
        .copied()
        .find(|a| cx >= a.x && cy >= a.y && cx < a.right() && cy < a.bottom())
        .or_else(|| areas.first().copied())
        .unwrap_or(fallback)
}

/// Converts a CoreGraphics global rect (origin at primary display top-left, Y downward) into
/// an AppKit global screen `NSRect` (origin at primary display bottom-left, Y upward).
pub(crate) fn cg_rect_to_appkit_rect(rect: RectI32, primary_display_height: f64) -> NSRect {
    let w = f64::from(rect.width.max(1));
    let h = f64::from(rect.height.max(1));
    let y = if primary_display_height > 0.0 {
        primary_display_height - (f64::from(rect.y) + h)
    } else {
        f64::from(rect.y)
    };
    NSRect::new(NSPoint::new(f64::from(rect.x), y), NSSize::new(w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cg_rect_to_appkit_rect_flips_y_against_primary_display_height() {
        // Full-screen single Retina display (1470x956 logical points).
        let full = cg_rect_to_appkit_rect(RectI32::new(0, 0, 1470, 956), 956.0);
        assert_eq!(full.origin.x, 0.0);
        assert_eq!(full.origin.y, 0.0);
        assert_eq!(full.size.width, 1470.0);
        assert_eq!(full.size.height, 956.0);

        // Selection near top of primary display (CG y=40, h=200 -> AppKit y=716).
        let top_crop = cg_rect_to_appkit_rect(RectI32::new(100, 40, 300, 200), 956.0);
        assert_eq!(top_crop.origin.x, 100.0);
        assert_eq!(top_crop.origin.y, 716.0);

        // Dual display with secondary monitor stacked above primary (CG y=-1080, total h=2036).
        let stacked = cg_rect_to_appkit_rect(RectI32::new(0, -1080, 1920, 2036), 956.0);
        assert_eq!(stacked.origin.y, 0.0);
        assert_eq!(stacked.size.height, 2036.0);
    }

    #[test]
    fn rgba_buffer_to_cg_image_preserves_full_retina_dimensions() {
        let _guard = crate::pin_manager::tests::BUFFER_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let buf = RgbaBuffer::new_solid(294, 192, [32, 128, 224, 255]).expect("solid buffer");
        let img = rgba_buffer_to_cg_image(&buf, false).expect("cg image created");
        assert_eq!(CGImage::width(Some(&img)), 294);
        assert_eq!(CGImage::height(Some(&img)), 192);
    }
}
