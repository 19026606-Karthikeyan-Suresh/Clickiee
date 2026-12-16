//! The interaction driver: one thread that turns global input into state
//! machine events.
//!
//! It owns cursor mode (the system cursor theme), hover-dwell inspection via
//! the UI Automation worker, double-click detection, Snap Mode pointer
//! tracking, and the spring-damped card follower. It never touches app state
//! directly: everything goes through the [`Host`] trait, which the app layer
//! implements. The app talks back through [`Handle`].

use super::{
    gestures::{DoubleClick, Dwell, Typing},
    placement::{badge_rect, reachable},
    state::{Event, Phase, Snapshot},
    tracker::Tracker,
};
use crate::{
    platform::{
        CursorTheme, Displays, InputEvent, InputHooks, InputKind, Native, Point, Rect,
        accessibility::{self, Observation, Request},
    },
    services::settings::Settings,
};
use std::{
    sync::{OnceLock, mpsc},
    time::{Duration, Instant},
};

/// How long the pointer may stray from the peek before it closes.
const PEEK_GRACE: Duration = Duration::from_millis(500);
/// How long the offer to improve a prompt waits beside the chat box.
const NUDGE_TIME: Duration = Duration::from_secs(12);
/// Housekeeping cadence while cursor mode or Snap Mode is active.
const TICK: Duration = Duration::from_millis(20);
/// Housekeeping cadence otherwise.
const IDLE_TICK: Duration = Duration::from_millis(250);
/// Minimum spacing of Snap Mode rectangle updates sent to the webviews.
const SNAP_FRAME: Duration = Duration::from_millis(8);
/// How often to check for pointer-size or DPI changes while the theme is on.
const THEME_REFRESH: Duration = Duration::from_secs(2);

/// What the driver needs from the app.
pub trait Host: Send + Sync + 'static {
    /// Feeds an event into the state machine; the host runs the effects.
    fn dispatch(&self, event: Event);
    fn snapshot(&self) -> Snapshot;
    /// A fresh hover observation. Returns whether it has suggestions to peek.
    fn observed(&self, observation: Observation) -> bool;
    fn consume_escape(&self) -> bool { false }
    /// Where the peek is on screen, once it has been placed.
    fn peek_rect(&self) -> Option<Rect>;
    /// Raw input for in-session behaviors (guide click-through, stopping a
    /// GUI tool on mouse movement).
    fn pointer(&self, event: InputEvent);
    /// Cursor mode turned on (`Ok(true)`), off (`Ok(false)`), or failed.
    fn cursor_mode_changed(&self, result: Result<bool, String>);
}

/// Card follower settings handed to the driver.
pub struct Follow {
    pub window: isize,
    pub start: Rect,
    /// Card size in DIP.
    pub size: (f64, f64),
}

/// The status badge window, moved beside the pointer while the model works.
pub struct Badge {
    pub window: isize,
    /// Badge size in DIP.
    pub size: (f64, f64),
}

pub enum Command {
    ToggleCursor,
    /// Turn cursor mode off and restore the system cursors (on exit).
    Shutdown(mpsc::SyncSender<()>),
    Follow(Option<Follow>),
    ResizeCard((f64, f64)),
    /// Start (`Some`) or stop (`None`) moving the status badge with the pointer.
    Badge(Option<Badge>),
    Settings(Box<Settings>),
}

enum Message {
    Input(InputEvent),
    Observed(u64, Option<Observation>),
    Empty(Point, bool),
    Command(Command),
}

static INBOX: OnceLock<mpsc::Sender<Message>> = OnceLock::new();

fn forward(event: InputEvent) {
    if let Some(inbox) = INBOX.get() {
        let _ = inbox.send(Message::Input(event));
    }
}

/// The app's connection to the driver thread.
#[derive(Clone)]
pub struct Handle {
    inbox: mpsc::Sender<Message>,
    worker: mpsc::Sender<Request>,
}

impl Handle {
    pub fn send(&self, command: Command) {
        let _ = self.inbox.send(Message::Command(command));
    }

    /// The UI Automation worker, for approvals and selection re-verification.
    pub fn accessibility(&self) -> mpsc::Sender<Request> {
        self.worker.clone()
    }
}

