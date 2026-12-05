#![cfg(target_os = "windows")]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
    CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HBITMAP, HDC,
    HGDIOBJ, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFSinkWriter, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_VERSION, MFCreateAttributes, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL, MFMediaType_Video, MFShutdown,
    MFStartup, MFVideoFormat_H264, MFVideoFormat_RGB32, MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, DI_NORMAL, DrawIconEx, GetCursorInfo, GetIconInfo,
    GetSystemMetrics, ICONINFO, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN,
};
use windows::core::HSTRING;

use crate::gif_encoder::encode_gif_from_ring;
use crate::ring::{FrameRingBuffer, PopResult, RecordedFrame, RingCloseGuard, RingMetrics};
use crate::timing::{Mp4TimingScheduler, SampleTiming};
use crate::{RecordConfig, RecordError, RecordFormat, RecordRegion};

/// Frame capture source used by the Windows recording producer thread.
pub trait WindowsFrameCapturer {
    fn capture_rgba(&mut self) -> Result<Vec<u8>, RecordError>;
}

/// Records the Windows desktop/region to H.264 MP4 via Media Foundation `IMFSinkWriter`
/// or streaming GIF, feeding a bounded 3-frame `FrameRingBuffer` until `stop_flag` is set.
pub fn record_windows(
    config: &RecordConfig,
    stop_flag: Arc<AtomicBool>,
) -> Result<RingMetrics, RecordError> {
    record_windows_with_factory(config, stop_flag, GdiFrameCapturer::new)
}

/// Testable Windows recording pipeline accepting a custom frame capturer factory.
///
/// Guarantees via [`RingCloseGuard`] that the frame ring is closed on every producer exit path
/// (including early capture init failure or panic) and propagates the first capture error to
/// the caller without hanging the encoder.
pub fn record_windows_with_factory<C, F>(
    config: &RecordConfig,
    stop_flag: Arc<AtomicBool>,
    capturer_factory: F,
) -> Result<RingMetrics, RecordError>
where
    C: WindowsFrameCapturer,
    F: FnOnce(RecordRegion) -> Result<C, RecordError> + Send + 'static,
{
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let region = resolve_windows_region(config.region);
    // H.264 requires even dimensions.
    let width = (region.width & !1).max(2);
    let height = (region.height & !1).max(2);
    let fps = config.fps.clamp(1, 60);
    let max_duration = Duration::from_secs(config.max_duration_secs.max(1) as u64);

    let ring = FrameRingBuffer::new();
    let capture_ring = ring.clone();
    let capture_stop = stop_flag.clone();
    let capture_region = RecordRegion {
        x: region.x,
        y: region.y,
        width,
        height,
    };

    let capture_thread = thread::Builder::new()
        .name("pinex-win-capture".to_string())
        .spawn(move || -> Result<(), RecordError> {
            let mut close_guard = RingCloseGuard::new(capture_ring.clone());
            let mut capturer = capturer_factory(capture_region)?;
            let interval = Duration::from_nanos(1_000_000_000 / u64::from(fps));
            let started = Instant::now();
            let mut first_error: Option<RecordError> = None;

            while !capture_stop.load(Ordering::Relaxed) && started.elapsed() < max_duration {
                let tick = Instant::now();
                let frame_ts_ns = tick.duration_since(started).as_nanos() as u64;
                match capturer.capture_rgba() {
                    Ok(rgba) => {
                        let frame = RecordedFrame {
                            width: capture_region.width,
                            height: capture_region.height,
                            timestamp_ns: frame_ts_ns,
                            rgba,
                        };
                        capture_ring.push_frame(frame);
                    }
                    Err(err) => {
                        if first_error.is_none() {
                            first_error = Some(err);
                        }
                        break;
                    }
                }
                let elapsed = tick.elapsed();
                if elapsed < interval {
                    let remaining = interval - elapsed;
                    let mut slept = Duration::ZERO;
                    while slept < remaining && !capture_stop.load(Ordering::Relaxed) {
                        let step = (remaining - slept).min(Duration::from_millis(20));
                        thread::sleep(step);
                        slept += step;
                    }
                }
            }
            close_guard.set_end_timestamp_ns(started.elapsed().as_nanos() as u64);
            close_guard.close_now();
            match first_error {
                Some(err) => Err(err),
                None => Ok(()),
            }
        })?;

    let encode_result = match config.format {
        RecordFormat::Gif => {
            encode_gif_from_ring(&config.output_path, width, height, fps, &ring).map(|_| ())
        }
        RecordFormat::Mp4 => {
            encode_mp4_from_ring(&config.output_path, width, height, fps, &ring)
        }
    };

    stop_flag.store(true, Ordering::Relaxed);
    ring.close();
    let capture_result = match capture_thread.join() {
        Ok(res) => res,
        Err(_) => Err(RecordError::Capture(
            "Windows capture thread panicked".to_string(),
        )),
    };

    // Always surface the root capture error ahead of secondary encoder outcomes.
    capture_result?;
    encode_result?;
    Ok(ring.metrics())
}

