use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Bounded ring capacity (3 frames) guaranteeing strictly capped recording RAM even under encoder stalls.
pub const DEFAULT_RING_CAPACITY: usize = 3;

/// Single captured RGBA video frame queued for encoding.
#[derive(Debug, Clone)]
pub struct RecordedFrame {
    pub width: u32,
    pub height: u32,
    pub timestamp_ns: u64,
    pub rgba: Vec<u8>,
}

impl RecordedFrame {
    /// Returns the heap byte size of this frame's pixel payload.
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }
}

/// Real-time backpressure and drop metrics for `FrameRingBuffer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RingMetrics {
    pub frames_received: u64,
    pub frames_encoded: u64,
    pub frames_dropped: u64,
    pub current_buffered: usize,
    pub capacity: usize,
    pub live_bytes: usize,
}

/// Result returned by `FrameRingBuffer::pop_frame`.
#[derive(Debug)]
pub enum PopResult {
    Frame(RecordedFrame),
    Timeout,
    Closed,
}

struct RingState {
    queue: VecDeque<RecordedFrame>,
    capacity: usize,
    closed: bool,
    frames_received: u64,
    frames_encoded: u64,
    frames_dropped: u64,
    live_bytes: usize,
}

struct Inner {
    state: Mutex<RingState>,
    not_empty: Condvar,
}

/// Thread-safe bounded ring buffer with drop-on-backpressure semantics.
///
/// When the encoder falls behind capture, pushing a new frame evicts the oldest queued frame
/// immediately so buffered RAM never exceeds `capacity` frames (default: 3 frames).
#[derive(Clone)]
pub struct FrameRingBuffer {
    inner: Arc<Inner>,
}

impl FrameRingBuffer {
    /// Creates a ring buffer bounded to `capacity` frames (minimum 1).
    pub fn with_capacity(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(RingState {
                    queue: VecDeque::with_capacity(cap),
                    capacity: cap,
                    closed: false,
                    frames_received: 0,
                    frames_encoded: 0,
                    frames_dropped: 0,
                    live_bytes: 0,
                }),
                not_empty: Condvar::new(),
            }),
        }
    }

    /// Creates a ring buffer with the default 3-frame capacity.
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_RING_CAPACITY)
    }

    /// Pushes a frame into the ring buffer.
    ///
    /// Returns `true` if queued without dropping an existing frame, or `false` if backpressure
    /// caused a frame drop (either the ring was full and evicted the oldest unread frame, or
    /// the ring was already closed).
    pub fn push_frame(&self, frame: RecordedFrame) -> bool {
        let mut evicted: Option<RecordedFrame> = None;
        let accepted_without_drop = {
            let mut guard = match self.inner.state.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.frames_received += 1;

            if guard.closed {
                guard.frames_dropped += 1;
                return false;
            }

            let mut no_drop = true;
            if guard.queue.len() >= guard.capacity {
                if let Some(old) = guard.queue.pop_front() {
                    guard.live_bytes = guard.live_bytes.saturating_sub(old.byte_len());
                    evicted = Some(old);
                }
                guard.frames_dropped += 1;
                no_drop = false;
            }

            guard.live_bytes += frame.byte_len();
            guard.queue.push_back(frame);
            self.inner.not_empty.notify_one();
            no_drop
        };

        // Drop evicted buffer outside the mutex lock.
        drop(evicted);
        accepted_without_drop
    }

    /// Waits up to `timeout` for the next queued frame.
    pub fn pop_frame(&self, timeout: Duration) -> PopResult {
        let mut guard = match self.inner.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        loop {
            if let Some(frame) = guard.queue.pop_front() {
                guard.live_bytes = guard.live_bytes.saturating_sub(frame.byte_len());
                return PopResult::Frame(frame);
            }
            if guard.closed {
                return PopResult::Closed;
            }
            let (next_guard, wait_res) = match self.inner.not_empty.wait_timeout(guard, timeout) {
                Ok(v) => v,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard = next_guard;
            if wait_res.timed_out() && guard.queue.is_empty() {
                return if guard.closed {
                    PopResult::Closed
                } else {
                    PopResult::Timeout
                };
            }
        }
    }

    /// Records that a popped frame was successfully encoded.
    pub fn mark_encoded(&self) {
        let mut guard = match self.inner.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.frames_encoded += 1;
    }

    /// Marks the ring closed so any blocked consumer drains remaining frames and exits cleanly.
    pub fn close(&self) {
        let mut guard = match self.inner.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.closed = true;
        self.inner.not_empty.notify_all();
    }

    /// Drops all currently queued frames immediately, counting them as dropped.
    pub fn clear(&self) {
        let drained: Vec<RecordedFrame> = {
            let mut guard = match self.inner.state.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            let count = guard.queue.len() as u64;
            guard.frames_dropped += count;
            guard.live_bytes = 0;
            guard.queue.drain(..).collect()
        };
        drop(drained);
    }

    /// Snapshots current ring counters and live buffered byte count.
    pub fn metrics(&self) -> RingMetrics {
        let guard = match self.inner.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        RingMetrics {
            frames_received: guard.frames_received,
            frames_encoded: guard.frames_encoded,
            frames_dropped: guard.frames_dropped,
            current_buffered: guard.queue.len(),
            capacity: guard.capacity,
            live_bytes: guard.live_bytes,
        }
    }
}

impl Default for FrameRingBuffer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_frame(idx: u64, bytes: usize) -> RecordedFrame {
        RecordedFrame {
            width: 16,
            height: 16,
            timestamp_ns: idx * 33_333_333,
            rgba: vec![idx as u8; bytes],
        }
    }

    #[test]
    fn bounded_ring_drops_under_backpressure_and_caps_ram() {
        let ring = FrameRingBuffer::new();
        assert_eq!(ring.metrics().capacity, 3);

        let frame_bytes = 1024;
        for i in 0..10u64 {
            let ok = ring.push_frame(make_frame(i, frame_bytes));
            if i < 3 {
                assert!(ok, "first 3 frames must enqueue without drops");
            } else {
                assert!(!ok, "frames past capacity 3 must trigger backpressure drop");
            }
            let m = ring.metrics();
            assert!(m.current_buffered <= 3);
            assert!(m.live_bytes <= 3 * frame_bytes);
        }

        let m = ring.metrics();
        assert_eq!(m.frames_received, 10);
        assert_eq!(m.frames_dropped, 7);
        assert_eq!(m.current_buffered, 3);
        assert_eq!(m.live_bytes, 3 * frame_bytes);

        // Drain the 3 freshest frames (7, 8, 9).
        let mut timestamps = Vec::new();
        ring.close();
        while let PopResult::Frame(f) = ring.pop_frame(Duration::from_millis(50)) {
            timestamps.push(f.timestamp_ns / 33_333_333);
            ring.mark_encoded();
        }
        assert_eq!(timestamps, vec![7, 8, 9]);

        let final_m = ring.metrics();
        assert_eq!(final_m.frames_encoded, 3);
        assert_eq!(final_m.current_buffered, 0);
        assert_eq!(final_m.live_bytes, 0);
    }
}
