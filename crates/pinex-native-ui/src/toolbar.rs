//! Floating HUD toolbar layout engine, hit-testing, bilingual labels, and OS theme palettes.

use std::sync::OnceLock;

use pinex_canvas::doc::{AnnotationTool, ColorRgba};
use pinex_core::geometry::{PointI32, RectI32};
use serde::{Deserialize, Serialize};

const RAW_HUD_LABELS_JSON: &str = include_str!("hud_labels.json");

/// Active visual theme mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UiTheme {
    #[default]
    Light,
    Dark,
}

/// Target desktop platform chrome aesthetic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UiPlatform {
    #[cfg_attr(target_os = "macos", default)]
    MacOs,
    #[cfg_attr(not(target_os = "macos"), default)]
    Windows,
}

/// Supported UI locales for bilingual HUD overlays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UiLocale {
    #[default]
    En,
    ZhCn,
}

impl UiLocale {
    /// Resolves a locale tag from `AppConfig::language` ("en", "zh-CN", "auto").
    pub fn from_tag(tag: &str) -> Self {
        let lower = tag.trim().to_ascii_lowercase();
        if lower.starts_with("zh") {
            Self::ZhCn
        } else {
            Self::En
        }
    }
}

/// Bilingual HUD strings loaded from embedded UTF-8 JSON.
#[derive(Debug, Clone, Deserialize)]
pub struct HudLabels {
    pub tool_rect: String,
    pub tool_ellipse: String,
    pub tool_arrow: String,
    pub tool_line: String,
    pub tool_freehand: String,
    pub tool_highlighter: String,
    pub tool_step_badge: String,
    pub tool_text: String,
    pub tool_mosaic: String,
    pub tool_blur: String,
    pub action_undo: String,
    pub action_redo: String,
    pub action_ocr: String,
    pub action_scroll: String,
    pub action_record: String,
    pub action_pin: String,
    pub action_save: String,
    pub action_copy: String,
    pub action_cancel: String,
    pub pin_copy: String,
    pub pin_save: String,
    pub pin_annotate: String,
    pub pin_ocr: String,
    pub pin_opacity: String,
    pub pin_click_through: String,
    pub pin_rotate_cw: String,
    pub pin_flip_h: String,
    pub pin_flip_v: String,
    pub pin_collapse: String,
    pub pin_close: String,
    pub pin_close_all: String,
    pub hint_copy_color: String,
    pub hint_click_through: String,
}

#[derive(Debug, Deserialize)]
struct HudLabelsBundle {
    en: HudLabels,
    #[serde(rename = "zh-CN")]
    zh_cn: HudLabels,
}

fn hud_labels_bundle() -> &'static HudLabelsBundle {
    static BUNDLE: OnceLock<HudLabelsBundle> = OnceLock::new();
    BUNDLE.get_or_init(|| {
        serde_json::from_str(RAW_HUD_LABELS_JSON).expect("embedded hud_labels.json must be valid")
    })
}

/// Returns the static bilingual HUD label table for `locale`.
pub fn hud_labels(locale: UiLocale) -> &'static HudLabels {
    let bundle = hud_labels_bundle();
    match locale {
        UiLocale::En => &bundle.en,
        UiLocale::ZhCn => &bundle.zh_cn,
    }
}

/// OS-native HUD color and radius palette.
///
/// Windows honors the locked `02-fluent-win11` preset (`#0067c0` / `#60cdff` on `#0a0a0a`,
/// `4px` controls, `8px` container, directional bottom stroke).
/// macOS pairs native `NSVisualEffectMaterial::HUDWindow` vibrancy with Apple accent tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HudPalette {
    pub accent: ColorRgba,
    pub on_accent: ColorRgba,
    pub surface: ColorRgba,
    pub surface_hover: ColorRgba,
    pub border: ColorRgba,
    pub bottom_stroke: ColorRgba,
    pub ink: ColorRgba,
    pub muted: ColorRgba,
    pub scrim: ColorRgba,
    pub selection_border: ColorRgba,
    pub danger: ColorRgba,
    pub control_radius: u32,
    pub container_radius: u32,
}

