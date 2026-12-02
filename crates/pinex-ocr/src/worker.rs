use std::io::{BufReader, BufWriter, Read, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use crate::OcrError;
use crate::protocol::{
    OcrRequest, OcrResponse, WorkerReply, read_request, write_worker_reply,
};

/// Default idle timeout in seconds before the OCR worker exits to reclaim OS memory.
pub const DEFAULT_IDLE_TTL_SECS: u64 = 15;

/// Reason the OCR worker event loop terminated cleanly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerExitReason {
    StdinEof,
    IdleTimeout,
}

/// Parses `--idle-ttl <seconds>` from worker CLI arguments, defaulting to `DEFAULT_IDLE_TTL_SECS`.
pub fn parse_ocr_worker_idle_ttl(args: &[String]) -> u64 {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--idle-ttl"
            && let Some(val) = iter.next()
            && let Ok(secs) = val.parse::<u64>()
        {
            return secs.max(1);
        }
        if let Some(rest) = arg.strip_prefix("--idle-ttl=")
            && let Ok(secs) = rest.parse::<u64>()
        {
            return secs.max(1);
        }
    }
    DEFAULT_IDLE_TTL_SECS
}

/// Runs the isolated OCR worker over process stdin/stdout.
///
/// The worker lazily initializes OS OCR state on the first request, serves requests until
/// either `idle_ttl_secs` elapses with no incoming request or stdin reaches EOF, drops all
/// recognition state, and returns exit code `0` so the OS reclaims 100% of Vision/WinRT RAM.
pub fn run_ocr_worker(idle_ttl_secs: u64) -> i32 {
    let ttl = Duration::from_secs(idle_ttl_secs.max(1));
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut engine = crate::OcrEngineSession::new();

    match run_ocr_worker_io(stdin, stdout, ttl, |req| engine.recognize(req)) {
        Ok(reason) => {
            tracing::debug!(?reason, "ocr worker exiting cleanly");
            0
        }
        Err(err) => {
            tracing::error!(error = %err, "ocr worker exited with error");
            1
        }
    }
}

/// Generic stdio worker loop parameterized by reader, writer, idle TTL, and handler closure.
pub fn run_ocr_worker_io<R, W, F>(
    reader: R,
    writer: W,
    idle_ttl: Duration,
    mut handler: F,
) -> Result<WorkerExitReason, OcrError>
where
    R: Read + Send + 'static,
    W: Write,
    F: FnMut(&OcrRequest) -> Result<OcrResponse, OcrError>,
{
    let (tx, rx) = mpsc::sync_channel::<Result<Option<OcrRequest>, OcrError>>(1);
    thread::Builder::new()
        .name("pinex-ocr-stdin".to_string())
        .spawn(move || {
            let mut buffered = BufReader::new(reader);
            loop {
                let item = read_request(&mut buffered);
                let stop = matches!(item, Ok(None) | Err(_));
                if tx.send(item).is_err() || stop {
                    break;
                }
            }
        })?;

    let mut out = BufWriter::new(writer);

    loop {
        match rx.recv_timeout(idle_ttl) {
            Ok(Ok(Some(req))) => {
                let reply = match handler(&req) {
                    Ok(resp) => WorkerReply::Ok(resp),
                    Err(err) => WorkerReply::Err {
                        message: err.to_string(),
                    },
                };
                write_worker_reply(&mut out, &reply)?;
                out.flush()?;
            }
            Ok(Ok(None)) | Err(RecvTimeoutError::Disconnected) => {
                return Ok(WorkerExitReason::StdinEof);
            }
            Ok(Err(err)) => {
                return Err(err);
            }
            Err(RecvTimeoutError::Timeout) => {
                return Ok(WorkerExitReason::IdleTimeout);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{OcrTextBlock, read_worker_reply, write_request};
    use std::io::{Cursor, PipeReader};

    #[test]
    fn parses_idle_ttl_flag_variants() {
        let args1 = vec![
            "--worker".to_string(),
            "ocr".to_string(),
            "--idle-ttl".to_string(),
            "7".to_string(),
        ];
        assert_eq!(parse_ocr_worker_idle_ttl(&args1), 7);

        let args2 = vec!["--idle-ttl=25".to_string()];
        assert_eq!(parse_ocr_worker_idle_ttl(&args2), 25);

        let args3 = vec!["--worker".to_string(), "ocr".to_string()];
        assert_eq!(parse_ocr_worker_idle_ttl(&args3), DEFAULT_IDLE_TTL_SECS);
    }

    #[test]
    fn worker_loop_handles_multiple_requests_and_exits_on_eof() {
        let mut input = Vec::new();
        write_request(&mut input, &OcrRequest::new(10, 10, vec![1, 2, 3])).expect("write 1");
        write_request(&mut input, &OcrRequest::new(20, 20, vec![4, 5, 6])).expect("write 2");

        let mut output = Vec::new();
        let mut count = 0u64;
        let reason = run_ocr_worker_io(
            Cursor::new(input),
            &mut output,
            Duration::from_secs(5),
            |req| {
                count += 1;
                Ok(OcrResponse {
                    blocks: vec![OcrTextBlock {
                        text: format!("w={} h={}", req.width, req.height),
                        norm_bbox: [0.0, 0.0, 1.0, 1.0],
                        confidence: 1.0,
                    }],
                    qr_codes: Vec::new(),
                    elapsed_ms: count,
                    engine_used: "mock".to_string(),
                })
            },
        )
        .expect("worker loop ok");

        assert_eq!(reason, WorkerExitReason::StdinEof);
        assert_eq!(count, 2);

        let mut out_cursor = Cursor::new(output);
        let r1 = read_worker_reply(&mut out_cursor).expect("reply 1");
        let r2 = read_worker_reply(&mut out_cursor).expect("reply 2");
        assert!(matches!(r1, WorkerReply::Ok(resp) if resp.full_text() == "w=10 h=10"));
        assert!(matches!(r2, WorkerReply::Ok(resp) if resp.full_text() == "w=20 h=20"));
    }

    #[test]
    fn worker_loop_exits_after_idle_ttl() {
        let (rx_pipe, _tx_pipe): (PipeReader, _) = std::io::pipe().expect("os pipe");
        let mut output = Vec::new();
        let start = std::time::Instant::now();
        let reason = run_ocr_worker_io(
            rx_pipe,
            &mut output,
            Duration::from_millis(120),
            |_| unreachable!("no requests sent"),
        )
        .expect("worker idle timeout ok");

        assert_eq!(reason, WorkerExitReason::IdleTimeout);
        assert!(start.elapsed() >= Duration::from_millis(100));
    }
}
