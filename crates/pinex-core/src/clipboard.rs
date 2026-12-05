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
    use std::collections::VecDeque;
    use std::mem;
    use std::ptr;
    use std::sync::{Arc, Mutex, OnceLock, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_CLASS_ALREADY_EXISTS, GetLastError, GlobalFree, HANDLE, HGLOBAL, HWND,
        LPARAM, LRESULT, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
    };
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
        SetClipboardData,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentThreadId, SetEvent};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        HWND_MESSAGE, IsWindow, MSG, MsgWaitForMultipleObjects, PM_NOREMOVE, PM_QS_SENDMESSAGE,
        PeekMessageW, PostMessageW, QS_SENDMESSAGE, RegisterClassExW, TranslateMessage, WM_APP,
        WNDCLASSEXW,
    };

    use super::{decode_dibv5, encode_dibv5};
    use crate::error::{CoreError, CoreResult};
    use crate::image_buf::RgbaBuffer;

    const CF_UNICODETEXT: u32 = 13;
    const CF_DIBV5: u32 = 17;
    const CF_DIB: u32 = 8;

    const OPEN_CLIPBOARD_MAX_RETRIES: usize = 16;
    const OPEN_CLIPBOARD_RETRY_DELAY: Duration = Duration::from_millis(15);
    const WRITE_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
    const OWNER_THREAD_STACK_BYTES: usize = 128 * 1024;
    const WM_APP_CLIPBOARD_WRITE: u32 = WM_APP + 0x201;

    static OWNER_CLIENT: Mutex<Option<ClipboardOwnerClient>> = Mutex::new(None);

    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open(owner_hwnd: HWND) -> CoreResult<Self> {
            let mut last_err = 0u32;
            // Retry briefly when clipboard managers (Palex, Win+V, Ditto) hold a transient lock.
            for attempt in 0..OPEN_CLIPBOARD_MAX_RETRIES {
                // SAFETY: `owner_hwnd` is either NULL (read-only access) or the live HWND_MESSAGE
                // window owned by the calling clipboard-owner thread.
                let ok = unsafe { OpenClipboard(owner_hwnd) };
                if ok != 0 {
                    return Ok(Self);
                }
                // SAFETY: `GetLastError` is thread-local and always safe to call.
                last_err = unsafe { GetLastError() };
                if attempt + 1 < OPEN_CLIPBOARD_MAX_RETRIES {
                    thread::sleep(OPEN_CLIPBOARD_RETRY_DELAY);
                }
            }
            Err(CoreError::Clipboard(format!(
                "OpenClipboard failed after {OPEN_CLIPBOARD_MAX_RETRIES} attempts (win32 error {last_err})"
            )))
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

    /// RAII wrapper for a Win32 manual-reset event HANDLE.
    pub(super) struct OwnedEvent {
        handle: usize,
    }

    impl OwnedEvent {
        pub(super) fn new() -> CoreResult<Self> {
            // SAFETY: Creates an unnamed, manual-reset, initially non-signaled Win32 event.
            let handle = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
            if handle.is_null() {
                let err = unsafe { GetLastError() };
                return Err(CoreError::Clipboard(format!(
                    "CreateEventW failed (win32 error {err})"
                )));
            }
            Ok(Self {
                handle: handle as usize,
            })
        }

        pub(super) fn as_raw(&self) -> HANDLE {
            self.handle as HANDLE
        }

        pub(super) fn signal(&self) {
            // SAFETY: `self.handle` is a valid Win32 event handle owned by `Self`.
            unsafe {
                let _ = SetEvent(self.as_raw());
            }
        }
    }

    impl Drop for OwnedEvent {
        fn drop(&mut self) {
            // SAFETY: `self.handle` is a valid owned Win32 HANDLE closed exactly once on drop.
            unsafe {
                let _ = CloseHandle(self.as_raw());
            }
        }
    }

    /// RAII wrapper for a caller-owned `HGLOBAL` allocated via `GlobalAlloc`.
    ///
    /// Automatically frees the allocation on error before ownership transfers to Windows via
    /// `SetClipboardData`.
    struct OwnedGlobalAlloc {
        handle: HGLOBAL,
    }

    impl OwnedGlobalAlloc {
        fn from_bytes(bytes: &[u8]) -> CoreResult<Self> {
            if bytes.is_empty() {
                return Err(CoreError::Clipboard(
                    "cannot allocate zero-byte clipboard buffer".to_string(),
                ));
            }
            // SAFETY: Allocating zero-initialized movable global memory for clipboard ownership
            // transfer so allocator granularity padding never exposes uninitialized heap bytes.
            let handle: HGLOBAL =
                unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len()) };
            if handle.is_null() {
                let err = unsafe { GetLastError() };
                return Err(CoreError::Clipboard(format!(
                    "GlobalAlloc({} bytes) failed (win32 error {err})",
                    bytes.len()
                )));
            }
            let alloc = Self { handle };
            // SAFETY: `alloc.handle` is a valid non-null HGLOBAL of at least `bytes.len()` bytes.
            let locked = unsafe { GlobalLock(alloc.handle) };
            if locked.is_null() {
                let err = unsafe { GetLastError() };
                return Err(CoreError::Clipboard(format!(
                    "GlobalLock failed (win32 error {err})"
                )));
            }
            // SAFETY: Destination has `bytes.len()` writable bytes and does not overlap `bytes`.
            unsafe {
                ptr::copy_nonoverlapping(bytes.as_ptr(), locked.cast::<u8>(), bytes.len());
                let _ = GlobalUnlock(alloc.handle);
            }
            Ok(alloc)
        }

        fn set_clipboard_data(self, _guard: &ClipboardGuard, format: u32) -> CoreResult<()> {
            // SAFETY: Clipboard is open via `_guard` and `self.handle` is unlocked and valid.
            let res: HANDLE = unsafe { SetClipboardData(format, self.handle as HANDLE) };
            if res.is_null() {
                let err = unsafe { GetLastError() };
                return Err(CoreError::Clipboard(format!(
                    "SetClipboardData({format}) failed (win32 error {err})"
                )));
            }
            // Ownership transferred to the OS clipboard; do NOT call GlobalFree.
            mem::forget(self);
            Ok(())
        }
    }

    impl Drop for OwnedGlobalAlloc {
        fn drop(&mut self) {
            // SAFETY: Ownership was never transferred to Windows, so we still own `self.handle`.
            unsafe {
                let _ = GlobalFree(self.handle);
            }
        }
    }

    struct ClipboardWriteJob {
        entries: Vec<(u32, Vec<u8>)>,
        result: Arc<Mutex<Option<CoreResult<()>>>>,
        done: Arc<OwnedEvent>,
        completed: bool,
    }

    impl ClipboardWriteJob {
        fn finish(mut self, outcome: CoreResult<()>) {
            if let Ok(mut slot) = self.result.lock() {
                *slot = Some(outcome);
            }
            self.completed = true;
            self.done.signal();
        }
    }

    impl Drop for ClipboardWriteJob {
        fn drop(&mut self) {
            if !self.completed {
                if let Ok(mut slot) = self.result.lock()
                    && slot.is_none()
                {
                    *slot = Some(Err(CoreError::Clipboard(
                        "clipboard owner thread terminated before completing write".to_string(),
                    )));
                }
                self.done.signal();
            }
        }
    }

    #[derive(Clone)]
    struct ClipboardOwnerClient {
        hwnd: usize,
        thread_id: u32,
        queue: Arc<Mutex<VecDeque<ClipboardWriteJob>>>,
    }

    impl ClipboardOwnerClient {
        fn is_alive(&self) -> bool {
            // SAFETY: `IsWindow` safely validates any HWND value.
            self.hwnd != 0 && unsafe { IsWindow(self.hwnd as HWND) != 0 }
        }
    }

    unsafe extern "system" fn clipboard_owner_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: Delegates standard notifications (including `WM_DESTROYCLIPBOARD`) to Win32.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn utf16_nul(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn create_owner_message_window() -> CoreResult<HWND> {
        let class_name = utf16_nul("PinexClipboardOwnerWindow");
        // SAFETY: NULL module name returns the current executable's HMODULE.
        let hinstance = unsafe { GetModuleHandleW(ptr::null()) };
        let wc = WNDCLASSEXW {
            cbSize: mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(clipboard_owner_wnd_proc),
            hInstance: hinstance,
            lpszClassName: class_name.as_ptr(),
            ..unsafe { mem::zeroed() }
        };
        // SAFETY: `wc` is properly initialized with NUL-terminated `class_name`.
        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 {
            let err = unsafe { GetLastError() };
            if err != ERROR_CLASS_ALREADY_EXISTS {
                return Err(CoreError::Clipboard(format!(
                    "RegisterClassExW(PinexClipboardOwnerWindow) failed (win32 error {err})"
                )));
            }
        }

        // SAFETY: Creates an invisible message-only window (`HWND_MESSAGE`) owned by the
        // dedicated clipboard-owner thread so `GetClipboardOwner()` always resolves to pinex.exe.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                class_name.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                hinstance,
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            let err = unsafe { GetLastError() };
            return Err(CoreError::Clipboard(format!(
                "CreateWindowExW(HWND_MESSAGE) failed (win32 error {err})"
            )));
        }
        Ok(hwnd)
    }

    fn execute_clipboard_write(owner_hwnd: HWND, entries: &[(u32, Vec<u8>)]) -> CoreResult<()> {
        let guard = ClipboardGuard::open(owner_hwnd)?;
        // SAFETY: Clipboard is open via `guard`; `EmptyClipboard` assigns ownership to `owner_hwnd`.
        if unsafe { EmptyClipboard() } == 0 {
            let err = unsafe { GetLastError() };
            return Err(CoreError::Clipboard(format!(
                "EmptyClipboard failed (win32 error {err})"
            )));
        }
        for (format, bytes) in entries {
            let alloc = OwnedGlobalAlloc::from_bytes(bytes)?;
            alloc.set_clipboard_data(&guard, *format)?;
        }
        Ok(())
    }

    fn drain_write_jobs(queue: &Arc<Mutex<VecDeque<ClipboardWriteJob>>>, owner_hwnd: HWND) {
        loop {
            let next_job = match queue.lock() {
                Ok(mut guard) => guard.pop_front(),
                Err(_) => return,
            };
            let Some(job) = next_job else {
                return;
            };
            let outcome = execute_clipboard_write(owner_hwnd, &job.entries);
            job.finish(outcome);
        }
    }

    fn spawn_owner_client() -> CoreResult<ClipboardOwnerClient> {
        let queue: Arc<Mutex<VecDeque<ClipboardWriteJob>>> = Arc::new(Mutex::new(VecDeque::new()));
        let worker_queue = Arc::clone(&queue);
        let (init_tx, init_rx) = mpsc::sync_channel::<CoreResult<(usize, u32)>>(1);

        thread::Builder::new()
            .name("pinex-clipboard-owner".to_string())
            .stack_size(OWNER_THREAD_STACK_BYTES)
            .spawn(move || {
                let hwnd = match create_owner_message_window() {
                    Ok(hwnd) => hwnd,
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };
                // SAFETY: `GetCurrentThreadId` is always safe to call.
                let thread_id = unsafe { GetCurrentThreadId() };
                if init_tx.send(Ok((hwnd as usize, thread_id))).is_err() {
                    // SAFETY: Caller abandoned initialization; clean up the window before exiting.
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    return;
                }

                let mut msg: MSG = unsafe { mem::zeroed() };
                loop {
                    // SAFETY: Standard Win32 message loop for this thread's `HWND_MESSAGE` window;
                    // sleeps at 0% CPU until woken by `WM_APP_CLIPBOARD_WRITE` or system
                    // notifications such as `WM_DESTROYCLIPBOARD`.
                    let ret = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
                    if ret <= 0 {
                        break;
                    }
                    if msg.message == WM_APP_CLIPBOARD_WRITE {
                        drain_write_jobs(&worker_queue, hwnd);
                        continue;
                    }
                    // SAFETY: Dispatches any other messages for this thread's owner window.
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        let _ = DispatchMessageW(&msg);
                    }
                }

                // SAFETY: Destroy window if still valid when the message loop terminates.
                if unsafe { IsWindow(hwnd) != 0 } {
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                }
            })
            .map_err(|err| {
                CoreError::Clipboard(format!(
                    "failed to spawn clipboard owner thread: {err}"
                ))
            })?;

        let (hwnd, thread_id) = init_rx.recv().map_err(|_| {
            CoreError::Clipboard(
                "clipboard owner thread exited before initializing HWND_MESSAGE".to_string(),
            )
        })??;

        Ok(ClipboardOwnerClient {
            hwnd,
            thread_id,
            queue,
        })
    }

    fn get_or_spawn_owner_client() -> CoreResult<ClipboardOwnerClient> {
        let mut slot = OWNER_CLIENT.lock().map_err(|_| {
            CoreError::Clipboard("clipboard owner state lock poisoned".to_string())
        })?;
        if let Some(existing) = slot.as_ref()
            && existing.is_alive()
        {
            return Ok(existing.clone());
        }
        let fresh = spawn_owner_client()?;
        *slot = Some(fresh.clone());
        Ok(fresh)
    }

    fn invalidate_owner_client(stale_hwnd: usize) {
        if let Ok(mut slot) = OWNER_CLIENT.lock()
            && slot.as_ref().is_some_and(|client| client.hwnd == stale_hwnd)
        {
            *slot = None;
        }
    }

    pub(super) fn wait_for_event_pumping_sent_messages(
        event: &OwnedEvent,
        timeout: Duration,
    ) -> CoreResult<()> {
        let deadline = Instant::now() + timeout;
        let handle = event.as_raw();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let wait_ms = u32::try_from(remaining.as_millis()).unwrap_or(u32::MAX);
            // SAFETY: `handle` is a valid Win32 event HANDLE owned by `event` for this entire
            // wait. Waking on `QS_SENDMESSAGE` ensures UI-thread callers still dispatch
            // synchronous `WM_DESTROYCLIPBOARD` notifications from `EmptyClipboard()` without
            // re-entering posted input or application messages.
            let status =
                unsafe { MsgWaitForMultipleObjects(1, &handle, 0, wait_ms, QS_SENDMESSAGE) };
            if status == WAIT_OBJECT_0 {
                return Ok(());
            }
            if status == WAIT_OBJECT_0 + 1 {
                let mut msg: MSG = unsafe { mem::zeroed() };
                // SAFETY: `PM_NOREMOVE | PM_QS_SENDMESSAGE` dispatches incoming inter-thread sent
                // messages (such as `WM_DESTROYCLIPBOARD`) without removing posted messages.
                unsafe {
                    let _ = PeekMessageW(
                        &mut msg,
                        ptr::null_mut(),
                        0,
                        0,
                        PM_NOREMOVE | PM_QS_SENDMESSAGE,
                    );
                }
                if Instant::now() >= deadline {
                    // Final zero-timeout check in case the event signaled while pumping messages.
                    let final_status =
                        unsafe { MsgWaitForMultipleObjects(1, &handle, 0, 0, 0) };
                    if final_status == WAIT_OBJECT_0 {
                        return Ok(());
                    }
                    return Err(CoreError::Clipboard(
                        "timed out waiting for clipboard owner thread".to_string(),
                    ));
                }
                continue;
            }
            if status == WAIT_TIMEOUT {
                return Err(CoreError::Clipboard(
                    "timed out waiting for clipboard owner thread".to_string(),
                ));
            }
            if status == WAIT_FAILED {
                let err = unsafe { GetLastError() };
                return Err(CoreError::Clipboard(format!(
                    "MsgWaitForMultipleObjects failed (win32 error {err})"
                )));
            }
            return Err(CoreError::Clipboard(format!(
                "unexpected MsgWaitForMultipleObjects status {status}"
            )));
        }
    }

    fn write_entries_with_owner(mut entries: Vec<(u32, Vec<u8>)>) -> CoreResult<()> {
        for attempt in 0..2 {
            let client = get_or_spawn_owner_client()?;
            // SAFETY: `GetCurrentThreadId` is always safe to call.
            if unsafe { GetCurrentThreadId() } == client.thread_id {
                return execute_clipboard_write(client.hwnd as HWND, &entries);
            }

            let done = Arc::new(OwnedEvent::new()?);
            let result: Arc<Mutex<Option<CoreResult<()>>>> = Arc::new(Mutex::new(None));
            {
                let mut guard = client.queue.lock().map_err(|_| {
                    CoreError::Clipboard("clipboard write queue lock poisoned".to_string())
                })?;
                guard.push_back(ClipboardWriteJob {
                    entries,
                    result: Arc::clone(&result),
                    done: Arc::clone(&done),
                    completed: false,
                });
            }

            // SAFETY: Wakes the dedicated clipboard-owner thread's message loop.
            let posted = unsafe { PostMessageW(client.hwnd as HWND, WM_APP_CLIPBOARD_WRITE, 0, 0) };
            if posted == 0 {
                let err = unsafe { GetLastError() };
                invalidate_owner_client(client.hwnd);
                // Reclaim our queued job if the dead thread never dequeued it so we can respawn once.
                let reclaimed = client.queue.lock().ok().and_then(|mut guard| {
                    let pos = guard
                        .iter()
                        .position(|job| Arc::ptr_eq(&job.done, &done))?;
                    guard.remove(pos).map(|mut job| {
                        job.completed = true;
                        mem::take(&mut job.entries)
                    })
                });
                if attempt == 0
                    && let Some(recovered_entries) = reclaimed
                {
                    entries = recovered_entries;
                    continue;
                }
                return Err(CoreError::Clipboard(format!(
                    "PostMessageW to clipboard owner window failed (win32 error {err})"
                )));
            }

            wait_for_event_pumping_sent_messages(&done, WRITE_WAIT_TIMEOUT)?;
            let outcome = result
                .lock()
                .map_err(|_| {
                    CoreError::Clipboard("clipboard write result lock poisoned".to_string())
                })?
                .take();
            return outcome.unwrap_or_else(|| {
                Err(CoreError::Clipboard(
                    "clipboard owner thread signaled completion without a result".to_string(),
                ))
            });
        }

        Err(CoreError::Clipboard(
            "failed to dispatch clipboard write after respawning owner window".to_string(),
        ))
    }

    #[cfg(test)]
    pub(super) fn ensure_clipboard_owner_hwnd() -> CoreResult<HWND> {
        Ok(get_or_spawn_owner_client()?.hwnd as HWND)
    }

    fn png_clipboard_format() -> u32 {
        static PNG_FMT: OnceLock<u32> = OnceLock::new();
        if let Some(&fmt) = PNG_FMT.get() {
            return fmt;
        }
        let name: [u16; 4] = [b'P' as u16, b'N' as u16, b'G' as u16, 0];
        // SAFETY: `name` is null-terminated UTF-16.
        let fmt = unsafe { RegisterClipboardFormatW(name.as_ptr()) };
        if fmt != 0 {
            let _ = PNG_FMT.set(fmt);
        }
        fmt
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
            let _ = GlobalUnlock(hmem);
        }
        Some(copy)
    }

    pub fn write_clipboard_image_rgba(image: &RgbaBuffer) -> CoreResult<()> {
        let png = image.encode_png()?;
        let dibv5 = encode_dibv5(image);
        // Write both CF_DIBV5 and PNG formats using our persistent HWND_MESSAGE owner window;
        // never write ExcludeClipboardContentFromMonitorProcessing or history-exclusion markers.
        let mut entries = Vec::with_capacity(2);
        entries.push((CF_DIBV5, dibv5));
        let png_fmt = png_clipboard_format();
        if png_fmt != 0 {
            entries.push((png_fmt, png));
        }
        write_entries_with_owner(entries)
    }

    pub fn read_clipboard_image() -> CoreResult<Option<RgbaBuffer>> {
        let _guard = ClipboardGuard::open(ptr::null_mut())?;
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
        let mut bytes = Vec::with_capacity((text.len() + 1) * mem::size_of::<u16>());
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
        write_entries_with_owner(vec![(CF_UNICODETEXT, bytes)])
    }

    pub fn read_clipboard_text() -> CoreResult<Option<String>> {
        let _guard = ClipboardGuard::open(ptr::null_mut())?;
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

#[cfg(all(test, target_os = "windows"))]
mod windows_tests {
    use std::mem;
    use std::path::Path;
    use std::ptr;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, WPARAM,
    };
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardOwner, IsClipboardFormatAvailable,
        OpenClipboard, RegisterClipboardFormatW,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowThreadProcessId, HWND_MESSAGE,
        IsWindow, RegisterClassExW, SendMessageW, WM_APP, WM_DESTROYCLIPBOARD, WNDCLASSEXW,
    };

    use super::*;

    const WM_APP_TEST_PING: u32 = WM_APP + 0x299;
    const PING_REPLY: LRESULT = 0x5049_4E58;

    static TEST_PING_RECEIVED: AtomicBool = AtomicBool::new(false);
    static TEST_DESTROY_CLIPBOARD_RECEIVED: AtomicBool = AtomicBool::new(false);

    struct OwnedTestWindow(HWND);

    impl Drop for OwnedTestWindow {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
    }

    unsafe extern "system" fn test_probe_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_APP_TEST_PING {
            TEST_PING_RECEIVED.store(true, Ordering::SeqCst);
            return PING_REPLY;
        }
        if msg == WM_DESTROYCLIPBOARD {
            TEST_DESTROY_CLIPBOARD_RECEIVED.store(true, Ordering::SeqCst);
            return 0;
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn utf16_nul(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn create_test_message_window() -> OwnedTestWindow {
        let class_name = utf16_nul("PinexClipboardTestProbeWindow");
        let hinstance = unsafe { GetModuleHandleW(ptr::null()) };
        let wc = WNDCLASSEXW {
            cbSize: mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(test_probe_wnd_proc),
            hInstance: hinstance,
            lpszClassName: class_name.as_ptr(),
            ..unsafe { mem::zeroed() }
        };
        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 {
            let err = unsafe { GetLastError() };
            assert_eq!(
                err, ERROR_CLASS_ALREADY_EXISTS,
                "RegisterClassExW failed with error {err}"
            );
        }
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                class_name.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                hinstance,
                ptr::null(),
            )
        };
        assert!(!hwnd.is_null(), "CreateWindowExW for test probe failed");
        OwnedTestWindow(hwnd)
    }

    fn resolve_process_image_path_for_hwnd(hwnd: HWND) -> Option<String> {
        if hwnd.is_null() {
            return None;
        }
        let mut pid: u32 = 0;
        let tid = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if tid == 0 || pid == 0 {
            return None;
        }
        let proc_handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if proc_handle.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(proc_handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
        };
        unsafe {
            let _ = CloseHandle(proc_handle);
        }
        if ok == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }

    #[test]
    fn windows_clipboard_owner_window_persists_across_threads_and_resolves_process() {
        let hwnd_first = thread::spawn(|| {
            windows::ensure_clipboard_owner_hwnd().expect("owner HWND from worker 1") as usize
        })
        .join()
        .expect("worker 1 joined");
        assert_ne!(hwnd_first, 0);

        // Owner HWND must remain valid after the calling worker thread has exited.
        assert_ne!(unsafe { IsWindow(hwnd_first as HWND) }, 0);

        let hwnd_second = thread::spawn(|| {
            windows::ensure_clipboard_owner_hwnd().expect("owner HWND from worker 2") as usize
        })
        .join()
        .expect("worker 2 joined");
        assert_eq!(hwnd_first, hwnd_second);

        let mut pid: u32 = 0;
        let tid = unsafe { GetWindowThreadProcessId(hwnd_first as HWND, &mut pid) };
        assert_ne!(tid, 0);
        assert_eq!(pid, std::process::id());

        let resolved_path = resolve_process_image_path_for_hwnd(hwnd_first as HWND)
            .expect("QueryFullProcessImageNameW must resolve owner HWND");
        let expected_exe = std::env::current_exe().expect("current_exe");
        assert_eq!(
            Path::new(&resolved_path).file_name(),
            expected_exe.file_name()
        );
    }

    #[test]
    fn windows_wait_pumps_interthread_sent_messages_without_deadlock() {
        TEST_PING_RECEIVED.store(false, Ordering::SeqCst);
        let probe = create_test_message_window();
        let probe_raw = probe.0 as usize;
        let event = Arc::new(windows::OwnedEvent::new().expect("create event"));
        let worker_event = Arc::clone(&event);

        let sender = thread::spawn(move || {
            let reply = unsafe { SendMessageW(probe_raw as HWND, WM_APP_TEST_PING, 0, 0) };
            worker_event.signal();
            reply
        });

        windows::wait_for_event_pumping_sent_messages(&event, Duration::from_secs(5))
            .expect("wait must dispatch SendMessageW without deadlocking");
        let reply = sender.join().expect("sender joined");
        assert_eq!(reply, PING_REPLY);
        assert!(TEST_PING_RECEIVED.load(Ordering::SeqCst));
    }

    #[test]
    #[ignore = "mutates live OS clipboard; run explicitly with --ignored during Win32 verification"]
    fn windows_real_clipboard_sets_verified_owner_and_palex_compatible_formats() {
        let mut img = RgbaBuffer::new_blank(6, 4).expect("test image");
        img.set_pixel(0, 0, [220, 40, 60, 255]);
        img.set_pixel(5, 3, [30, 160, 240, 255]);
        let expected_img = img.clone();

        // Write from a short-lived worker thread to verify owner HWND outlives the caller thread.
        thread::spawn(move || {
            write_clipboard_image_rgba(&img).expect("write image to live Windows clipboard");
        })
        .join()
        .expect("image writer thread joined");

        let expected_owner =
            windows::ensure_clipboard_owner_hwnd().expect("persistent owner HWND");
        let actual_owner = unsafe { GetClipboardOwner() };
        assert!(!actual_owner.is_null(), "GetClipboardOwner must be non-null");
        assert_eq!(actual_owner, expected_owner);
        assert_ne!(unsafe { IsWindow(actual_owner) }, 0);

        let resolved_path = resolve_process_image_path_for_hwnd(actual_owner)
            .expect("clipboard owner HWND must resolve to process image path");
        let expected_exe = std::env::current_exe().expect("current_exe");
        assert_eq!(
            Path::new(&resolved_path).file_name(),
            expected_exe.file_name()
        );

        for excluded in [
            "ExcludeClipboardContentFromMonitorProcessing",
            "CanIncludeInClipboardHistory",
            "CanUploadClipboardContentToCloud",
        ] {
            let fmt_name = utf16_nul(excluded);
            let fmt = unsafe { RegisterClipboardFormatW(fmt_name.as_ptr()) };
            if fmt != 0 {
                assert_eq!(
                    unsafe { IsClipboardFormatAvailable(fmt) },
                    0,
                    "Pinex must not write privacy exclusion marker {excluded}"
                );
            }
        }

        let roundtripped = read_clipboard_image()
            .expect("read back clipboard image")
            .expect("clipboard image present");
        assert_eq!(roundtripped, expected_img);

        // Verify UI-thread WM_DESTROYCLIPBOARD handoff does not deadlock when the calling thread
        // previously owned the clipboard via another window (e.g., OCR panel EDIT control).
        TEST_DESTROY_CLIPBOARD_RECEIVED.store(false, Ordering::SeqCst);
        let temp_owner = create_test_message_window();
        let mut opened = false;
        for _ in 0..16 {
            if unsafe { OpenClipboard(temp_owner.0) } != 0 {
                opened = true;
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert!(opened, "OpenClipboard(temp_owner) must succeed");
        assert_ne!(unsafe { EmptyClipboard() }, 0);
        unsafe {
            let _ = CloseClipboard();
        }
        assert_eq!(unsafe { GetClipboardOwner() }, temp_owner.0);

        let sample = "pinex-owner-verified-clipboard-text";
        write_clipboard_text(sample).expect("write text from previous-owner thread");
        assert!(
            TEST_DESTROY_CLIPBOARD_RECEIVED.load(Ordering::SeqCst),
            "EmptyClipboard must deliver WM_DESTROYCLIPBOARD without deadlocking"
        );
        assert_eq!(unsafe { GetClipboardOwner() }, expected_owner);
        assert_eq!(
            read_clipboard_text().expect("read clipboard text").as_deref(),
            Some(sample)
        );
    }
}
