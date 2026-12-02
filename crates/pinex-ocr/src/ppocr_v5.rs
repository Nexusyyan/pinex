//! Local PP-OCRv5 Mobile ONNX inference engine (via `ort` dynamic runtime loading).
//!
//! Runs strictly inside Pinex's ephemeral `--worker ocr` subprocess so zero ONNX Runtime DLLs
//! or neural weights ever remain resident in the long-lived tray host. When the worker hits its
//! idle TTL (default 15s) it exits and returns 100% of inference RAM to the OS.
//!
//! Models & runtime are 100% permissive open source:
//! - PP-OCRv5 Mobile ONNX (`PaddlePaddle/PaddleOCR` / `RapidAI/RapidOCR`, Apache-2.0)
//! - Microsoft ONNX Runtime (`ort` + `onnxruntime.dll`, MIT)

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

/// Relative subdirectory under `data_dir` storing the on-demand PP-OCRv5 Mobile ONNX pack.
pub const PPOCR_V5_REL_DIR: &str = "models/ocr/ppocr-v5";

/// ONNX Runtime C API dynamic library filename on Windows.
pub const ORT_DLL_NAME: &str = "onnxruntime.dll";

/// Companion shared provider DLL shipped alongside `onnxruntime.dll`.
pub const ORT_PROVIDERS_DLL_NAME: &str = "onnxruntime_providers_shared.dll";

/// PP-OCRv5 mobile text detector ONNX filename.
pub const PPOCR_V5_DET_FILENAME: &str = "ch_PP-OCRv5_det_mobile.onnx";

/// PP-OCRv5 mobile multilingual (CJK + English + symbols) text recognizer ONNX filename.
pub const PPOCR_V5_REC_FILENAME: &str = "ch_PP-OCRv5_rec_mobile.onnx";

/// Optional external character dictionary filename (fallback if metadata is absent).
pub const PPOCR_V5_DICT_FILENAME: &str = "ppocrv5_dict.txt";

/// Verified SHA-256 of RapidOCR v3.10.0 `ch_PP-OCRv5_det_mobile.onnx` (4,819,576 bytes).
pub const PPOCR_V5_DET_SHA256: &str =
    "4d97c44a20d30a81aad087d6a396b08f786c4635742afc391f6621f5c6ae78ae";

/// Verified SHA-256 of RapidOCR v3.10.0 `ch_PP-OCRv5_rec_mobile.onnx` (16,631,306 bytes).
pub const PPOCR_V5_REC_SHA256: &str =
    "5825fc7ebf84ae7a412be049820b4d86d77620f204a041697b0494669b1742c5";

/// Resolves the canonical PP-OCRv5 model directory under `data_dir`.
#[must_use]
pub fn ppocr_v5_model_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("models").join("ocr").join("ppocr-v5")
}

/// Returns `true` if all required PP-OCRv5 runtime and model files exist in `model_dir`.
#[must_use]
pub fn is_ppocr_v5_installed(model_dir: &Path) -> bool {
    let det_ok = model_dir.join(PPOCR_V5_DET_FILENAME).is_file();
    let rec_ok = model_dir.join(PPOCR_V5_REC_FILENAME).is_file();
    #[cfg(target_os = "windows")]
    let rt_ok = model_dir.join(ORT_DLL_NAME).is_file();
    #[cfg(not(target_os = "windows"))]
    let rt_ok = true;
    det_ok && rec_ok && rt_ok
}

/// Returns total installed bytes for the PP-OCRv5 pack inside `model_dir`.
#[must_use]
pub fn ppocr_v5_installed_bytes(model_dir: &Path) -> u64 {
    [
        ORT_DLL_NAME,
        ORT_PROVIDERS_DLL_NAME,
        PPOCR_V5_DET_FILENAME,
        PPOCR_V5_REC_FILENAME,
        PPOCR_V5_DICT_FILENAME,
    ]
    .iter()
    .filter_map(|name| std::fs::metadata(model_dir.join(name)).ok().map(|m| m.len()))
    .sum()
}

