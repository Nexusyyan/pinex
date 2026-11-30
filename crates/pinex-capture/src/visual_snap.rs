//! Fast frozen-frame visual UI region detector for instant snapping to vertical strips,
//! horizontal bars, sidebars, bordered cards, tinted pills, buttons, and split panes.
//!
//! Operates directly on the frozen display frames captured at overlay open time:
//! - Zero Accessibility IPC latency (works on 100% of apps, Electron/Chrome/games/images).
//! - Precomputes 1x logical-resolution RGB + horizontal/vertical edge integral images once
//!   (~4-6ms per display), then answers cursor queries in sub-millisecond time (< 0.3ms).
//! - Dropped immediately when the capture overlay closes (0.0 MB idle RAM).

use pinex_core::geometry::{PointI32, RectI32, clamp_rect};

use crate::{CaptureSession, DisplayFrame};

const SOFT_EDGE_THRESH: u8 = 8;
const STRONG_EDGE_THRESH: u8 = 14;
const MIN_BOX_W: i32 = 14;
const MIN_BOX_H: i32 = 14;
const MIN_HORIZ_RUN: i32 = 22;
const MIN_VERT_RUN: i32 = 18;
const SURFACE_BG_DIFF: u8 = 9;

/// Per-display 1x logical-resolution visual map with O(1) edge prefix sums.
///
/// On macOS, `bounds` is already in logical points so `coord_scale_x == coord_scale_y == 1.0`.
/// On Per-Monitor-DPI-Aware Windows, `bounds` is in physical pixels while `display.scale_factor`
/// is e.g. `2.25`; we downsample into a true 1x logical grid (`~1707x960` instead of `3840x2160`)
/// and map coordinates back via `coord_scale_x / coord_scale_y` so memory drops 5x, build time
/// drops 5x+, and all UI heuristic thresholds match real logical visual dimensions.
struct DisplayVisualMap {
    bounds: RectI32,
    w: usize,
    h: usize,
    coord_scale_x: f64,
    coord_scale_y: f64,
    rgb: Vec<[u8; 3]>,
    h_edge: Vec<u8>,
    v_edge: Vec<u8>,
    /// Row-major prefix sum of `h_edge >= SOFT_EDGE_THRESH`, stride `w + 1`.
    h_prefix: Vec<u16>,
    /// Column-major prefix sum of `v_edge >= SOFT_EDGE_THRESH`, stride `h + 1`.
    v_prefix: Vec<u16>,
}

/// Multi-display visual snap index constructed once when a capture overlay opens.
pub struct VisualSnapIndex {
    displays: Vec<DisplayVisualMap>,
}

impl VisualSnapIndex {
    /// Builds a visual snap index from all display frames in `session`.
    pub fn from_session(session: &CaptureSession) -> Self {
        let displays = session
            .frames()
            .iter()
            .filter_map(DisplayVisualMap::from_frame)
            .collect();
        Self { displays }
    }

    /// Detects visual UI sub-regions (cards, tinted pills, wide horizontal bars, tall vertical
    /// strips, split panes) containing logical point `pt` inside `clip_bounds`, ordered from
    /// tightest inner element outward.
    pub fn query_at(&self, pt: PointI32, clip_bounds: RectI32) -> Vec<RectI32> {
        let Some(map) = self.displays.iter().find(|d| {
            pt.x >= d.bounds.x
                && pt.y >= d.bounds.y
                && pt.x < d.bounds.right()
                && pt.y < d.bounds.bottom()
        }) else {
            return Vec::new();
        };
        map.query_at(pt, clip_bounds)
    }
}