fn resolve_windows_region(region: Option<RecordRegion>) -> RecordRegion {
    if let Some(r) = region {
        return r;
    }
    unsafe {
        RecordRegion {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            width: GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2) as u32,
            height: GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2) as u32,
        }
    }
}

/// Persistent RAII GDI capturer reusing one DC and HBITMAP across the entire recording session
/// to eliminate 30-60x/sec GDI kernel object allocation churn while capturing layered windows.
struct GdiFrameCapturer {
    region: RecordRegion,
    screen_dc: HDC,
    mem_dc: HDC,
    bitmap: HBITMAP,
    prev_obj: HGDIOBJ,
    bmi: BITMAPINFO,
}

impl GdiFrameCapturer {
    fn new(region: RecordRegion) -> Result<Self, RecordError> {
        unsafe {
            let screen_dc = GetDC(Some(HWND::default()));
            if screen_dc.is_invalid() {
                return Err(RecordError::Capture("GetDC failed".to_string()));
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.is_invalid() {
                let _ = ReleaseDC(Some(HWND::default()), screen_dc);
                return Err(RecordError::Capture("CreateCompatibleDC failed".to_string()));
            }
            let bitmap =
                CreateCompatibleBitmap(screen_dc, region.width as i32, region.height as i32);
            if bitmap.is_invalid() {
                let _ = DeleteDC(mem_dc);
                let _ = ReleaseDC(Some(HWND::default()), screen_dc);
                return Err(RecordError::Capture(
                    "CreateCompatibleBitmap failed".to_string(),
                ));
            }
            let prev_obj = SelectObject(mem_dc, HGDIOBJ(bitmap.0));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: region.width as i32,
                    biHeight: -(region.height as i32), // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            Ok(Self {
                region,
                screen_dc,
                mem_dc,
                bitmap,
                prev_obj,
                bmi,
            })
        }
    }

    fn capture_rgba(&mut self) -> Result<Vec<u8>, RecordError> {
        unsafe {
            // Prefer `SRCCOPY` on Windows 10/11 DWM so hardware cursors do not flicker at 30-60 Hz;
            // fall back to `SRCCOPY | CAPTUREBLT` if the display surface requires it.
            let blit_res = BitBlt(
                self.mem_dc,
                0,
                0,
                self.region.width as i32,
                self.region.height as i32,
                Some(self.screen_dc),
                self.region.x,
                self.region.y,
                SRCCOPY,
            )
            .or_else(|_| {
                BitBlt(
                    self.mem_dc,
                    0,
                    0,
                    self.region.width as i32,
                    self.region.height as i32,
                    Some(self.screen_dc),
                    self.region.x,
                    self.region.y,
                    SRCCOPY | CAPTUREBLT,
                )
            });
            if let Err(err) = blit_res {
                return Err(RecordError::Capture(format!("GDI BitBlt failed: {err}")));
            }

            draw_cursor_onto_dc(self.mem_dc, self.region);

            let mut buf = vec![0u8; (self.region.width as usize) * (self.region.height as usize) * 4];
            let lines = GetDIBits(
                self.mem_dc,
                self.bitmap,
                0,
                self.region.height,
                Some(buf.as_mut_ptr().cast()),
                &mut self.bmi,
                DIB_RGB_COLORS,
            );
            if lines == 0 {
                return Err(RecordError::Capture(
                    "GDI GetDIBits failed to capture frame".to_string(),
                ));
            }

            // Convert BGRA to RGBA with opaque alpha.
            for px in buf.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
                px[3] = 255;
            }
            Ok(buf)
        }
    }
}

