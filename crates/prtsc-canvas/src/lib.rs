//! Vector annotation engine, full-DPI renderer, lazy text engine, and magnifier loupe.

pub mod doc;
pub mod error;
pub mod loupe;
pub mod render;
pub mod text;

pub use doc::{
    AnnotationDoc, AnnotationId, AnnotationOp, AnnotationTool, ColorRgba, CommandStack,
    DocCommand, PointF32, ToolStyle,
};
pub use error::{CanvasError, CanvasResult};
pub use loupe::{MagnifierSample, MagnifierSampler, rgb_to_hsl};
pub use render::{
    apply_gaussian_blur_in_place, apply_mosaic_in_place, render_annotated, render_cropped,
};
pub use text::{draw_text, draw_text_centered, is_font_system_initialized, measure_text};
