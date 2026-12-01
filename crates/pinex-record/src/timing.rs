use crate::ring::RecordedFrame;

/// Minimum MP4 sample duration in 100-nanosecond ticks (1 ms) to keep container timestamps strictly monotonic.
pub const MIN_SAMPLE_DURATION_100NS: i64 = 10_000;

/// Presentation timestamp and duration for one MP4 video sample in 100-nanosecond ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleTiming {
    pub pts_100ns: i64,
    pub duration_100ns: i64,
}

#[inline]
fn ns_to_100ns_rounded(ns: u64) -> i64 {
    ((ns.saturating_add(50)) / 100).min(i64::MAX as u64) as i64
}

#[inline]
fn ns_to_cs_rounded(ns: u64) -> u64 {
    ns.saturating_add(5_000_000) / 10_000_000
}

/// One-frame lookahead scheduler deriving contiguous MP4 sample PTS and durations from real
/// capture timestamps so dropped frames never compress playback duration.
pub struct Mp4TimingScheduler {
    nominal_duration_100ns: i64,
    base_ts_ns: Option<u64>,
    cursor_100ns: i64,
    pending: Option<RecordedFrame>,
}

impl Mp4TimingScheduler {
    #[must_use]
    pub fn new(fps: u32) -> Self {
        let nominal_duration_100ns = (10_000_000_i64 / i64::from(fps.max(1))).max(MIN_SAMPLE_DURATION_100NS);
        Self {
            nominal_duration_100ns,
            base_ts_ns: None,
            cursor_100ns: 0,
            pending: None,
        }
    }

    /// Buffers `next` and emits the previous frame with exact PTS and duration derived from
    /// `next.timestamp_ns - prev.timestamp_ns`.
    pub fn push(&mut self, next: RecordedFrame) -> Option<(RecordedFrame, SampleTiming)> {
        let Some(prev) = self.pending.replace(next) else {
            if let Some(first) = self.pending.as_ref() {
                self.base_ts_ns = Some(first.timestamp_ns);
            }
            return None;
        };

        let base = self.base_ts_ns.unwrap_or(prev.timestamp_ns);
        let next_ts = self
            .pending
            .as_ref()
            .map_or(prev.timestamp_ns, |f| f.timestamp_ns);
        let pts_100ns = self.cursor_100ns;
        let target_next_100ns = ns_to_100ns_rounded(next_ts.saturating_sub(base));
        let duration_100ns = (target_next_100ns - pts_100ns).max(MIN_SAMPLE_DURATION_100NS);
        self.cursor_100ns = pts_100ns.saturating_add(duration_100ns);

        Some((
            prev,
            SampleTiming {
                pts_100ns,
                duration_100ns,
            },
        ))
    }

    /// Flushes the final buffered frame using `end_timestamp_ns` when available (and greater
    /// than the final frame's timestamp), or falling back to nominal `1 / fps`.
    pub fn finish(&mut self, end_timestamp_ns: Option<u64>) -> Option<(RecordedFrame, SampleTiming)> {
        let last = self.pending.take()?;
        let base = self.base_ts_ns.unwrap_or(last.timestamp_ns);
        let pts_100ns = self.cursor_100ns;
        let duration_100ns = match end_timestamp_ns {
            Some(end_ns) if end_ns > last.timestamp_ns => {
                let target_end_100ns = ns_to_100ns_rounded(end_ns.saturating_sub(base));
                (target_end_100ns - pts_100ns).max(MIN_SAMPLE_DURATION_100NS)
            }
            _ => self.nominal_duration_100ns,
        };
        self.cursor_100ns = pts_100ns.saturating_add(duration_100ns);

        Some((
            last,
            SampleTiming {
                pts_100ns,
                duration_100ns,
            },
        ))
    }

    /// Total scheduled media duration so far in 100-nanosecond ticks.
    #[must_use]
    pub fn total_duration_100ns(&self) -> i64 {
        self.cursor_100ns
    }
}

/// One-frame lookahead scheduler deriving cumulative-error-free GIF frame delays (in centiseconds,
/// 1/100s) from real capture timestamps so dropped frames never speed up GIF playback.
pub struct GifTimingScheduler {
    nominal_duration_ns: u64,
    base_ts_ns: Option<u64>,
    emitted_cs: u64,
    pending: Option<RecordedFrame>,
}

impl GifTimingScheduler {
    #[must_use]
    pub fn new(fps: u32) -> Self {
        let nominal_duration_ns = 1_000_000_000_u64 / u64::from(fps.max(1));
        Self {
            nominal_duration_ns,
            base_ts_ns: None,
            emitted_cs: 0,
            pending: None,
        }
    }

