use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use pinex_core::RgbaBuffer;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ScrollError;

/// Default maximum in-memory pixel cache before committed strips spill to disk (24 MiB, < 40 MiB cap).
pub const DEFAULT_MAX_RAM_BYTES: usize = 24 * 1024 * 1024;
/// Default maximum stitched output height or width in pixels.
pub const DEFAULT_MAX_OUTPUT_DIMENSION: u32 = 30_000;
/// Maximum columns used for downsampled luminance NCC matching.
const MAX_NCC_SAMPLES: usize = 192;
/// Maximum fraction of frame height/width that may be auto-detected as sticky chrome.
const MAX_STICKY_RATIO: f32 = 0.28;
/// Maximum pixel width of the bounded incremental HUD preview strip (2x Retina for 156pt body).
const PREVIEW_STRIP_MAX_WIDTH: u32 = 312;
/// Maximum buffered rows in the incremental preview strip (~5.1 MiB absolute upper bound).
const PREVIEW_STRIP_MAX_ROWS: u32 = 4096;

/// Scroll capture axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScrollDirection {
    #[default]
    Vertical,
    Horizontal,
}

/// Configuration for `ScrollStitcher`.
#[derive(Debug, Clone)]
pub struct StitchConfig {
    pub direction: ScrollDirection,
    pub max_output_dimension: u32,
    pub max_ram_bytes: usize,
    pub min_match_ncc: f32,
    pub duplicate_mad_threshold: f32,
    pub sticky_row_mad_threshold: f32,
    pub max_consecutive_duplicates: u32,
    pub seam_blend_px: u32,
    pub explicit_header_mask_px: Option<u32>,
    pub explicit_footer_mask_px: Option<u32>,
    pub spill_dir: Option<PathBuf>,
}

impl Default for StitchConfig {
    fn default() -> Self {
        Self {
            direction: ScrollDirection::Vertical,
            max_output_dimension: DEFAULT_MAX_OUTPUT_DIMENSION,
            max_ram_bytes: DEFAULT_MAX_RAM_BYTES,
            min_match_ncc: 0.64,
            duplicate_mad_threshold: 2.0,
            sticky_row_mad_threshold: 3.0,
            max_consecutive_duplicates: 3,
            seam_blend_px: 8,
            explicit_header_mask_px: None,
            explicit_footer_mask_px: None,
            spill_dir: None,
        }
    }
}

/// Outcome of submitting one frame to `ScrollStitcher::push_frame`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StitchFrameOutcome {
    /// First frame anchored the stitched canvas.
    Initialized,
    /// Frame overlapped previous content and advanced the stitched length by `delta_px`.
    Appended {
        delta_px: u32,
        overlap_px: u32,
        ncc_score: f32,
    },
    /// Frame was effectively identical to the previous frame (end-of-scroll candidate).
    Duplicate { consecutive_duplicates: u32 },
    /// Frame could not be aligned confidently (e.g., scroll jump exceeded overlap window).
    NoMatch { best_ncc: f32 },
    /// Duplicate threshold reached; caller should automatically stop scrolling.
    AutoStopped { consecutive_duplicates: u32 },
}

/// Live progress and memory telemetry for a scrolling capture session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StitchStats {
    pub frames_submitted: u32,
    pub frames_stitched: u32,
    pub duplicate_frames: u32,
    pub stitched_width: u32,
    pub stitched_height: u32,
    pub header_mask_px: u32,
    pub footer_mask_px: u32,
    pub spilled_strips: usize,
    pub spilled_bytes: u64,
    pub live_ram_bytes: usize,
}

struct SpilledStrip {
    path: PathBuf,
    byte_len: usize,
}

/// Incremental long-screenshot stitcher with sticky header/footer exclusion,
/// downsampled luminance NCC alignment, linear seam blending, and bounded-RAM disk spillover.
///
/// All temporary spilled strip files are deleted automatically on `Drop`.
pub struct ScrollStitcher {
    config: StitchConfig,
    spill_dir: PathBuf,
    spill_dir_created: bool,
    frame_width: u32,
    frame_height: u32,
    header_mask_px: u32,
    footer_mask_px: u32,
    sticky_locked: bool,
    /// Committed upper rows spilled to temporary raw RGBA strip files (vertical mode).
    spilled_strips: Vec<SpilledStrip>,
    spilled_rows: u32,
    spilled_bytes: u64,
    /// In-memory committed rows not yet spilled to disk (vertical mode: `frame_width * rows * 4`).
    in_mem_pixels: Vec<u8>,
    in_mem_rows: u32,
    /// For horizontal mode: committed columns stored in column-major stripes spilled or in RAM.
    /// Internally horizontal frames are transposed into row-major strips so the exact same
    /// NCC + disk spillover pipeline keeps RAM strictly bounded for horizontal scrolls too!
    transposed_horizontal: bool,
    /// Latest full frame (in canonical orientation: scrolling along Y).
    last_frame: Option<CanonicalFrame>,
    /// Footer rows from the most recent frame, appended once at `finish()`.
    trailing_footer: Vec<u8>,
    trailing_footer_rows: u32,
    /// Incremental area-averaged preview strip (vertical mode, completely immune to disk spillover).
    preview_width: u32,
    preview_pixels: Vec<u8>,
    preview_rows: u32,
    preview_accum: Vec<f64>,
    preview_accum_weight: f64,
    preview_body_src_rows: u32,
    frames_submitted: u32,
    frames_stitched: u32,
    duplicate_frames: u32,
    consecutive_duplicates: u32,
}

struct CanonicalFrame {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl ScrollStitcher {
    /// Creates a new scrolling stitcher with the provided configuration.
    pub fn new(config: StitchConfig) -> Self {
        let spill_dir = config.spill_dir.clone().unwrap_or_else(|| {
            std::env::temp_dir().join(format!("pinex-scroll-{}", Uuid::new_v4()))
        });
        let transposed_horizontal = config.direction == ScrollDirection::Horizontal;
        Self {
            config,
            spill_dir,
            spill_dir_created: false,
            frame_width: 0,
            frame_height: 0,
            header_mask_px: 0,
            footer_mask_px: 0,
            sticky_locked: false,
            spilled_strips: Vec::new(),
            spilled_rows: 0,
            spilled_bytes: 0,
            in_mem_pixels: Vec::new(),
            in_mem_rows: 0,
            transposed_horizontal,
            last_frame: None,
            trailing_footer: Vec::new(),
            trailing_footer_rows: 0,
            preview_width: 0,
            preview_pixels: Vec::new(),
            preview_rows: 0,
            preview_accum: Vec::new(),
            preview_accum_weight: 0.0,
            preview_body_src_rows: 0,
            frames_submitted: 0,
            frames_stitched: 0,
            duplicate_frames: 0,
            consecutive_duplicates: 0,
        }
    }

