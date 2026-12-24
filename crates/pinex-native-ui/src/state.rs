//! Pure-Rust capture overlay interaction state machine shared across macOS and Windows.
//!
//! Covers Idle -> HoverSnap -> DragSelecting -> Annotating -> Committed/Cancelled,
//! 8-handle resizing, arrow-key 1px nudging, tool shortcuts 1..9/0, undo/redo,
//! color hex copying, and inline IME text annotation commitment.

use pinex_canvas::doc::{AnnotationDoc, AnnotationOp, AnnotationTool, ColorRgba, PointF32, ToolStyle};
use pinex_capture::SnapCandidate;
use pinex_core::geometry::{
    PointI32, RectI32, ResizeHandle, SizeU32, clamp_rect, resize_by_handle,
};

use crate::events::CaptureCommitAction;
use crate::pin_manager::PinId;
use crate::toolbar::{StyleOption, ToolbarAction, ToolbarLayout, UiLocale};

const HANDLE_HIT_RADIUS: i32 = 8;
const MIN_SELECTION_EXTENT: i32 = 4;
const DRAG_DEADZONE_PX: i32 = 6;
const LOCKED_SNAP_HYSTERESIS_PX: i32 = 28;
const WINDOW_EDGE_GRAB_PX: i32 = 8;
const MAX_SUB_ELEMENT_TIERS: usize = 4;

/// High-level lifecycle state of the capture overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapturePhase {
    Idle,
    HoverSnap,
    DragSelecting,
    Annotating,
    Committed(CaptureCommitAction),
    Cancelled,
}

/// Target workflow mode when opening the native region-selection overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverlayPickMode {
    #[default]
    Capture,
    ScrollCapture,
    Record,
}

/// Keyboard modifier flags normalized across macOS (Cmd) and Windows (Ctrl).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub cmd_or_ctrl: bool,
    pub alt: bool,
}

/// Platform-normalized key events handled by `CaptureController`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCode {
    Escape,
    Enter,
    Tab,
    Space,
    Backspace,
    Delete,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Char(char),
}

/// Platform-normalized mouse button identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
}

/// Active inline IME text input anchor inside the selection rectangle.
#[derive(Debug, Clone, PartialEq)]
pub struct TextEditState {
    pub anchor: PointI32,
    pub text: String,
    pub style: ToolStyle,
}

/// Outcome returned by `CaptureController` input handlers for the native window layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControllerOutcome {
    None,
    NeedsRedraw,
    BeginTextInput { anchor: PointI32 },
    CommitTextInput,
    CancelTextInput,
    CopyHexColor { hex: String, point: PointI32 },
    Committed(CaptureCommitAction),
    Cancelled,
}

impl ControllerOutcome {
    /// Returns `true` when this outcome dismisses the capture overlay window.
    #[must_use]
    pub fn closes_overlay(&self) -> bool {
        matches!(self, Self::Committed(_) | Self::Cancelled)
    }
}

/// Returns `true` when `display_bounds` partition `bounds` with zero uncovered dead area.
///
/// Single-display sessions and aligned same-height multi-display setups satisfy this invariant
/// and can safely run with an opaque backing panel, whereas L-shaped mixed-height layouts leave
/// uncovered corners outside every display and must keep a transparent background.
#[must_use]
pub fn frames_fully_cover_bounds(display_bounds: &[RectI32], bounds: RectI32) -> bool {
    if display_bounds.is_empty() || bounds.width <= 0 || bounds.height <= 0 {
        return false;
    }
    if display_bounds.len() == 1 {
        return display_bounds[0] == bounds;
    }
    let mut covered_area: i64 = 0;
    for (i, a) in display_bounds.iter().enumerate() {
        if a.width <= 0
            || a.height <= 0
            || a.x < bounds.x
            || a.y < bounds.y
            || a.right() > bounds.right()
            || a.bottom() > bounds.bottom()
        {
            return false;
        }
        for b in &display_bounds[(i + 1)..] {
            let overlap_x = a.x < b.right() && b.x < a.right();
            let overlap_y = a.y < b.bottom() && b.y < a.bottom();
            if overlap_x && overlap_y {
                return false;
            }
        }
        covered_area = covered_area.saturating_add(i64::from(a.width) * i64::from(a.height));
    }
    covered_area == i64::from(bounds.width) * i64::from(bounds.height)
}

/// Shared pure-Rust capture & annotation state machine.
#[derive(Debug)]
pub struct CaptureController {
    phase: CapturePhase,
    virtual_bounds: RectI32,
    display_bounds: Vec<RectI32>,
    safe_work_areas: Vec<RectI32>,
    selection: Option<RectI32>,
    last_region: Option<RectI32>,
    snap_candidates: Vec<SnapCandidate>,
    dynamic_elements: Vec<SnapCandidate>,
    snap_level_index: usize,
    hover_snap: Option<SnapCandidate>,
    locked_snap: Option<(RectI32, PointI32)>,
    window_only_snap: bool,
    window_snap_enabled: bool,
    element_snap_enabled: bool,
    pick_mode: OverlayPickMode,
    pin_edit_id: Option<PinId>,
    active_tool: AnnotationTool,
    tool_style: ToolStyle,
    doc: AnnotationDoc,
    cursor_pos: PointI32,
    hovered_hex_color: String,
    drag_origin: Option<PointI32>,
    drag_moved_beyond_deadzone: bool,
    active_handle: Option<ResizeHandle>,
    handle_last_pt: PointI32,
    moving_selection: bool,
    move_anchor_offset: PointI32,
    drawing_points: Vec<PointI32>,
    text_editing: Option<TextEditState>,
    locale: UiLocale,
    ui_scale: f32,
}

impl CaptureController {
    /// Creates an idle capture controller for `virtual_bounds`.
    pub fn new(virtual_bounds: RectI32) -> Self {
        Self {
            phase: CapturePhase::Idle,
            virtual_bounds,
            display_bounds: Vec::new(),
            safe_work_areas: Vec::new(),
            selection: None,
            last_region: None,
            snap_candidates: Vec::new(),
            dynamic_elements: Vec::new(),
            snap_level_index: 0,
            hover_snap: None,
            locked_snap: None,
            window_only_snap: false,
            window_snap_enabled: true,
            element_snap_enabled: false,
            pick_mode: OverlayPickMode::Capture,
            pin_edit_id: None,
            active_tool: AnnotationTool::Select,
            tool_style: ToolStyle {
                color: ColorRgba::RED,
                stroke_width: 3.0,
                fill: false,
                font_size: 18.0,
                mosaic_block_size: 12,
                blur_sigma: 6.0,
                opacity: 1.0,
            },
            doc: AnnotationDoc::new(),
            cursor_pos: PointI32::new(virtual_bounds.x, virtual_bounds.y),
            hovered_hex_color: "#000000".to_string(),
            drag_origin: None,
            drag_moved_beyond_deadzone: false,
            active_handle: None,
            handle_last_pt: PointI32::new(0, 0),
            moving_selection: false,
            move_anchor_offset: PointI32::new(0, 0),
            drawing_points: Vec::new(),
            text_editing: None,
            locale: UiLocale::En,
            ui_scale: 1.0,
        }
    }

    /// Starts a fresh capture session in `HoverSnap` phase with z-ordered snap candidates.
    pub fn begin_session(
        &mut self,
        virtual_bounds: RectI32,
        candidates: Vec<SnapCandidate>,
        window_snap_enabled: bool,
        element_snap_enabled: bool,
        locale: UiLocale,
    ) {
        self.virtual_bounds = virtual_bounds;
        self.snap_candidates = candidates;
        self.dynamic_elements.clear();
        self.snap_level_index = 0;
        self.locked_snap = None;
        self.window_only_snap = false;
        self.window_snap_enabled = window_snap_enabled;
        self.element_snap_enabled = element_snap_enabled;
        self.pick_mode = OverlayPickMode::Capture;
        self.pin_edit_id = None;
        self.locale = locale;
        self.selection = None;
        self.hover_snap = None;
        self.active_tool = AnnotationTool::Select;
        self.doc = AnnotationDoc::new();
        self.drag_origin = None;
        self.drag_moved_beyond_deadzone = false;
        self.active_handle = None;
        self.moving_selection = false;
        self.drawing_points.clear();
        self.text_editing = None;
        self.phase = CapturePhase::HoverSnap;
    }

    /// Configures per-monitor full bounds so full-screen shortcuts target the active monitor.
    pub fn set_display_bounds(&mut self, bounds: Vec<RectI32>) {
        self.display_bounds = bounds;
    }

    /// Configures usable per-display work areas (excluding OS Dock/Taskbar and Menu Bar)
    /// so the floating capture toolbar never gets covered by the Dock on full-page captures.
    pub fn set_safe_work_areas(&mut self, areas: Vec<RectI32>) {
        self.safe_work_areas = areas;
    }

