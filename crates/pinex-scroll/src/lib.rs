pub mod capture_loop;
pub mod stitcher;

use thiserror::Error;

pub use capture_loop::{
    ScrollCaptureLoop, ScrollCaptureMode, ScrollLoopConfig, ScrollLoopState, ScrollStepAction,
    ScrollWheelTrigger, current_cursor_position, is_escape_key_pressed, send_scroll_wheel,
    send_scroll_wheel_pixels,
};
pub use stitcher::{
    ScrollDirection, ScrollStitcher, StitchConfig, StitchFrameOutcome, StitchStats,
};

/// Errors returned by the long/scrolling capture engine.
#[derive(Debug, Error)]
pub enum ScrollError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("PNG encoding error: {0}")]
    Png(String),
    #[error("invalid frame dimensions: expected {expected_w}x{expected_h}, got {actual_w}x{actual_h}")]
    DimensionMismatch {
        expected_w: u32,
        expected_h: u32,
        actual_w: u32,
        actual_h: u32,
    },
    #[error("empty or invalid frame buffer: {0}")]
    InvalidFrame(String),
    #[error("no frames captured before finish")]
    EmptyCapture,
    #[error("scroll output exceeded maximum dimension of {max_dim}px")]
    MaxDimensionReached { max_dim: u32 },
    #[error("invalid scroll capture state: {0}")]
    InvalidState(String),
    #[error("platform scroll input failed: {0}")]
    PlatformInput(String),
}