impl DisplayVisualMap {
    fn from_frame(frame: &DisplayFrame) -> Option<Self> {
        let bounds = frame.display.bounds;
        let bw = bounds.width.max(0) as usize;
        let bh = bounds.height.max(0) as usize;
        let pw = frame.buffer.width() as usize;
        let ph = frame.buffer.height() as usize;
        if bw < 32 || bh < 32 || pw == 0 || ph == 0 {
            return None;
        }

        // Detect physical-pixel bounds (Windows PMv2: buffer ~= bounds while scale_factor > 1.0)
        // and downsample to true 1x logical grid so heuristics & RAM stay uniform across DPIs.
        let eff_scale = (pw as f64) / (bw as f64);
        let ds = if eff_scale < 1.15 && frame.display.scale_factor > 1.05 {
            frame.display.scale_factor.clamp(1.0, 4.0)
        } else {
            1.0
        };
        let lw = (((bw as f64) / ds).round() as usize).clamp(32, bw);
        let lh = (((bh as f64) / ds).round() as usize).clamp(32, bh);
        let coord_scale_x = (bw as f64) / (lw as f64);
        let coord_scale_y = (bh as f64) / (lh as f64);

        let pixels = frame.buffer.pixels();
        let sx = (pw as f64) / (lw as f64);
        let sy = (ph as f64) / (lh as f64);
        let is_retina_2x = pw == lw * 2 && ph == lh * 2;
        let is_downsampled = pw > lw || ph > lh;

        let total = lw * lh;
        let mut rgb = vec![[0u8; 3]; total];
        let mut h_edge = vec![0u8; total];
        let mut v_edge = vec![0u8; total];

        if is_retina_2x {
            let p_stride = pw * 4;
            for y in 0..lh {
                let py0 = y * 2;
                let row0 = py0 * p_stride;
                let row1 = (py0 + 1) * p_stride;
                let dst_row = y * lw;
                for x in 0..lw {
                    let px0 = x * 2;
                    let o00 = row0 + px0 * 4;
                    let o10 = o00 + 4;
                    let o01 = row1 + px0 * 4;
                    let o11 = o01 + 4;
                    rgb[dst_row + x] = [pixels[o00], pixels[o00 + 1], pixels[o00 + 2]];

                    // Preserve crisp 1-physical-pixel Retina hairline borders in edge maps.
                    let mut he = rgb_max_diff_slice(&pixels[o00..o00 + 3], &pixels[o01..o01 + 3])
                        .max(rgb_max_diff_slice(
                            &pixels[o10..o10 + 3],
                            &pixels[o11..o11 + 3],
                        ));
                    if y > 0 {
                        let prev_row1 = (py0 - 1) * p_stride + px0 * 4;
                        he = he
                            .max(rgb_max_diff_slice(
                                &pixels[prev_row1..prev_row1 + 3],
                                &pixels[o00..o00 + 3],
                            ))
                            .max(rgb_max_diff_slice(
                                &pixels[prev_row1 + 4..prev_row1 + 7],
                                &pixels[o10..o10 + 3],
                            ));
                    }
                    h_edge[dst_row + x] = he;

                    let mut ve = rgb_max_diff_slice(&pixels[o00..o00 + 3], &pixels[o10..o10 + 3])
                        .max(rgb_max_diff_slice(
                            &pixels[o01..o01 + 3],
                            &pixels[o11..o11 + 3],
                        ));
                    if x > 0 {
                        let prev_x0 = row0 + (px0 - 1) * 4;
                        let prev_x1 = row1 + (px0 - 1) * 4;
                        ve = ve
                            .max(rgb_max_diff_slice(
                                &pixels[prev_x0..prev_x0 + 3],
                                &pixels[o00..o00 + 3],
                            ))
                            .max(rgb_max_diff_slice(
                                &pixels[prev_x1..prev_x1 + 3],
                                &pixels[o01..o01 + 3],
                            ));
                    }
                    v_edge[dst_row + x] = ve;
                }
            }
        } else if is_downsampled {
            // General HiDPI fractional downsampling (e.g. 125%, 150%, 175%, 225% on Windows):
            // precompute X pixel coordinates and preserve 1-physical-pixel hairline dividers.
            let p_stride = pw * 4;
            let mut x_map = Vec::with_capacity(lw + 1);
            for x in 0..=lw {
                x_map.push((((x as f64) * sx).floor() as usize).min(pw - 1));
            }
            for y in 0..lh {
                let py0 = (((y as f64) * sy).floor() as usize).min(ph - 1);
                let py1 = ((((y + 1) as f64) * sy).floor() as usize)
                    .saturating_sub(1)
                    .clamp(py0, ph - 1);
                let src_row0 = py0 * p_stride;
                let src_row1 = py1 * p_stride;
                let dst_row = y * lw;
                for x in 0..lw {
                    let px0 = x_map[x];
                    let px1 = x_map[x + 1].saturating_sub(1).clamp(px0, pw - 1);
                    let o00 = src_row0 + px0 * 4;
                    let c00 = [pixels[o00], pixels[o00 + 1], pixels[o00 + 2]];
                    rgb[dst_row + x] = c00;

                    let mut he = if y > 0 {
                        rgb_max_diff(rgb[dst_row - lw + x], c00)
                    } else {
                        0
                    };
                    if py1 > py0 {
                        let o01 = src_row1 + px0 * 4;
                        he = he.max(rgb_max_diff_slice(
                            &pixels[o00..o00 + 3],
                            &pixels[o01..o01 + 3],
                        ));
                    }
                    if y > 0 && py0 > 0 {
                        let prev_o = (py0 - 1) * p_stride + px0 * 4;
                        he = he.max(rgb_max_diff_slice(
                            &pixels[prev_o..prev_o + 3],
                            &pixels[o00..o00 + 3],
                        ));
                    }
                    h_edge[dst_row + x] = he;

                    let mut ve = if x > 0 {
                        rgb_max_diff(rgb[dst_row + x - 1], c00)
                    } else {
                        0
                    };
                    if px1 > px0 {
                        let o10 = src_row0 + px1 * 4;
                        ve = ve.max(rgb_max_diff_slice(
                            &pixels[o00..o00 + 3],
                            &pixels[o10..o10 + 3],
                        ));
                    }
                    if x > 0 && px0 > 0 {
                        let prev_o = src_row0 + (px0 - 1) * 4;
                        ve = ve.max(rgb_max_diff_slice(
                            &pixels[prev_o..prev_o + 3],
                            &pixels[o00..o00 + 3],
                        ));
                    }
                    v_edge[dst_row + x] = ve;
                }
            }
        } else {
            let p_stride = pw * 4;
            for y in 0..lh {
                let py = (((y as f64) * sy).floor() as usize).min(ph - 1);
                let src_row = py * p_stride;
                let dst_row = y * lw;
                for x in 0..lw {
                    let px = (((x as f64) * sx).floor() as usize).min(pw - 1);
                    let off = src_row + px * 4;
                    let c = [pixels[off], pixels[off + 1], pixels[off + 2]];
                    rgb[dst_row + x] = c;
                    if y > 0 {
                        h_edge[dst_row + x] = rgb_max_diff(rgb[dst_row - lw + x], c);
                    }
                    if x > 0 {
                        v_edge[dst_row + x] = rgb_max_diff(rgb[dst_row + x - 1], c);
                    }
                }
            }
        }

        // Build row-major horizontal edge prefix sums (stride lw + 1).
        let h_stride = lw + 1;
        let mut h_prefix = vec![0u16; lh * h_stride];
        for y in 0..lh {
            let mut acc: u16 = 0;
            let erow = y * lw;
            let prow = y * h_stride;
            for x in 0..lw {
                if h_edge[erow + x] >= SOFT_EDGE_THRESH {
                    acc = acc.saturating_add(1);
                }
                h_prefix[prow + x + 1] = acc;
            }
        }

        // Build column-major vertical edge prefix sums (stride lh + 1) using 64-column cache tiles
        // to avoid L1/TLB thrashing when reading row-major `v_edge`.
        let v_stride = lh + 1;
        let mut v_prefix = vec![0u16; lw * v_stride];
        const TILE_COLS: usize = 64;
        let mut tile_acc = [0u16; TILE_COLS];
        let mut x_base = 0usize;
        while x_base < lw {
            let tile_w = (lw - x_base).min(TILE_COLS);
            tile_acc[..tile_w].fill(0);
            for y in 0..lh {
                let erow = y * lw + x_base;
                for (i, acc) in tile_acc[..tile_w].iter_mut().enumerate() {
                    if v_edge[erow + i] >= SOFT_EDGE_THRESH {
                        *acc = acc.saturating_add(1);
                    }
                    v_prefix[(x_base + i) * v_stride + y + 1] = *acc;
                }
            }
            x_base += tile_w;
        }

        Some(Self {
            bounds,
            w: lw,
            h: lh,
            coord_scale_x,
            coord_scale_y,
            rgb,
            h_edge,
            v_edge,
            h_prefix,
            v_prefix,
        })
    }

