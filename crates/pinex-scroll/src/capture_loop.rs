use std::path::Path;
use std::time::Duration;

use pinex_core::RgbaBuffer;
use serde::{Deserialize, Serialize};

use crate::ScrollError;
use crate::stitcher::{
    ScrollDirection, ScrollStitcher, StitchConfig, StitchFrameOutcome, StitchStats,
};

/// Scroll capture interaction mode.
///
/// Defaults to `Manual` (PixPin-style user-driven trackpad/wheel scrolling) so starting a
/// scrolling screenshot never hijacks input unexpectedly; safe cursor-aware `Auto` mode can
/// be enabled in Settings or toggled from the live HUD at any time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScrollCaptureMode {
    Auto,
    #[default]
    Manual,
}

/// Lifecycle state of the scrolling capture loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollLoopState {
    Idle,
    Capturing,
    Completed,
    Cancelled,
}

/// Configuration for `ScrollCaptureLoop`.
#[derive(Debug, Clone)]
pub struct ScrollLoopConfig {
    pub mode: ScrollCaptureMode,
    pub direction: ScrollDirection,
    /// Scroll wheel lines per automatic step (negative scrolls downward in macOS/Windows conventions).
    pub scroll_delta_lines: i32,
    /// Delay between injecting a scroll step and capturing the settled viewport frame.
    pub step_delay: Duration,
    /// Safety cap on captured frames per session.
    pub max_frames: u32,
    pub stitch: StitchConfig,
}

impl Default for ScrollLoopConfig {
    fn default() -> Self {
        Self {
            mode: ScrollCaptureMode::Manual,
            direction: ScrollDirection::Vertical,
            scroll_delta_lines: -6,
            step_delay: Duration::from_millis(320),
            max_frames: 150,
            stitch: StitchConfig::default(),
        }
    }
}

/// Action recommended to the host capture driver after processing one frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ScrollStepAction {
    Continue {
        outcome: StitchFrameOutcome,
        should_send_scroll: bool,
        stats: StitchStats,
    },
    AutoStopped {
        stats: StitchStats,
    },
    MaxFramesReached {
        stats: StitchStats,
    },
}

/// Explicit capability token required before emitting any OS synthetic scroll-wheel event.
///
/// Constructing this token marks the exact UI boundary where the user explicitly triggered
/// automatic scrolling, ensuring headless tests and background code never inject input events.
#[derive(Debug, Clone, Copy)]
pub struct ScrollWheelTrigger {
    _private: (),
}

impl ScrollWheelTrigger {
    /// Creates a trigger token in response to an explicit user start-scroll action.
    pub fn from_explicit_user_action() -> Self {
        Self { _private: () }
    }
}

#[cfg(target_os = "macos")]
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceKeyState(state_id: i32, key: u16) -> bool;
    fn CGPreflightPostEventAccess() -> bool;
}

/// Reads the current global OS cursor position in logical desktop coordinates without
/// moving, warping, or suppressing any pointer input.
#[must_use]
pub fn current_cursor_position() -> Option<(i32, i32)> {
    #[cfg(target_os = "macos")]
    {
        use objc2_core_graphics::CGEvent;

        let ev = CGEvent::new(None)?;
        let pt = CGEvent::location(Some(&ev));
        Some((pt.x.round() as i32, pt.y.round() as i32))
    }

    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_ok() {
            Some((pt.x, pt.y))
        } else {
            None
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

/// Returns `true` when the hardware Escape key is currently pressed anywhere on the desktop.
///
/// Provides a global, zero-focus kill-switch so scrolling capture can always be aborted
/// immediately even when another application holds keyboard focus.
#[must_use]
pub fn is_escape_key_pressed() -> bool {
    #[cfg(target_os = "macos")]
    {
        // kCGEventSourceStateHIDSystemState = 1, kVK_Escape = 53
        unsafe { CGEventSourceKeyState(1, 53) }
    }

    #[cfg(target_os = "windows")]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};

        let state = unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE.0)) } as u16;
        (state & 0x8000) != 0
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        false
    }
}