    /// Buffers `next` and emits the previous frame with its centisecond delay.
    pub fn push(&mut self, next: RecordedFrame) -> Option<(RecordedFrame, u16)> {
        let Some(prev) = self.pending.replace(next) else {
            if let Some(first) = self.pending.as_ref() {
                self.base_ts_ns = Some(first.timestamp_ns);
            }
            return None;
        };

        let base = self.base_ts_ns.unwrap_or(prev.timestamp_ns);
        let next_ts = self
            .pending
            .as_ref()
            .map_or(prev.timestamp_ns, |f| f.timestamp_ns);
        let target_end_cs = ns_to_cs_rounded(next_ts.saturating_sub(base));
        let delay_cs = target_end_cs
            .saturating_sub(self.emitted_cs)
            .clamp(1, u64::from(u16::MAX)) as u16;
        self.emitted_cs = self.emitted_cs.saturating_add(u64::from(delay_cs));
        Some((prev, delay_cs))
    }

    /// Flushes the final buffered frame using `end_timestamp_ns` when available, or falling back
    /// to nominal `1 / fps`.
    pub fn finish(&mut self, end_timestamp_ns: Option<u64>) -> Option<(RecordedFrame, u16)> {
        let last = self.pending.take()?;
        let base = self.base_ts_ns.unwrap_or(last.timestamp_ns);
        let target_end_ns = match end_timestamp_ns {
            Some(end_ns) if end_ns > last.timestamp_ns => end_ns.saturating_sub(base),
            _ => last
                .timestamp_ns
                .saturating_sub(base)
                .saturating_add(self.nominal_duration_ns),
        };
        let target_end_cs = ns_to_cs_rounded(target_end_ns);
        let delay_cs = target_end_cs
            .saturating_sub(self.emitted_cs)
            .clamp(1, u64::from(u16::MAX)) as u16;
        self.emitted_cs = self.emitted_cs.saturating_add(u64::from(delay_cs));
        Some((last, delay_cs))
    }

    /// Total scheduled GIF playback duration so far in centiseconds (1/100s).
    #[must_use]
    pub fn total_duration_cs(&self) -> u64 {
        self.emitted_cs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stub_frame(ts_ms: u64) -> RecordedFrame {
        RecordedFrame {
            width: 4,
            height: 4,
            timestamp_ns: ts_ms * 1_000_000,
            rgba: vec![255u8; 4 * 4 * 4],
        }
    }

    #[test]
    fn mp4_and_gif_schedulers_preserve_real_duration_across_dropped_frames() {
        // Simulate 10 FPS capture spanning 1000 ms where 6 of 10 frames dropped:
        // surviving frames at 0ms, 300ms, 600ms, 900ms, capture ends at 1000ms.
        let mut mp4 = Mp4TimingScheduler::new(10);
        let mut gif = GifTimingScheduler::new(10);
        let mut mp4_samples = Vec::new();
        let mut gif_delays_cs = Vec::new();

        for &ts_ms in &[0_u64, 300, 600, 900] {
            if let Some((_, timing)) = mp4.push(stub_frame(ts_ms)) {
                mp4_samples.push(timing);
            }
            if let Some((_, delay_cs)) = gif.push(stub_frame(ts_ms)) {
                gif_delays_cs.push(delay_cs);
            }
        }
        if let Some((_, timing)) = mp4.finish(Some(1_000_000_000)) {
            mp4_samples.push(timing);
        }
        if let Some((_, delay_cs)) = gif.finish(Some(1_000_000_000)) {
            gif_delays_cs.push(delay_cs);
        }

        assert_eq!(mp4_samples.len(), 4);
        assert_eq!(
            mp4_samples,
            vec![
                SampleTiming { pts_100ns: 0, duration_100ns: 3_000_000 },
                SampleTiming { pts_100ns: 3_000_000, duration_100ns: 3_000_000 },
                SampleTiming { pts_100ns: 6_000_000, duration_100ns: 3_000_000 },
                SampleTiming { pts_100ns: 9_000_000, duration_100ns: 1_000_000 },
            ]
        );
        assert_eq!(mp4.total_duration_100ns(), 10_000_000);

        assert_eq!(gif_delays_cs, vec![30, 30, 30, 10]);
        assert_eq!(gif.total_duration_cs(), 100);
    }

    #[test]
    fn final_frame_falls_back_to_nominal_fps_when_end_timestamp_absent() {
        let mut mp4 = Mp4TimingScheduler::new(20);
        let mut gif = GifTimingScheduler::new(20);

        assert!(mp4.push(stub_frame(100)).is_none());
        let (_, t0) = mp4.push(stub_frame(350)).expect("emit frame 0");
        let (_, t1) = mp4.finish(None).expect("emit final frame");
        assert_eq!(t0, SampleTiming { pts_100ns: 0, duration_100ns: 2_500_000 });
        assert_eq!(t1, SampleTiming { pts_100ns: 2_500_000, duration_100ns: 500_000 });
        assert_eq!(mp4.total_duration_100ns(), 3_000_000);

        assert!(gif.push(stub_frame(100)).is_none());
        let (_, d0) = gif.push(stub_frame(350)).expect("emit gif frame 0");
        let (_, d1) = gif.finish(None).expect("emit final gif frame");
        assert_eq!(d0, 25);
        assert_eq!(d1, 5);
        assert_eq!(gif.total_duration_cs(), 30);
    }
}
