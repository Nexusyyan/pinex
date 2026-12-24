//! Pure-Rust floating pin manager with zoom, opacity, rotation/flip, click-through,
//! collapse, in-place re-annotation, idle lossless compression, and deterministic Drop release.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use pinex_canvas::doc::AnnotationDoc;
use pinex_canvas::render::{render_annotated, render_annotated_with_scales};
use pinex_core::config::PinScrollAction;
use pinex_core::geometry::RectI32;
use pinex_core::image_buf::{CompressedPinImage, RgbaBuffer};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::debug;

/// Unique identifier for an active pinned image window.
pub type PinId = u64;

pub const MIN_PIN_SCALE: f32 = 0.1;
pub const MAX_PIN_SCALE: f32 = 10.0;
pub const MIN_PIN_OPACITY: f32 = 0.15;
pub const MAX_PIN_OPACITY: f32 = 1.0;

/// Resolves the effective scroll wheel action for a pin window given the user's configured
/// default `scroll_action` and whether the `Shift` modifier is held.
///
/// - When `default_action == PinScrollAction::Zoom`: plain scroll zooms, `Shift`+scroll adjusts opacity.
/// - When `default_action == PinScrollAction::Opacity`: plain scroll adjusts opacity, `Shift`+scroll zooms.
#[must_use]
pub const fn resolve_pin_wheel_action(
    default_action: PinScrollAction,
    shift_down: bool,
) -> PinScrollAction {
    match (default_action, shift_down) {
        (PinScrollAction::Zoom, false) | (PinScrollAction::Opacity, true) => PinScrollAction::Zoom,
        (PinScrollAction::Opacity, false) | (PinScrollAction::Zoom, true) => {
            PinScrollAction::Opacity
        }
    }
}

/// Errors emitted by `PinState` / `PinManager`.
#[derive(Debug, Error)]
pub enum PinError {
    #[error("pin {0} not found")]
    NotFound(PinId),
    #[error("failed to compress or decompress pin buffer: {0}")]
    Codec(String),
    #[error("failed to render pin annotations: {0}")]
    Render(String),
}

/// Clockwise 90-degree rotation increments for pinned images.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PinRotation {
    #[default]
    Deg0,
    Deg90,
    Deg180,
    Deg270,
}

impl PinRotation {
    pub fn rotate_cw(self) -> Self {
        match self {
            Self::Deg0 => Self::Deg90,
            Self::Deg90 => Self::Deg180,
            Self::Deg180 => Self::Deg270,
            Self::Deg270 => Self::Deg0,
        }
    }

    pub fn rotate_ccw(self) -> Self {
        match self {
            Self::Deg0 => Self::Deg270,
            Self::Deg90 => Self::Deg0,
            Self::Deg180 => Self::Deg90,
            Self::Deg270 => Self::Deg180,
        }
    }

    pub fn degrees(self) -> u16 {
        match self {
            Self::Deg0 => 0,
            Self::Deg90 => 90,
            Self::Deg180 => 180,
            Self::Deg270 => 270,
        }
    }

    pub fn swaps_axes(self) -> bool {
        matches!(self, Self::Deg90 | Self::Deg270)
    }
}

/// Serializable metadata summary of an active pin for Tauri Settings / Diagnostics IPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinSummary {
    pub id: PinId,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub scale: f32,
    pub opacity: f32,
    pub rotation: u16,
    pub flip_h: bool,
    pub flip_v: bool,
    pub click_through: bool,
    pub collapsed: bool,
    pub compressed: bool,
    pub memory_bytes: u64,
}

#[derive(Debug)]
enum PinImageStorage {
    Uncompressed(RgbaBuffer),
    Compressed(CompressedPinImage),
}

