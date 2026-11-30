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

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x303F
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFF00..=0xFFEF
    )
}

fn is_no_space_before(ch: char) -> bool {
    matches!(
        ch,
        '.' | ','
            | ':'
            | ';'
            | '!'
            | '?'
            | ')'
            | ']'
            | '}'
            | '%'
            | '\u{3001}'
            | '\u{3002}'
            | '\u{ff0c}'
            | '\u{ff01}'
            | '\u{ff1f}'
            | '\u{ff1a}'
            | '\u{ff1b}'
            | '\u{ff09}'
            | '\u{3011}'
            | '\u{300b}'
            | '\u{300d}'
            | '\u{300f}'
    )
}

fn is_no_space_after(ch: char) -> bool {
    matches!(
        ch,
        '(' | '['
            | '{'
            | '\u{ff08}'
            | '\u{3010}'
            | '\u{300a}'
            | '\u{300c}'
            | '\u{300e}'
    )
}

/// Joins WinRT OCR word tokens into natural line text without inserting spaces between adjacent
/// CJK characters (fixing Windows `OcrLine::Text()`'s spaced CJK output) while keeping clean
/// spacing between Latin/numeric tokens.
#[must_use]
pub fn format_ocr_words_cjk_aware(words: &[&str]) -> String {
    let mut out = String::new();
    for raw in words {
        let token = raw.trim();
        if token.is_empty() {
            continue;
        }
        if let (Some(prev), Some(next)) = (out.chars().last(), token.chars().next()) {
            let suppress_space = (is_cjk_char(prev) && is_cjk_char(next))
                || is_no_space_before(next)
                || is_no_space_after(prev);
            if !suppress_space {
                out.push(' ');
            }
        }
        out.push_str(token);
    }
    out
}

/// Computes downscaled `(width, height)` preserving aspect ratio when either dimension exceeds
/// `max_dim` (e.g. `OcrEngine::MaxImageDimension()` on 4K/ultrawide captures).
#[must_use]
pub fn compute_clamped_ocr_dimensions(w: u32, h: u32, max_dim: u32) -> Option<(u32, u32)> {
    if w == 0 || h == 0 || max_dim < 64 || (w <= max_dim && h <= max_dim) {
        return None;
    }
    let scale = (f64::from(max_dim) / f64::from(w.max(h))).min(1.0);
    let next_w = ((f64::from(w) * scale).floor() as u32).clamp(1, max_dim);
    let next_h = ((f64::from(h) * scale).floor() as u32).clamp(1, max_dim);
    Some((next_w, next_h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_ocr_words_cjk_aware_removes_spurious_cjk_spaces_and_keeps_latin_spacing() {
        assert_eq!(
            format_ocr_words_cjk_aware(&["\u{6587}", "\u{5b57}", "\u{8bc6}", "\u{522b}"]),
            "\u{6587}\u{5b57}\u{8bc6}\u{522b}"
        );
        assert_eq!(
            format_ocr_words_cjk_aware(&[
                "\u{4f7f}",
                "\u{7528}",
                "Pinex",
                "\u{622a}",
                "\u{56fe}",
                "\u{ff0c}",
                "\u{5f88}",
                "\u{5feb}",
                "\u{ff01}",
            ]),
            "\u{4f7f}\u{7528} Pinex \u{622a}\u{56fe}\u{ff0c}\u{5f88}\u{5feb}\u{ff01}"
        );
        assert_eq!(
            format_ocr_words_cjk_aware(&["Hello", "World", "2026", "!"]),
            "Hello World 2026!"
        );
        assert_eq!(
            format_ocr_words_cjk_aware(&["(", "\u{6d4b}", "\u{8bd5}", ")"]),
            "(\u{6d4b}\u{8bd5})"
        );
    }

    #[test]
    fn compute_clamped_ocr_dimensions_preserves_aspect_ratio() {
        assert_eq!(compute_clamped_ocr_dimensions(1920, 1080, 2600), None);
        assert_eq!(
            compute_clamped_ocr_dimensions(5120, 2560, 2560),
            Some((2560, 1280))
        );
        assert_eq!(
            compute_clamped_ocr_dimensions(1000, 4000, 2000),
            Some((500, 2000))
        );
    }
}
