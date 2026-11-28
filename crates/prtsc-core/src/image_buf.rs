//! RGBA pixel buffer with explicit Drop byte accounting, codecs, and lossless pin compression.

use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::codecs::webp::WebPEncoder;
use image::{ColorType, ImageEncoder, ImageReader};
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::geometry::{RectI32, SizeU32, normalize_rect};

static LIVE_BUFFER_BYTES: AtomicU64 = AtomicU64::new(0);

/// Returns the total raw pixel bytes currently held by live [`RgbaBuffer`] instances.
#[must_use]
pub fn live_buffer_bytes() -> u64 {
    LIVE_BUFFER_BYTES.load(Ordering::Relaxed)
}

/// Straight-alpha 8-bit RGBA image buffer with atomic allocation/drop accounting.
#[derive(Debug, PartialEq, Eq)]
pub struct RgbaBuffer {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    tracked_bytes: usize,
}

impl RgbaBuffer {
    /// Wraps an existing tightly-packed RGBA8 buffer after validating its byte length.
    pub fn from_raw(width: u32, height: u32, pixels: Vec<u8>) -> CoreResult<Self> {
        let expected = expected_byte_len(width, height)?;
        if pixels.len() != expected {
            return Err(CoreError::BufferSizeMismatch {
                expected,
                actual: pixels.len(),
            });
        }
        LIVE_BUFFER_BYTES.fetch_add(expected as u64, Ordering::Relaxed);
        Ok(Self {
            width,
            height,
            pixels,
            tracked_bytes: expected,
        })
    }

    /// Allocates a zero-initialized transparent RGBA buffer.
    pub fn new_blank(width: u32, height: u32) -> CoreResult<Self> {
        let len = expected_byte_len(width, height)?;
        Self::from_raw(width, height, vec![0u8; len])
    }

    /// Allocates an RGBA buffer filled with a uniform `[r, g, b, a]` color.
    pub fn new_solid(width: u32, height: u32, rgba: [u8; 4]) -> CoreResult<Self> {
        let len = expected_byte_len(width, height)?;
        let mut pixels = Vec::with_capacity(len);
        for _ in 0..(len / 4) {
            pixels.extend_from_slice(&rgba);
        }
        Self::from_raw(width, height, pixels)
    }

    /// Image width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Image height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Image dimensions.
    #[must_use]
    pub const fn size(&self) -> SizeU32 {
        SizeU32::new(self.width, self.height)
    }

