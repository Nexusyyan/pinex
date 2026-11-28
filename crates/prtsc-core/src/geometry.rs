//! Integer desktop geometry, display metadata, clamping, and 8-handle resizing.

use serde::{Deserialize, Serialize};

/// 2D point in integer screen or image coordinates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PointI32 {
    pub x: i32,
    pub y: i32,
}

impl PointI32 {
    /// Creates a new integer point.
    #[must_use]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// Unsigned 2D pixel or logical dimensions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SizeU32 {
    pub width: u32,
    pub height: u32,
}

impl SizeU32 {
    /// Creates a new unsigned size.
    #[must_use]
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// Returns true if either width or height is zero.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Returns the total pixel count (`width * height`) checked for overflow.
    #[must_use]
    pub const fn pixel_count(self) -> Option<u64> {
        (self.width as u64).checked_mul(self.height as u64)
    }
}

/// Axis-aligned rectangle in integer desktop coordinates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RectI32 {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl RectI32 {
    /// Creates a rectangle from origin and signed dimensions.
    #[must_use]
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Creates a normalized rectangle spanning two arbitrary corner points.
    #[must_use]
    pub fn from_points(a: PointI32, b: PointI32) -> Self {
        let min_x = a.x.min(b.x);
        let max_x = a.x.max(b.x);
        let min_y = a.y.min(b.y);
        let max_y = a.y.max(b.y);
        Self {
            x: min_x,
            y: min_y,
            width: max_x.saturating_sub(min_x),
            height: max_y.saturating_sub(min_y),
        }
    }

    /// Returns the right edge (`x + width`) using saturating arithmetic.
    #[must_use]
    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    /// Returns the bottom edge (`y + height`) using saturating arithmetic.
    #[must_use]
    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }

    /// Returns true if width or height is non-positive.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    /// Returns the non-negative unsigned size of the normalized rectangle.
    #[must_use]
    pub fn size(self) -> SizeU32 {
        let norm = normalize_rect(self);
        SizeU32::new(norm.width.max(0) as u32, norm.height.max(0) as u32)
    }

    /// Returns true if the point lies inside `[x, right) x [y, bottom)`.
    #[must_use]
    pub fn contains(self, point: PointI32) -> bool {
        let norm = normalize_rect(self);
        if norm.is_empty() {
            return false;
        }
        point.x >= norm.x
            && point.x < norm.right()
            && point.y >= norm.y
            && point.y < norm.bottom()
    }

    /// Returns the intersection of two rectangles, or `None` if disjoint or empty.
    #[must_use]
    pub fn intersect(self, other: Self) -> Option<Self> {
        let a = normalize_rect(self);
        let b = normalize_rect(other);
        let left = a.x.max(b.x);
        let top = a.y.max(b.y);
        let right = a.right().min(b.right());
        let bottom = a.bottom().min(b.bottom());
        if right <= left || bottom <= top {
            return None;
        }
        Some(Self {
            x: left,
            y: top,
            width: right.saturating_sub(left),
            height: bottom.saturating_sub(top),
        })
    }

    /// Returns the smallest rectangle enclosing both non-empty rectangles.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        let a = normalize_rect(self);
        let b = normalize_rect(other);
        if a.is_empty() {
            return b;
        }
        if b.is_empty() {
            return a;
        }
        let left = a.x.min(b.x);
        let top = a.y.min(b.y);
        let right = a.right().max(b.right());
        let bottom = a.bottom().max(b.bottom());
        Self {
            x: left,
            y: top,
            width: right.saturating_sub(left),
            height: bottom.saturating_sub(top),
        }
    }

    /// Translates the rectangle by `(dx, dy)` using saturating arithmetic.
    #[must_use]
    pub const fn translate(self, dx: i32, dy: i32) -> Self {
        Self {
            x: self.x.saturating_add(dx),
            y: self.y.saturating_add(dy),
            width: self.width,
            height: self.height,
        }
    }
}

/// Physical or logical monitor geometry and scale metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub id: u32,
    pub name: String,
    pub bounds: RectI32,
    pub scale_factor: f64,
    pub is_primary: bool,
}

/// Eight interactive selection resize handles around a rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResizeHandle {
    NorthWest,
    North,
    NorthEast,
    East,
    SouthEast,
    South,
    SouthWest,
    West,
}