    /// Configures the UI DPI scale factor for physical-pixel hosts (e.g. `2.25` on Windows 225%
    /// DPI). Logical-point hosts (macOS) leave this at `1.0`.
    pub fn set_ui_scale(&mut self, ui_scale: f32) {
        self.ui_scale = if ui_scale.is_finite() {
            ui_scale.clamp(1.0, 4.0)
        } else {
            1.0
        };
    }

    /// Active UI DPI scale factor (`1.0` on logical-point hosts, monitor scale on Windows PMv2).
    pub fn ui_scale(&self) -> f32 {
        self.ui_scale
    }

    fn scale_px(&self, logical: i32) -> i32 {
        ((logical as f32) * self.ui_scale).round().max(1.0) as i32
    }

    fn safe_bounds_for_rect(&self, rect: RectI32) -> RectI32 {
        if self.safe_work_areas.is_empty() {
            return self.virtual_bounds;
        }
        let cx = rect.x + rect.width / 2;
        let cy = rect.y + rect.height / 2;
        if let Some(&area) = self
            .safe_work_areas
            .iter()
            .find(|a| cx >= a.x && cy >= a.y && cx < a.right() && cy < a.bottom())
        {
            return area;
        }
        self.safe_work_areas
            .iter()
            .copied()
            .max_by_key(|a| {
                let ox = (a.right().min(rect.right()) - a.x.max(rect.x)).max(0);
                let oy = (a.bottom().min(rect.bottom()) - a.y.max(rect.y)).max(0);
                i64::from(ox) * i64::from(oy)
            })
            .unwrap_or(self.virtual_bounds)
    }

    /// Configures the overlay pick mode (`Capture`, `ScrollCapture`, or `Record`).
    pub fn set_pick_mode(&mut self, mode: OverlayPickMode) {
        self.pick_mode = mode;
    }

    /// Active overlay pick mode.
    pub fn pick_mode(&self) -> OverlayPickMode {
        self.pick_mode
    }

    /// Configures scroll-pick mode: completing a snap click or drag immediately commits
    /// `CaptureCommitAction::ScrollCapture` instead of opening the annotation toolbar.
    pub fn set_scroll_pick_mode(&mut self, enabled: bool) {
        self.pick_mode = if enabled {
            OverlayPickMode::ScrollCapture
        } else {
            OverlayPickMode::Capture
        };
    }

    pub fn is_scroll_pick_mode(&self) -> bool {
        self.pick_mode == OverlayPickMode::ScrollCapture
    }

    pub fn is_record_pick_mode(&self) -> bool {
        self.pick_mode == OverlayPickMode::Record
    }

    fn active_monitor_bounds(&self) -> RectI32 {
        let pt = self.cursor_pos;
        if let Some(&disp) = self.display_bounds.iter().find(|d| {
            pt.x >= d.x && pt.y >= d.y && pt.x < d.right() && pt.y < d.bottom()
        }) {
            return disp;
        }
        self.display_bounds
            .first()
            .copied()
            .unwrap_or(self.virtual_bounds)
    }

    pub fn window_snap_enabled(&self) -> bool {
        self.window_snap_enabled
    }

    pub fn element_snap_enabled(&self) -> bool {
        self.element_snap_enabled
    }

    /// Returns the topmost non-element window candidate under `pt` (for live AX hit-testing).
    pub fn topmost_window_at(&self, pt: PointI32) -> Option<&SnapCandidate> {
        self.snap_candidates
            .iter()
            .filter(|c| !c.is_element && c.owner_pid > 0 && c.contains_point(pt))
            .min_by_key(|c| c.z_order)
    }

    /// Returns the topmost non-element surface under `pt` (window or full-display fallback
    /// for bare desktop / Dock visual region snapping).
    pub fn topmost_surface_at(&self, pt: PointI32) -> Option<&SnapCandidate> {
        self.snap_candidates
            .iter()
            .filter(|c| !c.is_element && c.contains_point(pt))
            .min_by_key(|c| c.z_order)
    }

    /// Merges live Accessibility sub-elements and instant frozen-frame visual strips/cards/bars
    /// into a deduplicated, compacted, smallest-first sub-element hierarchy (at most 4 tiers)
    /// so `Tab` or scroll wheel reaches the enclosing window in 1-3 steps instead of 10+.
    pub fn fuse_sub_elements(
        ax_elements: &[SnapCandidate],
        visual_rects: &[RectI32],
        pt: PointI32,
        app_name: &str,
        z_order: i32,
        owner_pid: i32,
    ) -> Vec<SnapCandidate> {
        Self::fuse_sub_elements_scaled(
            ax_elements,
            visual_rects,
            pt,
            app_name,
            z_order,
            owner_pid,
            1.0,
        )
    }

    /// DPI-scaled variant of [`Self::fuse_sub_elements`] for physical-pixel hosts (Windows PMv2).
    pub fn fuse_sub_elements_scaled(
        ax_elements: &[SnapCandidate],
        visual_rects: &[RectI32],
        pt: PointI32,
        app_name: &str,
        z_order: i32,
        owner_pid: i32,
        ui_scale: f32,
    ) -> Vec<SnapCandidate> {
        let s = if ui_scale.is_finite() {
            ui_scale.clamp(1.0, 4.0)
        } else {
            1.0
        };
        let min_dim = (18.0 * s).round().max(18.0) as i32;
        let dup_xy = (8.0 * s).round().max(8.0) as i32;
        let dup_wh = (10.0 * s).round().max(10.0) as i32;

        let mut raw: Vec<SnapCandidate> = Vec::with_capacity(ax_elements.len() + visual_rects.len());
        for elem in ax_elements {
            if elem.contains_point(pt)
                && elem.bounds.width >= min_dim
                && elem.bounds.height >= min_dim
            {
                raw.push(elem.clone());
            }
        }
        for &rect in visual_rects {
            if rect.width < min_dim
                || rect.height < min_dim
                || pt.x < rect.x
                || pt.y < rect.y
                || pt.x >= rect.right()
                || pt.y >= rect.bottom()
            {
                continue;
            }
            let dup = raw.iter().any(|existing| {
                (existing.bounds.x - rect.x).abs() <= dup_xy
                    && (existing.bounds.y - rect.y).abs() <= dup_xy
                    && (existing.bounds.width - rect.width).abs() <= dup_wh
                    && (existing.bounds.height - rect.height).abs() <= dup_wh
            });
            if !dup {
                raw.push(SnapCandidate {
                    bounds: rect,
                    title: String::new(),
                    app_name: app_name.to_string(),
                    z_order,
                    is_element: true,
                    owner_pid,
                    window_handle: 0,
                });
            }
        }
        raw.sort_by_key(|c| i64::from(c.bounds.width) * i64::from(c.bounds.height));

        // Compact near-redundant nested wrappers (e.g. Electron <div> layers differing by a few px)
        // while preserving genuinely distinct shapes (small card -> strip/bar -> sidebar/pane).
        let mut compacted: Vec<SnapCandidate> = Vec::with_capacity(raw.len());
        for cand in raw {
            let keep = match compacted.last() {
                None => true,
                Some(prev) => {
                    let prev_area = i64::from(prev.bounds.width) * i64::from(prev.bounds.height);
                    let cur_area = i64::from(cand.bounds.width) * i64::from(cand.bounds.height);
                    let area_jumped = cur_area * 100 >= prev_area * 135;
                    let orientation_flipped = (cand.bounds.width > cand.bounds.height)
                        != (prev.bounds.width > prev.bounds.height);
                    let major_axis_grew = cand.bounds.width * 100 >= prev.bounds.width * 125
                        || cand.bounds.height * 100 >= prev.bounds.height * 125;
                    area_jumped || orientation_flipped || major_axis_grew
                }
            };
            if keep {
                compacted.push(cand);
            }
        }

        // Cap to at most MAX_SUB_ELEMENT_TIERS while keeping both tightest and largest structural pane.
        if compacted.len() > MAX_SUB_ELEMENT_TIERS {
            let first = compacted[0].clone();
            let last = compacted[compacted.len() - 1].clone();
            let mid1 = compacted[compacted.len() / 3].clone();
            let mid2 = compacted[(compacted.len() * 2) / 3].clone();
            compacted = vec![first, mid1, mid2, last];
        }
        compacted
    }

    /// Toggles whole-window-only snap mode (e.g. while holding `Option` / `Alt`).
    pub fn set_window_only_snap(&mut self, enabled: bool) -> ControllerOutcome {
        if self.window_only_snap == enabled {
            return ControllerOutcome::None;
        }
        self.window_only_snap = enabled;
        self.locked_snap = None;
        if self.phase != CapturePhase::HoverSnap || !self.window_snap_enabled {
            return ControllerOutcome::None;
        }
        self.snap_level_index = 0;
        self.hover_snap = self.pick_snap_at(self.cursor_pos);
        ControllerOutcome::NeedsRedraw
    }

    pub fn is_window_only_snap(&self) -> bool {
        self.window_only_snap
    }

