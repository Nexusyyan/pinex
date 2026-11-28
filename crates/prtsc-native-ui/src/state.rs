//! Pure-Rust capture overlay interaction state machine shared across macOS and Windows.
//!
//! Covers Idle -> HoverSnap -> DragSelecting -> Annotating -> Committed/Cancelled,
//! 8-handle resizing, arrow-key 1px nudging, tool shortcuts 1..9/0, undo/redo,
//! color hex copying, and inline IME text annotation commitment.

use prtsc_canvas::doc::{AnnotationDoc, AnnotationOp, AnnotationTool, ColorRgba, PointF32, ToolStyle};
use prtsc_capture::SnapCandidate;
use prtsc_core::geometry::{
    PointI32, RectI32, ResizeHandle, SizeU32, clamp_rect, resize_by_handle,
};

use crate::events::CaptureCommitAction;
use crate::toolbar::{StyleOption, ToolbarAction, ToolbarLayout, UiLocale};

const HANDLE_HIT_RADIUS: i32 = 8;
const MIN_SELECTION_EXTENT: i32 = 4;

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

/// Shared pure-Rust capture & annotation state machine.
#[derive(Debug)]
pub struct CaptureController {
    phase: CapturePhase,
    virtual_bounds: RectI32,
    selection: Option<RectI32>,
    last_region: Option<RectI32>,
    snap_candidates: Vec<SnapCandidate>,
    hover_snap: Option<SnapCandidate>,
    window_snap_enabled: bool,
    element_snap_enabled: bool,
    active_tool: AnnotationTool,
    tool_style: ToolStyle,
    doc: AnnotationDoc,
    cursor_pos: PointI32,
    hovered_hex_color: String,
    drag_origin: Option<PointI32>,
    active_handle: Option<ResizeHandle>,
    handle_last_pt: PointI32,
    moving_selection: bool,
    move_anchor_offset: PointI32,
    drawing_points: Vec<PointI32>,
    text_editing: Option<TextEditState>,
    locale: UiLocale,
}