/// Axis-aligned detected text region in original image pixel coordinates `[x0, y0, x1, y1]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextBoxPx {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl TextBoxPx {
    #[must_use]
    pub fn width(self) -> u32 {
        self.x1.saturating_sub(self.x0)
    }

    #[must_use]
    pub fn height(self) -> u32 {
        self.y1.saturating_sub(self.y0)
    }
}

/// Builds the exact PP-OCRv5 CTC vocabulary table matching RapidOCR's `CTCLabelDecode`:
/// index `0` = blank, `1..=N` = character lines, `N+1` = trailing space `" "`.
#[must_use]
pub fn build_ctc_vocab(raw_lines: &str) -> Vec<String> {
    let mut vocab = Vec::with_capacity(18_400);
    vocab.push(String::new()); // index 0 = CTC blank
    for line in raw_lines.split('\n') {
        let clean = line.trim_end_matches('\r');
        if !clean.is_empty() {
            vocab.push(clean.to_string());
        }
    }
    vocab.push(" ".to_string()); // trailing space token matching RapidOCR
    vocab
}

/// Greedy CTC decoder collapsing repeated adjacent indices and skipping blank index `0`.
///
/// Returns `(decoded_text, mean_confidence)`.
#[must_use]
pub fn decode_ctc_sequence(
    logits_flat: &[f32],
    timesteps: usize,
    num_classes: usize,
    vocab: &[String],
) -> (String, f32) {
    if timesteps == 0 || num_classes == 0 || logits_flat.len() < timesteps * num_classes {
        return (String::new(), 0.0);
    }
    let mut text = String::new();
    let mut prev_idx: usize = 0;
    let mut score_sum: f32 = 0.0;
    let mut count: usize = 0;

    for t in 0..timesteps {
        let row = &logits_flat[t * num_classes..(t + 1) * num_classes];
        let mut best_idx = 0usize;
        let mut best_val = f32::NEG_INFINITY;
        for (c, &val) in row.iter().enumerate() {
            if val > best_val {
                best_val = val;
                best_idx = c;
            }
        }
        if best_idx != 0
            && best_idx != prev_idx
            && let Some(ch) = vocab.get(best_idx)
        {
            text.push_str(ch);
            score_sum += best_val.clamp(0.0, 1.0);
            count += 1;
        }
        prev_idx = best_idx;
    }

    let mean_conf = if count > 0 {
        score_sum / (count as f32)
    } else {
        0.0
    };
    (text.trim().to_string(), mean_conf)
}