    /// Jumps straight between the enclosing whole window and the tightest sub-element (`Space`),
    /// locking the chosen target with click-jitter hysteresis so it never slips back when clicking.
    pub fn toggle_whole_window_snap(&mut self) -> ControllerOutcome {
        if self.phase != CapturePhase::HoverSnap || !self.window_snap_enabled {
            return ControllerOutcome::None;
        }
        let stack = self.snap_stack_at(self.cursor_pos);
        if stack.is_empty() {
            return ControllerOutcome::None;
        }
        let win_idx = stack.iter().position(|c| !c.is_element).unwrap_or(0);
        let next_idx = if self.snap_level_index == win_idx && win_idx > 0 {
            0
        } else {
            win_idx
        };
        self.snap_level_index = next_idx;
        let chosen = stack.into_iter().nth(next_idx);
        self.locked_snap = chosen.as_ref().map(|c| (c.bounds, self.cursor_pos));
        self.hover_snap = chosen;
        ControllerOutcome::NeedsRedraw
    }

    /// Replaces the live Accessibility + visual sub-element hierarchy detected under the pointer
    /// without overriding an explicitly locked big-window target (`Tab`/`Wheel`/`Space`/`Option`).
    pub fn set_dynamic_elements(&mut self, elements: Vec<SnapCandidate>) -> bool {
        if self.dynamic_elements == elements {
            return false;
        }
        self.dynamic_elements = elements;
        if self.phase != CapturePhase::HoverSnap || self.window_only_snap {
            return false;
        }
        if let Some((locked_bounds, _)) = self.locked_snap
            && point_in_rect(self.cursor_pos, locked_bounds)
        {
            return false;
        }
        self.snap_level_index = 0;
        let next = self.pick_snap_at(self.cursor_pos);
        let changed = self.hover_snap != next;
        self.hover_snap = next;
        changed
    }

    /// Cycles through nested snap candidates under the current cursor (`Tab` / scroll wheel),
    /// locking the chosen level with click-jitter hysteresis so slight hand motion never resets it.
    pub fn cycle_snap_level(&mut self, delta: i32) -> ControllerOutcome {
        if self.phase != CapturePhase::HoverSnap || !self.window_snap_enabled {
            return ControllerOutcome::None;
        }
        let stack = self.snap_stack_at(self.cursor_pos);
        if stack.len() <= 1 {
            return ControllerOutcome::None;
        }
        let len = stack.len() as isize;
        let next_idx = ((self.snap_level_index as isize) + (delta as isize)).rem_euclid(len) as usize;
        self.snap_level_index = next_idx;
        let chosen = stack.into_iter().nth(next_idx);
        self.locked_snap = chosen.as_ref().map(|c| (c.bounds, self.cursor_pos));
        self.hover_snap = chosen;
        ControllerOutcome::NeedsRedraw
    }

    /// Number of nested snap candidates currently available under the cursor.
    pub fn snap_stack_len(&self) -> usize {
        if self.phase != CapturePhase::HoverSnap || !self.window_snap_enabled {
            return 0;
        }
        self.snap_stack_at(self.cursor_pos).len()
    }

    /// Active index into the nested snap stack under the cursor.
    pub fn snap_stack_index(&self) -> usize {
        self.snap_level_index
    }

    /// Starts directly in `Annotating` with a preselected region (e.g. "Capture Last Region").
    pub fn begin_with_region(&mut self, region: RectI32, locale: UiLocale) {
        let clamped = clamp_rect(region, self.virtual_bounds);
        self.pin_edit_id = None;
        self.locale = locale;
        self.selection = Some(clamped);
        self.doc = AnnotationDoc::new();
        self.active_tool = AnnotationTool::Select;
        self.phase = CapturePhase::Annotating;
    }

    /// Starts directly in `Annotating` locked to an active floating pin window (`pin_id`) with
    /// the Freehand pen tool armed so the user can immediately draw strokes and commit them back
    /// onto the pinned image.
    pub fn begin_pin_annotation(&mut self, pin_id: PinId, pin_bounds: RectI32, locale: UiLocale) {
        let clamped = clamp_rect(pin_bounds, self.virtual_bounds);
        self.pin_edit_id = Some(pin_id);
        self.pick_mode = OverlayPickMode::Capture;
        self.window_snap_enabled = false;
        self.element_snap_enabled = false;
        self.snap_candidates.clear();
        self.dynamic_elements.clear();
        self.hover_snap = None;
        self.locked_snap = None;
        self.locale = locale;
        self.selection = Some(clamped);
        self.doc = AnnotationDoc::new();
        self.active_tool = AnnotationTool::Freehand;
        self.drag_origin = None;
        self.drag_moved_beyond_deadzone = false;
        self.active_handle = None;
        self.moving_selection = false;
        self.drawing_points.clear();
        self.text_editing = None;
        self.phase = CapturePhase::Annotating;
    }

    /// Returns the target `PinId` when this overlay session is annotating an existing pin.
    pub fn pin_edit_id(&self) -> Option<PinId> {
        self.pin_edit_id
    }

    pub fn phase(&self) -> &CapturePhase {
        &self.phase
    }

    pub fn virtual_bounds(&self) -> RectI32 {
        self.virtual_bounds
    }

    pub fn selection(&self) -> Option<RectI32> {
        self.selection
    }

    pub fn last_region(&self) -> Option<RectI32> {
        self.last_region
    }

    pub fn hover_snap(&self) -> Option<&SnapCandidate> {
        self.hover_snap.as_ref()
    }

    pub fn active_tool(&self) -> AnnotationTool {
        self.active_tool
    }

    pub fn tool_style(&self) -> &ToolStyle {
        &self.tool_style
    }

    pub fn doc(&self) -> &AnnotationDoc {
        &self.doc
    }

    pub fn doc_mut(&mut self) -> &mut AnnotationDoc {
        &mut self.doc
    }

    pub fn cursor_pos(&self) -> PointI32 {
        self.cursor_pos
    }

    pub fn hovered_hex_color(&self) -> &str {
        &self.hovered_hex_color
    }

    pub fn set_hovered_hex_color(&mut self, hex: impl Into<String>) {
        self.hovered_hex_color = hex.into();
    }

    pub fn text_editing(&self) -> Option<&TextEditState> {
        self.text_editing.as_ref()
    }

    pub fn drawing_points(&self) -> &[PointI32] {
        &self.drawing_points
    }

    pub fn locale(&self) -> UiLocale {
        self.locale
    }

    /// Computes the floating toolbar layout for the current selection rectangle,
    /// constrained inside the active display's usable work area (above Dock / Taskbar).
    pub fn toolbar_layout(&self) -> Option<ToolbarLayout> {
        let sel = self.selection?;
        if self.phase != CapturePhase::Annotating {
            return None;
        }
        let safe_bounds = self.safe_bounds_for_rect(sel);
        Some(ToolbarLayout::compute_scaled(
            sel,
            safe_bounds,
            self.active_tool,
            self.doc.can_undo(),
            self.doc.can_redo(),
            self.locale,
            self.ui_scale,
        ))
    }

    /// Updates the hovered snap target, active selection drag, handle resize, or drawing preview.
    pub fn on_mouse_move(&mut self, pt: PointI32) -> ControllerOutcome {
        let clamped_pt = clamp_point(pt, self.virtual_bounds);
        self.cursor_pos = clamped_pt;
        let hysteresis = self.scale_px(LOCKED_SNAP_HYSTERESIS_PX);
        let drag_deadzone = self.scale_px(DRAG_DEADZONE_PX);
        let min_extent = self.scale_px(MIN_SELECTION_EXTENT) as u32;

        match self.phase {
            CapturePhase::HoverSnap => {
                if !self.window_only_snap
                    && let Some((locked_bounds, anchor_pt)) = self.locked_snap
                {
                    let jitter = (clamped_pt.x - anchor_pt.x)
                        .abs()
                        .max((clamped_pt.y - anchor_pt.y).abs());
                    if point_in_rect(clamped_pt, locked_bounds) && jitter <= hysteresis {
                        // Keep the user's Tab/Wheel/Space-chosen big box locked across small hand jitter.
                        return ControllerOutcome::NeedsRedraw;
                    }
                    self.locked_snap = None;
                }
                self.snap_level_index = 0;
                self.hover_snap = self.pick_snap_at(clamped_pt);
                ControllerOutcome::NeedsRedraw
            }
            CapturePhase::DragSelecting => {
                if let Some(origin) = self.drag_origin {
                    let dx = (clamped_pt.x - origin.x).abs();
                    let dy = (clamped_pt.y - origin.y).abs();
                    if !self.drag_moved_beyond_deadzone
                        && (dx >= drag_deadzone || dy >= drag_deadzone)
                    {
                        self.drag_moved_beyond_deadzone = true;
                    }
                    if self.drag_moved_beyond_deadzone {
                        let raw = RectI32::from_points(origin, clamped_pt);
                        self.selection = Some(clamp_rect(raw, self.virtual_bounds));
                        ControllerOutcome::NeedsRedraw
                    } else {
                        ControllerOutcome::None
                    }
                } else {
                    ControllerOutcome::None
                }
            }
            CapturePhase::Annotating => {
                if let (Some(handle), Some(sel)) = (self.active_handle, self.selection) {
                    let dx = clamped_pt.x - self.handle_last_pt.x;
                    let dy = clamped_pt.y - self.handle_last_pt.y;
                    self.handle_last_pt = clamped_pt;
                    let resized = resize_by_handle(
                        sel,
                        handle,
                        dx,
                        dy,
                        SizeU32::new(min_extent, min_extent),
                        Some(self.virtual_bounds),
                    );
                    self.selection = Some(resized);
                    return ControllerOutcome::NeedsRedraw;
                }
                if self.moving_selection
                    && let Some(sel) = self.selection
                {
                    let new_x = (clamped_pt.x - self.move_anchor_offset.x).clamp(
                        self.virtual_bounds.x,
                        (self.virtual_bounds.right() - sel.width).max(self.virtual_bounds.x),
                    );
                    let new_y = (clamped_pt.y - self.move_anchor_offset.y).clamp(
                        self.virtual_bounds.y,
                        (self.virtual_bounds.bottom() - sel.height).max(self.virtual_bounds.y),
                    );
                    self.selection = Some(RectI32::new(new_x, new_y, sel.width, sel.height));
                    return ControllerOutcome::NeedsRedraw;
                }
                if !self.drawing_points.is_empty()
                    && let Some(sel) = self.selection
                {
                    let local = to_selection_local(clamped_pt, sel);
                    match self.active_tool {
                        AnnotationTool::Freehand | AnnotationTool::Highlighter => {
                            self.drawing_points.push(local);
                        }
                        _ => {
                            if self.drawing_points.len() == 1 {
                                self.drawing_points.push(local);
                            } else if let Some(last) = self.drawing_points.last_mut() {
                                *last = local;
                            }
                        }
                    }
                    return ControllerOutcome::NeedsRedraw;
                }
                ControllerOutcome::None
            }
            _ => ControllerOutcome::None,
        }
    }

