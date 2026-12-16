//! Pure coordinate math for walkthroughs.
//!
//! Every [`Rect`] and [`Point`] here is in physical pixels in virtual-desktop
//! space (negative to the left of or above the primary monitor), except where
//! a function says otherwise: model image pixels go in to [`image_to_desktop`]
//! and per-monitor frames come out of [`frames`] in monitor-local pixels.

use super::{Beacon, ExpectedAction, Grounding, WalkFrame, WalkHighlight};
use crate::platform::{Button, InputKind, Monitor, Point, Rect};
use std::time::{Duration, Instant};

/// Maps a bounding box in image pixels (`[x1, y1, x2, y2]`, origin top-left) to
/// desktop pixels. `origin` is the captured region's desktop rect and `png` is
/// the size of the image that was sent to the model.
///
/// Values past the image by more than 2 px reject the box; smaller
/// overshoots are clamped.
pub fn image_to_desktop(b: [f64; 4], origin: Rect, png: (u32, u32)) -> Option<Rect> {
    let (pw, ph) = (f64::from(png.0), f64::from(png.1));
    if png.0 == 0 || png.1 == 0 || origin.w <= 0 || origin.h <= 0 || !b.iter().all(|v| v.is_finite()) {
        return None;
    }
    let [x1, y1, x2, y2] = b;
    if x2 <= x1 || y2 <= y1 {
        return None;
    }
    let slack = 2.0;
    if x1 < -slack || y1 < -slack || x2 > pw + slack || y2 > ph + slack {
        return None;
    }
    let (x1, y1, x2, y2) = (x1.max(0.), y1.max(0.), x2.min(pw), y2.min(ph));
    if x2 <= x1 || y2 <= y1 {
        return None;
    }
    let (sx, sy) = (f64::from(origin.w) / pw, f64::from(origin.h) / ph);
    Some(Rect {
        x: origin.x + (x1 * sx).floor() as i32,
        y: origin.y + (y1 * sy).floor() as i32,
        w: (((x2 - x1) * sx).ceil() as i32).max(1),
        h: (((y2 - y1) * sy).ceil() as i32).max(1),
    })
}

/// Why a candidate target is not shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    TooSmall,
    TooLarge,
    Offscreen,
}

/// Area covered by the union of `rects`.
fn union_area(rects: &[Rect]) -> i64 {
    let mut xs: Vec<i32> = rects.iter().flat_map(|r| [r.x, r.right()]).collect();
    xs.sort_unstable();
    xs.dedup();
    xs.windows(2)
        .map(|pair| {
            let (x0, x1) = (pair[0], pair[1]);
            let mut spans: Vec<(i32, i32)> = rects
                .iter()
                .filter(|r| r.x <= x0 && r.right() >= x1)
                .map(|r| (r.y, r.bottom()))
                .collect();
            spans.sort_unstable();
            let (mut covered, mut end) = (0i64, i32::MIN);
            for (start, stop) in spans {
                let start = start.max(end);
                if stop > start {
                    covered += i64::from(stop) - i64::from(start);
                }
                end = end.max(stop);
            }
            i64::from(x1 - x0) * covered
        })
        .sum()
}

/// Validates a candidate target before it is ever shown, returning it clamped
/// to the monitor it mostly sits on.
///
/// - `TooSmall`: under 4 px on a side.
/// - `TooLarge` (raw vision boxes only): over a quarter of the largest visible frame.
/// - `Offscreen`: under half of it lies on a monitor inside a visible app window.
pub fn validate_target(
    rect: Rect,
    visible: &[Rect],
    monitors: &[Rect],
    grounding: Grounding,
) -> Result<Rect, Invalid> {
    if rect.w < 4 || rect.h < 4 {
        return Err(Invalid::TooSmall);
    }
    if grounding == Grounding::Vision {
        let largest = visible.iter().map(|frame| frame.area()).max().unwrap_or(0);
        if largest > 0 && rect.area() * 4 > largest {
            return Err(Invalid::TooLarge);
        }
    }
    let shown: Vec<Rect> = visible
        .iter()
        .flat_map(|frame| monitors.iter().filter_map(|monitor| frame.intersection(*monitor)))
        .filter_map(|piece| piece.intersection(rect))
        .collect();
    if (union_area(&shown) as f64) / (rect.area() as f64) < 0.5 {
        return Err(Invalid::Offscreen);
    }
    monitors
        .iter()
        .filter_map(|monitor| rect.intersection(*monitor))
        .max_by_key(|piece| piece.area())
        .ok_or(Invalid::Offscreen)
}

