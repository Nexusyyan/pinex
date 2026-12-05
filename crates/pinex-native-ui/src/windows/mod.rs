//! Native Windows Win32 zero-WebView capture overlay, live scroll HUD, and floating pin windows.

#![cfg(target_os = "windows")]

pub mod feedback_toast;
pub mod ocr_panel;
pub mod overlay;
mod overlay_hud;
pub mod pin;
pub mod record_hud;
pub mod scroll_hud;

pub use feedback_toast::FeedbackToastHwnd;
pub use ocr_panel::OcrResultHwnd;
pub use overlay::OverlayHwnd;
pub use pin::PinHwnd;
pub use record_hud::RecordHudHwnd;
pub use scroll_hud::ScrollHudHwnd;
