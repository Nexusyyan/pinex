use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::Duration;

use gif::{Encoder, Frame, Repeat};

use crate::RecordError;
use crate::ring::{FrameRingBuffer, PopResult};
use crate::timing::GifTimingScheduler;

/// Configuration for the permissive-licensed streaming GIF encoder (`gif` + MIT `color_quant`).
#[derive(Debug, Clone, Copy)]
pub struct GifEncoderConfig {
    pub width: u16,
    pub height: u16,
    pub fps: u32,
    pub repeat_forever: bool,
    /// NeuQuant quantization speed in `1..=30` (10 = fast balanced quality).
    pub quant_speed: i32,
}

impl GifEncoderConfig {
    pub fn new(width: u16, height: u16, fps: u32) -> Self {
        Self {
            width,
            height,
            fps: fps.clamp(1, 50),
            repeat_forever: true,
            quant_speed: 10,
        }
    }

    /// Default GIF frame delay in centiseconds (1/100th of a second).
    pub fn default_delay_cs(&self) -> u16 {
        ((100.0 / (self.fps.max(1) as f32)).round() as u16).max(2)
    }
}

/// Incremental streaming GIF encoder writing directly to disk with bounded memory.
///
/// Reuses a single frame quantization scratch buffer across all frames so memory stays O(1)
/// regardless of recording length. Uses 100% MIT/Apache-2.0 crates (`gif` + `color_quant`).
pub struct StreamingGifEncoder<W: Write> {
    config: GifEncoderConfig,
    encoder: Encoder<W>,
    scratch_rgba: Vec<u8>,
    frames_written: u64,
}

impl StreamingGifEncoder<BufWriter<File>> {
    /// Opens an output file and initializes a streaming GIF encoder.
    pub fn open_file(path: &Path, config: GifEncoderConfig) -> Result<Self, RecordError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let file = File::create(path)?;
        let writer = BufWriter::with_capacity(64 * 1024, file);
        Self::new(writer, config)
    }
}

impl<W: Write> StreamingGifEncoder<W> {
    /// Initializes a streaming GIF encoder over any `Write` sink.
    pub fn new(writer: W, config: GifEncoderConfig) -> Result<Self, RecordError> {
        if config.width == 0 || config.height == 0 {
            return Err(RecordError::InvalidConfig(
                "GIF dimensions must be non-zero".to_string(),
            ));
        }

        let mut encoder = Encoder::new(writer, config.width, config.height, &[])
            .map_err(|err| RecordError::GifEncode(err.to_string()))?;
        if config.repeat_forever {
            encoder
                .set_repeat(Repeat::Infinite)
                .map_err(|err| RecordError::GifEncode(err.to_string()))?;
        }

        let frame_bytes = (config.width as usize) * (config.height as usize) * 4;
        Ok(Self {
            config,
            encoder,
            scratch_rgba: Vec::with_capacity(frame_bytes),
            frames_written: 0,
        })
    }

    /// Quantizes and writes a single RGBA frame incrementally to the underlying stream.
    pub fn write_rgba_frame(
        &mut self,
        rgba: &[u8],
        delay_cs: Option<u16>,
    ) -> Result<(), RecordError> {
        let expected = (self.config.width as usize) * (self.config.height as usize) * 4;
        if rgba.len() != expected {
            return Err(RecordError::InvalidConfig(format!(
                "GIF frame byte size {} does not match {}x{}x4",
                rgba.len(),
                self.config.width,
                self.config.height
            )));
        }

        self.scratch_rgba.clear();
        self.scratch_rgba.extend_from_slice(rgba);

        let speed = self.config.quant_speed.clamp(1, 30);
        let mut frame = Frame::from_rgba_speed(
            self.config.width,
            self.config.height,
            &mut self.scratch_rgba,
            speed,
        );
        frame.delay = delay_cs.unwrap_or_else(|| self.config.default_delay_cs());

        self.encoder
            .write_frame(&frame)
            .map_err(|err| RecordError::GifEncode(err.to_string()))?;
        self.frames_written += 1;
        Ok(())
    }

    /// Returns the number of frames encoded so far.
    pub fn frames_written(&self) -> u64 {
        self.frames_written
    }

    /// Finalizes the GIF trailer, flushes the writer, and returns the total frames written.
    pub fn finish(self) -> Result<u64, RecordError> {
        let count = self.frames_written;
        let mut writer = self
            .encoder
            .into_inner()
            .map_err(|err| RecordError::GifEncode(err.to_string()))?;
        writer.flush()?;
        Ok(count)
    }
}

/// Consumes captured frames from `ring` and encodes a streaming GIF whose per-frame delays
/// follow real capture timestamps (including proper final-frame duration), opening the output
/// file lazily on the first frame so early producer failures never leave empty files behind.
pub fn encode_gif_from_ring(
    output_path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    ring: &FrameRingBuffer,
) -> Result<u64, RecordError> {
    let w = u16::try_from(width)
        .map_err(|_| RecordError::InvalidConfig("GIF width exceeds u16::MAX".to_string()))?;
    let h = u16::try_from(height)
        .map_err(|_| RecordError::InvalidConfig("GIF height exceeds u16::MAX".to_string()))?;
    let expected_bytes = (width as usize) * (height as usize) * 4;
    let mut encoder: Option<StreamingGifEncoder<BufWriter<File>>> = None;
    let mut scheduler = GifTimingScheduler::new(fps);

    loop {
        match ring.pop_frame(Duration::from_millis(50)) {
            PopResult::Frame(frame) => {
                if frame.rgba.len() != expected_bytes {
                    continue;
                }
                if encoder.is_none() {
                    encoder = Some(StreamingGifEncoder::open_file(
                        output_path,
                        GifEncoderConfig::new(w, h, fps),
                    )?);
                }
                if let Some((ready, delay_cs)) = scheduler.push(frame)
                    && let Some(enc) = encoder.as_mut()
                {
                    enc.write_rgba_frame(&ready.rgba, Some(delay_cs))?;
                    ring.mark_encoded();
                }
            }
            PopResult::Timeout => continue,
            PopResult::Closed => break,
        }
    }

    if let Some((last, delay_cs)) = scheduler.finish(ring.end_timestamp_ns())
        && let Some(enc) = encoder.as_mut()
    {
        enc.write_rgba_frame(&last.rgba, Some(delay_cs))?;
        ring.mark_encoded();
    }

    match encoder {
        Some(enc) => enc.finish(),
        None => Ok(0),
    }
}
