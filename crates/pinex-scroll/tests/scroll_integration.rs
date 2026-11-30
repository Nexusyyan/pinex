use std::fs;
use std::path::PathBuf;

use pinex_core::RgbaBuffer;
use pinex_scroll::{
    ScrollCaptureLoop, ScrollCaptureMode, ScrollDirection, ScrollLoopConfig, ScrollLoopState,
    ScrollStepAction, ScrollStitcher, StitchConfig, StitchFrameOutcome,
};
use uuid::Uuid;

/// Generates a rich, textured synthetic long document (`width` x `content_height`) with
/// distinctive per-row patterns so vertical NCC alignment has an unambiguous peak.
fn build_synthetic_document(width: u32, content_height: u32) -> Vec<u8> {
    let mut pixels = vec![0u8; (width as usize) * (content_height as usize) * 4];
    for y in 0..content_height {
        let band = y / 24;
        let in_band = y % 24;
        for x in 0..width {
            let off = ((y as usize) * (width as usize) + (x as usize)) * 4;
            // Deterministic non-repeating pseudo-texture per row and band.
            let hash = (y
                .wrapping_mul(2654435761)
                ^ x.wrapping_mul(2246822519)
                ^ band.wrapping_mul(3266489917))
                >> 24;
            let bar = if in_band < 12 && ((x + band * 19) % 48) < 28 {
                40u8
            } else {
                235u8
            };
            pixels[off] = bar.wrapping_add((hash as u8) / 4);
            pixels[off + 1] = ((y * 3 + x / 2) % 240) as u8;
            pixels[off + 2] = ((band * 37 + hash) % 250) as u8;
            pixels[off + 3] = 255;
        }
    }
    pixels
}

/// Renders one viewport frame containing:
/// - `[0 .. header_h]`: fixed sticky header
/// - `[header_h .. viewport_h - footer_h]`: scrolling document slice at `scroll_y`
/// - `[viewport_h - footer_h .. viewport_h]`: fixed sticky footer
fn render_viewport_frame(
    doc: &[u8],
    width: u32,
    viewport_h: u32,
    header_h: u32,
    footer_h: u32,
    scroll_y: u32,
) -> RgbaBuffer {
    let row_bytes = (width as usize) * 4;
    let body_h = viewport_h - header_h - footer_h;
    let mut out = vec![0u8; (viewport_h as usize) * row_bytes];

    // Fixed sticky header (distinct dark slate bar with accent strip).
    for y in 0..header_h {
        for x in 0..width {
            let off = ((y as usize) * (width as usize) + (x as usize)) * 4;
            out[off] = 24;
            out[off + 1] = 36;
            out[off + 2] = if y + 2 >= header_h { 192 } else { 52 };
            out[off + 3] = 255;
        }
    }

    // Scrolling body slice.
    for row in 0..body_h {
        let src_off = ((scroll_y + row) as usize) * row_bytes;
        let dst_off = ((header_h + row) as usize) * row_bytes;
        out[dst_off..dst_off + row_bytes].copy_from_slice(&doc[src_off..src_off + row_bytes]);
    }

    // Fixed sticky footer (distinct warm gray status bar).
    let footer_start = viewport_h - footer_h;
    for y in footer_start..viewport_h {
        for x in 0..width {
            let off = ((y as usize) * (width as usize) + (x as usize)) * 4;
            out[off] = 48;
            out[off + 1] = 48;
            out[off + 2] = 56;
            out[off + 3] = 255;
        }
    }

    RgbaBuffer::from_raw(width, viewport_h, out).expect("valid RGBA viewport frame")
}