impl CaptureController {
    /// Creates an idle capture controller for `virtual_bounds`.
    pub fn new(virtual_bounds: RectI32) -> Self {
        Self {
            phase: CapturePhase::Idle,
            virtual_bounds,
            selection: None,
            last_region: None,
            snap_candidates: Vec::new(),
            hover_snap: None,
            window_snap_enabled: true,
            element_snap_enabled: false,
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
            active_handle: None,
            handle_last_pt: PointI32::new(0, 0),
            moving_selection: false,
            move_anchor_offset: PointI32::new(0, 0),
            drawing_points: Vec::new(),
            text_editing: None,
            locale: UiLocale::En,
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
        self.window_snap_enabled = window_snap_enabled;
        self.element_snap_enabled = element_snap_enabled;
        self.locale = locale;
        self.selection = None;
        self.hover_snap = None;
        self.active_tool = AnnotationTool::Select;
        self.doc = AnnotationDoc::new();
        self.drag_origin = None;
        self.active_handle = None;
        self.moving_selection = false;
        self.drawing_points.clear();
        self.text_editing = None;
        self.phase = CapturePhase::HoverSnap;
    }

    /// Starts directly in `Annotating` with a preselected region (e.g. "Capture Last Region").
    pub fn begin_with_region(&mut self, region: RectI32, locale: UiLocale) {
        let clamped = clamp_rect(region, self.virtual_bounds);
        self.locale = locale;
        self.selection = Some(clamped);
        self.doc = AnnotationDoc::new();
        self.active_tool = AnnotationTool::Select;
        self.phase = CapturePhase::Annotating;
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

    /// Computes the floating toolbar layout for the current selection rectangle.
    pub fn toolbar_layout(&self) -> Option<ToolbarLayout> {
        let sel = self.selection?;
        if self.phase != CapturePhase::Annotating {
            return None;
        }
        Some(ToolbarLayout::compute(
            sel,
            self.virtual_bounds,
            self.active_tool,
            self.doc.can_undo(),
            self.doc.can_redo(),
            self.locale,
        ))
    }

    /// Updates the hovered snap target, active selection drag, handle resize, or drawing preview.
    pub fn on_mouse_move(&mut self, pt: PointI32) -> ControllerOutcome {
        let clamped_pt = clamp_point(pt, self.virtual_bounds);
        self.cursor_pos = clamped_pt;

        match self.phase {
            CapturePhase::HoverSnap => {
                self.hover_snap = self.find_snap_at(clamped_pt).cloned();
                ControllerOutcome::NeedsRedraw
            }
            CapturePhase::DragSelecting => {
                if let Some(origin) = self.drag_origin {
                    let raw = RectI32::from_points(origin, clamped_pt);
                    self.selection = Some(clamp_rect(raw, self.virtual_bounds));
                    ControllerOutcome::NeedsRedraw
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
                        SizeU32::new(MIN_SELECTION_EXTENT as u32, MIN_SELECTION_EXTENT as u32),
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
                CapturePhase::Annotating => {
                    // Right-click resets selection to HoverSnap (familiar PixPin/Snipaste UX).
                    self.selection = None;
                    self.doc = AnnotationDoc::new();
                    self.active_tool = AnnotationTool::Select;
                    self.text_editing = None;
                    self.drawing_points.clear();
                    self.phase = CapturePhase::HoverSnap;
                    self.hover_snap = self.find_snap_at(clamped_pt).cloned();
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
                self.drag_origin = Some(clamped_pt);
                self.selection = Some(RectI32::new(clamped_pt.x, clamped_pt.y, 0, 0));
                self.phase = CapturePhase::DragSelecting;
                ControllerOutcome::NeedsRedraw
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

                // 2. 8-handle selection resize hit-test.
                if let Some(handle) = hit_test_resize_handle(sel, clamped_pt) {
                    self.active_handle = Some(handle);
                    self.handle_last_pt = clamped_pt;
                    return ControllerOutcome::NeedsRedraw;
                }

                // 3. Inside selection: move selection or start drawing active tool.
                if point_in_rect(clamped_pt, sel) {
                    if self.active_tool == AnnotationTool::Select {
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
                if dragged.width >= MIN_SELECTION_EXTENT && dragged.height >= MIN_SELECTION_EXTENT {
                    let final_rect = clamp_rect(dragged, self.virtual_bounds);
                    self.selection = Some(final_rect);
                    self.last_region = Some(final_rect);
                    self.phase = CapturePhase::Annotating;
                    ControllerOutcome::NeedsRedraw
                } else if let Some(snap) = self.hover_snap.clone() {
                    // Click without drag snaps directly to hovered window/element.
                    let final_rect = clamp_rect(snap.bounds, self.virtual_bounds);
                    self.selection = Some(final_rect);
                    self.last_region = Some(final_rect);
                    self.phase = CapturePhase::Annotating;
                    ControllerOutcome::NeedsRedraw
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
            KeyCode::Enter => self.commit_action(CaptureCommitAction::Copy),
            KeyCode::ArrowUp | KeyCode::ArrowDown | KeyCode::ArrowLeft | KeyCode::ArrowRight => {
                self.nudge_selection(key, modifiers)
            }
            KeyCode::Char(raw_ch) => {
                let ch = raw_ch.to_ascii_lowercase();
                if modifiers.cmd_or_ctrl {
                    match ch {
                        'c' => self.commit_action(CaptureCommitAction::Copy),
                        't' => self.commit_action(CaptureCommitAction::Pin),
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
                        'c' => ControllerOutcome::CopyHexColor {
                            hex: self.hovered_hex_color.clone(),
                            point: self.cursor_pos,
                        },
                        'p' => self.commit_action(CaptureCommitAction::Pin),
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
            ToolbarAction::ScrollCapture => self.commit_action(CaptureCommitAction::ScrollCapture),
            ToolbarAction::Record => self.commit_action(CaptureCommitAction::Record),
            ToolbarAction::Pin => self.commit_action(CaptureCommitAction::Pin),
            ToolbarAction::Save => self.commit_action(CaptureCommitAction::Save),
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
        let step = if modifiers.shift { 10 } else { 1 };
        let (dx, dy) = match key {
            KeyCode::ArrowUp => (0, -step),
            KeyCode::ArrowDown => (0, step),
            KeyCode::ArrowLeft => (-step, 0),
            KeyCode::ArrowRight => (step, 0),
            _ => (0, 0),
        };

        if modifiers.alt {
            sel.width = (sel.width + dx).max(MIN_SELECTION_EXTENT);
            sel.height = (sel.height + dy).max(MIN_SELECTION_EXTENT);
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

    fn find_snap_at(&self, pt: PointI32) -> Option<&SnapCandidate> {
        if !self.window_snap_enabled {
            return None;
        }
        if self.element_snap_enabled {
            let elem = self
                .snap_candidates
                .iter()
                .filter(|c| c.is_element && c.contains_point(pt))
                .min_by_key(|c| (c.z_order, i64::from(c.bounds.width) * i64::from(c.bounds.height)));
            if elem.is_some() {
                return elem;
            }
        }
        self.snap_candidates
            .iter()
            .filter(|c| !c.is_element && c.contains_point(pt))
            .min_by_key(|c| c.z_order)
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

/// Hit-tests all 8 resize handles around `sel`.
pub fn hit_test_resize_handle(sel: RectI32, pt: PointI32) -> Option<ResizeHandle> {
    for (handle, center) in resize_handle_centers(sel) {
        if (pt.x - center.x).abs() <= HANDLE_HIT_RADIUS
            && (pt.y - center.y).abs() <= HANDLE_HIT_RADIUS
        {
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
            },
            SnapCandidate {
                bounds: RectI32::new(120, 120, 200, 500),
                title: "Sidebar".to_string(),
                app_name: "Editor".to_string(),
                z_order: 0,
                is_element: true,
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
}
