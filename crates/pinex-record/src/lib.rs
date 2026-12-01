pub mod gif_encoder;
pub mod ring;
pub mod supervisor;
pub mod timing;
pub mod worker;

#[cfg(target_os = "macos")]
pub mod macos_mp4;

#[cfg(target_os = "windows")]
pub mod windows_mp4;

use std::path::PathBuf;

use pinex_core::RectI32;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use gif_encoder::{GifEncoderConfig, StreamingGifEncoder, encode_gif_from_ring};
pub use ring::{
    DEFAULT_RING_CAPACITY, FrameRingBuffer, PopResult, RecordedFrame, RingCloseGuard, RingMetrics,
};
pub use supervisor::RecordSupervisor;
pub use timing::{GifTimingScheduler, MIN_SAMPLE_DURATION_100NS, Mp4TimingScheduler, SampleTiming};
pub use worker::{
    RecordWorkerArgs, RecordWorkerSummary, parse_record_worker_args, run_record_worker,
};

/// Output container format for ephemeral screen recordings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RecordFormat {
    #[default]
    Mp4,
    Gif,
}

/// Screen region in display pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordRegion {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl From<RectI32> for RecordRegion {
    fn from(rect: RectI32) -> Self {
        Self {
            x: rect.x,
            y: rect.y,
            width: rect.width.max(0) as u32,
            height: rect.height.max(0) as u32,
        }
    }
}

/// Configuration for a single screen recording session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordConfig {
    pub format: RecordFormat,
    pub output_path: PathBuf,
    pub region: Option<RecordRegion>,
    pub fps: u32,
    pub max_duration_secs: u32,
}

/// Errors emitted by the ephemeral screen recorder crate.
#[derive(Debug, Error)]
pub enum RecordError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid recording configuration: {0}")]
    InvalidConfig(String),
    #[error("screen capture error: {0}")]
    Capture(String),
    #[error("GIF encoding error: {0}")]
    GifEncode(String),
    #[error("MP4 encoding error: {0}")]
    Mp4Encode(String),
    #[error("recorder worker is already running")]
    AlreadyRunning,
    #[error("no recorder worker is currently running")]
    NotRunning,
    #[error("recorder worker exited unexpectedly: {0}")]
    WorkerExited(String),
}
