use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::gif_encoder::encode_gif_from_ring;
use crate::ring::{FrameRingBuffer, RecordedFrame, RingCloseGuard, RingMetrics};
use crate::{RecordConfig, RecordError, RecordFormat, RecordRegion};

/// CLI arguments parsed by the isolated recorder worker entrypoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordWorkerArgs {
    pub config: RecordConfig,
    /// Optional headless test flag: encodes `N` synthetic gradient frames without OS capture.
    pub synthetic_frames: Option<u32>,
}

/// Summary JSON line emitted to stdout before the recorder worker exits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordWorkerSummary {
    pub ok: bool,
    pub output_path: String,
    pub format: RecordFormat,
    pub metrics: RingMetrics,
    pub elapsed_ms: u64,
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default)]
    pub error: Option<String>,
}

/// Parses `--worker record` CLI flags:
/// `--format mp4|gif --output <path> [--fps N] [--max-duration N] [--region x,y,w,h] [--synthetic-frames N]`.
pub fn parse_record_worker_args(args: &[String]) -> Result<RecordWorkerArgs, RecordError> {
    let mut format = RecordFormat::Mp4;
    let mut output_path: Option<PathBuf> = None;
    let mut fps: u32 = 30;
    let mut max_duration_secs: u32 = 300;
    let mut region: Option<RecordRegion> = None;
    let mut synthetic_frames: Option<u32> = None;

    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        match flag {
            "--format" => {
                let val = next_val(args, &mut i, "--format")?;
                format = match val.to_ascii_lowercase().as_str() {
                    "mp4" => RecordFormat::Mp4,
                    "gif" => RecordFormat::Gif,
                    other => {
                        return Err(RecordError::InvalidConfig(format!(
                            "unsupported record format '{other}' (expected mp4 or gif)"
                        )));
                    }
                };
            }
            "--output" => {
                let val = next_val(args, &mut i, "--output")?;
                output_path = Some(PathBuf::from(val));
            }
            "--fps" => {
                let val = next_val(args, &mut i, "--fps")?;
                fps = val.parse::<u32>().map_err(|_| {
                    RecordError::InvalidConfig(format!("invalid --fps value: {val}"))
                })?;
            }
            "--max-duration" => {
                let val = next_val(args, &mut i, "--max-duration")?;
                max_duration_secs = val.parse::<u32>().map_err(|_| {
                    RecordError::InvalidConfig(format!("invalid --max-duration value: {val}"))
                })?;
            }
            "--region" => {
                let val = next_val(args, &mut i, "--region")?;
                region = Some(parse_region(val)?);
            }
            "--synthetic-frames" => {
                let val = next_val(args, &mut i, "--synthetic-frames")?;
                synthetic_frames = Some(val.parse::<u32>().map_err(|_| {
                    RecordError::InvalidConfig(format!("invalid --synthetic-frames value: {val}"))
                })?);
            }
            _ => {}
        }
        i += 1;
    }

    let output_path = output_path
        .ok_or_else(|| RecordError::InvalidConfig("missing required --output <path>".to_string()))?;

    Ok(RecordWorkerArgs {
        config: RecordConfig {
            format,
            output_path,
            region,
            fps: fps.clamp(1, 60),
            max_duration_secs: max_duration_secs.max(1),
        },
        synthetic_frames,
    })
}

fn next_val<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, RecordError> {
    *i += 1;
    args.get(*i)
        .map(String::as_str)
        .ok_or_else(|| RecordError::InvalidConfig(format!("missing value for {flag}")))
}

fn parse_region(spec: &str) -> Result<RecordRegion, RecordError> {
    let parts: Vec<&str> = spec.split(',').collect();
    if parts.len() != 4 {
        return Err(RecordError::InvalidConfig(format!(
            "invalid --region '{spec}', expected x,y,width,height"
        )));
    }
    let x = parts[0]
        .parse::<i32>()
        .map_err(|_| RecordError::InvalidConfig(format!("invalid region x: {}", parts[0])))?;
    let y = parts[1]
        .parse::<i32>()
        .map_err(|_| RecordError::InvalidConfig(format!("invalid region y: {}", parts[1])))?;
    let width = parts[2]
        .parse::<u32>()
        .map_err(|_| RecordError::InvalidConfig(format!("invalid region width: {}", parts[2])))?;
    let height = parts[3]
        .parse::<u32>()
        .map_err(|_| RecordError::InvalidConfig(format!("invalid region height: {}", parts[3])))?;
    if width == 0 || height == 0 {
        return Err(RecordError::InvalidConfig(
            "region width and height must be > 0".to_string(),
        ));
    }
    Ok(RecordRegion {
        x,
        y,
        width,
        height,
    })
}