#[test]
fn stitches_long_document_with_sticky_header_and_footer_exact_height_and_auto_stop() {
    let width = 320u32;
    let header_h = 40u32;
    let footer_h = 30u32;
    let body_h = 200u32;
    let viewport_h = header_h + body_h + footer_h; // 270px
    let content_h = 800u32; // scrolling content rows [0..800]
    let expected_total_h = header_h + content_h + footer_h; // 870px

    let doc = build_synthetic_document(width, content_h);
    let scroll_offsets = [0u32, 120, 240, 360, 480, 600];

    let mut stitcher = ScrollStitcher::new(StitchConfig {
        max_consecutive_duplicates: 2,
        seam_blend_px: 4,
        ..StitchConfig::default()
    });

    for (i, &sy) in scroll_offsets.iter().enumerate() {
        let frame = render_viewport_frame(&doc, width, viewport_h, header_h, footer_h, sy);
        let outcome = stitcher.push_frame(&frame).expect("push frame");
        if i == 0 {
            assert_eq!(outcome, StitchFrameOutcome::Initialized);
        } else {
            match outcome {
                StitchFrameOutcome::Appended {
                    delta_px,
                    overlap_px,
                    ncc_score,
                } => {
                    assert_eq!(delta_px, 120, "step {i} must detect exact 120px scroll");
                    assert_eq!(overlap_px, 80);
                    assert!(ncc_score > 0.95, "expected high NCC, got {ncc_score}");
                }
                other => panic!("unexpected outcome at step {i}: {other:?}"),
            }
        }
    }

    // Push repeated bottom frames and assert duplicate detection + auto-stop.
    let bottom = render_viewport_frame(&doc, width, viewport_h, header_h, footer_h, 600);
    let dup1 = stitcher.push_frame(&bottom).expect("dup 1");
    assert_eq!(
        dup1,
        StitchFrameOutcome::Duplicate {
            consecutive_duplicates: 1
        }
    );
    let dup2 = stitcher.push_frame(&bottom).expect("dup 2");
    assert_eq!(
        dup2,
        StitchFrameOutcome::AutoStopped {
            consecutive_duplicates: 2
        }
    );

    let stats = stitcher.stats();
    assert_eq!(stats.header_mask_px, header_h);
    assert_eq!(stats.footer_mask_px, footer_h);
    assert_eq!(stats.stitched_width, width);
    assert_eq!(
        stats.stitched_height, expected_total_h,
        "stitched height must exactly match header + scrolling content + footer"
    );

    let stitched = stitcher.finish_to_buffer().expect("finish buffer");
    assert_eq!(stitched.width(), width);
    assert_eq!(stitched.height(), expected_total_h);

    // Verify top row is the sticky header, middle row matches content, bottom row is sticky footer.
    assert_eq!(stitched.get_pixel(10, 5), Some([24, 36, 52, 255]));
    assert_eq!(
        stitched.get_pixel(10, expected_total_h - 5),
        Some([48, 48, 56, 255])
    );

    // Check an unblended content row deep in the document (e.g. content row 500).
    let sample_content_y = 500u32;
    let doc_off = ((sample_content_y as usize) * (width as usize) + 42) * 4;
    let expected_px = [
        doc[doc_off],
        doc[doc_off + 1],
        doc[doc_off + 2],
        doc[doc_off + 3],
    ];
    assert_eq!(
        stitched.get_pixel(42, header_h + sample_content_y),
        Some(expected_px)
    );
}

