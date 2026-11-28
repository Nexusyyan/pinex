#![cfg(target_os = "macos")]

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVAssetWriter, AVAssetWriterInput, AVFileTypeMPEG4, AVMediaTypeVideo,
    AVVideoAverageBitRateKey, AVVideoCodecKey, AVVideoCodecTypeH264,
    AVVideoCompressionPropertiesKey, AVVideoHeightKey, AVVideoWidthKey,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol, NSString, NSURL};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamOutput, SCStreamOutputType, SCWindow,
};

use crate::gif_encoder::{GifEncoderConfig, StreamingGifEncoder};
use crate::ring::{FrameRingBuffer, PopResult, RecordedFrame, RingMetrics};
use crate::{RecordConfig, RecordError, RecordFormat};

/// Thread-safe wrapper for Objective-C handles moved into the ScreenCaptureKit serial queue.
struct SendRetained<T: objc2::Message>(Retained<T>);
unsafe impl<T: objc2::Message> Send for SendRetained<T> {}
unsafe impl<T: objc2::Message> Sync for SendRetained<T> {}

enum CaptureSink {
    Mp4 {
        writer: Mutex<Mp4WriterState>,
    },
    Gif {
        ring: FrameRingBuffer,
        started: Instant,
    },
}

struct Mp4WriterState {
    writer: SendRetained<AVAssetWriter>,
    input: SendRetained<AVAssetWriterInput>,
    session_started: bool,
    finished: bool,
}

