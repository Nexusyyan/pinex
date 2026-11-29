//! Pixel magnifier loupe grid sampler and HEX/RGB/HSL color formatter.

use pinex_core::{ColorFormat, PointI32, RgbaBuffer};
use serde::{Deserialize, Serialize};

use crate::doc::ColorRgba;

/// Captured `grid_size x grid_size` neighborhood around a cursor pixel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MagnifierSample {
    pub center: PointI32,
    pub grid_size: usize,
    pub pixels: Vec<ColorRgba>,
    pub center_color: ColorRgba,
}

impl MagnifierSample {
    /// Reads the pixel at `(col, row)` inside the `grid_size x grid_size` grid.
    #[must_use]
    pub fn pixel_at(&self, col: usize, row: usize) -> Option<ColorRgba> {
        if col >= self.grid_size || row >= self.grid_size {
            return None;
        }
        self.pixels.get(row * self.grid_size + col).copied()
    }

    /// Formats the center pixel color according to `format`.
    #[must_use]
    pub fn format_center(&self, format: ColorFormat) -> String {
        MagnifierSampler::format_color(self.center_color, format)
    }
}

/// Stateless pixel sampler and color string formatter for the capture loupe HUD.
pub struct MagnifierSampler;

impl MagnifierSampler {
    /// Extracts a square `grid_size x grid_size` pixel neighborhood centered on `center`.
    ///
    /// Even grid sizes are rounded up to the next odd integer so `center` maps cleanly to the middle cell.
    /// Out-of-bounds pixels default to opaque black (`#000000`) to keep the loupe visually legible at screen edges.
    #[must_use]
    pub fn sample(image: &RgbaBuffer, center: PointI32, grid_size: usize) -> MagnifierSample {
        let size = match grid_size {
            0 => 1,
            n if n % 2 == 0 => n + 1,
            n => n,
        };
        let half = (size / 2) as i32;
        let mut pixels = Vec::with_capacity(size * size);

        for dy in -half..=half {
            for dx in -half..=half {
                let px = center.x.saturating_add(dx);
                let py = center.y.saturating_add(dy);
                let color = if px >= 0 && py >= 0 {
                    image
                        .get_pixel(px as u32, py as u32)
                        .map_or(ColorRgba::rgba(0, 0, 0, 255), |[r, g, b, a]| {
                            ColorRgba::rgba(r, g, b, a)
                        })
                } else {
                    ColorRgba::rgba(0, 0, 0, 255)
                };
                pixels.push(color);
            }
        }

        let center_idx = (size / 2) * size + (size / 2);
        let center_color = pixels[center_idx];
        MagnifierSample {
            center,
            grid_size: size,
            pixels,
            center_color,
        }
    }

    /// Formats a color as uppercase `#RRGGBB`.
    #[must_use]
    pub fn format_hex(color: ColorRgba) -> String {
        color.to_hex()
    }

    /// Formats a color as CSS `rgb(r, g, b)`.
    #[must_use]
    pub fn format_rgb(color: ColorRgba) -> String {
        format!("rgb({}, {}, {})", color.r, color.g, color.b)
    }

    /// Formats a color as CSS `hsl(h, s%, l%)`.
    #[must_use]
    pub fn format_hsl(color: ColorRgba) -> String {
        let (h, s, l) = rgb_to_hsl(color.r, color.g, color.b);
        format!("hsl({h}, {s}%, {l}%)")
    }

    /// Formats a color using the configured [`ColorFormat`].
    #[must_use]
    pub fn format_color(color: ColorRgba, format: ColorFormat) -> String {
        match format {
            ColorFormat::Hex => Self::format_hex(color),
            ColorFormat::Rgb => Self::format_rgb(color),
            ColorFormat::Hsl => Self::format_hsl(color),
        }
    }
}

/// Converts 8-bit sRGB channels to integer `(hue 0..360, saturation 0..=100, lightness 0..=100)`.
#[must_use]
pub fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (u16, u8, u8) {
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;

    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;
    let l = (max + min) * 0.5;

    let (h, s) = if delta <= 1e-6 {
        (0.0, 0.0)
    } else {
        let sat = delta / (1.0 - (2.0 * l - 1.0).abs());
        let mut hue = if (max - rf).abs() <= 1e-6 {
            ((gf - bf) / delta).rem_euclid(6.0)
        } else if (max - gf).abs() <= 1e-6 {
            (bf - rf) / delta + 2.0
        } else {
            (rf - gf) / delta + 4.0
        };
        hue *= 60.0;
        if hue < 0.0 {
            hue += 360.0;
        }
        (hue, sat)
    };

    let h_deg = (h.round() as u16) % 360;
    let s_pct = (s * 100.0).round().clamp(0.0, 100.0) as u8;
    let l_pct = (l * 100.0).round().clamp(0.0, 100.0) as u8;
    (h_deg, s_pct, l_pct)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampler_extracts_grid_and_handles_edges() {
        let mut img = RgbaBuffer::new_solid(10, 10, [10, 20, 30, 255]).unwrap();
        img.set_pixel(0, 0, [0, 103, 192, 255]);
        img.set_pixel(1, 0, [96, 205, 255, 255]);

        let sample = MagnifierSampler::sample(&img, PointI32::new(0, 0), 5);
        assert_eq!(sample.grid_size, 5);
        assert_eq!(sample.pixels.len(), 25);
        assert_eq!(sample.center_color, ColorRgba::rgb(0, 103, 192));
        // Out-of-bounds top-left is black, immediate right is pixel (1, 0).
        assert_eq!(sample.pixel_at(0, 0), Some(ColorRgba::rgba(0, 0, 0, 255)));
        assert_eq!(sample.pixel_at(3, 2), Some(ColorRgba::rgb(96, 205, 255)));
    }

    #[test]
    fn formats_hex_rgb_and_hsl_accurately() {
        let fluent = ColorRgba::rgb(0, 103, 192);
        assert_eq!(MagnifierSampler::format_hex(fluent), "#0067C0");
        assert_eq!(MagnifierSampler::format_rgb(fluent), "rgb(0, 103, 192)");
        assert_eq!(MagnifierSampler::format_hsl(fluent), "hsl(208, 100%, 38%)");

        assert_eq!(rgb_to_hsl(255, 0, 0), (0, 100, 50));
        assert_eq!(rgb_to_hsl(0, 255, 0), (120, 100, 50));
        assert_eq!(rgb_to_hsl(0, 0, 255), (240, 100, 50));
        assert_eq!(rgb_to_hsl(128, 128, 128), (0, 0, 50));
    }
}
