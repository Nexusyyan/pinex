//! Cross-platform screen capture, display enumeration, window/element snapping,
//! and RAII capture session management for pinex.

use std::sync::atomic::{AtomicU64, Ordering};

use pinex_core::geometry::{DisplayInfo, PointI32, RectI32};
use pinex_core::image_buf::RgbaBuffer;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::debug;

#[cfg(target_os = "macos")]
pub mod macos;
pub mod mock;
pub mod visual_snap;
#[cfg(target_os = "windows")]
pub mod windows;

pub use visual_snap::VisualSnapIndex;

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

/// Errors emitted by capture backends and capture sessions.
#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("permission denied for {permission}: {guidance}")]
    PermissionDenied {
        permission: &'static str,
        guidance: &'static str,
    },
    #[error("no active displays found")]
    NoDisplays,
    #[error("display {0} not found")]
    DisplayNotFound(u32),
    #[error("invalid capture region: {0}")]
    InvalidRegion(String),
    #[error("capture timed out: {0}")]
    Timeout(String),
    #[error("capture failed: {0}")]
    CaptureFailed(String),
    #[error("capture backend unsupported on current platform")]
    UnsupportedPlatform,
}

/// OS privacy permission status relevant to capture and UI snapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PermissionStatus {
    pub screen_recording: bool,
    pub accessibility: bool,
}

/// Specific OS privacy permission that can be requested or opened in System Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionKind {
    ScreenRecording,
    Accessibility,
}

/// A z-ordered desktop window or accessibility UI sub-element candidate for snapping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapCandidate {
    pub bounds: RectI32,
    pub title: String,
    pub app_name: String,
    pub z_order: i32,
    pub is_element: bool,
    #[serde(default)]
    pub owner_pid: i32,
    /// Native OS window handle/number (`HWND` on Windows, `0` when unused or for sub-elements).
    #[serde(default)]
    pub window_handle: u64,
}

impl SnapCandidate {
    /// Returns true if the given logical point lies inside this candidate's bounds.
    pub fn contains_point(&self, pt: PointI32) -> bool {
        pt.x >= self.bounds.x
            && pt.y >= self.bounds.y
            && pt.x < self.bounds.x + self.bounds.width
            && pt.y < self.bounds.y + self.bounds.height
    }
}

/// A single captured display along with its logical geometry and backing RGBA pixels.
#[derive(Debug)]
pub struct DisplayFrame {
    pub display: DisplayInfo,
    pub buffer: RgbaBuffer,
}

impl DisplayFrame {
    /// Effective horizontal pixel-per-point scale derived from buffer vs logical width.
    pub fn effective_scale_x(&self) -> f64 {
        if self.display.bounds.width > 0 {
            f64::from(self.buffer.width()) / f64::from(self.display.bounds.width)
        } else {
            self.display.scale_factor.max(1.0)
        }
    }

    /// Effective vertical pixel-per-point scale derived from buffer vs logical height.
    pub fn effective_scale_y(&self) -> f64 {
        if self.display.bounds.height > 0 {
            f64::from(self.buffer.height()) / f64::from(self.display.bounds.height)
        } else {
            self.display.scale_factor.max(1.0)
        }
    }

    /// Byte size occupied by this display's raw RGBA pixel buffer.
    pub fn pixel_bytes(&self) -> usize {
        self.buffer.byte_len()
    }
}

/// RAII capture session holding frozen display frames and z-ordered snap candidates.
///
/// Dropping the session immediately clears and releases all backing `RgbaBuffer`s so
/// `pinex_core::image_buf` live byte accounting returns to zero.
#[derive(Debug)]
pub struct CaptureSession {
    session_id: u64,
    frames: Vec<DisplayFrame>,
    snap_candidates: Vec<SnapCandidate>,
}

impl CaptureSession {
    /// Creates a new RAII capture session.
    pub fn new(frames: Vec<DisplayFrame>, snap_candidates: Vec<SnapCandidate>) -> Self {
        let session_id = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
        let total_bytes: usize = frames.iter().map(DisplayFrame::pixel_bytes).sum();
        debug!(
            session_id,
            displays = frames.len(),
            candidates = snap_candidates.len(),
            total_bytes,
            "capture session created"
        );
        Self {
            session_id,
            frames,
            snap_candidates,
        }
    }