/// Dispatches one OS wheel scroll event (guarded by `ScrollWheelTrigger`).
///
/// Never warps or moves the user's mouse cursor.
pub fn send_scroll_wheel(
    trigger: &ScrollWheelTrigger,
    direction: ScrollDirection,
    delta_lines: i32,
) -> Result<(), ScrollError> {
    send_scroll_wheel_pixels(trigger, direction, delta_lines.saturating_mul(36), None)
}

/// Dispatches smooth OS wheel scroll events at the user's current pointer position.
///
/// SAFETY INVARIANT: This function NEVER warps or repositions the user's mouse cursor
/// (`CGWarpMouseCursorPosition` / `SetCursorPos` are forbidden here because warping freezes
/// macOS HID input for 250ms and traps the user's mouse). Callers must verify that the
/// cursor is already inside the scroll region before invoking automatic scroll ticks.
pub fn send_scroll_wheel_pixels(
    _trigger: &ScrollWheelTrigger,
    direction: ScrollDirection,
    delta_pixels: i32,
    _target_point: Option<(i32, i32)>,
) -> Result<(), ScrollError> {
    if delta_pixels == 0 || is_escape_key_pressed() {
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    {
        use objc2_core_graphics::{CGEvent, CGEventTapLocation, CGScrollEventUnit};

        let post_allowed = unsafe { AXIsProcessTrusted() || CGPreflightPostEventAccess() };
        if !post_allowed {
            return Err(ScrollError::PlatformInput(
                "macOS Accessibility / PostEvent permission is required for automatic scrolling"
                    .to_string(),
            ));
        }

        // Smooth ease-in-out continuous pixel glide (~14 micro-ticks at ~14ms / 70fps) so pages
        // scroll fluidly like a gentle trackpad gesture instead of abrupt line jumps.
        // Never warps the cursor; aborts immediately on Escape or deliberate cursor movement.
        let total_px = delta_pixels.clamp(-320, 320);
        let steps: usize = if total_px.unsigned_abs() >= 120 { 14 } else { 10 };
        let start_cursor = current_cursor_position();
        let wheel_count = match direction {
            ScrollDirection::Vertical => 1,
            ScrollDirection::Horizontal => 2,
        };

        let mut weights = [0.0_f64; 14];
        let mut weight_sum = 0.0_f64;
        for (i, w) in weights.iter_mut().take(steps).enumerate() {
            let t = (i as f64 + 0.5) / (steps as f64);
            let s = (std::f64::consts::PI * t).sin();
            *w = s * s;
            weight_sum += *w;
        }

        let mut emitted_px: i32 = 0;
        let mut accum_f: f64 = 0.0;
        for (i, &w) in weights.iter().take(steps).enumerate() {
            if is_escape_key_pressed() {
                return Ok(());
            }
            if let (Some((sx, sy)), Some((cx, cy))) = (start_cursor, current_cursor_position())
                && ((cx - sx).abs() > 42 || (cy - sy).abs() > 42)
            {
                return Ok(());
            }
            let tick_px = if i + 1 == steps {
                total_px - emitted_px
            } else {
                accum_f += (f64::from(total_px) * w) / weight_sum;
                let target_cum = accum_f.round() as i32;
                target_cum - emitted_px
            };
            emitted_px += tick_px;
            if tick_px != 0 {
                let (wheel1, wheel2) = match direction {
                    ScrollDirection::Vertical => (tick_px, 0),
                    ScrollDirection::Horizontal => (0, tick_px),
                };
                let event = CGEvent::new_scroll_wheel_event2(
                    None,
                    CGScrollEventUnit::Pixel,
                    wheel_count,
                    wheel1,
                    wheel2,
                    0,
                )
                .ok_or_else(|| {
                    ScrollError::PlatformInput(
                        "CGEventCreateScrollWheelEvent2 returned null".to_string(),
                    )
                })?;
                CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
            }
            if i + 1 < steps {
                std::thread::sleep(Duration::from_millis(14));
            }
        }
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_WHEEL, MOUSEINPUT,
            SendInput,
        };

        const WHEEL_DELTA: i32 = 120;
        let total_wheel = ((delta_pixels * WHEEL_DELTA) / 36).clamp(-WHEEL_DELTA * 8, WHEEL_DELTA * 8);
        let total_wheel = if total_wheel == 0 {
            delta_pixels.signum() * WHEEL_DELTA
        } else {
            total_wheel
        };
        let flags = match direction {
            ScrollDirection::Vertical => MOUSEEVENTF_WHEEL,
            ScrollDirection::Horizontal => MOUSEEVENTF_HWHEEL,
        };
        let steps: usize = 8;
        let start_cursor = current_cursor_position();
        let mut weights = [0.0_f64; 8];
        let mut weight_sum = 0.0_f64;
        for (i, w) in weights.iter_mut().enumerate() {
            let t = (i as f64 + 0.5) / (steps as f64);
            let s = (std::f64::consts::PI * t).sin();
            *w = s * s;
            weight_sum += *w;
        }
        let mut emitted: i32 = 0;
        let mut accum_f: f64 = 0.0;
        for (i, &w) in weights.iter().enumerate() {
            if is_escape_key_pressed() {
                return Ok(());
            }
            if let (Some((sx, sy)), Some((cx, cy))) = (start_cursor, current_cursor_position())
                && ((cx - sx).abs() > 42 || (cy - sy).abs() > 42)
            {
                return Ok(());
            }
            let tick = if i + 1 == steps {
                total_wheel - emitted
            } else {
                accum_f += (f64::from(total_wheel) * w) / weight_sum;
                (accum_f.round() as i32) - emitted
            };
            emitted += tick;
            if tick != 0 {
                let input = INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouseData: tick as u32,
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                };
                let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
                if sent == 0 {
                    return Err(ScrollError::PlatformInput(
                        "Win32 SendInput rejected scroll wheel event".to_string(),
                    ));
                }
            }
            if i + 1 < steps {
                std::thread::sleep(Duration::from_millis(18));
            }
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = direction;
        Err(ScrollError::PlatformInput(
            "synthetic scroll input is only supported on macOS and Windows".to_string(),
        ))
    }
}

