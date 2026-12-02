use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

use crate::OcrError;

/// Maximum permitted length for a single framed JSON header or PNG payload (64 MiB).
pub const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

/// Pixel payload encoding carried in [`OcrRequest::png_bytes`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OcrImageFormat {
    /// Compressed PNG bytes (default for backwards compatibility).
    #[default]
    Png,
    /// Raw tightly-packed RGBA8 bytes (`width * height * 4`) avoiding PNG encode/decode latency.
    RawRgba,
}

/// Recognition engine selection requested by the host.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OcrEngineMode {
    /// Uses PP-OCRv5 ONNX automatically when installed in `model_dir`, otherwise OS native OCR.
    #[default]
    Auto,
    /// Forces OS built-in OCR (WinRT on Windows, Apple Vision on macOS).
    Native,
    /// Prefers local PP-OCRv5 ONNX (falling back cleanly to OS native if models are missing).
    #[serde(rename = "ppocr_v5", alias = "pp_ocr_v5")]
    PpOcrV5,
}

/// OCR and QR recognition request sent to the isolated worker over stdio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrRequest {
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub png_bytes: Vec<u8>,
    #[serde(default)]
    pub image_format: OcrImageFormat,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default = "default_detect_qr")]
    pub detect_qr: bool,
    #[serde(default)]
    pub engine: OcrEngineMode,
    #[serde(default)]
    pub model_dir: Option<String>,
}

fn default_detect_qr() -> bool {
    true
}

impl OcrRequest {
    /// Creates a new PNG-encoded OCR request with default language preferences.
    pub fn new(width: u32, height: u32, png_bytes: Vec<u8>) -> Self {
        Self {
            width,
            height,
            png_bytes,
            image_format: OcrImageFormat::Png,
            languages: vec![
                "zh-Hans".to_string(),
                "zh-Hant".to_string(),
                "en-US".to_string(),
            ],
            detect_qr: true,
            engine: OcrEngineMode::Auto,
            model_dir: None,
        }
    }

    /// Creates a zero-compression raw RGBA8 OCR request eliminating host PNG encode latency.
    pub fn from_rgba(
        width: u32,
        height: u32,
        rgba_bytes: Vec<u8>,
        languages: Vec<String>,
        detect_qr: bool,
        engine: OcrEngineMode,
        model_dir: Option<String>,
    ) -> Self {
        Self {
            width,
            height,
            png_bytes: rgba_bytes,
            image_format: OcrImageFormat::RawRgba,
            languages,
            detect_qr,
            engine,
            model_dir,
        }
    }

    /// Decodes the request image payload into an `RgbaImage` once (zero-copy when `RawRgba`).
    pub fn decode_rgba(&self) -> Result<image::RgbaImage, OcrError> {
        if self.png_bytes.is_empty() {
            return Err(OcrError::Backend("empty image payload".to_string()));
        }
        match self.image_format {
            OcrImageFormat::RawRgba => {
                let expected = (self.width as usize)
                    .checked_mul(self.height as usize)
                    .and_then(|n| n.checked_mul(4))
                    .ok_or_else(|| OcrError::Backend("image dimensions overflow".to_string()))?;
                if self.width == 0 || self.height == 0 || self.png_bytes.len() != expected {
                    return Err(OcrError::Backend(format!(
                        "invalid raw RGBA payload length: got {}, expected {} for {}x{}",
                        self.png_bytes.len(),
                        expected,
                        self.width,
                        self.height
                    )));
                }
                image::RgbaImage::from_raw(self.width, self.height, self.png_bytes.clone())
                    .ok_or_else(|| OcrError::Backend("failed to construct RgbaImage".to_string()))
            }
            OcrImageFormat::Png => {
                let dyn_img = image::load_from_memory(&self.png_bytes)
                    .map_err(|err| OcrError::Backend(format!("failed to decode PNG: {err}")))?;
                Ok(dyn_img.to_rgba8())
            }
        }
    }
}

/// Recognized line or block of text with normalized top-left bounding box `[x, y, w, h]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrTextBlock {
    pub text: String,
    pub norm_bbox: [f32; 4],
    pub confidence: f32,
}

/// Decoded QR code payload with normalized top-left bounding box `[x, y, w, h]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QrDetection {
    pub payload: String,
    pub norm_bbox: [f32; 4],
}

/// Recognition result returned by the OCR worker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrResponse {
    pub blocks: Vec<OcrTextBlock>,
    pub qr_codes: Vec<QrDetection>,
    pub elapsed_ms: u64,
    #[serde(default)]
    pub engine_used: String,
}