/// Composites the live Windows mouse cursor onto `mem_dc` when visible inside `region`,
/// releasing all temporary GDI bitmaps returned by `GetIconInfo` every frame.
unsafe fn draw_cursor_onto_dc(mem_dc: HDC, region: RecordRegion) {
    let mut ci = CURSORINFO {
        cbSize: std::mem::size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetCursorInfo(&mut ci) }.is_err()
        || (ci.flags.0 & CURSOR_SHOWING.0) == 0
        || ci.hCursor.is_invalid()
    {
        return;
    }

    let mut icon_info = ICONINFO::default();
    let got_info = unsafe { GetIconInfo(ci.hCursor.into(), &mut icon_info) }.is_ok();
    let (hot_x, hot_y) = if got_info {
        (icon_info.xHotspot as i32, icon_info.yHotspot as i32)
    } else {
        (0, 0)
    };

    let rel_x = ci.ptScreenPos.x - region.x - hot_x;
    let rel_y = ci.ptScreenPos.y - region.y - hot_y;
    let max_w = region.width as i32;
    let max_h = region.height as i32;
    if rel_x < max_w && rel_y < max_h && rel_x > -128 && rel_y > -128 {
        let _ = unsafe {
            DrawIconEx(
                mem_dc,
                rel_x,
                rel_y,
                ci.hCursor.into(),
                0,
                0,
                0,
                None,
                DI_NORMAL,
            )
        };
    }

    if got_info {
        unsafe {
            if !icon_info.hbmMask.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(icon_info.hbmMask.0));
            }
            if !icon_info.hbmColor.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(icon_info.hbmColor.0));
            }
        }
    }
}

impl WindowsFrameCapturer for GdiFrameCapturer {
    fn capture_rgba(&mut self) -> Result<Vec<u8>, RecordError> {
        GdiFrameCapturer::capture_rgba(self)
    }
}

impl Drop for GdiFrameCapturer {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_dc.is_invalid() {
                if !self.prev_obj.is_invalid() {
                    let _ = SelectObject(self.mem_dc, self.prev_obj);
                }
                if !self.bitmap.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
                }
                let _ = DeleteDC(self.mem_dc);
            }
            if !self.screen_dc.is_invalid() {
                let _ = ReleaseDC(Some(HWND::default()), self.screen_dc);
            }
        }
    }
}

fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

unsafe fn write_mp4_sample(
    writer: &IMFSinkWriter,
    stream_index: u32,
    width: u32,
    height: u32,
    frame: &RecordedFrame,
    timing: SampleTiming,
    bgra_scratch: &mut [u8],
) -> Result<(), RecordError> {
    let frame_bytes = bgra_scratch.len();
    // Media Foundation RGB32 expects bottom-up BGRX rows.
    let row_bytes = (width as usize) * 4;
    for y in 0..(height as usize) {
        let src_row = &frame.rgba[y * row_bytes..(y + 1) * row_bytes];
        let dst_y = (height as usize) - 1 - y;
        let dst_row = &mut bgra_scratch[dst_y * row_bytes..(dst_y + 1) * row_bytes];
        for (dst_px, src_px) in dst_row
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(src_row.as_chunks::<4>().0.iter())
        {
            dst_px[0] = src_px[2];
            dst_px[1] = src_px[1];
            dst_px[2] = src_px[0];
            dst_px[3] = 255;
        }
    }

    let buffer = unsafe { MFCreateMemoryBuffer(frame_bytes as u32) }
        .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
    let mut ptr: *mut u8 = std::ptr::null_mut();
    unsafe {
        buffer
            .Lock(&mut ptr, None, None)
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
        std::ptr::copy_nonoverlapping(bgra_scratch.as_ptr(), ptr, frame_bytes);
        buffer
            .Unlock()
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
        buffer
            .SetCurrentLength(frame_bytes as u32)
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
    }

    let sample = unsafe { MFCreateSample() }
        .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
    unsafe {
        sample
            .AddBuffer(&buffer)
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
        sample
            .SetSampleTime(timing.pts_100ns)
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
        sample
            .SetSampleDuration(timing.duration_100ns)
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
        writer
            .WriteSample(stream_index, &sample)
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
    }
    Ok(())
}

