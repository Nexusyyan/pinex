//! Error types for pinex-core.

use thiserror::Error;

/// Unified error type returned by `pinex-core` operations.
#[derive(Debug, Error)]
pub enum CoreError {
    /// Image width or height was zero or overflowed allocation limits.
    #[error("invalid image dimensions: {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },

    /// Raw pixel buffer length did not match `width * height * 4`.
    #[error("pixel buffer length mismatch: expected {expected} bytes, got {actual}")]
    BufferSizeMismatch { expected: usize, actual: usize },

    /// Crop rectangle was empty or fell entirely outside the source image.
    #[error("invalid crop rectangle: {0}")]
    InvalidCropRect(String),

    /// Image encoding failed.
    #[error("image encode failed: {0}")]
    ImageEncode(String),

    /// Image decoding failed.
    #[error("image decode failed: {0}")]
    ImageDecode(String),

    /// Filesystem I/O failed.
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON serialization or deserialization failed.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    /// OS clipboard operation failed.
    #[error("clipboard error: {0}")]
    Clipboard(String),

    /// Configuration path or validation failed.
    #[error("config error: {0}")]
    Config(String),

    /// Disk history operation failed.
    #[error("history error: {0}")]
    History(String),
}

/// Result alias for `pinex-core`.
pub type CoreResult<T> = Result<T, CoreError>;
