//! Native Windows Win32 zero-WebView capture overlay and floating pin windows.

#![cfg(target_os = "windows")]

pub mod overlay;
pub mod pin;

pub use overlay::OverlayHwnd;
pub use pin::PinHwnd;
