use std::path::Path;
use std::time::Duration;

use prtsc_core::RgbaBuffer;
use serde::{Deserialize, Serialize};

use crate::ScrollError;
use crate::stitcher::{
    ScrollDirection, ScrollStitcher, StitchConfig, StitchFrameOutcome, StitchStats,
};

/// Scroll capture interaction mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScrollCaptureMode {
    #[default]
    Auto,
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
            mode: ScrollCaptureMode::Auto,
            direction: ScrollDirection::Vertical,
            scroll_delta_lines: -5,
            step_delay: Duration::from_millis(220),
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

/// Dispatches one OS wheel scroll event (guarded by `ScrollWheelTrigger`).
pub fn send_scroll_wheel(
    _trigger: &ScrollWheelTrigger,
    direction: ScrollDirection,
    delta_lines: i32,
) -> Result<(), ScrollError> {
    if delta_lines == 0 {
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    {
        use objc2_core_graphics::{CGEvent, CGEventTapLocation, CGScrollEventUnit};

        let (wheel1, wheel2) = match direction {
            ScrollDirection::Vertical => (delta_lines, 0),
            ScrollDirection::Horizontal => (0, delta_lines),
        };
        let event = CGEvent::new_scroll_wheel_event2(
            None,
            CGScrollEventUnit::Line,
            2,
            wheel1,
            wheel2,
            0,
        )
        .ok_or_else(|| {
            ScrollError::PlatformInput("CGEventCreateScrollWheelEvent2 returned null".to_string())
        })?;
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_WHEEL, MOUSEINPUT,
            SendInput,
        };

        const WHEEL_DELTA: i32 = 120;
        let flags = match direction {
            ScrollDirection::Vertical => MOUSEEVENTF_WHEEL,
            ScrollDirection::Horizontal => MOUSEEVENTF_HWHEEL,
        };
        let wheel_amount = delta_lines.saturating_mul(WHEEL_DELTA) as u32;
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: wheel_amount,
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
}

impl ScrollCaptureLoop {
    pub fn new(mut config: ScrollLoopConfig) -> Self {
        config.stitch.direction = config.direction;
        let stitcher = ScrollStitcher::new(config.stitch.clone());
        Self {
            config,
            state: ScrollLoopState::Idle,
            stitcher,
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

    /// Transitions from `Idle` to `Capturing`.
    pub fn start(&mut self) -> Result<(), ScrollError> {
        if self.state != ScrollLoopState::Idle {
            return Err(ScrollError::InvalidState(format!(
                "cannot start capture from state {:?}",
                self.state
            )));
        }
        self.state = ScrollLoopState::Capturing;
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

        if matches!(outcome, StitchFrameOutcome::AutoStopped { .. }) {
            self.state = ScrollLoopState::Completed;
            return Ok(ScrollStepAction::AutoStopped { stats });
        }

        if stats.frames_submitted >= self.config.max_frames {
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