#[test]
fn disk_spillover_keeps_ram_bounded_and_cleans_up_on_drop_and_finish() {
    let width = 320u32;
    let viewport_h = 200u32;
    let content_h = 1400u32;
    let doc = build_synthetic_document(width, content_h);

    // Force aggressive disk spillover with a tiny 256 KiB RAM budget.
    let spill_dir = std::env::temp_dir().join(format!("pinex-scroll-test-{}", Uuid::new_v4()));
    let out_png: PathBuf =
        std::env::temp_dir().join(format!("pinex-scroll-out-{}.png", Uuid::new_v4()));

    {
        let mut stitcher = ScrollStitcher::new(StitchConfig {
            max_ram_bytes: 256 * 1024,
            spill_dir: Some(spill_dir.clone()),
            ..StitchConfig::default()
        });

        let mut y = 0u32;
        while y + viewport_h <= content_h {
            let frame = render_viewport_frame(&doc, width, viewport_h, 0, 0, y);
            stitcher.push_frame(&frame).expect("push spilled frame");
            y += 100;
        }

        let stats = stitcher.stats();
        assert!(
            stats.spilled_strips >= 1,
            "expected at least one spilled disk strip, got {:?}",
            stats
        );
        assert!(spill_dir.exists(), "spill directory must exist while active");

        let finished_stats = stitcher.finish_to_png(&out_png).expect("stream PNG finish");
        assert_eq!(finished_stats.stitched_width, width);
        assert_eq!(finished_stats.stitched_height, content_h);
    }

    assert!(
        !spill_dir.exists(),
        "spill directory must be deleted after finish/drop"
    );

    // Verify streamed PNG decodes cleanly with exact stitched dimensions.
    let decoded = image::open(&out_png).expect("decode stitched PNG");
    assert_eq!(decoded.width(), width);
    assert_eq!(decoded.height(), content_h);
    let _ = fs::remove_file(&out_png);

    // Also verify early drop (cancel without finish) deletes temp spill files cleanly.
    let spill_dir_drop =
        std::env::temp_dir().join(format!("pinex-scroll-drop-{}", Uuid::new_v4()));
    {
        let mut stitcher = ScrollStitcher::new(StitchConfig {
            max_ram_bytes: 256 * 1024,
            spill_dir: Some(spill_dir_drop.clone()),
            ..StitchConfig::default()
        });
        for step in 0..8u32 {
            let frame = render_viewport_frame(&doc, width, viewport_h, 0, 0, step * 100);
            stitcher.push_frame(&frame).expect("push frame");
        }
        assert!(spill_dir_drop.exists());
    }
    assert!(
        !spill_dir_drop.exists(),
        "temp spill strips must be deleted on Drop even when cancelled"
    );
}

#[test]
fn capture_loop_state_machine_supports_auto_and_manual_modes() {
    let width = 200u32;
    let viewport_h = 160u32;
    let content_h = 360u32;
    let doc = build_synthetic_document(width, content_h);

    let mut auto_loop = ScrollCaptureLoop::new(ScrollLoopConfig {
        mode: ScrollCaptureMode::Auto,
        direction: ScrollDirection::Vertical,
        stitch: StitchConfig {
            max_consecutive_duplicates: 2,
            ..StitchConfig::default()
        },
        ..ScrollLoopConfig::default()
    });

    assert_eq!(auto_loop.state(), ScrollLoopState::Idle);
    auto_loop.start().expect("start auto loop");
    assert_eq!(auto_loop.state(), ScrollLoopState::Capturing);

    let f0 = render_viewport_frame(&doc, width, viewport_h, 0, 0, 0);
    let f1 = render_viewport_frame(&doc, width, viewport_h, 0, 0, 100);
    let f2 = render_viewport_frame(&doc, width, viewport_h, 0, 0, 200);

    assert!(matches!(
        auto_loop.push_frame(&f0).expect("f0"),
        ScrollStepAction::Continue {
            should_send_scroll: true,
            ..
        }
    ));
    assert!(matches!(
        auto_loop.push_frame(&f1).expect("f1"),
        ScrollStepAction::Continue {
            should_send_scroll: true,
            ..
        }
    ));
    assert!(matches!(
        auto_loop.push_frame(&f2).expect("f2"),
        ScrollStepAction::Continue {
            should_send_scroll: true,
            ..
        }
    ));
    let _ = auto_loop.push_frame(&f2).expect("dup1");
    assert!(matches!(
        auto_loop.push_frame(&f2).expect("dup2"),
        ScrollStepAction::AutoStopped { .. }
    ));
    assert_eq!(auto_loop.state(), ScrollLoopState::Completed);

    let buf = auto_loop.finish_to_buffer().expect("finish auto loop");
    assert_eq!(buf.width(), width);
    assert_eq!(buf.height(), content_h);

    // Verify manual mode never requests synthetic OS wheel scrolling and never auto-stops on pauses.
    let mut manual_loop = ScrollCaptureLoop::new(ScrollLoopConfig {
        mode: ScrollCaptureMode::Manual,
        ..ScrollLoopConfig::default()
    });
    manual_loop.start().expect("start manual loop");
    assert!(matches!(
        manual_loop.push_frame(&f0).expect("manual f0"),
        ScrollStepAction::Continue {
            should_send_scroll: false,
            ..
        }
    ));
    for _ in 0..6 {
        assert!(matches!(
            manual_loop.push_frame(&f0).expect("manual pause duplicate"),
            ScrollStepAction::Continue {
                should_send_scroll: false,
                ..
            }
        ));
    }
    let thumb = manual_loop
        .build_preview_thumbnail(160, 320)
        .expect("preview thumbnail generated");
    assert!(thumb.width() <= 160 && thumb.height() <= 320);
    manual_loop.cancel();
    assert_eq!(manual_loop.state(), ScrollLoopState::Cancelled);
}

