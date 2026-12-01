//! Core types and primitives for pinex.

pub mod clipboard;
pub mod config;
pub mod error;
pub mod geometry;
pub mod history;
pub mod image_buf;
pub mod memory;

pub use config::{
    AppConfig, CaptureConfig, ColorFormat, DataDirResolution, HistoryConfig, HotkeyConfig,
    ImageFormat, LanguageSetting, OcrConfig, OutputConfig, PinConfig, PinDoubleClickAction,
    PinScrollAction, RecordConfig, RecordFormat, ThemeSetting,
};
pub use error::{CoreError, CoreResult};
pub use geometry::{
    DisplayInfo, PointI32, RectI32, ResizeHandle, SizeU32, clamp_rect, clamp_rect_preserving_size,
    normalize_rect, resize_by_handle,
};
pub use history::{HistoryEntry, HistoryItem, HistoryOriginalState, HistoryPreview, HistoryStore};
pub use image_buf::{CompressedFormat, CompressedPinImage, RgbaBuffer, live_buffer_bytes};
pub use memory::{MemorySnapshot, MemoryTracker, ProcessMemory, sample_process_memory, sample_rss_bytes};
