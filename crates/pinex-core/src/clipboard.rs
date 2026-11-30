//! Cross-platform Palex-compatible OS clipboard access and testable mock backend.
//!
//! Writes standard OS image representations (`public.png` on macOS; `CF_DIBV5` + `PNG` on Windows)
//! without concealed, transient, or monitor-exclusion markers so clipboard managers like Palex
//! index copied screenshots normally.

use std::sync::Mutex;

use crate::error::{CoreError, CoreResult};
use crate::image_buf::RgbaBuffer;

/// Trait abstracting clipboard operations for OS and headless unit-test backends.
pub trait ClipboardBackend: Send + Sync {
    /// Reads an image from the clipboard if one is present.
    fn read_image(&self) -> CoreResult<Option<RgbaBuffer>>;

    /// Writes an RGBA image to the clipboard in Palex-compatible standard formats.
    fn write_image_rgba(&self, image: &RgbaBuffer) -> CoreResult<()>;

    /// Writes plain UTF-8 text to the clipboard.
    fn write_text(&self, text: &str) -> CoreResult<()>;

    /// Reads plain UTF-8 text from the clipboard if present.
    fn read_text(&self) -> CoreResult<Option<String>>;
}

/// Deterministic in-memory clipboard backend for headless tests.
#[derive(Debug, Default)]
pub struct MemoryClipboard {
    state: Mutex<MemoryClipboardState>,
}

#[derive(Debug, Default)]
struct MemoryClipboardState {
    image: Option<RgbaBuffer>,
    text: Option<String>,
}

impl MemoryClipboard {
    /// Creates an empty in-memory clipboard.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl ClipboardBackend for MemoryClipboard {
    fn read_image(&self) -> CoreResult<Option<RgbaBuffer>> {
        let guard = self
            .state
            .lock()
            .map_err(|_| CoreError::Clipboard("memory clipboard lock poisoned".to_string()))?;
        Ok(guard.image.clone())
    }

    fn write_image_rgba(&self, image: &RgbaBuffer) -> CoreResult<()> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| CoreError::Clipboard("memory clipboard lock poisoned".to_string()))?;
        guard.image = Some(image.clone());
        guard.text = None;
        Ok(())
    }

    fn write_text(&self, text: &str) -> CoreResult<()> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| CoreError::Clipboard("memory clipboard lock poisoned".to_string()))?;
        guard.text = Some(text.to_string());
        guard.image = None;
        Ok(())
    }

    fn read_text(&self) -> CoreResult<Option<String>> {
        let guard = self
            .state
            .lock()
            .map_err(|_| CoreError::Clipboard("memory clipboard lock poisoned".to_string()))?;
        Ok(guard.text.clone())
    }
}

/// Native OS clipboard backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClipboard;

impl ClipboardBackend for SystemClipboard {
    fn read_image(&self) -> CoreResult<Option<RgbaBuffer>> {
        read_clipboard_image()
    }

    fn write_image_rgba(&self, image: &RgbaBuffer) -> CoreResult<()> {
        write_clipboard_image_rgba(image)
    }

    fn write_text(&self, text: &str) -> CoreResult<()> {
        write_clipboard_text(text)
    }

    fn read_text(&self) -> CoreResult<Option<String>> {
        read_clipboard_text()
    }
}

/// Reads an image from the OS clipboard, returning `Ok(None)` when no image is present.
pub fn read_clipboard_image() -> CoreResult<Option<RgbaBuffer>> {
    #[cfg(target_os = "macos")]
    {
        macos::read_clipboard_image()
    }
    #[cfg(target_os = "windows")]
    {
        windows::read_clipboard_image()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Ok(None)
    }
}

/// Writes an RGBA image to the OS clipboard using Palex-safe public formats (zero concealed markers).
pub fn write_clipboard_image_rgba(image: &RgbaBuffer) -> CoreResult<()> {
    #[cfg(target_os = "macos")]
    {
        macos::write_clipboard_image_rgba(image)
    }
    #[cfg(target_os = "windows")]
    {
        windows::write_clipboard_image_rgba(image)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = image;
        Err(CoreError::Clipboard(
            "system clipboard unsupported on this platform".to_string(),
        ))
    }
}

