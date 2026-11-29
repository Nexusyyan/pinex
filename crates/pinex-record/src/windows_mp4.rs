#![cfg(target_os = "windows")]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::Media::MediaFoundation::{
    IMFSinkWriter, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_VERSION, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFCreateSinkWriterFromURL, MFMediaType_Video, MFShutdown, MFStartup,
    MFVideoFormat_H264, MFVideoFormat_RGB32, MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};
use windows::core::HSTRING;

use crate::gif_encoder::{GifEncoderConfig, StreamingGifEncoder};
use crate::ring::{FrameRingBuffer, PopResult, RecordedFrame, RingMetrics};
use crate::{RecordConfig, RecordError, RecordFormat, RecordRegion};

/// Records the Windows desktop/region to H.264 MP4 via Media Foundation `IMFSinkWriter`
/// or streaming GIF, feeding a bounded 3-frame `FrameRingBuffer` until `stop_flag` is set.
pub fn record_windows(
    config: &RecordConfig,
    stop_flag: Arc<AtomicBool>,
) -> Result<RingMetrics, RecordError> {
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
            let interval = Duration::from_nanos(1_000_000_000 / (fps as u64));
            let started = Instant::now();

            while !capture_stop.load(Ordering::Relaxed) && started.elapsed() < max_duration {
                let tick = Instant::now();
                if let Ok(rgba) = capture_region_rgba_gdi(capture_region) {
                    let frame = RecordedFrame {
                        width: capture_region.width,
                        height: capture_region.height,
                        timestamp_ns: started.elapsed().as_nanos() as u64,
                        rgba,
                    };
                    capture_ring.push_frame(frame);
                }
                let elapsed = tick.elapsed();
                if elapsed < interval {
                    thread::sleep(interval - elapsed);
                }
            }
            capture_ring.close();
            Ok(())
        })?;

    let encode_result = match config.format {
        RecordFormat::Gif => encode_gif_from_ring(&config.output_path, width, height, fps, &ring),
        RecordFormat::Mp4 => {
            encode_mp4_media_foundation(&config.output_path, width, height, fps, &ring)
        }
    };

    stop_flag.store(true, Ordering::Relaxed);
    ring.close();
    let _ = capture_thread.join();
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

fn capture_region_rgba_gdi(region: RecordRegion) -> Result<Vec<u8>, RecordError> {
    unsafe {
        let screen_dc = GetDC(Some(HWND::default()));
        if screen_dc.is_invalid() {
            return Err(RecordError::Capture("GetDC failed".to_string()));
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let bitmap = CreateCompatibleBitmap(screen_dc, region.width as i32, region.height as i32);
        let old = SelectObject(mem_dc, bitmap.into());

        let blit_ok = BitBlt(
            mem_dc,
            0,
            0,
            region.width as i32,
            region.height as i32,
            Some(screen_dc),
            region.x,
            region.y,
            SRCCOPY,
        )
        .is_ok();

        let mut bmi = BITMAPINFO {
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

        let mut buf = vec![0u8; (region.width as usize) * (region.height as usize) * 4];
        let lines = if blit_ok {
            GetDIBits(
                mem_dc,
                bitmap,
                0,
                region.height,
                Some(buf.as_mut_ptr().cast()),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };

        SelectObject(mem_dc, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(Some(HWND::default()), screen_dc);

        if lines == 0 {
            return Err(RecordError::Capture(
                "GDI BitBlt/GetDIBits failed to capture frame".to_string(),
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

fn encode_gif_from_ring(
    output_path: &std::path::Path,
    width: u32,
    height: u32,
    fps: u32,
    ring: &FrameRingBuffer,
) -> Result<(), RecordError> {
    let w = u16::try_from(width)
        .map_err(|_| RecordError::InvalidConfig("GIF width exceeds u16::MAX".to_string()))?;
    let h = u16::try_from(height)
        .map_err(|_| RecordError::InvalidConfig("GIF height exceeds u16::MAX".to_string()))?;
    let mut encoder = StreamingGifEncoder::open_file(output_path, GifEncoderConfig::new(w, h, fps))?;
    loop {
        match ring.pop_frame(Duration::from_millis(50)) {
            PopResult::Frame(frame) => {
                encoder.write_rgba_frame(&frame.rgba, None)?;
                ring.mark_encoded();
            }
            PopResult::Timeout => continue,
            PopResult::Closed => break,
        }
    }
    encoder.finish()?;
    Ok(())
}

fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

fn encode_mp4_media_foundation(
    output_path: &std::path::Path,
    width: u32,
    height: u32,
    fps: u32,
    ring: &FrameRingBuffer,
) -> Result<(), RecordError> {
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
            let url = HSTRING::from(output_path.as_os_str());
            let writer: IMFSinkWriter = MFCreateSinkWriterFromURL(&url, None, None).map_err(|err| {
                RecordError::Mp4Encode(format!("MFCreateSinkWriterFromURL failed: {err}"))
            })?;

            let out_type = MFCreateMediaType()
                .map_err(|err| RecordError::Mp4Encode(format!("MFCreateMediaType out: {err}")))?;
            out_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
            out_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
            out_type
                .SetUINT32(&MF_MT_AVG_BITRATE, 4_000_000)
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

            let stream_index = writer
                .AddStream(&out_type)
                .map_err(|err| RecordError::Mp4Encode(format!("AddStream failed: {err}")))?;

            let in_type = MFCreateMediaType()
                .map_err(|err| RecordError::Mp4Encode(format!("MFCreateMediaType in: {err}")))?;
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

            writer
                .SetInputMediaType(stream_index, &in_type, None)
                .map_err(|err| RecordError::Mp4Encode(format!("SetInputMediaType failed: {err}")))?;

            writer
                .BeginWriting()
                .map_err(|err| RecordError::Mp4Encode(format!("BeginWriting failed: {err}")))?;

            let frame_duration_100ns = 10_000_000i64 / (fps.max(1) as i64);
            let frame_bytes = (width as usize) * (height as usize) * 4;
            let mut bgra_scratch = vec![0u8; frame_bytes];
            let mut sample_index = 0i64;

            loop {
                match ring.pop_frame(Duration::from_millis(50)) {
                    PopResult::Frame(frame) => {
                        if frame.rgba.len() != frame_bytes {
                            continue;
                        }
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

                        let buffer = MFCreateMemoryBuffer(frame_bytes as u32)
                            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
                        let mut ptr: *mut u8 = std::ptr::null_mut();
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

                        let sample = MFCreateSample()
                            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
                        sample
                            .AddBuffer(&buffer)
                            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
                        sample
                            .SetSampleTime(sample_index * frame_duration_100ns)
                            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
                        sample
                            .SetSampleDuration(frame_duration_100ns)
                            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;

                        writer
                            .WriteSample(stream_index, &sample)
                            .map_err(|err| RecordError::Mp4Encode(err.to_string()))?;
                        sample_index += 1;
                        ring.mark_encoded();
                    }
                    PopResult::Timeout => continue,
                    PopResult::Closed => break,
                }
            }

            writer
                .Finalize()
                .map_err(|err| RecordError::Mp4Encode(format!("Finalize failed: {err}")))?;
            Ok(())
        })();

        let _ = MFShutdown();
        if com_init {
            CoUninitialize();
        }
        result
    }
}