/// Complete state of a single floating pinned image window.
#[derive(Debug)]
pub struct PinState {
    pub pin_id: PinId,
    pub bounds: RectI32,
    base_width: u32,
    base_height: u32,
    storage: PinImageStorage,
    pub annotations: AnnotationDoc,
    pub scale: f32,
    pub opacity: f32,
    pub rotation: PinRotation,
    pub flip_h: bool,
    pub flip_v: bool,
    pub click_through: bool,
    pub collapsed: bool,
    pub annotating: bool,
    pub last_active: Instant,
}

impl PinState {
    /// Creates a new pin state owning `buffer`.
    pub fn new(pin_id: PinId, bounds: RectI32, buffer: RgbaBuffer, default_opacity: f32) -> Self {
        let base_width = buffer.width();
        let base_height = buffer.height();
        Self {
            pin_id,
            bounds,
            base_width,
            base_height,
            storage: PinImageStorage::Uncompressed(buffer),
            annotations: AnnotationDoc::new(),
            scale: 1.0,
            opacity: default_opacity.clamp(MIN_PIN_OPACITY, MAX_PIN_OPACITY),
            rotation: PinRotation::Deg0,
            flip_h: false,
            flip_v: false,
            click_through: false,
            collapsed: false,
            annotating: false,
            last_active: Instant::now(),
        }
    }

    /// Marks this pin as recently interacted with.
    pub fn touch(&mut self) {
        self.last_active = Instant::now();
    }

    /// Sets `last_active` explicitly (useful for deterministic idle-compression tests).
    pub fn set_last_active(&mut self, instant: Instant) {
        self.last_active = instant;
    }

    /// Returns true if pixel storage is currently in lossless compressed form.
    pub fn is_compressed(&self) -> bool {
        matches!(self.storage, PinImageStorage::Compressed(_))
    }

    /// Current RAM footprint of this pin's image payload (raw RGBA or compressed bytes).
    pub fn memory_bytes(&self) -> u64 {
        match &self.storage {
            PinImageStorage::Uncompressed(buf) => buf.byte_len() as u64,
            PinImageStorage::Compressed(img) => img.compressed_bytes() as u64,
        }
    }

    /// Logical unscaled dimensions accounting for current 90/270-degree rotation.
    pub fn oriented_pixel_size(&self) -> (u32, u32) {
        if self.rotation.swaps_axes() {
            (self.base_height, self.base_width)
        } else {
            (self.base_width, self.base_height)
        }
    }

    /// Moves the pin window's top-left corner in virtual desktop coordinates.
    pub fn move_to(&mut self, x: i32, y: i32) {
        self.bounds.x = x;
        self.bounds.y = y;
        self.touch();
    }

    /// Sets display scale clamped strictly to `[0.1, 10.0]` and updates window bounds.
    pub fn set_scale(&mut self, scale: f32) {
        let clamped = scale.clamp(MIN_PIN_SCALE, MAX_PIN_SCALE);
        let prev = self.scale.max(MIN_PIN_SCALE);
        let ratio = clamped / prev;
        self.scale = clamped;
        self.bounds.width = ((self.bounds.width as f32) * ratio).round().max(32.0) as i32;
        self.bounds.height = ((self.bounds.height as f32) * ratio).round().max(32.0) as i32;
        self.touch();
    }

    /// Adjusts zoom scale smoothly from a scroll wheel delta (positive zooms in).
    pub fn zoom_by_wheel(&mut self, delta: f32) {
        let factor = if delta >= 0.0 { 1.1 } else { 1.0 / 1.1 };
        self.set_scale(self.scale * factor);
    }

    /// Sets opacity clamped strictly to `[0.15, 1.0]`.
    pub fn set_opacity(&mut self, opacity: f32) {
        self.opacity = opacity.clamp(MIN_PIN_OPACITY, MAX_PIN_OPACITY);
        self.touch();
    }

    /// Adjusts opacity by 5% steps via scroll wheel.
    pub fn adjust_opacity_by_wheel(&mut self, delta: f32) {
        let step = if delta >= 0.0 { 0.05 } else { -0.05 };
        self.set_opacity(self.opacity + step);
    }