impl HudPalette {
    /// Returns the OS- and theme-appropriate HUD palette.
    pub fn for_platform(platform: UiPlatform, theme: UiTheme) -> Self {
        match (platform, theme) {
            // Windows 11 Fluent Light (02-fluent-win11)
            (UiPlatform::Windows, UiTheme::Light) => Self {
                accent: ColorRgba::rgba(0x00, 0x67, 0xC0, 0xFF),
                on_accent: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0xFF),
                surface: ColorRgba::rgba(0xFB, 0xFB, 0xFB, 0xEB),
                surface_hover: ColorRgba::rgba(0xF0, 0xF0, 0xF0, 0xFF),
                border: ColorRgba::rgba(0xE0, 0xE0, 0xE0, 0xFF),
                bottom_stroke: ColorRgba::rgba(0xC2, 0xC2, 0xC2, 0xFF),
                ink: ColorRgba::rgba(0x1A, 0x1A, 0x1A, 0xFF),
                muted: ColorRgba::rgba(0x5C, 0x5C, 0x5C, 0xFF),
                scrim: ColorRgba::rgba(0x00, 0x00, 0x00, 0x73),
                selection_border: ColorRgba::rgba(0x00, 0x67, 0xC0, 0xFF),
                danger: ColorRgba::rgba(0xC4, 0x2B, 0x1C, 0xFF),
                control_radius: 4,
                container_radius: 8,
            },
            // Windows 11 Fluent Dark (02-fluent-win11: #60cdff strictly paired with #0a0a0a ink)
            (UiPlatform::Windows, UiTheme::Dark) => Self {
                accent: ColorRgba::rgba(0x60, 0xCD, 0xFF, 0xFF),
                on_accent: ColorRgba::rgba(0x0A, 0x0A, 0x0A, 0xFF),
                surface: ColorRgba::rgba(0x2B, 0x2B, 0x2B, 0xEC),
                surface_hover: ColorRgba::rgba(0x3A, 0x3A, 0x3A, 0xFF),
                border: ColorRgba::rgba(0x42, 0x42, 0x42, 0xFF),
                bottom_stroke: ColorRgba::rgba(0x1A, 0x1A, 0x1A, 0xFF),
                ink: ColorRgba::rgba(0xF5, 0xF5, 0xF5, 0xFF),
                muted: ColorRgba::rgba(0xA8, 0xA8, 0xA8, 0xFF),
                scrim: ColorRgba::rgba(0x00, 0x00, 0x00, 0x80),
                selection_border: ColorRgba::rgba(0x60, 0xCD, 0xFF, 0xFF),
                danger: ColorRgba::rgba(0xFF, 0x99, 0xA4, 0xFF),
                control_radius: 4,
                container_radius: 8,
            },
            // macOS Light Vibrancy HUD
            (UiPlatform::MacOs, UiTheme::Light) => Self {
                accent: ColorRgba::rgba(0x00, 0x7A, 0xFF, 0xFF),
                on_accent: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0xFF),
                surface: ColorRgba::rgba(0xF6, 0xF6, 0xF8, 0xD8),
                surface_hover: ColorRgba::rgba(0xE6, 0xE8, 0xEC, 0xE6),
                border: ColorRgba::rgba(0x00, 0x00, 0x00, 0x20),
                bottom_stroke: ColorRgba::rgba(0x00, 0x00, 0x00, 0x2E),
                ink: ColorRgba::rgba(0x1D, 0x1D, 0x1F, 0xFF),
                muted: ColorRgba::rgba(0x6E, 0x6E, 0x73, 0xFF),
                scrim: ColorRgba::rgba(0x00, 0x00, 0x00, 0x6E),
                selection_border: ColorRgba::rgba(0x00, 0x7A, 0xFF, 0xFF),
                danger: ColorRgba::rgba(0xFF, 0x3B, 0x30, 0xFF),
                control_radius: 6,
                container_radius: 10,
            },
            // macOS Dark Vibrancy HUD
            (UiPlatform::MacOs, UiTheme::Dark) => Self {
                accent: ColorRgba::rgba(0x0A, 0x84, 0xFF, 0xFF),
                on_accent: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0xFF),
                surface: ColorRgba::rgba(0x1E, 0x1E, 0x22, 0xDC),
                surface_hover: ColorRgba::rgba(0x32, 0x32, 0x38, 0xE6),
                border: ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0x22),
                bottom_stroke: ColorRgba::rgba(0x00, 0x00, 0x00, 0x55),
                ink: ColorRgba::rgba(0xF5, 0xF5, 0xF7, 0xFF),
                muted: ColorRgba::rgba(0xA1, 0xA1, 0xA6, 0xFF),
                scrim: ColorRgba::rgba(0x00, 0x00, 0x00, 0x7C),
                selection_border: ColorRgba::rgba(0x0A, 0x84, 0xFF, 0xFF),
                danger: ColorRgba::rgba(0xFF, 0x45, 0x3A, 0xFF),
                control_radius: 6,
                container_radius: 10,
            },
        }
    }
}

