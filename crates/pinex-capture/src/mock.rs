//! Deterministic mock capture backend generating synthetic 4K displays and snap
//! candidates for headless CI and memory-regression testing.

use pinex_core::geometry::{DisplayInfo, RectI32};
use pinex_core::image_buf::RgbaBuffer;

use crate::{
    CaptureBackend, CaptureError, CaptureSession, DisplayFrame, PermissionStatus, SnapCandidate,
};

/// Specification for a synthetic mock display.
#[derive(Debug, Clone)]
pub struct MockDisplaySpec {
    pub id: u32,
    pub name: String,
    pub bounds: RectI32,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub scale_factor: f64,
    pub is_primary: bool,
}

/// Deterministic headless capture backend.
#[derive(Debug, Clone)]
pub struct MockCaptureBackend {
    displays: Vec<MockDisplaySpec>,
    candidates: Vec<SnapCandidate>,
    permissions: PermissionStatus,
}

impl Default for MockCaptureBackend {
    fn default() -> Self {
        Self::new_4k()
    }
}

impl MockCaptureBackend {
    /// Creates a deterministic single-display 4K (3840x2160 physical, 1920x1080 logical @ 2x) backend.
    pub fn new_4k() -> Self {
        let displays = vec![MockDisplaySpec {
            id: 1,
            name: "Mock 4K Retina".to_string(),
            bounds: RectI32::new(0, 0, 1920, 1080),
            pixel_width: 3840,
            pixel_height: 2160,
            scale_factor: 2.0,
            is_primary: true,
        }];
        let candidates = default_mock_candidates();
        Self {
            displays,
            candidates,
            permissions: PermissionStatus {
                screen_recording: true,
                accessibility: true,
            },
        }
    }

    /// Creates a mock backend with custom display specifications.
    pub fn with_displays(displays: Vec<MockDisplaySpec>) -> Self {
        Self {
            displays,
            candidates: default_mock_candidates(),
            permissions: PermissionStatus {
                screen_recording: true,
                accessibility: true,
            },
        }
    }

    /// Overrides the simulated OS permissions.
    pub fn with_permissions(mut self, permissions: PermissionStatus) -> Self {
        self.permissions = permissions;
        self
    }

    /// Overrides the simulated snap candidates.
    pub fn with_candidates(mut self, candidates: Vec<SnapCandidate>) -> Self {
        self.candidates = candidates;
        self
    }

    fn build_frame(spec: &MockDisplaySpec) -> Result<DisplayFrame, CaptureError> {
        let buffer = generate_synthetic_rgba(spec.pixel_width, spec.pixel_height, spec.id)?;
        let display = DisplayInfo {
            id: spec.id,
            name: spec.name.clone(),
            bounds: spec.bounds,
            scale_factor: spec.scale_factor,
            is_primary: spec.is_primary,
        };
        Ok(DisplayFrame { display, buffer })
    }
}

