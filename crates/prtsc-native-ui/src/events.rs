//! Event and command bridge between zero-WebView native windows and `src-tauri`.

use std::sync::Arc;

use prtsc_core::geometry::{PointI32, RectI32};
use prtsc_core::image_buf::RgbaBuffer;
use serde::{Deserialize, Serialize};

use crate::pin_manager::{PinId, PinSummary};

/// Final user commitment action chosen in the capture overlay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureCommitAction {
    Copy,
    Pin,
    Save,
    Ocr,
    ScrollCapture,
    Record,
    CopyHexColor(String),
}

/// Actions dispatched from a pinned window's native OS context menu.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PinContextAction {
    Copy,
    Save,
    ToggleAnnotate,
    Ocr,
    SetOpacity(f32),
    ToggleClickThrough,
    RotateCw,
    FlipHorizontal,
    FlipVertical,
    ToggleCollapse,
    Close,
    CloseAll,
}

/// Events emitted from native UI controllers/windows back to `src-tauri`.
#[derive(Debug)]
pub enum NativeUiEvent {
    CaptureCommitted {
        action: CaptureCommitAction,
        region: RectI32,
        image: RgbaBuffer,
    },
    CaptureHexColorCopied {
        hex: String,
        point: PointI32,
    },
    CaptureCancelled,
    PinCreated(PinSummary),
    PinUpdated(PinSummary),
    PinClosed {
        pin_id: PinId,
    },
    PinActionRequested {
        pin_id: PinId,
        action: PinContextAction,
    },
    OcrRequested {
        region: RectI32,
        image: RgbaBuffer,
    },
    ScrollCaptureRequested {
        region: RectI32,
    },
    RecordRequested {
        region: RectI32,
    },
}

/// Commands issued by `src-tauri` to control native overlay and pin windows.
#[derive(Debug)]
pub enum NativeUiCommand {
    OpenOverlay {
        show_loupe: bool,
        window_snap: bool,
        element_snap: bool,
    },
    CancelOverlay,
    CreatePin {
        bounds: RectI32,
        image: RgbaBuffer,
        opacity: f32,
    },
    ClosePin {
        pin_id: PinId,
    },
    CloseAllPins,
    ToggleAllPinsClickThrough,
    CompressIdlePins {
        idle_after_secs: u64,
    },
    ReleaseAllIdleCaches,
}

/// Thread-safe callback sink used by `src-tauri` to observe native UI events.
pub type NativeUiCallback = Arc<dyn Fn(NativeUiEvent) + Send + Sync>;