/// Starts the UIA worker, the driver thread and the global input hooks.
pub fn start(host: impl Host, settings: Settings) -> Result<Handle, String> {
    let (inbox, messages) = mpsc::channel();
    INBOX
        .set(inbox.clone())
        .map_err(|_| "The interaction driver is already running.".to_owned())?;
    let observations = inbox.clone();
    let worker = accessibility::start(move |generation, observation| {
        let _ = observations.send(Message::Observed(generation, observation));
    })
    .map_err(|error| error.to_string())?;
    let (interval, slop) = Native::double_click();
    let driver = Driver {
        host,
        messages,
        inbox: inbox.clone(),
        worker: worker.clone(),
        settings,
        theme: None,
        dwell: Dwell::default(),
        double_click: DoubleClick::new(interval, slop),
        in_flight: None,
        in_flight_highlight: false,
        in_flight_nudge: false,
        typing: Typing::default(),
        text_pointer_down: false,
        peek: None,
        prior_bounds: None,
        follow: None,
        badge: None,
        snap_move: None,
        snap_sent: Instant::now(),
        refreshed: Instant::now(),
    };
    std::thread::Builder::new()
        .name("clickiee-interaction".into())
        .spawn(move || driver.run())
        .map_err(|error| error.to_string())?;
    Native::install(forward)?;
    Ok(Handle { inbox, worker })
}

struct Peek {
    anchor: Point,
    source: crate::platform::Source,
    leave_at: Option<Instant>,
    /// The offer to improve a prompt, shown beside the chat box after a
    /// pause in typing: the pointer moving doesn't close it, typing does.
    pinned: bool,
}

struct Following {
    window: isize,
    tracker: Tracker,
    last: Instant,
    idle: bool,
}

struct Riding {
    window: isize,
    size: (f64, f64),
    /// Where the badge was last placed for; `None` forces a move.
    pointer: Option<Point>,
    /// The pointer moved since the last frame, so frames are paced to the
    /// compositor until it rests.
    moving: bool,
}

struct Driver<H: Host> {
    host: H,
    messages: mpsc::Receiver<Message>,
    inbox: mpsc::Sender<Message>,
    worker: mpsc::Sender<Request>,
    settings: Settings,
    theme: Option<CursorTheme>,
    dwell: Dwell,
    double_click: DoubleClick,
    in_flight: Option<u64>,
    /// The inspection in flight is for a highlight, not a hover.
    in_flight_highlight: bool,
    /// The inspection in flight reads the chat box after a pause in typing.
    in_flight_nudge: bool,
    typing: Typing,
    text_pointer_down: bool,
    peek: Option<Peek>,
    prior_bounds: Option<Rect>,
    follow: Option<Following>,
    badge: Option<Riding>,
    snap_move: Option<Point>,
    snap_sent: Instant,
    refreshed: Instant,
}