/// Pure-Rust state machine orchestrating automatic and manual scrolling capture sessions.
pub struct ScrollCaptureLoop {
    config: ScrollLoopConfig,
    state: ScrollLoopState,
    stitcher: ScrollStitcher,
    consecutive_no_progress: u32,
}

impl ScrollCaptureLoop {
    pub fn new(mut config: ScrollLoopConfig) -> Self {
        config.stitch.direction = config.direction;
        let stitcher = ScrollStitcher::new(config.stitch.clone());
        Self {
            config,
            state: ScrollLoopState::Idle,
            stitcher,
            consecutive_no_progress: 0,
        }
    }

    pub fn state(&self) -> ScrollLoopState {
        self.state
    }

    pub fn config(&self) -> &ScrollLoopConfig {
        &self.config
    }

    pub fn stats(&self) -> StitchStats {
        self.stitcher.stats()
    }

    /// Clears both loop-level and stitcher-level duplicate/stall counters so activating Auto
    /// mode after an idle manual pause never triggers an immediate false `AutoStopped`.
    pub fn reset_stall_counters(&mut self) {
        self.consecutive_no_progress = 0;
        self.stitcher.reset_duplicate_counter();
    }

    /// Switches between automatic wheel injection and manual user-driven scrolling mid-session.
    pub fn set_mode(&mut self, mode: ScrollCaptureMode) {
        if self.config.mode != mode {
            self.config.mode = mode;
            self.reset_stall_counters();
        }
    }

    /// Builds a fast live preview thumbnail of the currently stitched strip.
    pub fn build_preview_thumbnail(&self, max_w: u32, max_h: u32) -> Option<RgbaBuffer> {
        self.stitcher.build_preview_thumbnail(max_w, max_h)
    }

    /// Resumes manual frame acceptance after an automatic bottom stop so an interactive HUD
    /// stays open for user inspection, extra manual scrolling, or Copy/Pin/Save selection.
    pub fn resume_manual_after_autostop(&mut self) {
        if self.state == ScrollLoopState::Completed {
            self.config.mode = ScrollCaptureMode::Manual;
            self.state = ScrollLoopState::Capturing;
            self.reset_stall_counters();
        }
    }

