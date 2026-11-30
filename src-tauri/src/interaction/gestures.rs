//! Pure gesture recognizers fed by global input events: hover dwell, and
//! double-click detection. They hold no OS handles, so they are unit-tested.

use crate::platform::{Button, InputEvent, InputKind, Point};
use std::time::{Duration, Instant};

/// Delay after a click before inspecting what was clicked.
pub const AFTER_CLICK: Duration = Duration::from_millis(200);
/// Movement beyond this many pixels while a button is held is a drag.
const DRAG_SLOP: u32 = 4;

/// Hover-dwell tracker. Each input bumps `generation`, so an inspection
/// started for an earlier pointer position can be recognized as stale.
#[derive(Default)]
pub struct Dwell {
    pub point: Point,
    pub generation: u64,
    pub due: Option<Instant>,
    pressed: u8,
    down_at: Point,
    dragged: bool,
}

impl Dwell {
    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.due = None;
    }

    pub fn schedule(&mut self, point: Point, now: Instant, delay: Duration) {
        self.invalidate();
        self.point = point;
        if self.pressed == 0 {
            self.due = Some(now + delay);
        }
    }

    pub fn input(&mut self, event: InputEvent, hover: Duration) {
        match event.kind {
            InputKind::Move if event.point != self.point => {
                if self.pressed != 0
                    && (event.point.0.abs_diff(self.down_at.0) >= DRAG_SLOP
                        || event.point.1.abs_diff(self.down_at.1) >= DRAG_SLOP)
                {
                    self.dragged = true;
                }
                self.schedule(event.point, event.at, hover);
            }
            InputKind::Down(button) => {
                if self.pressed == 0 {
                    self.down_at = event.point;
                    self.dragged = false;
                }
                self.pressed |= button.mask();
                self.schedule(event.point, event.at, hover);
            }
            InputKind::Up(button) => {
                let click = self.pressed == button.mask() && !self.dragged;
                self.pressed &= !button.mask();
                self.schedule(
                    event.point,
                    event.at,
                    if click { AFTER_CLICK } else { hover },
                );
            }
            InputKind::Wheel => self.schedule(event.point, event.at, hover),
            InputKind::Move | InputKind::Escape => {}
        }
    }

    pub fn pressed(&self) -> bool {
        self.pressed != 0
    }

    /// The inspection for `generation` is still the latest and no button is held.
    pub fn accepts(&self, generation: u64) -> bool {
        self.generation == generation && self.pressed == 0
    }
}

/// Recognizes a left double-click from raw button events, using the OS
/// double-click interval and travel tolerance. Fires on the second release,
/// and only when neither click turned into a drag.
pub struct DoubleClick {
    interval: Duration,
    slop: Point,
    first_up: Option<(Instant, Point)>,
    second_down: Option<(Instant, Point)>,
    down: Option<Point>,
}

impl DoubleClick {
    pub fn new(interval: Duration, slop: Point) -> Self {
        Self {
            interval,
            slop,
            first_up: None,
            second_down: None,
            down: None,
        }
    }

    fn near(&self, a: Point, b: Point) -> bool {
        a.0.abs_diff(b.0) as i32 <= self.slop.0 / 2 && a.1.abs_diff(b.1) as i32 <= self.slop.1 / 2
    }