    /// Returns the temporary directory used for disk spillover strips.
    pub fn spill_dir(&self) -> &Path {
        &self.spill_dir
    }

    /// Resets the consecutive-duplicate counter (e.g. when switching from Manual pause into Auto).
    pub fn reset_duplicate_counter(&mut self) {
        self.consecutive_duplicates = 0;
    }

    /// Returns current live RAM usage across in-memory committed strips, preview strip, footer, and last frame.
    pub fn live_ram_bytes(&self) -> usize {
        self.in_mem_pixels.len()
            + self.trailing_footer.len()
            + self.preview_pixels.len()
            + self.last_frame.as_ref().map_or(0, |f| f.pixels.len())
    }

    /// Returns live statistics about the current stitching session.
    pub fn stats(&self) -> StitchStats {
        let canonical_len = self.spilled_rows + self.in_mem_rows + self.trailing_footer_rows;
        let (stitched_width, stitched_height) = if self.transposed_horizontal {
            (canonical_len, self.frame_width)
        } else {
            (self.frame_width, canonical_len)
        };
        StitchStats {
            frames_submitted: self.frames_submitted,
            frames_stitched: self.frames_stitched,
            duplicate_frames: self.duplicate_frames,
            stitched_width,
            stitched_height,
            header_mask_px: self.header_mask_px,
            footer_mask_px: self.footer_mask_px,
            spilled_strips: self.spilled_strips.len(),
            spilled_bytes: self.spilled_bytes,
            live_ram_bytes: self.live_ram_bytes(),
        }
    }