    #[inline]
    fn rgb_at(&self, x: usize, y: usize) -> [u8; 3] {
        self.rgb[y * self.w + x]
    }

    #[inline]
    fn h_edge_count(&self, y: usize, x0: usize, x1: usize) -> usize {
        if y >= self.h || x1 <= x0 {
            return 0;
        }
        let x1 = x1.min(self.w);
        let base = y * (self.w + 1);
        usize::from(self.h_prefix[base + x1] - self.h_prefix[base + x0])
    }

    #[inline]
    fn v_edge_count(&self, x: usize, y0: usize, y1: usize) -> usize {
        if x >= self.w || y1 <= y0 {
            return 0;
        }
        let y1 = y1.min(self.h);
        let base = x * (self.h + 1);
        usize::from(self.v_prefix[base + y1] - self.v_prefix[base + y0])
    }

    #[inline]
    fn h_edge_at(&self, x: usize, y: usize) -> u8 {
        self.h_edge[y * self.w + x]
    }

    #[inline]
    fn v_edge_at(&self, x: usize, y: usize) -> u8 {
        self.v_edge[y * self.w + x]
    }

    fn query_at(&self, pt: PointI32, clip_bounds: RectI32) -> Vec<RectI32> {
        let clamped_clip = clamp_rect(clip_bounds, self.bounds);
        let min_clip_w = ((f64::from(MIN_BOX_W) * self.coord_scale_x).round() as i32).max(MIN_BOX_W);
        let min_clip_h = ((f64::from(MIN_BOX_H) * self.coord_scale_y).round() as i32).max(MIN_BOX_H);
        if clamped_clip.width < min_clip_w || clamped_clip.height < min_clip_h {
            return Vec::new();
        }
        if pt.x < clamped_clip.x
            || pt.y < clamped_clip.y
            || pt.x >= clamped_clip.right()
            || pt.y >= clamped_clip.bottom()
        {
            return Vec::new();
        }

        let lx = (((f64::from(pt.x - self.bounds.x)) / self.coord_scale_x).floor() as usize)
            .min(self.w - 1);
        let ly = (((f64::from(pt.y - self.bounds.y)) / self.coord_scale_y).floor() as usize)
            .min(self.h - 1);
        let wx0 = (((f64::from(clamped_clip.x - self.bounds.x)) / self.coord_scale_x).floor()
            as usize)
            .min(self.w - 1);
        let wy0 = (((f64::from(clamped_clip.y - self.bounds.y)) / self.coord_scale_y).floor()
            as usize)
            .min(self.h - 1);
        let wx1 = (((f64::from(clamped_clip.right() - self.bounds.x)) / self.coord_scale_x).ceil()
            as usize)
            .clamp(wx0 + 1, self.w);
        let wy1 = (((f64::from(clamped_clip.bottom() - self.bounds.y)) / self.coord_scale_y).ceil()
            as usize)
            .clamp(wy0 + 1, self.h);
        let lx = lx.clamp(wx0, wx1 - 1);
        let ly = ly.clamp(wy0, wy1 - 1);
        let win_box = LocalBox::new(wx0, wy0, wx1, wy1);

        let mut found: Vec<LocalBox> = Vec::with_capacity(12);

        // 1. Structural vertical & horizontal dividers -> tall sidebars, wide bars, split panes.
        let (sx0, sx1) = self.find_vertical_splitters(lx, ly, win_box);
        let (sy0, sy1) = self.find_horizontal_splitters(lx, ly, win_box);

        let v_strip = LocalBox::new(sx0, wy0, sx1, wy1);
        let h_strip = LocalBox::new(wx0, sy0, wx1, sy1);
        let (py0, py1) = self.find_horizontal_splitters(lx, ly, v_strip);
        let (px0, px1) = self.find_vertical_splitters(lx, ly, h_strip);
        let sub_pane_v = LocalBox::new(sx0, py0, sx1, py1);
        let sub_pane_h = LocalBox::new(px0, sy0, px1, sy1);

        for cand in [v_strip, h_strip, sub_pane_v, sub_pane_h] {
            found.push(cand);
        }

        // Choose tightest structural pane as search boundary for inner cards/pills/bars.
        let search_pane = [sub_pane_v, sub_pane_h, v_strip, h_strip, win_box]
            .into_iter()
            .filter(|b| b.contains(lx, ly) && b.width() >= 28 && b.height() >= 24)
            .min_by_key(|b| b.area())
            .unwrap_or(win_box);

        // 2. Enclosed bordered card / input box / button / bar via continuous edge-span rays.
        if let Some(card_h) = self.find_bordered_box_horiz_first(lx, ly, search_pane) {
            found.push(card_h);
            // Look one container outward (e.g. button inside toolbar, card inside section).
            if let Some(outer) = self.find_enclosing_box(card_h, search_pane) {
                found.push(outer);
            }
        }
        if let Some(card_v) = self.find_bordered_box_vert_first(lx, ly, search_pane) {
            found.push(card_v);
        }

        // 3. Tinted / colored flat surfaces (active pills, chat bubbles, dark code blocks, buttons).
        if let Some(surface_box) = self.find_tinted_surface_box(lx, ly, search_pane) {
            found.push(surface_box);
        }

        // 4. Clean horizontal row strip inside narrow panes (sidebar items, list rows, toolbar rows).
        if search_pane.width() <= 460
            && let Some(row_strip) = self.find_whitespace_row_strip(lx, ly, search_pane)
        {
            found.push(row_strip);
        }

        // Convert to global coordinates, filter noise and window-identical rects, deduplicate, sort.
        let mut results: Vec<RectI32> = Vec::with_capacity(found.len());
        let same_xy_tol = ((5.0 * self.coord_scale_x.max(self.coord_scale_y)).round() as i32).max(5);
        let same_wh_tol = ((8.0 * self.coord_scale_x.max(self.coord_scale_y)).round() as i32).max(8);
        let dup_wh_tol = ((6.0 * self.coord_scale_x.max(self.coord_scale_y)).round() as i32).max(6);
        for b in found {
            if !b.contains(lx, ly) {
                continue;
            }
            let rw_logical = b.width() as i32;
            let rh_logical = b.height() as i32;
            if rw_logical < MIN_BOX_W || rh_logical < MIN_BOX_H {
                continue;
            }
            let gx0 = self.bounds.x + ((b.x0 as f64) * self.coord_scale_x).round() as i32;
            let gy0 = self.bounds.y + ((b.y0 as f64) * self.coord_scale_y).round() as i32;
            let gx1 = self.bounds.x + ((b.x1 as f64) * self.coord_scale_x).round() as i32;
            let gy1 = self.bounds.y + ((b.y1 as f64) * self.coord_scale_y).round() as i32;
            let global = RectI32::new(gx0, gy0, (gx1 - gx0).max(1), (gy1 - gy0).max(1));
            let clipped = clamp_rect(global, clamped_clip);
            if clipped.width < min_clip_w || clipped.height < min_clip_h {
                continue;
            }
            if pt.x < clipped.x
                || pt.y < clipped.y
                || pt.x >= clipped.right()
                || pt.y >= clipped.bottom()
            {
                continue;
            }
            // Skip rects virtually identical to clip_bounds (already represented by the Window).
            if (clipped.x - clamped_clip.x).abs() <= same_xy_tol
                && (clipped.y - clamped_clip.y).abs() <= same_xy_tol
                && (clipped.width - clamped_clip.width).abs() <= same_wh_tol
                && (clipped.height - clamped_clip.height).abs() <= same_wh_tol
            {
                continue;
            }
            let dup = results.iter().any(|e| {
                (e.x - clipped.x).abs() <= same_xy_tol
                    && (e.y - clipped.y).abs() <= same_xy_tol
                    && (e.width - clipped.width).abs() <= dup_wh_tol
                    && (e.height - clipped.height).abs() <= dup_wh_tol
            });
            if !dup {
                results.push(clipped);
            }
        }

        results.sort_by_key(|r| i64::from(r.width) * i64::from(r.height));
        results
    }