    /// Length of the RGBA pixel payload in bytes.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.pixels.len()
    }

    /// Immutable slice of tightly-packed RGBA8 bytes.
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Mutable slice of tightly-packed RGBA8 bytes (length cannot change).
    #[must_use]
    pub fn pixels_mut(&mut self) -> &mut [u8] {
        &mut self.pixels
    }

    /// Consumes the buffer and returns the raw pixel vector while decrementing live accounting.
    #[must_use]
    pub fn into_pixels(mut self) -> Vec<u8> {
        std::mem::take(&mut self.pixels)
    }

    /// Reads a single `[r, g, b, a]` pixel if coordinates are in bounds.
    #[must_use]
    pub fn get_pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        Some([
            self.pixels[idx],
            self.pixels[idx + 1],
            self.pixels[idx + 2],
            self.pixels[idx + 3],
        ])
    }

    /// Writes a single `[r, g, b, a]` pixel if coordinates are in bounds.
    pub fn set_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]) -> bool {
        if x >= self.width || y >= self.height {
            return false;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        self.pixels[idx..idx + 4].copy_from_slice(&rgba);
        true
    }

    /// Crops a sub-rectangle from the image, clamping it to the image bounds.
    pub fn crop(&self, rect: &RectI32) -> CoreResult<Self> {
        let norm = normalize_rect(*rect);
        let img_bounds = RectI32::new(
            0,
            0,
            i32::try_from(self.width).unwrap_or(i32::MAX),
            i32::try_from(self.height).unwrap_or(i32::MAX),
        );
        let clipped = norm
            .intersect(img_bounds)
            .ok_or_else(|| CoreError::InvalidCropRect(format!("{rect:?} outside {}x{}", self.width, self.height)))?;

        let crop_x = clipped.x as usize;
        let crop_y = clipped.y as usize;
        let crop_w = clipped.width as u32;
        let crop_h = clipped.height as u32;
        let row_bytes = (crop_w as usize) * 4;
        let src_stride = (self.width as usize) * 4;

        let mut out = vec![0u8; row_bytes * (crop_h as usize)];
        for row in 0..(crop_h as usize) {
            let src_start = (crop_y + row) * src_stride + crop_x * 4;
            let dst_start = row * row_bytes;
            out[dst_start..dst_start + row_bytes]
                .copy_from_slice(&self.pixels[src_start..src_start + row_bytes]);
        }

        Self::from_raw(crop_w, crop_h, out)
    }

    /// Encodes the buffer as lossless PNG bytes.
    pub fn encode_png(&self) -> CoreResult<Vec<u8>> {
        let mut out = Vec::new();
        let encoder = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive);
        encoder
            .write_image(&self.pixels, self.width, self.height, ColorType::Rgba8.into())
            .map_err(|err| CoreError::ImageEncode(err.to_string()))?;
        Ok(out)
    }

    /// Encodes the buffer as JPEG bytes (quality clamped to `1..=100`), compositing alpha onto white.
    pub fn encode_jpeg(&self, quality: u8) -> CoreResult<Vec<u8>> {
        let q = quality.clamp(1, 100);
        let pixel_count = (self.width as usize) * (self.height as usize);
        let mut rgb = Vec::with_capacity(pixel_count * 3);
        for px in self.pixels.as_chunks::<4>().0 {
            let a = u16::from(px[3]);
            let inv_a = 255u16 - a;
            let r = ((u16::from(px[0]) * a + 255 * inv_a + 127) / 255) as u8;
            let g = ((u16::from(px[1]) * a + 255 * inv_a + 127) / 255) as u8;
            let b = ((u16::from(px[2]) * a + 255 * inv_a + 127) / 255) as u8;
            rgb.push(r);
            rgb.push(g);
            rgb.push(b);
        }
        let mut out = Vec::new();
        let encoder = JpegEncoder::new_with_quality(&mut out, q);
        encoder
            .write_image(&rgb, self.width, self.height, ColorType::Rgb8.into())
            .map_err(|err| CoreError::ImageEncode(err.to_string()))?;
        Ok(out)
    }

    /// Encodes the buffer as lossless WebP bytes.
    pub fn encode_webp(&self) -> CoreResult<Vec<u8>> {
        let mut out = Vec::new();
        let encoder = WebPEncoder::new_lossless(&mut out);
        encoder
            .write_image(&self.pixels, self.width, self.height, ColorType::Rgba8.into())
            .map_err(|err| CoreError::ImageEncode(err.to_string()))?;
        Ok(out)
    }

    /// Decodes a PNG byte slice into an `RgbaBuffer`.
    pub fn decode_png(bytes: &[u8]) -> CoreResult<Self> {
        let reader = ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
        let dynamic = reader
            .decode()
            .map_err(|err| CoreError::ImageDecode(err.to_string()))?;
        let rgba = dynamic.to_rgba8();
        let (width, height) = rgba.dimensions();
        Self::from_raw(width, height, rgba.into_raw())
    }

    /// Decodes PNG, JPEG, or WebP bytes by sniffing the header format.
    pub fn decode_bytes(bytes: &[u8]) -> CoreResult<Self> {
        let reader = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|err| CoreError::ImageDecode(err.to_string()))?;
        let dynamic = reader
            .decode()
            .map_err(|err| CoreError::ImageDecode(err.to_string()))?;
        let rgba = dynamic.to_rgba8();
        let (width, height) = rgba.dimensions();
        Self::from_raw(width, height, rgba.into_raw())
    }

    /// Fast box-downscaled copy fitting inside `max_dim x max_dim` while preserving aspect ratio.
    pub fn resize_thumbnail(&self, max_dim: u32) -> CoreResult<Self> {
        let max_dim = max_dim.max(1);
        if self.width <= max_dim && self.height <= max_dim {
            return Ok(self.clone());
        }
        let scale = (f64::from(max_dim) / f64::from(self.width))
            .min(f64::from(max_dim) / f64::from(self.height));
        let dst_w = ((f64::from(self.width) * scale).round() as u32).max(1);
        let dst_h = ((f64::from(self.height) * scale).round() as u32).max(1);

        let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
        let x_ratio = f64::from(self.width) / f64::from(dst_w);
        let y_ratio = f64::from(self.height) / f64::from(dst_h);

        for dy in 0..dst_h {
            let sy0 = ((f64::from(dy) * y_ratio).floor() as u32).min(self.height - 1);
            let sy1 = (((f64::from(dy + 1) * y_ratio).ceil() as u32).max(sy0 + 1)).min(self.height);
            for dx in 0..dst_w {
                let sx0 = ((f64::from(dx) * x_ratio).floor() as u32).min(self.width - 1);
                let sx1 =
                    (((f64::from(dx + 1) * x_ratio).ceil() as u32).max(sx0 + 1)).min(self.width);

                let mut sums = [0u64; 4];
                let mut count = 0u64;
                for sy in sy0..sy1 {
                    let row_offset = (sy as usize) * (self.width as usize) * 4;
                    for sx in sx0..sx1 {
                        let idx = row_offset + (sx as usize) * 4;
                        sums[0] += u64::from(self.pixels[idx]);
                        sums[1] += u64::from(self.pixels[idx + 1]);
                        sums[2] += u64::from(self.pixels[idx + 2]);
                        sums[3] += u64::from(self.pixels[idx + 3]);
                        count += 1;
                    }
                }
                let dst_idx = ((dy as usize) * (dst_w as usize) + (dx as usize)) * 4;
                if let Some(r) = sums[0].checked_div(count) {
                    out[dst_idx] = r as u8;
                    out[dst_idx + 1] = (sums[1] / count) as u8;
                    out[dst_idx + 2] = (sums[2] / count) as u8;
                    out[dst_idx + 3] = (sums[3] / count) as u8;
                }
            }
        }
        Self::from_raw(dst_w, dst_h, out)
    }
}