    /// Submits the next sequential cropped `RgbaBuffer` frame to the stitcher.
    pub fn push_frame(&mut self, frame: &RgbaBuffer) -> Result<StitchFrameOutcome, ScrollError> {
        let (fw, fh, raw_pixels) = (frame.width(), frame.height(), frame.pixels());
        if fw == 0 || fh == 0 {
            return Err(ScrollError::InvalidFrame(
                "frame width and height must be non-zero".to_string(),
            ));
        }
        let expected_len = (fw as usize)
            .checked_mul(fh as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| ScrollError::InvalidFrame("frame byte size overflow".to_string()))?;
        if raw_pixels.len() != expected_len {
            return Err(ScrollError::InvalidFrame(format!(
                "pixel buffer length {} does not match {}x{}x4",
                raw_pixels.len(),
                fw,
                fh
            )));
        }

        let canonical = if self.transposed_horizontal {
            transpose_rgba(fw, fh, raw_pixels)
        } else {
            CanonicalFrame {
                width: fw,
                height: fh,
                pixels: raw_pixels.to_vec(),
            }
        };

        self.frames_submitted += 1;

        if self.last_frame.is_none() {
            self.frame_width = canonical.width;
            self.frame_height = canonical.height;
            self.header_mask_px = self.config.explicit_header_mask_px.unwrap_or(0);
            self.footer_mask_px = self.config.explicit_footer_mask_px.unwrap_or(0);
            self.sticky_locked = self.config.explicit_header_mask_px.is_some()
                || self.config.explicit_footer_mask_px.is_some();

            // Commit the entire first frame up to `height - footer_mask_px`.
            let initial_rows = canonical.height.saturating_sub(self.footer_mask_px);
            let row_bytes = (canonical.width as usize) * 4;
            let initial_slice = &canonical.pixels[..(initial_rows as usize) * row_bytes];
            self.in_mem_pixels.extend_from_slice(initial_slice);
            self.in_mem_rows = initial_rows;

            self.init_preview_strip(canonical.width);
            self.append_preview_rows(initial_slice, initial_rows);

            self.update_trailing_footer(&canonical);
            self.last_frame = Some(canonical);
            self.frames_stitched = 1;
            self.maybe_spill_to_disk()?;
            return Ok(StitchFrameOutcome::Initialized);
        }

        if canonical.width != self.frame_width || canonical.height != self.frame_height {
            let (expected_w, expected_h) = if self.transposed_horizontal {
                (self.frame_height, self.frame_width)
            } else {
                (self.frame_width, self.frame_height)
            };
            return Err(ScrollError::DimensionMismatch {
                expected_w,
                expected_h,
                actual_w: fw,
                actual_h: fh,
            });
        }

        let prev = self
            .last_frame
            .as_ref()
            .expect("last_frame initialized above");

        let match_w = effective_match_width(self.frame_width, self.transposed_horizontal);

        // 1. Check full-frame duplicate before sticky detection (ignoring scrollbar gutter).
        if frame_mad(prev, &canonical, 0, self.frame_height, match_w)
            <= self.config.duplicate_mad_threshold
            || unchanged_row_fraction(
                prev,
                &canonical,
                0,
                self.frame_height,
                match_w,
                self.config.sticky_row_mad_threshold,
            ) >= 0.68
        {
            return Ok(self.record_duplicate());
        }

        // 2. Align vertical shift; only detect and lock sticky header/footer masks once a real
        //    scroll transition (`delta_px >= 4`, `score >= min_match_ncc`) is confirmed.
        let (delta_px, ncc_score, body_start, body_end) = if !self.sticky_locked {
            let max_sticky = ((self.frame_height as f32) * MAX_STICKY_RATIO) as u32;
            let cand_header = self.config.explicit_header_mask_px.unwrap_or_else(|| {
                detect_sticky_prefix(
                    prev,
                    &canonical,
                    max_sticky,
                    self.config.sticky_row_mad_threshold,
                    match_w,
                )
            });
            let cand_footer = self.config.explicit_footer_mask_px.unwrap_or_else(|| {
                detect_sticky_suffix(
                    prev,
                    &canonical,
                    max_sticky,
                    self.config.sticky_row_mad_threshold,
                    match_w,
                )
            });

            let try_masked = cand_header + cand_footer + 24 < self.frame_height
                && frame_mad(
                    prev,
                    &canonical,
                    cand_header,
                    self.frame_height - cand_footer,
                    match_w,
                ) > self.config.duplicate_mad_threshold;

            let masked_match = if try_masked {
                find_best_vertical_shift(
                    prev,
                    &canonical,
                    cand_header,
                    self.frame_height - cand_footer,
                    match_w,
                    self.config.min_match_ncc,
                )
            } else {
                None
            };

            let (chosen_header, chosen_footer, matched) = match masked_match {
                Some((0, _)) => return Ok(self.record_duplicate()),
                Some((dy, score)) if dy >= 4 && score >= self.config.min_match_ncc => {
                    (cand_header, cand_footer, Some((dy, score)))
                }
                _ => {
                    // Fallback: attempt full-frame unmasked alignment when tentative sticky
                    // detection over-masked (e.g., uniform white page margins).
                    let unmasked = find_best_vertical_shift(
                        prev,
                        &canonical,
                        0,
                        self.frame_height,
                        match_w,
                        self.config.min_match_ncc,
                    );
                    match unmasked {
                        Some((0, _)) => return Ok(self.record_duplicate()),
                        Some((dy, score)) if dy >= 4 && score >= self.config.min_match_ncc => {
                            (0, 0, Some((dy, score)))
                        }
                        other => {
                            let best_ncc = masked_match
                                .map(|(_, s)| s)
                                .unwrap_or(0.0)
                                .max(other.map(|(_, s)| s).unwrap_or(0.0));
                            // Do NOT lock sticky masks on a non-scroll change (e.g. hover/caret).
                            return Ok(StitchFrameOutcome::NoMatch { best_ncc });
                        }
                    }
                }
            };

            let Some((dy, score)) = matched else {
                return Ok(StitchFrameOutcome::NoMatch { best_ncc: 0.0 });
            };

            self.header_mask_px = chosen_header;
            self.footer_mask_px = chosen_footer;
            self.sticky_locked = true;

            // Trim the first frame's previously committed footer rows so the footer only
            // appears once at the bottom of the final stitched image.
            if self.footer_mask_px > 0 && self.in_mem_rows >= self.footer_mask_px {
                let trim_rows = self.footer_mask_px;
                let row_bytes = (self.frame_width as usize) * 4;
                let keep_rows = self.in_mem_rows - trim_rows;
                self.in_mem_pixels.truncate((keep_rows as usize) * row_bytes);
                self.in_mem_rows = keep_rows;
                copy_trailing_footer(
                    &mut self.trailing_footer,
                    &mut self.trailing_footer_rows,
                    self.footer_mask_px,
                    prev,
                );
                self.trim_preview_tail_src_rows(trim_rows);
            }

            (
                dy,
                score,
                self.header_mask_px,
                self.frame_height.saturating_sub(self.footer_mask_px),
            )
        } else {
            let body_start = self.header_mask_px;
            let body_end = self.frame_height.saturating_sub(self.footer_mask_px);
            if body_end <= body_start + 8 {
                return Err(ScrollError::InvalidFrame(
                    "sticky header/footer masks leave insufficient scrolling body height"
                        .to_string(),
                ));
            }

            // Check body-only duplicate (e.g., cursor blinked inside sticky bar while page hit bottom).
            if frame_mad(prev, &canonical, body_start, body_end, match_w)
                <= self.config.duplicate_mad_threshold
            {
                return Ok(self.record_duplicate());
            }

            let (dy, score) = match find_best_vertical_shift(
                prev,
                &canonical,
                body_start,
                body_end,
                match_w,
                self.config.min_match_ncc,
            ) {
                Some((0, _)) => return Ok(self.record_duplicate()),
                Some((dy, score)) if score >= self.config.min_match_ncc => (dy, score),
                Some((_dy, best_ncc)) => return Ok(StitchFrameOutcome::NoMatch { best_ncc }),
                None => return Ok(StitchFrameOutcome::NoMatch { best_ncc: 0.0 }),
            };

            if dy == 0 {
                return Ok(self.record_duplicate());
            }
            (dy, score, body_start, body_end)
        };

        let body_h = body_end - body_start;
        let overlap_px = body_h.saturating_sub(delta_px);

        let next_total_len =
            self.spilled_rows + self.in_mem_rows + delta_px + self.footer_mask_px;
        if next_total_len > self.config.max_output_dimension {
            return Err(ScrollError::MaxDimensionReached {
                max_dim: self.config.max_output_dimension,
            });
        }

        // 4. Seam-blend the top `blend_px` rows of the overlap boundary with the previous tail.
        let row_bytes = (self.frame_width as usize) * 4;
        let blend_px = self
            .config
            .seam_blend_px
            .min(overlap_px)
            .min(self.in_mem_rows);
        if blend_px > 0 {
            let tail_start_row = self.in_mem_rows - blend_px;
            let curr_overlap_end = body_start + overlap_px;
            let curr_blend_start = curr_overlap_end - blend_px;
            for i in 0..blend_px {
                let alpha = (i as f32 + 1.0) / (blend_px as f32 + 1.0);
                let dst_off = ((tail_start_row + i) as usize) * row_bytes;
                let src_off = ((curr_blend_start + i) as usize) * row_bytes;
                let dst_row = &mut self.in_mem_pixels[dst_off..dst_off + row_bytes];
                let src_row = &canonical.pixels[src_off..src_off + row_bytes];
                blend_rgba_row(dst_row, src_row, alpha);
            }
        }

        // 5. Append only the newly revealed rows `[body_start + overlap_px .. body_end]`.
        let append_start = (body_start + overlap_px) as usize * row_bytes;
        let append_end = (body_end as usize) * row_bytes;
        let new_slice = &canonical.pixels[append_start..append_end];
        self.in_mem_pixels.extend_from_slice(new_slice);
        self.in_mem_rows += delta_px;
        self.append_preview_rows(new_slice, delta_px);

        self.update_trailing_footer(&canonical);
        self.last_frame = Some(canonical);
        self.frames_stitched += 1;
        self.consecutive_duplicates = 0;

        // 6. Spill committed upper strips to disk whenever RAM approaches budget.
        self.maybe_spill_to_disk()?;

        Ok(StitchFrameOutcome::Appended {
            delta_px,
            overlap_px,
            ncc_score,
        })
    }

