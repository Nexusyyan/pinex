//! Event and command bridge between zero-WebView native windows and `src-tauri`.

use std::sync::Arc;

use pinex_canvas::doc::AnnotationDoc;
use pinex_core::geometry::{PointI32, RectI32};
use pinex_core::image_buf::RgbaBuffer;
use serde::{Deserialize, Serialize};

use crate::pin_manager::{PinId, PinSummary};

/// Final user commitment action chosen in the capture overlay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureCommitAction {
    Copy,
    Pin,
    Save,
    SaveAs,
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
    SaveAs,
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
    PinBoundsChanged {
        pin_id: PinId,
        bounds: RectI32,
        scale: f32,
    },
    PinClosed {
        pin_id: PinId,
    },
    PinActionRequested {
        pin_id: PinId,
        action: PinContextAction,
    },
    PinAnnotationCommitted {
        pin_id: PinId,
        action: CaptureCommitAction,
        doc: AnnotationDoc,
        selection: RectI32,
        style_scale: f32,
    },
    PinAnnotationCancelled {
        pin_id: PinId,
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

/// Interactive user action triggered from the live Scroll Capture HUD.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScrollHudAction {
    ToggleAuto,
    FinishCopy,
    FinishPin,
    FinishSave,
    Cancel,
}

/// Live telemetry rendered by the native Scroll Capture HUD.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScrollHudSnapshot {
    pub stitched_width: u32,
    pub stitched_height: u32,
    pub frames_stitched: u32,
    pub auto_scroll: bool,
    pub waiting_for_cursor: bool,
    pub at_bottom: bool,
    pub ax_trusted: bool,
}

/// Interactive user action triggered from the native floating OCR Result panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrPanelAction {
    /// Copies the current (possibly user-edited) text from the OCR result panel to clipboard.
    CopyText(String),
    /// Closes the OCR result panel and frees its native resources.
    Close,
}

/// Current display state of the native floating OCR Result panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrPanelStatus {
    Loading,
    Ready {
        text: String,
        line_count: usize,
        qr_count: usize,
        elapsed_ms: u64,
        copied: bool,
        engine_label: String,
    },
    Empty {
        elapsed_ms: u64,
        engine_label: String,
    },
    Error(String),
}

/// Visual tone rendered by the transient native feedback toast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedbackToastKind {
    Success,
    ColorSwatch([u8; 3]),
    Error,
}

/// Payload displayed by the native zero-WebView transient feedback toast after Copy/Save/Color actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedbackToastPayload {
    pub title: String,
    pub detail: Option<String>,
    pub kind: FeedbackToastKind,
    pub anchor_region: RectI32,
}

/// Interactive user action triggered from the live Screen Recording HUD.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordHudAction {
    Stop,
    Cancel,
}

/// Live telemetry rendered by the native Screen Recording HUD.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecordHudSnapshot {
    pub elapsed_secs: u64,
    pub format_label: String,
    pub fps: u32,
    pub width: u32,
    pub height: u32,
    pub finalizing: bool,
}

/// Thread-safe callback sink used by `src-tauri` to handle OCR panel actions.
pub type OcrPanelCallback = Arc<dyn Fn(OcrPanelAction) + Send + Sync>;

/// Thread-safe callback sink used by `src-tauri` to observe live Scroll Capture HUD actions.
pub type ScrollHudCallback = Arc<dyn Fn(ScrollHudAction) + Send + Sync>;

/// Thread-safe callback sink used by `src-tauri` to observe live Screen Recording HUD actions.
pub type RecordHudCallback = Arc<dyn Fn(RecordHudAction) + Send + Sync>;

/// Thread-safe callback sink used by `src-tauri` to observe native UI events.
pub type NativeUiCallback = Arc<dyn Fn(NativeUiEvent) + Send + Sync>;
