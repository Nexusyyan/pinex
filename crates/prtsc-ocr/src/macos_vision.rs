#![cfg(target_os = "macos")]

use std::time::Instant;

use objc2::AnyThread;
use objc2::rc::autoreleasepool;
use objc2_core_foundation::CGRect;
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString};
use objc2_vision::{
    VNBarcodeSymbologyQR, VNDetectBarcodesRequest, VNImageRequestHandler, VNRecognizeTextRequest,
    VNRequest, VNRequestTextRecognitionLevel,
};

use crate::OcrError;
use crate::protocol::{OcrRequest, OcrResponse, OcrTextBlock, QrDetection};

/// macOS Apple Vision OCR and QR backend.
///
/// Wraps every Vision invocation inside `objc2::rc::autoreleasepool` so intermediate
/// CoreGraphics, CoreML, and Vision Objective-C allocations are drained promptly.
pub struct MacosVisionEngine;

impl MacosVisionEngine {
    pub fn new() -> Self {
        Self
    }

    pub fn recognize(&mut self, request: &OcrRequest) -> Result<OcrResponse, OcrError> {
        if request.png_bytes.is_empty() {
            return Err(OcrError::Backend("empty image payload".to_string()));
        }

        let started = Instant::now();

        let (mut blocks, mut qr_codes) = autoreleasepool(|_| -> Result<_, OcrError> {
            let ns_data = NSData::with_bytes(&request.png_bytes);
            let options = NSDictionary::new();
            let handler = VNImageRequestHandler::initWithData_options(
                VNImageRequestHandler::alloc(),
                &ns_data,
                &options,
            );

            let text_req = VNRecognizeTextRequest::new();
            text_req.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
            text_req.setUsesLanguageCorrection(true);

            let langs: Vec<String> = if request.languages.is_empty() {
                vec![
                    "zh-Hans".to_string(),
                    "zh-Hant".to_string(),
                    "en-US".to_string(),
                ]
            } else {
                request.languages.clone()
            };
            let ns_langs: Vec<_> = langs.iter().map(|s| NSString::from_str(s)).collect();
            let lang_array = NSArray::from_retained_slice(&ns_langs);
            text_req.setRecognitionLanguages(&lang_array);

            let barcode_req = if request.detect_qr {
                let req = unsafe { VNDetectBarcodesRequest::new() };
                if let Some(qr_sym) = unsafe { VNBarcodeSymbologyQR } {
                    let syms = NSArray::from_slice(&[qr_sym]);
                    unsafe {
                        req.setSymbologies(&syms);
                    }
                }
                Some(req)
            } else {
                None
            };

            let requests = if let Some(ref b_req) = barcode_req {
                let text_base: &VNRequest = text_req.as_ref();
                let barcode_base: &VNRequest = b_req.as_ref();
                NSArray::from_slice(&[text_base, barcode_base])
            } else {
                let text_base: &VNRequest = text_req.as_ref();
                NSArray::from_slice(&[text_base])
            };

            handler
                .performRequests_error(&requests)
                .map_err(|err| OcrError::Backend(format!("Vision request failed: {err}")))?;

            let mut blocks = Vec::new();
            if let Some(observations) = text_req.results() {
                for idx in 0..observations.count() {
                    let obs = observations.objectAtIndex(idx);
                    let candidates = obs.topCandidates(1);
                    if let Some(best) = candidates.firstObject() {
                        let text = best.string().to_string();
                        if !text.is_empty() {
                            let confidence = best.confidence();
                            let bbox = unsafe { obs.boundingBox() };
                            blocks.push(OcrTextBlock {
                                text,
                                norm_bbox: vision_rect_to_top_left(bbox),
                                confidence,
                            });
                        }
                    }
                }
            }

            let mut qr_codes = Vec::new();
            if let Some(ref b_req) = barcode_req
                && let Some(observations) = unsafe { b_req.results() }
            {
                for idx in 0..observations.count() {
                    let obs = observations.objectAtIndex(idx);
                    if let Some(payload) = unsafe { obs.payloadStringValue() } {
                        let payload_str = payload.to_string();
                        if !payload_str.is_empty() {
                            let bbox = unsafe { obs.boundingBox() };
                            qr_codes.push(QrDetection {
                                payload: payload_str,
                                norm_bbox: vision_rect_to_top_left(bbox),
                            });
                        }
                    }
                }
            }

            Ok((blocks, qr_codes))
        })?;

        // Sort text lines in natural top-to-bottom, left-to-right reading order.
        blocks.sort_by(|a, b| {
            let dy = (a.norm_bbox[1] - b.norm_bbox[1]).abs();
            if dy > 0.015 {
                a.norm_bbox[1].total_cmp(&b.norm_bbox[1])
            } else {
                a.norm_bbox[0].total_cmp(&b.norm_bbox[0])
            }
        });

        // Fall back to pure-Rust rqrr if Vision did not decode a small synthetic QR code.
        if request.detect_qr && qr_codes.is_empty()
            && let Ok(fallback) = crate::qr::decode_qr_from_png(&request.png_bytes)
        {
            qr_codes = fallback;
        }

        Ok(OcrResponse {
            blocks,
            qr_codes,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }
}

impl Default for MacosVisionEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// Converts a Vision bottom-left normalized `CGRect` into top-left `[x, y, width, height]`.
fn vision_rect_to_top_left(rect: CGRect) -> [f32; 4] {
    let x = (rect.origin.x as f32).clamp(0.0, 1.0);
    let w = (rect.size.width as f32).clamp(0.0, 1.0 - x);
    let h = (rect.size.height as f32).clamp(0.0, 1.0);
    let y = (1.0 - (rect.origin.y as f32 + h)).clamp(0.0, 1.0);
    [x, y, w, h]
}