    /// Scans left and right from `lx` inside `scope` for structural vertical dividers
    /// (sidebar separators, split panes, column edges).
    fn find_vertical_splitters(&self, lx: usize, ly: usize, scope: LocalBox) -> (usize, usize) {
        let h = scope.height();
        if h < 40 || scope.width() < 40 {
            return (scope.x0, scope.x1);
        }
        let local_y0 = ly.saturating_sub(110).max(scope.y0);
        let local_y1 = (ly + 110).min(scope.y1);
        let local_h = local_y1.saturating_sub(local_y0);

        let is_v_splitter = |x: usize| -> bool {
            let full_cnt = self.v_edge_count(x, scope.y0, scope.y1);
            if full_cnt * 100 >= h * 54 {
                return true;
            }
            if local_h >= 120 {
                let loc_cnt = self.v_edge_count(x, local_y0, local_y1);
                if loc_cnt * 100 >= local_h * 74 {
                    // Verify it is an actual color step or border rather than dense text.
                    let mid_l = self.rgb_at(x.saturating_sub(2).max(scope.x0), ly);
                    let mid_r = self.rgb_at((x + 2).min(scope.x1 - 1), ly);
                    let top_l = self.rgb_at(x.saturating_sub(2).max(scope.x0), local_y0 + 8);
                    let top_r = self.rgb_at((x + 2).min(scope.x1 - 1), local_y0 + 8);
                    if rgb_max_diff(mid_l, mid_r) >= 4
                        || rgb_max_diff(top_l, top_r) >= 4
                        || loc_cnt * 100 >= local_h * 84
                    {
                        return true;
                    }
                }
            }
            false
        };

        let mut left = scope.x0;
        if lx > scope.x0 + 6 {
            for x in (scope.x0 + 6..lx).rev() {
                if is_v_splitter(x) {
                    left = x;
                    break;
                }
            }
        }
        let mut right = scope.x1;
        if lx + 6 < scope.x1 {
            for x in (lx + 1)..(scope.x1.saturating_sub(5)) {
                if is_v_splitter(x) {
                    right = x;
                    break;
                }
            }
        }
        (left, right)
    }

    /// Scans up and down from `ly` inside `scope` for structural horizontal dividers
    /// (titlebars, toolbars, tab bars, header bars, status bars).
    fn find_horizontal_splitters(&self, lx: usize, ly: usize, scope: LocalBox) -> (usize, usize) {
        let w = scope.width();
        if w < 40 || scope.height() < 32 {
            return (scope.y0, scope.y1);
        }
        let local_x0 = lx.saturating_sub(140).max(scope.x0);
        let local_x1 = (lx + 140).min(scope.x1);
        let local_w = local_x1.saturating_sub(local_x0);

        let is_h_splitter = |y: usize| -> bool {
            let full_cnt = self.h_edge_count(y, scope.x0, scope.x1);
            if full_cnt * 100 >= w * 54 {
                return true;
            }
            if local_w >= 140 {
                let loc_cnt = self.h_edge_count(y, local_x0, local_x1);
                if loc_cnt * 100 >= local_w * 78 {
                    return true;
                }
            }
            false
        };

        let mut top = scope.y0;
        if ly > scope.y0 + 6 {
            for y in (scope.y0 + 6..ly).rev() {
                if is_h_splitter(y) {
                    top = y;
                    break;
                }
            }
        }
        let mut bot = scope.y1;
        if ly + 6 < scope.y1 {
            for y in (ly + 1)..(scope.y1.saturating_sub(5)) {
                if is_h_splitter(y) {
                    bot = y;
                    break;
                }
            }
        }
        (top, bot)
    }