impl Clone for RgbaBuffer {
    fn clone(&self) -> Self {
        LIVE_BUFFER_BYTES.fetch_add(self.tracked_bytes as u64, Ordering::Relaxed);
        Self {
            width: self.width,
            height: self.height,
            pixels: self.pixels.clone(),
            tracked_bytes: self.tracked_bytes,
        }
    }
}

impl Drop for RgbaBuffer {
    fn drop(&mut self) {
        if self.tracked_bytes > 0 {
            LIVE_BUFFER_BYTES.fetch_sub(self.tracked_bytes as u64, Ordering::Relaxed);
            self.tracked_bytes = 0;
        }
    }
}

/// In-memory lossless compression codec for idle pinned images.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompressedFormat {
    Png,
    Webp,
}

/// Losslessly compressed in-memory image backing idle pin windows to cut RAM by 5x-20x.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressedPinImage {
    width: u32,
    height: u32,
    format: CompressedFormat,
    bytes: Vec<u8>,
}

impl CompressedPinImage {
    /// Compresses an [`RgbaBuffer`] losslessly into memory using WebP.
    pub fn from_rgba(image: &RgbaBuffer) -> CoreResult<Self> {
        Self::from_rgba_with_format(image, CompressedFormat::Webp)
    }

    /// Compresses an [`RgbaBuffer`] losslessly using the chosen codec (`Png` or `Webp`).
    pub fn from_rgba_with_format(
        image: &RgbaBuffer,
        format: CompressedFormat,
    ) -> CoreResult<Self> {
        let bytes = match format {
            CompressedFormat::Png => image.encode_png()?,
            CompressedFormat::Webp => image.encode_webp()?,
        };
        Ok(Self {
            width: image.width(),
            height: image.height(),
            format,
            bytes,
        })
    }

    /// Decompresses back into an exact lossless [`RgbaBuffer`].
    pub fn decompress(&self) -> CoreResult<RgbaBuffer> {
        match self.format {
            CompressedFormat::Png => RgbaBuffer::decode_png(&self.bytes),
            CompressedFormat::Webp => RgbaBuffer::decode_bytes(&self.bytes),
        }
    }

