//! The interaction state machine. It is the single source of truth for which
//! gesture is in charge, so global gestures never collide:
//!
//! ```text
//!            hover dwell                 pick an action
//!   Idle ───────────────▶ HoverPeek ─────────────────────┐
//!    │ ▲ ◀── leave / Esc ──┘ │ double-click empty          ▼
//!    │ │                     ▼                        Analyzing ──▶ DecisionPending
//!    │ └──── Esc / tiny ── SnapSelecting ── release ──▶   │  ▲          │ approve → run
//!    └── double-click empty / snip hotkey ──▲              │  └ result ─┘ dismiss / Esc / done → Idle
//!                                                          └── failure → Idle (+ notice)
//! ```
//!
//! [`Machine::step`] is pure: it returns [`Effect`]s for the app layer to run
//! after the state lock is released.

use crate::platform::{Point, Rect};
use serde::Serialize;
use std::time::{Duration, Instant};

/// Snap Mode gives up after this long without a completed selection.
pub const SNAP_TIMEOUT: Duration = Duration::from_secs(60);
/// The smallest selection, in pixels per side, that counts as a region.
pub const MIN_REGION: i32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Idle,
    HoverPeek,
    SnapSelecting,
    Analyzing,
    DecisionPending,
}

/// Where a result is shown: the compact card that follows the pointer, or
/// the full panel for flows that need editing (calendar, guide, tool plans).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Surface {
    Card,
    Panel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Cursor mode was switched on or off.
    CursorMode(bool),
    /// The pointer rested on something with suggestions (peek content is ready).
    Hovered,
    /// The pointer left the peek and its corridor, or the target changed.
    HoverEnded,
    /// A double-click landed on empty, non-interactive space.
    EmptyDoubleClick,
    /// The snip hotkey, tray item or deep link asked for Snap Mode.
    SnapRequested,
    PointerDown(Point),
    PointerMoved(Point),
    PointerUp(Point),
    Escape,
    /// The user picked a suggestion in the peek.
    ActionChosen,
    CalendarSuggested { generation: u64 },
    /// A hotkey, tray item or deep link asked to capture into a surface.
    CaptureRequested(Surface),
    /// Analysis for `session` produced something to show.
    Ready { session: u64, surface: Surface },
    /// Work for `session` failed.
    Failed { session: u64 },
    /// The user approved the pending action for `session`.
    Approved { session: u64 },
    /// The approved action for `session` finished.
    Finished { session: u64 },
    /// The approved action for `session` stopped but its result stays up.
    Settled { session: u64 },
    /// Move the result for `session` from the card into the panel.
    Expand { session: u64 },
    /// The user dismissed `session`.
    Dismissed { session: u64 },
    Tick(Instant),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Show (or refresh) the peek for the latest hover observation.
    ShowPeek,
    HidePeek,
    EnterSnap,
    /// The selection rectangle changed (virtual-desktop pixels).
    SnapRect(Rect),
    ExitSnap,
    /// Capture and analyze `rect` for `session`, anchoring the card at `anchor`.
    CaptureRegion { session: u64, rect: Rect, anchor: Point },
    /// Start a hotkey/tray capture for `session` into `surface`.
    Begin { session: u64, surface: Surface },
    /// Turn the hover observation into `session` and run the chosen action.
    AnalyzeHover { session: u64 },
    AnalyzeCalendar { session: u64, generation: u64 },
    Show { session: u64, surface: Surface },
    /// Start or stop the card following the pointer.
    Track(bool),
    /// Stop work for `session` and forget it.
    Cancel { session: u64 },
    /// Hide the card, panel and overlays.
    HideSurfaces,
    /// Tell the webviews the phase changed.
    Publish,
}

#[derive(Clone, Copy, Debug)]
struct Snap {
    started: Instant,
    origin: Option<Point>,
}

#[derive(Debug)]
pub struct Machine {
    phase: Phase,
    surface: Surface,
    running: bool,
    session: u64,
    cursor_mode: bool,
    snap: Option<Snap>,
}

/// A read-only view for gesture gating and the webviews.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Snapshot {
    pub phase: Phase,
    pub surface: Surface,
    pub running: bool,
    pub session: u64,
    pub cursor_mode: bool,
}

impl Snapshot {
    /// Hover suggestions may appear.
    pub fn hover_allowed(&self) -> bool {
        self.cursor_mode && matches!(self.phase, Phase::Idle | Phase::HoverPeek)
    }