#[test]
fn horizontal_scroll_stitching_computes_exact_stitched_width() {
    let total_w = 520u32;
    let height = 180u32;
    let viewport_w = 240u32;

    // Build wide textured horizontal canvas.
    let mut wide = vec![0u8; (total_w as usize) * (height as usize) * 4];
    for y in 0..height {
        for x in 0..total_w {
            let off = ((y as usize) * (total_w as usize) + (x as usize)) * 4;
            let col_band = x / 20;
            let hash = (x.wrapping_mul(2654435761) ^ y.wrapping_mul(2246822519)) >> 24;
            wide[off] = ((col_band * 31 + (hash % 40)) % 250) as u8;
            wide[off + 1] = ((x * 2 + y) % 240) as u8;
            wide[off + 2] = if (x % 32) < 16 { 45 } else { 220 };
            wide[off + 3] = 255;
        }
    }

    let slice_x = |sx: u32| -> RgbaBuffer {
        let mut pixels = vec![0u8; (viewport_w as usize) * (height as usize) * 4];
        for y in 0..height {
            let src = ((y as usize) * (total_w as usize) + (sx as usize)) * 4;
            let dst = ((y as usize) * (viewport_w as usize)) * 4;
            pixels[dst..dst + (viewport_w as usize) * 4]
                .copy_from_slice(&wide[src..src + (viewport_w as usize) * 4]);
        }
        RgbaBuffer::from_raw(viewport_w, height, pixels).expect("valid horizontal viewport")
    };

    let mut stitcher = ScrollStitcher::new(StitchConfig {
        direction: ScrollDirection::Horizontal,
        seam_blend_px: 4,
        ..StitchConfig::default()
    });

    for sx in [0u32, 140, 280] {
        let frame = slice_x(sx);
        stitcher.push_frame(&frame).expect("push horizontal frame");
    }

    let stitched = stitcher.finish_to_buffer().expect("finish horizontal");
    assert_eq!(stitched.width(), total_w);
    assert_eq!(stitched.height(), height);
}

