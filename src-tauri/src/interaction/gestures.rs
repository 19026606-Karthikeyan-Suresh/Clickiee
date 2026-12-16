//! Pure gesture recognizers fed by global input events: hover dwell (and the
//! highlight gesture it recognizes), and double-click detection. They hold no
//! OS handles, so they are unit-tested.

use crate::platform::{Button, InputEvent, InputKind, Point};
use std::time::{Duration, Instant};

/// Delay after a click before inspecting what was clicked.
pub const AFTER_CLICK: Duration = Duration::from_millis(200);
/// Delay after highlighting text, so the app finishes updating its selection.
pub const AFTER_SELECT: Duration = Duration::from_millis(180);
/// Clicks closer together than this (and [`CLICK_SLOP`]) select a word.
const MULTI_CLICK: Duration = Duration::from_millis(500);
const CLICK_SLOP: u32 = 4;
/// Movement beyond this many pixels while a button is held is a drag.
const DRAG_SLOP: u32 = 4;

/// Hover-dwell tracker. Each input bumps `generation`, so an inspection
/// started for an earlier pointer position can be recognized as stale.
///
/// It also recognizes highlighting: releasing the left button after a drag,
/// or a double- or triple-click, schedules the inspection sooner and marks it
/// as a highlight (`highlight` holds where the drag started).
#[derive(Default)]
pub struct Dwell {
    pub point: Point,
    pub generation: u64,
    pub due: Option<Instant>,
    pub highlight: Option<Point>,
    pressed: u8,
    down_at: Point,
    dragged: bool,
    last_click: Option<(Instant, Point)>,
}

impl Dwell {
    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.due = None;
    }

    pub fn schedule(&mut self, point: Point, now: Instant, delay: Duration) {
        self.invalidate();
        self.highlight = None;
        self.point = point;
        if self.pressed == 0 {
            self.due = Some(now + delay);
        }
    }

    pub fn input(&mut self, event: InputEvent, hover: Duration) {
        match event.kind {
            InputKind::Move if self.near_highlight(event.point) => {}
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
                let alone = self.pressed == button.mask();
                let click = alone && !self.dragged;
                self.pressed &= !button.mask();
                let left = alone && button == Button::Left;
                let highlight = if left && self.dragged {
                    self.last_click = None;
                    true
                } else if left {
                    let repeated = self.last_click.is_some_and(|(at, point)| {
                        event.at.duration_since(at) <= MULTI_CLICK
                            && point.0.abs_diff(event.point.0) <= CLICK_SLOP
                            && point.1.abs_diff(event.point.1) <= CLICK_SLOP
                    });
                    self.last_click = Some((event.at, event.point));
                    repeated
                } else {
                    self.last_click = None;
                    false
                };
                let from = self.down_at;
                let delay = if highlight {
                    AFTER_SELECT
                } else if click {
                    AFTER_CLICK
                } else {
                    hover
                };
                self.schedule(event.point, event.at, delay);
                if highlight {
                    self.highlight = Some(from);
                }
            }
            InputKind::Wheel => self.schedule(event.point, event.at, hover),
            InputKind::Move | InputKind::Escape | InputKind::Commit => {}
        }
    }

    pub fn near_highlight(&self, point: Point) -> bool {
        self.highlight.is_some() && self.point.0.abs_diff(point.0) <= CLICK_SLOP
            && self.point.1.abs_diff(point.1) <= CLICK_SLOP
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
            InputKind::Move | InputKind::Wheel | InputKind::Commit => None,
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
        // Releasing a left drag is a highlight, inspected sooner.
        dwell.input(input(InputKind::Up(Button::Left), (20, 10), 200), hover);
        assert_eq!(
            dwell.due,
            Some(now + Duration::from_millis(200) + AFTER_SELECT)
        );
        assert_eq!(dwell.highlight, Some((5, 10)));
    }

    #[test]
    fn drags_and_double_or_triple_clicks_are_highlights() {
        let now = Instant::now();
        let hover = Duration::from_millis(350);
        let mut dwell = Dwell::default();
        // Drag to select text.
        dwell.input(
            event(InputKind::Down(Button::Left), (10, 10), now, 0),
            hover,
        );
        dwell.input(event(InputKind::Move, (60, 12), now, 40), hover);
        dwell.input(event(InputKind::Up(Button::Left), (60, 12), now, 80), hover);
        assert_eq!(dwell.highlight, Some((10, 10)));
        assert_eq!(
            dwell.due,
            Some(now + Duration::from_millis(80) + AFTER_SELECT)
        );
        // Moving away cancels the highlight; a hover inspection follows instead.
        let pending = (dwell.generation, dwell.due);
        dwell.input(event(InputKind::Move, (63, 14), now, 90), hover);
        assert_eq!((dwell.generation, dwell.due), pending);
        dwell.input(event(InputKind::Move, (90, 40), now, 120), hover);
        assert_eq!(dwell.highlight, None);
        // A single click is not a highlight; a second quick one is, and so is a third.
        dwell.input(
            event(InputKind::Down(Button::Left), (90, 40), now, 1000),
            hover,
        );
        dwell.input(
            event(InputKind::Up(Button::Left), (90, 40), now, 1010),
            hover,
        );
        assert_eq!(dwell.highlight, None);
        assert_eq!(
            dwell.due,
            Some(now + Duration::from_millis(1010) + AFTER_CLICK)
        );
        dwell.input(
            event(InputKind::Down(Button::Left), (91, 40), now, 1150),
            hover,
        );
        dwell.input(
            event(InputKind::Up(Button::Left), (91, 40), now, 1160),
            hover,
        );
        assert_eq!(dwell.highlight, Some((91, 40)));
        dwell.input(
            event(InputKind::Down(Button::Left), (91, 40), now, 1300),
            hover,
        );
        dwell.input(
            event(InputKind::Up(Button::Left), (91, 40), now, 1310),
            hover,
        );
        assert!(dwell.highlight.is_some());
        // Slow clicks and right-button drags are not.
        dwell.input(
            event(InputKind::Down(Button::Left), (91, 40), now, 3000),
            hover,
        );
        dwell.input(
            event(InputKind::Up(Button::Left), (91, 40), now, 3010),
            hover,
        );
        dwell.input(
            event(InputKind::Down(Button::Left), (91, 40), now, 3900),
            hover,
        );
        dwell.input(
            event(InputKind::Up(Button::Left), (91, 40), now, 3910),
            hover,
        );
        assert_eq!(dwell.highlight, None);
        dwell.input(
            event(InputKind::Down(Button::Right), (0, 0), now, 5000),
            hover,
        );
        dwell.input(event(InputKind::Move, (50, 0), now, 5040), hover);
        dwell.input(
            event(InputKind::Up(Button::Right), (50, 0), now, 5080),
            hover,
        );
        assert_eq!(dwell.highlight, None);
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
        assert_eq!(
            slow.input(event(InputKind::Up(Button::Left), (0, 0), now, 720)),
            None
        );

        let mut far = DoubleClick::new(Duration::from_millis(500), (4, 4));
        far.input(event(InputKind::Down(Button::Left), (0, 0), now, 0));
        far.input(event(InputKind::Up(Button::Left), (0, 0), now, 10));
        far.input(event(InputKind::Down(Button::Left), (9, 0), now, 100));
        assert_eq!(
            far.input(event(InputKind::Up(Button::Left), (9, 0), now, 120)),
            None
        );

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