    /// Builds a crisp, bounded-RAM, full-width area-averaged preview thumbnail for live HUD
    /// feedback (vertical mode) from the incremental preview strip.
    ///
    /// Immune to full-res disk spillover: returns the entire stitched preview while its
    /// scaled height fits inside `max_h`, and auto-scrolls cleanly to the latest bottom-most
    /// `max_h` rows once taller so text stays readable instead of shrinking into a thin bar.
    pub fn build_preview_thumbnail(&self, max_w: u32, max_h: u32) -> Option<RgbaBuffer> {
        if self.frame_width == 0
            || self.preview_width == 0
            || max_w == 0
            || max_h == 0
            || self.transposed_horizontal
        {
            return None;
        }

        let strip_w = self.preview_width;
        let strip_row_bytes = (strip_w as usize) * 4;

        // Append any partial fractional accumulator row plus the downsampled trailing sticky footer
        // into a small transient tail buffer without mutating stitcher state.
        let mut tail_pixels: Vec<u8> = Vec::new();
        let mut tail_rows: u32 = 0;
        if self.preview_accum_weight > 0.05 && self.preview_accum.len() == strip_row_bytes {
            tail_pixels.reserve(strip_row_bytes);
            for &ch in &self.preview_accum {
                tail_pixels.push((ch / self.preview_accum_weight).round().clamp(0.0, 255.0) as u8);
            }
            tail_rows += 1;
        }
        if self.trailing_footer_rows > 0 && !self.trailing_footer.is_empty() {
            let footer_rows = append_box_downsampled_rows(
                &self.trailing_footer,
                self.frame_width,
                self.trailing_footer_rows,
                strip_w,
                &mut tail_pixels,
            );
            tail_rows = tail_rows.saturating_add(footer_rows);
        }

        let total_strip_rows = self.preview_rows.saturating_add(tail_rows);
        if total_strip_rows == 0 {
            return None;
        }

        let out_w = max_w.min(strip_w).max(1);
        if out_w == strip_w {
            // Fast path: direct zero-resampling copy of the bottom-most `max_h` pre-averaged rows.
            let out_h = total_strip_rows.min(max_h);
            let start_row = total_strip_rows - out_h;
            let mut out = Vec::with_capacity((out_h as usize) * strip_row_bytes);
            for row_idx in start_row..total_strip_rows {
                let src_row = if row_idx < self.preview_rows {
                    let off = (row_idx as usize) * strip_row_bytes;
                    &self.preview_pixels[off..off + strip_row_bytes]
                } else {
                    let tail_idx = (row_idx - self.preview_rows) as usize;
                    let off = tail_idx * strip_row_bytes;
                    &tail_pixels[off..off + strip_row_bytes]
                };
                out.extend_from_slice(src_row);
            }
            return RgbaBuffer::from_raw(out_w, out_h, out).ok();
        }

        // General path (`out_w < strip_w`): 2D box-average downscale of the bottom visible window.
        let scale_ratio = f64::from(out_w) / f64::from(strip_w);
        let full_out_h = ((f64::from(total_strip_rows) * scale_ratio).round() as u32).max(1);
        let out_h = full_out_h.min(max_h);
        let src_y_span = (f64::from(out_h) / scale_ratio).min(f64::from(total_strip_rows));
        let src_y_start = (f64::from(total_strip_rows) - src_y_span).max(0.0);
        let inv_scale = f64::from(strip_w) / f64::from(out_w);

        let mut out = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
        let mut horz = vec![0.0_f64; (out_w as usize) * 4];
        for dy in 0..out_h {
            let y0 = src_y_start + f64::from(dy) * inv_scale;
            let y1 = (src_y_start + f64::from(dy + 1) * inv_scale).min(f64::from(total_strip_rows));
            let r0 = (y0.floor() as u32).min(total_strip_rows - 1);
            let r1 = ((y1.ceil() as u32).min(total_strip_rows)).max(r0 + 1);
            let mut acc = vec![0.0_f64; (out_w as usize) * 4];
            let mut w_sum = 0.0_f64;
            for r in r0..r1 {
                let rw = (f64::from(r + 1).min(y1) - f64::from(r).max(y0)).max(0.0);
                if rw <= 0.0 {
                    continue;
                }
                let src_row = if r < self.preview_rows {
                    let off = (r as usize) * strip_row_bytes;
                    &self.preview_pixels[off..off + strip_row_bytes]
                } else {
                    let tail_idx = (r - self.preview_rows) as usize;
                    let off = tail_idx * strip_row_bytes;
                    &tail_pixels[off..off + strip_row_bytes]
                };
                downsample_row_horizontal(src_row, strip_w, out_w, &mut horz);
                for (dst_c, &src_c) in acc.iter_mut().zip(horz.iter()) {
                    *dst_c += src_c * rw;
                }
                w_sum += rw;
            }
            let dst_off = (dy as usize) * (out_w as usize) * 4;
            let norm = if w_sum > 0.0 { w_sum } else { 1.0 };
            for (dst_b, &val) in out[dst_off..dst_off + (out_w as usize) * 4]
                .iter_mut()
                .zip(acc.iter())
            {
                *dst_b = (val / norm).round().clamp(0.0, 255.0) as u8;
            }
        }
        RgbaBuffer::from_raw(out_w, out_h, out).ok()
    }

    /// Streams all spilled strips, remaining in-memory rows, and trailing footer directly
    /// into a lossless PNG file on disk without loading the entire long image into RAM.
    pub fn finish_to_png(&mut self, output_path: &Path) -> Result<StitchStats, ScrollError> {
        let stats = self.stats();
        if stats.stitched_width == 0 || stats.stitched_height == 0 {
            return Err(ScrollError::EmptyCapture);
        }

        if let Some(parent) = output_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        if self.transposed_horizontal {
            // Horizontal stitched images are typically bounded; assemble and write lossless PNG.
            let buf = self.finish_to_buffer()?;
            let file = File::create(output_path)?;
            let writer = BufWriter::new(file);
            let mut encoder = png::Encoder::new(writer, buf.width(), buf.height());
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut png_writer = encoder
                .write_header()
                .map_err(|err| ScrollError::Png(err.to_string()))?;
            png_writer
                .write_image_data(buf.pixels())
                .map_err(|err| ScrollError::Png(err.to_string()))?;
            png_writer
                .finish()
                .map_err(|err| ScrollError::Png(err.to_string()))?;
            return Ok(stats);
        }

        let file = File::create(output_path)?;
        let writer = BufWriter::new(file);
        let mut encoder = png::Encoder::new(writer, stats.stitched_width, stats.stitched_height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);

        let png_writer = encoder
            .write_header()
            .map_err(|err| ScrollError::Png(err.to_string()))?;
        let mut stream = png_writer
            .into_stream_writer_with_size(64 * 1024)
            .map_err(|err| ScrollError::Png(err.to_string()))?;

        // Stream spilled disk strips chunk-by-chunk (<= 2 MiB transient buffer).
        let mut io_buf = vec![0u8; 2 * 1024 * 1024];
        for strip in &self.spilled_strips {
            let mut reader = BufReader::new(File::open(&strip.path)?);
            let mut remaining = strip.byte_len;
            while remaining > 0 {
                let to_read = remaining.min(io_buf.len());
                reader.read_exact(&mut io_buf[..to_read])?;
                stream
                    .write_all(&io_buf[..to_read])
                    .map_err(|err| ScrollError::Png(err.to_string()))?;
                remaining -= to_read;
            }
        }

        if !self.in_mem_pixels.is_empty() {
            stream
                .write_all(&self.in_mem_pixels)
                .map_err(|err| ScrollError::Png(err.to_string()))?;
        }
        if !self.trailing_footer.is_empty() {
            stream
                .write_all(&self.trailing_footer)
                .map_err(|err| ScrollError::Png(err.to_string()))?;
        }

        stream
            .finish()
            .map_err(|err| ScrollError::Png(err.to_string()))?;

        self.cleanup_spill_dir();
        Ok(stats)
    }

