//! Lazy-initialized cosmic-text typography engine (0 MB idle font allocation).

use std::sync::{Mutex, OnceLock};

use cosmic_text::{Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache};
use prtsc_core::RectI32;
use tiny_skia::PixmapMut;

use crate::doc::{ColorRgba, PointF32};

struct LazyTextEngine {
    font_system: FontSystem,
    swash_cache: SwashCache,
}

static TEXT_ENGINE: OnceLock<Mutex<LazyTextEngine>> = OnceLock::new();

/// Returns true only after at least one text or step-badge rendering call initialized fonts.
/// Remains `false` at application startup and while only geometric/mosaic/blur tools are used.
#[must_use]
pub fn is_font_system_initialized() -> bool {
    TEXT_ENGINE.get().is_some()
}

fn with_text_engine<R>(f: impl FnOnce(&mut LazyTextEngine) -> R) -> R {
    let lock = TEXT_ENGINE.get_or_init(|| {
        Mutex::new(LazyTextEngine {
            font_system: FontSystem::new(),
            swash_cache: SwashCache::new(),
        })
    });
    let mut guard = match lock.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    f(&mut guard)
}

/// Measures rendered text width and height in pixels.
#[must_use]
pub fn measure_text(text: &str, font_size: f32, max_width: Option<f32>) -> (f32, f32) {
    if text.is_empty() {
        return (0.0, 0.0);
    }
    let font_size = font_size.clamp(6.0, 256.0);
    let line_height = (font_size * 1.3).max(font_size + 2.0);

    with_text_engine(|engine| {
        if engine.font_system.db().is_empty() {
            return fallback_measure_ascii(text, font_size);
        }

        let mut buffer = Buffer::new(&mut engine.font_system, Metrics::new(font_size, line_height));
        buffer.set_size(&mut engine.font_system, max_width, None);
        buffer.set_text(
            &mut engine.font_system,
            text,
            Attrs::new().family(Family::SansSerif),
            Shaping::Advanced,
        );
        buffer.shape_until_scroll(&mut engine.font_system, false);

        let mut width: f32 = 0.0;
        let mut lines: usize = 0;
        for run in buffer.layout_runs() {
            width = width.max(run.line_w);
            lines += 1;
        }
        let height = (lines.max(1) as f32) * line_height;
        (width.ceil(), height.ceil())
    })
}

/// Renders UTF-8 text (CJK + Latin) onto a premultiplied [`tiny_skia::PixmapMut`] at `origin`.
pub fn draw_text(
    pixmap: &mut PixmapMut<'_>,
    origin: PointF32,
    text: &str,
    font_size: f32,
    max_width: Option<f32>,
    color: ColorRgba,
) -> RectI32 {
    if text.is_empty() || color.a == 0 {
        return RectI32::new(origin.x.floor() as i32, origin.y.floor() as i32, 0, 0);
    }
    let font_size = font_size.clamp(6.0, 256.0);
    let line_height = (font_size * 1.3).max(font_size + 2.0);
    let ox = origin.x.round() as i32;
    let oy = origin.y.round() as i32;

    with_text_engine(|engine| {
        if engine.font_system.db().is_empty() {
            return draw_fallback_ascii(pixmap, ox, oy, text, font_size, color);
        }

        let mut buffer = Buffer::new(&mut engine.font_system, Metrics::new(font_size, line_height));
        buffer.set_size(&mut engine.font_system, max_width, None);
        buffer.set_text(
            &mut engine.font_system,
            text,
            Attrs::new().family(Family::SansSerif),
            Shaping::Advanced,
        );
        buffer.shape_until_scroll(&mut engine.font_system, false);

        let mut max_w: f32 = 0.0;
        let mut lines: usize = 0;
        for run in buffer.layout_runs() {
            max_w = max_w.max(run.line_w);
            lines += 1;
        }

        let fg = Color::rgba(color.r, color.g, color.b, color.a);
        buffer.draw(
            &mut engine.font_system,
            &mut engine.swash_cache,
            fg,
            |gx, gy, w, h, glyph_color| {
                let alpha = glyph_color.a();
                if alpha == 0 || w == 0 || h == 0 {
                    return;
                }
                let src = ColorRgba::rgba(
                    glyph_color.r(),
                    glyph_color.g(),
                    glyph_color.b(),
                    alpha,
                );
                for dy in 0..(h as i32) {
                    for dx in 0..(w as i32) {
                        blend_premul_pixel(pixmap, ox + gx + dx, oy + gy + dy, src);
                    }
                }
            },
        );

        RectI32::new(
            ox,
            oy,
            max_w.ceil().max(1.0) as i32,
            ((lines.max(1) as f32) * line_height).ceil() as i32,
        )
    })
}