/// Extracts, filters, unclips, and maps DBNet probability map components back to image pixels.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn extract_dbnet_boxes(
    prob_map: &[f32],
    map_w: usize,
    map_h: usize,
    orig_w: u32,
    orig_h: u32,
    thresh: f32,
    box_thresh: f32,
    unclip_ratio: f32,
) -> Vec<TextBoxPx> {
    if map_w == 0 || map_h == 0 || orig_w == 0 || orig_h == 0 || prob_map.len() < map_w * map_h {
        return Vec::new();
    }

    // 1. Threshold + 3x3 dilation (matching RapidOCR `use_dilation: true`).
    let mut binary = vec![0u8; map_w * map_h];
    for i in 0..map_w * map_h {
        if prob_map[i] > thresh {
            binary[i] = 1;
        }
    }
    let mut dilated = binary.clone();
    for y in 0..map_h {
        let y0 = y.saturating_sub(1);
        let y1 = (y + 1).min(map_h - 1);
        for x in 0..map_w {
            if binary[y * map_w + x] == 0 {
                continue;
            }
            let x0 = x.saturating_sub(1);
            let x1 = (x + 1).min(map_w - 1);
            for ny in y0..=y1 {
                let row = ny * map_w;
                for nx in x0..=x1 {
                    dilated[row + nx] = 1;
                }
            }
        }
    }

    // 2. 8-connected component BFS with fast mean-probability scoring and DBNet unclip expansion.
    let mut visited = vec![0u8; map_w * map_h];
    let mut queue = VecDeque::with_capacity(256);
    let mut boxes = Vec::new();
    let scale_x = f32::from(orig_w as u16).max(orig_w as f32) / (map_w as f32);
    let scale_y = f32::from(orig_h as u16).max(orig_h as f32) / (map_h as f32);

    for sy in 0..map_h {
        for sx in 0..map_w {
            let start = sy * map_w + sx;
            if dilated[start] == 0 || visited[start] != 0 {
                continue;
            }
            visited[start] = 1;
            queue.clear();
            queue.push_back((sx, sy));

            let mut min_x = sx;
            let mut max_x = sx;
            let mut min_y = sy;
            let mut max_y = sy;
            let mut pixel_count = 0usize;
            let mut score_sum = 0.0f32;

            while let Some((cx, cy)) = queue.pop_front() {
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);
                pixel_count += 1;
                score_sum += prob_map[cy * map_w + cx];

                let ny0 = cy.saturating_sub(1);
                let ny1 = (cy + 1).min(map_h - 1);
                let nx0 = cx.saturating_sub(1);
                let nx1 = (cx + 1).min(map_w - 1);
                for ny in ny0..=ny1 {
                    let row = ny * map_w;
                    for nx in nx0..=nx1 {
                        let idx = row + nx;
                        if dilated[idx] != 0 && visited[idx] == 0 {
                            visited[idx] = 1;
                            queue.push_back((nx, ny));
                        }
                    }
                }
            }

            let bw = (max_x - min_x + 1) as f32;
            let bh = (max_y - min_y + 1) as f32;
            if bw.min(bh) < 3.0 || pixel_count < 6 {
                continue;
            }

            // Compute fast bounding-box mean score over the probability map (matches RapidOCR score_mode="fast").
            let mut bbox_sum = 0.0f32;
            for y in min_y..=max_y {
                let row = y * map_w;
                for x in min_x..=max_x {
                    bbox_sum += prob_map[row + x];
                }
            }
            let mean_score = (bbox_sum / (bw * bh)).max(score_sum / (pixel_count as f32));
            if mean_score < box_thresh {
                continue;
            }

            // DBNet polygon unclip distance: `area * unclip_ratio / perimeter`.
            let area = bw * bh;
            let perimeter = 2.0 * (bw + bh);
            let expand = (area * unclip_ratio / perimeter).max(1.0);
            // Slightly tighter vertical unclip prevents adjacent dense lines from bleeding together.
            let expand_x = expand * 0.92;
            let expand_y = expand * 0.68;

            let ux0 = ((min_x as f32 - expand_x).max(0.0) * scale_x).floor() as u32;
            let uy0 = ((min_y as f32 - expand_y).max(0.0) * scale_y).floor() as u32;
            let ux1 = (((max_x as f32 + 1.0 + expand_x) * scale_x).ceil() as u32).min(orig_w);
            let uy1 = (((max_y as f32 + 1.0 + expand_y) * scale_y).ceil() as u32).min(orig_h);

            if ux1 > ux0.saturating_add(4) && uy1 > uy0.saturating_add(4) {
                boxes.push(TextBoxPx {
                    x0: ux0,
                    y0: uy0,
                    x1: ux1,
                    y1: uy1,
                });
            }
            if boxes.len() >= 1000 {
                break;
            }
        }
        if boxes.len() >= 1000 {
            break;
        }
    }

    sort_boxes_reading_order(&mut boxes);
    boxes
}

