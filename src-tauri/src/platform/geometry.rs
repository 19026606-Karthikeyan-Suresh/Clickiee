//! Platform-neutral geometry. All coordinates are physical pixels in the
//! virtual-desktop space (the primary monitor's top-left is the origin, and
//! monitors to the left of or above it have negative coordinates).

use serde::{Deserialize, Serialize};

/// A point in physical virtual-desktop pixels.
pub type Point = (i32, i32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// The normalized rectangle spanned by two corner points, in either order.
    pub fn from_corners(a: Point, b: Point) -> Self {
        let (x, y) = (a.0.min(b.0), a.1.min(b.1));
        Self {
            x,
            y,
            w: a.0.abs_diff(b.0) as i32,
            h: a.1.abs_diff(b.1) as i32,
        }
    }

    pub fn right(self) -> i32 {
        self.x.saturating_add(self.w)
    }

    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.h)
    }

    pub fn area(self) -> i64 {
        i64::from(self.w.max(0)) * i64::from(self.h.max(0))
    }

    pub fn center(self) -> Point {
        (self.x + self.w / 2, self.y + self.h / 2)
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let w = self.right().min(other.right()) - x;
        let h = self.bottom().min(other.bottom()) - y;
        (w > 0 && h > 0).then_some(Self { x, y, w, h })
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }

    /// Distance in pixels from a point to the nearest edge (0 when inside).
    pub fn distance_to(self, (x, y): Point) -> i32 {
        let dx = (self.x - x).max(0).max(x - (self.right() - 1));
        let dy = (self.y - y).max(0).max(y - (self.bottom() - 1));
        ((f64::from(dx).powi(2) + f64::from(dy).powi(2)).sqrt()).round() as i32
    }

    pub fn translated(self, dx: i32, dy: i32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_normalize_in_any_order_across_negative_monitors() {
        let rect = Rect::from_corners((40, -10), (-30, 25));
        assert_eq!(rect, Rect::new(-30, -10, 70, 35));
        assert_eq!(Rect::from_corners((5, 5), (5, 5)).area(), 0);
    }

    #[test]
    fn distance_is_zero_inside_and_euclidean_outside() {
        let rect = Rect::new(0, 0, 10, 10);
        assert_eq!(rect.distance_to((5, 5)), 0);
        assert_eq!(rect.distance_to((12, 5)), 3);
        assert_eq!(rect.distance_to((12, 13)), 5);
        assert_eq!(rect.distance_to((-3, -4)), 5);
    }
}