/// Initializes a Media Foundation H.264 MP4 sink writer, optionally enabling hardware MFTs.
unsafe fn open_mf_sink_writer(
    output_path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    enable_hardware: bool,
) -> Result<(IMFSinkWriter, u32), RecordError> {
    let url = HSTRING::from(output_path.as_os_str());
    let mut attrs: Option<IMFAttributes> = None;
    let _ = unsafe { MFCreateAttributes(&mut attrs, 1) };
    if let Some(a) = attrs.as_ref() {
        let _ = unsafe {
            a.SetUINT32(
                &MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
                u32::from(enable_hardware),
            )
        };
    }
    let writer: IMFSinkWriter = unsafe { MFCreateSinkWriterFromURL(&url, None, attrs.as_ref()) }
        .map_err(|err| {
            RecordError::Mp4Encode(format!("MFCreateSinkWriterFromURL failed: {err}"))
        })?;

    // Scale H.264 bitrate cleanly with area and framerate (2..16 Mbps).
    let bitrate = ((u64::from(width) * u64::from(height) * u64::from(fps)) / 8)
        .clamp(2_000_000, 16_000_000) as u32;

    let out_type = unsafe { MFCreateMediaType() }
        .map_err(|err| RecordError::Mp4Encode(format!("MFCreateMediaType out: {err}")))?;
    unsafe {
        out_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
        out_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
        out_type
            .SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
        out_type
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
        out_type
            .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
        out_type
            .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
        out_type
            .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
    }

    let stream_index = unsafe { writer.AddStream(&out_type) }
        .map_err(|err| RecordError::Mp4Encode(format!("AddStream failed: {err}")))?;

    let in_type = unsafe { MFCreateMediaType() }
        .map_err(|err| RecordError::Mp4Encode(format!("MFCreateMediaType in: {err}")))?;
    unsafe {
        in_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
        in_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
        in_type
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
        in_type
            .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
        in_type
            .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
        in_type
            .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;

        writer
            .SetInputMediaType(stream_index, &in_type, None)
            .map_err(|err| RecordError::Mp4Encode(format!("SetInputMediaType failed: {err}")))?;

        writer
            .BeginWriting()
            .map_err(|err| RecordError::Mp4Encode(format!("BeginWriting failed: {err}")))?;
    }

    Ok((writer, stream_index))
}

