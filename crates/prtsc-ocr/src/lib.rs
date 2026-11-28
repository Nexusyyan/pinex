pub mod protocol;
pub mod qr;
pub mod supervisor;
pub mod worker;

#[cfg(target_os = "macos")]
pub mod macos_vision;

#[cfg(target_os = "windows")]
pub mod windows_ocr;

use thiserror::Error;

pub use protocol::{
    MAX_FRAME_BYTES, OcrRequest, OcrResponse, OcrTextBlock, QrDetection, WorkerReply,
};
pub use supervisor::OcrSupervisor;
pub use worker::{
    DEFAULT_IDLE_TTL_SECS, WorkerExitReason, parse_ocr_worker_idle_ttl, run_ocr_worker,
    run_ocr_worker_io,
};

/// Errors emitted by the isolated OCR and QR recognition crate.
#[derive(Debug, Error)]
pub enum OcrError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("protocol framing error: {0}")]
    Framing(String),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("payload exceeds maximum frame size ({actual} > {max} bytes)")]
    PayloadTooLarge { actual: usize, max: usize },
    #[error("OCR backend error: {0}")]
    Backend(String),
    #[error("OCR worker exited before replying")]
    WorkerExited,
}

/// Platform-native OCR and QR recognition session reused within a single ephemeral worker.
pub struct OcrEngineSession {
    #[cfg(target_os = "macos")]
    inner: macos_vision::MacosVisionEngine,
    #[cfg(target_os = "windows")]
    inner: windows_ocr::WindowsOcrEngine,
}

impl OcrEngineSession {
    /// Creates a new platform OCR engine session without eagerly loading heavy models.
    pub fn new() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            inner: macos_vision::MacosVisionEngine::new(),
            #[cfg(target_os = "windows")]
            inner: windows_ocr::WindowsOcrEngine::new(),
        }
    }

    /// Runs OCR and optional QR detection for a single request.
    pub fn recognize(&mut self, request: &OcrRequest) -> Result<OcrResponse, OcrError> {
        #[cfg(target_os = "macos")]
        {
            self.inner.recognize(request)
        }
        #[cfg(target_os = "windows")]
        {
            self.inner.recognize(request)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let started = std::time::Instant::now();
            let qr_codes = if request.detect_qr {
                qr::decode_qr_from_png(&request.png_bytes)?
            } else {
                Vec::new()
            };
            Ok(OcrResponse {
                blocks: Vec::new(),
                qr_codes,
                elapsed_ms: started.elapsed().as_millis() as u64,
            })
        }
    }
}

impl Default for OcrEngineSession {
    fn default() -> Self {
        Self::new()
    }
}

/// Convenience one-shot helper for direct in-process OCR (primarily used in tests).
/// Production desktop hosts should use `OcrSupervisor` to maintain 0 MB idle OCR RAM.
pub fn recognize_png(request: &OcrRequest) -> Result<OcrResponse, OcrError> {
    let mut session = OcrEngineSession::new();
    session.recognize(request)
}
