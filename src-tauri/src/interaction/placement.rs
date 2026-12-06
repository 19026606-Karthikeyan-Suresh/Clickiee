//! Where floating surfaces go relative to the pointer.

use crate::platform::{Point, Rect};

/// Places a `size` (DIP) surface `gap` DIP below-right of `anchor`, flipping
/// to the other side at work-area edges and shrinking when the work area is
/// too small, so the anchor itself stays visible. Returns physical pixels.
pub fn place(area: Rect, anchor: Point, size: (f64, f64), scale: f64, gap: f64) -> Rect {
    let dimension =
        |size: f64, extent: i32| ((size * scale).round() as i32).clamp(1, extent.max(1));
    let (mut w, mut h) = (dimension(size.0, area.w), dimension(size.1, area.h));
    let gap = (gap * scale).round() as i32;
    let room = |point: i32, start: i32, extent: i32| {
        (point - start).max(start + extent - point - 1).max(1)
    };
    let room_x = room(anchor.0, area.x, area.w);
    let room_y = room(anchor.1, area.y, area.h);
    if w > room_x && h > room_y {
        // Leave the original action point visible even on a small work area.
        if f64::from(room_x) / f64::from(w) >= f64::from(room_y) / f64::from(h) {
            w = room_x;
        } else {
            h = room_y;
        }
    }
    let axis = |point: i32, start: i32, extent: i32, size: i32| {
        let limit = start + extent.max(1) - size;
        let after = point.saturating_add(gap);
        let before = point.saturating_sub(gap).saturating_sub(size);
        let offset = if after <= limit {
            after
        } else if before >= start {
            before
        } else if point < limit {
            limit
        } else {
            start
        };
        offset.clamp(start, limit)
    };
    Rect {
        x: axis(anchor.0, area.x, area.w, w),
        y: axis(anchor.1, area.y, area.h, h),
        w,
        h,
    }
}

/// Places a `size` (DIP) surface next to `avoid` inside `area` without covering
/// it. Tries below, above, right, then left of `avoid` (`gap` DIP away),
/// lining up the start edges and clamping along the free axis. When none fits,
/// it takes the work-area corner farthest from `avoid`, which overlaps only
/// when the target covers most of the area. Returns physical pixels.
pub fn beside(area: Rect, avoid: Rect, size: (f64, f64), scale: f64, gap: f64) -> Rect {
    let dimension =
        |size: f64, extent: i32| ((size * scale).round() as i32).clamp(1, extent.max(1));
    let (w, h) = (dimension(size.0, area.w), dimension(size.1, area.h));
    let gap = (gap * scale).round() as i32;
    let across_x = avoid.x.clamp(area.x, (area.right() - w).max(area.x));
    let across_y = avoid.y.clamp(area.y, (area.bottom() - h).max(area.y));
    let candidates = [
        Rect::new(across_x, avoid.bottom().saturating_add(gap), w, h),
        Rect::new(across_x, avoid.y.saturating_sub(gap).saturating_sub(h), w, h),
        Rect::new(avoid.right().saturating_add(gap), across_y, w, h),
        Rect::new(avoid.x.saturating_sub(gap).saturating_sub(w), across_y, w, h),
    ];
    let inside = |rect: &Rect| {
        rect.x >= area.x && rect.y >= area.y && rect.right() <= area.right() && rect.bottom() <= area.bottom()
    };
    if let Some(rect) = candidates.iter().find(|rect| inside(rect)) {
        return *rect;
    }
    let corners = [
        Rect::new(area.x, area.y, w, h),
        Rect::new(area.right() - w, area.y, w, h),
        Rect::new(area.x, area.bottom() - h, w, h),
        Rect::new(area.right() - w, area.bottom() - h, w, h),
    ];
    let away = |rect: &Rect| {
        let (a, b) = (rect.center(), avoid.center());
        i64::from(a.0 - b.0).pow(2) + i64::from(a.1 - b.1).pow(2)
    };
    let clear = corners.iter().filter(|rect| rect.intersection(avoid).is_none());
    clear
        .max_by_key(|rect| away(rect))
        .or_else(|| corners.iter().max_by_key(|rect| away(rect)))
        .copied()
        .unwrap_or(corners[0])
}

