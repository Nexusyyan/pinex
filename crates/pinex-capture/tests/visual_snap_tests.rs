use pinex_capture::{CaptureSession, DisplayFrame, VisualSnapIndex};
use pinex_core::geometry::{DisplayInfo, PointI32, RectI32};
use pinex_core::image_buf::RgbaBuffer;

fn fill_rect(buf: &mut [u8], w: usize, x0: usize, y0: usize, x1: usize, y1: usize, c: [u8; 4]) {
    for y in y0..y1 {
        for x in x0..x1 {
            let off = (y * w + x) * 4;
            buf[off..off + 4].copy_from_slice(&c);
        }
    }
}

fn stroke_rect(
    buf: &mut [u8],
    w: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    c: [u8; 4],
) {
    for x in x0..x1 {
        let top = (y0 * w + x) * 4;
        let bot = ((y1 - 1) * w + x) * 4;
        buf[top..top + 4].copy_from_slice(&c);
        buf[bot..bot + 4].copy_from_slice(&c);
    }
    for y in y0..y1 {
        let left = (y * w + x0) * 4;
        let right = (y * w + (x1 - 1)) * 4;
        buf[left..left + 4].copy_from_slice(&c);
        buf[right..right + 4].copy_from_slice(&c);
    }
}

fn build_synthetic_desktop_session() -> CaptureSession {
    let w = 1470usize;
    let h = 956usize;
    let mut pixels = vec![255u8; w * h * 4];
    let win_y0 = 33usize;
    let win_y1 = 882usize;

    // Top macOS menu bar (0..33) dark slate.
    fill_rect(&mut pixels, w, 0, 0, w, win_y0, [34, 38, 46, 255]);
    // Window top titlebar strip (33..77) off-white with bottom 1px divider.
    fill_rect(&mut pixels, w, 0, win_y0, w, 77, [246, 247, 249, 255]);
    fill_rect(&mut pixels, w, 0, 77, w, 78, [224, 227, 232, 255]);
    // Left narrow vertical sidebar (0..250, 78..882) light gray with 1px right divider.
    fill_rect(&mut pixels, w, 0, 78, 250, win_y1, [247, 248, 250, 255]);
    fill_rect(&mut pixels, w, 250, 78, 251, win_y1, [222, 225, 230, 255]);
    // Tinted active pill inside sidebar (12..236, 140..186) with simulated dark text dashes.
    fill_rect(&mut pixels, w, 12, 140, 236, 186, [231, 234, 238, 255]);
    fill_rect(&mut pixels, w, 28, 158, 120, 166, [30, 34, 42, 255]);
    // Bordered card inside right pane (340..1120, 210..430) with interior text dashes.
    stroke_rect(&mut pixels, w, 340, 210, 1120, 430, [220, 224, 230, 255]);
    for row in [250usize, 285, 320, 355] {
        for word in (370..900).step_by(28) {
            fill_rect(&mut pixels, w, word, row, word + 18, row + 8, [36, 40, 48, 255]);
        }
    }
    // Bottom wide composer box inside right pane (340..1120, 730..830).
    stroke_rect(&mut pixels, w, 340, 730, 1120, 830, [214, 218, 226, 255]);
    // Bottom Dock backdrop (882..956).
    fill_rect(&mut pixels, w, 0, win_y1, w, h, [28, 44, 68, 255]);

    let buf = RgbaBuffer::from_raw(w as u32, h as u32, pixels).expect("valid rgba");
    let frame = DisplayFrame {
        display: DisplayInfo {
            id: 1,
            name: "Primary".to_string(),
            bounds: RectI32::new(0, 0, w as i32, h as i32),
            scale_factor: 1.0,
            is_primary: true,
        },
        buffer: buf,
    };
    CaptureSession::new(vec![frame], Vec::new())
}