    /// Measures the contiguous horizontal edge run containing `lx` at row `y` (allowing 1px gap
    /// for subpixel anti-aliasing), checking `y-1..=y+1` tolerances for slight border wobble.
    fn horizontal_edge_run(&self, lx: usize, y: usize, x0: usize, x1: usize) -> Option<(usize, usize)> {
        let has_edge = |x: usize| -> bool { self.h_edge_at(x, y) >= SOFT_EDGE_THRESH };
        // Require an edge pixel right at or within 1px of lx.
        let seed_x = if has_edge(lx) {
            lx
        } else if lx > x0 && has_edge(lx - 1) {
            lx - 1
        } else if lx + 1 < x1 && has_edge(lx + 1) {
            lx + 1
        } else {
            return None;
        };

        let mut left = seed_x;
        let mut gap = 0usize;
        while left > x0 {
            let nx = left - 1;
            if has_edge(nx) {
                left = nx;
                gap = 0;
            } else {
                gap += 1;
                if gap > 1 {
                    break;
                }
                left = nx;
            }
        }
        if gap > 0 {
            left += gap;
        }

        let mut right = seed_x;
        gap = 0;
        while right + 1 < x1 {
            let nx = right + 1;
            if has_edge(nx) {
                right = nx;
                gap = 0;
            } else {
                gap += 1;
                if gap > 1 {
                    break;
                }
                right = nx;
            }
        }
        if gap > 0 {
            right -= gap;
        }

        if (right + 1).saturating_sub(left) >= MIN_HORIZ_RUN as usize {
            Some((left, right + 1))
        } else {
            None
        }
    }

    /// Measures the contiguous vertical edge run containing `ly` at col `x`.
    fn vertical_edge_run(&self, x: usize, ly: usize, y0: usize, y1: usize) -> Option<(usize, usize)> {
        let has_edge = |y: usize| -> bool { self.v_edge_at(x, y) >= SOFT_EDGE_THRESH };
        let seed_y = if has_edge(ly) {
            ly
        } else if ly > y0 && has_edge(ly - 1) {
            ly - 1
        } else if ly + 1 < y1 && has_edge(ly + 1) {
            ly + 1
        } else {
            return None;
        };

        let mut top = seed_y;
        let mut gap = 0usize;
        while top > y0 {
            let ny = top - 1;
            if has_edge(ny) {
                top = ny;
                gap = 0;
            } else {
                gap += 1;
                if gap > 1 {
                    break;
                }
                top = ny;
            }
        }
        if gap > 0 {
            top += gap;
        }

        let mut bot = seed_y;
        gap = 0;
        while bot + 1 < y1 {
            let ny = bot + 1;
            if has_edge(ny) {
                bot = ny;
                gap = 0;
            } else {
                gap += 1;
                if gap > 1 {
                    break;
                }
                bot = ny;
            }
        }
        if gap > 0 {
            bot -= gap;
        }

        if (bot + 1).saturating_sub(top) >= MIN_VERT_RUN as usize {
            Some((top, bot + 1))
        } else {
            None
        }
    }

    /// Finds an enclosed bordered box (card, composer, button, rounded panel, bar) starting
    /// from continuous top/bottom horizontal edge runs above and below `(lx, ly)`.
    fn find_bordered_box_horiz_first(
        &self,
        lx: usize,
        ly: usize,
        scope: LocalBox,
    ) -> Option<LocalBox> {
        let mut top_cand: Option<(usize, usize, usize)> = None;
        for y in (scope.y0..ly).rev() {
            if let Some((rl, rr)) = self.horizontal_edge_run(lx, y, scope.x0, scope.x1) {
                // Skip thin horizontal underlines inside a word/link by requiring either decent
                // length or non-tiny stroke separation; accept any run >= 26px.
                if rr - rl >= 26 {
                    top_cand = Some((y, rl, rr));
                    break;
                }
            }
        }
        let (top_y, top_l, top_r) = top_cand?;

        let mut bot_cand: Option<(usize, usize, usize)> = None;
        for y in (ly + 1)..scope.y1 {
            if let Some((rl, rr)) = self.horizontal_edge_run(lx, y, scope.x0, scope.x1)
                && rr - rl >= 26
            {
                let overlap = top_r.min(rr).saturating_sub(top_l.max(rl));
                let min_span = (top_r - top_l).min(rr - rl);
                if overlap * 100 >= min_span * 65 {
                    bot_cand = Some((y, rl, rr));
                    break;
                }
            }
        }
        let (bot_y, bot_l, bot_r) = bot_cand?;
        let box_h = bot_y.saturating_sub(top_y);
        if box_h < MIN_BOX_H as usize {
            return None;
        }

        // Expand slightly outward (up to 18px) for rounded corners to lock onto vertical borders.
        let est_l = top_l.min(bot_l);
        let est_r = top_r.max(bot_r);
        let corner_pad = (box_h / 4).min(18);
        let inner_y0 = (top_y + corner_pad.min(8)).min(bot_y);
        let inner_y1 = bot_y.saturating_sub(corner_pad.min(8)).max(inner_y0 + 1);
        let inner_h = inner_y1.saturating_sub(inner_y0).max(1);

        let left_x = self.snap_vertical_border_near(
            est_l.saturating_sub(corner_pad).max(scope.x0),
            (est_l + 6).min(lx),
            inner_y0,
            inner_y1,
            inner_h,
            true,
        );
        let right_x = self.snap_vertical_border_near(
            est_r.saturating_sub(6).max(lx + 1),
            (est_r + corner_pad).min(scope.x1 - 1),
            inner_y0,
            inner_y1,
            inner_h,
            false,
        );

        let (final_l, final_r) = match (left_x, right_x) {
            (Some(l), Some(r)) if r > l + (MIN_BOX_W as usize) => (l, r + 1),
            // Full-span horizontal bar bordered by the pane left/right edges itself.
            _ if (est_r - est_l) * 100 >= scope.width() * 82 => (scope.x0, scope.x1),
            _ => return None,
        };

        Some(LocalBox::new(final_l, top_y, final_r, (bot_y + 1).min(scope.y1)))
    }

