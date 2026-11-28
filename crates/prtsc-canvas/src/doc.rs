//! Non-destructive vector annotation document, command stack, hit testing, and memory estimation.

use std::mem::size_of;

use prtsc_core::{RectI32, normalize_rect};
use serde::{Deserialize, Serialize};

/// Unique identifier for an annotation operation inside an [`AnnotationDoc`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AnnotationId(pub u64);

/// Available interactive annotation tools.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotationTool {
    #[default]
    Select,
    Rect,
    Ellipse,
    Arrow,
    Line,
    Freehand,
    Highlighter,
    StepBadge,
    Text,
    Mosaic,
    Blur,
}

/// Straight-alpha 8-bit RGBA color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ColorRgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl ColorRgba {
    pub const RED: Self = Self::rgb(229, 57, 53);
    pub const ORANGE: Self = Self::rgb(251, 140, 0);
    pub const YELLOW: Self = Self::rgb(253, 216, 53);
    pub const GREEN: Self = Self::rgb(67, 160, 71);
    pub const FLUENT_BLUE: Self = Self::rgb(0, 103, 192);
    pub const SKY_BLUE: Self = Self::rgb(96, 205, 255);
    pub const PURPLE: Self = Self::rgb(142, 36, 170);
    pub const WHITE: Self = Self::rgb(255, 255, 255);
    pub const BLACK: Self = Self::rgb(24, 24, 24);

    /// Constructs an opaque RGBA color.
    #[must_use]
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Constructs an RGBA color with explicit alpha.
    #[must_use]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Formats the RGB channels as uppercase `#RRGGBB`.
    #[must_use]
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Returns a copy with alpha scaled by `opacity` (`0.0..=1.0`).
    #[must_use]
    pub fn with_opacity(self, opacity: f32) -> Self {
        let clamped = opacity.clamp(0.0, 1.0);
        let a = ((f32::from(self.a) * clamped).round() as i32).clamp(0, 255) as u8;
        Self { a, ..self }
    }
}

impl Default for ColorRgba {
    fn default() -> Self {
        Self::RED
    }
}

/// 2D floating-point coordinate in canvas space.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct PointF32 {
    pub x: f32,
    pub y: f32,
}

impl PointF32 {
    /// Creates a new floating-point point.
    #[must_use]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Styling properties attached to vector annotations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolStyle {
    pub color: ColorRgba,
    pub stroke_width: f32,
    pub fill: bool,
    pub font_size: f32,
    pub mosaic_block_size: u32,
    pub blur_sigma: f32,
    pub opacity: f32,
}

impl Default for ToolStyle {
    fn default() -> Self {
        Self {
            color: ColorRgba::RED,
            stroke_width: 3.0,
            fill: false,
            font_size: 18.0,
            mosaic_block_size: 12,
            blur_sigma: 8.0,
            opacity: 1.0,
        }
    }
}

/// Non-destructive annotation primitive stored in an [`AnnotationDoc`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AnnotationOp {
    Rect {
        id: AnnotationId,
        bounds: RectI32,
        style: ToolStyle,
    },
    Ellipse {
        id: AnnotationId,
        bounds: RectI32,
        style: ToolStyle,
    },
    Arrow {
        id: AnnotationId,
        start: PointF32,
        end: PointF32,
        style: ToolStyle,
    },
    Line {
        id: AnnotationId,
        start: PointF32,
        end: PointF32,
        style: ToolStyle,
    },
    Freehand {
        id: AnnotationId,
        points: Vec<PointF32>,
        style: ToolStyle,
    },
    Highlighter {
        id: AnnotationId,
        points: Vec<PointF32>,
        style: ToolStyle,
    },
    StepBadge {
        id: AnnotationId,
        center: PointF32,
        number: u32,
        radius: f32,
        style: ToolStyle,
    },
    Text {
        id: AnnotationId,
        origin: PointF32,
        text: String,
        max_width: Option<f32>,
        style: ToolStyle,
    },
    Mosaic {
        id: AnnotationId,
        bounds: RectI32,
        block_size: u32,
    },
    Blur {
        id: AnnotationId,
        bounds: RectI32,
        sigma: f32,
    },
}