impl OcrResponse {
    /// Joins all recognized text blocks in reading order separated by newlines.
    pub fn full_text(&self) -> String {
        self.blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Wire reply envelope allowing the worker to report recoverable recognition errors cleanly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum WorkerReply {
    Ok(OcrResponse),
    Err { message: String },
}

#[derive(Debug, Serialize)]
struct RequestHeader<'a> {
    width: u32,
    height: u32,
    image_format: OcrImageFormat,
    languages: &'a [String],
    detect_qr: bool,
    engine: OcrEngineMode,
    model_dir: Option<&'a str>,
}

#[derive(Debug, Deserialize)]
struct OwnedRequestHeader {
    width: u32,
    height: u32,
    #[serde(default)]
    image_format: OcrImageFormat,
    #[serde(default)]
    languages: Vec<String>,
    #[serde(default = "default_detect_qr")]
    detect_qr: bool,
    #[serde(default)]
    engine: OcrEngineMode,
    #[serde(default)]
    model_dir: Option<String>,
}

/// Writes an `OcrRequest` as `[u32 BE json_len][json_header][u32 BE payload_len][payload_bytes]`.
pub fn write_request<W: Write>(writer: &mut W, req: &OcrRequest) -> Result<(), OcrError> {
    if req.png_bytes.len() > MAX_FRAME_BYTES {
        return Err(OcrError::PayloadTooLarge {
            actual: req.png_bytes.len(),
            max: MAX_FRAME_BYTES,
        });
    }

    let header = RequestHeader {
        width: req.width,
        height: req.height,
        image_format: req.image_format,
        languages: &req.languages,
        detect_qr: req.detect_qr,
        engine: req.engine,
        model_dir: req.model_dir.as_deref(),
    };
    let header_bytes = serde_json::to_vec(&header)?;
    if header_bytes.len() > MAX_FRAME_BYTES {
        return Err(OcrError::PayloadTooLarge {
            actual: header_bytes.len(),
            max: MAX_FRAME_BYTES,
        });
    }

    let header_len = u32::try_from(header_bytes.len()).map_err(|_| OcrError::PayloadTooLarge {
        actual: header_bytes.len(),
        max: MAX_FRAME_BYTES,
    })?;
    let payload_len =
        u32::try_from(req.png_bytes.len()).map_err(|_| OcrError::PayloadTooLarge {
            actual: req.png_bytes.len(),
            max: MAX_FRAME_BYTES,
        })?;

    writer.write_all(&header_len.to_be_bytes())?;
    writer.write_all(&header_bytes)?;
    writer.write_all(&payload_len.to_be_bytes())?;
    writer.write_all(&req.png_bytes)?;
    writer.flush()?;
    Ok(())
}

/// Reads an `OcrRequest` frame. Returns `Ok(None)` on clean EOF before the header length prefix.
pub fn read_request<R: Read>(reader: &mut R) -> Result<Option<OcrRequest>, OcrError> {
    let mut len_buf = [0u8; 4];
    let first_read = read_exact_or_eof(reader, &mut len_buf)?;
    if !first_read {
        return Ok(None);
    }

    let header_len = u32::from_be_bytes(len_buf) as usize;
    if header_len == 0 || header_len > MAX_FRAME_BYTES {
        return Err(OcrError::Framing(format!(
            "invalid request header length: {header_len}"
        )));
    }

    let mut header_bytes = vec![0u8; header_len];
    reader.read_exact(&mut header_bytes)?;
    let header: OwnedRequestHeader = serde_json::from_slice(&header_bytes)?;

    let mut payload_len_buf = [0u8; 4];
    reader.read_exact(&mut payload_len_buf)?;
    let payload_len = u32::from_be_bytes(payload_len_buf) as usize;
    if payload_len > MAX_FRAME_BYTES {
        return Err(OcrError::PayloadTooLarge {
            actual: payload_len,
            max: MAX_FRAME_BYTES,
        });
    }

    let mut png_bytes = vec![0u8; payload_len];
    reader.read_exact(&mut png_bytes)?;

    Ok(Some(OcrRequest {
        width: header.width,
        height: header.height,
        png_bytes,
        image_format: header.image_format,
        languages: header.languages,
        detect_qr: header.detect_qr,
        engine: header.engine,
        model_dir: header.model_dir,
    }))
}

/// Writes a length-prefixed JSON `OcrResponse` frame: `[u32 BE json_len][json_bytes]`.
pub fn write_response<W: Write>(writer: &mut W, resp: &OcrResponse) -> Result<(), OcrError> {
    write_json_frame(writer, resp)
}

/// Reads a length-prefixed JSON `OcrResponse` frame.
pub fn read_response<R: Read>(reader: &mut R) -> Result<OcrResponse, OcrError> {
    read_json_frame(reader)
}

/// Writes a length-prefixed JSON `WorkerReply` frame.
pub fn write_worker_reply<W: Write>(writer: &mut W, reply: &WorkerReply) -> Result<(), OcrError> {
    write_json_frame(writer, reply)
}

/// Reads a length-prefixed JSON `WorkerReply` frame.
pub fn read_worker_reply<R: Read>(reader: &mut R) -> Result<WorkerReply, OcrError> {
    read_json_frame(reader)
}

fn write_json_frame<W: Write, T: Serialize>(writer: &mut W, value: &T) -> Result<(), OcrError> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(OcrError::PayloadTooLarge {
            actual: bytes.len(),
            max: MAX_FRAME_BYTES,
        });
    }
    let len = u32::try_from(bytes.len()).map_err(|_| OcrError::PayloadTooLarge {
        actual: bytes.len(),
        max: MAX_FRAME_BYTES,
    })?;
    writer.write_all(&len.to_be_bytes())?;
    writer.write_all(&bytes)?;
    writer.flush()?;
    Ok(())
}