/// Writes plain UTF-8 text to the OS clipboard without concealed or transient markers.
pub fn write_clipboard_text(text: &str) -> CoreResult<()> {
    #[cfg(target_os = "macos")]
    {
        macos::write_clipboard_text(text)
    }
    #[cfg(target_os = "windows")]
    {
        windows::write_clipboard_text(text)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = text;
        Err(CoreError::Clipboard(
            "system clipboard unsupported on this platform".to_string(),
        ))
    }
}

/// Reads plain UTF-8 text from the OS clipboard if present.
pub fn read_clipboard_text() -> CoreResult<Option<String>> {
    #[cfg(target_os = "macos")]
    {
        macos::read_clipboard_text()
    }
    #[cfg(target_os = "windows")]
    {
        windows::read_clipboard_text()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Ok(None)
    }
}

/// Encodes an [`RgbaBuffer`] into a Windows `CF_DIBV5` memory block (124-byte BITMAPV5HEADER
/// followed by bottom-up 32-bit BGRA pixels).
#[must_use]
pub fn encode_dibv5(image: &RgbaBuffer) -> Vec<u8> {
    const HEADER_SIZE: u32 = 124;
    const BI_BITFIELDS: u32 = 3;
    const LCS_SRGB: u32 = 0x7352_4742; // 'sRGB'

    let width = image.width();
    let height = image.height();
    let pixel_bytes = (width as usize) * (height as usize) * 4;
    let mut out = Vec::with_capacity((HEADER_SIZE as usize) + pixel_bytes);

    out.extend_from_slice(&HEADER_SIZE.to_le_bytes()); // bV5Size
    out.extend_from_slice(&(width as i32).to_le_bytes()); // bV5Width
    out.extend_from_slice(&(height as i32).to_le_bytes()); // bV5Height (positive = bottom-up)
    out.extend_from_slice(&1u16.to_le_bytes()); // bV5Planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bV5BitCount
    out.extend_from_slice(&BI_BITFIELDS.to_le_bytes()); // bV5Compression
    out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes()); // bV5SizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // bV5XPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // bV5YPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5ClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5ClrImportant
    out.extend_from_slice(&0x00FF_0000u32.to_le_bytes()); // bV5RedMask
    out.extend_from_slice(&0x0000_FF00u32.to_le_bytes()); // bV5GreenMask
    out.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // bV5BlueMask
    out.extend_from_slice(&0xFF00_0000u32.to_le_bytes()); // bV5AlphaMask
    out.extend_from_slice(&LCS_SRGB.to_le_bytes()); // bV5CSType
    out.extend_from_slice(&[0u8; 36]); // bV5Endpoints (CIEXYZTRIPLE)
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5GammaRed
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5GammaGreen
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5GammaBlue
    out.extend_from_slice(&4u32.to_le_bytes()); // bV5Intent (LCS_GM_IMAGES)
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5ProfileData
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5ProfileSize
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5Reserved
    debug_assert_eq!(out.len(), HEADER_SIZE as usize);

    let src = image.pixels();
    let row_bytes = (width as usize) * 4;
    for y in (0..(height as usize)).rev() {
        let row = &src[y * row_bytes..(y + 1) * row_bytes];
        for px in row.as_chunks::<4>().0 {
            out.push(px[2]); // B
            out.push(px[1]); // G
            out.push(px[0]); // R
            out.push(px[3]); // A
        }
    }
    out
}