    /// Finds an enclosed bordered box starting from continuous left/right vertical edge runs.
    fn find_bordered_box_vert_first(
        &self,
        lx: usize,
        ly: usize,
        scope: LocalBox,
    ) -> Option<LocalBox> {
        let mut left_cand: Option<(usize, usize, usize)> = None;
        for x in (scope.x0..lx).rev() {
            if let Some((rt, rb)) = self.vertical_edge_run(x, ly, scope.y0, scope.y1)
                && rb - rt >= 20
            {
                left_cand = Some((x, rt, rb));
                break;
            }
        }
        let (left_x, left_t, left_b) = left_cand?;

        let mut right_cand: Option<(usize, usize, usize)> = None;
        for x in (lx + 1)..scope.x1 {
            if let Some((rt, rb)) = self.vertical_edge_run(x, ly, scope.y0, scope.y1)
                && rb - rt >= 20
            {
                let overlap = left_b.min(rb).saturating_sub(left_t.max(rt));
                let min_span = (left_b - left_t).min(rb - rt);
                if overlap * 100 >= min_span * 65 {
                    right_cand = Some((x, rt, rb));
                    break;
                }
            }
        }
        let (right_x, right_t, right_b) = right_cand?;
        let box_w = right_x.saturating_sub(left_x);
        if box_w < MIN_BOX_W as usize {
            return None;
        }

        let est_t = left_t.min(right_t);
        let est_b = left_b.max(right_b);
        let corner_pad = (box_w / 4).min(18);
        let inner_x0 = (left_x + corner_pad.min(8)).min(right_x);
        let inner_x1 = right_x.saturating_sub(corner_pad.min(8)).max(inner_x0 + 1);
        let inner_w = inner_x1.saturating_sub(inner_x0).max(1);

        let top_y = self.snap_horizontal_border_near(
            est_t.saturating_sub(corner_pad).max(scope.y0),
            (est_t + 6).min(ly),
            inner_x0,
            inner_x1,
            inner_w,
            true,
        );
        let bot_y = self.snap_horizontal_border_near(
            est_b.saturating_sub(6).max(ly + 1),
            (est_b + corner_pad).min(scope.y1 - 1),
            inner_x0,
            inner_x1,
            inner_w,
            false,
        );

        let (final_t, final_b) = match (top_y, bot_y) {
            (Some(t), Some(b)) if b > t + (MIN_BOX_H as usize) => (t, b + 1),
            _ if (est_b - est_t) * 100 >= scope.height() * 82 => (scope.y0, scope.y1),
            _ => return None,
        };

        Some(LocalBox::new(left_x, final_t, (right_x + 1).min(scope.x1), final_b))
    }

    /// Searches one structural container level outward from an inner bordered box.
    fn find_enclosing_box(&self, inner: LocalBox, scope: LocalBox) -> Option<LocalBox> {
        let cx = (inner.x0 + inner.x1) / 2;
        let cy = (inner.y0 + inner.y1) / 2;
        if inner.y0 <= scope.y0 + 4 || inner.y1 + 4 >= scope.y1 {
            return None;
        }

        let mut top_cand = None;
        for y in (scope.y0..inner.y0.saturating_sub(3)).rev() {
            if let Some((rl, rr)) = self.horizontal_edge_run(cx, y, scope.x0, scope.x1)
                && rl <= inner.x0
                && rr >= inner.x1
            {
                top_cand = Some((y, rl, rr));
                break;
            }
        }
        let (top_y, top_l, top_r) = top_cand?;

        let mut bot_cand = None;
        for y in (inner.y1 + 3)..scope.y1 {
            if let Some((rl, rr)) = self.horizontal_edge_run(cx, y, scope.x0, scope.x1)
                && rl <= inner.x0
                && rr >= inner.x1
            {
                let overlap = top_r.min(rr).saturating_sub(top_l.max(rl));
                let min_span = (top_r - top_l).min(rr - rl);
                if overlap * 100 >= min_span * 70 {
                    bot_cand = Some((y, rl, rr));
                    break;
                }
            }
        }
        let (bot_y, bot_l, bot_r) = bot_cand?;
        let est_l = top_l.min(bot_l);
        let est_r = top_r.max(bot_r);
        let inner_y0 = (top_y + 8).min(bot_y);
        let inner_y1 = bot_y.saturating_sub(8).max(inner_y0 + 1);
        let inner_h = inner_y1.saturating_sub(inner_y0).max(1);

        let left_x = self.snap_vertical_border_near(
            est_l.saturating_sub(18).max(scope.x0),
            (est_l + 6).min(cx),
            inner_y0,
            inner_y1,
            inner_h,
            true,
        )?;
        let right_x = self.snap_vertical_border_near(
            est_r.saturating_sub(6).max(cx + 1),
            (est_r + 18).min(scope.x1 - 1),
            inner_y0,
            inner_y1,
            inner_h,
            false,
        )?;
        if right_x <= left_x + (MIN_BOX_W as usize) || cy < top_y || cy > bot_y {
            return None;
        }
        Some(LocalBox::new(left_x, top_y, right_x + 1, (bot_y + 1).min(scope.y1)))
    }