/// The corner of `rect` nearest to `anchor`, used as the CSS transform origin
/// so a surface appears to grow out of the pointer.
pub fn origin(rect: Rect, anchor: Point) -> &'static str {
    let left = anchor.0 <= rect.x + rect.w / 2;
    let top = anchor.1 <= rect.y + rect.h / 2;
    match (top, left) {
        (true, true) => "top left",
        (true, false) => "top right",
        (false, true) => "bottom left",
        (false, false) => "bottom right",
    }
}

/// Where the status badge sits relative to the pointer, in DIP: right of the
/// paper-plane cursor and above it, so it never covers the cursor and stays
/// clear of the card, which [`place`] puts below-right of the pointer.
pub const BADGE_OFFSET: (f64, f64) = (18., -38.);
/// How far right of the pointer the badge moves when there is no room above
/// it, so it clears the cursor art (32 DIP at the default pointer size).
const BADGE_BESIDE: f64 = 34.;

/// The status badge's window (`size` in DIP) beside `pointer`: above-right,
/// flipping left at the right edge and dropping beside the cursor at the top
/// edge, always inside `area`. Returns physical pixels.
pub fn badge_rect(area: Rect, pointer: Point, size: (f64, f64), scale: f64) -> Rect {
    let px = |dip: f64| (dip * scale).round() as i32;
    let w = px(size.0).clamp(1, area.w.max(1));
    let h = px(size.1).clamp(1, area.h.max(1));
    let (mut dx, mut y) = (px(BADGE_OFFSET.0), pointer.1 + px(BADGE_OFFSET.1));
    if y < area.y {
        dx = px(BADGE_BESIDE);
        y = pointer.1;
    }
    let mut x = pointer.0 + dx;
    if x + w > area.right() {
        x = pointer.0 - dx - w;
    }
    Rect {
        x: x.clamp(area.x, area.right() - w),
        y: y.clamp(area.y, area.bottom() - h),
        w,
        h,
    }
}