/// Decodes a 24-bit or 32-bit uncompressed Windows `CF_DIB` or `CF_DIBV5` byte block into an [`RgbaBuffer`].
pub fn decode_dibv5(bytes: &[u8]) -> CoreResult<RgbaBuffer> {
    if bytes.len() < 40 {
        return Err(CoreError::ImageDecode("DIB header shorter than 40 bytes".to_string()));
    }
    let header_size = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if header_size < 40 || bytes.len() < header_size {
        return Err(CoreError::ImageDecode(format!("invalid DIB header size {header_size}")));
    }
    let raw_w = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let raw_h = i32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let bit_count = u16::from_le_bytes([bytes[14], bytes[15]]);
    let compression = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);

    if raw_w <= 0 || raw_h == 0 {
        return Err(CoreError::ImageDecode(format!(
            "invalid DIB dimensions {raw_w}x{raw_h}"
        )));
    }
    if bit_count != 32 && bit_count != 24 {
        return Err(CoreError::ImageDecode(format!(
            "unsupported DIB bit depth {bit_count} (expected 24 or 32)"
        )));
    }
    if compression != 0 && !(bit_count == 32 && compression == 3) {
        return Err(CoreError::ImageDecode(format!(
            "unsupported DIB compression {compression}"
        )));
    }

    let width = raw_w as u32;
    let height = raw_h.unsigned_abs();
    let top_down = raw_h < 0;

    // BITMAPINFOHEADER (40 bytes) with BI_BITFIELDS carries 12 extra mask bytes before pixels.
    let pixel_offset = if header_size == 40 && compression == 3 {
        header_size + 12
    } else {
        header_size
    };
    let dst_row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| CoreError::ImageDecode("DIB row overflow".to_string()))?;
    let expected_out = dst_row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| CoreError::ImageDecode("DIB buffer overflow".to_string()))?;

    let src_row_bytes = if bit_count == 32 {
        dst_row_bytes
    } else {
        // 24-bit DIB rows are 4-byte aligned.
        ((width as usize) * 3 + 3) & !3
    };
    let expected_src = src_row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| CoreError::ImageDecode("DIB source overflow".to_string()))?;
    if bytes.len() < pixel_offset.saturating_add(expected_src) {
        return Err(CoreError::ImageDecode("truncated DIB pixel payload".to_string()));
    }

    let pixel_data = &bytes[pixel_offset..pixel_offset + expected_src];
    let mut out = vec![0u8; expected_out];
    for dst_y in 0..(height as usize) {
        let src_y = if top_down {
            dst_y
        } else {
            (height as usize) - 1 - dst_y
        };
        let src_row = &pixel_data[src_y * src_row_bytes..(src_y + 1) * src_row_bytes];
        let dst_row = &mut out[dst_y * dst_row_bytes..(dst_y + 1) * dst_row_bytes];
        if bit_count == 32 {
            for (src_px, dst_px) in src_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
            {
                dst_px[0] = src_px[2]; // R
                dst_px[1] = src_px[1]; // G
                dst_px[2] = src_px[0]; // B
                dst_px[3] = src_px[3]; // A
            }
        } else {
            for (x, dst_px) in dst_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let s = x * 3;
                dst_px[0] = src_row[s + 2]; // R
                dst_px[1] = src_row[s + 1]; // G
                dst_px[2] = src_row[s]; // B
                dst_px[3] = 255; // Opaque alpha for 24-bit BGR DIB
            }
        }
    }

    RgbaBuffer::from_raw(width, height, out)
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::{NSData, NSString};

    use crate::error::{CoreError, CoreResult};
    use crate::image_buf::RgbaBuffer;

    const UTI_PNG: &str = "public.png";
    const UTI_JPEG: &str = "public.jpeg";
    const UTI_WEBP: &str = "org.webmproject.webp";
    const UTI_UTF8_TEXT: &str = "public.utf8-plain-text";

    pub fn write_clipboard_image_rgba(image: &RgbaBuffer) -> CoreResult<()> {
        let png_bytes = image.encode_png()?;
        autoreleasepool(|_| {
            let pb = NSPasteboard::generalPasteboard();
            pb.clearContents();
            let ns_type = NSString::from_str(UTI_PNG);
            let ns_data = NSData::with_bytes(&png_bytes);
            let ok = pb.setData_forType(Some(&ns_data), &ns_type);
            if ok {
                Ok(())
            } else {
                Err(CoreError::Clipboard(
                    "NSPasteboard setData:forType: public.png returned false".to_string(),
                ))
            }
        })
    }

    pub fn read_clipboard_image() -> CoreResult<Option<RgbaBuffer>> {
        let raw_opt = autoreleasepool(|_| {
            let pb = NSPasteboard::generalPasteboard();
            for uti in [UTI_PNG, UTI_WEBP, UTI_JPEG] {
                let ns_type = NSString::from_str(uti);
                if let Some(data) = pb.dataForType(&ns_type) {
                    let bytes = data.to_vec();
                    if !bytes.is_empty() {
                        return Some(bytes);
                    }
                }
            }
            None
        });

        match raw_opt {
            Some(bytes) => Ok(Some(RgbaBuffer::decode_bytes(&bytes)?)),
            None => Ok(None),
        }
    }

    pub fn write_clipboard_text(text: &str) -> CoreResult<()> {
        autoreleasepool(|_| {
            let pb = NSPasteboard::generalPasteboard();
            pb.clearContents();
            let ns_type = NSString::from_str(UTI_UTF8_TEXT);
            let ns_text = NSString::from_str(text);
            let ok = pb.setString_forType(&ns_text, &ns_type);
            if ok {
                Ok(())
            } else {
                Err(CoreError::Clipboard(
                    "NSPasteboard setString:forType: returned false".to_string(),
                ))
            }
        })
    }

    pub fn read_clipboard_text() -> CoreResult<Option<String>> {
        Ok(autoreleasepool(|_| {
            let pb = NSPasteboard::generalPasteboard();
            let ns_type = NSString::from_str(UTI_UTF8_TEXT);
            pb.stringForType(&ns_type).map(|s| s.to_string())
        }))
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use std::ptr;

    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard,
        RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };

    use super::{decode_dibv5, encode_dibv5};
    use crate::error::{CoreError, CoreResult};
    use crate::image_buf::RgbaBuffer;

    const CF_UNICODETEXT: u32 = 13;
    const CF_DIBV5: u32 = 17;
    const CF_DIB: u32 = 8;

    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open() -> CoreResult<Self> {
            // Retry briefly when clipboard managers (Palex, Win+V, Ditto) hold a transient lock.
            for attempt in 0..10 {
                // SAFETY: Opening the global desktop clipboard with NULL hwnd.
                let ok = unsafe { OpenClipboard(ptr::null_mut()) };
                if ok != 0 {
                    return Ok(Self);
                }
                if attempt < 9 {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
            }
            Err(CoreError::Clipboard(
                "OpenClipboard failed after retries".to_string(),
            ))
        }
    }

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: Matching CloseClipboard for successful OpenClipboard.
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    fn png_clipboard_format() -> u32 {
        let name: [u16; 4] = [b'P' as u16, b'N' as u16, b'G' as u16, 0];
        // SAFETY: `name` is null-terminated UTF-16.
        unsafe { RegisterClipboardFormatW(name.as_ptr()) }
    }

    fn set_global_bytes(format: u32, bytes: &[u8]) -> CoreResult<()> {
        // SAFETY: Allocating movable global memory block for Win32 clipboard ownership transfer.
        let hmem: HGLOBAL = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) };
        if hmem.is_null() {
            return Err(CoreError::Clipboard("GlobalAlloc failed".to_string()));
        }
        let locked = unsafe { GlobalLock(hmem) };
        if locked.is_null() {
            unsafe {
                GlobalFree(hmem);
            }
            return Err(CoreError::Clipboard("GlobalLock failed".to_string()));
        }
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), locked.cast::<u8>(), bytes.len());
            GlobalUnlock(hmem);
        }
        let res: HANDLE = unsafe { SetClipboardData(format, hmem as HANDLE) };
        if res.is_null() {
            unsafe {
                GlobalFree(hmem);
            }
            return Err(CoreError::Clipboard(format!(
                "SetClipboardData({format}) failed"
            )));
        }
        Ok(())
    }

    fn get_global_bytes(format: u32) -> Option<Vec<u8>> {
        // SAFETY: Called while clipboard is open.
        let handle = unsafe { GetClipboardData(format) };
        if handle.is_null() {
            return None;
        }
        let hmem = handle as HGLOBAL;
        let size = unsafe { GlobalSize(hmem) };
        if size == 0 {
            return None;
        }
        let ptr_data = unsafe { GlobalLock(hmem) };
        if ptr_data.is_null() {
            return None;
        }
        let slice = unsafe { std::slice::from_raw_parts(ptr_data.cast::<u8>(), size) };
        let copy = slice.to_vec();
        unsafe {
            GlobalUnlock(hmem);
        }
        Some(copy)
    }

    pub fn write_clipboard_image_rgba(image: &RgbaBuffer) -> CoreResult<()> {
        let png = image.encode_png()?;
        let dibv5 = encode_dibv5(image);
        let _guard = ClipboardGuard::open()?;
        if unsafe { EmptyClipboard() } == 0 {
            return Err(CoreError::Clipboard("EmptyClipboard failed".to_string()));
        }
        // Write both CF_DIBV5 and PNG formats; never write ExcludeClipboardContentFromMonitorProcessing.
        set_global_bytes(CF_DIBV5, &dibv5)?;
        let png_fmt = png_clipboard_format();
        if png_fmt != 0 {
            set_global_bytes(png_fmt, &png)?;
        }
        Ok(())
    }

    pub fn read_clipboard_image() -> CoreResult<Option<RgbaBuffer>> {
        let _guard = ClipboardGuard::open()?;
        let png_fmt = png_clipboard_format();
        if png_fmt != 0
            && let Some(bytes) = get_global_bytes(png_fmt)
        {
            return Ok(Some(RgbaBuffer::decode_bytes(&bytes)?));
        }
        if let Some(dib) = get_global_bytes(CF_DIBV5) {
            return Ok(Some(decode_dibv5(&dib)?));
        }
        if let Some(dib) = get_global_bytes(CF_DIB) {
            return Ok(Some(decode_dibv5(&dib)?));
        }
        Ok(None)
    }

    pub fn write_clipboard_text(text: &str) -> CoreResult<()> {
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        wide.push(0);
        let byte_len = wide.len() * std::mem::size_of::<u16>();
        let bytes =
            unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), byte_len) };

        let _guard = ClipboardGuard::open()?;
        if unsafe { EmptyClipboard() } == 0 {
            return Err(CoreError::Clipboard("EmptyClipboard failed".to_string()));
        }
        set_global_bytes(CF_UNICODETEXT, bytes)
    }

    pub fn read_clipboard_text() -> CoreResult<Option<String>> {
        let _guard = ClipboardGuard::open()?;
        let Some(bytes) = get_global_bytes(CF_UNICODETEXT) else {
            return Ok(None);
        };
        let u16s: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&c| c != 0)
            .collect();
        Ok(Some(String::from_utf16_lossy(&u16s)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_clipboard_roundtrips_image_and_text() {
        let cb = MemoryClipboard::new();
        assert!(cb.read_image().unwrap().is_none());
        assert!(cb.read_text().unwrap().is_none());

        let img = RgbaBuffer::new_solid(8, 8, [10, 20, 30, 255]).unwrap();
        cb.write_image_rgba(&img).unwrap();
        assert_eq!(cb.read_image().unwrap(), Some(img));
        assert!(cb.read_text().unwrap().is_none());

        cb.write_text("hello pinex").unwrap();
        assert_eq!(cb.read_text().unwrap().as_deref(), Some("hello pinex"));
        assert!(cb.read_image().unwrap().is_none());
    }

    #[test]
    fn dibv5_encode_decode_preserves_rgba_and_row_order() {
        let mut img = RgbaBuffer::new_blank(4, 3).unwrap();
        img.set_pixel(0, 0, [255, 0, 0, 255]);
        img.set_pixel(3, 0, [0, 255, 0, 128]);
        img.set_pixel(2, 2, [0, 0, 255, 200]);

        let dib = encode_dibv5(&img);
        assert_eq!(dib.len(), 124 + 4 * 3 * 4);
        let decoded = decode_dibv5(&dib).unwrap();
        assert_eq!(decoded, img);
    }

    #[test]
    fn dib_decode_supports_24bit_padded_rows() {
        // 3x2 24-bit bottom-up BGR DIB: each row is 9 bytes padded to 12 bytes.
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
        dib.extend_from_slice(&3i32.to_le_bytes()); // biWidth
        dib.extend_from_slice(&2i32.to_le_bytes()); // biHeight (bottom-up)
        dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        dib.extend_from_slice(&24u16.to_le_bytes()); // biBitCount
        dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        dib.extend_from_slice(&[0u8; 20]); // rest of BITMAPINFOHEADER
        // Bottom row (y=1): blue, green, red + 3 pad bytes
        dib.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0]);
        // Top row (y=0): white, black, yellow + 3 pad bytes
        dib.extend_from_slice(&[255, 255, 255, 0, 0, 0, 0, 255, 255, 0, 0, 0]);

        let decoded = decode_dibv5(&dib).expect("24-bit DIB decodes");
        assert_eq!(decoded.width(), 3);
        assert_eq!(decoded.height(), 2);
        assert_eq!(decoded.get_pixel(0, 0), Some([255, 255, 255, 255]));
        assert_eq!(decoded.get_pixel(2, 0), Some([255, 255, 0, 255]));
        assert_eq!(decoded.get_pixel(0, 1), Some([0, 0, 255, 255]));
        assert_eq!(decoded.get_pixel(2, 1), Some([255, 0, 0, 255]));
    }
}