/// Action triggered by clicking a floating toolbar button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarAction {
    SelectTool(AnnotationTool),
    Undo,
    Redo,
    Ocr,
    ScrollCapture,
    Record,
    Pin,
    Save,
    Copy,
    Cancel,
}

/// Option selectable from the secondary style bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StyleOption {
    StrokeWidth(f32),
    Color(ColorRgba),
    MosaicBlockSize(u32),
    BlurSigma(f32),
}

/// Where the floating toolbar was anchored relative to the selection rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarPlacement {
    BelowSelection,
    AboveSelection,
    InsideBottomRight,
}

/// Computed clickable button rectangle on the main floating toolbar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolbarButton {
    pub action: ToolbarAction,
    pub rect: RectI32,
    pub label: String,
    pub shortcut: &'static str,
    pub active: bool,
    pub enabled: bool,
    pub primary: bool,
}

/// Computed floating main toolbar + optional secondary style bar layout.
#[derive(Debug, Clone)]
pub struct ToolbarLayout {
    pub main_bar: RectI32,
    pub style_bar: Option<RectI32>,
    pub buttons: Vec<ToolbarButton>,
    pub style_swatches: Vec<(RectI32, StyleOption)>,
    pub placement: ToolbarPlacement,
}

const BAR_HEIGHT: i32 = 40;
const STYLE_BAR_HEIGHT: i32 = 34;
const BAR_GAP: i32 = 8;
const STYLE_GAP: i32 = 6;
const BAR_PAD_X: i32 = 8;
const BTN_SIZE: i32 = 32;
const BTN_GAP: i32 = 4;
const SEP_WIDTH: i32 = 9;
const SCREEN_MARGIN: i32 = 8;

/// Standard color swatches offered in the secondary style bar.
pub const DEFAULT_SWATCH_COLORS: [ColorRgba; 7] = [
    ColorRgba { r: 0xE5, g: 0x39, b: 0x35, a: 0xFF }, // Red
    ColorRgba { r: 0xFB, g: 0x8C, b: 0x00, a: 0xFF }, // Orange
    ColorRgba { r: 0xFD, g: 0xD8, b: 0x35, a: 0xFF }, // Yellow
    ColorRgba { r: 0x43, g: 0xA0, b: 0x47, a: 0xFF }, // Green
    ColorRgba { r: 0x00, g: 0x67, b: 0xC0, a: 0xFF }, // Fluent Blue
    ColorRgba { r: 0x8E, g: 0x24, b: 0xAA, a: 0xFF }, // Purple
    ColorRgba { r: 0x1A, g: 0x1A, b: 0x1A, a: 0xFF }, // Charcoal
];

