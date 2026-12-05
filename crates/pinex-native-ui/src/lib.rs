//! Zero-WebView native capture overlay, floating HUD toolbar, and pinned image window
//! state machines and OS-native macOS (AppKit) / Windows (Win32) implementations.

pub mod events;
pub mod pin_manager;
pub mod state;
pub mod toolbar;

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

pub use events::{
    CaptureCommitAction, FeedbackToastKind, FeedbackToastPayload, NativeUiCallback,
    NativeUiCommand, NativeUiEvent, OcrPanelAction, OcrPanelCallback, OcrPanelStatus,
    PinContextAction, RecordHudAction, RecordHudCallback, RecordHudSnapshot, ScrollHudAction,
    ScrollHudCallback, ScrollHudSnapshot,
};
pub use pin_manager::{
    PinError, PinId, PinManager, PinRotation, PinState, PinSummary, resolve_pin_wheel_action,
};
pub use state::{
    CaptureController, CapturePhase, ControllerOutcome, KeyCode, Modifiers, MouseButton,
    OverlayPickMode, TextEditState, hit_test_resize_handle, hit_test_resize_handle_scaled,
    resize_handle_centers,
};
pub use toolbar::{
    HudLabels, HudPalette, StyleOption, ToolbarAction, ToolbarButton, ToolbarLayout,
    ToolbarPlacement, UiLocale, UiPlatform, UiTheme, hud_labels,
};
