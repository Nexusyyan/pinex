//! Mandatory 50x 4K capture -> crop -> annotate (20 ops + undo/redo) -> drop
//! memory-regression test proving zero live buffer leaks and bounded RSS growth.

use prtsc_canvas::doc::{AnnotationDoc, AnnotationOp, ColorRgba, PointF32, ToolStyle};
use prtsc_canvas::render::render_annotated;
use prtsc_capture::CaptureBackend;
use prtsc_capture::mock::MockCaptureBackend;
use prtsc_core::geometry::RectI32;
use prtsc_core::image_buf::live_buffer_bytes;
use prtsc_core::memory::sample_rss_bytes;

const WARMUP_CYCLES: usize = 3;
const STRESS_CYCLES: usize = 50;
const MAX_ALLOWED_RSS_DELTA_BYTES: u64 = 10 * 1024 * 1024; // 10 MB hard bound (target < 5 MB)

fn run_single_4k_cycle(backend: &MockCaptureBackend, iter: usize) {
    let session = backend
        .capture_all_displays(&[], true)
        .expect("4K mock capture must succeed");
    assert_eq!(session.total_pixel_bytes(), 3840 * 2160 * 4);

    // Crop an 800x450 logical region (1600x900 physical pixels @ 2x DPI).
    let offset = ((iter % 10) as i32) * 16;
    let region = RectI32::new(100 + offset, 80 + offset, 800, 450);
    let cropped = session
        .crop_virtual_rect(&region)
        .expect("crop_virtual_rect must succeed");
    assert_eq!(cropped.width(), 1600);
    assert_eq!(cropped.height(), 900);

    // Build 20 vector annotation ops + exercise undo/redo.
    let mut doc = AnnotationDoc::new();
    let style = ToolStyle {
        color: ColorRgba::FLUENT_BLUE,
        stroke_width: 3.0,
        fill: false,
        font_size: 18.0,
        mosaic_block_size: 12,
        blur_sigma: 4.0,
        opacity: 1.0,
    };

    for i in 0..20_i32 {
        let id = doc.alloc_id();
        let x = 20 + (i % 5) * 260;
        let y = 20 + (i / 5) * 180;
        let op = match i % 5 {
            0 => AnnotationOp::Rect {
                id,
                bounds: RectI32::new(x, y, 180, 110),
                style: style.clone(),
            },
            1 => AnnotationOp::Ellipse {
                id,
                bounds: RectI32::new(x, y, 160, 100),
                style: style.clone(),
            },
            2 => AnnotationOp::Arrow {
                id,
                start: PointF32::new(x as f32, y as f32),
                end: PointF32::new((x + 150) as f32, (y + 80) as f32),
                style: style.clone(),
            },
            3 => AnnotationOp::Mosaic {
                id,
                bounds: RectI32::new(x, y, 120, 80),
                block_size: 12,
            },
            _ => AnnotationOp::Blur {
                id,
                bounds: RectI32::new(x, y, 120, 80),
                sigma: 3.0,
            },
        };
        doc.push_op(op);
    }

    assert_eq!(doc.len(), 20);
    for _ in 0..5 {
        assert!(doc.undo());
    }
    assert_eq!(doc.len(), 15);
    for _ in 0..5 {
        assert!(doc.redo());
    }
    assert_eq!(doc.len(), 20);

    // Bake annotations onto the cropped buffer and verify dimensions.
    let baked = render_annotated(&cropped, &doc, 1.0).expect("render_annotated must succeed");
    assert_eq!(baked.width(), cropped.width());
    assert_eq!(baked.height(), cropped.height());

    // Drop everything explicitly before verifying live bytes.
    drop(baked);
    drop(doc);
    drop(cropped);
    drop(session);
}

#[test]
fn fifty_4k_capture_annotate_drop_cycles_have_zero_leaks_and_bounded_rss() {
    let backend = MockCaptureBackend::new_4k();

    // Warm up allocator arenas and tiny-skia internal caches.
    for i in 0..WARMUP_CYCLES {
        run_single_4k_cycle(&backend, i);
        assert_eq!(
            live_buffer_bytes(),
            0,
            "live_buffer_bytes must be 0 after warmup cycle {i}"
        );
    }

    let baseline_rss = sample_rss_bytes();

    for i in 0..STRESS_CYCLES {
        run_single_4k_cycle(&backend, i + WARMUP_CYCLES);
        assert_eq!(
            live_buffer_bytes(),
            0,
            "live_buffer_bytes leaked after stress cycle {i}"
        );
    }

    let final_rss = sample_rss_bytes();
    let delta = final_rss.saturating_sub(baseline_rss);
    let delta_mb = (delta as f64) / (1024.0 * 1024.0);
    eprintln!(
        "[memory_regression] 50x 4K cycles complete: baseline_rss={:.2} MB, final_rss={:.2} MB, delta={:.2} MB, live_buffer_bytes={}",
        (baseline_rss as f64) / (1024.0 * 1024.0),
        (final_rss as f64) / (1024.0 * 1024.0),
        delta_mb,
        live_buffer_bytes()
    );

    assert_eq!(live_buffer_bytes(), 0);
    assert!(
        delta < MAX_ALLOWED_RSS_DELTA_BYTES,
        "RSS grew by {delta_mb:.2} MB across {STRESS_CYCLES} 4K capture cycles (limit < 10.00 MB)"
    );
}