    /// A double-click on empty space may start Snap Mode.
    pub fn snap_gesture_allowed(&self) -> bool {
        self.hover_allowed()
    }
}

impl Default for Machine {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            surface: Surface::Card,
            running: false,
            session: 0,
            cursor_mode: false,
            snap: None,
        }
    }
}

impl Machine {
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            phase: self.phase,
            surface: self.surface,
            running: self.running,
            session: self.session,
            cursor_mode: self.cursor_mode,
        }
    }

    fn begin(&mut self, phase: Phase) -> u64 {
        self.session += 1;
        self.phase = phase;
        self.running = false;
        self.surface = Surface::Card;
        self.session
    }

    fn idle(&mut self) {
        self.phase = Phase::Idle;
        self.running = false;
        self.snap = None;
    }

    fn enter_snap(&mut self, now: Instant) -> Vec<Effect> {
        self.begin(Phase::SnapSelecting);
        self.snap = Some(Snap {
            started: now,
            origin: None,
        });
        vec![Effect::EnterSnap, Effect::Publish]
    }

    /// The current session may be replaced by an explicit request (a hotkey),
    /// unless an approved action is still running.
    fn replaceable(&self) -> bool {
        !self.running
    }

    pub fn step(&mut self, event: Event, now: Instant) -> Vec<Effect> {
        use Effect::*;
        let current = self.session;
        let mine = |session: u64| session == current;
        if let Event::CursorMode(on) = event {
            self.cursor_mode = on;
            return if !on && self.phase == Phase::HoverPeek {
                self.idle();
                vec![HidePeek, Publish]
            } else {
                vec![Publish]
            };
        }
        match (self.phase, event) {
            (Phase::Idle | Phase::HoverPeek, Event::CalendarSuggested { generation }) if self.cursor_mode => {
                let session = self.begin(Phase::Analyzing);
                self.surface = Surface::Panel;
                vec![HidePeek, AnalyzeCalendar { session, generation }, Publish]
            }
            // ── Idle ──────────────────────────────────────────────────────
            (Phase::Idle, Event::Hovered) if self.cursor_mode => {
                self.phase = Phase::HoverPeek;
                vec![ShowPeek, Publish]
            }
            (Phase::Idle, Event::EmptyDoubleClick) if self.cursor_mode => self.enter_snap(now),
            (Phase::Idle, Event::SnapRequested) => self.enter_snap(now),
            (Phase::Idle, Event::CaptureRequested(surface)) => {
                let session = self.begin(Phase::Analyzing);
                self.surface = surface;
                vec![Begin { session, surface }, Publish]
            }

            // ── HoverPeek ─────────────────────────────────────────────────
            (Phase::HoverPeek, Event::Hovered) => vec![ShowPeek],
            (Phase::HoverPeek, Event::HoverEnded | Event::Escape) => {
                self.idle();
                vec![HidePeek, Publish]
            }
            (Phase::HoverPeek, Event::ActionChosen) => {
                let session = self.begin(Phase::Analyzing);
                vec![HidePeek, AnalyzeHover { session }, Publish]
            }
            (Phase::HoverPeek, Event::EmptyDoubleClick | Event::SnapRequested) => {
                let mut effects = vec![HidePeek];
                effects.extend(self.enter_snap(now));
                effects
            }
            (Phase::HoverPeek, Event::CaptureRequested(surface)) => {
                let session = self.begin(Phase::Analyzing);
                self.surface = surface;
                vec![HidePeek, Begin { session, surface }, Publish]
            }

            // ── SnapSelecting ─────────────────────────────────────────────
            (Phase::SnapSelecting, Event::PointerDown(point)) => {
                if let Some(snap) = &mut self.snap {
                    snap.origin = Some(point);
                }
                vec![SnapRect(Rect::from_corners(point, point))]
            }
            (Phase::SnapSelecting, Event::PointerMoved(point)) => {
                match self.snap.and_then(|snap| snap.origin) {
                    Some(origin) => vec![SnapRect(Rect::from_corners(origin, point))],
                    None => vec![],
                }
            }
            (Phase::SnapSelecting, Event::PointerUp(point)) => {
                let Some(origin) = self.snap.and_then(|snap| snap.origin) else {
                    return vec![];
                };
                let rect = Rect::from_corners(origin, point);
                if rect.w < MIN_REGION || rect.h < MIN_REGION {
                    self.idle();
                    return vec![ExitSnap, Publish];
                }
                self.snap = None;
                self.phase = Phase::Analyzing;
                self.surface = Surface::Card;
                vec![
                    ExitSnap,
                    CaptureRegion {
                        session: current,
                        rect,
                        anchor: point,
                    },
                    Publish,
                ]
            }
            (Phase::SnapSelecting, Event::Escape) => {
                self.idle();
                vec![ExitSnap, Publish]
            }
            (Phase::SnapSelecting, Event::Tick(at))
                if self
                    .snap
                    .is_some_and(|snap| at.duration_since(snap.started) >= SNAP_TIMEOUT) =>
            {
                self.idle();
                vec![ExitSnap, Publish]
            }

            // ── Analyzing ─────────────────────────────────────────────────
            (Phase::Analyzing, Event::Ready { session, surface }) if mine(session) => {
                self.phase = Phase::DecisionPending;
                self.surface = surface;
                vec![
                    Show { session, surface },
                    Track(surface == Surface::Card),
                    Publish,
                ]
            }
            (Phase::Analyzing, Event::Failed { session }) if mine(session) => {
                self.idle();
                vec![Track(false), HideSurfaces, Cancel { session }, Publish]
            }
            (Phase::Analyzing, Event::Escape) => {
                self.idle();
                vec![
                    Cancel { session: current },
                    Track(false),
                    HideSurfaces,
                    Publish,
                ]
            }
            (Phase::Analyzing, Event::Dismissed { session }) if mine(session) => {
                self.idle();
                vec![Cancel { session }, Track(false), HideSurfaces, Publish]
            }

            // ── DecisionPending ───────────────────────────────────────────
            (Phase::DecisionPending, Event::Approved { session }) if mine(session) => {
                self.running = true;
                vec![Publish]
            }
            (Phase::DecisionPending, Event::Finished { session }) if mine(session) => {
                self.idle();
                vec![Track(false), HideSurfaces, Cancel { session }, Publish]
            }
            (Phase::DecisionPending, Event::Failed { session } | Event::Settled { session })
                if mine(session) =>
            {
                // The result stays up so the user can read why and decide again.
                self.running = false;
                vec![Publish]
            }
            (Phase::DecisionPending, Event::Ready { session, surface }) if mine(session) => {
                let moved = surface != self.surface;
                self.surface = surface;
                if moved {
                    vec![
                        Track(surface == Surface::Card),
                        Show { session, surface },
                        Publish,
                    ]
                } else {
                    vec![]
                }
            }
            (Phase::DecisionPending, Event::Expand { session })
                if mine(session) && self.surface == Surface::Card =>
            {
                self.surface = Surface::Panel;
                vec![
                    Track(false),
                    Show {
                        session,
                        surface: Surface::Panel,
                    },
                    Publish,
                ]
            }
            (Phase::DecisionPending, Event::Escape) => {
                self.idle();
                vec![
                    Cancel { session: current },
                    Track(false),
                    HideSurfaces,
                    Publish,
                ]
            }
            (Phase::DecisionPending, Event::Dismissed { session }) if mine(session) => {
                self.idle();
                vec![Cancel { session }, Track(false), HideSurfaces, Publish]
            }
            (Phase::DecisionPending, Event::SnapRequested) if self.replaceable() => {
                let mut effects = vec![Cancel { session: current }, Track(false), HideSurfaces];
                effects.extend(self.enter_snap(now));
                effects
            }
            (Phase::DecisionPending | Phase::Analyzing, Event::CaptureRequested(surface))
                if self.replaceable() =>
            {
                let previous = current;
                let session = self.begin(Phase::Analyzing);
                self.surface = surface;
                vec![
                    Cancel { session: previous },
                    Track(false),
                    HideSurfaces,
                    Begin { session, surface },
                    Publish,
                ]
            }

            // Everything else (hover or double-clicks while busy, stale
            // sessions, pointer moves outside Snap Mode) is ignored.
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Effect::*, *};

    fn machine(cursor_mode: bool) -> (Machine, Instant) {
        let mut machine = Machine::default();
        let now = Instant::now();
        machine.step(Event::CursorMode(cursor_mode), now);
        (machine, now)
    }

    fn snap_to_card(machine: &mut Machine, now: Instant) -> u64 {
        machine.step(Event::SnapRequested, now);
        machine.step(Event::PointerDown((10, 10)), now);
        machine.step(Event::PointerUp((60, 40)), now);
        let session = machine.snapshot().session;
        machine.step(
            Event::Ready {
                session,
                surface: Surface::Card,
            },
            now,
        );
        session
    }

    #[test]
    fn a_confirmed_highlight_opens_one_review_and_cannot_replace_a_chosen_action() {
        let (mut on, now) = machine(true);
        on.step(Event::Hovered, now);
        let confirmed = Event::CalendarSuggested { generation: 17 };
        assert_eq!(on.step(confirmed, now), vec![HidePeek, AnalyzeCalendar { session: 1, generation: 17 }, Publish]);
        on.step(Event::Ready { session: 1, surface: Surface::Panel }, now);
        assert!(on.step(confirmed, now).is_empty());
        on.step(Event::Escape, now);
        on.step(Event::Hovered, now);
        on.step(Event::ActionChosen, now);
        assert!(on.step(confirmed, now).is_empty());
    }

    #[test]
    fn hover_peeks_only_in_cursor_mode() {
        let (mut off, now) = machine(false);
        assert!(off.step(Event::Hovered, now).is_empty());
        assert_eq!(off.snapshot().phase, Phase::Idle);

        let (mut on, now) = machine(true);
        assert_eq!(on.step(Event::Hovered, now), vec![ShowPeek, Publish]);
        assert_eq!(on.snapshot().phase, Phase::HoverPeek);
        assert_eq!(on.step(Event::HoverEnded, now), vec![HidePeek, Publish]);
        assert_eq!(on.snapshot().phase, Phase::Idle);
    }

    #[test]
    fn snap_release_captures_the_normalized_region() {
        let (mut machine, now) = machine(true);
        assert_eq!(
            machine.step(Event::EmptyDoubleClick, now),
            vec![EnterSnap, Publish]
        );
        let session = machine.snapshot().session;
        assert!(machine.step(Event::PointerMoved((5, 5)), now).is_empty());
        machine.step(Event::PointerDown((100, 80)), now);
        assert_eq!(
            machine.step(Event::PointerMoved((40, 120)), now),
            vec![SnapRect(Rect::new(40, 80, 60, 40))]
        );
        assert_eq!(
            machine.step(Event::PointerUp((40, 120)), now),
            vec![
                ExitSnap,
                CaptureRegion {
                    session,
                    rect: Rect::new(40, 80, 60, 40),
                    anchor: (40, 120)
                },
                Publish
            ]
        );
        assert_eq!(machine.snapshot().phase, Phase::Analyzing);
    }

    #[test]
    fn tiny_selections_escape_and_timeouts_leave_snap_mode() {
        let (mut machine, now) = machine(false);
        machine.step(Event::SnapRequested, now);
        machine.step(Event::PointerDown((10, 10)), now);
        assert_eq!(
            machine.step(Event::PointerUp((12, 30)), now),
            vec![ExitSnap, Publish]
        );
        assert_eq!(machine.snapshot().phase, Phase::Idle);

        machine.step(Event::SnapRequested, now);
        assert_eq!(machine.step(Event::Escape, now), vec![ExitSnap, Publish]);

        machine.step(Event::SnapRequested, now);
        assert!(machine.step(Event::Tick(now + Duration::from_secs(5)), now).is_empty());
        assert_eq!(
            machine.step(Event::Tick(now + SNAP_TIMEOUT), now),
            vec![ExitSnap, Publish]
        );
    }

    #[test]
    fn gestures_are_ignored_while_busy() {
        let (mut machine, now) = machine(true);
        machine.step(Event::SnapRequested, now);
        // Hover and a second double-click cannot interrupt a selection.
        assert!(machine.step(Event::Hovered, now).is_empty());
        assert!(machine.step(Event::EmptyDoubleClick, now).is_empty());
        assert!(
            machine
                .step(Event::CaptureRequested(Surface::Panel), now)
                .is_empty()
        );
        machine.step(Event::PointerDown((0, 0)), now);
        machine.step(Event::PointerUp((50, 50)), now);
        assert_eq!(machine.snapshot().phase, Phase::Analyzing);
        assert!(machine.step(Event::Hovered, now).is_empty());
        assert!(machine.step(Event::EmptyDoubleClick, now).is_empty());
        assert!(machine.step(Event::PointerMoved((9, 9)), now).is_empty());
        assert!(!machine.snapshot().hover_allowed());
    }

    #[test]
    fn stale_sessions_cannot_move_the_machine() {
        let (mut machine, now) = machine(true);
        let session = snap_to_card(&mut machine, now);
        assert!(
            machine
                .step(Event::Dismissed { session: session - 1 }, now)
                .is_empty()
        );
        assert!(
            machine
                .step(Event::Failed { session: session + 1 }, now)
                .is_empty()
        );
        assert_eq!(machine.snapshot().phase, Phase::DecisionPending);
    }

    #[test]
    fn results_show_on_the_card_and_follow_the_pointer_until_decided() {
        let (mut machine, now) = machine(true);
        machine.step(Event::SnapRequested, now);
        machine.step(Event::PointerDown((10, 10)), now);
        machine.step(Event::PointerUp((60, 40)), now);
        let session = machine.snapshot().session;
        assert_eq!(
            machine.step(
                Event::Ready {
                    session,
                    surface: Surface::Card
                },
                now
            ),
            vec![
                Show {
                    session,
                    surface: Surface::Card
                },
                Track(true),
                Publish
            ]
        );
        assert_eq!(machine.step(Event::Approved { session }, now), vec![Publish]);
        assert!(machine.snapshot().running);
        assert_eq!(
            machine.step(Event::Finished { session }, now),
            vec![Track(false), HideSurfaces, Cancel { session }, Publish]
        );
        assert_eq!(machine.snapshot().phase, Phase::Idle);
    }

    #[test]
    fn expanding_moves_the_card_into_the_panel_and_stops_tracking() {
        let (mut machine, now) = machine(true);
        let session = snap_to_card(&mut machine, now);
        assert_eq!(
            machine.step(Event::Expand { session }, now),
            vec![
                Track(false),
                Show {
                    session,
                    surface: Surface::Panel
                },
                Publish
            ]
        );
        assert!(machine.step(Event::Expand { session }, now).is_empty());
    }

    #[test]
    fn escape_always_returns_to_idle_and_cancels_work() {
        for setup in 0..4 {
            let (mut machine, now) = machine(true);
            let expected_phase = match setup {
                0 => {
                    machine.step(Event::Hovered, now);
                    Phase::HoverPeek
                }
                1 => {
                    machine.step(Event::SnapRequested, now);
                    Phase::SnapSelecting
                }
                2 => {
                    machine.step(Event::CaptureRequested(Surface::Panel), now);
                    Phase::Analyzing
                }
                _ => {
                    let session = snap_to_card(&mut machine, now);
                    machine.step(Event::Approved { session }, now);
                    Phase::DecisionPending
                }
            };
            assert_eq!(machine.snapshot().phase, expected_phase);
            let effects = machine.step(Event::Escape, now);
            assert_eq!(machine.snapshot().phase, Phase::Idle, "from {expected_phase:?}");
            assert!(!machine.snapshot().running);
            if matches!(expected_phase, Phase::Analyzing | Phase::DecisionPending) {
                assert!(effects.iter().any(|effect| matches!(effect, Cancel { .. })));
            }
        }
    }

    #[test]
    fn failures_return_to_idle_so_gestures_work_again() {
        let (mut machine, now) = machine(true);
        machine.step(Event::CaptureRequested(Surface::Panel), now);
        let session = machine.snapshot().session;
        machine.step(Event::Failed { session }, now);
        assert_eq!(machine.snapshot().phase, Phase::Idle);
        assert_eq!(machine.step(Event::Hovered, now), vec![ShowPeek, Publish]);
    }

    #[test]
    fn hotkeys_replace_pending_results_but_not_running_actions() {
        let (mut machine, now) = machine(true);
        let session = snap_to_card(&mut machine, now);
        let effects = machine.step(Event::CaptureRequested(Surface::Panel), now);
        assert!(effects.contains(&Cancel { session }));
        assert_eq!(machine.snapshot().session, session + 1);

        let next = machine.snapshot().session;
        machine.step(
            Event::Ready {
                session: next,
                surface: Surface::Panel,
            },
            now,
        );
        machine.step(Event::Approved { session: next }, now);
        assert!(machine.step(Event::SnapRequested, now).is_empty());
        assert!(
            machine
                .step(Event::CaptureRequested(Surface::Panel), now)
                .is_empty()
        );
    }

    #[test]
    fn turning_cursor_mode_off_closes_the_peek() {
        let (mut machine, now) = machine(true);
        machine.step(Event::Hovered, now);
        assert_eq!(
            machine.step(Event::CursorMode(false), now),
            vec![HidePeek, Publish]
        );
        assert_eq!(machine.snapshot().phase, Phase::Idle);
    }
}