impl AnnotationOp {
    /// Returns the operation's unique identifier.
    #[must_use]
    pub const fn id(&self) -> AnnotationId {
        match self {
            Self::Rect { id, .. }
            | Self::Ellipse { id, .. }
            | Self::Arrow { id, .. }
            | Self::Line { id, .. }
            | Self::Freehand { id, .. }
            | Self::Highlighter { id, .. }
            | Self::StepBadge { id, .. }
            | Self::Text { id, .. }
            | Self::Mosaic { id, .. }
            | Self::Blur { id, .. } => *id,
        }
    }

    /// Returns the tool category corresponding to this operation.
    #[must_use]
    pub const fn tool(&self) -> AnnotationTool {
        match self {
            Self::Rect { .. } => AnnotationTool::Rect,
            Self::Ellipse { .. } => AnnotationTool::Ellipse,
            Self::Arrow { .. } => AnnotationTool::Arrow,
            Self::Line { .. } => AnnotationTool::Line,
            Self::Freehand { .. } => AnnotationTool::Freehand,
            Self::Highlighter { .. } => AnnotationTool::Highlighter,
            Self::StepBadge { .. } => AnnotationTool::StepBadge,
            Self::Text { .. } => AnnotationTool::Text,
            Self::Mosaic { .. } => AnnotationTool::Mosaic,
            Self::Blur { .. } => AnnotationTool::Blur,
        }
    }

    /// Translates the operation geometry in place by `(dx, dy)`.
    pub fn translate(&mut self, dx: i32, dy: i32) {
        let fx = dx as f32;
        let fy = dy as f32;
        match self {
            Self::Rect { bounds, .. }
            | Self::Ellipse { bounds, .. }
            | Self::Mosaic { bounds, .. }
            | Self::Blur { bounds, .. } => {
                *bounds = bounds.translate(dx, dy);
            }
            Self::Arrow { start, end, .. } | Self::Line { start, end, .. } => {
                start.x += fx;
                start.y += fy;
                end.x += fx;
                end.y += fy;
            }
            Self::Freehand { points, .. } | Self::Highlighter { points, .. } => {
                for pt in points {
                    pt.x += fx;
                    pt.y += fy;
                }
            }
            Self::StepBadge { center, .. } => {
                center.x += fx;
                center.y += fy;
            }
            Self::Text { origin, .. } => {
                origin.x += fx;
                origin.y += fy;
            }
        }
    }

    /// Computes an approximate axis-aligned bounding box in integer coordinates.
    #[must_use]
    pub fn bounding_box(&self) -> RectI32 {
        match self {
            Self::Rect { bounds, .. }
            | Self::Ellipse { bounds, .. }
            | Self::Mosaic { bounds, .. }
            | Self::Blur { bounds, .. } => normalize_rect(*bounds),
            Self::Arrow {
                start, end, style, ..
            }
            | Self::Line {
                start, end, style, ..
            } => {
                let pad = style.stroke_width.max(4.0);
                let min_x = start.x.min(end.x) - pad;
                let max_x = start.x.max(end.x) + pad;
                let min_y = start.y.min(end.y) - pad;
                let max_y = start.y.max(end.y) + pad;
                RectI32::new(
                    min_x.floor() as i32,
                    min_y.floor() as i32,
                    (max_x - min_x).ceil().max(1.0) as i32,
                    (max_y - min_y).ceil().max(1.0) as i32,
                )
            }
            Self::Freehand { points, style, .. } | Self::Highlighter { points, style, .. } => {
                if points.is_empty() {
                    return RectI32::default();
                }
                let mut min_x = f32::INFINITY;
                let mut max_x = f32::NEG_INFINITY;
                let mut min_y = f32::INFINITY;
                let mut max_y = f32::NEG_INFINITY;
                for p in points {
                    min_x = min_x.min(p.x);
                    max_x = max_x.max(p.x);
                    min_y = min_y.min(p.y);
                    max_y = max_y.max(p.y);
                }
                let pad = style.stroke_width.max(2.0);
                RectI32::new(
                    (min_x - pad).floor() as i32,
                    (min_y - pad).floor() as i32,
                    (max_x - min_x + pad * 2.0).ceil().max(1.0) as i32,
                    (max_y - min_y + pad * 2.0).ceil().max(1.0) as i32,
                )
            }
            Self::StepBadge { center, radius, .. } => {
                let r = radius.max(1.0);
                RectI32::new(
                    (center.x - r).floor() as i32,
                    (center.y - r).floor() as i32,
                    (r * 2.0).ceil() as i32,
                    (r * 2.0).ceil() as i32,
                )
            }
            Self::Text {
                origin,
                text,
                max_width,
                style,
                ..
            } => {
                let font_size = style.font_size.max(8.0);
                let lines = text.lines().count().max(1) as f32;
                let longest_chars = text
                    .lines()
                    .map(|l| l.chars().count())
                    .max()
                    .unwrap_or(1)
                    .max(1) as f32;
                let est_w = (longest_chars * font_size * 0.65).max(font_size);
                let width = max_width.map_or(est_w, |mw| est_w.min(mw.max(font_size)));
                let height = lines * font_size * 1.35;
                RectI32::new(
                    origin.x.floor() as i32,
                    origin.y.floor() as i32,
                    width.ceil() as i32,
                    height.ceil() as i32,
                )
            }
        }
    }