/// Renders text centered horizontally and vertically around `center` (used by step badges).
pub fn draw_text_centered(
    pixmap: &mut PixmapMut<'_>,
    center: PointF32,
    text: &str,
    font_size: f32,
    color: ColorRgba,
) {
    let (w, h) = measure_text(text, font_size, None);
    let origin = PointF32::new(center.x - w * 0.5, center.y - h * 0.5);
    let _ = draw_text(pixmap, origin, text, font_size, None, color);
}

fn blend_premul_pixel(pixmap: &mut PixmapMut<'_>, x: i32, y: i32, src: ColorRgba) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    if x < 0 || y < 0 || x >= pw || y >= ph || src.a == 0 {
        return;
    }

    let idx = ((y as usize) * (pw as usize) + (x as usize)) * 4;
    let data = pixmap.data_mut();
    let sa = u32::from(src.a);
    let sr_p = (u32::from(src.r) * sa + 127) / 255;
    let sg_p = (u32::from(src.g) * sa + 127) / 255;
    let sb_p = (u32::from(src.b) * sa + 127) / 255;
    let inv_sa = 255 - sa;

    let dr = u32::from(data[idx]);
    let dg = u32::from(data[idx + 1]);
    let db = u32::from(data[idx + 2]);
    let da = u32::from(data[idx + 3]);

    data[idx] = (sr_p + (dr * inv_sa + 127) / 255).min(255) as u8;
    data[idx + 1] = (sg_p + (dg * inv_sa + 127) / 255).min(255) as u8;
    data[idx + 2] = (sb_p + (db * inv_sa + 127) / 255).min(255) as u8;
    data[idx + 3] = (sa + (da * inv_sa + 127) / 255).min(255) as u8;
}

/// Minimal 5x7 fallback bitmap glyphs used only on minimal headless hosts without any installed fonts.
fn fallback_measure_ascii(text: &str, font_size: f32) -> (f32, f32) {
    let scale = (font_size / 7.0).max(1.0);
    let lines = text.lines().count().max(1) as f32;
    let max_cols = text.lines().map(|l| l.chars().count()).max().unwrap_or(0) as f32;
    ((max_cols * 6.0 * scale).ceil(), (lines * 9.0 * scale).ceil())
}

fn draw_fallback_ascii(
    pixmap: &mut PixmapMut<'_>,
    ox: i32,
    oy: i32,
    text: &str,
    font_size: f32,
    color: ColorRgba,
) -> RectI32 {
    let scale = (font_size / 7.0).round().max(1.0) as i32;
    let mut cursor_x = ox;
    let mut cursor_y = oy;
    let mut max_x = ox;

    for ch in text.chars() {
        if ch == '\n' {
            cursor_x = ox;
            cursor_y += 9 * scale;
            continue;
        }
        let bitmap = fallback_glyph_5x7(ch);
        for (row_idx, &row_bits) in bitmap.iter().enumerate() {
            for col_idx in 0..5 {
                if (row_bits & (1 << (4 - col_idx))) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            blend_premul_pixel(
                                pixmap,
                                cursor_x + col_idx * scale + sx,
                                cursor_y + (row_idx as i32) * scale + sy,
                                color,
                            );
                        }
                    }
                }
            }
        }
        cursor_x += 6 * scale;
        max_x = max_x.max(cursor_x);
    }

    RectI32::new(ox, oy, (max_x - ox).max(0), (cursor_y - oy) + 7 * scale)
}

fn fallback_glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        ' ' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        _ => [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::Pixmap;

    #[test]
    fn renders_latin_and_cjk_text_lazily() {
        let mut pixmap = Pixmap::new(240, 80).unwrap();
        let mut view = pixmap.as_mut();
        // Pure 7-bit ASCII source literal encoding "Hello" + CJK characters ("ZhongWen").
        let sample = "Hello \u{4E2D}\u{6587} 123";
        let bounds = draw_text(
            &mut view,
            PointF32::new(8.0, 12.0),
            sample,
            20.0,
            Some(220.0),
            ColorRgba::BLACK,
        );
        assert!(is_font_system_initialized());
        assert!(bounds.width > 0);
        assert!(bounds.height > 0);
        let non_zero_pixels = pixmap
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[3] > 0)
            .count();
        assert!(non_zero_pixels > 20, "expected rasterized glyph pixels");
    }
}