    /// Handles mouse button press events in logical virtual-desktop coordinates.
    pub fn on_mouse_down(
        &mut self,
        pt: PointI32,
        button: MouseButton,
        _modifiers: Modifiers,
    ) -> ControllerOutcome {
        let clamped_pt = clamp_point(pt, self.virtual_bounds);
        self.cursor_pos = clamped_pt;

        if button == MouseButton::Right {
            return match self.phase {
                CapturePhase::Annotating if self.pin_edit_id.is_some() => {
                    self.phase = CapturePhase::Cancelled;
                    ControllerOutcome::Cancelled
                }
                CapturePhase::Annotating => {
                    // Right-click resets selection to HoverSnap (familiar PixPin/Snipaste UX).
                    self.selection = None;
                    self.doc = AnnotationDoc::new();
                    self.active_tool = AnnotationTool::Select;
                    self.text_editing = None;
                    self.drawing_points.clear();
                    self.phase = CapturePhase::HoverSnap;
                    self.snap_level_index = 0;
                    self.hover_snap = self.pick_snap_at(clamped_pt);
                    ControllerOutcome::NeedsRedraw
                }
                CapturePhase::HoverSnap | CapturePhase::DragSelecting => {
                    self.phase = CapturePhase::Cancelled;
                    ControllerOutcome::Cancelled
                }
                _ => ControllerOutcome::None,
            };
        }

        match self.phase {
            CapturePhase::HoverSnap => {
                // Keep showing hover_snap during click deadzone to avoid flashing the screen dark.
                self.drag_origin = Some(clamped_pt);
                self.drag_moved_beyond_deadzone = false;
                self.selection = None;
                self.phase = CapturePhase::DragSelecting;
                ControllerOutcome::None
            }
            CapturePhase::Annotating => {
                // 1. Floating toolbar hit-test takes priority.
                if let Some(layout) = self.toolbar_layout() {
                    if let Some(action) = layout.hit_test(clamped_pt) {
                        return self.apply_toolbar_action(action);
                    }
                    if let Some(style_opt) = layout.hit_test_style(clamped_pt) {
                        self.apply_style_option(style_opt);
                        return ControllerOutcome::NeedsRedraw;
                    }
                    if layout.contains_point(clamped_pt) {
                        return ControllerOutcome::None;
                    }
                }

                let Some(sel) = self.selection else {
                    return ControllerOutcome::None;
                };

                // 2. 8-handle selection resize hit-test (disabled while editing a fixed pin).
                if self.pin_edit_id.is_none()
                    && let Some(handle) =
                        hit_test_resize_handle_scaled(sel, clamped_pt, self.ui_scale)
                {
                    self.active_handle = Some(handle);
                    self.handle_last_pt = clamped_pt;
                    return ControllerOutcome::NeedsRedraw;
                }

                // 3. Inside selection: move selection or start drawing active tool.
                if point_in_rect(clamped_pt, sel) {
                    if self.active_tool == AnnotationTool::Select {
                        if self.pin_edit_id.is_some() {
                            return ControllerOutcome::None;
                        }
                        self.moving_selection = true;
                        self.move_anchor_offset =
                            PointI32::new(clamped_pt.x - sel.x, clamped_pt.y - sel.y);
                        return ControllerOutcome::NeedsRedraw;
                    }
                    let local = to_selection_local(clamped_pt, sel);
                    if self.active_tool == AnnotationTool::Text {
                        self.text_editing = Some(TextEditState {
                            anchor: local,
                            text: String::new(),
                            style: self.tool_style.clone(),
                        });
                        return ControllerOutcome::BeginTextInput { anchor: clamped_pt };
                    }
                    if self.active_tool == AnnotationTool::StepBadge {
                        let id = self.doc.alloc_id();
                        let number = self.doc.next_step_number();
                        self.doc.push_op(AnnotationOp::StepBadge {
                            id,
                            center: PointF32::new(local.x as f32, local.y as f32),
                            number,
                            radius: 14.0,
                            style: self.tool_style.clone(),
                        });
                        return ControllerOutcome::NeedsRedraw;
                    }
                    self.drawing_points.clear();
                    self.drawing_points.push(local);
                    return ControllerOutcome::NeedsRedraw;
                }

                ControllerOutcome::None
            }
            _ => ControllerOutcome::None,
        }
    }

    /// Handles mouse button release events.
    pub fn on_mouse_up(&mut self, pt: PointI32, button: MouseButton) -> ControllerOutcome {
        if button != MouseButton::Left {
            return ControllerOutcome::None;
        }
        let clamped_pt = clamp_point(pt, self.virtual_bounds);
        self.cursor_pos = clamped_pt;

        match self.phase {
            CapturePhase::DragSelecting => {
                let origin = self.drag_origin.take().unwrap_or(clamped_pt);
                let dragged = RectI32::from_points(origin, clamped_pt);
                let drag_deadzone = self.scale_px(DRAG_DEADZONE_PX);
                let min_extent = self.scale_px(MIN_SELECTION_EXTENT);
                let dragged_far = self.drag_moved_beyond_deadzone
                    || (clamped_pt.x - origin.x).abs() >= drag_deadzone
                    || (clamped_pt.y - origin.y).abs() >= drag_deadzone;
                self.drag_moved_beyond_deadzone = false;

                let chosen = if dragged_far
                    && dragged.width >= min_extent
                    && dragged.height >= min_extent
                {
                    Some(clamp_rect(dragged, self.virtual_bounds))
                } else {
                    self.hover_snap
                        .as_ref()
                        .map(|snap| clamp_rect(snap.bounds, self.virtual_bounds))
                };

                if let Some(final_rect) = chosen {
                    self.selection = Some(final_rect);
                    self.last_region = Some(final_rect);
                    match self.pick_mode {
                        OverlayPickMode::ScrollCapture => {
                            self.phase = CapturePhase::Committed(CaptureCommitAction::ScrollCapture);
                            ControllerOutcome::Committed(CaptureCommitAction::ScrollCapture)
                        }
                        OverlayPickMode::Record => {
                            self.phase = CapturePhase::Committed(CaptureCommitAction::Record);
                            ControllerOutcome::Committed(CaptureCommitAction::Record)
                        }
                        OverlayPickMode::Capture => {
                            self.phase = CapturePhase::Annotating;
                            ControllerOutcome::NeedsRedraw
                        }
                    }
                } else {
                    self.selection = None;
                    self.phase = CapturePhase::HoverSnap;
                    ControllerOutcome::NeedsRedraw
                }
            }
            CapturePhase::Annotating => {
                if self.active_handle.take().is_some() || self.moving_selection {
                    self.moving_selection = false;
                    if let Some(sel) = self.selection {
                        self.last_region = Some(sel);
                    }
                    return ControllerOutcome::NeedsRedraw;
                }
                if !self.drawing_points.is_empty() {
                    let pts = std::mem::take(&mut self.drawing_points);
                    if let Some(op) = self.build_op_from_points(pts) {
                        self.doc.push_op(op);
                    }
                    return ControllerOutcome::NeedsRedraw;
                }
                ControllerOutcome::None
            }
            _ => ControllerOutcome::None,
        }
    }