    fn snap_vertical_border_near(
        &self,
        x_start: usize,
        x_end: usize,
        y0: usize,
        y1: usize,
        span_h: usize,
        prefer_outer_left: bool,
    ) -> Option<usize> {
        if x_start > x_end {
            return None;
        }
        let mut best: Option<(usize, usize)> = None;
        for x in x_start..=x_end {
            let cnt = self.v_edge_count(x, y0, y1);
            if cnt * 100 >= span_h * 55 {
                match best {
                    None => best = Some((x, cnt)),
                    Some((bx, bcnt)) => {
                        let better = if cnt > bcnt + 2 {
                            true
                        } else if cnt + 2 < bcnt {
                            false
                        } else if prefer_outer_left {
                            x < bx
                        } else {
                            x > bx
                        };
                        if better {
                            best = Some((x, cnt));
                        }
                    }
                }
            }
        }
        best.map(|(x, _)| x)
    }

    fn snap_horizontal_border_near(
        &self,
        y_start: usize,
        y_end: usize,
        x0: usize,
        x1: usize,
        span_w: usize,
        prefer_outer_top: bool,
    ) -> Option<usize> {
        if y_start > y_end {
            return None;
        }
        let mut best: Option<(usize, usize)> = None;
        for y in y_start..=y_end {
            let cnt = self.h_edge_count(y, x0, x1);
            if cnt * 100 >= span_w * 55 {
                match best {
                    None => best = Some((y, cnt)),
                    Some((by, bcnt)) => {
                        let better = if cnt > bcnt + 2 {
                            true
                        } else if cnt + 2 < bcnt {
                            false
                        } else if prefer_outer_top {
                            y < by
                        } else {
                            y > by
                        };
                        if better {
                            best = Some((y, cnt));
                        }
                    }
                }
            }
        }
        best.map(|(y, _)| y)
    }

    /// Detects borderless tinted pills, chat bubbles, buttons, active list items, code blocks,
    /// and thumbnails whose surface color differs from the enclosing pane's background color.
    fn find_tinted_surface_box(&self, lx: usize, ly: usize, scope: LocalBox) -> Option<LocalBox> {
        if scope.width() < 40 || scope.height() < 32 {
            return None;
        }
        let pane_bg = self.estimate_pane_background(scope);
        let local_bg = self.estimate_local_flat_color(lx, ly, scope);
        if rgb_max_diff(local_bg, pane_bg) < SURFACE_BG_DIFF {
            return None;
        }

        // Tolerance scaled to avoid leaking into pane_bg while tolerating subtle gradients.
        let tol = (rgb_max_diff(local_bg, pane_bg) / 2).clamp(4, 18);
        let is_pane_bg = |c: [u8; 3]| -> bool { rgb_max_diff(c, pane_bg) <= tol.min(6) };
        let is_surface = |c: [u8; 3]| -> bool { rgb_max_diff(c, local_bg) <= tol };

        // Scan left/right from lx, skipping short text glyphs (up to 14px) inside the surface.
        let mut x_l = lx;
        let mut non_surf = 0usize;
        let mut x = lx;
        while x > scope.x0 {
            x -= 1;
            let c = self.rgb_at(x, ly);
            if is_pane_bg(c) {
                break;
            }
            if is_surface(c) {
                x_l = x;
                non_surf = 0;
            } else {
                non_surf += 1;
                if non_surf > 14 {
                    break;
                }
            }
        }
        let mut x_r = lx;
        non_surf = 0;
        x = lx;
        while x + 1 < scope.x1 {
            x += 1;
            let c = self.rgb_at(x, ly);
            if is_pane_bg(c) {
                break;
            }
            if is_surface(c) {
                x_r = x;
                non_surf = 0;
            } else {
                non_surf += 1;
                if non_surf > 14 {
                    break;
                }
            }
        }
        if x_r.saturating_sub(x_l) < MIN_BOX_W as usize {
            return None;
        }

        // Scan up/down across sample columns in [x_l..=x_r] to find exact top & bottom rows.
        let row_belongs_to_surface = |ry: usize| -> bool {
            let mut surf_hits = 0usize;
            let mut bg_hits = 0usize;
            let steps = 7usize;
            let span = (x_r - x_l).max(1);
            for i in 0..steps {
                let sx = x_l + (span * (i * 2 + 1)) / (steps * 2);
                let c = self.rgb_at(sx.min(scope.x1 - 1), ry);
                if is_surface(c) {
                    surf_hits += 1;
                } else if is_pane_bg(c) {
                    bg_hits += 1;
                }
            }
            surf_hits >= 2 && bg_hits <= 3
        };

        let mut y_t = ly;
        while y_t > scope.y0 && row_belongs_to_surface(y_t - 1) {
            y_t -= 1;
        }
        let mut y_b = ly;
        while y_b + 1 < scope.y1 && row_belongs_to_surface(y_b + 1) {
            y_b += 1;
        }

        let box_h = (y_b + 1).saturating_sub(y_t);
        if box_h < MIN_BOX_H as usize {
            return None;
        }

        // Refine horizontal bounds using multiple rows inside [y_t..=y_b] (handles rounded corners).
        let mid_y = (y_t + y_b) / 2;
        let mut ref_l = x_l;
        while ref_l > scope.x0 && !is_pane_bg(self.rgb_at(ref_l - 1, mid_y)) && is_surface(self.rgb_at(ref_l - 1, mid_y)) {
            ref_l -= 1;
        }
        let mut ref_r = x_r;
        while ref_r + 1 < scope.x1 && !is_pane_bg(self.rgb_at(ref_r + 1, mid_y)) && is_surface(self.rgb_at(ref_r + 1, mid_y)) {
            ref_r += 1;
        }

        let candidate = LocalBox::new(ref_l, y_t, (ref_r + 1).min(scope.x1), (y_b + 1).min(scope.y1));
        // Guard against matching the entire pane if pane_bg estimate happened to hit an accent.
        if candidate.width() * 100 >= scope.width() * 96
            && candidate.height() * 100 >= scope.height() * 96
        {
            return None;
        }
        Some(candidate)
    }