    /// Monotonic identifier for tracing lifecycle and release events.
    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    /// Captured display frames in this session.
    pub fn frames(&self) -> &[DisplayFrame] {
        &self.frames
    }

    /// Mutable access to captured display frames (e.g. compositing a pin image for annotation).
    pub fn frames_mut(&mut self) -> &mut [DisplayFrame] {
        &mut self.frames
    }

    /// Returns the primary display frame, falling back to the first display if none is primary.
    pub fn primary_frame(&self) -> Option<&DisplayFrame> {
        self.frames
            .iter()
            .find(|f| f.display.is_primary)
            .or_else(|| self.frames.first())
    }

    /// Returns the display frame containing logical point `pt`, falling back to `primary_frame()`.
    pub fn frame_at_point(&self, pt: PointI32) -> Option<&DisplayFrame> {
        self.frames
            .iter()
            .find(|f| {
                let b = f.display.bounds;
                pt.x >= b.x && pt.y >= b.y && pt.x < b.x + b.width && pt.y < b.y + b.height
            })
            .or_else(|| self.primary_frame())
    }

    /// Returns the effective DPI pixel scale used when cropping `rect`.
    /// Matches `crop_virtual_rect`: single-display crops use that display's scale, while
    /// multi-display crops composite at the highest overlapping display scale.
    pub fn effective_scale_for_rect(&self, rect: &RectI32) -> f64 {
        if let Some(frame) = self.frames.iter().find(|f| rect_inside(&f.display.bounds, rect)) {
            return frame.effective_scale_x().max(1.0);
        }
        let mut max_scale = 0.0_f64;
        for frame in &self.frames {
            if rect_intersection(&frame.display.bounds, rect).is_some() {
                max_scale = max_scale
                    .max(frame.effective_scale_x())
                    .max(frame.effective_scale_y());
            }
        }
        if max_scale >= 1.0 {
            max_scale
        } else {
            self.primary_frame()
                .map_or(1.0, |f| f.effective_scale_x().max(1.0))
        }
    }

    /// Returns the OS visual DPI scale factor (`display.scale_factor`, e.g. `2.25` at 225% Windows
    /// scaling or `2.0` on macOS Retina) for the display containing `pt`.
    pub fn ui_scale_for_point(&self, pt: PointI32) -> f64 {
        self.frame_at_point(pt)
            .map_or(1.0, |f| f.display.scale_factor.clamp(1.0, 4.0))
    }

    /// Returns the OS visual DPI scale factor (`display.scale_factor`) for the display containing
    /// the center of `rect`.
    pub fn ui_scale_for_rect(&self, rect: &RectI32) -> f64 {
        let center = PointI32::new(rect.x + rect.width / 2, rect.y + rect.height / 2);
        self.ui_scale_for_point(center)
    }

    /// Z-ordered window and optional accessibility element snap candidates.
    pub fn snap_candidates(&self) -> &[SnapCandidate] {
        &self.snap_candidates
    }

    /// Total raw pixel bytes currently held by this session.
    pub fn total_pixel_bytes(&self) -> usize {
        self.frames.iter().map(DisplayFrame::pixel_bytes).sum()
    }

    /// Union bounding box of all displays in logical virtual-desktop coordinates.
    pub fn virtual_bounds(&self) -> RectI32 {
        let Some(first) = self.frames.first() else {
            return RectI32::new(0, 0, 0, 0);
        };
        let mut min_x = first.display.bounds.x;
        let mut min_y = first.display.bounds.y;
        let mut max_x = first.display.bounds.x + first.display.bounds.width;
        let mut max_y = first.display.bounds.y + first.display.bounds.height;
        for frame in &self.frames[1..] {
            min_x = min_x.min(frame.display.bounds.x);
            min_y = min_y.min(frame.display.bounds.y);
            max_x = max_x.max(frame.display.bounds.x + frame.display.bounds.width);
            max_y = max_y.max(frame.display.bounds.y + frame.display.bounds.height);
        }
        RectI32::new(min_x, min_y, (max_x - min_x).max(0), (max_y - min_y).max(0))
    }