    /// Handles keyboard shortcuts (Esc, Enter, Cmd/Ctrl+C, P, Cmd/Ctrl+T, S, O, C,
    /// Cmd/Ctrl+Z, Shift+Cmd/Ctrl+Z, 1..9/0 tool shortcuts, and arrow-key 1px nudging).
    pub fn on_key_down(&mut self, key: KeyCode, modifiers: Modifiers) -> ControllerOutcome {
        if matches!(
            self.phase,
            CapturePhase::Idle | CapturePhase::Committed(_) | CapturePhase::Cancelled
        ) {
            return ControllerOutcome::None;
        }

        // While native IME text input is open, only Esc and Enter intercept control flow.
        if self.text_editing.is_some() {
            return match key {
                KeyCode::Escape => {
                    self.text_editing = None;
                    ControllerOutcome::CancelTextInput
                }
                KeyCode::Enter if !modifiers.shift => ControllerOutcome::CommitTextInput,
                _ => ControllerOutcome::None,
            };
        }

        match key {
            KeyCode::Escape => {
                self.phase = CapturePhase::Cancelled;
                ControllerOutcome::Cancelled
            }
            KeyCode::Enter => match self.pick_mode {
                OverlayPickMode::ScrollCapture => {
                    self.commit_action(CaptureCommitAction::ScrollCapture)
                }
                OverlayPickMode::Record => {
                    if self.selection.is_none() && self.hover_snap.is_none() {
                        let full = self.active_monitor_bounds();
                        self.selection = Some(full);
                        self.last_region = Some(full);
                    }
                    self.commit_action(CaptureCommitAction::Record)
                }
                OverlayPickMode::Capture => self.commit_action(CaptureCommitAction::Copy),
            },
            KeyCode::Tab => {
                let delta = if modifiers.shift { -1 } else { 1 };
                self.cycle_snap_level(delta)
            }
            KeyCode::Space => {
                if self.phase == CapturePhase::HoverSnap {
                    self.toggle_whole_window_snap()
                } else {
                    ControllerOutcome::None
                }
            }
            KeyCode::ArrowUp | KeyCode::ArrowDown | KeyCode::ArrowLeft | KeyCode::ArrowRight => {
                if self.pin_edit_id.is_some() {
                    ControllerOutcome::None
                } else {
                    self.nudge_selection(key, modifiers)
                }
            }
            KeyCode::Char(raw_ch) => {
                let ch = raw_ch.to_ascii_lowercase();
                if modifiers.cmd_or_ctrl {
                    match ch {
                        'c' => self.commit_action(CaptureCommitAction::Copy),
                        't' => self.commit_action(CaptureCommitAction::Pin),
                        's' if modifiers.shift => self.commit_action(CaptureCommitAction::SaveAs),
                        's' => self.commit_action(CaptureCommitAction::Save),
                        'z' if modifiers.shift => {
                            if self.doc.redo() {
                                ControllerOutcome::NeedsRedraw
                            } else {
                                ControllerOutcome::None
                            }
                        }
                        'z' => {
                            if self.doc.undo() {
                                ControllerOutcome::NeedsRedraw
                            } else {
                                ControllerOutcome::None
                            }
                        }
                        'y' => {
                            if self.doc.redo() {
                                ControllerOutcome::NeedsRedraw
                            } else {
                                ControllerOutcome::None
                            }
                        }
                        _ => ControllerOutcome::None,
                    }
                } else {
                    match ch {
                        'f' if self.pick_mode == OverlayPickMode::Record => {
                            let full = self.active_monitor_bounds();
                            self.selection = Some(full);
                            self.last_region = Some(full);
                            self.phase = CapturePhase::Committed(CaptureCommitAction::Record);
                            ControllerOutcome::Committed(CaptureCommitAction::Record)
                        }
                        'c' => ControllerOutcome::CopyHexColor {
                            hex: self.hovered_hex_color.clone(),
                            point: self.cursor_pos,
                        },
                        'p' => self.commit_action(CaptureCommitAction::Pin),
                        's' if modifiers.shift => self.commit_action(CaptureCommitAction::SaveAs),
                        's' => self.commit_action(CaptureCommitAction::Save),
                        'o' => self.commit_action(CaptureCommitAction::Ocr),
                        '1' => self.select_tool(AnnotationTool::Rect),
                        '2' => self.select_tool(AnnotationTool::Ellipse),
                        '3' => self.select_tool(AnnotationTool::Arrow),
                        '4' => self.select_tool(AnnotationTool::Line),
                        '5' => self.select_tool(AnnotationTool::Freehand),
                        '6' => self.select_tool(AnnotationTool::Highlighter),
                        '7' => self.select_tool(AnnotationTool::Text),
                        '8' => self.select_tool(AnnotationTool::Mosaic),
                        '9' => self.select_tool(AnnotationTool::Blur),
                        '0' => self.select_tool(AnnotationTool::StepBadge),
                        _ => ControllerOutcome::None,
                    }
                }
            }
            KeyCode::Backspace | KeyCode::Delete => {
                if self.doc.undo() {
                    ControllerOutcome::NeedsRedraw
                } else {
                    ControllerOutcome::None
                }
            }
        }
    }

