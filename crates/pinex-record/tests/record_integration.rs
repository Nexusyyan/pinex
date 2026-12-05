use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use pinex_record::{
    FrameRingBuffer, GifEncoderConfig, PopResult, RecordConfig, RecordError, RecordFormat,
    RecordRegion, RecordSupervisor, RecordWorkerSummary, RecordedFrame, RingMetrics,
    StreamingGifEncoder, parse_record_worker_args, run_record_worker,
};

const RECORD_TEST_WORKER_ENV: &str = "PINEX_RECORD_TEST_WORKER_MODE";
const RECORD_TEST_INIT_FAIL_ENV: &str = "PINEX_RECORD_TEST_INIT_FAIL";

fn make_gradient_frame(width: u32, height: u32, idx: u32) -> RecordedFrame {
    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    for y in 0..height {
        for x in 0..width {
            let off = ((y as usize) * (width as usize) + (x as usize)) * 4;
            rgba[off] = ((x * 2 + idx * 25) % 256) as u8;
            rgba[off + 1] = ((y * 2 + idx * 15) % 256) as u8;
            rgba[off + 2] = ((idx * 40) % 256) as u8;
            rgba[off + 3] = 255;
        }
    }
    RecordedFrame {
        width,
        height,
        timestamp_ns: (idx as u64) * 50_000_000,
        rgba,
    }
}

/// Custom test harness so re-executing this binary as an isolated recorder worker
/// emits pure JSON summary stdout without libtest banner lines.
fn main() {
    if let Ok(args_json) = std::env::var(RECORD_TEST_INIT_FAIL_ENV) {
        let worker_args: Vec<String> =
            serde_json::from_str(&args_json).expect("decode init-fail worker args");
        let parsed = parse_record_worker_args(&worker_args).expect("parse init-fail worker args");
        let started = Instant::now();

        #[cfg(target_os = "windows")]
        let outcome: Result<RingMetrics, RecordError> = {
            struct NeverCapturer;
            impl pinex_record::windows_mp4::WindowsFrameCapturer for NeverCapturer {
                fn capture_rgba(&mut self) -> Result<Vec<u8>, RecordError> {
                    unreachable!()
                }
            }
            pinex_record::windows_mp4::record_windows_with_factory(
                &parsed.config,
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                |_| -> Result<NeverCapturer, RecordError> {
                    Err(RecordError::Capture(
                        "simulated GDI capture init failure".to_string(),
                    ))
                },
            )
        };
        #[cfg(not(target_os = "windows"))]
        let outcome: Result<RingMetrics, RecordError> = Err(RecordError::Capture(
            "simulated GDI capture init failure".to_string(),
        ));

        let (summary, code) = match outcome {
            Ok(metrics) => (
                RecordWorkerSummary {
                    ok: true,
                    output_path: parsed.config.output_path.to_string_lossy().into_owned(),
                    format: parsed.config.format,
                    metrics,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    cancelled: false,
                    error: None,
                },
                0,
            ),
            Err(err) => (
                RecordWorkerSummary {
                    ok: false,
                    output_path: parsed.config.output_path.to_string_lossy().into_owned(),
                    format: parsed.config.format,
                    metrics: RingMetrics::default(),
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    cancelled: false,
                    error: Some(err.to_string()),
                },
                1,
            ),
        };
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(stdout, "{}", serde_json::to_string(&summary).unwrap());
        let _ = stdout.flush();
        std::process::exit(code);
    }

    if let Ok(args_json) = std::env::var(RECORD_TEST_WORKER_ENV) {
        let worker_args: Vec<String> =
            serde_json::from_str(&args_json).expect("decode worker test args");
        let parsed = parse_record_worker_args(&worker_args).expect("parse trampoline worker args");
        let code = run_record_worker(parsed);
        std::process::exit(code);
    }

    ring_buffer_backpressure_caps_memory_under_encoder_stall();
    println!("test ring_buffer_backpressure_caps_memory_under_encoder_stall ... ok");

    streaming_gif_encoder_produces_valid_multiframe_gif_and_cleans_up();
    println!("test streaming_gif_encoder_produces_valid_multiframe_gif_and_cleans_up ... ok");

    record_supervisor_runs_isolated_worker_and_exits_cleanly();
    println!("test record_supervisor_runs_isolated_worker_and_exits_cleanly ... ok");

    record_supervisor_surfaces_capture_init_failure_promptly();
    println!("test record_supervisor_surfaces_capture_init_failure_promptly ... ok");

    record_supervisor_cancel_discards_output_file();
    println!("test record_supervisor_cancel_discards_output_file ... ok");
}

