#![cfg(target_os = "windows")]

use std::time::Instant;

use image::imageops::FilterType;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::HSTRING;

use crate::protocol::{OcrRequest, OcrResponse, OcrTextBlock};
use crate::{OcrError, compute_clamped_ocr_dimensions, format_ocr_words_cjk_aware};

struct ComMtaGuard {
    initialized: bool,
}

impl ComMtaGuard {
    fn init() -> Self {
        let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        Self { initialized }
    }
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Windows WinRT `Windows.Media.Ocr.OcrEngine` session cached for the worker's TTL.
///
/// The engine is created lazily on the first request, reused across subsequent requests
/// within the ephemeral worker's lifetime, and dropped strictly before `CoUninitialize`.
pub struct WindowsOcrEngine {
    cached_lang: Option<String>,
    engine: Option<OcrEngine>,
    _com: ComMtaGuard,
}

impl WindowsOcrEngine {
    pub fn new() -> Self {
        Self {
            cached_lang: None,
            engine: None,
            _com: ComMtaGuard::init(),
        }
    }

    pub fn recognize(&mut self, request: &OcrRequest) -> Result<OcrResponse, OcrError> {
        if request.png_bytes.is_empty() {
            return Err(OcrError::Backend("empty image payload".to_string()));
        }

        let started = Instant::now();
        let engine = self.get_or_create_engine(&request.languages)?;

        let mut dyn_img = image::load_from_memory(&request.png_bytes)
            .map_err(|err| OcrError::Backend(format!("failed to decode PNG for WinRT OCR: {err}")))?;

        // Respect WinRT OcrEngine::MaxImageDimension() so 4K/ultrawide captures never fail.
        if let Ok(max_dim) = OcrEngine::MaxImageDimension()
            && let Some((next_w, next_h)) =
                compute_clamped_ocr_dimensions(dyn_img.width(), dyn_img.height(), max_dim)
        {
            dyn_img = dyn_img.resize_exact(next_w, next_h, FilterType::Triangle);
        }

        let rgba = dyn_img.to_rgba8();
        let (width, height) = rgba.dimensions();
        if width == 0 || height == 0 {
            return Err(OcrError::Backend("image has zero dimensions".to_string()));
        }

        // Convert RGBA8 to BGRA8 required by WinRT SoftwareBitmap.
        let mut bgra = Vec::with_capacity(rgba.as_raw().len());
        for px in rgba.as_raw().as_chunks::<4>().0 {
            bgra.push(px[2]);
            bgra.push(px[1]);
            bgra.push(px[0]);
            bgra.push(px[3]);
        }

        let writer = DataWriter::new()
            .map_err(|err| OcrError::Backend(format!("DataWriter::new failed: {err}")))?;
        writer
            .WriteBytes(&bgra)
            .map_err(|err| OcrError::Backend(format!("DataWriter::WriteBytes failed: {err}")))?;
        let ibuf = writer
            .DetachBuffer()
            .map_err(|err| OcrError::Backend(format!("DataWriter::DetachBuffer failed: {err}")))?;

        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &ibuf,
            BitmapPixelFormat::Bgra8,
            width as i32,
            height as i32,
        )
        .map_err(|err| OcrError::Backend(format!("SoftwareBitmap creation failed: {err}")))?;

        let ocr_result = engine
            .RecognizeAsync(&bitmap)
            .map_err(|err| OcrError::Backend(format!("OcrEngine::RecognizeAsync failed: {err}")))?
            .join()
            .map_err(|err| OcrError::Backend(format!("OcrEngine recognition failed: {err}")))?;

        let lines = ocr_result
            .Lines()
            .map_err(|err| OcrError::Backend(format!("OcrResult::Lines failed: {err}")))?;

        let w_f = width as f32;
        let h_f = height as f32;
        let mut blocks = Vec::new();