#[test]
fn detects_vertical_sidebar_wide_titlebar_tinted_pill_and_bordered_card_quickly() {
    let session = build_synthetic_desktop_session();
    let index = VisualSnapIndex::from_session(&session);
    let win = RectI32::new(0, 33, 1470, 849);

    // 1. Wide top titlebar strip (0..1470, 33..77).
    let top_rects = index.query_at(PointI32::new(600, 55), win);
    assert!(
        top_rects.iter().any(|r| r.width >= 1400 && (36..=52).contains(&r.height)),
        "expected wide horizontal titlebar strip, got {top_rects:?}"
    );

    // 2. Narrow tall vertical sidebar strip (0..250, 78..882) and tinted active pill inside it.
    let side_rects = index.query_at(PointI32::new(100, 162), win);
    assert!(
        side_rects
            .iter()
            .any(|r| (210..=234).contains(&r.width) && (40..=54).contains(&r.height)),
        "expected tinted sidebar pill even over text, got {side_rects:?}"
    );
    assert!(
        side_rects
            .iter()
            .any(|r| (240..=260).contains(&r.width) && r.height >= 780),
        "expected tall narrow vertical sidebar strip, got {side_rects:?}"
    );

    // 3. Bordered card inside right pane when cursor sits directly on interior text.
    let t0 = std::time::Instant::now();
    let card_rects = index.query_at(PointI32::new(500, 288), win);
    let elapsed = t0.elapsed();
    assert!(
        card_rects
            .iter()
            .any(|r| (760..=795).contains(&r.width) && (210..=230).contains(&r.height)),
        "expected bordered card (~780x220), got {card_rects:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(15),
        "visual snap query must stay ultra-fast, took {elapsed:?}"
    );

    // 4. Bottom wide composer input box (340..1120, 730..830).
    let input_rects = index.query_at(PointI32::new(620, 780), win);
    assert!(
        input_rects
            .iter()
            .any(|r| (760..=795).contains(&r.width) && (92..=110).contains(&r.height)),
        "expected wide composer box (~780x100), got {input_rects:?}"
    );
}

#[test]
fn windows_4k_225_percent_hidpi_downsamples_and_avoids_micro_fragments() {
    // Simulate Windows Per-Monitor DPI v2 3840x2160 @ 225% (physical bounds == buffer size).
    let w = 3840usize;
    let h = 2160usize;
    let s = 2.25_f64;
    let px = |logical: usize| -> usize { ((logical as f64) * s).round() as usize };

    let mut pixels = vec![255u8; w * h * 4];
    // Top titlebar (0..48 logical) with 1-physical-pixel divider.
    fill_rect(&mut pixels, w, 0, 0, w, px(48), [245, 246, 248, 255]);
    fill_rect(&mut pixels, w, 0, px(48), w, px(48) + 2, [216, 220, 226, 255]);
    // Left sidebar (0..260 logical) with 2px divider.
    fill_rect(&mut pixels, w, 0, px(48) + 2, px(260), h, [247, 248, 250, 255]);
    fill_rect(&mut pixels, w, px(260), px(48) + 2, px(260) + 2, h, [216, 220, 226, 255]);
    // Bordered card inside main pane (360..1240, 200..460 logical) with simulated text glyphs.
    let card_x0 = px(360);
    let card_y0 = px(200);
    let card_x1 = px(1240);
    let card_y1 = px(460);
    stroke_rect(&mut pixels, w, card_x0, card_y0, card_x1, card_y1, [212, 216, 224, 255]);
    stroke_rect(
        &mut pixels,
        w,
        card_x0 + 1,
        card_y0 + 1,
        card_x1 - 1,
        card_y1 - 1,
        [212, 216, 224, 255],
    );
    // Simulate CJK/Latin glyph strokes inside card (~24px physical = ~11px logical).
    for row in [px(260), px(300), px(340)] {
        for word in (px(400)..px(1080)).step_by(px(30)) {
            fill_rect(&mut pixels, w, word, row, word + px(14), row + px(10), [32, 36, 44, 255]);
        }
    }

    let buf = RgbaBuffer::from_raw(w as u32, h as u32, pixels).expect("valid 4k rgba");
    let frame = DisplayFrame {
        display: DisplayInfo {
            id: 1,
            name: r"\\.\DISPLAY1".to_string(),
            bounds: RectI32::new(0, 0, w as i32, h as i32),
            scale_factor: s,
            is_primary: true,
        },
        buffer: buf,
    };
    let session = CaptureSession::new(vec![frame], Vec::new());

    let t_build = std::time::Instant::now();
    let index = VisualSnapIndex::from_session(&session);
    let build_elapsed = t_build.elapsed();
    let win = RectI32::new(0, 0, w as i32, h as i32);

    // Query over interior text of the card in physical coordinates.
    let t_query = std::time::Instant::now();
    let rects = index.query_at(PointI32::new(px(620) as i32, px(304) as i32), win);
    let query_elapsed = t_query.elapsed();

    // Expect the physical-pixel card (~1980x585), and zero tiny < 30x30 physical glyph fragments.
    assert!(
        rects
            .iter()
            .any(|r| (1900..=2050).contains(&r.width) && (540..=620).contains(&r.height)),
        "expected 4K HiDPI bordered card (~1980x585), got {rects:?} (build={build_elapsed:?}, query={query_elapsed:?})"
    );
    assert!(
        rects.iter().all(|r| r.width >= 30 && r.height >= 30),
        "must not emit micro glyph fragments at 225% DPI, got {rects:?}"
    );
}