/// Sorts detected text boxes into natural top-to-bottom, left-to-right reading order.
pub fn sort_boxes_reading_order(boxes: &mut [TextBoxPx]) {
    boxes.sort_by_key(|b| (b.y0, b.x0));
    // Stabilize same-line left-to-right ordering when boxes share substantial vertical overlap.
    let n = boxes.len();
    for i in 0..n {
        for j in (i + 1)..n {
            let a = boxes[i];
            let b = boxes[j];
            let cy_a = (a.y0 + a.y1) as i64;
            let cy_b = (b.y0 + b.y1) as i64;
            let min_h = (a.height().min(b.height())).max(1) as i64;
            if (cy_b - cy_a).abs() <= min_h {
                if b.x0 < a.x0 {
                    boxes.swap(i, j);
                }
            } else if b.y0 > a.y1 {
                break;
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod runtime {
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    use image::imageops::FilterType;
    use image::{Rgba, RgbaImage};
    use ort::environment::Environment;
    use ort::session::Session;
    use ort::session::builder::GraphOptimizationLevel;
    use ort::value::Tensor;

    use super::{
        ORT_DLL_NAME, PPOCR_V5_DET_FILENAME, PPOCR_V5_DICT_FILENAME, PPOCR_V5_REC_FILENAME,
        TextBoxPx, build_ctc_vocab, decode_ctc_sequence, extract_dbnet_boxes,
        is_ppocr_v5_installed,
    };
    use crate::OcrError;
    use crate::protocol::OcrTextBlock;

    const DET_MAX_SIDE: u32 = 1536;
    const DET_THRESH: f32 = 0.30;
    const DET_BOX_THRESH: f32 = 0.50;
    const DET_UNCLIP_RATIO: f32 = 1.60;
    const REC_IMG_HEIGHT: u32 = 48;
    const REC_MAX_WIDTH: u32 = 2048;
    const REC_BATCH_SIZE: usize = 6;
    const REC_MIN_CONFIDENCE: f32 = 0.50;

    static ORT_ENV: OnceLock<Result<Environment, String>> = OnceLock::new();

    fn get_or_init_ort_env(dll_path: &Path) -> Result<&'static Environment, OcrError> {
        let res = ORT_ENV.get_or_init(|| {
            ort::init_from(dll_path)
                .map_err(|err| format!("failed to load ONNX Runtime '{}': {err}", dll_path.display()))?
                .with_name("pinex-ppocr-v5")
                .build()
                .map_err(|err| format!("failed to build ONNX Runtime environment: {err}"))
        });
        match res {
            Ok(env) => Ok(env),
            Err(msg) => Err(OcrError::Backend(msg.clone())),
        }
    }

    /// Cached PP-OCRv5 ONNX detection + recognition sessions living strictly inside `--worker ocr`.
    pub struct PpOcrV5Engine {
        loaded_dir: Option<PathBuf>,
        det_session: Option<Session>,
        rec_session: Option<Session>,
        vocab: Vec<String>,
    }

    impl PpOcrV5Engine {
        pub fn new() -> Self {
            Self {
                loaded_dir: None,
                det_session: None,
                rec_session: None,
                vocab: Vec::new(),
            }
        }

        pub fn recognize_rgba(
            &mut self,
            rgba: &RgbaImage,
            model_dir: &Path,
        ) -> Result<Vec<OcrTextBlock>, OcrError> {
            let (orig_w, orig_h) = rgba.dimensions();
            if orig_w == 0 || orig_h == 0 {
                return Err(OcrError::Backend("image has zero dimensions".to_string()));
            }
            self.ensure_loaded(model_dir)?;

            // Pad tiny crops lightly so single-line/tight screenshots stay well inside DBNet's receptive field.
            let pad = if orig_w < 96 || orig_h < 96 { 16u32 } else { 0u32 };
            let work_img = if pad > 0 {
                let bg = *rgba.get_pixel(0, 0);
                let mut canvas = RgbaImage::from_pixel(orig_w + pad * 2, orig_h + pad * 2, bg);
                image::imageops::overlay(&mut canvas, rgba, i64::from(pad), i64::from(pad));
                canvas
            } else {
                rgba.clone()
            };

            let mut boxes = self.run_detection(&work_img)?;

            // Fallback for ultra-tight single-line crops where DBNet finds no contour.
            if boxes.is_empty() && orig_h <= 160 && orig_w >= orig_h {
                boxes.push(TextBoxPx {
                    x0: pad,
                    y0: pad,
                    x1: pad + orig_w,
                    y1: pad + orig_h,
                });
            }

            if boxes.is_empty() {
                return Ok(Vec::new());
            }

            let recognized = self.run_recognition(&work_img, &boxes)?;
            let w_f = orig_w as f32;
            let h_f = orig_h as f32;

            let mut blocks = Vec::with_capacity(recognized.len());
            for (bbox, text, conf) in recognized {
                if text.is_empty() || conf < REC_MIN_CONFIDENCE {
                    continue;
                }
                let ux0 = bbox.x0.saturating_sub(pad).min(orig_w);
                let uy0 = bbox.y0.saturating_sub(pad).min(orig_h);
                let ux1 = bbox.x1.saturating_sub(pad).min(orig_w);
                let uy1 = bbox.y1.saturating_sub(pad).min(orig_h);
                let x = (ux0 as f32 / w_f).clamp(0.0, 1.0);
                let y = (uy0 as f32 / h_f).clamp(0.0, 1.0);
                let bw = ((ux1.saturating_sub(ux0)) as f32 / w_f).clamp(0.0, 1.0 - x);
                let bh = ((uy1.saturating_sub(uy0)) as f32 / h_f).clamp(0.0, 1.0 - y);
                blocks.push(OcrTextBlock {
                    text,
                    norm_bbox: [x, y, bw, bh],
                    confidence: conf,
                });
            }

            Ok(blocks)
        }

        fn ensure_loaded(&mut self, model_dir: &Path) -> Result<(), OcrError> {
            if self.loaded_dir.as_deref() == Some(model_dir)
                && self.det_session.is_some()
                && self.rec_session.is_some()
                && !self.vocab.is_empty()
            {
                return Ok(());
            }
            if !is_ppocr_v5_installed(model_dir) {
                return Err(OcrError::Backend(format!(
                    "PP-OCRv5 model pack not installed at '{}'",
                    model_dir.display()
                )));
            }

            let dll_path = model_dir.join(ORT_DLL_NAME);
            let env = get_or_init_ort_env(&dll_path)?;

            let threads = std::thread::available_parallelism()
                .map(|n| n.get().clamp(2, 6))
                .unwrap_or(4);

            let det_path = model_dir.join(PPOCR_V5_DET_FILENAME);
            let rec_path = model_dir.join(PPOCR_V5_REC_FILENAME);

            let det_session = Session::builder(env)
                .map_err(|e| OcrError::Backend(format!("ort det builder failed: {e}")))?
                .with_optimization_level(GraphOptimizationLevel::Level3)
                .map_err(|e| OcrError::Backend(format!("ort det opt level failed: {e}")))?
                .with_intra_threads(threads)
                .map_err(|e| OcrError::Backend(format!("ort det threads failed: {e}")))?
                .with_inter_threads(1)
                .map_err(|e| OcrError::Backend(format!("ort det inter threads failed: {e}")))?
                .commit_from_file(&det_path)
                .map_err(|e| {
                    OcrError::Backend(format!(
                        "failed to load PP-OCRv5 detector '{}': {e}",
                        det_path.display()
                    ))
                })?;

            let rec_session = Session::builder(env)
                .map_err(|e| OcrError::Backend(format!("ort rec builder failed: {e}")))?
                .with_optimization_level(GraphOptimizationLevel::Level3)
                .map_err(|e| OcrError::Backend(format!("ort rec opt level failed: {e}")))?
                .with_intra_threads(threads)
                .map_err(|e| OcrError::Backend(format!("ort rec threads failed: {e}")))?
                .with_inter_threads(1)
                .map_err(|e| OcrError::Backend(format!("ort rec inter threads failed: {e}")))?
                .commit_from_file(&rec_path)
                .map_err(|e| {
                    OcrError::Backend(format!(
                        "failed to load PP-OCRv5 recognizer '{}': {e}",
                        rec_path.display()
                    ))
                })?;

            let dict_raw = rec_session
                .metadata()
                .ok()
                .and_then(|meta| meta.custom("character"))
                .or_else(|| {
                    std::fs::read_to_string(model_dir.join(PPOCR_V5_DICT_FILENAME)).ok()
                })
                .ok_or_else(|| {
                    OcrError::Backend(
                        "PP-OCRv5 recognizer missing embedded character metadata and dict file"
                            .to_string(),
                    )
                })?;
            let vocab = build_ctc_vocab(&dict_raw);
            if vocab.len() < 100 {
                return Err(OcrError::Backend("PP-OCRv5 dictionary is unexpectedly empty".to_string()));
            }

            self.det_session = Some(det_session);
            self.rec_session = Some(rec_session);
            self.vocab = vocab;
            self.loaded_dir = Some(model_dir.to_path_buf());
            Ok(())
        }

        fn run_detection(&mut self, rgba: &RgbaImage) -> Result<Vec<TextBoxPx>, OcrError> {
            let (orig_w, orig_h) = rgba.dimensions();
            let max_side = orig_w.max(orig_h);
            let ratio = if max_side > DET_MAX_SIDE {
                f32::from(DET_MAX_SIDE as u16) / (max_side as f32)
            } else {
                1.0
            };
            let det_w = (((orig_w as f32 * ratio) / 32.0).round() as u32 * 32).max(32);
            let det_h = (((orig_h as f32 * ratio) / 32.0).round() as u32 * 32).max(32);

            let resized = if det_w == orig_w && det_h == orig_h {
                rgba.clone()
            } else {
                image::imageops::resize(rgba, det_w, det_h, FilterType::Triangle)
            };

            let plane = (det_w as usize) * (det_h as usize);
            let mut input_data = vec![0.0f32; 3 * plane];
            let raw = resized.as_raw();
            for i in 0..plane {
                let off = i * 4;
                // RapidOCR PP-OCRv5 uses BGR channel order normalized with mean=0.5, std=0.5.
                let b = (f32::from(raw[off + 2]) / 255.0 - 0.5) / 0.5;
                let g = (f32::from(raw[off + 1]) / 255.0 - 0.5) / 0.5;
                let r = (f32::from(raw[off]) / 255.0 - 0.5) / 0.5;
                input_data[i] = b;
                input_data[plane + i] = g;
                input_data[2 * plane + i] = r;
            }

            let tensor = Tensor::from_array(([1usize, 3, det_h as usize, det_w as usize], input_data))
                .map_err(|e| OcrError::Backend(format!("det tensor creation failed: {e}")))?;
            let det_session = self
                .det_session
                .as_mut()
                .ok_or_else(|| OcrError::Backend("det session not loaded".to_string()))?;
            let outputs = det_session
                .run(ort::inputs![tensor])
                .map_err(|e| OcrError::Backend(format!("PP-OCRv5 det inference failed: {e}")))?;
            let (shape, data) = outputs[0]
                .try_extract_tensor::<f32>()
                .map_err(|e| OcrError::Backend(format!("PP-OCRv5 det output extract failed: {e}")))?;

            let out_h = shape.get(2).copied().unwrap_or(det_h as i64).max(1) as usize;
            let out_w = shape.get(3).copied().unwrap_or(det_w as i64).max(1) as usize;

            Ok(extract_dbnet_boxes(
                data,
                out_w,
                out_h,
                orig_w,
                orig_h,
                DET_THRESH,
                DET_BOX_THRESH,
                DET_UNCLIP_RATIO,
            ))
        }

        fn run_recognition(
            &mut self,
            rgba: &RgbaImage,
            boxes: &[TextBoxPx],
        ) -> Result<Vec<(TextBoxPx, String, f32)>, OcrError> {
            let mut indexed_crops: Vec<(usize, RgbaImage, f32)> = Vec::with_capacity(boxes.len());
            for (idx, &bbox) in boxes.iter().enumerate() {
                let cw = bbox.width();
                let ch = bbox.height();
                if cw < 2 || ch < 2 {
                    continue;
                }
                let mut crop = image::imageops::crop_imm(rgba, bbox.x0, bbox.y0, cw, ch).to_image();
                // Rotate vertical text strips 90 deg CCW just like RapidOCR.
                if (ch as f32) >= (cw as f32) * 1.5 {
                    crop = image::imageops::rotate270(&crop);
                }
                let aspect = (crop.width() as f32) / (crop.height().max(1) as f32);
                indexed_crops.push((idx, crop, aspect));
            }

            // Sort by aspect ratio before batching to minimize zero-padding waste.
            indexed_crops.sort_by(|a, b| a.2.total_cmp(&b.2));

            let mut results: Vec<Option<(String, f32)>> = vec![None; boxes.len()];
            let rec_session = self
                .rec_session
                .as_mut()
                .ok_or_else(|| OcrError::Backend("rec session not loaded".to_string()))?;

            for chunk in indexed_crops.chunks(REC_BATCH_SIZE) {
                let batch_n = chunk.len();
                let mut max_w = 16u32;
                let mut resized_batch: Vec<RgbaImage> = Vec::with_capacity(batch_n);
                for (_, crop, _) in chunk {
                    let ratio = (crop.width() as f32) / (crop.height().max(1) as f32);
                    let target_w = ((REC_IMG_HEIGHT as f32 * ratio).ceil() as u32)
                        .clamp(8, REC_MAX_WIDTH);
                    max_w = max_w.max(target_w);
                    let resized = image::imageops::resize(
                        crop,
                        target_w,
                        REC_IMG_HEIGHT,
                        FilterType::Triangle,
                    );
                    resized_batch.push(resized);
                }

                let h_u = REC_IMG_HEIGHT as usize;
                let w_u = max_w as usize;
                let plane = h_u * w_u;
                let stride_item = 3 * plane;
                let mut batch_data = vec![0.0f32; batch_n * stride_item];

                for (b_idx, img) in resized_batch.iter().enumerate() {
                    let base = b_idx * stride_item;
                    let rw = img.width() as usize;
                    let raw = img.as_raw();
                    for y in 0..h_u {
                        let dst_row = y * w_u;
                        let src_row = y * rw;
                        for x in 0..rw {
                            let off = (src_row + x) * 4;
                            let b = (f32::from(raw[off + 2]) / 255.0 - 0.5) / 0.5;
                            let g = (f32::from(raw[off + 1]) / 255.0 - 0.5) / 0.5;
                            let r = (f32::from(raw[off]) / 255.0 - 0.5) / 0.5;
                            batch_data[base + dst_row + x] = b;
                            batch_data[base + plane + dst_row + x] = g;
                            batch_data[base + 2 * plane + dst_row + x] = r;
                        }
                    }
                }

                let tensor = Tensor::from_array(([batch_n, 3, h_u, w_u], batch_data))
                    .map_err(|e| OcrError::Backend(format!("rec tensor creation failed: {e}")))?;
                let outputs = rec_session
                    .run(ort::inputs![tensor])
                    .map_err(|e| OcrError::Backend(format!("PP-OCRv5 rec inference failed: {e}")))?;
                let (shape, data) = outputs[0]
                    .try_extract_tensor::<f32>()
                    .map_err(|e| OcrError::Backend(format!("PP-OCRv5 rec output extract failed: {e}")))?;

                let timesteps = shape.get(1).copied().unwrap_or(0).max(0) as usize;
                let num_classes = shape.get(2).copied().unwrap_or(0).max(0) as usize;
                let item_len = timesteps.saturating_mul(num_classes);

                for (b_idx, (orig_idx, _, _)) in chunk.iter().enumerate() {
                    let start = b_idx * item_len;
                    let end = start + item_len;
                    if end <= data.len() {
                        let decoded =
                            decode_ctc_sequence(&data[start..end], timesteps, num_classes, &self.vocab);
                        results[*orig_idx] = Some(decoded);
                    }
                }
            }

            let mut ordered = Vec::with_capacity(boxes.len());
            for (bbox, res) in boxes.iter().copied().zip(results) {
                if let Some((text, conf)) = res {
                    ordered.push((bbox, text, conf));
                }
            }
            let _ = Rgba([0, 0, 0, 255]);
            Ok(ordered)
        }
    }

    impl Default for PpOcrV5Engine {
        fn default() -> Self {
            Self::new()
        }
    }
}

#[cfg(target_os = "windows")]
pub use runtime::PpOcrV5Engine;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_ctc_vocab_and_decode_collapses_blanks_and_duplicates() {
        let vocab = build_ctc_vocab("H\ne\nl\no\n\u{4f60}\n\u{597d}\n");
        // [0]=blank, [1]=H, [2]=e, [3]=l, [4]=o, [5]=ni, [6]=hao, [7]=" "
        assert_eq!(vocab.len(), 8);
        assert_eq!(vocab[0], "");
        assert_eq!(vocab[1], "H");
        assert_eq!(vocab[7], " ");

        // Sequence of argmax indices: [1, 1, 2, 3, 0, 3, 4, 7, 5, 6] -> "Hello \u{4f60}\u{597d}"
        let classes = vocab.len();
        let seq = [1usize, 1, 2, 3, 0, 3, 4, 7, 5, 6];
        let mut logits = vec![0.0f32; seq.len() * classes];
        for (t, &idx) in seq.iter().enumerate() {
            logits[t * classes + idx] = 0.95;
        }
        let (text, conf) = decode_ctc_sequence(&logits, seq.len(), classes, &vocab);
        assert_eq!(text, "Hello \u{4f60}\u{597d}");
        assert!(conf > 0.9);
    }

    #[test]
    fn extract_dbnet_boxes_finds_two_sorted_text_lines() {
        let map_w = 128usize;
        let map_h = 96usize;
        let mut prob = vec![0.0f32; map_w * map_h];
        // Line 2 (bottom)
        for y in 60..70 {
            for x in 10..90 {
                prob[y * map_w + x] = 0.92;
            }
        }
        // Line 1 (top, two segments)
        for y in 16..26 {
            for x in 55..110 {
                prob[y * map_w + x] = 0.90;
            }
            for x in 12..40 {
                prob[y * map_w + x] = 0.88;
            }
        }

        let boxes = extract_dbnet_boxes(&prob, map_w, map_h, 256, 192, 0.3, 0.5, 1.5);
        assert_eq!(boxes.len(), 3);
        // Top-left segment first, then top-right, then bottom line.
        assert!(boxes[0].y0 < boxes[2].y0);
        assert!(boxes[0].x0 < boxes[1].x0);
        assert!(boxes[1].y0 < boxes[2].y0);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn real_ppocr_v5_and_winrt_smoke_when_env_provided() {
        let Ok(model_dir) = std::env::var("PINEX_TEST_PPOCR_DIR") else {
            return;
        };
        let Ok(img_path) = std::env::var("PINEX_TEST_IMAGE") else {
            return;
        };
        let bytes = std::fs::read(&img_path).expect("read test image");
        let dyn_img = image::load_from_memory(&bytes).expect("decode test image");
        let rgba = dyn_img.to_rgba8();
        let (w, h) = rgba.dimensions();

        let mut session = crate::OcrEngineSession::new();
        let req_winrt = crate::OcrRequest::from_rgba(
            w,
            h,
            rgba.as_raw().clone(),
            vec!["zh-Hans".to_string(), "en-US".to_string()],
            false,
            crate::OcrEngineMode::Native,
            None,
        );
        let winrt_cold = session.recognize(&req_winrt).expect("winrt cold");
        let winrt_warm = session.recognize(&req_winrt).expect("winrt warm");

        let req_pp = crate::OcrRequest::from_rgba(
            w,
            h,
            rgba.as_raw().clone(),
            vec!["zh-Hans".to_string(), "en-US".to_string()],
            false,
            crate::OcrEngineMode::PpOcrV5,
            Some(model_dir),
        );
        let pp_cold = session.recognize(&req_pp).expect("ppocr cold");
        let pp_warm = session.recognize(&req_pp).expect("ppocr warm");

        println!(
            "=== WINRT ({} cold={}ms warm={}ms, {} blocks) ===\n{}",
            winrt_warm.engine_used,
            winrt_cold.elapsed_ms,
            winrt_warm.elapsed_ms,
            winrt_warm.blocks.len(),
            winrt_warm.full_text()
        );
        println!(
            "=== PP-OCRv5 ({} cold={}ms warm={}ms, {} blocks) ===\n{}",
            pp_warm.engine_used,
            pp_cold.elapsed_ms,
            pp_warm.elapsed_ms,
            pp_warm.blocks.len(),
            pp_warm.full_text()
        );
        assert_eq!(pp_warm.engine_used, "ppocr-v5");
        assert!(!pp_warm.blocks.is_empty());
    }
}
