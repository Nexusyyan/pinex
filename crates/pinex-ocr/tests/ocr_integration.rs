use std::ffi::OsString;
use std::io::Cursor;
use std::time::{Duration, Instant};

use image::{ImageFormat, Rgba, RgbaImage};
use pinex_ocr::{OcrError, OcrRequest, OcrSupervisor, recognize_png, run_ocr_worker};
use qrcode::{Color, QrCode};

const WORKER_ENV_KEY: &str = "PINEX_OCR_TEST_WORKER_MODE";

/// Minimal 5x7 uppercase/digit bitmap font for generating crisp high-DPI synthetic OCR test PNGs.
fn glyph_5x7(ch: char) -> [&'static str; 7] {
    match ch {
        'H' => [
            "#...#", "#...#", "#...#", "#####", "#...#", "#...#", "#...#",
        ],
        'E' => [
            "#####", "#....", "#....", "####.", "#....", "#....", "#####",
        ],
        'L' => [
            "#....", "#....", "#....", "#....", "#....", "#....", "#####",
        ],
        'O' => [
            ".###.", "#...#", "#...#", "#...#", "#...#", "#...#", ".###.",
        ],
        'P' => [
            "####.", "#...#", "#...#", "####.", "#....", "#....", "#....",
        ],
        'R' => [
            "####.", "#...#", "#...#", "####.", "#.#..", "#..#.", "#...#",
        ],
        'T' => [
            "#####", "..#..", "..#..", "..#..", "..#..", "..#..", "..#..",
        ],
        'S' => [
            ".####", "#....", "#....", ".###.", "....#", "....#", "####.",
        ],
        'C' => [
            ".####", "#....", "#....", "#....", "#....", "#....", ".####",
        ],
        '2' => [
            ".###.", "#...#", "....#", "..##.", ".#...", "#....", "#####",
        ],
        '0' => [
            ".###.", "#..##", "#.#.#", "#.#.#", "##..#", "#...#", ".###.",
        ],
        '6' => [
            ".###.", "#....", "#....", "####.", "#...#", "#...#", ".###.",
        ],
        _ => [
            ".....", ".....", ".....", ".....", ".....", ".....", ".....",
        ],
    }
}

fn render_text_and_qr_png(text: &str, qr_payload: &str) -> (u32, u32, Vec<u8>) {
    let scale: u32 = 10;
    let margin: u32 = 60;
    let char_adv: u32 = 6 * scale;
    let text_w = (text.chars().count() as u32) * char_adv;
    let text_h = 7 * scale;

    let qr = QrCode::new(qr_payload.as_bytes()).expect("generate QR");
    let qr_modules = qr.width() as u32;
    let qr_quiet: u32 = 4;
    let qr_scale: u32 = 8;
    let qr_px = (qr_modules + 2 * qr_quiet) * qr_scale;

    let width = (text_w + 2 * margin).max(qr_px + 2 * margin);
    let height = margin + text_h + margin + qr_px + margin;

    let mut img = RgbaImage::from_pixel(width, height, Rgba([255, 255, 255, 255]));

    // Draw crisp dark text at top half.
    for (idx, ch) in text.chars().enumerate() {
        let rows = glyph_5x7(ch);
        let gx = margin + (idx as u32) * char_adv;
        let gy = margin;
        for (ry, row) in rows.iter().enumerate() {
            for (rx, cell) in row.bytes().enumerate() {
                if cell == b'#' {
                    for dy in 0..scale {
                        for dx in 0..scale {
                            img.put_pixel(
                                gx + (rx as u32) * scale + dx,
                                gy + (ry as u32) * scale + dy,
                                Rgba([16, 16, 16, 255]),
                            );
                        }
                    }
                }
            }
        }
    }

    // Draw standard QR code with 4-module quiet zone in bottom half.
    let qr_origin_x = margin + qr_quiet * qr_scale;
    let qr_origin_y = margin + text_h + margin + qr_quiet * qr_scale;
    let colors = qr.to_colors();
    for my in 0..qr_modules {
        for mx in 0..qr_modules {
            if colors[(my * qr_modules + mx) as usize] == Color::Dark {
                for dy in 0..qr_scale {
                    for dx in 0..qr_scale {
                        img.put_pixel(
                            qr_origin_x + mx * qr_scale + dx,
                            qr_origin_y + my * qr_scale + dy,
                            Rgba([0, 0, 0, 255]),
                        );
                    }
                }
            }
        }
    }

    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
        .expect("encode synthetic OCR+QR PNG");
    (width, height, png_bytes)
}