    /// Commits text entered via the native IME input control (NSTextField / Win32 EDIT).
    pub fn commit_text_edit(&mut self, text: String) -> ControllerOutcome {
        let Some(state) = self.text_editing.take() else {
            return ControllerOutcome::None;
        };
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            let id = self.doc.alloc_id();
            self.doc.push_op(AnnotationOp::Text {
                id,
                origin: PointF32::new(state.anchor.x as f32, state.anchor.y as f32),
                text: trimmed.to_string(),
                max_width: None,
                style: state.style,
            });
        }
        ControllerOutcome::NeedsRedraw
    }

    /// Cancels an active inline text edit without mutating the annotation document.
    pub fn cancel_text_edit(&mut self) {
        self.text_editing = None;
    }

    /// Applies an explicit floating toolbar action.
    pub fn apply_toolbar_action(&mut self, action: ToolbarAction) -> ControllerOutcome {
        match action {
            ToolbarAction::SelectTool(tool) => self.select_tool(tool),
            ToolbarAction::Undo => {
                if self.doc.undo() {
                    ControllerOutcome::NeedsRedraw
                } else {
                    ControllerOutcome::None
                }
            }
            ToolbarAction::Redo => {
                if self.doc.redo() {
                    ControllerOutcome::NeedsRedraw
                } else {
                    ControllerOutcome::None
                }
            }
            ToolbarAction::Ocr => self.commit_action(CaptureCommitAction::Ocr),
            ToolbarAction::ScrollCapture => {
                if self.pin_edit_id.is_some() {
                    ControllerOutcome::None
                } else {
                    self.commit_action(CaptureCommitAction::ScrollCapture)
                }
            }
            ToolbarAction::Record => {
                if self.pin_edit_id.is_some() {
                    ControllerOutcome::None
                } else {
                    self.commit_action(CaptureCommitAction::Record)
                }
            }
            ToolbarAction::Pin => self.commit_action(CaptureCommitAction::Pin),
            ToolbarAction::Save => self.commit_action(CaptureCommitAction::Save),
            ToolbarAction::SaveAs => self.commit_action(CaptureCommitAction::SaveAs),
            ToolbarAction::Copy => self.commit_action(CaptureCommitAction::Copy),
            ToolbarAction::Cancel => {
                self.phase = CapturePhase::Cancelled;
                ControllerOutcome::Cancelled
            }
        }
    }

    /// Applies a secondary style bar option to subsequent annotations.
    pub fn apply_style_option(&mut self, option: StyleOption) {
        match option {
            StyleOption::StrokeWidth(w) => self.tool_style.stroke_width = w,
            StyleOption::Color(c) => self.tool_style.color = c,
            StyleOption::MosaicBlockSize(sz) => self.tool_style.mosaic_block_size = sz,
            StyleOption::BlurSigma(sigma) => self.tool_style.blur_sigma = sigma,
        }
    }

    fn select_tool(&mut self, tool: AnnotationTool) -> ControllerOutcome {
        if self.active_tool == tool {
            self.active_tool = AnnotationTool::Select;
        } else {
            self.active_tool = tool;
        }
        ControllerOutcome::NeedsRedraw
    }

    fn commit_action(&mut self, action: CaptureCommitAction) -> ControllerOutcome {
        if self.selection.is_none()
            && let Some(snap) = self.hover_snap.clone()
        {
            self.selection = Some(clamp_rect(snap.bounds, self.virtual_bounds));
        }
        if let Some(sel) = self.selection {
            self.last_region = Some(sel);
            self.phase = CapturePhase::Committed(action.clone());
            ControllerOutcome::Committed(action)
        } else {
            ControllerOutcome::None
        }
    }

    fn nudge_selection(&mut self, key: KeyCode, modifiers: Modifiers) -> ControllerOutcome {
        let Some(mut sel) = self.selection else {
            return ControllerOutcome::None;
        };
        let step = if modifiers.shift {
            self.scale_px(10)
        } else {
            1
        };
        let min_extent = self.scale_px(MIN_SELECTION_EXTENT);
        let (dx, dy) = match key {
            KeyCode::ArrowUp => (0, -step),
            KeyCode::ArrowDown => (0, step),
            KeyCode::ArrowLeft => (-step, 0),
            KeyCode::ArrowRight => (step, 0),
            _ => (0, 0),
        };

        if modifiers.alt {
            sel.width = (sel.width + dx).max(min_extent);
            sel.height = (sel.height + dy).max(min_extent);
            self.selection = Some(clamp_rect(sel, self.virtual_bounds));
        } else {
            let max_x = self.virtual_bounds.right() - sel.width;
            let max_y = self.virtual_bounds.bottom() - sel.height;
            sel.x = (sel.x + dx).clamp(self.virtual_bounds.x, max_x.max(self.virtual_bounds.x));
            sel.y = (sel.y + dy).clamp(self.virtual_bounds.y, max_y.max(self.virtual_bounds.y));
            self.selection = Some(sel);
        }
        self.last_region = self.selection;
        ControllerOutcome::NeedsRedraw
    }

    fn snap_stack_at(&self, pt: PointI32) -> Vec<SnapCandidate> {
        if !self.window_snap_enabled {
            return Vec::new();
        }
        let dup_tol = self.scale_px(4);
        let edge_grab = self.scale_px(WINDOW_EDGE_GRAB_PX);
        let mut stack: Vec<SnapCandidate> = Vec::new();
        let mut push_unique = |cand: &SnapCandidate| {
            let dup = stack.iter().any(|existing| {
                (existing.bounds.x - cand.bounds.x).abs() <= dup_tol
                    && (existing.bounds.y - cand.bounds.y).abs() <= dup_tol
                    && (existing.bounds.width - cand.bounds.width).abs() <= dup_tol
                    && (existing.bounds.height - cand.bounds.height).abs() <= dup_tol
            });
            if !dup {
                stack.push(cand.clone());
            }
        };

        let near_window_edge = self.topmost_window_at(pt).is_some_and(|w| {
            let b = w.bounds;
            pt.x - b.x < edge_grab
                || b.right() - 1 - pt.x < edge_grab
                || pt.y - b.y < edge_grab
                || b.bottom() - 1 - pt.y < edge_grab
        });

        let include_elements =
            self.element_snap_enabled && !self.window_only_snap && !near_window_edge;

        if include_elements {
            for elem in &self.dynamic_elements {
                if elem.contains_point(pt) {
                    push_unique(elem);
                }
            }
            let mut static_elems: Vec<&SnapCandidate> = self
                .snap_candidates
                .iter()
                .filter(|c| c.is_element && c.contains_point(pt))
                .collect();
            static_elems.sort_by_key(|c| {
                (
                    c.z_order,
                    i64::from(c.bounds.width) * i64::from(c.bounds.height),
                )
            });
            for elem in static_elems {
                push_unique(elem);
            }
        }

        let mut windows: Vec<&SnapCandidate> = self
            .snap_candidates
            .iter()
            .filter(|c| !c.is_element && c.contains_point(pt))
            .collect();
        windows.sort_by_key(|c| c.z_order);
        for win in windows {
            push_unique(win);
        }

        stack
    }

    fn pick_snap_at(&self, pt: PointI32) -> Option<SnapCandidate> {
        let stack = self.snap_stack_at(pt);
        if stack.is_empty() {
            None
        } else {
            let idx = self.snap_level_index.min(stack.len() - 1);
            stack.into_iter().nth(idx)
        }
    }

    fn build_op_from_points(&mut self, pts: Vec<PointI32>) -> Option<AnnotationOp> {
        let first = *pts.first()?;
        let last = *pts.last()?;
        let bounds = RectI32::from_points(first, last);
        let id = self.doc.alloc_id();

        match self.active_tool {
            AnnotationTool::Rect if bounds.width >= 2 && bounds.height >= 2 => {
                Some(AnnotationOp::Rect {
                    id,
                    bounds,
                    style: self.tool_style.clone(),
                })
            }
            AnnotationTool::Ellipse if bounds.width >= 2 && bounds.height >= 2 => {
                Some(AnnotationOp::Ellipse {
                    id,
                    bounds,
                    style: self.tool_style.clone(),
                })
            }
            AnnotationTool::Arrow if first != last => Some(AnnotationOp::Arrow {
                id,
                start: PointF32::new(first.x as f32, first.y as f32),
                end: PointF32::new(last.x as f32, last.y as f32),
                style: self.tool_style.clone(),
            }),
            AnnotationTool::Line if first != last => Some(AnnotationOp::Line {
                id,
                start: PointF32::new(first.x as f32, first.y as f32),
                end: PointF32::new(last.x as f32, last.y as f32),
                style: self.tool_style.clone(),
            }),
            AnnotationTool::Freehand if pts.len() >= 2 => Some(AnnotationOp::Freehand {
                id,
                points: pts
                    .into_iter()
                    .map(|p| PointF32::new(p.x as f32, p.y as f32))
                    .collect(),
                style: self.tool_style.clone(),
            }),
            AnnotationTool::Highlighter if pts.len() >= 2 => {
                let mut hl_style = self.tool_style.clone();
                hl_style.opacity = 0.45;
                hl_style.stroke_width = (hl_style.stroke_width * 4.0).max(14.0);
                Some(AnnotationOp::Highlighter {
                    id,
                    points: pts
                        .into_iter()
                        .map(|p| PointF32::new(p.x as f32, p.y as f32))
                        .collect(),
                    style: hl_style,
                })
            }
            AnnotationTool::Mosaic if bounds.width >= 4 && bounds.height >= 4 => {
                Some(AnnotationOp::Mosaic {
                    id,
                    bounds,
                    block_size: self.tool_style.mosaic_block_size,
                })
            }
            AnnotationTool::Blur if bounds.width >= 4 && bounds.height >= 4 => {
                Some(AnnotationOp::Blur {
                    id,
                    bounds,
                    sigma: self.tool_style.blur_sigma,
                })
            }
            _ => None,
        }
    }
}

/// Computes the 8 resize handle center points around `sel`.
pub fn resize_handle_centers(sel: RectI32) -> [(ResizeHandle, PointI32); 8] {
    let mid_x = sel.x + sel.width / 2;
    let mid_y = sel.y + sel.height / 2;
    let right = sel.right();
    let bottom = sel.bottom();
    [
        (ResizeHandle::NorthWest, PointI32::new(sel.x, sel.y)),
        (ResizeHandle::North, PointI32::new(mid_x, sel.y)),
        (ResizeHandle::NorthEast, PointI32::new(right, sel.y)),
        (ResizeHandle::East, PointI32::new(right, mid_y)),
        (ResizeHandle::SouthEast, PointI32::new(right, bottom)),
        (ResizeHandle::South, PointI32::new(mid_x, bottom)),
        (ResizeHandle::SouthWest, PointI32::new(sel.x, bottom)),
        (ResizeHandle::West, PointI32::new(sel.x, mid_y)),
    ]
}

/// Hit-tests all 8 resize handles around `sel` at 1.0x logical scale.
pub fn hit_test_resize_handle(sel: RectI32, pt: PointI32) -> Option<ResizeHandle> {
    hit_test_resize_handle_scaled(sel, pt, 1.0)
}

/// Hit-tests all 8 resize handles around `sel` using a DPI-scaled hit radius.
pub fn hit_test_resize_handle_scaled(
    sel: RectI32,
    pt: PointI32,
    ui_scale: f32,
) -> Option<ResizeHandle> {
    let s = if ui_scale.is_finite() {
        ui_scale.clamp(1.0, 4.0)
    } else {
        1.0
    };
    let radius = ((HANDLE_HIT_RADIUS as f32) * s).round().max(8.0) as i32;
    for (handle, center) in resize_handle_centers(sel) {
        if (pt.x - center.x).abs() <= radius && (pt.y - center.y).abs() <= radius {
            return Some(handle);
        }
    }
    None
}

fn clamp_point(pt: PointI32, bounds: RectI32) -> PointI32 {
    PointI32::new(
        pt.x.clamp(bounds.x, bounds.right()),
        pt.y.clamp(bounds.y, bounds.bottom()),
    )
}

fn point_in_rect(pt: PointI32, rect: RectI32) -> bool {
    pt.x >= rect.x && pt.y >= rect.y && pt.x < rect.right() && pt.y < rect.bottom()
}