    /// Applies a scroll wheel event respecting `default_action` and `Shift` override.
    ///
    /// Returns the effective [`PinScrollAction`] that was executed.
    pub fn apply_wheel(
        &mut self,
        default_action: PinScrollAction,
        shift_down: bool,
        delta: f32,
    ) -> PinScrollAction {
        let effective = resolve_pin_wheel_action(default_action, shift_down);
        if delta.abs() <= f32::EPSILON {
            return effective;
        }
        match effective {
            PinScrollAction::Opacity => self.adjust_opacity_by_wheel(delta),
            PinScrollAction::Zoom => {
                if !self.collapsed {
                    self.zoom_by_wheel(delta);
                }
            }
        }
        effective
    }

    /// Rotates 90 degrees clockwise and swaps logical bounds dimensions.
    pub fn rotate_cw(&mut self) {
        self.rotation = self.rotation.rotate_cw();
        std::mem::swap(&mut self.bounds.width, &mut self.bounds.height);
        self.touch();
    }

    /// Rotates 90 degrees counter-clockwise and swaps logical bounds dimensions.
    pub fn rotate_ccw(&mut self) {
        self.rotation = self.rotation.rotate_ccw();
        std::mem::swap(&mut self.bounds.width, &mut self.bounds.height);
        self.touch();
    }

    /// Toggles horizontal mirroring.
    pub fn toggle_flip_h(&mut self) {
        self.flip_h = !self.flip_h;
        self.touch();
    }

    /// Toggles vertical mirroring.
    pub fn toggle_flip_v(&mut self) {
        self.flip_v = !self.flip_v;
        self.touch();
    }

    /// Enables or disables click-through (`ignoresMouseEvents` / `WS_EX_TRANSPARENT`).
    pub fn set_click_through(&mut self, enabled: bool) {
        self.click_through = enabled;
        self.touch();
    }

    /// Toggles collapsed thumbnail bar mode.
    pub fn toggle_collapsed(&mut self) {
        self.collapsed = !self.collapsed;
        self.touch();
    }

    /// Enters interactive annotation mode for this pin, expanding it if collapsed and returning
    /// its current display bounds together with the rendered RGBA pixels to annotate.
    pub fn begin_annotation(&mut self) -> Result<(RectI32, RgbaBuffer), PinError> {
        self.collapsed = false;
        self.annotating = true;
        let rendered = self.render_baked_rgba()?;
        self.touch();
        Ok((self.bounds, rendered))
    }

    /// Cancels interactive annotation mode without altering the pin's pixels.
    pub fn cancel_annotation(&mut self) {
        self.annotating = false;
        self.touch();
    }

    /// Commits vector annotations drawn in overlay `selection` space onto the pin's canonical
    /// RGBA pixels, clears `annotating`, and returns the updated baked image for immediate redraw.
    pub fn commit_annotation_doc(
        &mut self,
        doc: &AnnotationDoc,
        selection: RectI32,
        ui_scale: f32,
    ) -> Result<RgbaBuffer, PinError> {
        self.annotating = false;
        let current = self.render_baked_rgba()?;
        if doc.is_empty() {
            self.touch();
            return Ok(current);
        }

        let sel_w = selection.width.max(1) as f32;
        let sel_h = selection.height.max(1) as f32;
        let coord_scale_x = (current.width() as f32) / sel_w;
        let coord_scale_y = (current.height() as f32) / sel_h;
        let coord_scale = ((coord_scale_x + coord_scale_y) * 0.5).max(0.05);
        let style_scale = (ui_scale.clamp(1.0, 4.0) * coord_scale).max(0.05);

        let updated = render_annotated_with_scales(&current, doc, coord_scale, style_scale)
            .map_err(|e| PinError::Render(e.to_string()))?;
        self.base_width = updated.width();
        self.base_height = updated.height();
        self.storage = PinImageStorage::Uncompressed(updated.clone());
        self.annotations = AnnotationDoc::new();
        self.rotation = PinRotation::Deg0;
        self.flip_h = false;
        self.flip_v = false;
        self.touch();
        Ok(updated)
    }

