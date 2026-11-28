use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

use crate::OcrError;

/// Maximum permitted length for a single framed JSON header or PNG payload (64 MiB).
pub const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

/// OCR and QR recognition request sent to the isolated worker over stdio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrRequest {
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub png_bytes: Vec<u8>,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default = "default_detect_qr")]
    pub detect_qr: bool,
}

fn default_detect_qr() -> bool {
    true
}

impl OcrRequest {
    /// Creates a new OCR request with default language preferences (`zh-Hans`, `zh-Hant`, `en-US`).
    pub fn new(width: u32, height: u32, png_bytes: Vec<u8>) -> Self {
        Self {
            width,
            height,
            png_bytes,
            languages: vec![
                "zh-Hans".to_string(),
                "zh-Hant".to_string(),
                "en-US".to_string(),
            ],
            detect_qr: true,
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
    languages: &'a [String],
    detect_qr: bool,
}

#[derive(Debug, Deserialize)]
struct OwnedRequestHeader {
    width: u32,
    height: u32,
    #[serde(default)]
    languages: Vec<String>,
    #[serde(default = "default_detect_qr")]
    detect_qr: bool,
}

/// Writes an `OcrRequest` as `[u32 BE json_len][json_header][u32 BE png_len][raw_png_bytes]`.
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
        languages: &req.languages,
        detect_qr: req.detect_qr,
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
        languages: header.languages,
        detect_qr: header.detect_qr,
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
            languages: vec!["en-US".to_string(), "zh-Hans".to_string()],
            detect_qr: true,
        };
        let req2 = OcrRequest {
            width: 320,
            height: 240,
            png_bytes: vec![9, 8, 7],
            languages: vec!["en-US".to_string()],
            detect_qr: false,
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
}