struct StreamOutputIvars {
    sink: Arc<CaptureSink>,
    frames_received: Arc<AtomicU64>,
    frames_encoded: Arc<AtomicU64>,
    frames_dropped: Arc<AtomicU64>,
    stop_flag: Arc<AtomicBool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = StreamOutputIvars]
    struct PrtscStreamOutput;

    unsafe impl NSObjectProtocol for PrtscStreamOutput {}

    unsafe impl SCStreamOutput for PrtscStreamOutput {
        #[allow(non_snake_case)]
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        unsafe fn stream_didOutputSampleBuffer_ofType(
            &self,
            _stream: &SCStream,
            sample_buffer: &CMSampleBuffer,
            r#type: SCStreamOutputType,
        ) {
            if r#type != SCStreamOutputType::Screen {
                return;
            }
            let ivars = self.ivars();
            if ivars.stop_flag.load(Ordering::Relaxed) {
                return;
            }

            autoreleasepool(|_| {
                if !unsafe { sample_buffer.data_is_ready() } {
                    return;
                }
                ivars.frames_received.fetch_add(1, Ordering::Relaxed);

                match ivars.sink.as_ref() {
                    CaptureSink::Mp4 { writer } => {
                        let Ok(mut state) = writer.lock() else {
                            ivars.frames_dropped.fetch_add(1, Ordering::Relaxed);
                            return;
                        };
                        if state.finished {
                            return;
                        }
                        if !state.session_started {
                            let pts = unsafe { sample_buffer.presentation_time_stamp() };
                            unsafe {
                                state.writer.0.startSessionAtSourceTime(pts);
                            }
                            state.session_started = true;
                        }
                        let ready = unsafe { state.input.0.isReadyForMoreMediaData() };
                        if ready {
                            let appended = unsafe { state.input.0.appendSampleBuffer(sample_buffer) };
                            if appended {
                                ivars.frames_encoded.fetch_add(1, Ordering::Relaxed);
                            } else {
                                ivars.frames_dropped.fetch_add(1, Ordering::Relaxed);
                            }
                        } else {
                            ivars.frames_dropped.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    CaptureSink::Gif { ring, started } => {
                        let Some(pixel_buf) = (unsafe { sample_buffer.image_buffer() }) else {
                            ivars.frames_dropped.fetch_add(1, Ordering::Relaxed);
                            return;
                        };
                        let lock_res = unsafe {
                            CVPixelBufferLockBaseAddress(
                                &pixel_buf,
                                CVPixelBufferLockFlags::ReadOnly,
                            )
                        };
                        if lock_res != 0 {
                            ivars.frames_dropped.fetch_add(1, Ordering::Relaxed);
                            return;
                        }
                        let width = CVPixelBufferGetWidth(&pixel_buf);
                        let height = CVPixelBufferGetHeight(&pixel_buf);
                        let bytes_per_row = CVPixelBufferGetBytesPerRow(&pixel_buf);
                        let base = CVPixelBufferGetBaseAddress(&pixel_buf) as *const u8;

                        let frame_opt = if !base.is_null() && width > 0 && height > 0 {
                            let mut rgba = vec![0u8; width * height * 4];
                            for y in 0..height {
                                let src_row = unsafe {
                                    std::slice::from_raw_parts(base.add(y * bytes_per_row), width * 4)
                                };
                                let dst_row = &mut rgba[y * width * 4..(y + 1) * width * 4];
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
                            Some(RecordedFrame {
                                width: width as u32,
                                height: height as u32,
                                timestamp_ns: started.elapsed().as_nanos() as u64,
                                rgba,
                            })
                        } else {
                            None
                        };

                        unsafe {
                            CVPixelBufferUnlockBaseAddress(
                                &pixel_buf,
                                CVPixelBufferLockFlags::ReadOnly,
                            );
                        }

                        if let Some(frame) = frame_opt {
                            ring.push_frame(frame);
                        } else {
                            ivars.frames_dropped.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    }
);

impl PrtscStreamOutput {
    fn new(ivars: StreamOutputIvars) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ivars);
        unsafe { msg_send![super(this), init] }
    }
}

/// Records the macOS screen or selected region using ScreenCaptureKit (`SCStream`) paired with
/// either hardware VideoToolbox H.264 (`AVAssetWriter`) or the streaming GIF encoder.
pub fn record_macos(
    config: &RecordConfig,
    stop_flag: Arc<AtomicBool>,
) -> Result<RingMetrics, RecordError> {
    if let Some(parent) = config.output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    if config.output_path.exists() {
        let _ = fs::remove_file(&config.output_path);
    }

    autoreleasepool(|_| record_macos_inner(config, stop_flag))
}

fn record_macos_inner(
    config: &RecordConfig,
    stop_flag: Arc<AtomicBool>,
) -> Result<RingMetrics, RecordError> {
    let content = fetch_shareable_content()?;
    let displays = unsafe { content.displays() };
    let display = select_target_display(&displays, config)?;

    let display_frame = unsafe { display.frame() };
    let (target_w, target_h, source_rect) = if let Some(region) = config.region {
        let local_x = (region.x as f64) - display_frame.origin.x;
        let local_y = (region.y as f64) - display_frame.origin.y;
        let w = (region.width & !1).max(2);
        let h = (region.height & !1).max(2);
        let rect = CGRect::new(
            CGPoint::new(local_x.max(0.0), local_y.max(0.0)),
            CGSize::new(w as f64, h as f64),
        );
        (w, h, Some(rect))
    } else {
        let dw = (unsafe { display.width() }.max(2) as u32) & !1;
        let dh = (unsafe { display.height() }.max(2) as u32) & !1;
        (dw.max(2), dh.max(2), None)
    };

    let fps = config.fps.clamp(1, 60);
    let excluded: Retained<NSArray<SCWindow>> = NSArray::new();
    let filter = unsafe {
        SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            &display,
            &excluded,
        )
    };

    let stream_cfg = unsafe { SCStreamConfiguration::new() };
    unsafe {
        stream_cfg.setWidth(target_w as usize);
        stream_cfg.setHeight(target_h as usize);
        stream_cfg.setPixelFormat(kCVPixelFormatType_32BGRA);
        stream_cfg.setShowsCursor(true);
        stream_cfg.setQueueDepth(3);
        stream_cfg.setMinimumFrameInterval(CMTime {
            value: 1,
            timescale: fps as i32,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        });
        if let Some(rect) = source_rect {
            stream_cfg.setSourceRect(rect);
        }
    }

    let frames_received = Arc::new(AtomicU64::new(0));
    let frames_encoded = Arc::new(AtomicU64::new(0));
    let frames_dropped = Arc::new(AtomicU64::new(0));

    let (sink, gif_worker) = match config.format {
        RecordFormat::Mp4 => {
            let mp4_state = create_av_asset_writer(&config.output_path, target_w, target_h, fps)?;
            (
                Arc::new(CaptureSink::Mp4 {
                    writer: Mutex::new(mp4_state),
                }),
                None,
            )
        }
        RecordFormat::Gif => {
            let ring = FrameRingBuffer::new();
            let consumer_ring = ring.clone();
            let out_path = config.output_path.clone();
            let w_u16 = u16::try_from(target_w).map_err(|_| {
                RecordError::InvalidConfig("GIF width exceeds u16::MAX".to_string())
            })?;
            let h_u16 = u16::try_from(target_h).map_err(|_| {
                RecordError::InvalidConfig("GIF height exceeds u16::MAX".to_string())
            })?;

            let handle = thread::Builder::new()
                .name("prtsc-macos-gif".to_string())
                .spawn(move || -> Result<(), RecordError> {
                    let mut encoder = StreamingGifEncoder::open_file(
                        &out_path,
                        GifEncoderConfig::new(w_u16, h_u16, fps),
                    )?;
                    loop {
                        match consumer_ring.pop_frame(Duration::from_millis(50)) {
                            PopResult::Frame(frame) => {
                                encoder.write_rgba_frame(&frame.rgba, None)?;
                                consumer_ring.mark_encoded();
                            }
                            PopResult::Timeout => continue,
                            PopResult::Closed => break,
                        }
                    }
                    encoder.finish()?;
                    Ok(())
                })?;

            (
                Arc::new(CaptureSink::Gif {
                    ring,
                    started: Instant::now(),
                }),
                Some(handle),
            )
        }
    };

    let output_delegate = PrtscStreamOutput::new(StreamOutputIvars {
        sink: sink.clone(),
        frames_received: frames_received.clone(),
        frames_encoded: frames_encoded.clone(),
        frames_dropped: frames_dropped.clone(),
        stop_flag: stop_flag.clone(),
    });

    let stream = unsafe {
        SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            &filter,
            &stream_cfg,
            None,
        )
    };

    let sample_queue = DispatchQueue::new("io.github.nexusyyan.prtsc.record", DispatchQueueAttr::SERIAL);
    let output_proto: &ProtocolObject<dyn SCStreamOutput> = ProtocolObject::from_ref(&*output_delegate);
    unsafe {
        stream.addStreamOutput_type_sampleHandlerQueue_error(
            output_proto,
            SCStreamOutputType::Screen,
            Some(&sample_queue),
        )
    }
    .map_err(|err| RecordError::Capture(format!("addStreamOutput failed: {err}")))?;

    start_stream_blocking(&stream)?;

    let max_duration = Duration::from_secs(config.max_duration_secs.max(1) as u64);
    let started = Instant::now();
    while !stop_flag.load(Ordering::Relaxed) && started.elapsed() < max_duration {
        thread::sleep(Duration::from_millis(25));
    }
    stop_flag.store(true, Ordering::Relaxed);

    stop_stream_blocking(&stream)?;

    // Finalize encoder cleanly inside autoreleasepool.
    let metrics = match sink.as_ref() {
        CaptureSink::Mp4 { writer } => {
            finalize_av_asset_writer(writer)?;
            RingMetrics {
                frames_received: frames_received.load(Ordering::Relaxed),
                frames_encoded: frames_encoded.load(Ordering::Relaxed),
                frames_dropped: frames_dropped.load(Ordering::Relaxed),
                current_buffered: 0,
                capacity: 3,
                live_bytes: 0,
            }
        }
        CaptureSink::Gif { ring, .. } => {
            ring.close();
            if let Some(handle) = gif_worker {
                handle
                    .join()
                    .map_err(|_| RecordError::GifEncode("GIF encoder thread panicked".to_string()))??;
            }
            ring.metrics()
        }
    };

    Ok(metrics)
}

fn fetch_shareable_content() -> Result<Retained<SCShareableContent>, RecordError> {
    let (tx, rx) = mpsc::sync_channel::<Result<SendRetained<SCShareableContent>, String>>(1);
    let block = RcBlock::new(move |content: *mut SCShareableContent, err: *mut NSError| {
        if !err.is_null() {
            let err_ref = unsafe { &*err };
            let _ = tx.send(Err(err_ref.localizedDescription().to_string()));
        } else if let Some(retained) = unsafe { Retained::retain(content) } {
            let _ = tx.send(Ok(SendRetained(retained)));
        } else {
            let _ = tx.send(Err("ScreenCaptureKit returned null content".to_string()));
        }
    });

    unsafe {
        SCShareableContent::getShareableContentWithCompletionHandler(&block);
    }

    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(wrapped)) => Ok(wrapped.0),
        Ok(Err(msg)) => Err(RecordError::Capture(format!(
            "ScreenCaptureKit shareable content unavailable: {msg}"
        ))),
        Err(_) => Err(RecordError::Capture(
            "timed out waiting for ScreenCaptureKit shareable content".to_string(),
        )),
    }
}

fn select_target_display(
    displays: &NSArray<SCDisplay>,
    config: &RecordConfig,
) -> Result<Retained<SCDisplay>, RecordError> {
    if displays.is_empty() {
        return Err(RecordError::Capture(
            "no shareable displays available".to_string(),
        ));
    }

    if let Some(region) = config.region {
        let cx = (region.x as f64) + (region.width as f64) * 0.5;
        let cy = (region.y as f64) + (region.height as f64) * 0.5;
        for idx in 0..displays.count() {
            let disp = displays.objectAtIndex(idx);
            let frame = unsafe { disp.frame() };
            if cx >= frame.origin.x
                && cx <= frame.origin.x + frame.size.width
                && cy >= frame.origin.y
                && cy <= frame.origin.y + frame.size.height
            {
                return Ok(disp);
            }
        }
    }

    displays
        .firstObject()
        .ok_or_else(|| RecordError::Capture("no primary display found".to_string()))
}

fn create_av_asset_writer(
    output_path: &Path,
    width: u32,
    height: u32,
    fps: u32,
) -> Result<Mp4WriterState, RecordError> {
    let path_ns = NSString::from_str(&output_path.to_string_lossy());
    let url = NSURL::fileURLWithPath(&path_ns);
    let file_type = unsafe { AVFileTypeMPEG4 }
        .ok_or_else(|| RecordError::Mp4Encode("AVFileTypeMPEG4 unavailable".to_string()))?;

    let writer = unsafe {
        AVAssetWriter::initWithURL_fileType_error(AVAssetWriter::alloc(), &url, file_type)
    }
    .map_err(|err| RecordError::Mp4Encode(format!("AVAssetWriter init failed: {err}")))?;

    let media_type = unsafe { AVMediaTypeVideo }
        .ok_or_else(|| RecordError::Mp4Encode("AVMediaTypeVideo unavailable".to_string()))?;
    let codec_key = unsafe { AVVideoCodecKey }
        .ok_or_else(|| RecordError::Mp4Encode("AVVideoCodecKey unavailable".to_string()))?;
    let codec_h264 = unsafe { AVVideoCodecTypeH264 }
        .ok_or_else(|| RecordError::Mp4Encode("AVVideoCodecTypeH264 unavailable".to_string()))?;
    let width_key = unsafe { AVVideoWidthKey }
        .ok_or_else(|| RecordError::Mp4Encode("AVVideoWidthKey unavailable".to_string()))?;
    let height_key = unsafe { AVVideoHeightKey }
        .ok_or_else(|| RecordError::Mp4Encode("AVVideoHeightKey unavailable".to_string()))?;
    let comp_key = unsafe { AVVideoCompressionPropertiesKey }.ok_or_else(|| {
        RecordError::Mp4Encode("AVVideoCompressionPropertiesKey unavailable".to_string())
    })?;
    let bitrate_key = unsafe { AVVideoAverageBitRateKey }
        .ok_or_else(|| RecordError::Mp4Encode("AVVideoAverageBitRateKey unavailable".to_string()))?;

    // Target ~6 Mbps scaled lightly by pixel count and FPS.
    let pixels_per_sec = (width as u64) * (height as u64) * (fps as u64);
    let bitrate = ((pixels_per_sec / 10).clamp(1_500_000, 12_000_000)) as isize;
    let bitrate_num = NSNumber::numberWithInteger(bitrate);
    let bitrate_obj: &AnyObject = bitrate_num.as_ref();
    let comp_dict = NSDictionary::from_slices(&[bitrate_key], &[bitrate_obj]);

    let width_num = NSNumber::numberWithInteger(width as isize);
    let height_num = NSNumber::numberWithInteger(height as isize);

    let codec_obj: &AnyObject = codec_h264.as_ref();
    let width_obj: &AnyObject = width_num.as_ref();
    let height_obj: &AnyObject = height_num.as_ref();
    let comp_obj: &AnyObject = comp_dict.as_ref();

    let output_settings = NSDictionary::from_slices(
        &[codec_key, width_key, height_key, comp_key],
        &[codec_obj, width_obj, height_obj, comp_obj],
    );

    let input = unsafe {
        AVAssetWriterInput::initWithMediaType_outputSettings(
            AVAssetWriterInput::alloc(),
            media_type,
            Some(&output_settings),
        )
    };
    unsafe {
        input.setExpectsMediaDataInRealTime(true);
        writer.addInput(&input);
        if !writer.startWriting() {
            let detail = writer
                .error()
                .map(|e| e.localizedDescription().to_string())
                .unwrap_or_else(|| "unknown AVAssetWriter start error".to_string());
            return Err(RecordError::Mp4Encode(format!(
                "AVAssetWriter startWriting failed: {detail}"
            )));
        }
    }

    Ok(Mp4WriterState {
        writer: SendRetained(writer),
        input: SendRetained(input),
        session_started: false,
        finished: false,
    })
}

fn finalize_av_asset_writer(writer_mutex: &Mutex<Mp4WriterState>) -> Result<(), RecordError> {
    let mut state = writer_mutex
        .lock()
        .map_err(|_| RecordError::Mp4Encode("MP4 writer mutex poisoned".to_string()))?;
    if state.finished {
        return Ok(());
    }
    state.finished = true;

    unsafe {
        state.input.0.markAsFinished();
    }

    let (tx, rx) = mpsc::sync_channel::<()>(1);
    let block = RcBlock::new(move || {
        let _ = tx.send(());
    });
    unsafe {
        state.writer.0.finishWritingWithCompletionHandler(&block);
    }
    let _ = rx.recv_timeout(Duration::from_secs(5));

    if let Some(err) = unsafe { state.writer.0.error() } {
        return Err(RecordError::Mp4Encode(format!(
            "AVAssetWriter finish failed: {}",
            err.localizedDescription()
        )));
    }
    Ok(())
}

fn start_stream_blocking(stream: &SCStream) -> Result<(), RecordError> {
    let (tx, rx) = mpsc::sync_channel::<Result<(), String>>(1);
    let block = RcBlock::new(move |err: *mut NSError| {
        if !err.is_null() {
            let err_ref = unsafe { &*err };
            let _ = tx.send(Err(err_ref.localizedDescription().to_string()));
        } else {
            let _ = tx.send(Ok(()));
        }
    });
    unsafe {
        stream.startCaptureWithCompletionHandler(Some(&block));
    }
    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(msg)) => Err(RecordError::Capture(format!(
            "SCStream startCapture failed: {msg}"
        ))),
        Err(_) => Err(RecordError::Capture(
            "timed out waiting for SCStream startCapture".to_string(),
        )),
    }
}

fn stop_stream_blocking(stream: &SCStream) -> Result<(), RecordError> {
    let (tx, rx) = mpsc::sync_channel::<Result<(), String>>(1);
    let block = RcBlock::new(move |err: *mut NSError| {
        if !err.is_null() {
            let err_ref = unsafe { &*err };
            let _ = tx.send(Err(err_ref.localizedDescription().to_string()));
        } else {
            let _ = tx.send(Ok(()));
        }
    });
    unsafe {
        stream.stopCaptureWithCompletionHandler(Some(&block));
    }
    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(msg)) => Err(RecordError::Capture(format!(
            "SCStream stopCapture failed: {msg}"
        ))),
        Err(_) => Ok(()),
    }
}