#[test]
fn non_scroll_micro_change_does_not_lock_sticky_masks_and_auto_stops_on_nomatch() {
    let width = 320u32;
    let header_h = 36u32;
    let footer_h = 24u32;
    let body_h = 200u32;
    let viewport_h = header_h + body_h + footer_h;
    let content_h = 700u32;
    let doc = build_synthetic_document(width, content_h);

    let f0 = render_viewport_frame(&doc, width, viewport_h, header_h, footer_h, 0);
    // Simulate a non-scroll hover/animation flash in the middle of the frame (same scroll_y = 0)
    // that pushes full-frame MAD above duplicate threshold without any vertical scroll.
    let mut f_flash_pixels = f0.pixels().to_vec();
    for y in 110..155u32 {
        for x in 40..280u32 {
            let off = ((y as usize) * (width as usize) + (x as usize)) * 4;
            f_flash_pixels[off] = 255u8.saturating_sub(f_flash_pixels[off]);
            f_flash_pixels[off + 1] = 255u8.saturating_sub(f_flash_pixels[off + 1]);
            f_flash_pixels[off + 2] = 255u8.saturating_sub(f_flash_pixels[off + 2]);
        }
    }
    let f_flash = RgbaBuffer::from_raw(width, viewport_h, f_flash_pixels).expect("flash frame");

    // 1. Auto mode MUST auto-stop on repeated NoMatch frames instead of spinning forever.
    let mut auto_loop = ScrollCaptureLoop::new(ScrollLoopConfig {
        mode: ScrollCaptureMode::Auto,
        stitch: StitchConfig {
            max_consecutive_duplicates: 3,
            ..StitchConfig::default()
        },
        ..ScrollLoopConfig::default()
    });
    auto_loop.start().expect("start");
    let _ = auto_loop.push_frame(&f0).expect("f0");
    let mut stopped = false;
    for _ in 0..4 {
        if matches!(
            auto_loop.push_frame(&f_flash).expect("flash"),
            ScrollStepAction::AutoStopped { .. }
        ) {
            stopped = true;
            break;
        }
    }
    assert!(
        stopped,
        "Auto mode must terminate cleanly via AutoStopped on repeated NoMatch frames"
    );

    // 2. A non-scroll flash before scrolling MUST NOT prematurely lock sticky masks and break
    // subsequent genuine scroll frames.
    let mut stitcher = ScrollStitcher::new(StitchConfig::default());
    assert_eq!(
        stitcher.push_frame(&f0).expect("init"),
        StitchFrameOutcome::Initialized
    );
    let flash_out = stitcher.push_frame(&f_flash).expect("flash");
    assert!(
        matches!(
            flash_out,
            StitchFrameOutcome::Duplicate { .. } | StitchFrameOutcome::NoMatch { .. }
        ),
        "expected Duplicate or NoMatch on non-scroll flash (never false Appended), got {flash_out:?}"
    );
    let f1 = render_viewport_frame(&doc, width, viewport_h, header_h, footer_h, 110);
    let f2 = render_viewport_frame(&doc, width, viewport_h, header_h, footer_h, 220);
    assert!(matches!(
        stitcher.push_frame(&f1).expect("f1"),
        StitchFrameOutcome::Appended { delta_px: 110, .. }
    ));
    assert!(matches!(
        stitcher.push_frame(&f2).expect("f2"),
        StitchFrameOutcome::Appended { delta_px: 110, .. }
    ));
    assert_eq!(stitcher.stats().header_mask_px, header_h);
    assert_eq!(stitcher.stats().footer_mask_px, footer_h);
}

#[test]
fn moving_scrollbar_thumb_on_right_edge_does_not_break_stitching() {
    let width = 360u32;
    let viewport_h = 220u32;
    let content_h = 660u32;
    let doc = build_synthetic_document(width, content_h);

    let paint_scrollbar = |frame: RgbaBuffer, thumb_y: u32| -> RgbaBuffer {
        let mut px = frame.pixels().to_vec();
        for y in 0..viewport_h {
            for x in (width - 14)..width {
                let off = ((y as usize) * (width as usize) + (x as usize)) * 4;
                let in_thumb = y >= thumb_y && y < thumb_y + 44;
                let v = if in_thumb { 90u8 } else { 242u8 };
                px[off] = v;
                px[off + 1] = v;
                px[off + 2] = v;
                px[off + 3] = 255;
            }
        }
        drop(frame);
        RgbaBuffer::from_raw(width, viewport_h, px).expect("scrollbar frame")
    };

    let mut stitcher = ScrollStitcher::new(StitchConfig::default());
    for (idx, sy) in [0u32, 110, 220, 330, 440].into_iter().enumerate() {
        let base = render_viewport_frame(&doc, width, viewport_h, 0, 0, sy);
        let with_bar = paint_scrollbar(base, 12 + (idx as u32) * 32);
        let out = stitcher.push_frame(&with_bar).expect("push with scrollbar");
        if idx == 0 {
            assert_eq!(out, StitchFrameOutcome::Initialized);
        } else {
            assert!(
                matches!(out, StitchFrameOutcome::Appended { delta_px: 110, .. }),
                "step {idx} with moving scrollbar must still align exact 110px shift, got {out:?}"
            );
        }
    }
    assert_eq!(stitcher.stats().stitched_height, content_h);
}