/// Custom test harness so re-executing this binary in `PINEX_OCR_TEST_WORKER_MODE`
/// emits zero libtest banner bytes on stdout before the length-prefixed OCR protocol starts.
fn main() {
    if let Ok(mode) = std::env::var(WORKER_ENV_KEY) {
        if mode == "hang" {
            // Simulate a wedged child process that never writes a reply to stdout.
            std::thread::sleep(Duration::from_secs(30));
            std::process::exit(0);
        }
        let ttl = mode.parse::<u64>().unwrap_or(1);
        let code = run_ocr_worker(ttl);
        std::process::exit(code);
    }

    recognizes_synthetic_text_and_qr_code();
    println!("test recognizes_synthetic_text_and_qr_code ... ok");

    supervisor_spawns_isolated_worker_and_exits_after_idle_ttl();
    println!("test supervisor_spawns_isolated_worker_and_exits_after_idle_ttl ... ok");

    supervisor_times_out_and_kills_wedged_worker();
    println!("test supervisor_times_out_and_kills_wedged_worker ... ok");
}

fn recognizes_synthetic_text_and_qr_code() {
    let payload = "https://github.com/Nexusyyan/pinex";
    let (width, height, png_bytes) = render_text_and_qr_png("HELLO PINEX 2026", payload);

    let mut req = OcrRequest::new(width, height, png_bytes);
    req.languages = vec!["en-US".to_string()];
    req.detect_qr = true;

    let resp = recognize_png(&req).expect("OCR + QR recognition succeeds");

    // Pure-Rust QR (Windows/Linux) or Apple Vision QR (macOS) must decode the exact payload.
    assert!(
        resp.qr_codes.iter().any(|q| q.payload == payload),
        "expected QR payload {payload:?}, got {:?}",
        resp.qr_codes
    );

    #[cfg(target_os = "macos")]
    {
        let joined = resp.full_text().to_uppercase();
        assert!(
            joined.contains("HELLO") || joined.contains("PINEX") || joined.contains("2026"),
            "expected macOS Vision OCR to read synthetic text, got: {joined:?} (blocks: {:?})",
            resp.blocks
        );
        for block in &resp.blocks {
            assert!(block.norm_bbox[0] >= 0.0 && block.norm_bbox[0] <= 1.0);
            assert!(block.norm_bbox[1] >= 0.0 && block.norm_bbox[1] <= 1.0);
        }
    }
}

fn supervisor_spawns_isolated_worker_and_exits_after_idle_ttl() {
    let current_exe = std::env::current_exe().expect("test binary path");
    let supervisor = OcrSupervisor::with_command(
        current_exe,
        Vec::new(),
        vec![(OsString::from(WORKER_ENV_KEY), OsString::from("1"))],
        1,
    );

    assert!(
        !supervisor.is_worker_running(),
        "worker must not spawn before first request"
    );

    let payload = "PINEX-IDLE-TTL-QR";
    let (width, height, png_bytes) = render_text_and_qr_png("HELLO 2026", payload);
    let mut req = OcrRequest::new(width, height, png_bytes);
    req.languages = vec!["en-US".to_string()];
    req.detect_qr = true;

    let resp = supervisor.recognize(&req).expect("first worker request");
    assert!(resp.qr_codes.iter().any(|q| q.payload == payload));
    assert!(
        supervisor.is_worker_running(),
        "worker should remain warm briefly inside idle TTL"
    );

    // Wait past the 1s idle TTL and assert the worker exited cleanly on its own.
    let deadline = Instant::now() + Duration::from_secs(4);
    while supervisor.is_worker_running() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        !supervisor.is_worker_running(),
        "ephemeral OCR worker must exit automatically after idle TTL to reclaim RAM"
    );

    // Sending another request must lazily respawn the worker and succeed again.
    let resp2 = supervisor
        .recognize(&req)
        .expect("lazy respawn after idle TTL exit");
    assert!(resp2.qr_codes.iter().any(|q| q.payload == payload));
    supervisor.shutdown();
    assert!(!supervisor.is_worker_running());
}

fn supervisor_times_out_and_kills_wedged_worker() {
    let current_exe = std::env::current_exe().expect("test binary path");
    let supervisor = OcrSupervisor::with_command(
        current_exe,
        Vec::new(),
        vec![(OsString::from(WORKER_ENV_KEY), OsString::from("hang"))],
        1,
    )
    .with_timeout(Duration::from_millis(180));

    let (width, height, png_bytes) = render_text_and_qr_png("HELLO", "PINEX-TIMEOUT");
    let req = OcrRequest::new(width, height, png_bytes);

    let started = Instant::now();
    let err = supervisor
        .recognize(&req)
        .expect_err("wedged OCR child must time out instead of deadlocking");
    assert!(
        matches!(err, OcrError::Timeout(_)),
        "expected Timeout error, got {err:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "timed-out OCR call took too long: {:?}",
        started.elapsed()
    );
    assert!(
        !supervisor.is_worker_running(),
        "wedged OCR worker must be killed and cleared after timeout"
    );
}