fn ring_buffer_backpressure_caps_memory_under_encoder_stall() {
    let ring = FrameRingBuffer::new();
    let producer_ring = ring.clone();
    let frame_bytes = 128 * 96 * 4;

    let producer = thread::spawn(move || {
        for i in 0..30u32 {
            producer_ring.push_frame(make_gradient_frame(128, 96, i));
            // Push faster than the stalled consumer below.
            thread::sleep(Duration::from_millis(2));
        }
        producer_ring.close();
    });

    // Simulate a slow stalled encoder taking 15ms per frame.
    let mut encoded = 0u64;
    loop {
        match ring.pop_frame(Duration::from_millis(100)) {
            PopResult::Frame(_frame) => {
                let m = ring.metrics();
                assert!(
                    m.current_buffered <= 3,
                    "buffered frames must never exceed 3, got {}",
                    m.current_buffered
                );
                assert!(
                    m.live_bytes <= 3 * frame_bytes,
                    "live bytes must remain bounded to <= 3 frames"
                );
                thread::sleep(Duration::from_millis(15));
                ring.mark_encoded();
                encoded += 1;
            }
            PopResult::Timeout => continue,
            PopResult::Closed => break,
        }
    }

    producer.join().expect("producer thread");
    let metrics = ring.metrics();
    assert_eq!(metrics.frames_received, 30);
    assert_eq!(metrics.frames_encoded, encoded);
    assert!(
        metrics.frames_dropped > 0,
        "stalled encoder must trigger drop-on-backpressure"
    );
    assert_eq!(
        metrics.frames_encoded + metrics.frames_dropped,
        metrics.frames_received
    );
    assert_eq!(metrics.current_buffered, 0);
    assert_eq!(metrics.live_bytes, 0);
}

fn streaming_gif_encoder_produces_valid_multiframe_gif_and_cleans_up() {
    let width: u16 = 160;
    let height: u16 = 120;
    let frame_count = 12u32;
    let out_path: PathBuf = std::env::temp_dir().join(format!(
        "pinex-record-test-{}.gif",
        std::process::id()
    ));

    let mut encoder =
        StreamingGifEncoder::open_file(&out_path, GifEncoderConfig::new(width, height, 20))
            .expect("open streaming GIF encoder");

    for i in 0..frame_count {
        let frame = make_gradient_frame(width as u32, height as u32, i);
        encoder
            .write_rgba_frame(&frame.rgba, None)
            .expect("write GIF frame");
    }

    let written = encoder.finish().expect("finalize GIF");
    assert_eq!(written, frame_count as u64);

    // Verify valid GIF header/trailer and decode every frame back.
    let raw_bytes = fs::read(&out_path).expect("read GIF bytes");
    assert!(raw_bytes.starts_with(b"GIF89a"), "must write GIF89a header");
    assert_eq!(raw_bytes.last().copied(), Some(0x3B), "must write GIF trailer");

    let mut decoder = gif::DecodeOptions::new()
        .read_info(File::open(&out_path).expect("open GIF"))
        .expect("read GIF header");
    assert_eq!(decoder.width(), width);
    assert_eq!(decoder.height(), height);

    let mut decoded_frames = 0u32;
    while decoder.read_next_frame().expect("read frame").is_some() {
        decoded_frames += 1;
    }
    assert_eq!(decoded_frames, frame_count);

    fs::remove_file(&out_path).expect("clean up test GIF");
    assert!(!out_path.exists());
}

fn record_supervisor_runs_isolated_worker_and_exits_cleanly() {
    let out_path: PathBuf = std::env::temp_dir().join(format!(
        "pinex-record-supervisor-{}.gif",
        std::process::id()
    ));
    let exe = std::env::current_exe().expect("test binary path");

    let cfg = RecordConfig {
        format: RecordFormat::Gif,
        output_path: out_path.clone(),
        region: Some(RecordRegion {
            x: 0,
            y: 0,
            width: 120,
            height: 90,
        }),
        fps: 15,
        max_duration_secs: 10,
    };

    let mut worker_cli: Vec<String> = RecordSupervisor::build_worker_args(&cfg)
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    worker_cli.push("--synthetic-frames".to_string());
    worker_cli.push("200".to_string());
    let args_json = serde_json::to_string(&worker_cli).expect("encode worker CLI args");

    let supervisor = RecordSupervisor::with_command(
        exe,
        Vec::new(),
        vec![(
            OsString::from(RECORD_TEST_WORKER_ENV),
            OsString::from(args_json),
        )],
    );

    assert!(!supervisor.is_worker_running());

    supervisor
        .start(&cfg)
        .expect("spawn isolated record worker");

    // Wait until the worker has created the GIF output file before sending graceful STOP.
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while !out_path.exists() && std::time::Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    // Allow at least one frame to be pushed and quantized before stopping.
    thread::sleep(Duration::from_millis(40));

    let summary = supervisor.stop().expect("stop and collect summary");
    assert!(summary.ok);
    assert_eq!(summary.format, RecordFormat::Gif);
    assert!(
        summary.metrics.frames_encoded >= 1,
        "expected >= 1 encoded frame before STOP, got {:?}",
        summary.metrics
    );
    assert!(!supervisor.is_worker_running());

    let bytes = fs::read(&out_path).expect("read worker GIF output");
    assert!(bytes.starts_with(b"GIF89a"));
    assert_eq!(bytes.last().copied(), Some(0x3B));
    fs::remove_file(&out_path).expect("cleanup worker GIF output");
}