#[test]
fn preview_thumbnail_survives_disk_spillover_and_auto_scrolls_full_width_tail() {
    let width = 640u32;
    let header_h = 36u32;
    let footer_h = 28u32;
    let body_h = 200u32;
    let viewport_h = header_h + body_h + footer_h;
    let content_h = 1600u32;

    // Build a textured document with clear color bands so top vs bottom content is unmistakable:
    // upper half tinted warm red, lower quarter tinted bright emerald.
    let mut doc = build_synthetic_document(width, content_h);
    for y in 0..content_h {
        for x in 0..width {
            let off = ((y as usize) * (width as usize) + (x as usize)) * 4;
            if y < 400 {
                doc[off] = doc[off].saturating_add(90);
                doc[off + 1] /= 3;
                doc[off + 2] /= 3;
            } else if y >= content_h - 300 {
                doc[off] /= 3;
                doc[off + 1] = doc[off + 1].saturating_add(90);
                doc[off + 2] /= 2;
            }
        }
    }

    let mut stitcher = ScrollStitcher::new(StitchConfig {
        max_ram_bytes: 256 * 1024,
        ..StitchConfig::default()
    });

    let mut y = 0u32;
    while y + body_h <= content_h {
        let frame = render_viewport_frame(&doc, width, viewport_h, header_h, footer_h, y);
        let outcome = stitcher.push_frame(&frame).expect("push frame");
        assert!(
            matches!(
                outcome,
                StitchFrameOutcome::Initialized | StitchFrameOutcome::Appended { .. }
            ),
            "unexpected outcome at y={y}: {outcome:?}"
        );
        y += 100;
    }

    let stats = stitcher.stats();
    assert!(
        stats.spilled_strips >= 3,
        "expected aggressive disk spillover, got {:?}",
        stats
    );
    assert_eq!(stats.stitched_height, header_h + content_h + footer_h);

    // 1. Full-height preview must remain proportional and NEVER collapse to a thin sliver.
    let tall_thumb = stitcher
        .build_preview_thumbnail(312, 1120)
        .expect("tall preview thumbnail");
    let expected_h = ((f64::from(stats.stitched_height) * 312.0) / f64::from(width)).round() as u32;
    assert_eq!(tall_thumb.width(), 312);
    assert!(
        tall_thumb.height().abs_diff(expected_h) <= 4,
        "expected preview height near {expected_h}, got {}",
        tall_thumb.height()
    );

    // 2. When constrained to a shorter preview viewport (160x200), preview MUST preserve full
    //    width (160, never shrinking to a narrow toothpick) and show the latest bottom tail.
    let cropped_thumb = stitcher
        .build_preview_thumbnail(160, 200)
        .expect("auto-scrolled tail preview");
    assert_eq!(cropped_thumb.width(), 160);
    assert_eq!(cropped_thumb.height(), 200);

    // Sample the green-tinted lower body just above the sticky footer in the cropped tail.
    let footer_preview_rows = ((f64::from(footer_h) * 160.0) / f64::from(width)).ceil() as u32;
    let sample_y = cropped_thumb.height() - footer_preview_rows - 15;
    let mut sum_r = 0u64;
    let mut sum_g = 0u64;
    for sx in 10..150u32 {
        let px = cropped_thumb.get_pixel(sx, sample_y).expect("tail pixel");
        sum_r += u64::from(px[0]);
        sum_g += u64::from(px[1]);
    }
    assert!(
        sum_g > sum_r + 2000,
        "auto-scrolled bottom tail must show green lower content (sum_g={sum_g}, sum_r={sum_r})"
    );
}

