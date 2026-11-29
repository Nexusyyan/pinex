use std::path::Path;
use std::time::Duration;

use pinex_core::RgbaBuffer;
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

#[cfg(target_os = "macos")]
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy)]
struct CgPointF64 {
    x: f64,
    y: f64,
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWarpMouseCursorPosition(new_cursor_position: CgPointF64) -> i32;
}

/// Dispatches one OS wheel scroll event (guarded by `ScrollWheelTrigger`).
pub fn send_scroll_wheel(
    trigger: &ScrollWheelTrigger,
    direction: ScrollDirection,
    delta_lines: i32,
) -> Result<(), ScrollError> {
    send_scroll_wheel_pixels(trigger, direction, delta_lines.saturating_mul(36), None)
}

/// Dispatches one smooth pixel-based OS wheel scroll event (optionally warping cursor into
/// `target_point` first so the scroll lands inside the selected viewport rather than a toolbar).
pub fn send_scroll_wheel_pixels(
    _trigger: &ScrollWheelTrigger,
    direction: ScrollDirection,
    delta_pixels: i32,
    target_point: Option<(i32, i32)>,
) -> Result<(), ScrollError> {
    if delta_pixels == 0 {
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    {
        use objc2_core_graphics::{CGEvent, CGEventTapLocation, CGScrollEventUnit};

        if !unsafe { AXIsProcessTrusted() } {
            return Err(ScrollError::PlatformInput(
                "macOS Accessibility permission is required for automatic scrolling".to_string(),
            ));
        }
        if let Some((tx, ty)) = target_point {
            unsafe {
                let _ = CGWarpMouseCursorPosition(CgPointF64 {
                    x: f64::from(tx),
                    y: f64::from(ty),
                });
            }
        }

        let (wheel1, wheel2) = match direction {
            ScrollDirection::Vertical => (delta_pixels, 0),
            ScrollDirection::Horizontal => (0, delta_pixels),
        };
        let event = CGEvent::new_scroll_wheel_event2(
            None,
            CGScrollEventUnit::Pixel,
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
        use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;

        if let Some((tx, ty)) = target_point {
            unsafe {
                let _ = SetCursorPos(tx, ty);
            }
        }
        const WHEEL_DELTA: i32 = 120;
        let lines = (delta_pixels / 36).clamp(-12, 12);
        let lines = if lines == 0 { delta_pixels.signum() } else { lines };
        let flags = match direction {
            ScrollDirection::Vertical => MOUSEEVENTF_WHEEL,
            ScrollDirection::Horizontal => MOUSEEVENTF_HWHEEL,
        };
        let wheel_amount = lines.saturating_mul(WHEEL_DELTA) as u32;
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
        let _ = (direction, target_point);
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

    /// Switches between automatic wheel injection and manual user-driven scrolling mid-session.
    pub fn set_mode(&mut self, mode: ScrollCaptureMode) {
        self.config.mode = mode;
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
            // In Manual mode never auto-stop when the user pauses between scroll gestures.
            if self.config.mode == ScrollCaptureMode::Manual {
                let consecutive = match outcome {
                    StitchFrameOutcome::AutoStopped {
                        consecutive_duplicates,
                    } => consecutive_duplicates,
                    _ => 0,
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