    /// Assembles the stitched image into an in-memory `RgbaBuffer` and cleans up temp strips.
    pub fn finish_to_buffer(&mut self) -> Result<RgbaBuffer, ScrollError> {
        let stats = self.stats();
        if stats.stitched_width == 0 || stats.stitched_height == 0 {
            return Err(ScrollError::EmptyCapture);
        }

        let total_rows = self.spilled_rows + self.in_mem_rows + self.trailing_footer_rows;
        let total_bytes = (self.frame_width as usize) * (total_rows as usize) * 4;
        let mut canonical_pixels = Vec::with_capacity(total_bytes);

        for strip in &self.spilled_strips {
            let mut file = File::open(&strip.path)?;
            let start = canonical_pixels.len();
            canonical_pixels.resize(start + strip.byte_len, 0);
            file.read_exact(&mut canonical_pixels[start..])?;
        }

        canonical_pixels.extend_from_slice(&self.in_mem_pixels);
        canonical_pixels.extend_from_slice(&self.trailing_footer);

        self.cleanup_spill_dir();

        if self.transposed_horizontal {
            let restored = transpose_rgba(self.frame_width, total_rows, &canonical_pixels);
            RgbaBuffer::from_raw(restored.width, restored.height, restored.pixels)
                .map_err(|err| ScrollError::InvalidFrame(err.to_string()))
        } else {
            RgbaBuffer::from_raw(self.frame_width, total_rows, canonical_pixels)
                .map_err(|err| ScrollError::InvalidFrame(err.to_string()))
        }
    }

    fn record_duplicate(&mut self) -> StitchFrameOutcome {
        self.duplicate_frames += 1;
        self.consecutive_duplicates += 1;
        if self.consecutive_duplicates >= self.config.max_consecutive_duplicates {
            StitchFrameOutcome::AutoStopped {
                consecutive_duplicates: self.consecutive_duplicates,
            }
        } else {
            StitchFrameOutcome::Duplicate {
                consecutive_duplicates: self.consecutive_duplicates,
            }
        }
    }

    fn update_trailing_footer(&mut self, frame: &CanonicalFrame) {
        copy_trailing_footer(
            &mut self.trailing_footer,
            &mut self.trailing_footer_rows,
            self.footer_mask_px,
            frame,
        );
    }

    fn init_preview_strip(&mut self, frame_width: u32) {
        self.preview_pixels.clear();
        self.preview_rows = 0;
        self.preview_accum.clear();
        self.preview_accum_weight = 0.0;
        self.preview_body_src_rows = 0;
        if self.transposed_horizontal || frame_width == 0 {
            self.preview_width = 0;
            return;
        }
        let pw = frame_width.clamp(1, PREVIEW_STRIP_MAX_WIDTH);
        self.preview_width = pw;
        self.preview_accum = vec![0.0; (pw as usize) * 4];
    }

    fn append_preview_rows(&mut self, pixels: &[u8], row_count: u32) {
        if self.transposed_horizontal
            || self.preview_width == 0
            || self.frame_width == 0
            || row_count == 0
        {
            return;
        }
        let src_w = self.frame_width;
        let dst_w = self.preview_width;
        let src_row_bytes = (src_w as usize) * 4;
        let dst_row_bytes = (dst_w as usize) * 4;
        if pixels.len() < (row_count as usize) * src_row_bytes {
            return;
        }
        if self.preview_accum.len() != dst_row_bytes {
            self.preview_accum.resize(dst_row_bytes, 0.0);
        }

        let rows_per_out = f64::from(src_w) / f64::from(dst_w);
        let mut horz = vec![0.0_f64; dst_row_bytes];

        for r in 0..row_count as usize {
            let src_row = &pixels[r * src_row_bytes..(r + 1) * src_row_bytes];
            downsample_row_horizontal(src_row, src_w, dst_w, &mut horz);
            let mut rem = 1.0_f64;
            while rem > 1e-9 {
                let need = (rows_per_out - self.preview_accum_weight).max(0.0);
                let take = rem.min(need);
                for (acc, &val) in self.preview_accum.iter_mut().zip(horz.iter()) {
                    *acc += val * take;
                }
                self.preview_accum_weight += take;
                rem -= take;
                if self.preview_accum_weight + 1e-9 >= rows_per_out {
                    self.preview_pixels.reserve(dst_row_bytes);
                    for &acc in &self.preview_accum {
                        self.preview_pixels
                            .push((acc / rows_per_out).round().clamp(0.0, 255.0) as u8);
                    }
                    self.preview_rows = self.preview_rows.saturating_add(1);
                    self.preview_accum.fill(0.0);
                    self.preview_accum_weight = 0.0;
                }
            }
        }

        self.preview_body_src_rows = self.preview_body_src_rows.saturating_add(row_count);
        if self.preview_rows > PREVIEW_STRIP_MAX_ROWS {
            let drop_rows = self.preview_rows - PREVIEW_STRIP_MAX_ROWS;
            let drop_bytes = (drop_rows as usize) * dst_row_bytes;
            self.preview_pixels.drain(..drop_bytes);
            self.preview_rows = PREVIEW_STRIP_MAX_ROWS;
        }
    }

    fn trim_preview_tail_src_rows(&mut self, trim_src_rows: u32) {
        if self.transposed_horizontal
            || self.preview_width == 0
            || self.frame_width == 0
            || trim_src_rows == 0
        {
            return;
        }
        let rows_per_out = f64::from(self.frame_width) / f64::from(self.preview_width);
        let keep_src = self.preview_body_src_rows.saturating_sub(trim_src_rows);
        let keep_rows = ((f64::from(keep_src) / rows_per_out).floor() as u32).min(self.preview_rows);
        let dst_row_bytes = (self.preview_width as usize) * 4;
        self.preview_pixels
            .truncate((keep_rows as usize) * dst_row_bytes);
        self.preview_rows = keep_rows;
        self.preview_accum.fill(0.0);
        self.preview_accum_weight = 0.0;
        self.preview_body_src_rows = keep_src;
    }