    /// Compresses the uncompressed RGBA buffer into a lossless `CompressedPinImage`
    /// and immediately drops the raw RGBA allocation.
    pub fn compress_if_uncompressed(&mut self) -> Result<bool, PinError> {
        let PinImageStorage::Uncompressed(ref buf) = self.storage else {
            return Ok(false);
        };
        let raw_bytes = buf.byte_len();
        let compressed =
            CompressedPinImage::from_rgba(buf).map_err(|e| PinError::Codec(e.to_string()))?;
        let comp_bytes = compressed.compressed_bytes();
        self.storage = PinImageStorage::Compressed(compressed);
        debug!(
            pin_id = self.pin_id,
            raw_bytes,
            comp_bytes,
            "compressed idle pin image"
        );
        Ok(true)
    }

    /// Ensures the backing buffer is decompressed in memory for active rendering/editing.
    pub fn ensure_uncompressed(&mut self) -> Result<&RgbaBuffer, PinError> {
        if let PinImageStorage::Compressed(ref comp) = self.storage {
            let decoded = comp
                .decompress()
                .map_err(|e| PinError::Codec(e.to_string()))?;
            self.storage = PinImageStorage::Uncompressed(decoded);
        }
        self.touch();
        match &self.storage {
            PinImageStorage::Uncompressed(buf) => Ok(buf),
            PinImageStorage::Compressed(_) => unreachable!(),
        }
    }

    /// Bakes all in-place vector annotations plus rotation and flip transforms into a
    /// fresh `RgbaBuffer` suitable for display, Copy, Save, or OCR.
    pub fn render_baked_rgba(&mut self) -> Result<RgbaBuffer, PinError> {
        let rotation = self.rotation;
        let flip_h = self.flip_h;
        let flip_v = self.flip_v;
        let has_annotations = !self.annotations.is_empty();

        // Ensure raw buffer is available.
        let _ = self.ensure_uncompressed()?;
        let base = match &self.storage {
            PinImageStorage::Uncompressed(buf) => buf,
            PinImageStorage::Compressed(_) => unreachable!(),
        };

        let annotated = if has_annotations {
            render_annotated(base, &self.annotations, 1.0)
                .map_err(|e| PinError::Render(e.to_string()))?
        } else {
            base.clone()
        };

        transform_rgba(&annotated, rotation, flip_h, flip_v)
            .map_err(|e| PinError::Render(e.to_string()))
    }

    /// Produces a serializable summary for Settings / Memory Diagnostics IPC.
    pub fn summary(&self) -> PinSummary {
        let (w, h) = self.oriented_pixel_size();
        PinSummary {
            id: self.pin_id,
            width: w,
            height: h,
            x: self.bounds.x,
            y: self.bounds.y,
            scale: self.scale,
            opacity: self.opacity,
            rotation: self.rotation.degrees(),
            flip_h: self.flip_h,
            flip_v: self.flip_v,
            click_through: self.click_through,
            collapsed: self.collapsed,
            compressed: self.is_compressed(),
            memory_bytes: self.memory_bytes(),
        }
    }
}

/// Manages all live pinned images, idle compression sweeps, global click-through,
/// and deterministic memory release.
#[derive(Debug, Default)]
pub struct PinManager {
    pins: BTreeMap<PinId, PinState>,
    next_id: PinId,
    global_click_through: bool,
}

impl PinManager {
    pub fn new() -> Self {
        Self {
            pins: BTreeMap::new(),
            next_id: 1,
            global_click_through: false,
        }
    }