impl CaptureBackend for MockCaptureBackend {
    fn backend_name(&self) -> &'static str {
        "mock"
    }

    fn check_permissions(&self) -> PermissionStatus {
        self.permissions
    }

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, CaptureError> {
        if self.displays.is_empty() {
            return Err(CaptureError::NoDisplays);
        }
        Ok(self
            .displays
            .iter()
            .map(|d| DisplayInfo {
                id: d.id,
                name: d.name.clone(),
                bounds: d.bounds,
                scale_factor: d.scale_factor,
                is_primary: d.is_primary,
            })
            .collect())
    }

    fn list_snap_candidates(
        &self,
        _exclude_pid: Option<u32>,
        include_elements: bool,
    ) -> Result<Vec<SnapCandidate>, CaptureError> {
        let allow_elements = include_elements && self.permissions.accessibility;
        Ok(self
            .candidates
            .iter()
            .filter(|c| allow_elements || !c.is_element)
            .cloned()
            .collect())
    }

    fn capture_all_displays(
        &self,
        _exclude_window_ids: &[u32],
        include_elements: bool,
    ) -> Result<CaptureSession, CaptureError> {
        if !self.permissions.screen_recording {
            return Err(CaptureError::PermissionDenied {
                permission: "screen_recording",
                guidance: "Grant Screen Recording access in System Settings -> Privacy & Security.",
            });
        }
        if self.displays.is_empty() {
            return Err(CaptureError::NoDisplays);
        }
        let mut frames = Vec::with_capacity(self.displays.len());
        for spec in &self.displays {
            frames.push(Self::build_frame(spec)?);
        }
        let candidates = self.list_snap_candidates(None, include_elements)?;
        Ok(CaptureSession::new(frames, candidates))
    }

    fn capture_display(
        &self,
        display_id: u32,
        _exclude_window_ids: &[u32],
        include_elements: bool,
    ) -> Result<CaptureSession, CaptureError> {
        if !self.permissions.screen_recording {
            return Err(CaptureError::PermissionDenied {
                permission: "screen_recording",
                guidance: "Grant Screen Recording access in System Settings -> Privacy & Security.",
            });
        }
        let spec = self
            .displays
            .iter()
            .find(|d| d.id == display_id)
            .ok_or(CaptureError::DisplayNotFound(display_id))?;
        let frame = Self::build_frame(spec)?;
        let candidates = self.list_snap_candidates(None, include_elements)?;
        Ok(CaptureSession::new(vec![frame], candidates))
    }
}

fn default_mock_candidates() -> Vec<SnapCandidate> {
    vec![
        SnapCandidate {
            bounds: RectI32::new(80, 60, 960, 640),
            title: "pinex - Code Editor".to_string(),
            app_name: "Code".to_string(),
            z_order: 0,
            is_element: false,
            owner_pid: 1001,
            window_handle: 0,
        },
        SnapCandidate {
            bounds: RectI32::new(110, 96, 220, 560),
            title: "Explorer Sidebar".to_string(),
            app_name: "Code".to_string(),
            z_order: 0,
            is_element: true,
            owner_pid: 1001,
            window_handle: 0,
        },
        SnapCandidate {
            bounds: RectI32::new(340, 120, 680, 520),
            title: "Editor Canvas".to_string(),
            app_name: "Code".to_string(),
            z_order: 0,
            is_element: true,
            owner_pid: 1001,
            window_handle: 0,
        },
        SnapCandidate {
            bounds: RectI32::new(820, 180, 980, 720),
            title: "Documentation - Browser".to_string(),
            app_name: "Browser".to_string(),
            z_order: 1,
            is_element: false,
            owner_pid: 1002,
            window_handle: 0,
        },
        SnapCandidate {
            bounds: RectI32::new(200, 540, 760, 440),
            title: "zsh - Terminal".to_string(),
            app_name: "Terminal".to_string(),
            z_order: 2,
            is_element: false,
            owner_pid: 1003,
            window_handle: 0,
        },
    ]
}

/// Fast deterministic 4K synthetic gradient + grid pattern generator.
fn generate_synthetic_rgba(width: u32, height: u32, seed: u32) -> Result<RgbaBuffer, CaptureError> {
    let w = width as usize;
    let h = height as usize;
    let byte_len = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| CaptureError::CaptureFailed("pixel buffer size overflow".to_string()))?;

    let mut pixels = vec![0_u8; byte_len];
    let seed_byte = (seed.wrapping_mul(53) & 0xFF) as u8;

    // Fill row-by-row with a lightweight gradient + 64px calibration grid.
    for y in 0..h {
        let row_start = y * w * 4;
        let g = ((y * 255) / h.max(1)) as u8;
        let y_grid = (y & 63) == 0;
        let row = &mut pixels[row_start..row_start + w * 4];
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if y_grid || (x & 63) == 0 {
                px[0] = 0x38;
                px[1] = 0x42;
                px[2] = 0x52;
                px[3] = 0xFF;
            } else {
                px[0] = ((x * 255) / w.max(1)) as u8;
                px[1] = g;
                px[2] = seed_byte.wrapping_add(((x ^ y) & 0x3F) as u8);
                px[3] = 0xFF;
            }
        }
    }

    RgbaBuffer::from_raw(width, height, pixels)
        .map_err(|e| CaptureError::CaptureFailed(e.to_string()))
}