fn to_selection_local(pt: PointI32, sel: RectI32) -> PointI32 {
    PointI32::new(
        (pt.x - sel.x).clamp(0, sel.width),
        (pt.y - sel.y).clamp(0, sel.height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_candidates() -> Vec<SnapCandidate> {
        vec![
            SnapCandidate {
                bounds: RectI32::new(100, 100, 800, 600),
                title: "Main Window".to_string(),
                app_name: "Editor".to_string(),
                z_order: 0,
                is_element: false,
                owner_pid: 42,
                window_handle: 0,
            },
            SnapCandidate {
                bounds: RectI32::new(120, 120, 200, 500),
                title: "Sidebar".to_string(),
                app_name: "Editor".to_string(),
                z_order: 0,
                is_element: true,
                owner_pid: 42,
                window_handle: 0,
            },
        ]
    }

    #[test]
    fn hover_snap_click_transitions_to_annotating_and_supports_nudge_and_resize() {
        let screen = RectI32::new(0, 0, 1920, 1080);
        let mut ctrl = CaptureController::new(screen);
        ctrl.begin_session(screen, sample_candidates(), true, false, UiLocale::En);
        assert_eq!(*ctrl.phase(), CapturePhase::HoverSnap);

        ctrl.on_mouse_move(PointI32::new(150, 150));
        assert_eq!(ctrl.hover_snap().unwrap().bounds, RectI32::new(100, 100, 800, 600));

        // Click without drag snaps directly to hovered window.
        ctrl.on_mouse_down(PointI32::new(150, 150), MouseButton::Left, Modifiers::default());
        assert_eq!(*ctrl.phase(), CapturePhase::DragSelecting);
        ctrl.on_mouse_up(PointI32::new(150, 150), MouseButton::Left);
        assert_eq!(*ctrl.phase(), CapturePhase::Annotating);
        assert_eq!(ctrl.selection(), Some(RectI32::new(100, 100, 800, 600)));

        // Arrow key 1px nudge.
        ctrl.on_key_down(KeyCode::ArrowRight, Modifiers::default());
        ctrl.on_key_down(KeyCode::ArrowDown, Modifiers::default());
        assert_eq!(ctrl.selection(), Some(RectI32::new(101, 101, 800, 600)));

        // Drag SouthEast resize handle by +40, +20.
        let br = PointI32::new(901, 701);
        ctrl.on_mouse_down(br, MouseButton::Left, Modifiers::default());
        ctrl.on_mouse_move(PointI32::new(941, 721));
        ctrl.on_mouse_up(PointI32::new(941, 721), MouseButton::Left);
        assert_eq!(ctrl.selection(), Some(RectI32::new(101, 101, 840, 620)));
    }

    #[test]
    fn shortcuts_draw_annotate_undo_redo_and_commit_actions() {
        let screen = RectI32::new(0, 0, 1920, 1080);
        let mut ctrl = CaptureController::new(screen);
        ctrl.begin_with_region(RectI32::new(100, 100, 600, 400), UiLocale::En);
        ctrl.set_hovered_hex_color("#0067C0");

        // C copies hex color without leaving annotating.
        let color_out = ctrl.on_key_down(KeyCode::Char('c'), Modifiers::default());
        assert!(matches!(
            color_out,
            ControllerOutcome::CopyHexColor { ref hex, .. } if hex == "#0067C0"
        ));

        // 1 selects Rect tool; drag inside selection creates Rect op.
        ctrl.on_key_down(KeyCode::Char('1'), Modifiers::default());
        assert_eq!(ctrl.active_tool(), AnnotationTool::Rect);
        ctrl.on_mouse_down(PointI32::new(120, 120), MouseButton::Left, Modifiers::default());
        ctrl.on_mouse_move(PointI32::new(280, 220));
        ctrl.on_mouse_up(PointI32::new(280, 220), MouseButton::Left);
        assert_eq!(ctrl.doc().len(), 1);

        // 7 selects Text tool; click opens IME edit, commit_text_edit pushes Text op.
        ctrl.on_key_down(KeyCode::Char('7'), Modifiers::default());
        let text_out = ctrl.on_mouse_down(PointI32::new(200, 200), MouseButton::Left, Modifiers::default());
        assert!(matches!(text_out, ControllerOutcome::BeginTextInput { .. }));
        ctrl.commit_text_edit("Hello CJK".to_string());
        assert_eq!(ctrl.doc().len(), 2);

        // Cmd/Ctrl+Z undo and Shift+Cmd/Ctrl+Z redo.
        let cmd = Modifiers { cmd_or_ctrl: true, ..Default::default() };
        let cmd_shift = Modifiers { cmd_or_ctrl: true, shift: true, alt: false };
        ctrl.on_key_down(KeyCode::Char('z'), cmd);
        assert_eq!(ctrl.doc().len(), 1);
        ctrl.on_key_down(KeyCode::Char('z'), cmd_shift);
        assert_eq!(ctrl.doc().len(), 2);

        // P commits Pin action.
        let pin_out = ctrl.on_key_down(KeyCode::Char('p'), Modifiers::default());
        assert_eq!(pin_out, ControllerOutcome::Committed(CaptureCommitAction::Pin));
    }

    #[test]
    fn esc_cancels_and_all_commit_hotkeys_work() {
        let screen = RectI32::new(0, 0, 1920, 1080);

        let mut ctrl = CaptureController::new(screen);
        ctrl.begin_with_region(RectI32::new(0, 0, 200, 200), UiLocale::En);
        assert_eq!(
            ctrl.on_key_down(KeyCode::Escape, Modifiers::default()),
            ControllerOutcome::Cancelled
        );

        let mut ctrl = CaptureController::new(screen);
        ctrl.begin_with_region(RectI32::new(0, 0, 200, 200), UiLocale::En);
        assert_eq!(
            ctrl.on_key_down(KeyCode::Char('s'), Modifiers::default()),
            ControllerOutcome::Committed(CaptureCommitAction::Save)
        );

        let mut ctrl = CaptureController::new(screen);
        ctrl.begin_with_region(RectI32::new(0, 0, 200, 200), UiLocale::En);
        assert_eq!(
            ctrl.on_key_down(
                KeyCode::Char('s'),
                Modifiers {
                    shift: true,
                    ..Default::default()
                }
            ),
            ControllerOutcome::Committed(CaptureCommitAction::SaveAs)
        );

        let mut ctrl = CaptureController::new(screen);
        ctrl.begin_with_region(RectI32::new(0, 0, 200, 200), UiLocale::En);
        assert_eq!(
            ctrl.on_key_down(
                KeyCode::Char('s'),
                Modifiers {
                    cmd_or_ctrl: true,
                    shift: true,
                    ..Default::default()
                }
            ),
            ControllerOutcome::Committed(CaptureCommitAction::SaveAs)
        );

        let mut ctrl = CaptureController::new(screen);
        ctrl.begin_with_region(RectI32::new(0, 0, 200, 200), UiLocale::En);
        assert_eq!(
            ctrl.apply_toolbar_action(ToolbarAction::SaveAs),
            ControllerOutcome::Committed(CaptureCommitAction::SaveAs)
        );

        let mut ctrl = CaptureController::new(screen);
        ctrl.begin_with_region(RectI32::new(0, 0, 200, 200), UiLocale::En);
        assert_eq!(
            ctrl.on_key_down(KeyCode::Char('o'), Modifiers::default()),
            ControllerOutcome::Committed(CaptureCommitAction::Ocr)
        );

        let mut ctrl = CaptureController::new(screen);
        ctrl.begin_with_region(RectI32::new(0, 0, 200, 200), UiLocale::En);
        assert_eq!(
            ctrl.on_key_down(KeyCode::Enter, Modifiers::default()),
            ControllerOutcome::Committed(CaptureCommitAction::Copy)
        );

        let mut ctrl = CaptureController::new(screen);
        ctrl.begin_with_region(RectI32::new(0, 0, 200, 200), UiLocale::En);
        assert_eq!(
            ctrl.on_key_down(
                KeyCode::Char('t'),
                Modifiers {
                    cmd_or_ctrl: true,
                    ..Default::default()
                }
            ),
            ControllerOutcome::Committed(CaptureCommitAction::Pin)
        );
    }

    #[test]
    fn click_deadzone_tab_cycling_and_scroll_pick_mode_work() {
        let screen = RectI32::new(0, 0, 1920, 1080);
        let mut ctrl = CaptureController::new(screen);
        ctrl.begin_session(screen, sample_candidates(), true, true, UiLocale::En);

        // Hover over sidebar inside editor: tightest element (Sidebar) wins first.
        ctrl.on_mouse_move(PointI32::new(150, 200));
        assert_eq!(ctrl.snap_stack_len(), 2);
        assert_eq!(ctrl.hover_snap().unwrap().bounds, RectI32::new(120, 120, 200, 500));

        // Pressing Tab cycles outward to parent window.
        assert_eq!(
            ctrl.on_key_down(KeyCode::Tab, Modifiers::default()),
            ControllerOutcome::NeedsRedraw
        );
        assert_eq!(ctrl.hover_snap().unwrap().bounds, RectI32::new(100, 100, 800, 600));

        // 3px hand jitter during click stays inside 6px deadzone and snaps without flashing 0x0.
        ctrl.on_mouse_down(PointI32::new(150, 200), MouseButton::Left, Modifiers::default());
        assert_eq!(ctrl.selection(), None);
        ctrl.on_mouse_move(PointI32::new(153, 202));
        assert_eq!(ctrl.selection(), None);
        ctrl.on_mouse_up(PointI32::new(153, 202), MouseButton::Left);
        assert_eq!(*ctrl.phase(), CapturePhase::Annotating);
        assert_eq!(ctrl.selection(), Some(RectI32::new(100, 100, 800, 600)));

        // Scroll-pick mode commits ScrollCapture immediately upon region selection.
        ctrl.begin_session(screen, sample_candidates(), true, false, UiLocale::ZhCn);
        ctrl.set_scroll_pick_mode(true);
        ctrl.on_mouse_move(PointI32::new(200, 200));
        ctrl.on_mouse_down(PointI32::new(200, 200), MouseButton::Left, Modifiers::default());
        let out = ctrl.on_mouse_up(PointI32::new(200, 200), MouseButton::Left);
        assert_eq!(out, ControllerOutcome::Committed(CaptureCommitAction::ScrollCapture));
        assert_eq!(ctrl.selection(), Some(RectI32::new(100, 100, 800, 600)));

        // Record-pick mode commits Record immediately upon drag/click, and F selects active monitor.
        ctrl.begin_session(screen, sample_candidates(), true, false, UiLocale::ZhCn);
        ctrl.set_display_bounds(vec![screen]);
        ctrl.set_pick_mode(OverlayPickMode::Record);
        ctrl.on_mouse_move(PointI32::new(200, 200));
        ctrl.on_mouse_down(PointI32::new(200, 200), MouseButton::Left, Modifiers::default());
        let rec_out = ctrl.on_mouse_up(PointI32::new(200, 200), MouseButton::Left);
        assert_eq!(rec_out, ControllerOutcome::Committed(CaptureCommitAction::Record));
        assert_eq!(ctrl.selection(), Some(RectI32::new(100, 100, 800, 600)));

        ctrl.begin_session(screen, sample_candidates(), true, false, UiLocale::En);
        ctrl.set_display_bounds(vec![screen]);
        ctrl.set_pick_mode(OverlayPickMode::Record);
        let full_out = ctrl.on_key_down(KeyCode::Char('f'), Modifiers::default());
        assert_eq!(full_out, ControllerOutcome::Committed(CaptureCommitAction::Record));
        assert_eq!(ctrl.selection(), Some(screen));

        // Visual + AX fusion deduplicates near-identical rects while ordering tightest-first.
        let ax = vec![SnapCandidate {
            bounds: RectI32::new(120, 120, 200, 500),
            title: "Sidebar".to_string(),
            app_name: "Editor".to_string(),
            z_order: 0,
            is_element: true,
            owner_pid: 1001,
            window_handle: 0,
        }];
        let visual = vec![
            RectI32::new(128, 160, 180, 42), // tighter pill inside sidebar
            RectI32::new(122, 121, 198, 498), // near-duplicate of AX sidebar (must dedup)
        ];
        let fused = CaptureController::fuse_sub_elements(
            &ax,
            &visual,
            PointI32::new(160, 180),
            "Editor",
            0,
            1001,
        );
        assert_eq!(fused.len(), 2);
        assert_eq!(fused[0].bounds, RectI32::new(128, 160, 180, 42));
        assert_eq!(fused[1].title, "Sidebar");
    }

    #[test]
    fn dock_safe_toolbar_and_level_lock_hysteresis_work() {
        let full_screen = RectI32::new(0, 0, 1470, 956);
        // Simulate macOS top menu bar (33pt) and bottom Dock (74pt -> usable bottom = 882).
        let visible_work = RectI32::new(0, 33, 1470, 849);
        let mut ctrl = CaptureController::new(full_screen);
        ctrl.set_safe_work_areas(vec![visible_work]);

        // 1. Selecting the maximized window (0, 33, 1470x849) must place toolbar INSIDE above Dock.
        ctrl.begin_with_region(visible_work, UiLocale::ZhCn);
        let layout = ctrl.toolbar_layout().expect("toolbar layout");
        assert!(
            layout.main_bar.bottom() <= visible_work.bottom() - 8,
            "toolbar {:?} must stay strictly above macOS Dock (y <= {})",
            layout.main_bar,
            visible_work.bottom() - 8
        );

        // 2. Selecting the entire screen (0, 0, 1470x956) must ALSO clamp toolbar above Dock.
        ctrl.begin_with_region(full_screen, UiLocale::ZhCn);
        let full_layout = ctrl.toolbar_layout().expect("full screen toolbar layout");
        assert!(
            full_layout.main_bar.bottom() <= visible_work.bottom() - 8,
            "full-screen toolbar {:?} must stay above Dock",
            full_layout.main_bar
        );

        // 3. Space / Tab level lock survives 20px hand jitter without slipping back to inner element.
        ctrl.begin_session(full_screen, sample_candidates(), true, true, UiLocale::ZhCn);
        ctrl.on_mouse_move(PointI32::new(150, 200));
        assert_eq!(ctrl.hover_snap().unwrap().bounds, RectI32::new(120, 120, 200, 500));
        ctrl.on_key_down(KeyCode::Space, Modifiers::default());
        assert_eq!(ctrl.hover_snap().unwrap().bounds, RectI32::new(100, 100, 800, 600));
        // 18px hand jitter while reaching to click must keep the whole window locked!
        ctrl.on_mouse_move(PointI32::new(168, 212));
        assert_eq!(ctrl.hover_snap().unwrap().bounds, RectI32::new(100, 100, 800, 600));
        // Moving far away (> 28px) releases the lock smoothly.
        ctrl.on_mouse_move(PointI32::new(200, 260));
        assert_eq!(ctrl.hover_snap().unwrap().bounds, RectI32::new(120, 120, 200, 500));

        // 4. Holding Option (window_only_snap) snaps straight to whole window anywhere.
        ctrl.set_window_only_snap(true);
        assert_eq!(ctrl.hover_snap().unwrap().bounds, RectI32::new(100, 100, 800, 600));
        ctrl.set_window_only_snap(false);
        assert_eq!(ctrl.hover_snap().unwrap().bounds, RectI32::new(120, 120, 200, 500));

        // 5. Tier compaction collapses redundant Electron-style wrappers to at most 4 tiers.
        let noisy_ax: Vec<SnapCandidate> = (0..10)
            .map(|i| SnapCandidate {
                bounds: RectI32::new(100 - i * 2, 100 - i * 2, 100 + i * 6, 40 + i * 4),
                title: String::new(),
                app_name: "Electron".to_string(),
                z_order: 0,
                is_element: true,
                owner_pid: 99,
                window_handle: 0,
            })
            .collect();
        let compacted = CaptureController::fuse_sub_elements(
            &noisy_ax,
            &[],
            PointI32::new(120, 115),
            "Electron",
            0,
            99,
        );
        assert!(
            compacted.len() <= MAX_SUB_ELEMENT_TIERS,
            "expected <= {} compacted tiers, got {}",
            MAX_SUB_ELEMENT_TIERS,
            compacted.len()
        );
    }

    #[test]
    fn outcome_closes_overlay_and_display_bounds_coverage_invariants() {
        assert!(ControllerOutcome::Committed(CaptureCommitAction::Copy).closes_overlay());
        assert!(ControllerOutcome::Committed(CaptureCommitAction::Pin).closes_overlay());
        assert!(ControllerOutcome::Cancelled.closes_overlay());
        assert!(!ControllerOutcome::None.closes_overlay());
        assert!(!ControllerOutcome::NeedsRedraw.closes_overlay());
        assert!(!ControllerOutcome::BeginTextInput {
            anchor: PointI32::new(10, 10),
        }
        .closes_overlay());
        assert!(!ControllerOutcome::CommitTextInput.closes_overlay());
        assert!(!ControllerOutcome::CancelTextInput.closes_overlay());
        assert!(!ControllerOutcome::CopyHexColor {
            hex: "#FFFFFF".to_string(),
            point: PointI32::new(10, 10),
        }
        .closes_overlay());

        let single = RectI32::new(0, 0, 1470, 956);
        assert!(frames_fully_cover_bounds(&[single], single));
        assert!(!frames_fully_cover_bounds(&[], single));
        assert!(!frames_fully_cover_bounds(
            &[RectI32::new(0, 0, 1470, 900)],
            single
        ));

        // Side-by-side aligned dual displays completely cover the virtual bounding box.
        let aligned_dual = [
            RectI32::new(0, 0, 1920, 1080),
            RectI32::new(1920, 0, 1920, 1080),
        ];
        assert!(frames_fully_cover_bounds(
            &aligned_dual,
            RectI32::new(0, 0, 3840, 1080)
        ));

        // Mixed-height L-shaped displays leave uncovered dead space in the virtual bounding box.
        let mixed_dual = [
            RectI32::new(0, 0, 1470, 956),
            RectI32::new(1470, 0, 1920, 1080),
        ];
        assert!(!frames_fully_cover_bounds(
            &mixed_dual,
            RectI32::new(0, 0, 3390, 1080)
        ));

        // Overlapping displays must not falsely sum to virtual bounding box area.
        let overlapping = [
            RectI32::new(0, 0, 100, 100),
            RectI32::new(50, 0, 100, 100),
        ];
        assert!(!frames_fully_cover_bounds(
            &overlapping,
            RectI32::new(0, 0, 150, 100)
        ));
    }
}