    /// Creates a new pin and returns its assigned `PinId`.
    pub fn create_pin(&mut self, bounds: RectI32, buffer: RgbaBuffer, default_opacity: f32) -> PinId {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let mut pin = PinState::new(id, bounds, buffer, default_opacity);
        pin.click_through = self.global_click_through;
        debug!(pin_id = id, memory_bytes = pin.memory_bytes(), "created pin");
        self.pins.insert(id, pin);
        id
    }

    pub fn get(&self, pin_id: PinId) -> Option<&PinState> {
        self.pins.get(&pin_id)
    }

    pub fn get_mut(&mut self, pin_id: PinId) -> Option<&mut PinState> {
        self.pins.get_mut(&pin_id)
    }

    /// Explicitly destroys a pin and drops its backing RGBA / compressed buffer immediately.
    pub fn destroy_pin(&mut self, pin_id: PinId) -> bool {
        if let Some(pin) = self.pins.remove(&pin_id) {
            debug!(pin_id, freed_bytes = pin.memory_bytes(), "destroyed pin");
            drop(pin);
            true
        } else {
            false
        }
    }

    /// Destroys all active pins, returning the number of pins closed.
    pub fn close_all(&mut self) -> usize {
        let count = self.pins.len();
        self.pins.clear();
        self.global_click_through = false;
        debug!(count, "closed all pins");
        count
    }

    /// Toggles click-through mode across all active pins and returns the new state.
    pub fn toggle_all_click_through(&mut self) -> bool {
        self.global_click_through = !self.global_click_through;
        for pin in self.pins.values_mut() {
            pin.click_through = self.global_click_through;
        }
        self.global_click_through
    }

    /// Compresses every uncompressed pin that has been idle for at least `idle_after`.
    pub fn compress_idle_pins(&mut self, idle_after: Duration) -> usize {
        let now = Instant::now();
        let mut compressed_count = 0usize;
        for pin in self.pins.values_mut() {
            if !pin.is_compressed()
                && !pin.annotating
                && now.saturating_duration_since(pin.last_active) >= idle_after
                && pin.compress_if_uncompressed().unwrap_or(false)
            {
                compressed_count += 1;
            }
        }
        compressed_count
    }

    /// Immediately compresses all uncompressed pins (invoked from Memory Diagnostics).
    pub fn compress_all_now(&mut self) -> usize {
        let mut compressed_count = 0usize;
        for pin in self.pins.values_mut() {
            if !pin.is_compressed() && pin.compress_if_uncompressed().unwrap_or(false) {
                compressed_count += 1;
            }
        }
        compressed_count
    }

    /// Number of currently active pins.
    pub fn active_count(&self) -> usize {
        self.pins.len()
    }

    /// Total bytes across all active pins (raw RGBA + compressed payloads).
    pub fn total_pixel_bytes(&self) -> u64 {
        self.pins.values().map(PinState::memory_bytes).sum()
    }

    /// Returns summaries of all active pins ordered by `PinId`.
    pub fn summaries(&self) -> Vec<PinSummary> {
        self.pins.values().map(PinState::summary).collect()
    }

    /// Clears `annotating` on every active pin except `keep_pin_id`.
    pub fn clear_other_annotating(&mut self, keep_pin_id: Option<PinId>) {
        for (&id, pin) in &mut self.pins {
            if Some(id) != keep_pin_id {
                pin.annotating = false;
            }
        }
    }
}