/// Runs the ephemeral screen recorder worker until stdin receives `"STOP"` / EOF or max duration elapses.
///
/// Always finalizes the output container cleanly, emits a single JSON `RecordWorkerSummary` line
/// on stdout, and returns an exit code so the OS immediately reclaims 100% of encoder RAM.
pub fn run_record_worker(args: RecordWorkerArgs) -> i32 {
    let started = Instant::now();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let stdin_stop = stop_flag.clone();
    let stdin_cancel = cancel_flag.clone();

    let _stdin_thread = thread::Builder::new()
        .name("pinex-record-stdin".to_string())
        .spawn(move || {
            let stdin = std::io::stdin();
            let mut reader = BufReader::new(stdin.lock());
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        stdin_stop.store(true, Ordering::Relaxed);
                        break;
                    }
                    Ok(_) => {
                        let trimmed = line.trim();
                        if trimmed.eq_ignore_ascii_case("CANCEL") || trimmed.contains("\"cancel\"") {
                            stdin_cancel.store(true, Ordering::Relaxed);
                            stdin_stop.store(true, Ordering::Relaxed);
                            break;
                        }
                        if trimmed.eq_ignore_ascii_case("STOP")
                            || trimmed.contains("\"stop\"")
                            || trimmed.eq_ignore_ascii_case("QUIT")
                        {
                            stdin_stop.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                    Err(_) => {
                        stdin_stop.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
        });

    let outcome = if let Some(count) = args.synthetic_frames {
        run_synthetic_gif_recording(&args.config, count, stop_flag)
    } else {
        run_platform_recording(&args.config, stop_flag)
    };

    let was_cancelled = cancel_flag.load(Ordering::Relaxed);
    if was_cancelled && args.config.output_path.exists() {
        let _ = std::fs::remove_file(&args.config.output_path);
    }

    let (summary, exit_code) = if was_cancelled {
        (
            RecordWorkerSummary {
                ok: true,
                output_path: args.config.output_path.to_string_lossy().into_owned(),
                format: args.config.format,
                metrics: outcome.unwrap_or_default(),
                elapsed_ms: started.elapsed().as_millis() as u64,
                cancelled: true,
                error: None,
            },
            0,
        )
    } else {
        match outcome {
            Ok(metrics) => (
                RecordWorkerSummary {
                    ok: true,
                    output_path: args.config.output_path.to_string_lossy().into_owned(),
                    format: args.config.format,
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
                    output_path: args.config.output_path.to_string_lossy().into_owned(),
                    format: args.config.format,
                    metrics: RingMetrics::default(),
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    cancelled: false,
                    error: Some(err.to_string()),
                },
                1,
            ),
        }
    };

    if let Ok(json) = serde_json::to_string(&summary) {
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(stdout, "{json}");
        let _ = stdout.flush();
    }

    exit_code
}

fn run_platform_recording(
    config: &RecordConfig,
    stop_flag: Arc<AtomicBool>,
) -> Result<RingMetrics, RecordError> {
    #[cfg(target_os = "macos")]
    {
        crate::macos_mp4::record_macos(config, stop_flag)
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows_mp4::record_windows(config, stop_flag)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (config, stop_flag);
        Err(RecordError::Capture(
            "native screen recording is supported on macOS and Windows".to_string(),
        ))
    }
}

/// Headless synthetic GIF recording pipeline exercising the real 3-frame `FrameRingBuffer`
/// and `StreamingGifEncoder` end-to-end without requiring OS screen capture permissions.
fn run_synthetic_gif_recording(
    config: &RecordConfig,
    frame_count: u32,
    stop_flag: Arc<AtomicBool>,
) -> Result<RingMetrics, RecordError> {
    let width = config.region.map_or(160, |r| r.width).clamp(16, 1920);
    let height = config.region.map_or(120, |r| r.height).clamp(16, 1080);

    let ring = FrameRingBuffer::new();
    let producer_ring = ring.clone();
    let producer_stop = stop_flag.clone();
    let fps = config.fps.clamp(1, 50);

    let producer = thread::Builder::new()
        .name("pinex-synthetic-producer".to_string())
        .spawn(move || {
            let mut close_guard = RingCloseGuard::new(producer_ring.clone());
            let step_ns = 1_000_000_000 / u64::from(fps);
            let mut pushed = 0u64;
            for idx in 0..frame_count.max(1) {
                if idx > 0 && producer_stop.load(Ordering::Relaxed) {
                    break;
                }
                let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
                for y in 0..(height as usize) {
                    for x in 0..(width as usize) {
                        let off = (y * (width as usize) + x) * 4;
                        rgba[off] = ((x as u32 + idx * 17) % 256) as u8;
                        rgba[off + 1] = ((y as u32 + idx * 11) % 256) as u8;
                        rgba[off + 2] = ((idx * 37) % 256) as u8;
                        rgba[off + 3] = 255;
                    }
                }
                producer_ring.push_frame(RecordedFrame {
                    width,
                    height,
                    timestamp_ns: u64::from(idx) * step_ns,
                    rgba,
                });
                pushed = u64::from(idx) + 1;
                thread::sleep(Duration::from_millis(5));
            }
            close_guard.set_end_timestamp_ns(pushed * step_ns);
            close_guard.close_now();
        })?;

    let encode_res = encode_gif_from_ring(&config.output_path, width, height, fps, &ring);
    stop_flag.store(true, Ordering::Relaxed);
    ring.close();
    let _ = producer.join();
    encode_res?;
    Ok(ring.metrics())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_record_worker_cli_arguments() {
        let args = vec![
            "--worker".to_string(),
            "record".to_string(),
            "--format".to_string(),
            "gif".to_string(),
            "--output".to_string(),
            "/tmp/out.gif".to_string(),
            "--fps".to_string(),
            "20".to_string(),
            "--max-duration".to_string(),
            "60".to_string(),
            "--region".to_string(),
            "10,20,640,480".to_string(),
            "--synthetic-frames".to_string(),
            "8".to_string(),
        ];

        let parsed = parse_record_worker_args(&args).expect("parse args");
        assert_eq!(parsed.config.format, RecordFormat::Gif);
        assert_eq!(parsed.config.output_path, PathBuf::from("/tmp/out.gif"));
        assert_eq!(parsed.config.fps, 20);
        assert_eq!(parsed.config.max_duration_secs, 60);
        assert_eq!(
            parsed.config.region,
            Some(RecordRegion {
                x: 10,
                y: 20,
                width: 640,
                height: 480
            })
        );
        assert_eq!(parsed.synthetic_frames, Some(8));
    }
}