    /// Tests whether `point` hits this annotation within `tolerance` pixels.
    #[must_use]
    pub fn hit_test(&self, point: PointF32, tolerance: f32) -> bool {
        let tol = tolerance.max(2.0);
        match self {
            Self::Rect { bounds, style, .. } => {
                let r = normalize_rect(*bounds);
                if r.is_empty() {
                    return false;
                }
                let left = r.x as f32;
                let top = r.y as f32;
                let right = r.right() as f32;
                let bottom = r.bottom() as f32;
                let pad = (style.stroke_width * 0.5).max(tol);
                if style.fill {
                    point.x >= left - pad
                        && point.x <= right + pad
                        && point.y >= top - pad
                        && point.y <= bottom + pad
                } else {
                    let in_outer = point.x >= left - pad
                        && point.x <= right + pad
                        && point.y >= top - pad
                        && point.y <= bottom + pad;
                    let in_inner = point.x > left + pad
                        && point.x < right - pad
                        && point.y > top + pad
                        && point.y < bottom - pad;
                    in_outer && !in_inner
                }
            }
            Self::Ellipse { bounds, style, .. } => {
                let r = normalize_rect(*bounds);
                if r.is_empty() {
                    return false;
                }
                let rx = (r.width as f32) * 0.5;
                let ry = (r.height as f32) * 0.5;
                let cx = (r.x as f32) + rx;
                let cy = (r.y as f32) + ry;
                let pad = (style.stroke_width * 0.5).max(tol);
                let dx = point.x - cx;
                let dy = point.y - cy;
                let outer = (dx / (rx + pad)).powi(2) + (dy / (ry + pad)).powi(2) <= 1.0;
                if style.fill {
                    outer
                } else if rx > pad && ry > pad {
                    let inner = (dx / (rx - pad)).powi(2) + (dy / (ry - pad)).powi(2) < 1.0;
                    outer && !inner
                } else {
                    outer
                }
            }
            Self::Arrow {
                start, end, style, ..
            }
            | Self::Line {
                start, end, style, ..
            } => {
                let threshold = (style.stroke_width * 0.5).max(tol);
                distance_to_segment(point, *start, *end) <= threshold
            }
            Self::Freehand { points, style, .. } | Self::Highlighter { points, style, .. } => {
                if points.is_empty() {
                    return false;
                }
                let threshold = (style.stroke_width * 0.5).max(tol);
                if points.len() == 1 {
                    return distance_points(point, points[0]) <= threshold;
                }
                points
                    .windows(2)
                    .any(|seg| distance_to_segment(point, seg[0], seg[1]) <= threshold)
            }
            Self::StepBadge { center, radius, .. } => {
                distance_points(point, *center) <= radius.max(1.0) + tol
            }
            Self::Text { .. } => {
                let bb = self.bounding_box();
                point.x >= (bb.x as f32) - tol
                    && point.x <= (bb.right() as f32) + tol
                    && point.y >= (bb.y as f32) - tol
                    && point.y <= (bb.bottom() as f32) + tol
            }
            Self::Mosaic { bounds, .. } | Self::Blur { bounds, .. } => {
                let r = normalize_rect(*bounds);
                point.x >= (r.x as f32) - tol
                    && point.x <= (r.right() as f32) + tol
                    && point.y >= (r.y as f32) - tol
                    && point.y <= (r.bottom() as f32) + tol
            }
        }
    }