#[test]
fn retina_scale_frame_zero_spillover_preserves_preview_and_trims_sticky_footer() {
    // 2400x1200 RGBA = 11.52 MiB per frame -> Frame 0 + last_frame = 23.04 MiB > 12 MiB trigger!
    let width = 2400u32;
    let header_h = 48u32;
    let footer_h = 40u32;
    let body_h = 1112u32;
    let viewport_h = header_h + body_h + footer_h;
    let content_h = body_h + 600;
    let doc = build_synthetic_document(width, content_h);

    let mut stitcher = ScrollStitcher::new(StitchConfig::default());
    let f0 = render_viewport_frame(&doc, width, viewport_h, header_h, footer_h, 0);
    assert_eq!(
        stitcher.push_frame(&f0).expect("push retina f0"),
        StitchFrameOutcome::Initialized
    );
    assert!(
        stitcher.stats().spilled_strips >= 1,
        "Retina Frame 0 should spill upper rows under default 24 MiB RAM cap"
    );

    let thumb0 = stitcher
        .build_preview_thumbnail(312, 1120)
        .expect("Retina Frame 0 preview");
    // Expected height: 1200 * (312 / 2400) = 156px (previously collapsed to 2px!).
    assert_eq!(thumb0.width(), 312);
    assert!(
        thumb0.height().abs_diff(156) <= 3,
        "Retina Frame 0 preview must stay ~156px tall, got {}x{}",
        thumb0.width(),
        thumb0.height()
    );

    let f1 = render_viewport_frame(&doc, width, viewport_h, header_h, footer_h, 300);
    let out1 = stitcher.push_frame(&f1).expect("push retina f1");
    assert!(
        matches!(out1, StitchFrameOutcome::Appended { delta_px: 300, .. }),
        "Retina Frame 1 must append 300px, got {out1:?}"
    );
    let stats1 = stitcher.stats();
    assert_eq!(stats1.header_mask_px, header_h);
    assert_eq!(stats1.footer_mask_px, footer_h);
    assert_eq!(stats1.stitched_height, viewport_h + 300);

    let thumb1 = stitcher
        .build_preview_thumbnail(312, 1120)
        .expect("Retina Frame 1 preview");
    // Expected height: 1500 * (312 / 2400) = 195px.
    assert_eq!(thumb1.width(), 312);
    assert!(
        thumb1.height().abs_diff(195) <= 4,
        "Retina Frame 1 preview must grow smoothly to ~195px, got {}x{}",
        thumb1.width(),
        thumb1.height()
    );
}

#[test]
fn switching_manual_to_auto_after_idle_duplicates_still_sends_scroll_events() {
    let width = 320u32;
    let viewport_h = 200u32;
    let content_h = 520u32;
    let doc = build_synthetic_document(width, content_h);
    let f0 = render_viewport_frame(&doc, width, viewport_h, 0, 0, 0);
    let f1 = render_viewport_frame(&doc, width, viewport_h, 0, 0, 120);

    let mut scroll_loop = ScrollCaptureLoop::new(ScrollLoopConfig {
        mode: ScrollCaptureMode::Manual,
        stitch: StitchConfig {
            max_consecutive_duplicates: 3,
            ..StitchConfig::default()
        },
        ..ScrollLoopConfig::default()
    });
    scroll_loop.start().expect("start");
    let _ = scroll_loop.push_frame(&f0).expect("f0");

    // Simulate user pausing for 10 ticks in Manual mode before clicking the "Auto" button.
    for _ in 0..10 {
        let step = scroll_loop.push_frame(&f0).expect("idle manual frame");
        assert!(matches!(
            step,
            ScrollStepAction::Continue {
                should_send_scroll: false,
                ..
            }
        ));
    }

    // Switching to Auto MUST reset stitcher duplicate state so the very next frame requests
    // synthetic scrolling instead of falsely firing `AutoStopped` before a single wheel tick.
    scroll_loop.set_mode(ScrollCaptureMode::Auto);
    let first_auto = scroll_loop
        .push_frame(&f0)
        .expect("first frame right after enabling auto");
    assert!(
        matches!(
            first_auto,
            ScrollStepAction::Continue {
                should_send_scroll: true,
                ..
            }
        ),
        "switching Manual->Auto after idle pause must send scroll instead of AutoStopped, got {first_auto:?}"
    );

    let after_scroll = scroll_loop.push_frame(&f1).expect("scrolled frame");
    assert!(matches!(
        after_scroll,
        ScrollStepAction::Continue {
            outcome: StitchFrameOutcome::Appended { delta_px: 120, .. },
            should_send_scroll: true,
            ..
        }
    ));
}