impl ToolbarLayout {
    /// Computes the floating toolbar and secondary style bar rectangles, automatically
    /// flipping above or inside the selection when near screen edges.
    pub fn compute(
        selection: RectI32,
        screen_bounds: RectI32,
        active_tool: AnnotationTool,
        can_undo: bool,
        can_redo: bool,
        locale: UiLocale,
    ) -> Self {
        let labels = hud_labels(locale);
        let specs: Vec<(ToolbarAction, &str, &'static str, bool, bool, bool)> = vec![
            (ToolbarAction::SelectTool(AnnotationTool::Rect), &labels.tool_rect, "1", active_tool == AnnotationTool::Rect, true, false),
            (ToolbarAction::SelectTool(AnnotationTool::Ellipse), &labels.tool_ellipse, "2", active_tool == AnnotationTool::Ellipse, true, false),
            (ToolbarAction::SelectTool(AnnotationTool::Arrow), &labels.tool_arrow, "3", active_tool == AnnotationTool::Arrow, true, false),
            (ToolbarAction::SelectTool(AnnotationTool::Line), &labels.tool_line, "4", active_tool == AnnotationTool::Line, true, false),
            (ToolbarAction::SelectTool(AnnotationTool::Freehand), &labels.tool_freehand, "5", active_tool == AnnotationTool::Freehand, true, false),
            (ToolbarAction::SelectTool(AnnotationTool::Highlighter), &labels.tool_highlighter, "6", active_tool == AnnotationTool::Highlighter, true, false),
            (ToolbarAction::SelectTool(AnnotationTool::Text), &labels.tool_text, "7", active_tool == AnnotationTool::Text, true, false),
            (ToolbarAction::SelectTool(AnnotationTool::Mosaic), &labels.tool_mosaic, "8", active_tool == AnnotationTool::Mosaic, true, false),
            (ToolbarAction::SelectTool(AnnotationTool::Blur), &labels.tool_blur, "9", active_tool == AnnotationTool::Blur, true, false),
            (ToolbarAction::SelectTool(AnnotationTool::StepBadge), &labels.tool_step_badge, "0", active_tool == AnnotationTool::StepBadge, true, false),
            (ToolbarAction::Undo, &labels.action_undo, "Ctrl+Z", false, can_undo, false),
            (ToolbarAction::Redo, &labels.action_redo, "Ctrl+Shift+Z", false, can_redo, false),
            (ToolbarAction::Ocr, &labels.action_ocr, "O", false, true, false),
            (ToolbarAction::ScrollCapture, &labels.action_scroll, "", false, true, false),
            (ToolbarAction::Record, &labels.action_record, "", false, true, false),
            (ToolbarAction::Pin, &labels.action_pin, "P", false, true, false),
            (ToolbarAction::Save, &labels.action_save, "S", false, true, false),
            (ToolbarAction::Cancel, &labels.action_cancel, "Esc", false, true, false),
            (ToolbarAction::Copy, &labels.action_copy, "Enter", false, true, true),
        ];

        // 2 visual separators: after StepBadge (idx 10) and after Redo (idx 12).
        let num_buttons = specs.len() as i32;
        let main_w = BAR_PAD_X * 2 + num_buttons * BTN_SIZE + (num_buttons - 1) * BTN_GAP + SEP_WIDTH * 2;
        let show_style = !matches!(active_tool, AnnotationTool::Select);
        let total_stack_h = if show_style {
            BAR_HEIGHT + STYLE_GAP + STYLE_BAR_HEIGHT
        } else {
            BAR_HEIGHT
        };

        let screen_right = screen_bounds.x + screen_bounds.width;
        let screen_bottom = screen_bounds.y + screen_bounds.height;

        let below_y = selection.y + selection.height + BAR_GAP;
        let above_y = selection.y - BAR_GAP - total_stack_h;

        let (placement, main_y) = if below_y + total_stack_h <= screen_bottom - SCREEN_MARGIN {
            (ToolbarPlacement::BelowSelection, below_y)
        } else if above_y >= screen_bounds.y + SCREEN_MARGIN {
            let y = if show_style {
                above_y + STYLE_BAR_HEIGHT + STYLE_GAP
            } else {
                above_y
            };
            (ToolbarPlacement::AboveSelection, y)
        } else {
            let inside_bottom = (selection.y + selection.height - 12 - BAR_HEIGHT)
                .clamp(screen_bounds.y + SCREEN_MARGIN, screen_bottom - SCREEN_MARGIN - BAR_HEIGHT);
            (ToolbarPlacement::InsideBottomRight, inside_bottom)
        };

        let ideal_x = selection.x + selection.width - main_w;
        let min_x = screen_bounds.x + SCREEN_MARGIN;
        let max_x = (screen_right - SCREEN_MARGIN - main_w).max(min_x);
        let main_x = ideal_x.clamp(min_x, max_x);
        let main_bar = RectI32::new(main_x, main_y, main_w, BAR_HEIGHT);

        let mut buttons = Vec::with_capacity(specs.len());
        let mut cursor_x = main_bar.x + BAR_PAD_X;
        let btn_y = main_bar.y + (BAR_HEIGHT - BTN_SIZE) / 2;

        for (idx, (action, label, shortcut, active, enabled, primary)) in
            specs.into_iter().enumerate()
        {
            if idx == 10 || idx == 12 {
                cursor_x += SEP_WIDTH;
            }
            buttons.push(ToolbarButton {
                action,
                rect: RectI32::new(cursor_x, btn_y, BTN_SIZE, BTN_SIZE),
                label: label.to_string(),
                shortcut,
                active,
                enabled,
                primary,
            });
            cursor_x += BTN_SIZE + BTN_GAP;
        }

        let (style_bar, style_swatches) = if show_style {
            let style_w = match active_tool {
                AnnotationTool::Mosaic | AnnotationTool::Blur => 146,
                _ => 266,
            };
            let style_x = main_bar.x.clamp(min_x, (screen_right - SCREEN_MARGIN - style_w).max(min_x));
            let style_y = match placement {
                ToolbarPlacement::BelowSelection => main_bar.y + BAR_HEIGHT + STYLE_GAP,
                ToolbarPlacement::AboveSelection | ToolbarPlacement::InsideBottomRight => {
                    (main_bar.y - STYLE_GAP - STYLE_BAR_HEIGHT).max(screen_bounds.y + SCREEN_MARGIN)
                }
            };
            let bar = RectI32::new(style_x, style_y, style_w, STYLE_BAR_HEIGHT);
            let mut swatches = Vec::new();
            let mut sx = bar.x + 8;
            let sy = bar.y + 6;
            let sy_color = bar.y + 7;

            match active_tool {
                AnnotationTool::Mosaic => {
                    for &block in &[8_u32, 12, 18, 26] {
                        swatches.push((RectI32::new(sx, sy, 28, 22), StyleOption::MosaicBlockSize(block)));
                        sx += 34;
                    }
                }
                AnnotationTool::Blur => {
                    for &sigma in &[2.0_f32, 4.0, 7.0, 12.0] {
                        swatches.push((RectI32::new(sx, sy, 28, 22), StyleOption::BlurSigma(sigma)));
                        sx += 34;
                    }
                }
                _ => {
                    for &w in &[2.0_f32, 4.0, 7.0] {
                        swatches.push((RectI32::new(sx, sy, 22, 22), StyleOption::StrokeWidth(w)));
                        sx += 26;
                    }
                    sx += 8;
                    for color in DEFAULT_SWATCH_COLORS {
                        swatches.push((RectI32::new(sx, sy_color, 20, 20), StyleOption::Color(color)));
                        sx += 24;
                    }
                }
            }
            (Some(bar), swatches)
        } else {
            (None, Vec::new())
        };

        Self {
            main_bar,
            style_bar,
            buttons,
            style_swatches,
            placement,
        }
    }