    /// Finds the topmost snap candidate containing `pt`.
    ///
    /// When `include_elements` is true and an accessibility sub-element covers `pt`,
    /// the smallest matching element at the frontmost z-order wins over its parent window.
    pub fn snap_at_point(&self, pt: PointI32, include_elements: bool) -> Option<&SnapCandidate> {
        if include_elements {
            let element = self
                .snap_candidates
                .iter()
                .filter(|c| c.is_element && c.contains_point(pt))
                .min_by_key(|c| (c.z_order, i64::from(c.bounds.width) * i64::from(c.bounds.height)));
            if element.is_some() {
                return element;
            }
        }
        self.snap_candidates
            .iter()
            .filter(|c| !c.is_element && c.contains_point(pt))
            .min_by_key(|c| c.z_order)
    }

    /// Crops a logical virtual-desktop rectangle into a crisp full-DPI `RgbaBuffer`.
    ///
    /// If the rectangle lies within a single display, cropping maps directly into that
    /// display's backing pixel buffer at its native DPI scale. If it spans multiple
    /// displays, pixels are composited at the highest involved display scale.
    pub fn crop_virtual_rect(&self, rect: &RectI32) -> Result<RgbaBuffer, CaptureError> {
        if rect.width <= 0 || rect.height <= 0 {
            return Err(CaptureError::InvalidRegion(format!(
                "non-positive region {}x{}",
                rect.width, rect.height
            )));
        }
        if self.frames.is_empty() {
            return Err(CaptureError::NoDisplays);
        }

        // Fast path: rectangle completely inside a single display.
        if let Some(frame) = self.frames.iter().find(|f| rect_inside(&f.display.bounds, rect)) {
            let sx = frame.effective_scale_x();
            let sy = frame.effective_scale_y();
            let rel_x = rect.x - frame.display.bounds.x;
            let rel_y = rect.y - frame.display.bounds.y;
            let px_x = ((f64::from(rel_x) * sx).round() as i32).max(0);
            let px_y = ((f64::from(rel_y) * sy).round() as i32).max(0);
            let px_w = ((f64::from(rect.width) * sx).round() as i32).max(1);
            let px_h = ((f64::from(rect.height) * sy).round() as i32).max(1);
            let crop_rect = RectI32::new(px_x, px_y, px_w, px_h);
            return frame
                .buffer
                .crop(&crop_rect)
                .map_err(|e| CaptureError::InvalidRegion(e.to_string()));
        }

        // Multi-display composite path.
        let mut max_scale = 1.0_f64;
        let mut any_overlap = false;
        for frame in &self.frames {
            if rect_intersection(&frame.display.bounds, rect).is_some() {
                any_overlap = true;
                max_scale = max_scale.max(frame.effective_scale_x()).max(frame.effective_scale_y());
            }
        }
        if !any_overlap {
            return Err(CaptureError::InvalidRegion(
                "selection does not intersect any captured display".to_string(),
            ));
        }

        let out_w = ((f64::from(rect.width) * max_scale).round() as u32).max(1);
        let out_h = ((f64::from(rect.height) * max_scale).round() as u32).max(1);
        let mut pixels = vec![0_u8; (out_w as usize) * (out_h as usize) * 4];

        for frame in &self.frames {
            let Some(overlap) = rect_intersection(&frame.display.bounds, rect) else {
                continue;
            };
            let src_sx = frame.effective_scale_x();
            let src_sy = frame.effective_scale_y();
            let dst_x0 = (((f64::from(overlap.x - rect.x)) * max_scale).round() as u32).min(out_w);
            let dst_y0 = (((f64::from(overlap.y - rect.y)) * max_scale).round() as u32).min(out_h);
            let dst_x1 =
                (((f64::from(overlap.x + overlap.width - rect.x)) * max_scale).round() as u32)
                    .min(out_w);
            let dst_y1 =
                (((f64::from(overlap.y + overlap.height - rect.y)) * max_scale).round() as u32)
                    .min(out_h);

            let src_pixels = frame.buffer.pixels();
            let src_w = frame.buffer.width() as usize;
            let src_h = frame.buffer.height();
            for dy in dst_y0..dst_y1 {
                let logical_y = f64::from(rect.y) + (f64::from(dy) / max_scale);
                let sy_idx = (((logical_y - f64::from(frame.display.bounds.y)) * src_sy).floor()
                    as i64)
                    .clamp(0, i64::from(src_h.saturating_sub(1)))
                    as usize;
                let dst_row = (dy as usize) * (out_w as usize) * 4;
                let src_row = sy_idx * src_w * 4;

                for dx in dst_x0..dst_x1 {
                    let logical_x = f64::from(rect.x) + (f64::from(dx) / max_scale);
                    let sx_idx =
                        (((logical_x - f64::from(frame.display.bounds.x)) * src_sx).floor() as i64)
                            .clamp(0, i64::from(frame.buffer.width().saturating_sub(1)))
                            as usize;
                    let src_off = src_row + sx_idx * 4;
                    let dst_off = dst_row + (dx as usize) * 4;
                    pixels[dst_off..dst_off + 4]
                        .copy_from_slice(&src_pixels[src_off..src_off + 4]);
                }
            }
        }

        RgbaBuffer::from_raw(out_w, out_h, pixels)
            .map_err(|e| CaptureError::CaptureFailed(e.to_string()))
    }