/// Converts a rectangle with potentially negative width/height into canonical
/// top-left origin with non-negative width and height.
#[must_use]
pub fn normalize_rect(rect: RectI32) -> RectI32 {
    let (x, width) = if rect.width < 0 {
        (rect.x.saturating_add(rect.width), rect.width.saturating_neg())
    } else {
        (rect.x, rect.width)
    };
    let (y, height) = if rect.height < 0 {
        (rect.y.saturating_add(rect.height), rect.height.saturating_neg())
    } else {
        (rect.y, rect.height)
    };
    RectI32 {
        x,
        y,
        width,
        height,
    }
}

/// Clamps `rect` to lie strictly within `bounds` by intersecting both normalized rectangles.
/// If there is no overlap, returns an empty rectangle anchored to the nearest edge of `bounds`.
#[must_use]
pub fn clamp_rect(rect: RectI32, bounds: RectI32) -> RectI32 {
    let norm_bounds = normalize_rect(bounds);
    let norm_rect = normalize_rect(rect);
    if norm_bounds.is_empty() {
        return RectI32::new(norm_bounds.x, norm_bounds.y, 0, 0);
    }

    let left = norm_rect.x.clamp(norm_bounds.x, norm_bounds.right());
    let top = norm_rect.y.clamp(norm_bounds.y, norm_bounds.bottom());
    let right = norm_rect.right().clamp(norm_bounds.x, norm_bounds.right());
    let bottom = norm_rect.bottom().clamp(norm_bounds.y, norm_bounds.bottom());

    RectI32 {
        x: left,
        y: top,
        width: (right - left).max(0),
        height: (bottom - top).max(0),
    }
}

/// Shifts a rectangle inside `bounds` while preserving its width and height when it fits.
/// If `rect` is larger than `bounds`, its dimensions are clamped to `bounds`.
#[must_use]
pub fn clamp_rect_preserving_size(rect: RectI32, bounds: RectI32) -> RectI32 {
    let norm_bounds = normalize_rect(bounds);
    let norm_rect = normalize_rect(rect);
    if norm_bounds.is_empty() {
        return RectI32::new(norm_bounds.x, norm_bounds.y, 0, 0);
    }

    let width = norm_rect.width.min(norm_bounds.width);
    let height = norm_rect.height.min(norm_bounds.height);
    let max_x = norm_bounds.right().saturating_sub(width);
    let max_y = norm_bounds.bottom().saturating_sub(height);

    RectI32 {
        x: norm_rect.x.clamp(norm_bounds.x, max_x),
        y: norm_rect.y.clamp(norm_bounds.y, max_y),
        width,
        height,
    }
}