/// Splits one target (and an optional pointer beacon) into one frame per
/// monitor, in monitor-local physical pixels. Every monitor gets a frame so a
/// highlight that left a monitor is cleared there; `visible` is true only on
/// monitors that draw part of the target. `index` is the zero-based step.
///
/// The beacon is drawn only on the monitor holding the target's center, from
/// the pointer (or the nearest point of that monitor's edge when the pointer
/// is on another monitor) to the target's top-left corner on that monitor.
#[allow(clippy::too_many_arguments)]
pub fn frames(
    monitors: &[Monitor],
    target: Option<Rect>,
    pointer: Option<Point>,
    index: usize,
    pulse: bool,
    walk: u64,
    revision: u32,
    frame: u32,
) -> Vec<(usize, WalkFrame)> {
    let anchor = target.and_then(|rect| {
        let center = rect.center();
        monitors.iter().position(|m| m.bounds.contains(center.0, center.1))
    });
    monitors
        .iter()
        .enumerate()
        .map(|(i, monitor)| {
            let bounds = monitor.bounds;
            let local = |rect: Rect| rect.translated(-bounds.x, -bounds.y);
            let shown = target.and_then(|rect| rect.intersection(bounds));
            let beacon = match (anchor == Some(i), shown, pointer) {
                (true, Some(shown), Some(pointer)) => {
                    let from = (
                        pointer.0.clamp(bounds.x, bounds.right() - 1),
                        pointer.1.clamp(bounds.y, bounds.bottom() - 1),
                    );
                    Some(Beacon {
                        from: (from.0 - bounds.x, from.1 - bounds.y),
                        to: (shown.x - bounds.x, shown.y - bounds.y),
                    })
                }
                _ => None,
            };
            (
                i,
                WalkFrame {
                    walk,
                    revision,
                    frame,
                    monitor: bounds,
                    visible: shown.is_some(),
                    highlight: shown.map(|shown| WalkHighlight {
                        rect: local(shown),
                        index,
                        pulse,
                    }),
                    beacon,
                },
            )
        })
        .collect()
}

pub fn inflate(rect: Rect, by: i32) -> Rect {
    Rect {
        x: rect.x - by,
        y: rect.y - by,
        w: rect.w + 2 * by,
        h: rect.h + 2 * by,
    }
}

/// Intersection over union of two rects (0 when they do not touch).
pub fn iou(a: Rect, b: Rect) -> f64 {
    let Some(shared) = a.intersection(b) else {
        return 0.;
    };
    let shared = shared.area() as f64;
    shared / (a.area() as f64 + b.area() as f64 - shared)
}

/// How far a click may miss the target and still count: 4 DIP, in physical pixels.
pub fn slop(scale: f64) -> i32 {
    (4. * scale).ceil() as i32
}

/// What a global input event means for the current step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputVerdict {
    /// The person did what the step asked.
    UserAction,
    /// A click in the source app, away from the target.
    OffTarget,
    /// The wheel moved something in the source app (matters for vision targets).
    Scrolled,
    Ignore,
}

/// The pointer history [`classify_input`] needs between events.
#[derive(Clone, Copy, Debug, Default)]
pub struct InputTracker {
    /// The last button press: button, point, and whether the source app was in the foreground.
    down: Option<(Button, Point, bool)>,
    /// The last click that could start a double-click.
    click: Option<(Instant, Point)>,
}

impl InputTracker {
    /// A mouse button is down: a drag or a click is still going on.
    pub fn pressed(&self) -> bool {
        self.down.is_some()
    }
}