    /// Explicitly drops all frames and snap candidates ahead of scope exit.
    pub fn release_all(&mut self) {
        let released_bytes = self.total_pixel_bytes();
        let display_count = self.frames.len();
        self.frames.clear();
        self.frames.shrink_to_fit();
        self.snap_candidates.clear();
        self.snap_candidates.shrink_to_fit();
        if released_bytes > 0 || display_count > 0 {
            debug!(
                session_id = self.session_id,
                display_count,
                released_bytes,
                "capture session buffers released"
            );
        }
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        self.release_all();
    }
}

/// Platform-agnostic trait for display capture and window/element snapping.
pub trait CaptureBackend: Send + Sync {
    /// Human-readable backend identifier (e.g. `"macos-screencapturekit"`, `"windows-gdi"`, `"mock"`).
    fn backend_name(&self) -> &'static str;

    /// Non-blocking permission check (never triggers OS popups or scripts).
    fn check_permissions(&self) -> PermissionStatus;

    /// Lists all active desktop displays with logical coordinates and DPI scale factor.
    fn list_displays(&self) -> Result<Vec<DisplayInfo>, CaptureError>;

    /// Lists z-ordered visible windows and optional accessibility UI sub-elements.
    fn list_snap_candidates(
        &self,
        exclude_pid: Option<u32>,
        include_elements: bool,
    ) -> Result<Vec<SnapCandidate>, CaptureError>;

    /// Captures all active displays into a single RAII `CaptureSession`.
    fn capture_all_displays(
        &self,
        exclude_window_ids: &[u32],
        include_elements: bool,
    ) -> Result<CaptureSession, CaptureError>;

    /// Captures a specific display by its OS display ID.
    fn capture_display(
        &self,
        display_id: u32,
        exclude_window_ids: &[u32],
        include_elements: bool,
    ) -> Result<CaptureSession, CaptureError>;

    /// Fast region-only capture skipping window enumeration (used by live scroll-capture loops).
    fn capture_region_fast(
        &self,
        region: RectI32,
        display_id_hint: Option<u32>,
        exclude_window_ids: &[u32],
    ) -> Result<RgbaBuffer, CaptureError> {
        let session = if let Some(display_id) = display_id_hint {
            self.capture_display(display_id, exclude_window_ids, false)?
        } else {
            self.capture_all_displays(exclude_window_ids, false)?
        };
        session.crop_virtual_rect(&region)
    }
}

/// Returns the default native capture backend for the current OS.
pub fn default_backend() -> Box<dyn CaptureBackend> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::MacOsCaptureBackend::new())
    }
    #[cfg(target_os = "windows")]
    {
        Box::new(windows::WindowsCaptureBackend::new())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Box::new(mock::MockCaptureBackend::new_4k())
    }
}

/// Non-blocking OS permission check for the current platform.
pub fn check_permissions() -> PermissionStatus {
    #[cfg(target_os = "macos")]
    {
        macos::check_permissions()
    }
    #[cfg(target_os = "windows")]
    {
        windows::check_permissions()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        PermissionStatus {
            screen_recording: true,
            accessibility: true,
        }
    }
}

/// Registers the app with the OS permission prompt where supported and opens the corresponding
/// System Settings Privacy pane.
pub fn request_permission(kind: PermissionKind) -> Result<PermissionStatus, String> {
    #[cfg(target_os = "macos")]
    {
        macos::request_permission(kind)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = kind;
        Ok(check_permissions())
    }
}

/// Opens the OS System Settings privacy pane for the given permission.
pub fn open_permission_settings(kind: PermissionKind) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        macos::open_permission_settings(kind)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = kind;
        Ok(())
    }
}