/// True while `point` is on `rect` or in the corridor between it and `anchor`,
/// so moving from the anchor to the surface does not count as leaving.
pub fn reachable(rect: Rect, anchor: Point, (x, y): Point) -> bool {
    let (anchor_x, anchor_y) = anchor;
    rect.contains(x, y)
        || ((rect.x.min(anchor_x) - 4)..=rect.right().max(anchor_x) + 4).contains(&x)
            && ((rect.y.min(anchor_y) - 4)..=rect.bottom().max(anchor_y) + 4).contains(&y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flips_at_negative_monitor_edges_and_shrinks_to_work_area() {
        let area = Rect::new(-1920, -100, 1920, 1000);
        let rect = place(area, (-1, 899), (420., 520.), 1.5, 12.);
        assert_eq!((rect.x, rect.y, rect.w, rect.h), (-649, 101, 630, 780));
        let rect = place(area, (-960, 400), (2000., 2000.), 2., 12.);
        assert!(!rect.contains(-960, 400));
        assert_eq!((rect.x, rect.y, rect.w, rect.h), (-1920, -100, 960, 1000));
    }

    #[test]
    fn beside_prefers_below_then_above_then_the_sides_and_never_covers_the_target() {
        let area = Rect::new(0, 0, 1920, 1040);
        let size = (320., 150.);
        // Room below: aligned to the target's left edge, 12 DIP away.
        let target = Rect::new(400, 300, 100, 30);
        let rect = beside(area, target, size, 1., 12.);
        assert_eq!(rect, Rect::new(400, 342, 320, 150));
        // At the bottom edge it flips above.
        let target = Rect::new(400, 950, 100, 30);
        let rect = beside(area, target, size, 1., 12.);
        assert_eq!(rect, Rect::new(400, 788, 320, 150));
        // Along the right edge the start edges clamp so it stays on screen.
        let target = Rect::new(1900, 300, 20, 30);
        let rect = beside(area, target, size, 1., 12.);
        assert_eq!((rect.x, rect.y), (1600, 342));
        // A tall target leaves only its sides.
        let target = Rect::new(800, 0, 100, 1040);
        let rect = beside(area, target, size, 1., 12.);
        assert_eq!((rect.x, rect.y), (912, 0));
        let target = Rect::new(1700, 0, 100, 1040);
        let rect = beside(area, target, size, 2., 12.);
        assert_eq!((rect.x, rect.w, rect.h), (1700 - 24 - 640, 640, 300));
        let target = Rect::new(1500, 0, 420, 1040);
        let rect = beside(area, target, size, 1., 12.);
        assert_eq!((rect.x, rect.y), (1500 - 12 - 320, 0));
        assert!(rect.intersection(target).is_none());
    }

    #[test]
    fn beside_takes_the_farthest_corner_when_nothing_fits_and_handles_negative_monitors() {
        let area = Rect::new(-1920, -100, 1920, 1000);
        // A target covering the whole area: the corner farthest from its center, overlapping.
        let rect = beside(area, area, (320., 150.), 1., 12.);
        assert_eq!((rect.w, rect.h), (320, 150));
        assert!(rect.x >= area.x && rect.right() <= area.right());
        assert!(rect.y >= area.y && rect.bottom() <= area.bottom());
        // A target covering nearly everything still gets an on-screen card.
        let target = Rect::new(-1920, -100, 1900, 990);
        let rect = beside(area, target, (320., 150.), 1., 12.);
        assert!(rect.x >= area.x && rect.right() <= area.right());
        assert!(rect.y >= area.y && rect.bottom() <= area.bottom());
        // Below on a monitor left of the primary one, with the target near the far edge.
        let target = Rect::new(-100, 0, 90, 30);
        let rect = beside(area, target, (320., 150.), 1.5, 12.);
        assert_eq!((rect.x, rect.y, rect.w, rect.h), (-480, 48, 480, 225));
        assert!(rect.intersection(target).is_none());
    }

    #[test]
    fn origin_points_back_at_the_anchor() {
        let rect = Rect::new(100, 100, 50, 50);
        assert_eq!(origin(rect, (90, 90)), "top left");
        assert_eq!(origin(rect, (160, 90)), "top right");
        assert_eq!(origin(rect, (90, 170)), "bottom left");
        assert_eq!(origin(rect, (170, 170)), "bottom right");
    }

    #[test]
    fn the_badge_rides_above_right_of_the_pointer_and_flips_at_edges() {
        let area = Rect::new(0, 0, 1920, 1040);
        // Room everywhere: 18 DIP right, 38 DIP up, scaled 1.5x.
        let rect = badge_rect(area, (800, 500), (176., 40.), 1.5);
        assert_eq!((rect.x, rect.y, rect.w, rect.h), (827, 443, 264, 60));
        // At the right edge it moves to the pointer's left.
        let rect = badge_rect(area, (1900, 500), (176., 40.), 1.);
        assert_eq!((rect.x, rect.y), (1900 - 18 - 176, 462));
        // At the top it drops beside the cursor instead of leaving the screen.
        let rect = badge_rect(area, (800, 10), (176., 40.), 1.);
        assert_eq!((rect.x, rect.y), (834, 10));
        // A negative-coordinate monitor keeps it inside the work area.
        let area = Rect::new(-1920, -100, 1920, 1000);
        let rect = badge_rect(area, (-1, 899), (176., 40.), 1.);
        assert!(rect.x >= area.x && rect.right() <= area.right());
        assert!(rect.y >= area.y && rect.bottom() <= area.bottom());
    }

    #[test]
    fn corridor_covers_the_gap_between_anchor_and_surface() {
        let rect = Rect::new(112, 112, 100, 40);
        assert!(reachable(rect, (100, 100), (105, 106)));
        assert!(reachable(rect, (100, 100), (150, 130)));
        assert!(!reachable(rect, (100, 100), (90, 300)));
    }
}