    /// Transitions from `Idle` to `Capturing`.
    pub fn start(&mut self) -> Result<(), ScrollError> {
        if self.state != ScrollLoopState::Idle {
            return Err(ScrollError::InvalidState(format!(
                "cannot start capture from state {:?}",
                self.state
            )));
        }
        self.state = ScrollLoopState::Capturing;
        self.consecutive_no_progress = 0;
        Ok(())
    }

    /// Feeds one captured frame into the stitcher and computes the next loop action.
    pub fn push_frame(&mut self, frame: &RgbaBuffer) -> Result<ScrollStepAction, ScrollError> {
        if self.state != ScrollLoopState::Capturing {
            return Err(ScrollError::InvalidState(format!(
                "cannot accept frame in state {:?}",
                self.state
            )));
        }

        let outcome = self.stitcher.push_frame(frame)?;
        let stats = self.stitcher.stats();

        match outcome {
            StitchFrameOutcome::Initialized | StitchFrameOutcome::Appended { .. } => {
                self.consecutive_no_progress = 0;
            }
            StitchFrameOutcome::Duplicate { .. } | StitchFrameOutcome::NoMatch { .. } => {
                self.consecutive_no_progress = self.consecutive_no_progress.saturating_add(1);
            }
            StitchFrameOutcome::AutoStopped { .. } => {
                self.consecutive_no_progress = self.config.stitch.max_consecutive_duplicates;
            }
        }

        let auto_stalled = self.config.mode == ScrollCaptureMode::Auto
            && self.consecutive_no_progress >= self.config.stitch.max_consecutive_duplicates.max(1);

        if matches!(outcome, StitchFrameOutcome::AutoStopped { .. }) || auto_stalled {
            // In Manual mode never auto-stop when the user pauses between scroll gestures.
            if self.config.mode == ScrollCaptureMode::Manual {
                let consecutive = match outcome {
                    StitchFrameOutcome::AutoStopped {
                        consecutive_duplicates,
                    } => consecutive_duplicates,
                    _ => self.consecutive_no_progress,
                };
                return Ok(ScrollStepAction::Continue {
                    outcome: StitchFrameOutcome::Duplicate {
                        consecutive_duplicates: consecutive,
                    },
                    should_send_scroll: false,
                    stats,
                });
            }
            self.state = ScrollLoopState::Completed;
            return Ok(ScrollStepAction::AutoStopped { stats });
        }

        if stats.frames_stitched >= self.config.max_frames {
            self.state = ScrollLoopState::Completed;
            return Ok(ScrollStepAction::MaxFramesReached { stats });
        }

        let should_send_scroll = self.config.mode == ScrollCaptureMode::Auto;
        Ok(ScrollStepAction::Continue {
            outcome,
            should_send_scroll,
            stats,
        })
    }

    /// Cancels the session and guarantees all temporary disk spillover strips are removed on drop.
    pub fn cancel(&mut self) {
        self.state = ScrollLoopState::Cancelled;
    }

    /// Completes the session and streams the stitched output to a lossless PNG file.
    pub fn finish_to_png(&mut self, output_path: &Path) -> Result<StitchStats, ScrollError> {
        if self.state == ScrollLoopState::Cancelled {
            return Err(ScrollError::InvalidState(
                "cannot finish a cancelled scroll session".to_string(),
            ));
        }
        self.state = ScrollLoopState::Completed;
        self.stitcher.finish_to_png(output_path)
    }

    /// Completes the session and returns the stitched `RgbaBuffer`.
    pub fn finish_to_buffer(&mut self) -> Result<RgbaBuffer, ScrollError> {
        if self.state == ScrollLoopState::Cancelled {
            return Err(ScrollError::InvalidState(
                "cannot finish a cancelled scroll session".to_string(),
            ));
        }
        self.state = ScrollLoopState::Completed;
        self.stitcher.finish_to_buffer()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_scroll_mode_is_safe_manual_and_read_helpers_do_not_panic() {
        assert_eq!(ScrollCaptureMode::default(), ScrollCaptureMode::Manual);
        assert_eq!(ScrollLoopConfig::default().mode, ScrollCaptureMode::Manual);
        // Read-only hardware state queries must never panic or mutate pointer state.
        let _pos = current_cursor_position();
        let _esc = is_escape_key_pressed();
    }
}
