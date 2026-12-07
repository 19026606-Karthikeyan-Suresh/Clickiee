//! The walkthrough actor: runs the pure state machine in `crate::walkthrough`
//! against the real desktop.
//!
//! One actor task owns the [`Walk`]. Everything that can block (UI Automation,
//! capture, OCR, the vision model) runs in jobs that post their result back as
//! an [`Inbound`] message carrying the revision they were started for, and the
//! machine drops results from a revision that has since changed. The global
//! input hooks only ever do a non-blocking `send` into the inbox.
//!
//! The person always performs the steps. Nothing here clicks, types or scrolls
//! for them; it highlights a control, watches for their action, and verifies
//! the result.

use super::{
    flows::dispatch,
    state::AppState,
    status,
    surfaces::{COACH, WALK_PREFIX},
};
use crate::{
    analysis::{ActionId, actions::guide::question},
    interaction::Event,
    platform::{
        BLOCKED, Displays, ForegroundScope, InputEvent, InputKind, Masked, Native,
        Rect, ScreenCapture, Source, TextRecognition, WindowState,
        accessibility::{FindResult, Found, Request, TargetState},
    },
    services::{ai, settings::Settings},
    walkthrough::{
        AppInfo, CoachPayload, Miss, CoachState, DISPLAY_POLL, DONE_LINGER, ExpectedAction,
        ForegroundState, GroundError, GroundMode, Grounding, MIN_CAPTURE_GAP, POLL, PlannedStep, Role,
        SETTLE, Seen, Target, TargetSpec, UIA_FIND_BUDGET, UNPROVEN_LINGER, VERIFY_POLLS, VISION_MAX_EDGE, Walk,
        WalkCommand, WalkEffect, WalkEvent, WalkPhase,
        evidence::{ControlState, Evidence, Steady, judge},
        geometry::{self, InputFacts, InputTracker, InputVerdict},
        matching, needs, wording,
    },
};
use std::{
    sync::{
        Arc, Mutex, mpsc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};
use tokio::sync::{mpsc::UnboundedReceiver, mpsc::UnboundedSender, oneshot};

/// How long a UI Automation lookup that is not a search may take.
const UIA_QUICK: Duration = Duration::from_millis(800);
/// How long the Enter/Tab check waits for UI Automation before giving up.
const FOCUS_CHECK: Duration = Duration::from_millis(150);
/// How often a quick search tries again.
const QUICK_GAP: Duration = Duration::from_millis(250);
/// A click must land this close to a vision-snapped element to count as the same box.
const SNAP_IOU: f64 = 0.3;
/// A target that moved by no more than this many pixels has not moved.
const MOVE_SLOP: i32 = 2;
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// What the rest of the app holds on to for the running walkthrough.
pub struct WalkHandle {
    pub session: u64,
    id: u64,
    inbox: UnboundedSender<Inbound>,
    paused: Arc<AtomicBool>,
}

impl WalkHandle {
    /// Never blocks, so the input hooks can call it.
    pub fn send(&self, message: Inbound) {
        let _ = self.inbox.send(message);
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }
}

pub enum Inbound {
    /// A button press or release, the wheel, or Enter/Tab. Never a move.
    Input(InputEvent),
    Escape,
    Command(WalkCommand),
    /// An overlay drew the highlight for `revision`.
    Presented { revision: u32 },
    /// A job's result.
    Event(WalkEvent),
    Poll(Poll),
    Stop,
}

/// What one polling pass saw.
pub struct Poll {
    revision: u32,
    state: WindowState,
    scope: ForegroundScope,
    bounds: Option<TargetState>,
    occluded: bool,
    /// The visible frames of the guided app's windows, front to back.
    frames: Vec<Rect>,
    /// What the control shows now and its value's hash, while waiting for the person.
    probe: Option<(Evidence, Option<u64>)>,
}

/// Starts the walkthrough planned for `session`, replacing any running one,
/// and gets the panel out of the way.
pub fn start(app: &AppHandle, session: u64, goal: String) {
    let state = app.state::<AppState>();
    let taken = state
        .with_session(session, |active| {
            let (steps, model_calls) = active.walk_steps.take()?;
            let source = active.source.clone()?;
            Some((steps, model_calls, source, active.config.clone()))
        })
        .flatten();
    if cfg!(debug_assertions) {
        match &taken {
            Some((steps, ..)) => {
                let plan: Vec<_> = steps.iter().map(|step| step.instruction.as_str()).collect();
                eprintln!("[clickiee walk] session {session} plan {plan:?}");
            }
            None => eprintln!("[clickiee walk] session {session}: no steps or no source app"),
        }
    }
    let Some((steps, model_calls, source, settings)) = taken else {
        state.surfaces.notice(app, "Could not start the walkthrough.");
        dispatch(app, Event::Dismissed { session });
        return;
    };
    let previous = state.walk.lock().unwrap().take();
    if let Some(previous) = previous {
        previous.send(Inbound::Stop);
    }
    let (inbox, receiver) = tokio::sync::mpsc::unbounded_channel();
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let paused = Arc::new(AtomicBool::new(false));
    *state.walk.lock().unwrap() = Some(WalkHandle {
        session,
        id,
        inbox: inbox.clone(),
        paused: Arc::clone(&paused),
    });
    state.surfaces.sync_walk(app);
    state.surfaces.dismiss(app, super::surfaces::PANEL);
    if state.driver.get().is_none() {
        // Without the input hooks nothing can see the person's clicks.
        state.surfaces.notice(app, "Clickiee can't watch your clicks right now. Use Next on the card to move on.");
    }
    let revision = Arc::new(AtomicU32::new(0));
    // Read once: the planner is told which app and version this is.
    let info = Arc::new(source.app_info());
    let job = Job {
        app: app.clone(),
        info,
        goal: goal.into(),
        blocklist: Arc::new(settings.blocklist.clone()),
        settings: Arc::new(settings),
        source,
        revision,
        last_capture: Arc::new(Mutex::new(Instant::now() - MIN_CAPTURE_GAP)),
        worker: state.driver.get().map(|driver| driver.accessibility()),
        inbox,
        explained_ocr: Arc::new(AtomicBool::new(false)),
    };
    let actor = Actor::new(app.clone(), session, id, job, paused, steps, model_calls);
    tauri::async_runtime::spawn(actor.run(receiver));
}

/// Ends the walkthrough for `session`, if it is the one running. Safe to call
/// any number of times and from the cancel path the actor itself triggers.
pub fn stop(app: &AppHandle, session: u64) {
    let state = app.state::<AppState>();
    let handle = {
        let mut running = state.walk.lock().unwrap();
        if running.as_ref().is_some_and(|handle| handle.session == session) {
            running.take()
        } else {
            None
        }
    };
    if let Some(handle) = handle {
        handle.send(Inbound::Stop);
    }
}

/// Ends whatever walkthrough is running.
pub fn stop_any(app: &AppHandle) {
    let handle = app.state::<AppState>().walk.lock().unwrap().take();
    if let Some(handle) = handle {
        handle.send(Inbound::Stop);
    }
}

/// Forwards a card command (or a panel command) to the running walkthrough
/// `walk`; a command for one that already ended is ignored.
pub fn command(app: &AppHandle, walk: u64, command: WalkCommand) {
    send_to(app, walk, Inbound::Command(command));
}

/// An overlay painted `revision` of walkthrough `walk`.
pub fn presented(app: &AppHandle, walk: u64, revision: u32) {
    send_to(app, walk, Inbound::Presented { revision });
}

fn send_to(app: &AppHandle, walk: u64, message: Inbound) {
    if let Some(handle) = app.state::<AppState>().walk.lock().unwrap().as_ref()
        && handle.id == walk
    {
        handle.send(message);
    }
}

/// What the jobs the actor spawns share.
#[derive(Clone)]
struct Job {
    app: AppHandle,
    /// The app being guided, by name and version.
    info: Arc<AppInfo>,
    goal: Arc<str>,
    settings: Arc<Settings>,
    blocklist: Arc<Vec<String>>,
    source: Source,
    /// The machine's current revision. A job quits as soon as it differs from
    /// the one it was started for, so Back, Pause and Stop cancel cheaply.
    revision: Arc<AtomicU32>,
    last_capture: Arc<Mutex<Instant>>,
    worker: Option<mpsc::Sender<Request>>,
    inbox: UnboundedSender<Inbound>,
    /// The "can't read this window" notice shows once per walkthrough.
    explained_ocr: Arc<AtomicBool>,
}

impl Job {
    fn stale(&self, revision: u32) -> bool {
        self.revision.load(Ordering::Acquire) != revision
    }

    fn post(&self, event: WalkEvent) {
        let _ = self.inbox.send(Inbound::Event(event));
    }

    /// Asks the UI Automation worker something and waits for its answer.
    async fn ask<T>(
        &self,
        build: impl FnOnce(oneshot::Sender<T>) -> Request,
        wait: Duration,
    ) -> Option<T> {
        let (reply, answer) = oneshot::channel();
        self.worker.as_ref()?.send(build(reply)).ok()?;
        tokio::time::timeout(wait, answer).await.ok()?.ok()
    }

    /// Waits until captures are at least [`MIN_CAPTURE_GAP`] apart.
    async fn pace(&self) {
        let wait = MIN_CAPTURE_GAP.saturating_sub(self.last_capture.lock().unwrap().elapsed());
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        *self.last_capture.lock().unwrap() = Instant::now();
    }
}

/// The highlighted control the actor is watching.
#[derive(Clone)]
struct Shown {
    revision: u32,
    index: usize,
    rect: Rect,
    grounding: Grounding,
    /// Where the control and the window were when it was grounded.
    base: (Rect, Rect),
}

struct Actor {
    app: AppHandle,
    session: u64,
    id: u64,
    job: Job,
    walk: Walk,
    steps: Option<Vec<PlannedStep>>,
    paused: Arc<AtomicBool>,
    tracker: InputTracker,
    shown: Option<Shown>,
    frame: u32,
    tracking: bool,
    polling: Arc<AtomicBool>,
    coach_shown: bool,
    foreground: Option<ForegroundState>,
    app_frames: Vec<Rect>,
    occluded: u8,
    /// Each monitor's bounds and scale: a change of either moves the ring.
    monitors: Vec<(Rect, f64)>,
    displays_checked: Instant,
    finish_at: Option<Instant>,
    /// Set by `Exit` or a closed app: end the walkthrough and the session.
    done: bool,
    /// The last step read aloud for a voice question, so each is said once.
    spoken: Option<(usize, String)>,
    /// Whether a change in the control's state has held long enough to count.
    steady: Steady,
    steady_for: u32,
}

impl Actor {
    fn new(
        app: AppHandle,
        session: u64,
        id: u64,
        job: Job,
        paused: Arc<AtomicBool>,
        steps: Vec<PlannedStep>,
        model_calls: u8,
    ) -> Self {
        let now = Instant::now();
        Self {
            app,
            session,
            id,
            job,
            // Planning's own model calls count against the walkthrough's budget.
            walk: Walk::new(now, model_calls),
            steps: Some(steps),
            paused,
            tracker: InputTracker::default(),
            shown: None,
            frame: 0,
            tracking: false,
            polling: Arc::new(AtomicBool::new(false)),
            coach_shown: false,
            spoken: None,
            foreground: None,
            app_frames: Vec::new(),
            occluded: 0,
            monitors: Native::monitors().iter().map(|monitor| (monitor.bounds, monitor.scale)).collect(),
            displays_checked: now,
            finish_at: None,
            done: false,
            steady: Steady::default(),
            steady_for: 0,
        }
    }

    async fn run(mut self, mut inbox: UnboundedReceiver<Inbound>) {
        if let Some(steps) = self.steps.take() {
            self.feed(WalkEvent::Start { steps });
        }
        let mut ticker = tokio::time::interval(POLL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        while !self.done {
            tokio::select! {
                message = inbox.recv() => match message {
                    Some(Inbound::Stop) | None => break,
                    Some(message) => self.handle(message).await,
                },
                _ = ticker.tick() => self.tick(),
            }
        }
        // Ending on its own ends the session too; being stopped means that is already happening.
        self.teardown(self.done);
    }

    async fn handle(&mut self, message: Inbound) {
        match message {
            Inbound::Input(event) => self.input(event).await,
            Inbound::Escape => self.feed(WalkEvent::Escape),
            Inbound::Command(command) => {
                // Replay reads each step aloud again.
                if command == WalkCommand::Replay {
                    self.spoken = None;
                }
                self.feed(WalkEvent::Command(command));
            }
            Inbound::Presented { revision } => self.feed(WalkEvent::Presented { revision }),
            Inbound::Event(event) => self.feed(event),
            Inbound::Poll(poll) => self.polled(poll),
            Inbound::Stop => {}
        }
    }

    /// Feeds the machine and runs what it asks for, in order.
    fn feed(&mut self, event: WalkEvent) {
        let before = self.walk.phase();
        let described = cfg!(debug_assertions).then(|| format!("{event:?}"));
        let effects = self.walk.step(event, Instant::now());
        if let Some(described) = described
            && self.walk.phase() != before
        {
            eprintln!("[clickiee walk] {described}: {before:?} -> {:?}", self.walk.phase());
        }
        self.paused
            .store(self.walk.phase() == WalkPhase::Paused, Ordering::Release);
        self.job.revision.store(self.walk.revision(), Ordering::Release);
        for effect in effects {
            self.execute(effect);
        }
    }

    fn execute(&mut self, effect: WalkEffect) {
        match effect {
            WalkEffect::Ground { revision, index, mode, after, check_selection } => {
                if let Some(step) = self.walk.steps().get(index).cloned() {
                    let next = self.walk.steps().get(index + 1).map(|step| step.target.clone());
                    let job = self.job.clone();
                    tauri::async_runtime::spawn(ground(job, revision, step, mode, after, check_selection, next));
                }
            }
            WalkEffect::Replan { revision, index, done } => {
                let steps = self.walk.steps();
                if index < steps.len() && done <= steps.len() {
                    let done = steps[..done].iter().map(|step| step.target.label.clone()).collect();
                    let job = self.job.clone();
                    tauri::async_runtime::spawn(replan(job, revision, done));
                }
            }
            WalkEffect::Present { revision, index, target, pulse } => {
                crate::walkthrough::finish_first_step();
                self.present(revision, index, target, pulse);
            }
            WalkEffect::Hide => {
                self.shown = None;
                self.send_frames(None, false, 0, self.walk.revision(), None);
            }
            WalkEffect::Coach(state) => self.coach(state),
            WalkEffect::Settle { revision, index, clicked } => {
                let Some(step) = self.walk.steps().get(index) else {
                    return;
                };
                let check = Settling {
                    role: step.target.role,
                    select: step.action == ExpectedAction::Select,
                    next: self.walk.steps().get(index + 1).map(|step| step.target.clone()),
                    next_was_visible: self.walk.target().is_some_and(|target| target.next_was_visible),
                };
                let job = self.job.clone();
                tauri::async_runtime::spawn(settle(job, revision, check, clicked));
            }
            WalkEffect::Track(on) => {
                self.tracking = on;
                self.occluded = 0;
            }
            WalkEffect::Finish { proven } => {
                let linger = if proven { DONE_LINGER } else { UNPROVEN_LINGER };
                self.finish_at = Some(Instant::now() + linger);
            }
            WalkEffect::Exit => self.done = true,
        }
    }

    fn present(&mut self, revision: u32, index: usize, target: Target, pulse: bool) {
        let new_step = self
            .shown
            .as_ref()
            .is_none_or(|shown| shown.revision != revision || shown.index != index);
        let base = match &self.shown {
            Some(shown) if !new_step => shown.base,
            _ => (target.rect, target.frame),
        };
        self.shown = Some(Shown {
            revision,
            index,
            rect: target.rect,
            grounding: target.grounding,
            base,
        });
        // The pointer hint only draws when a step first appears.
        let pointer = if new_step { Native::cursor_position() } else { None };
        self.send_frames(Some(target.rect), pulse, index, revision, pointer);
        if self.coach_shown {
            self.app
                .state::<AppState>()
                .surfaces
                .place_coach(&self.app, target.rect);
        } else {
            self.coach(self.walk.coach());
        }
    }

    fn send_frames(
        &mut self,
        target: Option<Rect>,
        pulse: bool,
        index: usize,
        revision: u32,
        pointer: Option<crate::platform::Point>,
    ) {
        self.frame += 1;
        let monitors = Native::monitors();
        let frames = geometry::frames(
            &monitors, target, pointer, index, pulse, self.id, revision, self.frame,
        )
        .into_iter()
        .map(|(monitor, frame)| (format!("{WALK_PREFIX}{monitor}"), frame))
        .collect();
        self.app.state::<AppState>().surfaces.walk_frames(&self.app, frames);
    }

    fn coach(&mut self, state: CoachState) {
        let step = (state.index, state.instruction.clone());
        if matches!(state.phase, WalkPhase::StepActive | WalkPhase::WaitingForUserAction)
            && !step.1.is_empty()
            && self.spoken.as_ref() != Some(&step)
        {
            let said = match self.walk.target().filter(|_| !state.detail.is_empty()) {
                Some(target) => format!("{} It's {}.", step.1, wording::place(target.rect, target.frame)),
                None => step.1.clone(),
            };
            super::voice::say(&self.app, self.session, &said);
            self.spoken = Some(step);
        }
        let surfaces = &self.app.state::<AppState>().surfaces;
        surfaces.set_coach(
            &self.app,
            CoachPayload { walk: self.id, session: self.session, state },
        );
        let avoid = self.shown.as_ref().map(|shown| shown.rect);
        if self.coach_shown {
            if let Some(avoid) = avoid {
                surfaces.place_coach(&self.app, avoid);
            }
        } else {
            self.coach_shown = true;
            surfaces.present_coach(&self.app, avoid);
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        if self.walk.phase() != WalkPhase::Completed {
            self.finish_at = None;
        }
        if self.finish_at.is_some_and(|at| now >= at) {
            self.done = true;
            return;
        }
        self.feed(WalkEvent::Tick(now));
        if now.duration_since(self.displays_checked) >= DISPLAY_POLL {
            self.displays_checked = now;
            let monitors: Vec<(Rect, f64)> = Native::monitors().iter().map(|monitor| (monitor.bounds, monitor.scale)).collect();
            if monitors != self.monitors {
                self.monitors = monitors;
                self.app.state::<AppState>().surfaces.sync_walk(&self.app);
                self.feed(WalkEvent::DisplaysChanged);
            }
        }
        if !self.done {
            self.spawn_poll();
        }
    }

    /// Looks at the guided window, the foreground and (while tracking) the
    /// target off the actor task, at most one pass at a time. The window and
    /// foreground are watched even while paused, which is how a walkthrough
    /// paused by switching apps notices that the person came back.
    fn spawn_poll(&self) {
        if self.polling.swap(true, Ordering::AcqRel) {
            return;
        }
        let job = self.job.clone();
        let polling = Arc::clone(&self.polling);
        let shown = self.shown.clone().filter(|_| self.tracking);
        // While the person is acting, watch the control itself: the keyboard changes it too.
        // A button held down is a click or a drag still going on.
        let probing = matches!(self.walk.phase(), WalkPhase::StepActive | WalkPhase::WaitingForUserAction)
            && !self.tracker.pressed();
        let probe = self
            .walk
            .current()
            .filter(|_| probing)
            .map(|step| (step.target.role, step.action == ExpectedAction::Select));
        tauri::async_runtime::spawn(async move {
            let blocking = {
                let job = job.clone();
                let rect = shown.as_ref().map(|shown| shown.rect);
                tauri::async_runtime::spawn_blocking(move || {
                    let state = job.source.window_state();
                    let scope = job.source.foreground_scope(&job.blocklist);
                    let occluded = rect.is_some_and(|rect| job.source.occluded(rect));
                    let frames = job
                        .source
                        .app_windows()
                        .iter()
                        .map(|window| window.frame().unwrap_or(window.bounds))
                        .collect();
                    (state, scope, occluded, frames)
                })
                .await
            };
            if let Ok((state, scope, occluded, frames)) = blocking {
                let tracked = shown
                    .as_ref()
                    .filter(|shown| shown.grounding != Grounding::Vision);
                let bounds = match tracked {
                    Some(shown) => {
                        let token = u64::from(shown.revision);
                        job.ask(|reply| Request::WalkBounds { token, reply }, UIA_QUICK).await
                    }
                    None => None,
                };
                let revision = shown.as_ref().map_or(0, |shown| shown.revision);
                let probe = match (probe, shown.as_ref()) {
                    (Some((_, true)), Some(_)) => {
                        let token = u64::from(revision);
                        job.ask(|reply| Request::WalkHasSelection { token, reply }, UIA_QUICK)
                            .await
                            .map(|selected| (if selected { Evidence::TextSelected } else { Evidence::Nothing }, None))
                    }
                    (Some((role, false)), Some(_)) => {
                        let token = u64::from(revision);
                        job.ask(|reply| Request::WalkProbe { token, reply }, UIA_QUICK)
                            .await
                            .flatten()
                            .map(|(before, now)| (judge(role, before, now, false, false), now.and_then(|now| now.value)))
                    }
                    _ => None,
                };
                let _ = job.inbox.send(Inbound::Poll(Poll {
                    revision,
                    state,
                    scope,
                    bounds,
                    occluded,
                    frames,
                    probe,
                }));
            }
            polling.store(false, Ordering::Release);
        });
    }

    fn polled(&mut self, poll: Poll) {
        if !poll.state.alive {
            self.app
                .state::<AppState>()
                .surfaces
                .notice(&self.app, "The app closed, so the walkthrough ended.");
            self.done = true;
            return;
        }
        let foreground = if poll.state.minimized || poll.state.cloaked {
            ForegroundState::Minimized
        } else {
            match poll.scope {
                ForegroundScope::Source => ForegroundState::Source,
                ForegroundScope::SameProcess => ForegroundState::SameProcess,
                ForegroundScope::Blocked => ForegroundState::Blocked,
                ForegroundScope::Other | ForegroundScope::Secure => ForegroundState::Other,
            }
        };
        self.app_frames = poll.frames;
        if self.foreground != Some(foreground) {
            self.foreground = Some(foreground);
            self.feed(WalkEvent::Foreground(foreground));
        }
        let Some(shown) = self.shown.clone().filter(|shown| shown.revision == poll.revision) else {
            return;
        };
        if !self.tracking {
            return;
        }
        let moved = |rect: Rect| {
            (rect.x - shown.rect.x).abs() > MOVE_SLOP
                || (rect.y - shown.rect.y).abs() > MOVE_SLOP
                || (rect.w - shown.rect.w).abs() > MOVE_SLOP
                || (rect.h - shown.rect.h).abs() > MOVE_SLOP
        };
        let revision = shown.revision;
        match poll.bounds {
            Some(TargetState::Present(rect)) if moved(rect) => {
                self.feed(WalkEvent::TargetMoved { revision, rect });
            }
            Some(TargetState::Gone | TargetState::Offscreen) => {
                self.feed(WalkEvent::TargetLost { revision });
                return;
            }
            _ => {}
        }
        if let Some((evidence, value)) = poll.probe {
            if self.steady_for != revision {
                self.steady.reset();
                self.steady_for = revision;
            }
            if let Some(evidence) = self.steady.poll(evidence, value) {
                self.feed(WalkEvent::Changed { revision, evidence });
                return;
            }
        }
        if shown.grounding == Grounding::Vision {
            // A raw vision box has no element to ask: follow the window instead.
            let (rect, frame) = shown.base;
            let now = poll.state.frame;
            if (now.w, now.h) != (frame.w, frame.h) {
                self.feed(WalkEvent::TargetLost { revision });
                return;
            }
            let rect = rect.translated(now.x - frame.x, now.y - frame.y);
            if moved(rect) {
                self.feed(WalkEvent::TargetMoved { revision, rect });
            }
        }
        if poll.occluded {
            self.occluded += 1;
            if self.occluded >= 2 {
                self.occluded = 0;
                self.feed(WalkEvent::TargetLost { revision });
            }
        } else {
            self.occluded = 0;
        }
    }

    async fn input(&mut self, event: InputEvent) {
        if !self.tracking {
            return;
        }
        let (Some(shown), Some(step)) = (self.shown.clone(), self.walk.current()) else {
            return;
        };
        let action = step.action;
        let in_app = self
            .app_frames
            .iter()
            .any(|frame| frame.contains(event.point.0, event.point.1));
        let in_coach = self
            .app
            .state::<AppState>()
            .surfaces
            .rect(COACH)
            .is_some_and(|rect| rect.contains(event.point.0, event.point.1));
        let focus_is_target = if event.kind == InputKind::Commit && action == ExpectedAction::Type {
            let token = u64::from(shown.revision);
            self.job
                .ask(|reply| Request::WalkFocusIs { token, reply }, FOCUS_CHECK)
                .await
                .unwrap_or(false)
        } else {
            false
        };
        let facts = InputFacts {
            target: shown.rect,
            action,
            scale: Native::monitor_at(shown.rect.center()).map_or(1., |monitor| monitor.scale),
            // The foreground as of the last poll, which is how it was before this press.
            source_foreground: matches!(
                self.foreground,
                Some(ForegroundState::Source | ForegroundState::SameProcess)
            ),
            in_app,
            in_coach,
            focus_is_target,
            double_click: Native::double_click(),
        };
        match geometry::classify_input(&mut self.tracker, event.kind, event.point, event.at, &facts) {
            InputVerdict::UserAction => {
                self.feed(WalkEvent::UserAction { revision: shown.revision });
            }
            InputVerdict::OffTarget => {
                self.feed(WalkEvent::OffTarget { revision: shown.revision });
            }
            InputVerdict::Scrolled => self.feed(WalkEvent::Scrolled),
            InputVerdict::Ignore => {}
        }
    }

    /// Releases everything the walkthrough put on screen. When the walkthrough
    /// ended on its own, the session ends with it; when something else ended
    /// it, that something is already ending the session.
    fn teardown(&mut self, end_session: bool) {
        let state = self.app.state::<AppState>();
        // Take the handle first: the cancel this triggers calls `stop`, which then does nothing.
        let own = {
            let mut running = state.walk.lock().unwrap();
            if running.as_ref().is_some_and(|handle| handle.id == self.id) {
                running.take().is_some()
            } else {
                false
            }
        };
        if let Some(worker) = &self.job.worker {
            let _ = worker.send(Request::WalkRelease);
        }
        state.surfaces.hide_walk(&self.app);
        state.surfaces.dismiss_coach(&self.app);
        if own && end_session {
            dispatch(&self.app, Event::Dismissed { session: self.session });
        }
    }
}

// ── Jobs ────────────────────────────────────────────────────────────────

/// The windows of the guided app after the safety checks every grounding and
/// replanning pass starts with.
struct Gate {
    source: Source,
    /// The guided window with its menus and dialogs.
    windows: Vec<Source>,
    /// The app's other main windows, searched only when the guided one has no match.
    others: Vec<Source>,
}

/// Re-reads the guided window and checks that it may be looked at.
fn gate(job: &Job, revision: u32) -> Result<Gate, WalkEvent> {
    let failed = |message: String| WalkEvent::GroundFailed {
        revision,
        error: GroundError::Fatal(message),
        used_vision: false,
    };
    let source = job.source.refresh().map_err(failed)?;
    let state = source.window_state();
    if state.minimized || state.cloaked {
        return Err(WalkEvent::Foreground(ForegroundState::Minimized));
    }
    match source.foreground_scope(&job.blocklist) {
        ForegroundScope::Source | ForegroundScope::SameProcess => {}
        ForegroundScope::Blocked => return Err(WalkEvent::Foreground(ForegroundState::Blocked)),
        ForegroundScope::Other | ForegroundScope::Secure => {
            return Err(WalkEvent::Foreground(ForegroundState::Other));
        }
    }
    if source.elevated_mismatch() {
        return Err(failed(
            "Clickiee can't guide inside apps running as administrator.".into(),
        ));
    }
    let (windows, others) = source.guided_windows();
    Ok(Gate { source, windows, others })
}

fn frames_of(windows: &[Source]) -> Vec<Rect> {
    windows
        .iter()
        .map(|window| window.frame().unwrap_or(window.bounds))
        .collect()
}

fn monitor_bounds() -> Vec<Rect> {
    Native::monitors().iter().map(|monitor| monitor.bounds).collect()
}

/// Captures the guided app and masks it for the vision model, serialized with
/// the app's other capture work.
async fn look(job: &Job, source: Source) -> Result<Masked, String> {
    let app = job.app.clone();
    let blocklist = Arc::clone(&job.blocklist);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let _serial = state.capture_lock.lock().unwrap();
        let frame = Native::capture_app(&source, &blocklist)?;
        Native::mask_scaled(frame, VISION_MAX_EDGE)
    })
    .await
    .map_err(|_| "The capture did not complete.".to_owned())?
}

/// How a failed capture reads to the machine: a private window pauses the
/// walkthrough, a window with nothing to read can only be searched with UI
/// Automation, and anything else is worth another try.
fn capture_failure(revision: u32, message: String, used_vision: bool) -> WalkEvent {
    if message == BLOCKED {
        WalkEvent::Foreground(ForegroundState::Blocked)
    } else if message.starts_with("Capture paused") {
        WalkEvent::GroundFailed { revision, error: GroundError::NotFound(None), used_vision }
    } else {
        WalkEvent::GroundFailed { revision, error: GroundError::Transient(message), used_vision }
    }
}

async fn ground(
    job: Job,
    revision: u32,
    step: PlannedStep,
    mode: GroundMode,
    after: Duration,
    check_selection: bool,
    next: Option<TargetSpec>,
) {
    if !after.is_zero() {
        tokio::time::sleep(after).await;
    }
    if job.stale(revision) {
        return;
    }
    let started = std::time::Instant::now();
    let grounded = try_ground(&job, revision, &step, mode, check_selection, next.as_ref()).await;
    crate::walkthrough::log_stage("ground", started);
    if let Some(event) = grounded
        && !job.stale(revision)
    {
        job.post(event);
    }
}

/// The result of grounding one step, or `None` when it was overtaken.
async fn try_ground(
    job: &Job,
    revision: u32,
    step: &PlannedStep,
    mode: GroundMode,
    check_selection: bool,
    next: Option<&TargetSpec>,
) -> Option<WalkEvent> {
    let not_found = |used_vision| WalkEvent::GroundFailed {
        revision,
        error: GroundError::NotFound(None),
        used_vision,
    };
    let gated = {
        let job = job.clone();
        tauri::async_runtime::spawn_blocking(move || gate(&job, revision)).await.ok()?
    };
    let Gate { source, mut windows, mut others } = match gated {
        Ok(gate) => gate,
        Err(event) => return Some(event),
    };
    if job.stale(revision) {
        return None;
    }
    let mut visible = frames_of(&[windows.as_slice(), others.as_slice()].concat());
    let monitors = monitor_bounds();
    let frame = source.frame().unwrap_or(source.bounds);
    let token = u64::from(revision);

    // A step that acts on selected text needs one: if it was lost, go back
    // to selecting. When it can't be told, carry on.
    if check_selection && step.needs_selection {
        let selected = job
            .ask(
                |reply| Request::WalkSelection {
                    pid: source.pid(),
                    roots: windows.iter().map(Source::hwnd_isize).collect(),
                    blocklist: job.blocklist.to_vec(),
                    reply,
                },
                UIA_FIND_BUDGET + UIA_QUICK,
            )
            .await
            .flatten();
        if job.stale(revision) {
            return None;
        }
        if selected == Some(false) {
            return Some(WalkEvent::NeedSelection { revision });
        }
    }

    // 0. A select step points at the document or text box itself, whatever
    //    the planner called it; its label is only a fallback for vision.
    if step.action == ExpectedAction::Select {
        let area = job
            .ask(
                |reply| Request::WalkTextArea {
                    token,
                    pid: source.pid(),
                    roots: windows.iter().map(Source::hwnd_isize).collect(),
                    blocklist: job.blocklist.to_vec(),
                    reply,
                },
                UIA_FIND_BUDGET + UIA_QUICK,
            )
            .await;
        match area {
            Some(Ok(Some(rect))) => {
                if let Ok(rect) = geometry::validate_target(rect, &visible, &monitors, Grounding::Uia) {
                    return Some(WalkEvent::Grounded {
                        revision,
                        target: Target {
                            rect,
                            grounding: Grounding::Uia,
                            frame,
                            confidence: 1.0,
                            next_was_visible: false,
                            open: false,
                            look: Seen::default(),
                        },
                        used_vision: false,
                    });
                }
            }
            // No document or text box in the window: there is nothing to point at.
            Some(Ok(None)) => {
                return Some(WalkEvent::GroundFailed { revision, error: GroundError::NoText, used_vision: false });
            }
            Some(Err(message)) if message == BLOCKED => {
                return Some(WalkEvent::Foreground(ForegroundState::Blocked));
            }
            _ => {}
        }
        if job.stale(revision) {
            return None;
        }
    }

    // 1. UI Automation.
    let mut ambiguous: Vec<Rect> = Vec::new();
    // Quick: a menu or page may still be opening, so look again every moment
    // for a while, with the app's windows read afresh each time.
    let started = std::time::Instant::now();
    let mut attempt = 0;
    // Why a control that is there can't be shown, as of the last look.
    let mut miss: Option<Miss> = None;
    loop {
        if attempt > 0 {
            let regated = {
                let job = job.clone();
                tauri::async_runtime::spawn_blocking(move || gate(&job, revision)).await.ok()?
            };
            match regated {
                Ok(gate) => {
                    (windows, others) = (gate.windows, gate.others);
                    visible = frames_of(&[windows.as_slice(), others.as_slice()].concat());
                }
                Err(event) => return Some(event),
            }
        }
        attempt += 1;
        let found = job
            .ask(
                |reply| Request::WalkFind {
                    token,
                    pid: source.pid(),
                    roots: windows.iter().map(Source::hwnd_isize).collect(),
                    spec: step.target.clone(),
                    blocklist: job.blocklist.to_vec(),
                    reply,
                },
                UIA_FIND_BUDGET + UIA_QUICK,
            )
            .await;
        // Nothing like it in the guided window: the app's other main windows get
        // one search, and only a confident match there counts.
        let found = match found {
            Some(Ok(FindResult { best: None, ambiguous: ref candidates, .. }))
                if candidates.is_empty() && !others.is_empty() =>
            {
                let elsewhere = job
                    .ask(
                        |reply| Request::WalkFind {
                            token,
                            pid: source.pid(),
                            roots: others.iter().map(Source::hwnd_isize).collect(),
                            spec: step.target.clone(),
                            blocklist: job.blocklist.to_vec(),
                            reply,
                        },
                        UIA_FIND_BUDGET + UIA_QUICK,
                    )
                    .await;
                match elsewhere {
                    Some(Ok(FindResult { best: Some(best), .. })) => {
                        Some(Ok(FindResult { best: Some(best), ..FindResult::default() }))
                    }
                    _ => found,
                }
            }
            other => other,
        };
        match found {
            Some(Ok(FindResult { best, ambiguous: candidates, miss: seen })) => {
                miss = seen;
                if let Some(Found { rect, score: confidence, look }) = best
                    && let Ok(rect) = geometry::validate_target(rect, &visible, &monitors, Grounding::Uia)
                {
                    let (open, next_was_visible) = arrival(job, token, step, next).await;
                    return Some(WalkEvent::Grounded {
                        revision,
                        target: Target { rect, grounding: Grounding::Uia, frame, confidence, next_was_visible, open, look },
                        used_vision: false,
                    });
                }
                ambiguous = candidates;
            }
            Some(Err(message)) if message == BLOCKED => {
                return Some(WalkEvent::Foreground(ForegroundState::Blocked));
            }
            _ => {}
        }
        if job.stale(revision) {
            return None;
        }
        if mode != GroundMode::Quick || started.elapsed() + QUICK_GAP >= UIA_FIND_BUDGET {
            break;
        }
        tokio::time::sleep(QUICK_GAP).await;
    }
    if mode == GroundMode::Quick {
        return Some(WalkEvent::GroundFailed { revision, error: GroundError::NotFound(miss), used_vision: false });
    }
    // A control that is there but disabled, out of view or covered is not made
    // findable by a picture.
    if miss.is_some() {
        return Some(WalkEvent::GroundFailed { revision, error: GroundError::NotFound(miss), used_vision: false });
    }

    // 2. The vision model, within budget.
    job.pace().await;
    if job.stale(revision) {
        return None;
    }
    let _working = status::begin(&job.app, Some(ActionId::Guide));
    let before = source.frame();
    let masked = match look(job, source.clone()).await {
        Ok(masked) => masked,
        Err(message) => {
            if message != BLOCKED
                && message.starts_with("Capture paused")
                && !job.explained_ocr.swap(true, Ordering::AcqRel)
            {
                job.app.state::<AppState>().surfaces.notice(
                    &job.app,
                    "Clickiee can't read the text in this window, so it can only use accessibility to find controls.",
                );
            }
            return Some(capture_failure(revision, message, false));
        }
    };
    if job.stale(revision) {
        return None;
    }
    // The picture's text is looked at first: a line that reads exactly as the
    // label, outside the document, is the control. Only then is the model asked.
    let roots: Vec<isize> = windows.iter().map(Source::hwnd_isize).collect();
    let area = job
        .ask(
            |reply| Request::WalkTextAreaRect {
                pid: source.pid(),
                roots: roots.clone(),
                blocklist: job.blocklist.to_vec(),
                reply,
            },
            UIA_FIND_BUDGET + UIA_QUICK,
        )
        .await
        .flatten();
    if job.stale(revision) {
        return None;
    }
    let label = step.target.label.clone();
    // On a website the "document" is the whole page, controls included.
    let area = area.filter(|_| !step.target.page);
    let by_text = matching::text_match(&masked.lines, &label, area);
    let used_vision = by_text.is_none();
    let raw = match by_text {
        Some(rect) => rect,
        None => {
            let located = ai::locate(&job.settings, &masked, step).await;
            if job.stale(revision) {
                return None;
            }
            match located {
                Err(message) => {
                    return Some(WalkEvent::GroundFailed {
                        revision,
                        error: GroundError::Transient(message),
                        used_vision: true,
                    });
                }
                Ok(None) => return Some(not_found(true)),
                Ok(Some(bbox)) => match geometry::image_to_desktop(bbox, masked.rect, masked.png_size) {
                    Some(rect) => rect,
                    None => return Some(not_found(true)),
                },
            }
        }
    };
    // The picture is of where the window was: if it moved since, its boxes are not.
    if source.frame() != before {
        return Some(WalkEvent::GroundFailed {
            revision,
            error: GroundError::Transient("The window moved.".to_owned()),
            used_vision,
        });
    }

    // A picture result is used only when a name confirms it: the control under
    // it is named like the step's label, or the picture reads the label there.
    let element_at = |point| {
        let (roots, label) = (roots.clone(), label.clone());
        job.ask(
            move |reply| Request::WalkElementAt { token, roots, point, label, reply },
            UIA_QUICK,
        )
    };
    let named = |found: Option<(Rect, f32)>| found.filter(|(_, fit)| *fit >= matching::LABEL_FIT).map(|(rect, _)| rect);
    let mut chosen: Option<(Rect, Grounding, f32)> = None;
    if by_text.is_some() {
        // A line of text sits inside its control: follow the control when it is named so.
        chosen = match named(element_at(raw.center()).await.flatten()) {
            Some(element) if element.area() <= 6 * raw.area() => Some((element, Grounding::VisionSnapped, 0.7)),
            _ => Some((raw, Grounding::Vision, 0.6)),
        };
    } else {
        if let Some(element) = named(element_at(raw.center()).await.flatten())
            && geometry::iou(raw, element) >= SNAP_IOU
            && element.area() <= 4 * raw.area()
        {
            chosen = Some((element, Grounding::VisionSnapped, 0.7));
        } else if let Some(best) = ambiguous
            .iter()
            .copied()
            .filter(|candidate| geometry::iou(raw, *candidate) >= SNAP_IOU)
            .max_by(|a, b| geometry::iou(raw, *a).total_cmp(&geometry::iou(raw, *b)))
            && let Some(element) = named(element_at(best.center()).await.flatten())
        {
            chosen = Some((element, Grounding::VisionSnapped, 0.7));
        } else if matching::text_in(&masked.lines, &label, raw) {
            chosen = Some((raw, Grounding::Vision, 0.5));
        }
    }
    drop(masked);
    if job.stale(revision) {
        return None;
    }
    let Some((rect, grounding, confidence)) = chosen else {
        return Some(not_found(used_vision));
    };
    match geometry::validate_target(rect, &visible, &monitors, grounding) {
        Ok(rect) => {
            let (open, next_was_visible) = arrival(job, token, step, next).await;
            Some(WalkEvent::Grounded {
                revision,
                target: Target { rect, grounding, frame, confidence, next_was_visible, open, look: Seen::default() },
                used_vision,
            })
        }
        Err(_) => Some(not_found(used_vision)),
    }
}

async fn replan(job: Job, revision: u32, done: Vec<String>) {
    if job.stale(revision) {
        return;
    }
    let event = try_replan(&job, revision, &done).await;
    if let Some(event) = event
        && !job.stale(revision)
    {
        job.post(event);
    }
}

async fn try_replan(job: &Job, revision: u32, done: &[String]) -> Option<WalkEvent> {
    let gated = {
        let job = job.clone();
        tauri::async_runtime::spawn_blocking(move || gate(&job, revision)).await.ok()?
    };
    let message = |message: String| WalkEvent::ReplanFailed { revision, message };
    let Gate { source, windows, .. } = match gated {
        Ok(gate) => gate,
        Err(WalkEvent::GroundFailed { error: GroundError::Fatal(text), .. }) => return Some(message(text)),
        Err(event) => return Some(event),
    };
    let pid = source.pid();
    let roots: Vec<isize> = windows.iter().map(Source::hwnd_isize).collect();
    let mut controls = match job
        .ask(
            |reply| Request::Controls {
                pid,
                roots: roots.clone(),
                blocklist: job.blocklist.to_vec(),
                reply,
            },
            UIA_FIND_BUDGET + UIA_QUICK,
        )
        .await
    {
        Some(Ok(list)) => list.controls,
        _ => Vec::new(),
    };
    // A click can lead to another website, so it is read again.
    let site = {
        let source = source.clone();
        tauri::async_runtime::spawn_blocking(move || source.web_place()).await.unwrap_or_default()
    };
    let goal = question(&job.goal);
    let info = AppInfo { site, ..(*job.info).clone() };
    // What is done stays done: leave it off the list, except a combo box, which is set again.
    let finished: Vec<String> = done.iter().map(|label| matching::normalize(label)).collect();
    controls.retain(|control| control.kind == "drop-down" || !finished.contains(&matching::normalize(&control.name)));
    let readable = matching::usable(&controls, info.is_site());
    let mut controls = matching::offer(controls, &goal, info.is_site(), REPLAN_CONTROLS);
    job.pace().await;
    if job.stale(revision) {
        return None;
    }
    let _working = status::begin(&job.app, Some(ActionId::Guide));
    // With too few readable controls, the text of the screen stands in for the rest.
    if readable < ai::PLAN_FROM_CONTROLS {
        match look(job, source).await {
            Ok(masked) => {
                let text = ai::text_controls(&masked.lines, &controls, REPLAN_CONTROLS);
                controls.extend(text);
            }
            Err(text) if text == BLOCKED => {
                return Some(WalkEvent::Foreground(ForegroundState::Blocked));
            }
            Err(text) => return Some(message(text)),
        }
    }
    if job.stale(revision) {
        return None;
    }
    let input = ai::PlanInput { goal: &goal, app: &info, controls: &controls, done };
    match ai::route(&job.settings, &input).await {
        Ok(steps) => {
            if let Some(note) = ai::take_notice() {
                job.app.state::<AppState>().surfaces.notice(&job.app, &note);
            }
            let selected = job
                .ask(
                    |reply| Request::WalkSelection {
                        pid,
                        roots: roots.clone(),
                        blocklist: job.blocklist.to_vec(),
                        reply,
                    },
                    UIA_FIND_BUDGET + UIA_QUICK,
                )
                .await
                .flatten();
            let steps = needs::with_selection(steps, selected, &goal, &job.info.exe);
            if cfg!(debug_assertions) {
                let plan: Vec<_> = steps.iter().map(|step| step.instruction.as_str()).collect();
                eprintln!("[clickiee walk] new plan {plan:?} with {} controls", controls.len());
            }
            Some(WalkEvent::Replanned { revision, steps })
        }
        Err(text) => Some(message(text)),
    }
}

/// Most controls a re-plan is told about.
const REPLAN_CONTROLS: usize = matching::OFFERED;

/// What settling needs to know about the step that was just acted on.
struct Settling {
    role: Role,
    /// A select step: only a real selection finishes it.
    select: bool,
    /// The next step's control, to see whether acting made it appear.
    next: Option<TargetSpec>,
    next_was_visible: bool,
}

/// Waits for the person's action to take effect, then reads what the control
/// shows. An app that reports nothing leaves `Clicked` or `Nothing`, which the
/// machine handles; this never blocks the walkthrough on its own.
async fn settle(job: Job, revision: u32, check: Settling, clicked: bool) {
    tokio::time::sleep(SETTLE).await;
    let _ = tauri::async_runtime::spawn_blocking(Native::wait_for_frame).await;
    let token = u64::from(revision);
    let mut evidence = Evidence::Nothing;
    for attempt in 0..VERIFY_POLLS {
        if job.stale(revision) {
            return;
        }
        let last = attempt + 1 == VERIFY_POLLS;
        evidence = if check.select {
            let selected = job
                .ask(|reply| Request::WalkHasSelection { token, reply }, UIA_QUICK)
                .await
                .unwrap_or(false);
            if selected { Evidence::TextSelected } else { Evidence::Nothing }
        } else {
            let unknown = ControlState::default();
            let (before, now) = job
                .ask(|reply| Request::WalkProbe { token, reply }, UIA_QUICK)
                .await
                .flatten()
                .unwrap_or((unknown, Some(unknown)));
            // Only the last look searches for the next control: a search costs more than a probe.
            let next_visible = match &check.next {
                Some(spec) if last && !check.next_was_visible => visible(&job, spec).await,
                _ => false,
            };
            judge(check.role, before, now, clicked, next_visible)
        };
        let decisive = matches!(
            evidence,
            Evidence::Toggled
                | Evidence::Valued
                | Evidence::Selected
                | Evidence::TextSelected
                | Evidence::Opened
                | Evidence::Gone
        );
        if decisive || last {
            break;
        }
        tokio::time::sleep(POLL).await;
    }
    if job.stale(revision) {
        return;
    }
    job.post(WalkEvent::Settled { revision, evidence, clicked });
}

/// Whether a control like `spec` is on screen in the guided app now.
async fn visible(job: &Job, spec: &TargetSpec) -> bool {
    let windows = {
        let job = job.clone();
        tauri::async_runtime::spawn_blocking(move || {
            job.source.refresh().ok().map(|source| (source.pid(), source.guided_windows().0))
        })
        .await
        .ok()
        .flatten()
    };
    let Some((pid, windows)) = windows else {
        return false;
    };
    job.ask(
        |reply| Request::WalkVisible {
            pid,
            roots: windows.iter().map(Source::hwnd_isize).collect(),
            spec: spec.clone(),
            blocklist: job.blocklist.to_vec(),
            reply,
        },
        UIA_FIND_BUDGET + UIA_QUICK,
    )
    .await
    .unwrap_or(false)
}

/// Whether the control just found is already open (a menu or expander, or the
/// chosen tab) and whether the next step's control is already on screen. Value
/// controls are never "open": choosing the value is the step.
async fn arrival(job: &Job, token: u64, step: &PlannedStep, next: Option<&TargetSpec>) -> (bool, bool) {
    let role = step.target.role;
    let open = !matches!(role, Role::ComboBox | Role::Slider)
        && job
            .ask(|reply| Request::WalkProbe { token, reply }, UIA_QUICK)
            .await
            .flatten()
            .is_some_and(|(before, _)| {
                before.expand == Some(1) || (role == Role::Tab && before.selected == Some(true))
            });
    let next_was_visible = match next {
        Some(spec) if !open => visible(job, spec).await,
        _ => false,
    };
    (open, next_was_visible)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_window_pauses_and_an_unreadable_one_falls_back_to_ui_automation() {
        assert_eq!(
            capture_failure(3, BLOCKED.into(), true),
            WalkEvent::Foreground(ForegroundState::Blocked)
        );
        // OCR found nothing to verify: no vision, but the step may still be findable another way.
        assert_eq!(
            capture_failure(3, "Capture paused: Windows OCR found no text to verify.".into(), false),
            WalkEvent::GroundFailed { revision: 3, error: GroundError::NotFound(None), used_vision: false }
        );
        assert_eq!(
            capture_failure(3, "Could not refocus the original app.".into(), false),
            WalkEvent::GroundFailed {
                revision: 3,
                error: GroundError::Transient("Could not refocus the original app.".into()),
                used_vision: false,
            }
        );
    }
}