        for line in lines {
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            let mut word_texts: Vec<String> = Vec::new();

            if let Ok(words) = line.Words() {
                for word in words {
                    if let Ok(wtxt) = word.Text() {
                        let s = wtxt.to_string();
                        if !s.trim().is_empty() {
                            word_texts.push(s);
                        }
                    }
                    if let Ok(rect) = word.BoundingRect() {
                        min_x = min_x.min(rect.X);
                        min_y = min_y.min(rect.Y);
                        max_x = max_x.max(rect.X + rect.Width);
                        max_y = max_y.max(rect.Y + rect.Height);
                    }
                }
            }

            let text = if !word_texts.is_empty() {
                let refs: Vec<&str> = word_texts.iter().map(String::as_str).collect();
                format_ocr_words_cjk_aware(&refs)
            } else {
                line.Text()
                    .map_err(|err| OcrError::Backend(format!("OcrLine::Text failed: {err}")))?
                    .to_string()
            };
            if text.is_empty() {
                continue;
            }

            let norm_bbox = if min_x.is_finite() && min_y.is_finite() {
                let x = (min_x / w_f).clamp(0.0, 1.0);
                let y = (min_y / h_f).clamp(0.0, 1.0);
                let bw = ((max_x - min_x) / w_f).clamp(0.0, 1.0 - x);
                let bh = ((max_y - min_y) / h_f).clamp(0.0, 1.0 - y);
                [x, y, bw, bh]
            } else {
                [0.0, 0.0, 1.0, 1.0]
            };

            blocks.push(OcrTextBlock {
                text,
                norm_bbox,
                confidence: 1.0,
            });
        }

        let qr_codes = if request.detect_qr {
            crate::qr::decode_qr_from_png(&request.png_bytes)?
        } else {
            Vec::new()
        };

        Ok(OcrResponse {
            blocks,
            qr_codes,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }

    fn get_or_create_engine(&mut self, languages: &[String]) -> Result<&OcrEngine, OcrError> {
        let requested_key = languages.first().cloned();
        if self.engine.is_some() && self.cached_lang == requested_key {
            return self
                .engine
                .as_ref()
                .ok_or_else(|| OcrError::Backend("missing cached OcrEngine".to_string()));
        }

        let mut created = None;
        for tag in languages {
            if let Ok(lang) = Language::CreateLanguage(&HSTRING::from(tag))
                && let Ok(eng) = OcrEngine::TryCreateFromLanguage(&lang)
            {
                created = Some(eng);
                break;
            }
        }

        // Prefix-match installed OCR language packs (e.g. "zh-Hans" -> "zh-Hans-CN").
        if created.is_none()
            && !languages.is_empty()
            && let Ok(available) = OcrEngine::AvailableRecognizerLanguages()
        {
            'outer: for req_tag in languages {
                let req_lc = req_tag.trim().to_ascii_lowercase();
                if req_lc.is_empty() {
                    continue;
                }
                for lang in &available {
                    if let Ok(avail_tag) = lang.LanguageTag() {
                        let avail_lc = avail_tag.to_string().to_ascii_lowercase();
                        let prefix_match = avail_lc == req_lc
                            || avail_lc.starts_with(&format!("{req_lc}-"))
                            || req_lc.starts_with(&format!("{avail_lc}-"));
                        if prefix_match
                            && let Ok(eng) = OcrEngine::TryCreateFromLanguage(&lang)
                        {
                            created = Some(eng);
                            break 'outer;
                        }
                    }
                }
            }
        }

        let engine = match created {
            Some(eng) => eng,
            None => OcrEngine::TryCreateFromUserProfileLanguages().map_err(|err| {
                OcrError::Backend(format!(
                    "Windows OcrEngine unavailable for requested or profile languages: {err}"
                ))
            })?,
        };

        self.cached_lang = requested_key;
        self.engine = Some(engine);
        self.engine
            .as_ref()
            .ok_or_else(|| OcrError::Backend("failed to cache OcrEngine".to_string()))
    }
}

impl Default for WindowsOcrEngine {
    fn default() -> Self {
        Self::new()
    }
}