    /// Image width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Image height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Codec used for the in-memory compressed payload.
    #[must_use]
    pub const fn format(&self) -> CompressedFormat {
        self.format
    }

    /// Raw compressed payload bytes.
    #[must_use]
    pub fn compressed_data(&self) -> &[u8] {
        &self.bytes
    }

    /// Compressed payload size in bytes.
    #[must_use]
    pub fn compressed_bytes(&self) -> usize {
        self.bytes.len()
    }

    /// Equivalent uncompressed RGBA byte size.
    #[must_use]
    pub const fn decompressed_bytes(&self) -> usize {
        (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(4)
    }

    /// Compression ratio (`compressed / decompressed`).
    #[must_use]
    pub fn compression_ratio(&self) -> f32 {
        let raw = self.decompressed_bytes();
        if raw == 0 {
            return 1.0;
        }
        (self.bytes.len() as f32) / (raw as f32)
    }
}

fn expected_byte_len(width: u32, height: u32) -> CoreResult<usize> {
    if width == 0 || height == 0 {
        return Err(CoreError::InvalidDimensions { width, height });
    }
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .and_then(|v| v.checked_mul(4))
        .ok_or(CoreError::InvalidDimensions { width, height })?;
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clone_crop_and_into_pixels_preserve_data() {
        let buf = RgbaBuffer::new_solid(100, 50, [10, 20, 30, 255]).unwrap();
        let buf_bytes = 100 * 50 * 4;
        assert_eq!(buf.byte_len(), buf_bytes);

        let cloned = buf.clone();
        assert_eq!(cloned, buf);

        let cropped = cloned.crop(&RectI32::new(10, 10, 20, 10)).unwrap();
        assert_eq!(cropped.width(), 20);
        assert_eq!(cropped.height(), 10);
        assert_eq!(cropped.get_pixel(0, 0), Some([10, 20, 30, 255]));

        let pixels = buf.into_pixels();
        assert_eq!(pixels.len(), buf_bytes);
    }

    #[test]
    fn png_jpeg_webp_encode_decode_roundtrip() {
        let mut buf = RgbaBuffer::new_blank(32, 24).unwrap();
        for y in 0..24 {
            for x in 0..32 {
                buf.set_pixel(x, y, [(x * 7) as u8, (y * 10) as u8, 128, 255]);
            }
        }

        let png = buf.encode_png().unwrap();
        let decoded_png = RgbaBuffer::decode_png(&png).unwrap();
        assert_eq!(decoded_png, buf);

        let webp = buf.encode_webp().unwrap();
        let decoded_webp = RgbaBuffer::decode_bytes(&webp).unwrap();
        assert_eq!(decoded_webp, buf);

        let jpeg = buf.encode_jpeg(90).unwrap();
        let decoded_jpeg = RgbaBuffer::decode_bytes(&jpeg).unwrap();
        assert_eq!(decoded_jpeg.size(), buf.size());
    }

    #[test]
    fn compressed_pin_image_reduces_memory_and_restores_losslessly() {
        let buf = RgbaBuffer::new_solid(256, 256, [0, 103, 192, 255]).unwrap();
        let compressed_webp = CompressedPinImage::from_rgba(&buf).unwrap();
        assert!(compressed_webp.compressed_bytes() < compressed_webp.decompressed_bytes() / 10);
        let restored = compressed_webp.decompress().unwrap();
        assert_eq!(restored, buf);

        let compressed_png =
            CompressedPinImage::from_rgba_with_format(&buf, CompressedFormat::Png).unwrap();
        assert_eq!(compressed_png.decompress().unwrap(), buf);
    }

    #[test]
    fn crop_rejects_disjoint_rect_and_clamps_partial_overlap() {
        let buf = RgbaBuffer::new_solid(64, 64, [1, 2, 3, 255]).unwrap();
        assert!(buf.crop(&RectI32::new(100, 100, 10, 10)).is_err());

        let partial = buf.crop(&RectI32::new(-10, -10, 30, 25)).unwrap();
        assert_eq!(partial.width(), 20);
        assert_eq!(partial.height(), 15);
    }
}