    /// Estimates total stack + heap bytes owned by this operation.
    #[must_use]
    pub fn estimated_bytes(&self) -> usize {
        let heap = match self {
            Self::Freehand { points, .. } | Self::Highlighter { points, .. } => {
                points.capacity() * size_of::<PointF32>()
            }
            Self::Text { text, .. } => text.capacity(),
            _ => 0,
        };
        size_of::<Self>() + heap
    }
}

/// Reversible editing command recorded in [`CommandStack`].
#[derive(Debug, Clone, PartialEq)]
pub enum DocCommand {
    Add(AnnotationOp),
    Remove {
        index: usize,
        op: AnnotationOp,
    },
    Translate {
        id: AnnotationId,
        dx: i32,
        dy: i32,
    },
    Update {
        id: AnnotationId,
        before: AnnotationOp,
        after: AnnotationOp,
    },
}

impl DocCommand {
    #[must_use]
    fn estimated_bytes(&self) -> usize {
        let extra = match self {
            Self::Add(op) | Self::Remove { op, .. } => {
                op.estimated_bytes().saturating_sub(size_of::<AnnotationOp>())
            }
            Self::Update { before, after, .. } => {
                before
                    .estimated_bytes()
                    .saturating_sub(size_of::<AnnotationOp>())
                    + after
                        .estimated_bytes()
                        .saturating_sub(size_of::<AnnotationOp>())
            }
            Self::Translate { .. } => 0,
        };
        size_of::<Self>() + extra
    }
}

/// Bounded undo/redo command stack storing pure vector deltas (zero raster snapshots).
#[derive(Debug, Clone)]
pub struct CommandStack {
    undo_stack: Vec<DocCommand>,
    redo_stack: Vec<DocCommand>,
    max_depth: usize,
}

impl Default for CommandStack {
    fn default() -> Self {
        Self::with_max_depth(256)
    }
}

impl CommandStack {
    /// Creates an empty command stack capped at `max_depth` undo steps.
    #[must_use]
    pub fn with_max_depth(max_depth: usize) -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            max_depth: max_depth.max(1),
        }
    }

    /// Pushes a new executed command and clears the redo stack.
    pub fn push(&mut self, cmd: DocCommand) {
        self.redo_stack.clear();
        if self.undo_stack.len() >= self.max_depth {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(cmd);
    }

    /// Returns true if at least one command can be undone.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    /// Returns true if at least one command can be redone.
    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Number of commands currently on the undo stack.
    #[must_use]
    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    /// Number of commands currently on the redo stack.
    #[must_use]
    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    /// Pops the latest command for undo and pushes it onto redo.
    pub fn pop_undo(&mut self) -> Option<DocCommand> {
        let cmd = self.undo_stack.pop()?;
        self.redo_stack.push(cmd.clone());
        Some(cmd)
    }

    /// Pops the latest undone command for redo and pushes it back onto undo.
    pub fn pop_redo(&mut self) -> Option<DocCommand> {
        let cmd = self.redo_stack.pop()?;
        self.undo_stack.push(cmd.clone());
        Some(cmd)
    }

    /// Clears both undo and redo stacks.
    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
    }

    /// Estimates memory usage in bytes of both stacks.
    #[must_use]
    pub fn memory_estimate_bytes(&self) -> usize {
        let undo_vec_bytes = self.undo_stack.capacity() * size_of::<DocCommand>();
        let redo_vec_bytes = self.redo_stack.capacity() * size_of::<DocCommand>();
        let undo_heap: usize = self
            .undo_stack
            .iter()
            .map(|c| c.estimated_bytes().saturating_sub(size_of::<DocCommand>()))
            .sum();
        let redo_heap: usize = self
            .redo_stack
            .iter()
            .map(|c| c.estimated_bytes().saturating_sub(size_of::<DocCommand>()))
            .sum();
        size_of::<Self>() + undo_vec_bytes + redo_vec_bytes + undo_heap + redo_heap
    }
}