/// Applies 90-degree rotation increments and horizontal/vertical flips to an `RgbaBuffer`.
pub fn transform_rgba(
    src: &RgbaBuffer,
    rotation: PinRotation,
    flip_h: bool,
    flip_v: bool,
) -> Result<RgbaBuffer, String> {
    if rotation == PinRotation::Deg0 && !flip_h && !flip_v {
        return Ok(src.clone());
    }

    let sw = src.width() as usize;
    let sh = src.height() as usize;
    let src_pixels = src.pixels();
    let (dw, dh) = if rotation.swaps_axes() { (sh, sw) } else { (sw, sh) };
    let mut out = vec![0_u8; dw * dh * 4];

    for sy in 0..sh {
        for sx in 0..sw {
            let (mut dx, mut dy) = match rotation {
                PinRotation::Deg0 => (sx, sy),
                PinRotation::Deg90 => (sh - 1 - sy, sx),
                PinRotation::Deg180 => (sw - 1 - sx, sh - 1 - sy),
                PinRotation::Deg270 => (sy, sw - 1 - sx),
            };
            if flip_h {
                dx = dw - 1 - dx;
            }
            if flip_v {
                dy = dh - 1 - dy;
            }
            let src_off = (sy * sw + sx) * 4;
            let dst_off = (dy * dw + dx) * 4;
            out[dst_off..dst_off + 4].copy_from_slice(&src_pixels[src_off..src_off + 4]);
        }
    }

    RgbaBuffer::from_raw(dw as u32, dh as u32, out).map_err(|e| e.to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use super::*;
    use pinex_core::image_buf::live_buffer_bytes;

    // Serialize unit tests in this crate binary that allocate RgbaBuffers so
    // `live_buffer_bytes()` delta assertions are deterministic under parallel runs.
    pub(crate) static BUFFER_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn solid_buf(w: u32, h: u32, rgba: [u8; 4]) -> RgbaBuffer {
        RgbaBuffer::new_solid(w, h, rgba).expect("solid buf")
    }

    #[test]
    fn pin_bounds_clamp_scale_opacity_and_transforms() {
        let _guard = BUFFER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut mgr = PinManager::new();
        let buf = solid_buf(200, 100, [0x22, 0x44, 0x88, 0xFF]);
        let id = mgr.create_pin(RectI32::new(50, 60, 200, 100), buf, 1.0);

        let pin = mgr.get_mut(id).expect("pin exists");
        pin.set_scale(50.0);
        assert!((pin.scale - MAX_PIN_SCALE).abs() < 1e-4);
        pin.set_scale(0.01);
        assert!((pin.scale - MIN_PIN_SCALE).abs() < 1e-4);

        pin.set_opacity(0.0);
        assert!((pin.opacity - MIN_PIN_OPACITY).abs() < 1e-4);
        pin.set_opacity(5.0);
        assert!((pin.opacity - MAX_PIN_OPACITY).abs() < 1e-4);

        pin.rotate_cw();
        assert_eq!(pin.rotation, PinRotation::Deg90);
        assert_eq!(pin.oriented_pixel_size(), (100, 200));

        pin.toggle_flip_h();
        pin.toggle_flip_v();
        assert!(pin.flip_h && pin.flip_v);

        let baked = pin.render_baked_rgba().expect("render baked");
        assert_eq!(baked.width(), 100);
        assert_eq!(baked.height(), 200);
    }

    #[test]
    fn idle_compression_frees_raw_rgba_and_destroy_zeros_live_bytes() {
        let _guard = BUFFER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let before = live_buffer_bytes();
        let mut mgr = PinManager::new();
        let buf = solid_buf(512, 512, [0x10, 0x80, 0xF0, 0xFF]);
        let raw_size = (512 * 512 * 4) as u64;
        let id = mgr.create_pin(RectI32::new(0, 0, 512, 512), buf, 0.95);
        assert!(live_buffer_bytes() >= before + raw_size);

        // Backdate last_active so idle sweep compresses immediately.
        mgr.get_mut(id)
            .unwrap()
            .set_last_active(Instant::now() - Duration::from_secs(120));
        let compressed = mgr.compress_idle_pins(Duration::from_secs(60));
        assert_eq!(compressed, 1);
        assert!(mgr.get(id).unwrap().is_compressed());
        assert!(mgr.total_pixel_bytes() < raw_size / 10);
        assert_eq!(live_buffer_bytes(), before);

        // On-demand decompression restores pixel access seamlessly.
        let decompressed_dims = {
            let pin = mgr.get_mut(id).unwrap();
            let raw = pin.ensure_uncompressed().expect("decompress");
            (raw.width(), raw.height())
        };
        assert_eq!(decompressed_dims, (512, 512));

        // Explicit destroy drops all buffers cleanly.
        assert!(mgr.destroy_pin(id));
        assert_eq!(mgr.active_count(), 0);
        assert_eq!(live_buffer_bytes(), before);
    }

    #[test]
    fn global_click_through_toggles_all_active_pins() {
        let _guard = BUFFER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut mgr = PinManager::new();
        let a = mgr.create_pin(RectI32::new(0, 0, 100, 100), solid_buf(100, 100, [1, 2, 3, 255]), 1.0);
        let b = mgr.create_pin(RectI32::new(120, 0, 100, 100), solid_buf(100, 100, [4, 5, 6, 255]), 1.0);
        assert!(mgr.toggle_all_click_through());
        assert!(mgr.get(a).unwrap().click_through);
        assert!(mgr.get(b).unwrap().click_through);
        assert!(!mgr.toggle_all_click_through());
        assert!(!mgr.get(a).unwrap().click_through);
        assert_eq!(mgr.close_all(), 2);
    }

    #[test]
    fn pin_scroll_wheel_resolves_zoom_and_opacity_with_shift_modifier() {
        let _guard = BUFFER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            resolve_pin_wheel_action(PinScrollAction::Zoom, false),
            PinScrollAction::Zoom
        );
        assert_eq!(
            resolve_pin_wheel_action(PinScrollAction::Zoom, true),
            PinScrollAction::Opacity
        );
        assert_eq!(
            resolve_pin_wheel_action(PinScrollAction::Opacity, false),
            PinScrollAction::Opacity
        );
        assert_eq!(
            resolve_pin_wheel_action(PinScrollAction::Opacity, true),
            PinScrollAction::Zoom
        );

        let mut pin = PinState::new(
            1,
            RectI32::new(0, 0, 200, 100),
            solid_buf(200, 100, [10, 20, 30, 255]),
            0.8,
        );

        // Opacity mode without Shift changes opacity and leaves scale untouched.
        assert_eq!(
            pin.apply_wheel(PinScrollAction::Opacity, false, -1.0),
            PinScrollAction::Opacity
        );
        assert!((pin.opacity - 0.75).abs() < 1e-4);
        assert!((pin.scale - 1.0).abs() < 1e-4);

        // Opacity mode with Shift zooms and leaves opacity untouched.
        assert_eq!(
            pin.apply_wheel(PinScrollAction::Opacity, true, 1.0),
            PinScrollAction::Zoom
        );
        assert!(pin.scale > 1.0);
        assert!((pin.opacity - 0.75).abs() < 1e-4);

        // Zoom mode without Shift zooms and leaves opacity untouched.
        let prev_scale = pin.scale;
        assert_eq!(
            pin.apply_wheel(PinScrollAction::Zoom, false, 1.0),
            PinScrollAction::Zoom
        );
        assert!(pin.scale > prev_scale);
        assert!((pin.opacity - 0.75).abs() < 1e-4);

        // Zoom mode with Shift adjusts opacity and leaves scale untouched.
        let prev_scale = pin.scale;
        assert_eq!(
            pin.apply_wheel(PinScrollAction::Zoom, true, 1.0),
            PinScrollAction::Opacity
        );
        assert!((pin.opacity - 0.80).abs() < 1e-4);
        assert!((pin.scale - prev_scale).abs() < 1e-4);
    }

    #[test]
    fn pin_annotation_begin_draw_commit_updates_baked_pixels_and_cancel_preserves_original() {
        let _guard = BUFFER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use crate::events::CaptureCommitAction;
        use crate::state::{
            CaptureController, CapturePhase, ControllerOutcome, KeyCode, Modifiers, MouseButton,
        };
        use crate::toolbar::UiLocale;
        use pinex_core::geometry::PointI32;

        let mut mgr = PinManager::new();
        let bounds = RectI32::new(100, 100, 120, 80);
        let original = solid_buf(120, 80, [255, 255, 255, 255]);
        let pin_id = mgr.create_pin(bounds, original.clone(), 1.0);

        // 1. Begin annotation marks pin active (protecting it from idle compression).
        let (edit_bounds, rendered_before) = mgr
            .get_mut(pin_id)
            .unwrap()
            .begin_annotation()
            .expect("begin annotation");
        assert_eq!(edit_bounds, bounds);
        assert_eq!(rendered_before.pixels(), original.pixels());
        assert!(mgr.get(pin_id).unwrap().annotating);
        mgr.get_mut(pin_id)
            .unwrap()
            .set_last_active(Instant::now() - Duration::from_secs(300));
        assert_eq!(mgr.compress_idle_pins(Duration::from_secs(10)), 0);

        // 2. Drive CaptureController in pin edit mode: draw a Freehand stroke and commit with Copy.
        let mut controller = CaptureController::new(RectI32::new(0, 0, 800, 600));
        controller.begin_pin_annotation(pin_id, edit_bounds, UiLocale::En);
        assert_eq!(*controller.phase(), CapturePhase::Annotating);
        assert_eq!(controller.pin_edit_id(), Some(pin_id));

        // Stroke horizontally across the center of the pin (y = 140 => local y = 40, x = 120..200).
        let _ = controller.on_mouse_down(
            PointI32::new(120, 140),
            MouseButton::Left,
            Modifiers::default(),
        );
        let _ = controller.on_mouse_move(PointI32::new(160, 140));
        let _ = controller.on_mouse_move(PointI32::new(200, 140));
        let _ = controller.on_mouse_up(PointI32::new(200, 140), MouseButton::Left);
        assert_eq!(controller.doc().ops().len(), 1);

        let commit = controller.on_key_down(KeyCode::Enter, Modifiers::default());
        assert_eq!(commit, ControllerOutcome::Committed(CaptureCommitAction::Copy));

        // 3. Commit onto PinState and verify updated pixels differ along the stroke.
        let committed = mgr
            .get_mut(pin_id)
            .unwrap()
            .commit_annotation_doc(controller.doc(), edit_bounds, 1.0)
            .expect("commit annotation doc");
        assert!(!mgr.get(pin_id).unwrap().annotating);
        assert_ne!(committed.pixels(), original.pixels());

        // Center pixel along stroke (60, 40) should now be painted with the default red pen.
        let stroke_px = committed.get_pixel(60, 40).expect("center pixel");
        assert!(
            stroke_px[0] > 180 && stroke_px[1] < 100 && stroke_px[2] < 100,
            "expected red stroke pixel at (60, 40), got {:?}",
            stroke_px
        );
        // Untouched corner pixel (2, 2) must remain pure white.
        assert_eq!(committed.get_pixel(2, 2), Some([255, 255, 255, 255]));

        // Subsequent Copy / render_baked_rgba returns the exact updated pixels.
        let copied_later = mgr
            .get_mut(pin_id)
            .unwrap()
            .render_baked_rgba()
            .expect("render after commit");
        assert_eq!(copied_later.pixels(), committed.pixels());

        // 4. Entering annotation again and cancelling leaves committed pixels untouched.
        let _ = mgr.get_mut(pin_id).unwrap().begin_annotation().unwrap();
        assert!(mgr.get(pin_id).unwrap().annotating);
        mgr.get_mut(pin_id).unwrap().cancel_annotation();
        assert!(!mgr.get(pin_id).unwrap().annotating);
        let after_cancel = mgr
            .get_mut(pin_id)
            .unwrap()
            .render_baked_rgba()
            .expect("render after cancel");
        assert_eq!(after_cancel.pixels(), committed.pixels());
    }
}