/// Encodes captured frames from `ring` into an H.264 MP4 via Media Foundation using
/// real capture timestamps for sample PTS and duration (including the final frame).
///
/// Waits for the first valid frame before opening the sink writer so early capture init
/// failure returns promptly without writing an empty MP4 file.
pub fn encode_mp4_from_ring(
    output_path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    ring: &FrameRingBuffer,
) -> Result<(), RecordError> {
    let frame_bytes = (width as usize) * (height as usize) * 4;
    let first_frame = loop {
        match ring.pop_frame(Duration::from_millis(50)) {
            PopResult::Frame(frame) => {
                if frame.rgba.len() == frame_bytes {
                    break Some(frame);
                }
            }
            PopResult::Timeout => continue,
            PopResult::Closed => break None,
        }
    };
    let Some(first_frame) = first_frame else {
        return Ok(());
    };

    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    unsafe {
        let com_init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        MFStartup(MF_VERSION, 0)
            .map_err(|err| RecordError::Mp4Encode(format!("MFStartup failed: {err}")))?;

        let result = (|| -> Result<(), RecordError> {
            // Try hardware H.264 MFT first; fall back cleanly to software MFT if a GPU driver
            // rejects non-16-aligned regions or specific frame rates.
            let (writer, stream_index) = match open_mf_sink_writer(output_path, width, height, fps, true) {
                Ok(pair) => pair,
                Err(_) => {
                    let _ = std::fs::remove_file(output_path);
                    open_mf_sink_writer(output_path, width, height, fps, false)?
                }
            };

            let mut bgra_scratch = vec![0u8; frame_bytes];
            let mut scheduler = Mp4TimingScheduler::new(fps);
            let mut encoded_samples = 0u64;

            let _ = scheduler.push(first_frame);

            loop {
                match ring.pop_frame(Duration::from_millis(50)) {
                    PopResult::Frame(frame) => {
                        if frame.rgba.len() != frame_bytes {
                            continue;
                        }
                        if let Some((ready, timing)) = scheduler.push(frame) {
                            write_mp4_sample(
                                &writer,
                                stream_index,
                                width,
                                height,
                                &ready,
                                timing,
                                &mut bgra_scratch,
                            )?;
                            encoded_samples += 1;
                            ring.mark_encoded();
                        }
                    }
                    PopResult::Timeout => continue,
                    PopResult::Closed => break,
                }
            }

            if let Some((last, timing)) = scheduler.finish(ring.end_timestamp_ns()) {
                write_mp4_sample(
                    &writer,
                    stream_index,
                    width,
                    height,
                    &last,
                    timing,
                    &mut bgra_scratch,
                )?;
                encoded_samples += 1;
                ring.mark_encoded();
            }

            if encoded_samples > 0 {
                writer
                    .Finalize()
                    .map_err(|err| RecordError::Mp4Encode(format!("Finalize failed: {err}")))?;
            }
            Ok(())
        })();

        let _ = MFShutdown();
        if com_init {
            CoUninitialize();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::path::PathBuf;

    struct DummyCapturer;

    impl WindowsFrameCapturer for DummyCapturer {
        fn capture_rgba(&mut self) -> Result<Vec<u8>, RecordError> {
            Ok(vec![0u8; 64 * 64 * 4])
        }
    }

    fn make_solid_frame(w: u32, h: u32, ts_ms: u64, shade: u8) -> RecordedFrame {
        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        for px in rgba.as_chunks_mut::<4>().0 {
            px[0] = shade;
            px[1] = shade.wrapping_add(40);
            px[2] = shade.wrapping_add(80);
            px[3] = 255;
        }
        RecordedFrame {
            width: w,
            height: h,
            timestamp_ns: ts_ms * 1_000_000,
            rgba,
        }
    }

    /// Parses the MP4 `moov -> mvhd` box to extract real playback duration in milliseconds.
    fn parse_mp4_mvhd_duration_ms(bytes: &[u8]) -> Option<u64> {
        fn find_box<'a>(mut slice: &'a [u8], target: &[u8; 4]) -> Option<&'a [u8]> {
            while slice.len() >= 8 {
                let size32 = u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]) as usize;
                let kind = &slice[4..8];
                let (box_len, header_len) = if size32 == 1 && slice.len() >= 16 {
                    let size64 = u64::from_be_bytes([
                        slice[8], slice[9], slice[10], slice[11], slice[12], slice[13], slice[14],
                        slice[15],
                    ]) as usize;
                    (size64, 16)
                } else if size32 == 0 {
                    (slice.len(), 8)
                } else {
                    (size32, 8)
                };
                if box_len < header_len || box_len > slice.len() {
                    return None;
                }
                let payload = &slice[header_len..box_len];
                if kind == target {
                    return Some(payload);
                }
                slice = &slice[box_len..];
            }
            None
        }

        let moov = find_box(bytes, b"moov")?;
        let mvhd = find_box(moov, b"mvhd")?;
        let version = *mvhd.first()?;
        if version == 0 && mvhd.len() >= 20 {
            let timescale = u32::from_be_bytes([mvhd[12], mvhd[13], mvhd[14], mvhd[15]]) as u64;
            let duration = u32::from_be_bytes([mvhd[16], mvhd[17], mvhd[18], mvhd[19]]) as u64;
            return (duration.saturating_mul(1000) + timescale / 2).checked_div(timescale);
        } else if version == 1 && mvhd.len() >= 32 {
            let timescale = u32::from_be_bytes([mvhd[20], mvhd[21], mvhd[22], mvhd[23]]) as u64;
            let duration = u64::from_be_bytes([
                mvhd[24], mvhd[25], mvhd[26], mvhd[27], mvhd[28], mvhd[29], mvhd[30], mvhd[31],
            ]);
            return (duration.saturating_mul(1000) + timescale / 2).checked_div(timescale);
        }
        None
    }

    #[test]
    fn capture_init_failure_exits_promptly_and_surfaces_error_for_gif_and_mp4() {
        for (format, ext) in [(RecordFormat::Gif, "gif"), (RecordFormat::Mp4, "mp4")] {
            let out_path: PathBuf = std::env::temp_dir().join(format!(
                "pinex-init-fail-{}-{}.{ext}",
                std::process::id(),
                ext
            ));
            let _ = fs::remove_file(&out_path);
            let cfg = RecordConfig {
                format,
                output_path: out_path.clone(),
                region: Some(RecordRegion {
                    x: 0,
                    y: 0,
                    width: 64,
                    height: 64,
                }),
                fps: 30,
                max_duration_secs: 10,
            };

            let started = Instant::now();
            let err = record_windows_with_factory(
                &cfg,
                Arc::new(AtomicBool::new(false)),
                |_region| -> Result<DummyCapturer, RecordError> {
                    Err(RecordError::Capture(
                        "simulated GDI GetDC init failure".to_string(),
                    ))
                },
            )
            .expect_err("init failure must propagate error");

            assert!(
                started.elapsed() < Duration::from_secs(2),
                "encoder hung on capture init failure ({:?}) for {:?}",
                format,
                started.elapsed()
            );
            assert!(
                err.to_string().contains("simulated GDI GetDC init failure"),
                "unexpected error: {err}"
            );
            assert!(
                !out_path.exists(),
                "failed capture init should not leave empty output file behind"
            );
        }
    }

    #[test]
    fn mp4_and_gif_preserve_capture_duration_when_frames_drop() {
        // Known 10 FPS capture spanning 1200 ms (frames at 0, 100, ..., 1100 ms; end at 1200 ms).
        // Push frames into a 3-frame ring so intermediate frames are genuinely evicted on backpressure,
        // leaving non-uniform timestamps spanning the full 1200 ms capture window.
        let w = 64u32;
        let h = 64u32;
        let fps = 10u32;
        let end_ts_ns = 1_200_000_000u64;

        let gif_path = std::env::temp_dir().join(format!(
            "pinex-dropped-duration-{}.gif",
            std::process::id()
        ));
        let mp4_path = std::env::temp_dir().join(format!(
            "pinex-dropped-duration-{}.mp4",
            std::process::id()
        ));
        let _ = fs::remove_file(&gif_path);
        let _ = fs::remove_file(&mp4_path);

        // Helper that deterministically creates a large dropped-frame gap inside a real 3-frame ring:
        // 1. Push frame 0 (t=0ms) and wait until the consumer pops it.
        // 2. Push frames 1..=11 (t=100..=1100ms) back-to-back into the 3-frame ring (evicting
        //    most intermediate frames) and close with end timestamp 1200ms.
        fn run_with_dropped_ring<F>(w: u32, h: u32, end_ts_ns: u64, encode: F) -> RingMetrics
        where
            F: FnOnce(&FrameRingBuffer) -> Result<(), RecordError>,
        {
            let ring = FrameRingBuffer::new();
            let prod_ring = ring.clone();
            let producer = thread::spawn(move || {
                prod_ring.push_frame(make_solid_frame(w, h, 0, 20));
                let wait_start = Instant::now();
                while prod_ring.metrics().current_buffered > 0
                    && wait_start.elapsed() < Duration::from_secs(2)
                {
                    thread::sleep(Duration::from_millis(2));
                }
                for idx in 1..=11u64 {
                    prod_ring.push_frame(make_solid_frame(w, h, idx * 100, (idx * 20) as u8));
                }
                prod_ring.close_with_end_timestamp(end_ts_ns);
            });
            encode(&ring).expect("encode from dropped ring");
            producer.join().expect("join producer");
            ring.metrics()
        }

        let gif_out = gif_path.clone();
        let gif_metrics = run_with_dropped_ring(w, h, end_ts_ns, move |ring| {
            encode_gif_from_ring(&gif_out, w, h, fps, ring).map(|_| ())
        });
        assert!(
            gif_metrics.frames_dropped >= 5,
            "expected dropped frames in GIF ring, got {:?}",
            gif_metrics
        );
        assert!(
            gif_metrics.frames_encoded < gif_metrics.frames_received,
            "encoded count must be smaller than received when frames drop"
        );

        let mut decoder = gif::DecodeOptions::new()
            .read_info(File::open(&gif_path).expect("open encoded GIF"))
            .expect("decode GIF header");
        let mut gif_total_cs = 0u64;
        let mut gif_frame_count = 0u64;
        while let Some(frame) = decoder.read_next_frame().expect("read GIF frame") {
            gif_total_cs += u64::from(frame.delay);
            gif_frame_count += 1;
        }
        assert_eq!(gif_frame_count, gif_metrics.frames_encoded);
        assert_eq!(
            gif_total_cs, 120,
            "GIF playback duration must equal 1200ms (120 cs) despite dropped frames, got {} cs",
            gif_total_cs
        );
        let _ = fs::remove_file(&gif_path);

        let mp4_out = mp4_path.clone();
        let mp4_metrics = run_with_dropped_ring(w, h, end_ts_ns, move |ring| {
            encode_mp4_from_ring(&mp4_out, w, h, fps, ring)
        });
        assert!(
            mp4_metrics.frames_dropped >= 5,
            "expected dropped frames in MP4 ring, got {:?}",
            mp4_metrics
        );
        let mp4_bytes = fs::read(&mp4_path).expect("read encoded MP4");
        let mp4_duration_ms =
            parse_mp4_mvhd_duration_ms(&mp4_bytes).expect("parse MP4 mvhd duration");
        assert!(
            (1100..=1300).contains(&mp4_duration_ms),
            "MP4 playback duration must match ~1200ms capture duration despite {} dropped frames (encoded={}), got {}ms",
            mp4_metrics.frames_dropped,
            mp4_metrics.frames_encoded,
            mp4_duration_ms
        );
        let _ = fs::remove_file(&mp4_path);
    }
}