/// Non-destructive vector annotation document with full undo/redo and hit testing.
#[derive(Debug, Clone)]
pub struct AnnotationDoc {
    ops: Vec<AnnotationOp>,
    history: CommandStack,
    next_id: u64,
    next_step_number: u32,
    selected_id: Option<AnnotationId>,
}

impl Default for AnnotationDoc {
    fn default() -> Self {
        Self::new()
    }
}

impl AnnotationDoc {
    /// Creates an empty annotation document.
    #[must_use]
    pub fn new() -> Self {
        Self {
            ops: Vec::new(),
            history: CommandStack::default(),
            next_id: 1,
            next_step_number: 1,
            selected_id: None,
        }
    }

    /// Allocates the next monotonic [`AnnotationId`].
    pub fn alloc_id(&mut self) -> AnnotationId {
        let id = AnnotationId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    /// Returns the next sequential step-badge number (`1, 2, 3, ...`).
    #[must_use]
    pub const fn next_step_number(&self) -> u32 {
        self.next_step_number
    }

    /// Slice of all active annotations in bottom-to-top render order.
    #[must_use]
    pub fn ops(&self) -> &[AnnotationOp] {
        &self.ops
    }

    /// Reference to the underlying undo/redo [`CommandStack`].
    #[must_use]
    pub const fn command_stack(&self) -> &CommandStack {
        &self.history
    }

    /// Number of active annotations in the document.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    /// Returns true if the document has no active annotations.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Currently selected annotation ID, if any.
    #[must_use]
    pub const fn selected_id(&self) -> Option<AnnotationId> {
        self.selected_id
    }

    /// Sets or clears the currently selected annotation.
    pub fn select(&mut self, id: Option<AnnotationId>) {
        self.selected_id = id.filter(|target| self.ops.iter().any(|op| op.id() == *target));
    }

    /// Looks up an annotation by ID.
    #[must_use]
    pub fn get(&self, id: AnnotationId) -> Option<&AnnotationOp> {
        self.ops.iter().find(|op| op.id() == id)
    }

    /// Appends a new annotation operation and records an undoable [`DocCommand::Add`].
    pub fn push_op(&mut self, op: AnnotationOp) -> AnnotationId {
        let id = op.id();
        if id.0 >= self.next_id {
            self.next_id = id.0.saturating_add(1);
        }
        if let AnnotationOp::StepBadge { number, .. } = op
            && number >= self.next_step_number
        {
            self.next_step_number = number.saturating_add(1);
        }
        self.history.push(DocCommand::Add(op.clone()));
        self.ops.push(op);
        id
    }

    /// Removes an annotation by ID and records an undoable [`DocCommand::Remove`].
    pub fn remove_op(&mut self, id: AnnotationId) -> Option<AnnotationOp> {
        let index = self.ops.iter().position(|op| op.id() == id)?;
        let op = self.ops.remove(index);
        if self.selected_id == Some(id) {
            self.selected_id = None;
        }
        self.history.push(DocCommand::Remove {
            index,
            op: op.clone(),
        });
        self.recompute_next_step_number();
        Some(op)
    }

    /// Translates an annotation by `(dx, dy)` and records an undoable [`DocCommand::Translate`].
    pub fn translate_op(&mut self, id: AnnotationId, dx: i32, dy: i32) -> bool {
        if dx == 0 && dy == 0 {
            return false;
        }
        let Some(op) = self.ops.iter_mut().find(|o| o.id() == id) else {
            return false;
        };
        op.translate(dx, dy);
        self.history.push(DocCommand::Translate { id, dx, dy });
        true
    }

    /// Replaces an existing annotation (matched by ID) and records an undoable [`DocCommand::Update`].
    pub fn update_op(&mut self, updated: AnnotationOp) -> bool {
        let id = updated.id();
        let Some(slot) = self.ops.iter_mut().find(|o| o.id() == id) else {
            return false;
        };
        let before = std::mem::replace(slot, updated.clone());
        self.history.push(DocCommand::Update {
            id,
            before,
            after: updated,
        });
        self.recompute_next_step_number();
        true
    }

    /// Returns true if an undo step is available.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    /// Returns true if a redo step is available.
    #[must_use]
    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// Undoes the most recent command. Returns true if state changed.
    pub fn undo(&mut self) -> bool {
        let Some(cmd) = self.history.pop_undo() else {
            return false;
        };
        match cmd {
            DocCommand::Add(op) => {
                if let Some(pos) = self.ops.iter().rposition(|o| o.id() == op.id()) {
                    self.ops.remove(pos);
                }
                if self.selected_id == Some(op.id()) {
                    self.selected_id = None;
                }
            }
            DocCommand::Remove { index, op } => {
                let insert_at = index.min(self.ops.len());
                self.ops.insert(insert_at, op);
            }
            DocCommand::Translate { id, dx, dy } => {
                if let Some(op) = self.ops.iter_mut().find(|o| o.id() == id) {
                    op.translate(dx.saturating_neg(), dy.saturating_neg());
                }
            }
            DocCommand::Update { id, before, .. } => {
                if let Some(slot) = self.ops.iter_mut().find(|o| o.id() == id) {
                    *slot = before;
                }
            }
        }
        self.recompute_next_step_number();
        true
    }

    /// Redoes the most recently undone command. Returns true if state changed.
    pub fn redo(&mut self) -> bool {
        let Some(cmd) = self.history.pop_redo() else {
            return false;
        };
        match cmd {
            DocCommand::Add(op) => {
                self.ops.push(op);
            }
            DocCommand::Remove { index, op } => {
                if index < self.ops.len() && self.ops[index].id() == op.id() {
                    self.ops.remove(index);
                } else if let Some(pos) = self.ops.iter().position(|o| o.id() == op.id()) {
                    self.ops.remove(pos);
                }
                if self.selected_id == Some(op.id()) {
                    self.selected_id = None;
                }
            }
            DocCommand::Translate { id, dx, dy } => {
                if let Some(op) = self.ops.iter_mut().find(|o| o.id() == id) {
                    op.translate(dx, dy);
                }
            }
            DocCommand::Update { id, after, .. } => {
                if let Some(slot) = self.ops.iter_mut().find(|o| o.id() == id) {
                    *slot = after;
                }
            }
        }
        self.recompute_next_step_number();
        true
    }

    /// Hit-tests annotations from top-most to bottom-most, returning the top hit ID.
    #[must_use]
    pub fn hit_test(&self, point: PointF32, tolerance: f32) -> Option<AnnotationId> {
        self.ops
            .iter()
            .rev()
            .find(|op| op.hit_test(point, tolerance))
            .map(AnnotationOp::id)
    }

    /// Clears all annotations and undo/redo history.
    pub fn clear(&mut self) {
        self.ops.clear();
        self.history.clear();
        self.selected_id = None;
        self.next_step_number = 1;
    }

    /// Estimates total stack + heap bytes owned by the document and its undo/redo stack.
    #[must_use]
    pub fn memory_estimate_bytes(&self) -> usize {
        let ops_vec = self.ops.capacity() * size_of::<AnnotationOp>();
        let ops_heap: usize = self
            .ops
            .iter()
            .map(|op| op.estimated_bytes().saturating_sub(size_of::<AnnotationOp>()))
            .sum();
        size_of::<Self>() + ops_vec + ops_heap + self.history.memory_estimate_bytes()
    }

    fn recompute_next_step_number(&mut self) {
        let max_num = self
            .ops
            .iter()
            .filter_map(|op| match op {
                AnnotationOp::StepBadge { number, .. } => Some(*number),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        self.next_step_number = max_num.saturating_add(1);
    }
}

fn distance_points(a: PointF32, b: PointF32) -> f32 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    (dx * dx + dy * dy).sqrt()
}

fn distance_to_segment(p: PointF32, a: PointF32, b: PointF32) -> f32 {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let len_sq = abx * abx + aby * aby;
    if len_sq <= f32::EPSILON {
        return distance_points(p, a);
    }
    let t = (((p.x - a.x) * abx + (p.y - a.y) * aby) / len_sq).clamp(0.0, 1.0);
    let proj = PointF32::new(a.x + abx * t, a.y + aby * t);
    distance_points(p, proj)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hundred_undo_ops_stay_well_under_50kb() {
        let mut doc = AnnotationDoc::new();
        for i in 0..100 {
            let id = doc.alloc_id();
            let op = match i % 5 {
                0 => AnnotationOp::Rect {
                    id,
                    bounds: RectI32::new(i * 4, i * 2, 120, 80),
                    style: ToolStyle::default(),
                },
                1 => AnnotationOp::Arrow {
                    id,
                    start: PointF32::new(10.0, 10.0),
                    end: PointF32::new(150.0, 90.0),
                    style: ToolStyle::default(),
                },
                2 => AnnotationOp::Mosaic {
                    id,
                    bounds: RectI32::new(20, 20, 200, 100),
                    block_size: 12,
                },
                3 => AnnotationOp::Blur {
                    id,
                    bounds: RectI32::new(30, 30, 180, 90),
                    sigma: 8.0,
                },
                _ => AnnotationOp::StepBadge {
                    id,
                    center: PointF32::new(40.0 + i as f32, 40.0),
                    number: doc.next_step_number(),
                    radius: 14.0,
                    style: ToolStyle::default(),
                },
            };
            doc.push_op(op);
        }

        assert_eq!(doc.len(), 100);
        assert_eq!(doc.command_stack().undo_len(), 100);
        let mem = doc.memory_estimate_bytes();
        assert!(
            mem < 50 * 1024,
            "expected 100 undo ops < 50 KB, got {mem} bytes"
        );
    }

    #[test]
    fn undo_redo_and_translate_roundtrip() {
        let mut doc = AnnotationDoc::new();
        let id1 = doc.alloc_id();
        doc.push_op(AnnotationOp::Rect {
            id: id1,
            bounds: RectI32::new(10, 20, 100, 60),
            style: ToolStyle::default(),
        });
        assert!(doc.translate_op(id1, 15, -5));
        assert_eq!(
            doc.get(id1).unwrap().bounding_box(),
            RectI32::new(25, 15, 100, 60)
        );

        assert!(doc.undo());
        assert_eq!(
            doc.get(id1).unwrap().bounding_box(),
            RectI32::new(10, 20, 100, 60)
        );
        assert!(doc.undo());
        assert!(doc.is_empty());

        assert!(doc.redo());
        assert_eq!(doc.len(), 1);
        assert!(doc.redo());
        assert_eq!(
            doc.get(id1).unwrap().bounding_box(),
            RectI32::new(25, 15, 100, 60)
        );
    }

    #[test]
    fn hit_test_picks_topmost_shape_accurately() {
        let mut doc = AnnotationDoc::new();
        let rect_id = doc.alloc_id();
        doc.push_op(AnnotationOp::Rect {
            id: rect_id,
            bounds: RectI32::new(10, 10, 100, 100),
            style: ToolStyle::default(),
        });
        let badge_id = doc.alloc_id();
        doc.push_op(AnnotationOp::StepBadge {
            id: badge_id,
            center: PointF32::new(10.0, 10.0),
            number: 1,
            radius: 12.0,
            style: ToolStyle::default(),
        });

        // Badge sits above the top-left corner of the rect.
        assert_eq!(doc.hit_test(PointF32::new(10.0, 10.0), 4.0), Some(badge_id));
        // Bottom edge of the rect hits rect.
        assert_eq!(doc.hit_test(PointF32::new(60.0, 110.0), 4.0), Some(rect_id));
        // Hollow interior of un-filled rect misses.
        assert_eq!(doc.hit_test(PointF32::new(60.0, 60.0), 4.0), None);
    }
}