fn read_json_frame<R: Read, T: for<'de> Deserialize<'de>>(reader: &mut R) -> Result<T, OcrError> {
    let mut len_buf = [0u8; 4];
    if !read_exact_or_eof(reader, &mut len_buf)? {
        return Err(OcrError::WorkerExited);
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(OcrError::Framing(format!(
            "invalid response frame length: {len}"
        )));
    }
    let mut bytes = vec![0u8; len];
    reader.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// Reads exactly `buf.len()` bytes, returning `Ok(false)` ONLY if EOF occurs on byte 0.
fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<bool, OcrError> {
    let mut offset = 0;
    while offset < buf.len() {
        match reader.read(&mut buf[offset..]) {
            Ok(0) => {
                if offset == 0 {
                    return Ok(false);
                }
                return Err(OcrError::Framing(
                    "unexpected EOF in the middle of frame header".to_string(),
                ));
            }
            Ok(n) => offset += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(OcrError::Io(err)),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn request_framing_roundtrip_and_eof() {
        let req1 = OcrRequest {
            width: 640,
            height: 480,
            png_bytes: vec![137, 80, 78, 71, 13, 10, 26, 10, 1, 2, 3, 4],
            image_format: OcrImageFormat::Png,
            languages: vec!["en-US".to_string(), "zh-Hans".to_string()],
            detect_qr: true,
            engine: OcrEngineMode::Auto,
            model_dir: Some("/tmp/models".to_string()),
        };
        let req2 = OcrRequest {
            width: 320,
            height: 240,
            png_bytes: vec![9, 8, 7],
            image_format: OcrImageFormat::RawRgba,
            languages: vec!["en-US".to_string()],
            detect_qr: false,
            engine: OcrEngineMode::PpOcrV5,
            model_dir: None,
        };

        let mut wire = Vec::new();
        write_request(&mut wire, &req1).expect("write req1");
        write_request(&mut wire, &req2).expect("write req2");

        let mut cursor = Cursor::new(wire);
        assert_eq!(read_request(&mut cursor).expect("read req1"), Some(req1));
        assert_eq!(read_request(&mut cursor).expect("read req2"), Some(req2));
        assert_eq!(read_request(&mut cursor).expect("read eof"), None);
    }

    #[test]
    fn response_and_worker_reply_roundtrip() {
        let resp = OcrResponse {
            blocks: vec![OcrTextBlock {
                text: "Hello World".to_string(),
                norm_bbox: [0.1, 0.2, 0.5, 0.08],
                confidence: 0.98,
            }],
            qr_codes: vec![QrDetection {
                payload: "https://example.com".to_string(),
                norm_bbox: [0.6, 0.6, 0.3, 0.3],
            }],
            elapsed_ms: 42,
            engine_used: "ppocr-v5".to_string(),
        };

        let mut wire = Vec::new();
        write_response(&mut wire, &resp).expect("write response");
        let mut cursor = Cursor::new(wire);
        let decoded = read_response(&mut cursor).expect("read response");
        assert_eq!(decoded, resp);
        assert_eq!(decoded.full_text(), "Hello World");

        let mut reply_wire = Vec::new();
        let reply = WorkerReply::Err {
            message: "decode failed".to_string(),
        };
        write_worker_reply(&mut reply_wire, &reply).expect("write reply");
        let mut reply_cursor = Cursor::new(reply_wire);
        assert_eq!(read_worker_reply(&mut reply_cursor).expect("read reply"), reply);
    }

    #[test]
    fn truncated_header_returns_framing_error() {
        let mut cursor = Cursor::new(vec![0u8, 0u8]);
        let err = read_request(&mut cursor).expect_err("truncated prefix must fail");
        assert!(matches!(err, OcrError::Framing(_)));
    }

    #[test]
    fn ocr_engine_mode_wire_contract_matches_ppocr_v5() {
        assert_eq!(
            serde_json::to_string(&OcrEngineMode::PpOcrV5).expect("serialize"),
            "\"ppocr_v5\""
        );
        let parsed: OcrEngineMode = serde_json::from_str("\"ppocr_v5\"").expect("deserialize");
        assert_eq!(parsed, OcrEngineMode::PpOcrV5);
    }
}