    fn maybe_spill_to_disk(&mut self) -> Result<(), ScrollError> {
        let row_bytes = (self.frame_width as usize) * 4;
        if row_bytes == 0 {
            return Ok(());
        }

        // Keep at most `keep_tail_rows` in RAM for seam blending (and keep enough Frame-0 tail
        // rows until sticky footer detection locks on the first confirmed scroll step).
        let sticky_reserve = if self.sticky_locked {
            0
        } else {
            ((self.frame_height as f32) * MAX_STICKY_RATIO).ceil() as u32
        };
        let keep_tail_rows = self.config.seam_blend_px.max(16).max(sticky_reserve);
        let spill_trigger = (self.config.max_ram_bytes / 2).max(row_bytes * 32);

        if self.live_ram_bytes() < spill_trigger || self.in_mem_rows <= keep_tail_rows {
            return Ok(());
        }

        let spill_rows = self.in_mem_rows - keep_tail_rows;
        let spill_bytes = (spill_rows as usize) * row_bytes;

        if !self.spill_dir_created {
            fs::create_dir_all(&self.spill_dir)?;
            self.spill_dir_created = true;
        }

        let idx = self.spilled_strips.len();
        let strip_path = self.spill_dir.join(format!("strip_{idx:06}.rgba"));
        {
            let mut file = BufWriter::new(File::create(&strip_path)?);
            file.write_all(&self.in_mem_pixels[..spill_bytes])?;
            file.flush()?;
        }

        // Replace `in_mem_pixels` with a compact buffer holding only the tail rows so RAM drops immediately.
        let tail = self.in_mem_pixels[spill_bytes..].to_vec();
        self.in_mem_pixels = tail;
        self.in_mem_rows = keep_tail_rows;

        self.spilled_rows += spill_rows;
        self.spilled_bytes += spill_bytes as u64;
        self.spilled_strips.push(SpilledStrip {
            path: strip_path,
            byte_len: spill_bytes,
        });

        Ok(())
    }

