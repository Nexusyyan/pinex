//! Verifies that cosmic-text FontSystem stays uninitialized (0 MB idle RAM) until text is drawn.

use pinex_canvas::{
    AnnotationDoc, AnnotationOp, ColorRgba, PointF32, ToolStyle, is_font_system_initialized,
    render_annotated,
};
use pinex_core::{RectI32, RgbaBuffer};

#[test]
fn non_text_rendering_does_not_initialize_font_system() {
    assert!(!is_font_system_initialized());

    let base = RgbaBuffer::new_solid(64, 64, [240, 240, 240, 255]).unwrap();
    let mut doc = AnnotationDoc::new();
    let id = doc.alloc_id();
    doc.push_op(AnnotationOp::Rect {
        id,
        bounds: RectI32::new(4, 4, 32, 32),
        style: ToolStyle {
            color: ColorRgba::FLUENT_BLUE,
            stroke_width: 2.0,
            ..ToolStyle::default()
        },
    });
    let id = doc.alloc_id();
    doc.push_op(AnnotationOp::Mosaic {
        id,
        bounds: RectI32::new(8, 8, 24, 24),
        block_size: 6,
    });
    let id = doc.alloc_id();
    doc.push_op(AnnotationOp::Blur {
        id,
        bounds: RectI32::new(20, 20, 24, 24),
        sigma: 2.0,
    });

    let _baked = render_annotated(&base, &doc, 1.0).unwrap();
    assert!(
        !is_font_system_initialized(),
        "geometric/mosaic/blur rendering must not trigger FontSystem initialization"
    );

    let id = doc.alloc_id();
    doc.push_op(AnnotationOp::Text {
        id,
        origin: PointF32::new(4.0, 4.0),
        text: "Lazy".to_string(),
        max_width: None,
        style: ToolStyle::default(),
    });
    let _baked_with_text = render_annotated(&base, &doc, 1.0).unwrap();
    assert!(
        is_font_system_initialized(),
        "text rendering must lazily initialize FontSystem"
    );
}