/// Resizes a rectangle by dragging one of the 8 resize handles by `(dx, dy)`.
///
/// Enforces `min_size` so dragged edges stop before collapsing below `min_size`,
/// and optionally clamps the resulting edges to `bounds`.
#[must_use]
pub fn resize_by_handle(
    rect: RectI32,
    handle: ResizeHandle,
    dx: i32,
    dy: i32,
    min_size: SizeU32,
    bounds: Option<RectI32>,
) -> RectI32 {
    let norm = normalize_rect(rect);
    let mut left = norm.x;
    let mut top = norm.y;
    let mut right = norm.right();
    let mut bottom = norm.bottom();

    let min_w = i32::try_from(min_size.width).unwrap_or(i32::MAX);
    let min_h = i32::try_from(min_size.height).unwrap_or(i32::MAX);

    let moves_west = matches!(
        handle,
        ResizeHandle::NorthWest | ResizeHandle::West | ResizeHandle::SouthWest
    );
    let moves_east = matches!(
        handle,
        ResizeHandle::NorthEast | ResizeHandle::East | ResizeHandle::SouthEast
    );
    let moves_north = matches!(
        handle,
        ResizeHandle::NorthWest | ResizeHandle::North | ResizeHandle::NorthEast
    );
    let moves_south = matches!(
        handle,
        ResizeHandle::SouthWest | ResizeHandle::South | ResizeHandle::SouthEast
    );

    if moves_west {
        let proposed = left.saturating_add(dx);
        let max_left = right.saturating_sub(min_w);
        left = proposed.min(max_left);
    }
    if moves_east {
        let proposed = right.saturating_add(dx);
        let min_right = left.saturating_add(min_w);
        right = proposed.max(min_right);
    }
    if moves_north {
        let proposed = top.saturating_add(dy);
        let max_top = bottom.saturating_sub(min_h);
        top = proposed.min(max_top);
    }
    if moves_south {
        let proposed = bottom.saturating_add(dy);
        let min_bottom = top.saturating_add(min_h);
        bottom = proposed.max(min_bottom);
    }

    if let Some(b) = bounds {
        let norm_b = normalize_rect(b);
        if moves_west {
            left = left.clamp(norm_b.x, right.saturating_sub(min_w).max(norm_b.x));
        }
        if moves_east {
            right = right.clamp(left.saturating_add(min_w).min(norm_b.right()), norm_b.right());
        }
        if moves_north {
            top = top.clamp(norm_b.y, bottom.saturating_sub(min_h).max(norm_b.y));
        }
        if moves_south {
            bottom = bottom.clamp(top.saturating_add(min_h).min(norm_b.bottom()), norm_b.bottom());
        }
        return clamp_rect(
            RectI32::new(left, top, right.saturating_sub(left), bottom.saturating_sub(top)),
            norm_b,
        );
    }

    RectI32::new(
        left,
        top,
        right.saturating_sub(left),
        bottom.saturating_sub(top),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_handles_negative_dimensions() {
        let r = RectI32::new(100, 200, -40, -60);
        assert_eq!(normalize_rect(r), RectI32::new(60, 140, 40, 60));
    }

    #[test]
    fn from_points_normalizes_reverse_drag() {
        let r = RectI32::from_points(PointI32::new(300, 250), PointI32::new(100, 50));
        assert_eq!(r, RectI32::new(100, 50, 200, 200));
        assert!(r.contains(PointI32::new(100, 50)));
        assert!(!r.contains(PointI32::new(300, 250)));
    }

    #[test]
    fn clamp_rect_clips_to_display_bounds() {
        let bounds = RectI32::new(0, 0, 1920, 1080);
        let outside = RectI32::new(-50, 1000, 200, 200);
        assert_eq!(clamp_rect(outside, bounds), RectI32::new(0, 1000, 150, 80));

        let disjoint = RectI32::new(2500, 100, 100, 100);
        let clipped = clamp_rect(disjoint, bounds);
        assert!(clipped.is_empty());
        assert_eq!(clipped.x, 1920);
    }

    #[test]
    fn clamp_rect_preserving_size_keeps_dimensions() {
        let bounds = RectI32::new(0, 0, 1920, 1080);
        let moved = RectI32::new(1850, -20, 200, 100);
        assert_eq!(
            clamp_rect_preserving_size(moved, bounds),
            RectI32::new(1720, 0, 200, 100)
        );
    }

    #[test]
    fn resize_by_all_eight_handles_and_min_size() {
        let base = RectI32::new(100, 100, 200, 100);
        let bounds = Some(RectI32::new(0, 0, 500, 400));
        let min = SizeU32::new(20, 20);

        assert_eq!(
            resize_by_handle(base, ResizeHandle::NorthWest, -20, -10, min, bounds),
            RectI32::new(80, 90, 220, 110)
        );
        assert_eq!(
            resize_by_handle(base, ResizeHandle::North, 50, -30, min, bounds),
            RectI32::new(100, 70, 200, 130)
        );
        assert_eq!(
            resize_by_handle(base, ResizeHandle::NorthEast, 40, 20, min, bounds),
            RectI32::new(100, 120, 240, 80)
        );
        assert_eq!(
            resize_by_handle(base, ResizeHandle::East, 250, 99, min, bounds),
            RectI32::new(100, 100, 400, 100)
        );
        assert_eq!(
            resize_by_handle(base, ResizeHandle::SouthEast, 50, 50, min, bounds),
            RectI32::new(100, 100, 250, 150)
        );
        assert_eq!(
            resize_by_handle(base, ResizeHandle::South, -10, -500, min, bounds),
            RectI32::new(100, 100, 200, 20)
        );
        assert_eq!(
            resize_by_handle(base, ResizeHandle::SouthWest, 500, 30, min, bounds),
            RectI32::new(280, 100, 20, 130)
        );
        assert_eq!(
            resize_by_handle(base, ResizeHandle::West, -200, 40, min, bounds),
            RectI32::new(0, 100, 300, 100)
        );
    }

    #[test]
    fn intersect_and_union_work_across_negative_monitor_coords() {
        let left_monitor = RectI32::new(-1920, 0, 1920, 1080);
        let right_monitor = RectI32::new(0, 0, 2560, 1440);
        assert_eq!(left_monitor.intersect(right_monitor), None);
        assert_eq!(
            left_monitor.union(right_monitor),
            RectI32::new(-1920, 0, 4480, 1440)
        );
    }
}