    fn cleanup_spill_dir(&mut self) {
        if self.spill_dir_created || self.spill_dir.exists() {
            let _ = fs::remove_dir_all(&self.spill_dir);
            self.spill_dir_created = false;
        }
        self.spilled_strips.clear();
    }
}

impl Drop for ScrollStitcher {
    fn drop(&mut self) {
        self.cleanup_spill_dir();
    }
}

fn copy_trailing_footer(
    trailing_footer: &mut Vec<u8>,
    trailing_footer_rows: &mut u32,
    footer_mask_px: u32,
    frame: &CanonicalFrame,
) {
    if footer_mask_px == 0 {
        trailing_footer.clear();
        *trailing_footer_rows = 0;
        return;
    }
    let row_bytes = (frame.width as usize) * 4;
    let footer_start_row = frame.height.saturating_sub(footer_mask_px);
    let offset = (footer_start_row as usize) * row_bytes;
    trailing_footer.clear();
    trailing_footer.extend_from_slice(&frame.pixels[offset..]);
    *trailing_footer_rows = footer_mask_px;
}

/// Exact area-averaged horizontal downsampler from `src_w` to `dst_w` (`dst_w <= src_w`).
fn downsample_row_horizontal(src_row: &[u8], src_w: u32, dst_w: u32, out: &mut [f64]) {
    let sw = src_w as usize;
    let dw = dst_w as usize;
    if sw == 0 || dw == 0 {
        return;
    }
    if dw == sw {
        for (dst, &src) in out.iter_mut().zip(src_row.iter()) {
            *dst = f64::from(src);
        }
        return;
    }
    let scale = (sw as f64) / (dw as f64);
    for dx in 0..dw {
        let x0 = (dx as f64) * scale;
        let x1 = ((dx + 1) as f64) * scale;
        let i0 = (x0.floor() as usize).min(sw - 1);
        let i1 = ((x1.ceil() as usize).min(sw)).max(i0 + 1);
        let mut r = 0.0_f64;
        let mut g = 0.0_f64;
        let mut b = 0.0_f64;
        let mut a = 0.0_f64;
        let mut w_sum = 0.0_f64;
        for sx in i0..i1 {
            let cov = (((sx + 1) as f64).min(x1) - (sx as f64).max(x0)).max(0.0);
            if cov <= 0.0 {
                continue;
            }
            let off = sx * 4;
            r += f64::from(src_row[off]) * cov;
            g += f64::from(src_row[off + 1]) * cov;
            b += f64::from(src_row[off + 2]) * cov;
            a += f64::from(src_row[off + 3]) * cov;
            w_sum += cov;
        }
        let norm = if w_sum > 0.0 { w_sum } else { 1.0 };
        let dst_off = dx * 4;
        out[dst_off] = r / norm;
        out[dst_off + 1] = g / norm;
        out[dst_off + 2] = b / norm;
        out[dst_off + 3] = a / norm;
    }
}

/// Box-downsamples a rectangular RGBA slice (`src_w x src_rows`) to `dst_w` preserving 1:1 aspect,
/// appending the resulting RGBA rows to `out` and returning how many output rows were written.
fn append_box_downsampled_rows(
    src_pixels: &[u8],
    src_w: u32,
    src_rows: u32,
    dst_w: u32,
    out: &mut Vec<u8>,
) -> u32 {
    if src_w == 0 || src_rows == 0 || dst_w == 0 {
        return 0;
    }
    let src_row_bytes = (src_w as usize) * 4;
    let dst_row_bytes = (dst_w as usize) * 4;
    if src_pixels.len() < (src_rows as usize) * src_row_bytes {
        return 0;
    }
    let rows_per_out = f64::from(src_w) / f64::from(dst_w);
    let mut horz = vec![0.0_f64; dst_row_bytes];
    let mut accum = vec![0.0_f64; dst_row_bytes];
    let mut weight = 0.0_f64;
    let mut emitted = 0u32;

    for r in 0..src_rows as usize {
        let src_row = &src_pixels[r * src_row_bytes..(r + 1) * src_row_bytes];
        downsample_row_horizontal(src_row, src_w, dst_w, &mut horz);
        let mut rem = 1.0_f64;
        while rem > 1e-9 {
            let need = (rows_per_out - weight).max(0.0);
            let take = rem.min(need);
            for (acc, &val) in accum.iter_mut().zip(horz.iter()) {
                *acc += val * take;
            }
            weight += take;
            rem -= take;
            if weight + 1e-9 >= rows_per_out {
                out.reserve(dst_row_bytes);
                for &acc in &accum {
                    out.push((acc / rows_per_out).round().clamp(0.0, 255.0) as u8);
                }
                emitted += 1;
                accum.fill(0.0);
                weight = 0.0;
            }
        }
    }
    if weight > 0.05 {
        out.reserve(dst_row_bytes);
        for &acc in &accum {
            out.push((acc / weight).round().clamp(0.0, 255.0) as u8);
        }
        emitted += 1;
    }
    emitted
}

/// Excludes the narrow right-edge vertical scrollbar gutter during vertical alignment so
/// moving or fading OS scrollbar thumbs do not corrupt NCC correlation or trigger false diffs.
fn effective_match_width(frame_width: u32, transposed_horizontal: bool) -> usize {
    let w = frame_width as usize;
    if transposed_horizontal || w < 200 {
        return w;
    }
    let gutter = (w / 20).clamp(16, 32);
    w.saturating_sub(gutter).max(64)
}

fn unchanged_row_fraction(
    a: &CanonicalFrame,
    b: &CanonicalFrame,
    y_start: u32,
    y_end: u32,
    match_w: usize,
    tol: f32,
) -> f32 {
    if y_end <= y_start {
        return 1.0;
    }
    let span = y_end - y_start;
    let step = (span / 96).max(1);
    let mut total = 0u32;
    let mut unchanged = 0u32;
    let mut y = y_start;
    while y < y_end {
        total += 1;
        if row_mad(a, b, y, match_w) <= tol {
            unchanged += 1;
        }
        y = y.saturating_add(step);
    }
    if total == 0 {
        1.0
    } else {
        (unchanged as f32) / (total as f32)
    }
}

/// Computes downsampled mean absolute luminance difference across rows `[y_start..y_end)`.
fn frame_mad(
    a: &CanonicalFrame,
    b: &CanonicalFrame,
    y_start: u32,
    y_end: u32,
    match_w: usize,
) -> f32 {
    let full_w = a.width as usize;
    let w = match_w.min(full_w);
    let step_x = (w / MAX_NCC_SAMPLES).max(1);
    let step_y = (((y_end - y_start) as usize) / 128).max(1);

    let mut sum_diff = 0u64;
    let mut count = 0u64;

    let mut y = y_start as usize;
    while y < y_end as usize {
        let row_off = y * full_w * 4;
        let mut x = 0;
        while x < w {
            let off = row_off + x * 4;
            let la = rgba_luma(&a.pixels[off..off + 4]);
            let lb = rgba_luma(&b.pixels[off..off + 4]);
            sum_diff += la.abs_diff(lb) as u64;
            count += 1;
            x += step_x;
        }
        y += step_y;
    }

    if count == 0 {
        0.0
    } else {
        (sum_diff as f32) / (count as f32)
    }
}

fn row_mad(a: &CanonicalFrame, b: &CanonicalFrame, y: u32, match_w: usize) -> f32 {
    let full_w = a.width as usize;
    let w = match_w.min(full_w);
    let step_x = (w / MAX_NCC_SAMPLES).max(1);
    let row_off = (y as usize) * full_w * 4;
    let mut sum_diff = 0u64;
    let mut count = 0u64;

    let mut x = 0;
    while x < w {
        let off = row_off + x * 4;
        let la = rgba_luma(&a.pixels[off..off + 4]);
        let lb = rgba_luma(&b.pixels[off..off + 4]);
        sum_diff += la.abs_diff(lb) as u64;
        count += 1;
        x += step_x;
    }

    if count == 0 {
        0.0
    } else {
        (sum_diff as f32) / (count as f32)
    }
}

/// Detects fixed sticky header height from consecutive nearly-identical top rows.
fn detect_sticky_prefix(
    prev: &CanonicalFrame,
    curr: &CanonicalFrame,
    max_rows: u32,
    tol: f32,
    match_w: usize,
) -> u32 {
    let mut sticky = 0u32;
    for y in 0..max_rows.min(prev.height) {
        if row_mad(prev, curr, y, match_w) <= tol {
            sticky += 1;
        } else {
            break;
        }
    }
    sticky
}

/// Detects fixed sticky footer height from consecutive nearly-identical bottom rows.
fn detect_sticky_suffix(
    prev: &CanonicalFrame,
    curr: &CanonicalFrame,
    max_rows: u32,
    tol: f32,
    match_w: usize,
) -> u32 {
    let mut sticky = 0u32;
    let h = prev.height;
    for offset in 0..max_rows.min(h) {
        let y = h - 1 - offset;
        if row_mad(prev, curr, y, match_w) <= tol {
            sticky += 1;
        } else {
            break;
        }
    }
    sticky
}

/// Finds the exact vertical scroll shift `dy` in `[1 .. body_h - min_overlap]` maximizing
/// downsampled luminance Normalized Cross-Correlation.
///
/// Uses an exhaustive 1-pixel stride coarse pass over 48 horizontal samples (so crisp 1px
/// text/hairlines can never be stepped over), then refines top candidates at 192-column precision.
fn find_best_vertical_shift(
    prev: &CanonicalFrame,
    curr: &CanonicalFrame,
    body_start: u32,
    body_end: u32,
    match_w: usize,
    _min_ncc: f32,
) -> Option<(u32, f32)> {
    let body_h = (body_end - body_start) as usize;
    let min_overlap = (body_h / 10).clamp(16, body_h.saturating_sub(1));
    let max_shift = body_h.saturating_sub(min_overlap);
    if max_shift == 0 {
        return None;
    }

    let w = match_w.min(prev.width as usize);

    // Pass 1: Exhaustive 1px-stride coarse scan across all candidate shifts (48 cols x <=24 rows).
    const COARSE_COLS: usize = 48;
    let coarse_step_x = (w / COARSE_COLS).max(1);
    let coarse_cols = w.div_ceil(coarse_step_x);
    let prev_coarse = extract_body_luma(
        prev,
        body_start as usize,
        body_end as usize,
        w,
        coarse_step_x,
        coarse_cols,
    );
    let curr_coarse = extract_body_luma(
        curr,
        body_start as usize,
        body_end as usize,
        w,
        coarse_step_x,
        coarse_cols,
    );

    let mut top_candidates: Vec<(usize, f32)> = Vec::with_capacity(6);
    for dy in 1..=max_shift {
        let overlap = body_h - dy;
        let row_step = (overlap / 24).max(1);
        let score = compute_strip_score(
            &prev_coarse,
            &curr_coarse,
            coarse_cols,
            dy,
            overlap,
            row_step,
        );
        if top_candidates.len() < 5 {
            top_candidates.push((dy, score));
            top_candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
        } else if score > top_candidates[4].1 {
            top_candidates[4] = (dy, score);
            top_candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
        }
    }

    if top_candidates.is_empty() {
        return None;
    }

    // Pass 2: High-precision refinement over the top coarse candidates and their +-1px neighbors.
    let fine_step_x = (w / MAX_NCC_SAMPLES).max(1);
    let fine_cols = w.div_ceil(fine_step_x);
    let prev_fine = extract_body_luma(
        prev,
        body_start as usize,
        body_end as usize,
        w,
        fine_step_x,
        fine_cols,
    );
    let curr_fine = extract_body_luma(
        curr,
        body_start as usize,
        body_end as usize,
        w,
        fine_step_x,
        fine_cols,
    );

    let mut best_shift = top_candidates[0].0;
    let mut best_score = f32::NEG_INFINITY;
    let mut tested = Vec::with_capacity(15);

    for &(cand, _) in &top_candidates {
        let lo = cand.saturating_sub(1).max(1);
        let hi = (cand + 1).min(max_shift);
        for dy in lo..=hi {
            if tested.contains(&dy) {
                continue;
            }
            tested.push(dy);
            let overlap = body_h - dy;
            let row_step = (overlap / 96).max(1);
            let score =
                compute_strip_score(&prev_fine, &curr_fine, fine_cols, dy, overlap, row_step);
            if score > best_score {
                best_score = score;
                best_shift = dy;
            }
        }
    }

    // Require higher correlation confidence when the overlap strip is narrow (< 1/3 of body)
    // to prevent short random overlaps from falsely matching localized hover/animation flashes.
    let best_overlap = body_h.saturating_sub(best_shift);
    if best_overlap * 3 < body_h && best_score < 0.78 {
        return Some((best_shift as u32, best_score.min(0.50)));
    }

    // Compare against the unshifted (`dy = 0`) baseline both inside the body and across the
    // full frame so localized non-scroll changes (blinking cursors, hover highlights, spinners)
    // are never mistaken for a false scroll shift.
    let zero_row_step = (body_h / 96).max(1);
    let zero_score =
        compute_strip_score(&prev_fine, &curr_fine, fine_cols, 0, body_h, zero_row_step);
    if zero_score >= 0.55 && best_score <= zero_score + 0.05 {
        return Some((0, zero_score));
    }

    if body_start > 0 || body_end < prev.height {
        let full_h = prev.height as usize;
        let prev_full = extract_body_luma(prev, 0, full_h, w, fine_step_x, fine_cols);
        let curr_full = extract_body_luma(curr, 0, full_h, w, fine_step_x, fine_cols);
        let full_zero = compute_strip_score(
            &prev_full,
            &curr_full,
            fine_cols,
            0,
            full_h,
            (full_h / 96).max(1),
        );
        if full_zero >= 0.65 && best_score <= full_zero + 0.08 {
            return Some((0, full_zero));
        }
    }

    Some((best_shift as u32, best_score))
}

fn extract_body_luma(
    frame: &CanonicalFrame,
    body_start: usize,
    body_end: usize,
    match_w: usize,
    step_x: usize,
    cols: usize,
) -> Vec<u8> {
    let full_w = frame.width as usize;
    let w = match_w.min(full_w);
    let rows = body_end - body_start;
    let mut out = Vec::with_capacity(rows * cols);
    for y in body_start..body_end {
        let row_off = y * full_w * 4;
        let mut x = 0;
        while x < w {
            let off = row_off + x * 4;
            out.push(rgba_luma(&frame.pixels[off..off + 4]));
            x += step_x;
        }
    }
    out
}

/// Computes Normalized Cross-Correlation (NCC) blended with low-variance MAD fallback.
fn compute_strip_score(
    prev_luma: &[u8],
    curr_luma: &[u8],
    cols: usize,
    shift: usize,
    overlap: usize,
    row_step: usize,
) -> f32 {
    let mut n = 0.0f64;
    let mut sum_a = 0.0f64;
    let mut sum_b = 0.0f64;
    let mut sum_aa = 0.0f64;
    let mut sum_bb = 0.0f64;
    let mut sum_ab = 0.0f64;
    let mut sum_abs = 0.0f64;

    let mut r = 0usize;
    while r < overlap {
        let a_row = &prev_luma[(shift + r) * cols..(shift + r + 1) * cols];
        let b_row = &curr_luma[r * cols..(r + 1) * cols];
        for i in 0..cols {
            let a = a_row[i] as f64;
            let b = b_row[i] as f64;
            sum_a += a;
            sum_b += b;
            sum_aa += a * a;
            sum_bb += b * b;
            sum_ab += a * b;
            sum_abs += (a - b).abs();
            n += 1.0;
        }
        r += row_step;
    }

    if n == 0.0 {
        return -1.0;
    }

    let mean_a = sum_a / n;
    let mean_b = sum_b / n;
    let var_a = (sum_aa - n * mean_a * mean_a).max(0.0);
    let var_b = (sum_bb - n * mean_b * mean_b).max(0.0);
    let mad = sum_abs / n;

    if (var_a / n) < 12.0 || (var_b / n) < 12.0 {
        if shift == 0 {
            return (1.0 - (mad / 255.0)) as f32;
        }
        // Flat / untextured overlap bands (e.g. solid sticky bars or blank white margins) carry
        // no vertical alignment signal and must never falsely match at a non-zero shift.
        return 0.0;
    }

    let cov = sum_ab - n * mean_a * mean_b;
    let ncc = (cov / (var_a * var_b).sqrt()).clamp(-1.0, 1.0);

    // Penalize large absolute brightness shifts so identical-shape different-color bands do not alias.
    let mad_penalty = (mad / 255.0) * 0.25;
    (ncc - mad_penalty) as f32
}

#[inline]
fn rgba_luma(px: &[u8]) -> u8 {
    (((px[0] as u32) * 77 + (px[1] as u32) * 150 + (px[2] as u32) * 29) >> 8) as u8
}

fn blend_rgba_row(dst: &mut [u8], src: &[u8], alpha: f32) {
    let inv = 1.0 - alpha;
    for (d, s) in dst.iter_mut().zip(src.iter()) {
        *d = ((*d as f32) * inv + (*s as f32) * alpha).round().clamp(0.0, 255.0) as u8;
    }
}

fn transpose_rgba(width: u32, height: u32, pixels: &[u8]) -> CanonicalFrame {
    let w = width as usize;
    let h = height as usize;
    let mut out = vec![0u8; pixels.len()];
    for y in 0..h {
        for x in 0..w {
            let src = (y * w + x) * 4;
            let dst = (x * h + y) * 4;
            out[dst..dst + 4].copy_from_slice(&pixels[src..src + 4]);
        }
    }
    CanonicalFrame {
        width: height,
        height: width,
        pixels: out,
    }
}