    /// Feeds one event. Returns the point of a completed double-click.
    pub fn input(&mut self, event: InputEvent) -> Option<Point> {
        match event.kind {
            InputKind::Down(Button::Left) => {
                self.second_down = self.first_up.filter(|&(at, point)| {
                    event.at.duration_since(at) <= self.interval && self.near(point, event.point)
                });
                if self.second_down.is_some() {
                    self.second_down = Some((event.at, event.point));
                }
                self.down = Some(event.point);
                None
            }
            InputKind::Up(Button::Left) => {
                let down = self.down.take()?;
                if !self.near(down, event.point) {
                    self.first_up = None;
                    self.second_down = None;
                    return None;
                }
                if self.second_down.take().is_some() {
                    self.first_up = None;
                    return Some(event.point);
                }
                self.first_up = Some((event.at, event.point));
                None
            }
            InputKind::Down(_) | InputKind::Up(_) | InputKind::Escape => {
                self.first_up = None;
                self.second_down = None;
                self.down = None;
                None
            }
            InputKind::Move | InputKind::Wheel => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: InputKind, point: Point, now: Instant, milliseconds: u64) -> InputEvent {
        InputEvent {
            kind,
            point,
            at: now + Duration::from_millis(milliseconds),
            injected: false,
        }
    }

    #[test]
    fn hover_click_scroll_and_drag_deadlines_reject_previous_generations() {
        let hover = Duration::from_millis(700);
        let mut dwell = Dwell::default();
        let now = Instant::now();
        let input = |kind, point, ms| event(kind, point, now, ms);
        dwell.input(input(InputKind::Move, (5, 10), 0), hover);
        let first = dwell.generation;
        assert_eq!(dwell.due, Some(now + hover));
        dwell.input(input(InputKind::Down(Button::Left), (5, 10), 60), hover);
        assert!(!dwell.accepts(first));
        assert!(dwell.due.is_none());
        dwell.input(input(InputKind::Up(Button::Left), (5, 10), 100), hover);
        assert_eq!(dwell.due, Some(now + Duration::from_millis(300)));
        let click = dwell.generation;
        dwell.input(input(InputKind::Wheel, (5, 10), 120), hover);
        assert!(!dwell.accepts(click));
        assert_eq!(dwell.due, Some(now + Duration::from_millis(820)));
        dwell.input(input(InputKind::Down(Button::Left), (5, 10), 150), hover);
        dwell.input(input(InputKind::Move, (20, 10), 160), hover);
        assert!(dwell.due.is_none());
        dwell.input(input(InputKind::Up(Button::Left), (20, 10), 200), hover);
        assert_eq!(dwell.due, Some(now + Duration::from_millis(900)));
    }

    #[test]
    fn double_click_needs_two_quick_nearby_clicks_without_drags() {
        let now = Instant::now();
        let mut recognizer = DoubleClick::new(Duration::from_millis(500), (4, 4));
        let mut feed = |kind, point, ms| recognizer.input(event(kind, point, now, ms));
        assert_eq!(feed(InputKind::Down(Button::Left), (10, 10), 0), None);
        assert_eq!(feed(InputKind::Up(Button::Left), (10, 10), 40), None);
        assert_eq!(feed(InputKind::Down(Button::Left), (11, 11), 200), None);
        assert_eq!(
            feed(InputKind::Up(Button::Left), (11, 11), 240),
            Some((11, 11))
        );
        // A third click starts over instead of firing again.
        assert_eq!(feed(InputKind::Down(Button::Left), (11, 11), 300), None);
        assert_eq!(feed(InputKind::Up(Button::Left), (11, 11), 320), None);

        let mut slow = DoubleClick::new(Duration::from_millis(500), (4, 4));
        slow.input(event(InputKind::Down(Button::Left), (0, 0), now, 0));
        slow.input(event(InputKind::Up(Button::Left), (0, 0), now, 10));
        slow.input(event(InputKind::Down(Button::Left), (0, 0), now, 700));
        assert_eq!(slow.input(event(InputKind::Up(Button::Left), (0, 0), now, 720)), None);

        let mut far = DoubleClick::new(Duration::from_millis(500), (4, 4));
        far.input(event(InputKind::Down(Button::Left), (0, 0), now, 0));
        far.input(event(InputKind::Up(Button::Left), (0, 0), now, 10));
        far.input(event(InputKind::Down(Button::Left), (9, 0), now, 100));
        assert_eq!(far.input(event(InputKind::Up(Button::Left), (9, 0), now, 120)), None);

        let mut dragged = DoubleClick::new(Duration::from_millis(500), (4, 4));
        dragged.input(event(InputKind::Down(Button::Left), (0, 0), now, 0));
        dragged.input(event(InputKind::Up(Button::Left), (0, 0), now, 10));
        dragged.input(event(InputKind::Down(Button::Left), (0, 0), now, 100));
        assert_eq!(
            dragged.input(event(InputKind::Up(Button::Left), (30, 0), now, 160)),
            None
        );
    }
}
