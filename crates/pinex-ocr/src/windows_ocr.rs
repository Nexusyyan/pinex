#![cfg(target_os = "windows")]

use std::time::Instant;

use image::imageops::FilterType;
use image::{Rgba, RgbaImage};
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::HSTRING;

use crate::protocol::{OcrRequest, OcrResponse, OcrTextBlock};
use crate::{OcrError, compute_clamped_ocr_dimensions, format_ocr_words_cjk_aware};

/// Metadata describing WinRT preprocessing transforms so detected boxes map back accurately.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WinrtPrepTransform {
    pub orig_w: u32,
    pub orig_h: u32,
    pub scaled_w: u32,
    pub scaled_h: u32,
    pub pad: u32,
}

/// Prepares an `RgbaImage` for Windows WinRT `OcrEngine`:
/// - Upscales small UI/terminal text crops (2x CatmullRom) so tiny glyphs enter WinRT's accurate range.
/// - Clamps oversized captures to `max_dim` (`OcrEngine::MaxImageDimension`).
/// - Adds a quiet border matching corner background pixels so WinRT never drops edge glyphs.
pub(crate) fn prepare_winrt_rgba(
    src: &RgbaImage,
    max_dim: u32,
) -> (RgbaImage, WinrtPrepTransform) {
    let (orig_w, orig_h) = src.dimensions();
    if orig_w == 0 || orig_h == 0 {
        return (
            src.clone(),
            WinrtPrepTransform {
                orig_w,
                orig_h,
                scaled_w: orig_w,
                scaled_h: orig_h,
                pad: 0,
            },
        );
    }

    let safe_max = max_dim.max(256);
    let pad: u32 = if orig_w < 320 || orig_h < 180 { 20 } else { 12 };
    let usable_max = safe_max.saturating_sub(pad * 2).max(64);

    // Upscale tiny text snippets by 2x (clamped to usable_max) so WinRT does not drop small fonts.
    let needs_upscale = (orig_h < 140 || orig_w.min(orig_h) < 100)
        && orig_w.saturating_mul(2) <= usable_max
        && orig_h.saturating_mul(2) <= usable_max;

    let resized = if needs_upscale {
        image::imageops::resize(src, orig_w * 2, orig_h * 2, FilterType::CatmullRom)
    } else if let Some((next_w, next_h)) =
        compute_clamped_ocr_dimensions(orig_w, orig_h, usable_max)
    {
        image::imageops::resize(src, next_w, next_h, FilterType::Triangle)
    } else {
        src.clone()
    };

    let (scaled_w, scaled_h) = resized.dimensions();
    let bg = sample_border_bg_pixel(&resized);
    let mut padded = RgbaImage::from_pixel(scaled_w + pad * 2, scaled_h + pad * 2, bg);
    image::imageops::overlay(&mut padded, &resized, i64::from(pad), i64::from(pad));

    (
        padded,
        WinrtPrepTransform {
            orig_w,
            orig_h,
            scaled_w,
            scaled_h,
            pad,
        },
    )
}

fn sample_border_bg_pixel(img: &RgbaImage) -> Rgba<u8> {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Rgba([255, 255, 255, 255]);
    }
    let corners = [
        *img.get_pixel(0, 0),
        *img.get_pixel(w - 1, 0),
        *img.get_pixel(0, h - 1),
        *img.get_pixel(w - 1, h - 1),
    ];
    let mut r = 0u32;
    let mut g = 0u32;
    let mut b = 0u32;
    for px in corners {
        r += u32::from(px[0]);
        g += u32::from(px[1]);
        b += u32::from(px[2]);
    }
    Rgba([(r / 4) as u8, (g / 4) as u8, (b / 4) as u8, 255])
}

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
        let started = Instant::now();
        let rgba = request.decode_rgba()?;
        let (blocks, qr_codes) = std::thread::scope(|scope| {
            let qr_handle = if request.detect_qr {
                Some(scope.spawn(|| crate::qr::decode_qr_from_rgba(&rgba)))
            } else {
                None
            };
            let ocr_res = self.recognize_rgba(&rgba, &request.languages);
            let qr = qr_handle
                .and_then(|h| h.join().ok())
                .unwrap_or_default();
            ocr_res.map(|b| (b, qr))
        })?;

        Ok(OcrResponse {
            blocks,
            qr_codes,
            elapsed_ms: started.elapsed().as_millis() as u64,
            engine_used: "winrt".to_string(),
        })
    }

    /// Runs WinRT OCR directly on an already-decoded `RgbaImage` with small-text upscaling and padding.
    pub fn recognize_rgba(
        &mut self,
        rgba: &RgbaImage,
        languages: &[String],
    ) -> Result<Vec<OcrTextBlock>, OcrError> {
        if rgba.width() == 0 || rgba.height() == 0 {
            return Err(OcrError::Backend("image has zero dimensions".to_string()));
        }

        let engine = self.get_or_create_engine(languages)?;
        let max_dim = OcrEngine::MaxImageDimension().unwrap_or(2600);
        let (prepared, prep) = prepare_winrt_rgba(rgba, max_dim);
        let (width, height) = prepared.dimensions();

        // Convert RGBA8 to BGRA8 required by WinRT SoftwareBitmap.
        let src_raw = prepared.as_raw();
        let mut bgra = vec![0u8; src_raw.len()];
        for (dst, px) in bgra
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(src_raw.as_chunks::<4>().0.iter())
        {
            dst[0] = px[2];
            dst[1] = px[1];
            dst[2] = px[0];
            dst[3] = px[3];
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

        let pad_f = prep.pad as f32;
        let sw_f = prep.scaled_w.max(1) as f32;
        let sh_f = prep.scaled_h.max(1) as f32;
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
                let x = ((min_x - pad_f) / sw_f).clamp(0.0, 1.0);
                let y = ((min_y - pad_f) / sh_f).clamp(0.0, 1.0);
                let x2 = ((max_x - pad_f) / sw_f).clamp(x, 1.0);
                let y2 = ((max_y - pad_f) / sh_f).clamp(y, 1.0);
                [x, y, (x2 - x).clamp(0.0, 1.0 - x), (y2 - y).clamp(0.0, 1.0 - y)]
            } else {
                [0.0, 0.0, 1.0, 1.0]
            };

            blocks.push(OcrTextBlock {
                text,
                norm_bbox,
                confidence: 1.0,
            });
        }

        Ok(blocks)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_winrt_rgba_upscales_small_crops_and_pads_cleanly() {
        let small = RgbaImage::from_pixel(180, 44, Rgba([248, 248, 248, 255]));
        let (out, tf) = prepare_winrt_rgba(&small, 2600);
        assert_eq!(tf.scaled_w, 360);
        assert_eq!(tf.scaled_h, 88);
        assert_eq!(tf.pad, 20);
        assert_eq!(out.width(), 400);
        assert_eq!(out.height(), 128);
    }

    #[test]
    fn prepare_winrt_rgba_clamps_4k_within_max_dim() {
        let large = RgbaImage::from_pixel(3840, 2160, Rgba([24, 24, 28, 255]));
        let (out, tf) = prepare_winrt_rgba(&large, 2600);
        assert!(out.width() <= 2600);
        assert!(out.height() <= 2600);
        assert_eq!(out.width(), tf.scaled_w + tf.pad * 2);
    }
}