    /// Detects a clean borderless horizontal row strip (such as a sidebar menu item) bounded
    /// above and below by uniform background whitespace rows inside a narrow pane.
    fn find_whitespace_row_strip(&self, lx: usize, ly: usize, scope: LocalBox) -> Option<LocalBox> {
        let pad_x = 10usize.min(scope.width() / 6);
        let x0 = scope.x0 + pad_x;
        let x1 = scope.x1.saturating_sub(pad_x);
        if x1 <= x0 + 24 {
            return None;
        }
        let row_is_blank = |y: usize| -> bool {
            self.h_edge_count(y, x0, x1) <= 1 && self.row_v_activity(y, x0, x1) <= 1
        };
        if row_is_blank(ly) {
            return None;
        }

        let max_scan = 44usize;
        let mut top = None;
        let mut blank_run = 0usize;
        for y in (scope.y0.max(ly.saturating_sub(max_scan))..ly).rev() {
            if row_is_blank(y) {
                blank_run += 1;
                if blank_run >= 4 {
                    top = Some(y + 2);
                    break;
                }
            } else {
                blank_run = 0;
            }
        }
        let mut bot = None;
        blank_run = 0;
        for y in (ly + 1)..scope.y1.min(ly + max_scan) {
            if row_is_blank(y) {
                blank_run += 1;
                if blank_run >= 4 {
                    bot = Some(y.saturating_sub(2));
                    break;
                }
            } else {
                blank_run = 0;
            }
        }

        let (y_t, y_b) = (top?, bot?);
        let rh = y_b.saturating_sub(y_t);
        if (16..=68).contains(&rh) && lx >= scope.x0 && lx < scope.x1 {
            Some(LocalBox::new(scope.x0 + 4, y_t, scope.x1.saturating_sub(4), y_b))
        } else {
            None
        }
    }

    fn row_v_activity(&self, y: usize, x0: usize, x1: usize) -> usize {
        let row = y * self.w;
        let mut count = 0usize;
        for x in x0..x1 {
            if self.v_edge[row + x] >= STRONG_EDGE_THRESH {
                count += 1;
                if count > 2 {
                    break;
                }
            }
        }
        count
    }

    /// Estimates the dominant background color of `scope` from inset perimeter samples.
    fn estimate_pane_background(&self, scope: LocalBox) -> [u8; 3] {
        let mx = (scope.x0 + scope.x1) / 2;
        let my = (scope.y0 + scope.y1) / 2;
        let ix = 6usize.min(scope.width() / 4);
        let iy = 6usize.min(scope.height() / 4);
        let pts = [
            (scope.x0 + ix, scope.y0 + iy),
            (scope.x1.saturating_sub(ix + 1), scope.y0 + iy),
            (scope.x0 + ix, scope.y1.saturating_sub(iy + 1)),
            (scope.x1.saturating_sub(ix + 1), scope.y1.saturating_sub(iy + 1)),
            (mx, scope.y0 + iy),
            (mx, scope.y1.saturating_sub(iy + 1)),
            (scope.x0 + ix, my),
            (scope.x1.saturating_sub(ix + 1), my),
        ];
        let mut samples = Vec::with_capacity(pts.len());
        for (px, py) in pts {
            if px < self.w && py < self.h {
                samples.push(self.rgb_at(px, py));
            }
        }
        pick_medoid_rgb(&samples)
    }

    /// Samples the flattest (lowest-gradient) RGB pixel near `(lx, ly)` so hovering directly
    /// on top of a text glyph still recovers the surrounding button/pill/card surface color.
    fn estimate_local_flat_color(&self, lx: usize, ly: usize, scope: LocalBox) -> [u8; 3] {
        let offsets: [(isize, isize); 9] = [
            (0, 0),
            (-4, 0),
            (4, 0),
            (0, -4),
            (0, 4),
            (-8, -4),
            (8, -4),
            (-8, 4),
            (8, 4),
        ];
        let mut best_rgb = self.rgb_at(lx, ly);
        let mut best_grad = u16::MAX;
        for (dx, dy) in offsets {
            let nx = lx as isize + dx;
            let ny = ly as isize + dy;
            if nx < scope.x0 as isize
                || ny < scope.y0 as isize
                || nx >= scope.x1 as isize
                || ny >= scope.y1 as isize
            {
                continue;
            }
            let ux = nx as usize;
            let uy = ny as usize;
            let grad = u16::from(self.h_edge_at(ux, uy)) + u16::from(self.v_edge_at(ux, uy));
            if grad < best_grad {
                best_grad = grad;
                best_rgb = self.rgb_at(ux, uy);
            }
        }
        best_rgb
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LocalBox {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

impl LocalBox {
    fn new(x0: usize, y0: usize, x1: usize, y1: usize) -> Self {
        Self {
            x0,
            y0,
            x1: x1.max(x0),
            y1: y1.max(y0),
        }
    }

    fn width(self) -> usize {
        self.x1.saturating_sub(self.x0)
    }

    fn height(self) -> usize {
        self.y1.saturating_sub(self.y0)
    }

    fn area(self) -> usize {
        self.width().saturating_mul(self.height())
    }

    fn contains(self, x: usize, y: usize) -> bool {
        x >= self.x0 && y >= self.y0 && x < self.x1 && y < self.y1
    }
}

#[inline]
fn rgb_max_diff(a: [u8; 3], b: [u8; 3]) -> u8 {
    a[0].abs_diff(b[0])
        .max(a[1].abs_diff(b[1]))
        .max(a[2].abs_diff(b[2]))
}

#[inline]
fn rgb_max_diff_slice(a: &[u8], b: &[u8]) -> u8 {
    a[0].abs_diff(b[0])
        .max(a[1].abs_diff(b[1]))
        .max(a[2].abs_diff(b[2]))
}

fn pick_medoid_rgb(samples: &[[u8; 3]]) -> [u8; 3] {
    if samples.is_empty() {
        return [255, 255, 255];
    }
    let mut best = samples[0];
    let mut best_cost = u32::MAX;
    for &s in samples {
        let cost: u32 = samples.iter().map(|&o| u32::from(rgb_max_diff(s, o))).sum();
        if cost < best_cost {
            best_cost = cost;
            best = s;
        }
    }
    best
}
