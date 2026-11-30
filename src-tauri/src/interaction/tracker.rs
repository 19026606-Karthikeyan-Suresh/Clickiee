//! Spring-damped cursor following for the analysis card.
//!
//! The card's target is a position beside the pointer (clamped to the
//! pointer's monitor work area by [`place`]). A critically damped spring moves
//! the card toward it, so it glides instead of jumping. Following pauses
//! while the pointer heads for the card, so its buttons can be reached.

use super::placement::place;
use crate::platform::{Monitor, Point, Rect};
use std::time::Duration;

/// Spring stiffness in rad/s; about 250 ms to settle without overshoot.
const OMEGA: f64 = 20.;
/// Gap between pointer and card, in DIP.
pub const GAP: f64 = 16.;
/// Pointer within this many DIP of the card pauses following.
const NEAR: f64 = 10.;
/// Pointer this far (DIP) from the card, moving away, resumes following.
const RELEASE: f64 = 48.;
/// Pointer moving toward the card within this range (DIP) pauses following.
const APPROACH_RANGE: f64 = 160.;
/// Cosine of the widest angle that counts as heading toward the card (~35°).
const APPROACH_COS: f64 = 0.82;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub position: (f64, f64),
    pub velocity: (f64, f64),
}

impl Spring {
    pub fn at(position: Point) -> Self {
        Self {
            position: (f64::from(position.0), f64::from(position.1)),
            velocity: (0., 0.),
        }
    }

    /// Advances `dt` toward `target` using the exact solution of a critically
    /// damped spring, so it is stable at any frame rate and never overshoots
    /// from rest. Long stalls are capped at one 30 Hz frame.
    pub fn step(&mut self, target: Point, dt: Duration) {
        let t = dt.as_secs_f64().min(1. / 30.);
        let decay = (-OMEGA * t).exp();
        let advance = |x: f64, v: f64, goal: f64| {
            let c1 = x - goal;
            let c2 = v + OMEGA * c1;
            (
                goal + (c1 + c2 * t) * decay,
                (c2 - OMEGA * (c1 + c2 * t)) * decay,
            )
        };
        let (x, vx) = advance(self.position.0, self.velocity.0, f64::from(target.0));
        let (y, vy) = advance(self.position.1, self.velocity.1, f64::from(target.1));
        self.position = (x, y);
        self.velocity = (vx, vy);
    }

    pub fn snap(&mut self, target: Point) {
        *self = Self::at(target);
    }

    pub fn settled(&self, target: Point) -> bool {
        (self.position.0 - f64::from(target.0)).abs() < 0.5
            && (self.position.1 - f64::from(target.1)).abs() < 0.5
            && self.velocity.0.abs() < 5.
            && self.velocity.1.abs() < 5.
    }

    pub fn rounded(&self) -> Point {
        (
            self.position.0.round() as i32,
            self.position.1.round() as i32,
        )
    }
}

pub struct Tracker {
    spring: Spring,
    /// Card size in DIP (scaled per monitor).
    size: (f64, f64),
    frozen: bool,
    last_pointer: Option<Point>,
    animate: bool,
}

/// What the tracker wants done this frame.
#[derive(Debug, PartialEq)]
pub struct Frame {
    /// New window rectangle, when the rounded position or size changed.
    pub rect: Option<Rect>,
    /// Nothing will move until the pointer does.
    pub idle: bool,
}

impl Tracker {
    pub fn new(start: Rect, size: (f64, f64), animate: bool) -> Self {
        Self {
            spring: Spring::at((start.x, start.y)),
            size,
            frozen: false,
            last_pointer: None,
            animate,
        }
    }

    pub fn resize(&mut self, size: (f64, f64)) {
        self.size = size;
    }

    #[cfg(test)]
    pub fn frozen(&self) -> bool {
        self.frozen
    }

    fn current(&self, monitor: &Monitor) -> Rect {
        let (x, y) = self.spring.rounded();
        Rect::new(
            x,
            y,
            (self.size.0 * monitor.scale).round() as i32,
            (self.size.1 * monitor.scale).round() as i32,
        )
    }