    /// Hit-tests the main floating toolbar buttons at logical point `pt`.
    pub fn hit_test(&self, pt: PointI32) -> Option<ToolbarAction> {
        self.buttons
            .iter()
            .find(|b| b.enabled && rect_contains(&b.rect, pt))
            .map(|b| b.action)
    }

    /// Hit-tests the secondary style bar options at logical point `pt`.
    pub fn hit_test_style(&self, pt: PointI32) -> Option<StyleOption> {
        self.style_swatches
            .iter()
            .find(|(rect, _)| rect_contains(rect, pt))
            .map(|(_, opt)| *opt)
    }

    /// Returns true if `pt` falls inside either the main bar or the secondary style bar.
    pub fn contains_point(&self, pt: PointI32) -> bool {
        rect_contains(&self.main_bar, pt)
            || self
                .style_bar
                .as_ref()
                .is_some_and(|bar| rect_contains(bar, pt))
    }
}

fn rect_contains(rect: &RectI32, pt: PointI32) -> bool {
    pt.x >= rect.x
        && pt.y >= rect.y
        && pt.x < rect.x + rect.width
        && pt.y < rect.y + rect.height
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilingual_hud_labels_load_cleanly_for_en_and_zh() {
        let en = hud_labels(UiLocale::En);
        let zh = hud_labels(UiLocale::ZhCn);
        assert_eq!(en.action_copy, "Copy");
        assert_eq!(en.action_pin, "Pin");
        assert!(!zh.action_copy.is_empty());
        assert_ne!(zh.action_copy, en.action_copy);
        assert!(!zh.pin_click_through.is_empty());
    }

    #[test]
    fn fluent_dark_accent_uses_sky_on_dark_ink() {
        let dark = HudPalette::for_platform(UiPlatform::Windows, UiTheme::Dark);
        assert_eq!(dark.accent, ColorRgba::rgba(0x60, 0xCD, 0xFF, 0xFF));
        assert_eq!(dark.on_accent, ColorRgba::rgba(0x0A, 0x0A, 0x0A, 0xFF));
        assert_eq!(dark.control_radius, 4);
        assert_eq!(dark.container_radius, 8);

        let light = HudPalette::for_platform(UiPlatform::Windows, UiTheme::Light);
        assert_eq!(light.accent, ColorRgba::rgba(0x00, 0x67, 0xC0, 0xFF));
        assert_eq!(light.on_accent, ColorRgba::rgba(0xFF, 0xFF, 0xFF, 0xFF));
    }

    #[test]
    fn toolbar_auto_flips_below_above_and_inside_screen_edges() {
        let screen = RectI32::new(0, 0, 1920, 1080);

        // Normal center selection -> BelowSelection
        let below = ToolbarLayout::compute(
            RectI32::new(400, 300, 600, 300),
            screen,
            AnnotationTool::Rect,
            true,
            false,
            UiLocale::En,
        );
        assert_eq!(below.placement, ToolbarPlacement::BelowSelection);
        assert!(below.main_bar.y > 600);
        assert!(below.style_bar.is_some());

        // Selection touching bottom edge -> AboveSelection
        let above = ToolbarLayout::compute(
            RectI32::new(400, 750, 600, 320),
            screen,
            AnnotationTool::Rect,
            true,
            false,
            UiLocale::En,
        );
        assert_eq!(above.placement, ToolbarPlacement::AboveSelection);
        assert!(above.main_bar.y + above.main_bar.height <= 750);

        // Fullscreen selection -> InsideBottomRight
        let inside = ToolbarLayout::compute(
            screen,
            screen,
            AnnotationTool::Select,
            false,
            false,
            UiLocale::ZhCn,
        );
        assert_eq!(inside.placement, ToolbarPlacement::InsideBottomRight);
        assert!(inside.main_bar.y + inside.main_bar.height <= screen.height);
        assert!(inside.style_bar.is_none());
    }

    #[test]
    fn toolbar_hit_testing_matches_button_and_style_rects() {
        let screen = RectI32::new(0, 0, 1920, 1080);
        let layout = ToolbarLayout::compute(
            RectI32::new(200, 200, 800, 400),
            screen,
            AnnotationTool::Arrow,
            true,
            true,
            UiLocale::En,
        );

        let copy_btn = layout
            .buttons
            .iter()
            .find(|b| b.action == ToolbarAction::Copy)
            .expect("copy button exists");
        let hit = layout.hit_test(PointI32::new(copy_btn.rect.x + 4, copy_btn.rect.y + 4));
        assert_eq!(hit, Some(ToolbarAction::Copy));

        let (swatch_rect, expected_opt) = layout.style_swatches[0];
        let style_hit = layout.hit_test_style(PointI32::new(swatch_rect.x + 2, swatch_rect.y + 2));
        assert_eq!(style_hit, Some(expected_opt));
    }
}