impl<H: Host> Driver<H> {
    fn run(mut self) {
        loop {
            let animating = self.follow.as_ref().is_some_and(|follow| !follow.idle)
                || self.badge.as_ref().is_some_and(|badge| badge.moving);
            if animating {
                // Pace the card to the compositor and drain input in between.
                Native::wait_for_frame();
                loop {
                    match self.messages.try_recv() {
                        Ok(message) => self.handle(message),
                        Err(mpsc::TryRecvError::Empty) => break,
                        Err(mpsc::TryRecvError::Disconnected) => return,
                    }
                }
            } else {
                let busy = self.theme.is_some()
                    || self.badge.is_some()
                    || self.snapshot().phase == Phase::SnapSelecting;
                match self
                    .messages
                    .recv_timeout(if busy { TICK } else { IDLE_TICK })
                {
                    Ok(message) => self.handle(message),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
            self.tick(Instant::now());
        }
    }

    fn snapshot(&self) -> Snapshot {
        self.host.snapshot()
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Input(event) => self.input(event),
            Message::Observed(generation, observation) => self.observed(generation, observation),
            Message::Empty(point, empty) => {
                if empty && self.snapshot().snap_gesture_allowed() {
                    self.peek = None;
                    self.dwell.invalidate();
                    self.host.dispatch(Event::EmptyDoubleClick);
                }
                let _ = point;
            }
            Message::Command(command) => self.command(command),
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::ToggleCursor => {
                let result = if self.theme.is_some() {
                    self.disable_theme().map(|()| false)
                } else {
                    match CursorTheme::enable() {
                        Ok(theme) => {
                            self.theme = Some(theme);
                            self.typing = Typing::default();
                            self.resume();
                            Ok(true)
                        }
                        Err(error) => Err(error),
                    }
                };
                let on = matches!(result, Ok(true));
                self.host.cursor_mode_changed(result);
                self.host.dispatch(Event::CursorMode(on));
            }
            Command::Shutdown(reply) => {
                if let Err(error) = self.disable_theme() {
                    eprintln!("{error}");
                }
                let _ = reply.send(());
            }
            Command::Follow(Some(follow)) => {
                self.follow = Some(Following {
                    window: follow.window,
                    tracker: Tracker::new(follow.start, follow.size, Native::animations_enabled()),
                    last: Instant::now(),
                    idle: false,
                });
            }
            Command::Follow(None) => self.follow = None,
            Command::Badge(Some(badge)) => {
                // Already riding the same window: keep its last placement.
                if self.badge.as_ref().is_none_or(|riding| riding.window != badge.window) {
                    self.badge = Some(Riding {
                        window: badge.window,
                        size: badge.size,
                        pointer: None,
                        moving: true,
                    });
                }
            }
            Command::Badge(None) => self.badge = None,
            Command::ResizeCard(size) => {
                if let Some(follow) = &mut self.follow {
                    follow.tracker.resize(size);
                    follow.idle = false;
                }
            }
            Command::Settings(settings) => {
                self.settings = *settings;
                self.prior_bounds = None;
                self.dwell.invalidate();
                let _ = self.worker.send(Request::Reset);
                self.resume();
            }
        }
    }

    fn disable_theme(&mut self) -> Result<(), String> {
        let theme = self.theme.take();
        self.dwell.invalidate();
        self.typing = Typing::default();
        self.prior_bounds = None;
        self.peek = None;
        let _ = self.worker.send(Request::Reset);
        theme.map_or(Ok(()), |mut theme| theme.disable())
    }

    /// Restarts the hover timer at the current pointer position.
    fn resume(&mut self) {
        if let Some(point) = Native::cursor_position() {
            self.dwell
                .schedule(point, Instant::now(), self.settings.peek_delay());
        }
    }

    fn input(&mut self, event: InputEvent) {
        // Key presses carry no key; they only tell that the person is typing.
        if event.kind == InputKind::Key {
            self.typed(event.at);
            return;
        }
        if matches!(event.kind, InputKind::Down(_)) {
            self.typing.click();
        }
        let snapshot = self.snapshot();
        if let Some(follow) = &mut self.follow
            && event.kind == InputKind::Move
        {
            follow.idle = false;
        }
        if let Some(badge) = &mut self.badge
            && event.kind == InputKind::Move
        {
            badge.moving = true;
        }
        if event.kind == InputKind::Commit {
            // Enter and Tab only matter to the host and to the pause in
            // typing (a sent draft starts a new one); they never move hover logic.
            self.end_nudge();
            self.typing.commit();
            if !event.injected {
                self.host.pointer(event);
            }
            return;
        }
        if event.kind == InputKind::Escape {
            self.dwell.invalidate();
            if self.peek.take().is_some_and(|peek| peek.pinned) {
                self.typing.strike();
            }
            self.host.pointer(event);
            if !self.host.consume_escape() {
                self.host.dispatch(Event::Escape);
            }
            return;
        }
        // Gestures accept synthesized input too, so mouse emulators (voice
        // or eye control, on-screen pointers) can use them. Only the in-session
        // behaviors below ignore it, so a GUI tool's own clicks never stop it.
        if snapshot.phase == Phase::SnapSelecting {
            self.snap_input(event);
            return;
        }
        if self.theme.is_some() {
            if event.kind == InputKind::Down(crate::platform::Button::Left) {
                self.text_pointer_down = crate::platform::win::display::text_pointer_at(event.point);
            }
            self.dwell.input(event, self.settings.peek_delay());
            self.peek_input(event);
            if self
                .prior_bounds
                .is_some_and(|bounds| !bounds.contains(event.point.0, event.point.1))
            {
                self.prior_bounds = None;
            }
        }
        if let Some(point) = self.double_click.input(event)
            && !(self.theme.is_some() && self.text_pointer_down)
            && self.settings.snap_on_double_click
            && snapshot.snap_gesture_allowed()
        {
            let inbox = self.inbox.clone();
            let _ = self.worker.send(Request::HitTest {
                point,
                reply: Box::new(move |empty| {
                    let _ = inbox.send(Message::Empty(point, empty));
                }),
            });
        }
        if !event.injected {
            self.host.pointer(event);
        }
    }

    fn snap_input(&mut self, event: InputEvent) {
        match event.kind {
            InputKind::Down(crate::platform::Button::Left) => {
                self.snap_move = None;
                self.host.dispatch(Event::PointerDown(event.point));
            }
            InputKind::Move => {
                self.snap_move = Some(event.point);
                self.flush_snap(event.at, false);
            }
            InputKind::Up(crate::platform::Button::Left) => {
                self.flush_snap(event.at, true);
                self.host.dispatch(Event::PointerUp(event.point));
            }
            _ => {}
        }
    }

    /// Sends the latest Snap Mode pointer position, at most once per frame.
    fn flush_snap(&mut self, now: Instant, force: bool) {
        if (force || now.duration_since(self.snap_sent) >= SNAP_FRAME)
            && let Some(point) = self.snap_move.take()
        {
            self.snap_sent = now;
            self.host.dispatch(Event::PointerMoved(point));
        }
    }

    fn peek_input(&mut self, event: InputEvent) {
        let Some(peek) = &mut self.peek else {
            return;
        };
        let rect = self.host.peek_rect();
        let on_peek = rect.is_some_and(|rect| rect.contains(event.point.0, event.point.1));
        let near = rect.is_none_or(|rect| reachable(rect, peek.anchor, event.point));
        match event.kind {
            // The offer beside a chat box stays while the pointer moves.
            InputKind::Move if peek.pinned => {}
            InputKind::Move if near => peek.leave_at = None,
            InputKind::Move => {
                peek.leave_at.get_or_insert(event.at + PEEK_GRACE);
            }
            InputKind::Down(_) | InputKind::Up(_) if on_peek => peek.leave_at = None,
            _ => {
                if peek.pinned {
                    self.typing.strike();
                }
                self.peek = None;
                self.host.dispatch(Event::HoverEnded);
            }
        }
    }

    /// A key was pressed: an offer to improve the prompt that is showing was
    /// ignored, and the pause recognizer counts the key.
    fn typed(&mut self, at: Instant) {
        self.end_nudge();
        if self.theme.is_some() && self.settings.prompt_nudge {
            self.typing.key(at);
        }
    }

    /// Closes the offer to improve a prompt, if it is showing, as ignored.
    fn end_nudge(&mut self) {
        if self.peek.as_ref().is_some_and(|peek| peek.pinned) {
            self.peek = None;
            self.typing.strike();
            self.host.dispatch(Event::HoverEnded);
        }
    }

    /// The chat box read after a pause in typing: offer to improve it, beside
    /// the box, if nothing changed in the meantime.
    fn nudged(&mut self, observation: Option<Observation>) {
        let snapshot = self.snapshot();
        let showable = self.theme.is_some()
            && self.settings.prompt_nudge
            && snapshot.hover_allowed()
            && self.peek.is_none()
            && self.typing.quiet();
        let Some(observation) = observation.filter(|observation| showable && observation.source.current()) else {
            // Typing went on, or there was nothing to offer: count again.
            self.typing.missed();
            return;
        };
        self.prior_bounds = None;
        self.peek = Some(Peek {
            anchor: observation.source.cursor,
            source: observation.source.clone(),
            leave_at: Some(Instant::now() + NUDGE_TIME),
            pinned: true,
        });
        if self.host.observed(observation) {
            self.host.dispatch(Event::Hovered);
        } else {
            self.peek = None;
            self.typing.missed();
        }
    }

    fn observed(&mut self, generation: u64, observation: Option<Observation>) {
        if self.in_flight != Some(generation) {
            return;
        }
        self.in_flight = None;
        if std::mem::take(&mut self.in_flight_nudge) {
            self.nudged(observation);
            return;
        }
        let snapshot = self.snapshot();
        let highlight = std::mem::take(&mut self.in_flight_highlight);
        if self.theme.is_none()
            || !(self.settings.peek_enabled || highlight)
            || !snapshot.hover_allowed()
            || self.peek.is_some()
            || !self.dwell.accepts(generation)
        {
            return;
        }
        let Some(observation) = observation else {
            self.prior_bounds = None;
            return;
        };
        if !Native::cursor_position().is_some_and(|point| point == observation.source.cursor
            || highlight && self.dwell.near_highlight(point) && observation.source.contains_point(point))
            || !observation.source.still_at_point()
            || observation.same_target && self.prior_bounds.is_some() && !highlight
        {
            return;
        }
        self.prior_bounds = Some(observation.bounds);
        self.peek = Some(Peek {
            anchor: observation.source.cursor,
            source: observation.source.clone(),
            leave_at: None,
            pinned: false,
        });
        if self.host.observed(observation) {
            self.host.dispatch(Event::Hovered);
        } else {
            self.peek = None;
        }
    }

    fn tick(&mut self, now: Instant) {
        let snapshot = self.snapshot();
        if let Some(theme) = &mut self.theme {
            if !theme.healthy() {
                let result = self.disable_theme().and(Err(
                    "Cursor mode stopped because the restore helper exited.".to_owned(),
                ));
                self.host.cursor_mode_changed(result);
                self.host.dispatch(Event::CursorMode(false));
            } else if now.duration_since(self.refreshed) >= THEME_REFRESH {
                self.refreshed = now;
                if let Err(error) = theme.refresh() {
                    eprintln!("{error}");
                }
            }
        }
        if snapshot.phase != Phase::HoverPeek
            && let Some(peek) = self.peek.take()
            && peek.pinned
        {
            // The offer to improve a prompt was taken, or closed elsewhere.
            if snapshot.phase == Phase::Idle {
                self.typing.strike();
            } else {
                self.typing.taken();
            }
        }
        // A peek at the pointer closes when its window leaves the pointer;
        // the offer beside a chat box, when its window leaves the front.
        if let Some(peek) = &self.peek
            && (peek.leave_at.is_some_and(|until| now >= until)
                || if peek.pinned { !peek.source.current() } else { !peek.source.still_at_point() })
        {
            if peek.pinned {
                self.typing.strike();
            }
            self.peek = None;
            self.host.dispatch(Event::HoverEnded);
        }
        if snapshot.phase == Phase::SnapSelecting {
            self.flush_snap(now, false);
            self.host.dispatch(Event::Tick(now));
        }
        // A pause in typing reads the focused box, which the worker does only
        // in an AI chat app or site.
        if self.theme.is_some()
            && self.settings.prompt_nudge
            && snapshot.hover_allowed()
            && self.peek.is_none()
            && self.in_flight.is_none()
            && !self.dwell.pressed()
            && self.typing.due(now)
        {
            self.dwell.invalidate();
            let generation = self.dwell.generation;
            let sent = self.worker.send(Request::InspectFocus {
                generation,
                blocklist: self.settings.blocklist.clone(),
                chats: self.settings.ai_chats.clone(),
            });
            if sent.is_ok() {
                self.in_flight = Some(generation);
                self.in_flight_nudge = true;
                self.in_flight_highlight = false;
            } else {
                self.typing.missed();
            }
        }
        // Highlighting text shows suggestions even with hover peeks off,
        // unless that is turned off too.
        let highlight = self
            .dwell
            .highlight
            .filter(|_| self.settings.highlight_peek);
        if self.theme.is_some()
            && (self.settings.peek_enabled || highlight.is_some())
            && snapshot.hover_allowed()
            && self.peek.is_none()
            && self.in_flight.is_none()
            && !self.dwell.pressed()
            && self.dwell.due.is_some_and(|due| now >= due)
        {
            self.dwell.due = None;
            let generation = self.dwell.generation;
            let sent = self.worker.send(Request::Inspect {
                generation,
                point: self.dwell.point,
                blocklist: self.settings.blocklist.clone(),
                highlight,
                text_pointer_down: self.text_pointer_down,
            });
            if sent.is_ok() {
                self.in_flight = Some(generation);
                self.in_flight_highlight = highlight.is_some();
            }
        }
        self.follow_frame(now);
        self.badge_frame();
    }

    /// Keeps the status badge beside the pointer. It moves straight to its
    /// spot (no spring) so it reads as attached to the cursor.
    fn badge_frame(&mut self) {
        let Some(badge) = &mut self.badge else {
            return;
        };
        let Some(pointer) = Native::cursor_position() else {
            return;
        };
        if badge.pointer == Some(pointer) {
            badge.moving = false;
            return;
        }
        let Some(monitor) = Native::monitor_at(pointer) else {
            return;
        };
        badge.pointer = Some(pointer);
        let rect = badge_rect(monitor.work, pointer, badge.size, monitor.scale);
        <Native as crate::platform::Overlays>::move_to(badge.window, rect);
    }

    fn follow_frame(&mut self, now: Instant) {
        let Some(follow) = &mut self.follow else {
            return;
        };
        if follow.idle {
            follow.last = now;
            return;
        }
        let Some(pointer) = Native::cursor_position() else {
            return;
        };
        let Some(monitor) = Native::monitor_at(pointer) else {
            return;
        };
        let frame = follow
            .tracker
            .frame(pointer, &monitor, now.duration_since(follow.last));
        follow.last = now;
        if let Some(rect) = frame.rect {
            <Native as crate::platform::Overlays>::move_to(follow.window, rect);
        }
        follow.idle = frame.idle;
    }
}