    /// Decides whether following should pause for a pointer at `pointer`
    /// that moved from `previous`.
    fn update_freeze(&mut self, card: Rect, pointer: Point, previous: Option<Point>, scale: f64) {
        let distance = f64::from(card.distance_to(pointer)) / scale;
        let heading = previous.and_then(|previous| {
            let motion = (
                f64::from(pointer.0 - previous.0),
                f64::from(pointer.1 - previous.1),
            );
            let length = motion.0.hypot(motion.1);
            (length >= 1.).then(|| {
                let (cx, cy) = card.center();
                let toward = (f64::from(cx - pointer.0), f64::from(cy - pointer.1));
                let span = toward.0.hypot(toward.1).max(1.);
                (motion.0 * toward.0 + motion.1 * toward.1) / (length * span)
            })
        });
        if self.frozen {
            if distance > RELEASE && heading.is_some_and(|cos| cos < 0.) {
                self.frozen = false;
            }
        } else if distance <= NEAR
            || distance <= APPROACH_RANGE && heading.is_some_and(|cos| cos >= APPROACH_COS)
        {
            self.frozen = true;
        }
    }

    /// Advances one frame for a pointer at `pointer` on `monitor`.
    pub fn frame(&mut self, pointer: Point, monitor: &Monitor, dt: Duration) -> Frame {
        let before = self.current(monitor);
        let previous = self.last_pointer.replace(pointer);
        self.update_freeze(before, pointer, previous.filter(|p| *p != pointer), monitor.scale);
        let target = if self.frozen {
            (before.x, before.y)
        } else {
            let placed = place(monitor.work, pointer, self.size, monitor.scale, GAP);
            (placed.x, placed.y)
        };
        if self.animate && !self.frozen {
            self.spring.step(target, dt);
        } else {
            self.spring.snap(target);
        }
        let after = self.current(monitor);
        Frame {
            rect: (after != before).then_some(after),
            idle: self.spring.settled(target) && previous == Some(pointer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_millis(8);

    fn monitor(x: i32, scale: f64) -> Monitor {
        let bounds = Rect::new(x, 0, 1920, 1080);
        Monitor {
            bounds,
            work: Rect { h: 1040, ..bounds },
            scale,
        }
    }

    #[test]
    fn spring_converges_without_overshoot() {
        let mut spring = Spring::at((0, 0));
        let mut peak: f64 = 0.;
        for _ in 0..120 {
            spring.step((100, -40), FRAME);
            peak = peak.max(spring.position.0);
        }
        assert!(spring.settled((100, -40)));
        assert!(peak <= 100.5, "overshoot {peak}");
    }

    #[test]
    fn follows_the_pointer_and_clamps_to_negative_monitors() {
        let left = monitor(-1920, 1.5);
        let mut tracker = Tracker::new(Rect::new(-1000, 500, 1, 1), (300., 200.), true);
        let mut rect = None;
        for _ in 0..200 {
            if let Some(next) = tracker.frame((-10, 1030), &left, FRAME).rect {
                rect = Some(next);
            }
        }
        let rect = rect.unwrap();
        assert!(rect.x >= left.work.x && rect.right() <= left.work.right());
        assert!(rect.bottom() <= left.work.bottom());
        assert!(!rect.contains(-10, 1030), "card covers the pointer");
        assert_eq!((rect.w, rect.h), (450, 300));
    }

    #[test]
    fn pauses_while_heading_for_the_card_and_resumes_after_leaving() {
        let screen = monitor(0, 1.);
        let mut tracker = Tracker::new(Rect::new(516, 516, 1, 1), (200., 100.), false);
        assert!(tracker.frame((500, 500), &screen, FRAME).rect.is_none());
        // Move diagonally toward the card's center.
        tracker.frame((520, 515), &screen, FRAME);
        assert!(tracker.frozen());
        let parked = tracker.frame((560, 540), &screen, FRAME);
        assert!(parked.rect.is_none(), "card moved away from the pointer");
        // Leave the card behind by a wide margin.
        tracker.frame((300, 300), &screen, FRAME);
        assert!(!tracker.frozen());
        let moved = tracker.frame((290, 290), &screen, FRAME).rect.unwrap();
        assert_eq!((moved.x, moved.y), (306, 306));
    }

    #[test]
    fn idles_once_settled_on_a_still_pointer() {
        let screen = monitor(0, 1.);
        let mut tracker = Tracker::new(Rect::new(0, 0, 1, 1), (100., 50.), false);
        tracker.frame((200, 200), &screen, FRAME);
        assert!(tracker.frame((200, 200), &screen, FRAME).idle);
    }
}