fn record_supervisor_surfaces_capture_init_failure_promptly() {
    let out_path: PathBuf = std::env::temp_dir().join(format!(
        "pinex-record-init-fail-{}.mp4",
        std::process::id()
    ));
    let _ = fs::remove_file(&out_path);
    let exe = std::env::current_exe().expect("test binary path");

    let cfg = RecordConfig {
        format: RecordFormat::Mp4,
        output_path: out_path.clone(),
        region: Some(RecordRegion {
            x: 0,
            y: 0,
            width: 64,
            height: 64,
        }),
        fps: 30,
        max_duration_secs: 10,
    };

    let worker_cli: Vec<String> = RecordSupervisor::build_worker_args(&cfg)
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    let args_json = serde_json::to_string(&worker_cli).expect("encode init-fail CLI args");

    let supervisor = RecordSupervisor::with_command(
        exe,
        Vec::new(),
        vec![(
            OsString::from(RECORD_TEST_INIT_FAIL_ENV),
            OsString::from(args_json),
        )],
    );

    let started = Instant::now();
    supervisor
        .start(&cfg)
        .expect("spawn init-fail record worker");

    // Wait until the worker exits on its own without hanging or needing STOP.
    let deadline = Instant::now() + Duration::from_secs(3);
    while supervisor.is_worker_running() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(15));
    }
    assert!(
        !supervisor.is_worker_running(),
        "worker must exit promptly on capture init failure instead of hanging"
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "worker exit took too long: {:?}",
        started.elapsed()
    );

    // Calling stop() after early exit must surface the captured root error, not NotRunning/timeout.
    let err = supervisor
        .stop()
        .expect_err("stop must surface worker capture init failure");
    let msg = err.to_string();
    assert!(
        msg.contains("simulated GDI capture init failure"),
        "expected surfaced capture error, got: {msg}"
    );
    assert!(
        !msg.contains("timed out"),
        "must not hit supervisor finalize timeout: {msg}"
    );
    assert!(!out_path.exists());
}

fn record_supervisor_cancel_discards_output_file() {
    let out_path: PathBuf = std::env::temp_dir().join(format!(
        "pinex-record-cancel-{}.gif",
        std::process::id()
    ));
    let _ = fs::remove_file(&out_path);
    let exe = std::env::current_exe().expect("test binary path");

    let cfg = RecordConfig {
        format: RecordFormat::Gif,
        output_path: out_path.clone(),
        region: Some(RecordRegion {
            x: 0,
            y: 0,
            width: 120,
            height: 90,
        }),
        fps: 15,
        max_duration_secs: 10,
    };

    let mut worker_cli: Vec<String> = RecordSupervisor::build_worker_args(&cfg)
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    worker_cli.push("--synthetic-frames".to_string());
    worker_cli.push("200".to_string());
    let args_json = serde_json::to_string(&worker_cli).expect("encode worker CLI args");

    let supervisor = RecordSupervisor::with_command(
        exe,
        Vec::new(),
        vec![(
            OsString::from(RECORD_TEST_WORKER_ENV),
            OsString::from(args_json),
        )],
    );

    supervisor.start(&cfg).expect("spawn cancelable record worker");
    let deadline = Instant::now() + Duration::from_secs(3);
    while !out_path.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    thread::sleep(Duration::from_millis(30));

    let summary = supervisor.cancel().expect("cancel and collect summary");
    assert!(summary.ok);
    assert!(summary.cancelled, "summary must mark cancelled=true");
    assert!(!supervisor.is_worker_running());
    assert!(
        !out_path.exists(),
        "cancelled recording must delete partial output file"
    );
}