/// What the actor knows about one event when classifying it.
#[derive(Clone, Copy, Debug)]
pub struct InputFacts {
    /// The current target, in desktop pixels.
    pub target: Rect,
    pub action: ExpectedAction,
    /// The target monitor's DPI scale.
    pub scale: f64,
    /// For a press: the source app owns the foreground.
    pub source_foreground: bool,
    /// The event's point is inside the source app's visible windows.
    pub in_app: bool,
    /// The event's point is on the coach card.
    pub in_coach: bool,
    /// For Enter or Tab: UI Automation reports the focused element is the target.
    pub focus_is_target: bool,
    /// The OS double-click interval and maximum pointer travel between clicks.
    pub double_click: (Duration, Point),
}

/// Maps one non-move input event to a verdict. A press only counts when it and
/// its release both land on the target (inflated by [`slop`]) and the source
/// app owned the foreground at press time, so a drag onto the target or a
/// click that merely happened over it never advances.
pub fn classify_input(
    tracker: &mut InputTracker,
    kind: InputKind,
    point: Point,
    at: Instant,
    facts: &InputFacts,
) -> InputVerdict {
    let hit = inflate(facts.target, slop(facts.scale));
    let on_target = |p: Point| hit.contains(p.0, p.1);
    match kind {
        InputKind::Down(button) => {
            tracker.down = Some((button, point, facts.source_foreground));
            InputVerdict::Ignore
        }
        InputKind::Up(button) => {
            let Some((down_button, down, foreground)) = tracker.down.take() else {
                return InputVerdict::Ignore;
            };
            if down_button != button || facts.action == ExpectedAction::Observe {
                return InputVerdict::Ignore;
            }
            if on_target(point) {
                if !(on_target(down) && foreground) {
                    return InputVerdict::Ignore;
                }
                return match (facts.action, button) {
                    // A select step's drag starts and ends inside the text area;
                    // settling then checks that something is really highlighted.
                    (ExpectedAction::Click | ExpectedAction::Select, Button::Left)
                    | (ExpectedAction::RightClick, Button::Right) => InputVerdict::UserAction,
                    (ExpectedAction::DoubleClick, Button::Left) => {
                        let (interval, (slop_x, slop_y)) = facts.double_click;
                        let second = tracker.click.take().is_some_and(|(first, spot)| {
                            at.saturating_duration_since(first) <= interval
                                && (point.0 - spot.0).abs() <= slop_x
                                && (point.1 - spot.1).abs() <= slop_y
                        });
                        if second {
                            InputVerdict::UserAction
                        } else {
                            tracker.click = Some((at, point));
                            InputVerdict::Ignore
                        }
                    }
                    _ => InputVerdict::Ignore,
                };
            }
            tracker.click = None;
            if facts.in_app && !facts.in_coach {
                InputVerdict::OffTarget
            } else {
                InputVerdict::Ignore
            }
        }
        InputKind::Wheel => {
            if !facts.in_app || facts.in_coach {
                InputVerdict::Ignore
            } else if facts.action == ExpectedAction::Scroll && on_target(point) {
                InputVerdict::UserAction
            } else {
                InputVerdict::Scrolled
            }
        }
        InputKind::Commit => {
            if facts.action == ExpectedAction::Type && facts.focus_is_target {
                InputVerdict::UserAction
            } else {
                InputVerdict::Ignore
            }
        }
        InputKind::Move | InputKind::Escape | InputKind::Key => InputVerdict::Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_boxes_scale_into_a_negative_origin_desktop_region() {
        let origin = Rect::new(-1920, 100, 1920, 1080);
        let rect = image_to_desktop([10., 20., 110., 70.], origin, (960, 540)).unwrap();
        assert_eq!(rect, Rect::new(-1900, 140, 200, 100));
        // Fractional edges grow outward: the floor of the start and the ceil of the size.
        let rect = image_to_desktop([10.5, 20.5, 11.5, 21.5], origin, (960, 540)).unwrap();
        assert_eq!(rect, Rect::new(-1899, 141, 2, 2));
    }

    #[test]
    fn bad_boxes_are_rejected_and_small_overshoot_is_clamped() {
        let origin = Rect::new(0, 0, 960, 540);
        let png = (960, 540);
        assert!(image_to_desktop([50., 50., 50., 90.], origin, png).is_none());
        assert!(image_to_desktop([90., 90., 50., 50.], origin, png).is_none());
        assert!(image_to_desktop([0., 0., 1000., 100.], origin, png).is_none());
        assert!(image_to_desktop([-5., 0., 100., 100.], origin, png).is_none());
        assert!(image_to_desktop([f64::NAN, 0., 100., 100.], origin, png).is_none());
        assert!(image_to_desktop([0., 0., 100., 100.], origin, (0, 0)).is_none());
        let clamped = image_to_desktop([-1., 0., 961., 100.], origin, png).unwrap();
        assert_eq!(clamped, Rect::new(0, 0, 960, 100));
    }

    const MONITORS: [Rect; 2] = [Rect::new(-1920, 0, 1920, 1080), Rect::new(0, 0, 1920, 1080)];

    #[test]
    fn targets_that_are_tiny_huge_or_offscreen_are_not_shown() {
        let window = [Rect::new(100, 100, 800, 600)];
        let ok = Rect::new(200, 200, 80, 30);
        assert_eq!(validate_target(ok, &window, &MONITORS, Grounding::Uia), Ok(ok));
        assert_eq!(
            validate_target(Rect::new(200, 200, 3, 30), &window, &MONITORS, Grounding::Uia),
            Err(Invalid::TooSmall)
        );
        let big = Rect::new(120, 120, 500, 400);
        assert_eq!(
            validate_target(big, &window, &MONITORS, Grounding::Vision),
            Err(Invalid::TooLarge)
        );
        // The same box is fine when UI Automation found it.
        assert_eq!(validate_target(big, &window, &MONITORS, Grounding::Uia), Ok(big));
        // Outside every visible window, or past the desktop edge.
        assert_eq!(
            validate_target(Rect::new(1000, 200, 80, 30), &window, &MONITORS, Grounding::Uia),
            Err(Invalid::Offscreen)
        );
        let edge = [Rect::new(1800, 100, 400, 400)];
        assert_eq!(
            validate_target(Rect::new(1900, 200, 100, 30), &edge, &MONITORS, Grounding::Uia),
            Err(Invalid::Offscreen)
        );
        assert_eq!(
            validate_target(ok, &[], &MONITORS, Grounding::Uia),
            Err(Invalid::Offscreen)
        );
    }

    #[test]
    fn a_mostly_visible_target_is_clamped_to_its_monitor() {
        let window = [Rect::new(1700, 100, 600, 400)];
        let target = Rect::new(1840, 200, 100, 30);
        // 80 of 100 px are on the monitor: kept, and clamped to it.
        assert_eq!(
            validate_target(target, &window, &MONITORS, Grounding::Uia),
            Ok(Rect::new(1840, 200, 80, 30))
        );
    }

    #[test]
    fn union_area_does_not_double_count_overlaps() {
        let rects = [Rect::new(0, 0, 10, 10), Rect::new(5, 5, 10, 10)];
        assert_eq!(union_area(&rects), 175);
        assert_eq!(union_area(&[]), 0);
    }

    fn two_monitors() -> Vec<Monitor> {
        MONITORS
            .iter()
            .map(|bounds| Monitor {
                bounds: *bounds,
                work: *bounds,
                scale: 1.,
            })
            .collect()
    }

    #[test]
    fn a_small_window_box_maps_back() {
        // A 1000x700 window at a negative origin is sent as 1092x756, and the
        // model answers in the sent picture's pixels.
        let window = Rect::new(-1500, 200, 1000, 700);
        let sent = crate::platform::frame::vision_size(1000, 700, 1344);
        assert_eq!(sent, (1092, 756));
        let rect = image_to_desktop([984., 58., 1046., 80.], window, sent).unwrap();
        let center = rect.center();
        assert!((center.0 + 570).abs() <= 4 && (center.1 - 264).abs() <= 4, "{center:?}");
    }

    #[test]
    fn frames_stay_physical_on_mixed_scales() {
        let monitors = [
            Monitor { bounds: Rect::new(-1920, 0, 1920, 1080), work: Rect::new(-1920, 0, 1920, 1080), scale: 1.0 },
            Monitor { bounds: Rect::new(0, 0, 2560, 1600), work: Rect::new(0, 0, 2560, 1600), scale: 1.5 },
            Monitor { bounds: Rect::new(0, -1080, 1920, 1080), work: Rect::new(0, -1080, 1920, 1080), scale: 1.25 },
        ];
        for (target, monitor, local) in [
            (Rect::new(-1800, 100, 200, 40), 0, Rect::new(120, 100, 200, 40)),
            (Rect::new(1000, 500, 300, 50), 1, Rect::new(1000, 500, 300, 50)),
            (Rect::new(100, -900, 80, 30), 2, Rect::new(100, 180, 80, 30)),
        ] {
            let out = frames(&monitors, Some(target), None, 0, false, 1, 1, 1);
            assert_eq!(out.len(), 3);
            for (index, frame) in &out {
                if *index == monitor {
                    assert_eq!(frame.highlight.unwrap().rect, local, "monitor {index}");
                } else {
                    assert!(!frame.visible && frame.highlight.is_none(), "monitor {index}");
                }
            }
        }
    }

    #[test]
    fn a_target_spanning_the_seam_draws_on_both_monitors_with_one_beacon() {
        let monitors = two_monitors();
        let target = Rect::new(-100, 100, 300, 50);
        let out = frames(&monitors, Some(target), Some((500, 500)), 2, false, 7, 3, 9);
        assert_eq!(out.len(), 2);
        let (_, left) = &out[0];
        let (_, primary) = &out[1];
        assert!(left.visible && primary.visible);
        assert_eq!(left.highlight.unwrap().rect, Rect::new(1820, 100, 100, 50));
        assert_eq!(primary.highlight.unwrap().rect, Rect::new(0, 100, 200, 50));
        assert_eq!(primary.highlight.unwrap().index, 2);
        assert_eq!((primary.walk, primary.revision, primary.frame), (7, 3, 9));
        assert_eq!(left.monitor, MONITORS[0]);
        // The target's center (50, 125) is on the primary monitor.
        assert!(left.beacon.is_none());
        assert_eq!(
            primary.beacon,
            Some(Beacon {
                from: (500, 500),
                to: (0, 100)
            })
        );
    }

    #[test]
    fn the_beacon_starts_at_the_nearest_edge_when_the_pointer_is_on_another_monitor() {
        let monitors = two_monitors();
        let target = Rect::new(300, 100, 80, 30);
        let out = frames(&monitors, Some(target), Some((-500, 2000)), 0, true, 1, 1, 1);
        assert!(!out[0].1.visible);
        assert!(out[0].1.highlight.is_none());
        let beacon = out[1].1.beacon.unwrap();
        assert_eq!(beacon.from, (0, 1079));
        assert_eq!(beacon.to, (300, 100));
        assert!(out[1].1.highlight.unwrap().pulse);
    }

    #[test]
    fn hiding_clears_every_monitor() {
        let out = frames(&two_monitors(), None, Some((5, 5)), 0, false, 1, 4, 5);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|(_, f)| !f.visible && f.highlight.is_none() && f.beacon.is_none()));
    }

    #[test]
    fn iou_and_inflate() {
        let a = Rect::new(0, 0, 10, 10);
        assert_eq!(iou(a, a), 1.);
        assert_eq!(iou(a, Rect::new(20, 20, 5, 5)), 0.);
        assert!((iou(a, Rect::new(5, 0, 10, 10)) - 50. / 150.).abs() < 1e-9);
        assert_eq!(inflate(a, 3), Rect::new(-3, -3, 16, 16));
        assert_eq!(slop(1.5), 6);
        assert_eq!(slop(1.), 4);
    }

    fn facts(action: ExpectedAction) -> InputFacts {
        InputFacts {
            target: Rect::new(100, 100, 50, 20),
            action,
            scale: 1.5,
            source_foreground: true,
            in_app: true,
            in_coach: false,
            focus_is_target: false,
            double_click: (Duration::from_millis(500), (4, 4)),
        }
    }

    fn click(
        tracker: &mut InputTracker,
        button: Button,
        down: Point,
        up: Point,
        facts: &InputFacts,
        at: Instant,
    ) -> InputVerdict {
        classify_input(tracker, InputKind::Down(button), down, at, facts);
        classify_input(tracker, InputKind::Up(button), up, at, facts)
    }

    #[test]
    fn a_click_must_start_and_end_on_the_target() {
        let (mut tracker, now) = (InputTracker::default(), Instant::now());
        let facts = facts(ExpectedAction::Click);
        let left = Button::Left;
        assert_eq!(click(&mut tracker, left, (110, 110), (112, 111), &facts, now), InputVerdict::UserAction);
        // Pressed outside, released inside: a drag, not a click.
        assert_eq!(click(&mut tracker, left, (10, 10), (110, 110), &facts, now), InputVerdict::Ignore);
        // Pressed inside, released far away: off target, not an action.
        assert_eq!(click(&mut tracker, left, (110, 110), (400, 400), &facts, now), InputVerdict::OffTarget);
        // A release with no press is ignored.
        assert_eq!(
            classify_input(&mut tracker, InputKind::Up(left), (110, 110), now, &facts),
            InputVerdict::Ignore
        );
        // The wrong button never completes a left-click step.
        assert_eq!(click(&mut tracker, Button::Right, (110, 110), (110, 110), &facts, now), InputVerdict::Ignore);
    }

    #[test]
    fn a_drag_in_progress_does_not_finish_selecting() {
        // While a button is down the actor does not probe the control, so a
        // selection that is still being dragged out never counts.
        let (mut tracker, now) = (InputTracker::default(), Instant::now());
        let facts = facts(ExpectedAction::Select);
        assert!(!tracker.pressed());
        classify_input(&mut tracker, InputKind::Down(Button::Left), (110, 110), now, &facts);
        assert!(tracker.pressed());
        classify_input(&mut tracker, InputKind::Up(Button::Left), (140, 110), now, &facts);
        assert!(!tracker.pressed());
    }

    #[test]
    fn the_hit_area_grows_by_four_dip_at_the_monitors_scale() {
        let (mut tracker, now) = (InputTracker::default(), Instant::now());
        let facts = facts(ExpectedAction::Click);
        // Target is x 100..150; at 1.5x the slop is 6 px.
        assert_eq!(click(&mut tracker, Button::Left, (94, 110), (94, 110), &facts, now), InputVerdict::UserAction);
        assert_eq!(click(&mut tracker, Button::Left, (93, 110), (93, 110), &facts, now), InputVerdict::OffTarget);
        assert_eq!(click(&mut tracker, Button::Left, (155, 110), (155, 110), &facts, now), InputVerdict::UserAction);
        assert_eq!(click(&mut tracker, Button::Left, (156, 110), (156, 110), &facts, now), InputVerdict::OffTarget);
    }

    #[test]
    fn a_click_needs_the_source_app_in_the_foreground_and_not_on_the_coach() {
        let (mut tracker, now) = (InputTracker::default(), Instant::now());
        let mut facts = facts(ExpectedAction::Click);
        facts.source_foreground = false;
        assert_eq!(click(&mut tracker, Button::Left, (110, 110), (110, 110), &facts, now), InputVerdict::Ignore);
        facts.source_foreground = true;
        facts.in_coach = true;
        assert_eq!(click(&mut tracker, Button::Left, (400, 400), (400, 400), &facts, now), InputVerdict::Ignore);
        facts.in_coach = false;
        facts.in_app = false;
        assert_eq!(click(&mut tracker, Button::Left, (400, 400), (400, 400), &facts, now), InputVerdict::Ignore);
    }

    #[test]
    fn right_click_steps_need_the_right_button() {
        let (mut tracker, now) = (InputTracker::default(), Instant::now());
        let facts = facts(ExpectedAction::RightClick);
        assert_eq!(click(&mut tracker, Button::Right, (110, 110), (110, 110), &facts, now), InputVerdict::UserAction);
        assert_eq!(click(&mut tracker, Button::Left, (110, 110), (110, 110), &facts, now), InputVerdict::Ignore);
    }

    #[test]
    fn a_double_click_needs_two_clicks_within_the_interval_and_slop() {
        let (mut tracker, start) = (InputTracker::default(), Instant::now());
        let facts = facts(ExpectedAction::DoubleClick);
        let left = Button::Left;
        let at = |ms: u64| start + Duration::from_millis(ms);
        assert_eq!(click(&mut tracker, left, (110, 110), (110, 110), &facts, at(0)), InputVerdict::Ignore);
        assert_eq!(click(&mut tracker, left, (112, 111), (112, 111), &facts, at(300)), InputVerdict::UserAction);
        // Too slow: the second click only starts a new pair.
        assert_eq!(click(&mut tracker, left, (110, 110), (110, 110), &facts, at(2000)), InputVerdict::Ignore);
        assert_eq!(click(&mut tracker, left, (110, 110), (110, 110), &facts, at(3000)), InputVerdict::Ignore);
        assert_eq!(click(&mut tracker, left, (110, 110), (110, 110), &facts, at(3200)), InputVerdict::UserAction);
        // Too far apart.
        assert_eq!(click(&mut tracker, left, (101, 101), (101, 101), &facts, at(5000)), InputVerdict::Ignore);
        assert_eq!(click(&mut tracker, left, (140, 110), (140, 110), &facts, at(5100)), InputVerdict::Ignore);
    }

    #[test]
    fn the_wheel_completes_scroll_steps_and_otherwise_reports_scrolling() {
        let (mut tracker, now) = (InputTracker::default(), Instant::now());
        let verdict = |tracker: &mut InputTracker, facts: &InputFacts, point: Point| {
            classify_input(tracker, InputKind::Wheel, point, now, facts)
        };
        let scroll = facts(ExpectedAction::Scroll);
        assert_eq!(verdict(&mut tracker, &scroll, (110, 110)), InputVerdict::UserAction);
        assert_eq!(verdict(&mut tracker, &scroll, (900, 900)), InputVerdict::Scrolled);
        let click_step = facts(ExpectedAction::Click);
        assert_eq!(verdict(&mut tracker, &click_step, (110, 110)), InputVerdict::Scrolled);
        let mut outside = click_step;
        outside.in_app = false;
        assert_eq!(verdict(&mut tracker, &outside, (110, 110)), InputVerdict::Ignore);
    }

    #[test]
    fn enter_or_tab_completes_type_steps_only_in_the_target_field() {
        let (mut tracker, now) = (InputTracker::default(), Instant::now());
        let mut typing = facts(ExpectedAction::Type);
        let commit = |tracker: &mut InputTracker, facts: &InputFacts| {
            classify_input(tracker, InputKind::Commit, (0, 0), now, facts)
        };
        assert_eq!(commit(&mut tracker, &typing), InputVerdict::Ignore);
        typing.focus_is_target = true;
        assert_eq!(commit(&mut tracker, &typing), InputVerdict::UserAction);
        let mut other = facts(ExpectedAction::Click);
        other.focus_is_target = true;
        assert_eq!(commit(&mut tracker, &other), InputVerdict::Ignore);
    }

    #[test]
    fn observe_steps_complete_only_through_next() {
        let (mut tracker, now) = (InputTracker::default(), Instant::now());
        let observe = facts(ExpectedAction::Observe);
        assert_eq!(click(&mut tracker, Button::Left, (110, 110), (110, 110), &observe, now), InputVerdict::Ignore);
        assert_eq!(click(&mut tracker, Button::Left, (400, 400), (400, 400), &observe, now), InputVerdict::Ignore);
    }

    #[test]
    fn a_select_step_counts_a_drag_inside_the_text_area() {
        let (mut tracker, now) = (InputTracker::default(), Instant::now());
        let select = facts(ExpectedAction::Select);
        assert_eq!(click(&mut tracker, Button::Left, (102, 105), (145, 112), &select, now), InputVerdict::UserAction);
        // A drag that leaves the text area is not this step's action.
        assert_eq!(click(&mut tracker, Button::Left, (102, 105), (400, 400), &select, now), InputVerdict::OffTarget);
        assert_eq!(click(&mut tracker, Button::Right, (110, 110), (110, 110), &select, now), InputVerdict::Ignore);
    }
}
