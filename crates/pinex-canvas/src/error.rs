//! Error types for pinex-canvas.

use pinex_core::CoreError;
use thiserror::Error;

/// Unified error type returned by `pinex-canvas` rendering operations.
#[derive(Debug, Error)]
pub enum CanvasError {
    /// Underlying core image or geometry error.
    #[error(transparent)]
    Core(#[from] CoreError),

    /// Requested DPI scale factor was non-finite or non-positive.
    #[error("invalid render scale factor: {0}")]
    InvalidScale(f32),

    /// Failed to allocate a tiny-skia pixmap for the requested dimensions.
    #[error("failed to allocate pixmap of size {width}x{height}")]
    PixmapAllocation { width: u32, height: u32 },

    /// General rendering error.
    #[error("render error: {0}")]
    Render(String),
}

/// Result alias for `pinex-canvas`.
pub type CanvasResult<T> = Result<T, CanvasError>;