fn rect_inside(outer: &RectI32, inner: &RectI32) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.width <= outer.x + outer.width
        && inner.y + inner.height <= outer.y + outer.height
}

fn rect_intersection(a: &RectI32, b: &RectI32) -> Option<RectI32> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.width).min(b.x + b.width);
    let y1 = (a.y + a.height).min(b.y + b.height);
    if x1 > x0 && y1 > y0 {
        Some(RectI32::new(x0, y0, x1 - x0, y1 - y0))
    } else {
        None
    }
}

/// Cross-platform pure filter for Windows `EnumWindows` snap candidates.
///
/// Excludes Pinex's own windows, invisible/0-alpha layered overlays, click-through
/// transparent overlays, and Windows 10/11 desktop/shell ghost host windows while
/// keeping real user apps, dialogs, floating tools, and the bounded Windows Taskbar.
#[must_use]
pub fn should_include_windows_window_candidate(
    app_name: &str,
    class_name: &str,
    title: &str,
    bounds: RectI32,
    is_layered_transparent: bool,
    layered_alpha: Option<u8>,
) -> bool {
    if bounds.width < 24 || bounds.height < 24 {
        return false;
    }
    if is_layered_transparent {
        return false;
    }
    if let Some(alpha) = layered_alpha
        && alpha <= 10
    {
        return false;
    }

    let app_lc = app_name.trim().to_ascii_lowercase();
    if app_lc == "pinex.exe"
        || app_lc == "textinputhost.exe"
        || app_lc == "inputapp.exe"
        || app_lc == "searchhost.exe"
        || app_lc == "startmenuexperiencehost.exe"
        || app_lc == "shellexperiencehost.exe"
        || app_lc == "lockapp.exe"
        || app_lc == "screenclippinghost.exe"
        || app_lc == "nvidia overlay.exe"
        || app_lc == "nvidia share.exe"
        || app_lc == "gamebar.exe"
    {
        return false;
    }

    if class_name == "Progman"
        || class_name == "WorkerW"
        || class_name == "Shell_SecondaryTrayWnd"
        || class_name == "EdgeUiInputTopWndClass"
        || class_name == "ApplicationFrameInputSinkWindow"
        || class_name == "ForegroundStaging"
        || class_name == "MultitaskingViewFrame"
        || class_name == "Windows.UI.Core.CoreWindow" && title.trim().is_empty()
    {
        return false;
    }

    // Keep bounded Taskbar (`Shell_TrayWnd`), but exclude untitled explorer desktop helpers.
    if title.trim().is_empty()
        && app_lc == "explorer.exe"
        && class_name != "Shell_TrayWnd"
    {
        return false;
    }

    true
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::mock::{MockCaptureBackend, MockDisplaySpec};
    use pinex_core::image_buf::live_buffer_bytes;

    // Serialize tests in this crate binary that allocate RgbaBuffers so the
    // global `live_buffer_bytes()` counter is never perturbed by sibling tests.
    static BUFFER_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn session_raii_drop_releases_all_pixel_bytes() {
        let _guard = BUFFER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let before = live_buffer_bytes();
        let backend = MockCaptureBackend::new_4k();
        {
            let session = backend
                .capture_all_displays(&[], true)
                .expect("mock 4k capture");
            assert_eq!(session.frames().len(), 1);
            assert_eq!(session.total_pixel_bytes(), 3840 * 2160 * 4);
            assert!(live_buffer_bytes() >= before + (3840 * 2160 * 4) as u64);

            let primary = session.primary_frame().expect("primary frame");
            assert_eq!(primary.buffer.width(), 3840);
            assert_eq!(primary.buffer.height(), 2160);
        }
        assert_eq!(live_buffer_bytes(), before);
    }

    #[test]
    fn snap_at_point_respects_z_order_and_elements() {
        let _guard = BUFFER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let backend = MockCaptureBackend::new_4k();
        let session = backend
            .capture_all_displays(&[], true)
            .expect("mock capture");
        let pt = PointI32::new(160, 120);

        let win_only = session.snap_at_point(pt, false).expect("window snap");
        assert!(!win_only.is_element);

        let with_elem = session.snap_at_point(pt, true).expect("element snap");
        assert!(with_elem.is_element);
    }

    #[test]
    fn crop_virtual_rect_handles_single_and_multi_display() {
        let _guard = BUFFER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let specs = vec![
            MockDisplaySpec {
                id: 1,
                name: "Left".to_string(),
                bounds: RectI32::new(0, 0, 100, 100),
                pixel_width: 200,
                pixel_height: 200,
                scale_factor: 2.0,
                is_primary: true,
            },
            MockDisplaySpec {
                id: 2,
                name: "Right".to_string(),
                bounds: RectI32::new(100, 0, 100, 100),
                pixel_width: 100,
                pixel_height: 100,
                scale_factor: 1.0,
                is_primary: false,
            },
        ];
        let backend = MockCaptureBackend::with_displays(specs);
        let session = backend
            .capture_all_displays(&[], false)
            .expect("dual display capture");

        assert_eq!(session.virtual_bounds(), RectI32::new(0, 0, 200, 100));

        // Single display crop at 2x DPI.
        let single = session
            .crop_virtual_rect(&RectI32::new(10, 20, 30, 40))
            .expect("single crop");
        assert_eq!(single.width(), 60);
        assert_eq!(single.height(), 80);

        // Multi-display spanning crop at max scale (2x).
        let spanning = session
            .crop_virtual_rect(&RectI32::new(80, 10, 40, 20))
            .expect("multi crop");
        assert_eq!(spanning.width(), 80);
        assert_eq!(spanning.height(), 40);

        // Multi-display point lookup and effective scale lookup.
        assert_eq!(
            session.frame_at_point(PointI32::new(50, 50)).map(|f| f.display.id),
            Some(1)
        );
        assert_eq!(
            session.frame_at_point(PointI32::new(150, 50)).map(|f| f.display.id),
            Some(2)
        );
        assert!((session.effective_scale_for_rect(&RectI32::new(10, 10, 20, 20)) - 2.0).abs() < 0.01);
        assert!((session.effective_scale_for_rect(&RectI32::new(110, 10, 20, 20)) - 1.0).abs() < 0.01);
        assert!((session.effective_scale_for_rect(&RectI32::new(80, 10, 40, 20)) - 2.0).abs() < 0.01);
    }

    #[test]
    fn permission_denied_returns_structured_error() {
        let _guard = BUFFER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let backend = MockCaptureBackend::new_4k().with_permissions(PermissionStatus {
            screen_recording: false,
            accessibility: false,
        });
        let err = backend
            .capture_all_displays(&[], false)
            .expect_err("denied permission should error");
        assert!(matches!(
            err,
            CaptureError::PermissionDenied {
                permission: "screen_recording",
                ..
            }
        ));
    }

    #[test]
    fn windows_window_filter_skips_ghost_overlays_and_keeps_real_windows_and_taskbar() {
        let normal = RectI32::new(100, 100, 1280, 800);
        assert!(should_include_windows_window_candidate(
            "Code.exe",
            "Chrome_WidgetWin_1",
            "pinex - Visual Studio Code",
            normal,
            false,
            None,
        ));
        // Bounded taskbar is snap-able.
        assert!(should_include_windows_window_candidate(
            "explorer.exe",
            "Shell_TrayWnd",
            "",
            RectI32::new(0, 1032, 1920, 48),
            false,
            None,
        ));
        // Click-through layered overlays and 0-alpha ghosts must be excluded.
        assert!(!should_include_windows_window_candidate(
            "Overlay.exe",
            "CustomOverlay",
            "HUD",
            normal,
            true,
            Some(255),
        ));
        assert!(!should_include_windows_window_candidate(
            "Ghost.exe",
            "GhostWnd",
            "Hidden",
            normal,
            false,
            Some(0),
        ));
        // Windows shell ghosts and desktop backdrops must be excluded.
        assert!(!should_include_windows_window_candidate(
            "TextInputHost.exe",
            "Windows.UI.Core.CoreWindow",
            "Windows Input Experience",
            RectI32::new(0, 0, 1920, 1080),
            false,
            None,
        ));
        assert!(!should_include_windows_window_candidate(
            "explorer.exe",
            "WorkerW",
            "",
            RectI32::new(0, 0, 1920, 1080),
            false,
            None,
        ));
        assert!(!should_include_windows_window_candidate(
            "pinex.exe",
            "PinexToolsOverlayHwnd",
            "pinex",
            RectI32::new(0, 0, 1920, 1080),
            false,
            None,
        ));
    }
}
