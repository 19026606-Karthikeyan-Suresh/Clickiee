//! The walkthrough state machine.
//!
//! [`Walk::step`] is a pure reducer: it takes one event and the current time
//! and returns the effects the actor must run, in order. Every event that
//! carries a revision other than the machine's current one is dropped, so a
//! slow grounding job, a stale overlay acknowledgement or a click on a
//! highlight that has since moved can never move the walkthrough.

use super::{
    HINT_AFTER, IDLE_PAUSE, MAX_MODEL_CALLS, MAX_REPLANS, MAX_STEPS, MAX_VISION_PER_STEP,
    MIN_CAPTURE_GAP, OFF_TARGET_PULSE, PAUSE_EXIT, PRESENT_TIMEOUT, PlannedStep, REGROUND_DEBOUNCE,
    ExpectedAction, Grounding, MAX_SELECTION_RESETS, Miss, Role, Target, evidence::Evidence, needs, wording,
};
use crate::platform::Rect;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WalkPhase {
    Idle,
    CapturingOrAnalyzing,
    StepActive,
    WaitingForUserAction,
    Advancing,
    Paused,
    Completed,
    ErrorRecovery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    User,
    Escape,
    ForegroundLost,
    Minimized,
    Blocked,
    Idle,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Recovery {
    /// `miss`: UI Automation did find the control but it can't be shown.
    NotFound { miss: Option<Miss> },
    Budget,
    /// A select step found no document or text box to point at.
    NoText,
    Failed { message: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum GroundError {
    /// The control is not on screen (or the model could not find it); `Some` when
    /// it is there but can't be shown.
    NotFound(Option<Miss>),
    /// Worth one more try: a capture timed out or focus could not be restored.
    Transient(String),
    /// A select step found no document or text box.
    NoText,
    /// Retrying cannot help, such as an app running as administrator.
    Fatal(String),
}

/// What the card says when a step's control can't be shown. `previous` is the
/// step before, when there is one.
pub fn not_found_text(miss: Option<Miss>, label: &str, previous: Option<&str>) -> String {
    match (miss, previous) {
        (Some(Miss::Disabled), _) => format!("\u{201c}{label}\u{201d} is greyed out right now."),
        (Some(Miss::Offscreen), _) => {
            format!("\u{201c}{label}\u{201d} is out of view. Scroll to find it, then choose Retry.")
        }
        (Some(Miss::Covered), _) => {
            format!("Something is covering \u{201c}{label}\u{201d}. Move it, then choose Retry.")
        }
        (None, Some(previous)) => {
            format!("I can't find \u{201c}{label}\u{201d}. It may be under \u{201c}{previous}\u{201d}.")
        }
        (None, None) => format!("I can't find \u{201c}{label}\u{201d} on this screen."),
    }
}

/// Who owns the foreground relative to the app being guided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForegroundState {
    Source,
    SameProcess,
    Other,
    Minimized,
    Blocked,
}

/// What the person asked for from the coach card.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WalkCommand {
    Next,
    Back,
    Skip,
    Pause,
    Resume,
    Retry,
    Replay,
    Stop,
    /// After a finish that could not be proven: plan what comes next.
    Continue,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WalkEvent {
    Start { steps: Vec<PlannedStep> },
    Grounded { revision: u32, target: Target, used_vision: bool },
    GroundFailed { revision: u32, error: GroundError, used_vision: bool },
    /// A step that acts on selected text found nothing selected.
    NeedSelection { revision: u32 },
    /// The remaining steps, from the current one on.
    Replanned { revision: u32, steps: Vec<PlannedStep> },
    ReplanFailed { revision: u32, message: String },
    /// The overlay drew the highlight.
    Presented { revision: u32 },
    /// The actor matched input to the current target.
    UserAction { revision: u32 },
    /// A click in the source app, away from the target.
    OffTarget { revision: u32 },
    /// What the control showed once the person had acted. `clicked`: the mouse landed on it.
    Settled { revision: u32, evidence: Evidence, clicked: bool },
    /// The control's state changed by itself while waiting (the keyboard did it).
    Changed { revision: u32, evidence: Evidence },
    TargetMoved { revision: u32, rect: Rect },
    TargetLost { revision: u32 },
    Foreground(ForegroundState),
    DisplaysChanged,
    /// The wheel moved something in the source app.
    Scrolled,
    Command(WalkCommand),
    Escape,
    Tick(Instant),
}

/// How hard a grounding job may try.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroundMode {
    /// UI Automation alone, tried again every few moments for a while: a menu
    /// or page may still be opening.
    Quick,
    /// UI Automation once, then the vision model within budget.
    Look,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WalkEffect {
    /// `check_selection`: first look for selected text if the step needs it.
    Ground { revision: u32, index: usize, mode: GroundMode, after: Duration, check_selection: bool },
    /// Plan again from the screen after step `index` couldn't be found.
    /// `done` steps are finished and are not offered again.
    Replan { revision: u32, index: usize, done: usize },
    Present { revision: u32, index: usize, target: Target, pulse: bool },
    /// Clear the highlight now, without a fade.
    Hide,
    Coach(CoachState),
    /// Sleep for the settle time, read the control's state, post `Settled`.
    Settle { revision: u32, index: usize, clicked: bool },
    /// Start or stop polling the target and the window.
    Track(bool),
    /// Schedule `Exit` after the done-linger (longer when it could not be proven).
    Finish { proven: bool },
    /// Tear down and end the session.
    Exit,
}

/// Everything the coach card shows, projected from the machine so it can
/// always be re-rendered.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CoachState {
    pub phase: WalkPhase,
    pub index: usize,
    pub count: usize,
    /// The current step's instruction ("" when there is none).
    pub instruction: String,
    /// The fallback hint, once it is due or after a failure.
    pub hint: Option<String>,
    pub status: Option<String>,
    pub pause: Option<PauseReason>,
    pub recovery: Option<Recovery>,
    pub can_back: bool,
    pub can_next: bool,
    pub can_retry: bool,
    pub can_replay: bool,
    /// Completed, and the last step's control showed that it worked.
    pub proven: bool,
    /// Completed, not proven, and a re-plan is still allowed.
    pub can_continue: bool,
    /// The last step's control, for "Done. “Bold” changed." ("" until completed).
    pub label: String,
    /// Under the instruction: where the control is, what is next, a shortcut ("" when not known).
    pub detail: String,
    /// The target came from the picture, not from the app's own list of controls.
    pub unsure: bool,
}

pub struct Walk {
    phase: WalkPhase,
    steps: Vec<PlannedStep>,
    index: usize,
    revision: u32,
    target: Option<Target>,
    pause: Option<(PauseReason, WalkPhase)>,
    recovery: Option<Recovery>,
    model_calls: u8,
    vision_this_step: u8,
    replans: u8,
    off_target: u8,
    entered: Instant,
    last_input: Instant,
    hinted: bool,
    /// The mode of the grounding job in flight.
    mode: GroundMode,
    /// A transient failure was already retried for this grounding.
    transients: u8,
    /// Nothing but Stop can help (an app running as administrator).
    fatal: bool,
    /// A replan is in flight (for the status text).
    replanning: bool,
    /// Times a lost selection sent the walk back to select again.
    selection_resets: u8,
    /// The re-plan in flight continues past the last step.
    continuing: bool,
    /// Clicks on the current step's target.
    clicks: u8,
    /// A click changed nothing the control shows.
    nothing_changed: bool,
    /// The last step's control showed that it worked.
    proven: bool,
    /// The person came to this step with Back.
    back: bool,
}

impl Walk {
    /// `outline_calls` is how many model calls planning already used (the outline is one).
    pub fn new(now: Instant, outline_calls: u8) -> Self {
        Self {
            phase: WalkPhase::Idle,
            steps: Vec::new(),
            index: 0,
            revision: 0,
            target: None,
            pause: None,
            recovery: None,
            model_calls: outline_calls,
            vision_this_step: 0,
            replans: 0,
            off_target: 0,
            entered: now,
            last_input: now,
            hinted: false,
            mode: GroundMode::Quick,
            transients: 0,
            fatal: false,
            replanning: false,
            selection_resets: 0,
            continuing: false,
            clicks: 0,
            nothing_changed: false,
            proven: false,
            back: false,
        }
    }

    pub fn phase(&self) -> WalkPhase {
        self.phase
    }

    pub fn target(&self) -> Option<&Target> {
        self.target.as_ref()
    }

    pub fn current(&self) -> Option<&PlannedStep> {
        self.steps.get(self.index)
    }

    pub fn steps(&self) -> &[PlannedStep] {
        &self.steps
    }

    pub fn revision(&self) -> u32 {
        self.revision
    }

    /// True while the person is in the middle of a step, so Esc should pause.
    pub fn is_active(&self) -> bool {
        matches!(
            self.phase,
            WalkPhase::CapturingOrAnalyzing
                | WalkPhase::StepActive
                | WalkPhase::WaitingForUserAction
                | WalkPhase::Advancing
        )
    }

    pub fn coach(&self) -> CoachState {
        let flow = self.is_active() || self.phase == WalkPhase::ErrorRecovery;
        let step = self
            .current()
            .filter(|_| !matches!(self.phase, WalkPhase::Idle | WalkPhase::Completed));
        let status = match self.phase {
            WalkPhase::Idle | WalkPhase::StepActive | WalkPhase::WaitingForUserAction => None,
            WalkPhase::CapturingOrAnalyzing if self.replanning => Some("Looking again…".to_owned()),
            WalkPhase::CapturingOrAnalyzing => Some("Finding it…".to_owned()),
            WalkPhase::Advancing => Some("Checking…".to_owned()),
            WalkPhase::Completed => Some("Done".to_owned()),
            WalkPhase::Paused => Some(
                match self.pause.map(|(reason, _)| reason) {
                    Some(PauseReason::ForegroundLost) => "Paused: switch back to the app",
                    Some(PauseReason::Minimized) => "Paused: the app is minimized",
                    Some(PauseReason::Blocked) => "Paused: this window is private",
                    Some(PauseReason::Idle) => "Paused: no activity",
                    Some(PauseReason::Escape | PauseReason::User) | None => "Paused",
                }
                .to_owned(),
            ),
            WalkPhase::ErrorRecovery => match &self.recovery {
                Some(Recovery::NotFound { miss }) => {
                    let label = |index: usize| self.steps.get(index).map(|step| step.target.label.as_str());
                    let mut text = not_found_text(
                        *miss,
                        label(self.index).unwrap_or(""),
                        self.index.checked_sub(1).and_then(label),
                    );
                    // The person can carry on alone when they know what comes next.
                    let left: Vec<String> =
                        (self.index + 1..self.steps.len()).filter_map(label).map(|next| format!("\u{201c}{next}\u{201d}")).collect();
                    if miss.is_none() && !left.is_empty() {
                        text.push_str(&format!(" After it: {}.", left.join(", then ")));
                    }
                    Some(text)
                }
                Some(Recovery::Budget) => Some("Out of automatic attempts".to_owned()),
                Some(Recovery::NoText) => Some("Open the document you want to change, then choose Retry.".to_owned()),
                Some(Recovery::Failed { .. }) | None => None,
            },
        };
        let shown = step.and_then(|step| self.target.as_ref().map(|target| (step, target)));
        let shown = shown.filter(|_| matches!(self.phase, WalkPhase::StepActive | WalkPhase::WaitingForUserAction));
        let instruction = match shown {
            // Say what the control is called on screen, when it can be read.
            Some((step, target)) if step.action == ExpectedAction::Click && !target.look.name.is_empty() => {
                let role = if target.look.role == Role::Other { step.target.role } else { target.look.role };
                wording::instruction(&target.look.name, role)
            }
            _ => step.map(|s| s.instruction.clone()).unwrap_or_default(),
        };
        let unsure = shown.is_some_and(|(_, target)| target.grounding != Grounding::Uia);
        let detail = shown.map_or_else(String::new, |(_, target)| {
            let place = wording::place(target.rect, target.frame);
            let next = self.steps.get(self.index + 1).map(|step| step.target.label.as_str());
            let detail = wording::detail(place, next, &target.look.keys, target.look.toggle);
            if unsure { format!("I think it's this one. Check the name first. {detail}") } else { detail }
        });
        CoachState {
            phase: self.phase,
            index: self.index,
            count: self.steps.len(),
            instruction,
            detail,
            unsure,
            hint: if self.nothing_changed && step.is_some() {
                Some("Nothing changed yet. Try again, or choose Skip.".to_owned())
            } else {
                step.filter(|s| (self.hinted || self.recovery.is_some()) && !s.hint.is_empty())
                    .map(|s| s.hint.clone())
            },
            status,
            pause: self.pause.filter(|_| self.phase == WalkPhase::Paused).map(|(r, _)| r),
            recovery: self.recovery.clone(),
            can_back: flow && self.index > 0 && !self.fatal,
            can_next: matches!(
                self.phase,
                WalkPhase::StepActive | WalkPhase::WaitingForUserAction | WalkPhase::ErrorRecovery
            ) && !self.fatal,
            can_retry: self.phase == WalkPhase::ErrorRecovery && !self.fatal,
            can_replay: self.phase == WalkPhase::Completed,
            proven: self.phase == WalkPhase::Completed && self.proven,
            can_continue: self.phase == WalkPhase::Completed && !self.proven && self.can_replan(),
            label: if self.phase == WalkPhase::Completed {
                self.steps.get(self.index).map(|step| step.target.label.clone()).unwrap_or_default()
            } else {
                String::new()
            },
        }
    }

    pub fn step(&mut self, event: WalkEvent, now: Instant) -> Vec<WalkEffect> {
        use WalkEvent as E;
        match event {
            E::Start { steps } => self.start(steps, now),
            E::Grounded { revision, target, used_vision } => {
                if self.stale(revision) || self.phase != WalkPhase::CapturingOrAnalyzing {
                    return vec![];
                }
                if used_vision {
                    self.spend_vision();
                }
                // Already open, or already the chosen tab: nothing to do here.
                if target.open && !self.back && self.index + 1 < self.steps.len() {
                    return self.advance(now, false);
                }
                self.target = Some(target.clone());
                self.phase = WalkPhase::StepActive;
                self.entered = now;
                vec![
                    WalkEffect::Present { revision, index: self.index, target, pulse: false },
                    WalkEffect::Track(true),
                    WalkEffect::Coach(self.coach()),
                ]
            }
            E::GroundFailed { revision, error, used_vision } => {
                if self.stale(revision) || self.phase != WalkPhase::CapturingOrAnalyzing {
                    return vec![];
                }
                self.ground_failed(error, used_vision, now)
            }
            E::NeedSelection { revision } => {
                if self.stale(revision) || self.phase != WalkPhase::CapturingOrAnalyzing {
                    return vec![];
                }
                self.selection_resets += 1;
                // The step before is already "select": go back to it. Otherwise
                // put a select step in front of this one.
                if self.index > 0 && self.steps[self.index - 1].action == ExpectedAction::Select {
                    self.index -= 1;
                } else {
                    self.steps.insert(self.index, needs::select_step(None));
                    self.steps.truncate(MAX_STEPS);
                }
                self.reset_step();
                self.ground(Duration::ZERO, GroundMode::Quick, now)
            }
            E::Replanned { revision, steps } => {
                if self.stale(revision) || self.phase != WalkPhase::CapturingOrAnalyzing {
                    return vec![];
                }
                self.replans += 1;
                if self.continuing {
                    self.continuing = false;
                    if steps.is_empty() {
                        return self.complete(false);
                    }
                    self.steps.truncate(self.index + 1);
                    self.steps.extend(steps);
                    self.steps.truncate(MAX_STEPS);
                    return self.advance(now, false);
                }
                // Nothing new, or the same control again: the picture is the
                // next thing to try, on the plan as it was.
                let same = steps.first().is_none_or(|first| {
                    self.steps.get(self.index).is_some_and(|step| {
                        super::matching::normalize(&step.target.label) == super::matching::normalize(&first.target.label)
                    })
                });
                if same {
                    return self.look_or_fail(now);
                }
                self.steps.truncate(self.index);
                self.steps.extend(steps);
                self.steps.truncate(MAX_STEPS);
                self.ground(Duration::ZERO, GroundMode::Quick, now)
            }
            E::ReplanFailed { revision, .. } => {
                if self.stale(revision) || self.phase != WalkPhase::CapturingOrAnalyzing {
                    return vec![];
                }
                if self.continuing {
                    self.continuing = false;
                    return self.complete(false);
                }
                self.look_or_fail(now)
            }
            E::Presented { revision } => {
                if self.stale(revision) || self.phase != WalkPhase::StepActive {
                    return vec![];
                }
                self.waiting(now)
            }
            E::UserAction { revision } => {
                // An early click, before the ring is acknowledged, still counts.
                if self.stale(revision)
                    || !matches!(self.phase, WalkPhase::StepActive | WalkPhase::WaitingForUserAction)
                {
                    return vec![];
                }
                self.clicks = self.clicks.saturating_add(1);
                self.settling(true, true, now)
            }
            E::OffTarget { revision } => {
                if self.stale(revision) || self.phase != WalkPhase::WaitingForUserAction {
                    return vec![];
                }
                self.last_input = now;
                self.off_target = self.off_target.saturating_add(1);
                let Some(target) = self.target.clone().filter(|_| self.off_target == OFF_TARGET_PULSE)
                else {
                    return vec![];
                };
                self.hinted = true;
                vec![
                    WalkEffect::Present { revision, index: self.index, target, pulse: true },
                    WalkEffect::Coach(self.coach()),
                ]
            }
            E::Settled { revision, evidence, clicked } => {
                if self.stale(revision) || self.phase != WalkPhase::Advancing {
                    return vec![];
                }
                self.settled(evidence, clicked, now)
            }
            E::Changed { revision, evidence } => {
                if self.stale(revision)
                    || !matches!(self.phase, WalkPhase::StepActive | WalkPhase::WaitingForUserAction)
                {
                    return vec![];
                }
                self.phase = WalkPhase::Advancing;
                self.settled(evidence, true, now)
            }
            E::TargetMoved { revision, rect } => {
                let live = matches!(
                    self.phase,
                    WalkPhase::StepActive | WalkPhase::WaitingForUserAction
                );
                if self.stale(revision) || !live {
                    return vec![];
                }
                let Some(target) = self.target.as_mut() else {
                    return vec![];
                };
                target.rect = rect;
                let target = target.clone();
                vec![WalkEffect::Present { revision, index: self.index, target, pulse: false }]
            }
            E::TargetLost { revision } => {
                let live = matches!(
                    self.phase,
                    WalkPhase::StepActive | WalkPhase::WaitingForUserAction
                );
                if self.stale(revision) || !live {
                    return vec![];
                }
                // Gone while the person was acting on it, with more to do: it
                // may have worked (Enter on a menu item), so look before searching again.
                if self.phase == WalkPhase::WaitingForUserAction && self.index + 1 < self.steps.len() {
                    return self.settling(false, false, now);
                }
                let mode = self.regrounding_mode();
                self.ground(REGROUND_DEBOUNCE, mode, now)
            }
            E::Scrolled => {
                if self.phase != WalkPhase::WaitingForUserAction {
                    return vec![];
                }
                self.last_input = now;
                if self.target.as_ref().is_some_and(|t| t.grounding != super::Grounding::Uia) {
                    let mode = self.regrounding_mode();
                    self.ground(REGROUND_DEBOUNCE, mode, now)
                } else {
                    vec![]
                }
            }
            E::Foreground(state) => self.foreground(state, now),
            E::DisplaysChanged => {
                if matches!(
                    self.phase,
                    WalkPhase::StepActive | WalkPhase::WaitingForUserAction | WalkPhase::Advancing
                ) {
                    self.ground(REGROUND_DEBOUNCE, GroundMode::Quick, now)
                } else {
                    vec![]
                }
            }
            E::Command(command) => self.command(command, now),
            E::Escape if self.is_active() => self.pause(PauseReason::Escape, now),
            E::Escape => match self.phase {
                WalkPhase::Paused => vec![WalkEffect::Exit],
                WalkPhase::ErrorRecovery | WalkPhase::Completed => self.stop(),
                _ => vec![],
            },
            E::Tick(at) => self.tick(at, now),
        }
    }

    fn stale(&self, revision: u32) -> bool {
        revision != self.revision
    }

    fn start(&mut self, mut steps: Vec<PlannedStep>, now: Instant) -> Vec<WalkEffect> {
        if self.phase != WalkPhase::Idle {
            return vec![];
        }
        if steps.is_empty() {
            self.recovery = Some(Recovery::Failed {
                message: "There are no steps to show.".into(),
            });
            self.phase = WalkPhase::ErrorRecovery;
            self.fatal = true;
            return vec![WalkEffect::Coach(self.coach())];
        }
        steps.truncate(MAX_STEPS);
        self.steps = steps;
        self.index = 0;
        self.ground(Duration::ZERO, GroundMode::Quick, now)
    }

    /// Starts grounding the current step: hide the old highlight, stop
    /// polling, and ask for a new target. Bumping the revision drops every
    /// result still in flight.
    fn ground(&mut self, after: Duration, mode: GroundMode, now: Instant) -> Vec<WalkEffect> {
        self.revision += 1;
        self.phase = WalkPhase::CapturingOrAnalyzing;
        self.entered = now;
        self.target = None;
        self.recovery = None;
        self.pause = None;
        self.transients = 0;
        self.replanning = false;
        self.mode = if mode == GroundMode::Look && !self.can_look() { GroundMode::Quick } else { mode };
        vec![
            WalkEffect::Hide,
            WalkEffect::Track(false),
            WalkEffect::Ground {
                revision: self.revision,
                index: self.index,
                mode: self.mode,
                after,
                check_selection: self.selection_resets < MAX_SELECTION_RESETS,
            },
            WalkEffect::Coach(self.coach()),
        ]
    }

    /// Whether the vision model may still be asked about this step.
    fn can_look(&self) -> bool {
        self.model_calls < MAX_MODEL_CALLS && self.vision_this_step < MAX_VISION_PER_STEP
    }

    /// How to look for a step again: a target that was only ever found by
    /// the picture is not going to turn up in UI Automation.
    fn regrounding_mode(&self) -> GroundMode {
        match &self.target {
            Some(target) if target.grounding != super::Grounding::Uia && self.can_look() => GroundMode::Look,
            _ => GroundMode::Quick,
        }
    }

    /// The step could not be found by quicker means: use the picture, or say so.
    fn look_or_fail(&mut self, now: Instant) -> Vec<WalkEffect> {
        if self.can_look() {
            self.ground(Duration::ZERO, GroundMode::Look, now)
        } else if self.model_calls >= MAX_MODEL_CALLS {
            self.fail(Recovery::Budget)
        } else {
            self.fail(Recovery::NotFound { miss: None })
        }
    }

    fn spend_vision(&mut self) {
        self.vision_this_step = self.vision_this_step.saturating_add(1);
        self.model_calls = self.model_calls.saturating_add(1);
    }

    fn ground_failed(&mut self, error: GroundError, used_vision: bool, now: Instant) -> Vec<WalkEffect> {
        match error {
            GroundError::NotFound(miss) => {
                if used_vision {
                    self.spend_vision();
                }
                // It exists but is disabled, out of view or covered: a new plan
                // or a picture can't change that, so say so.
                if miss.is_some() {
                    return self.fail(Recovery::NotFound { miss });
                }
                if self.mode == GroundMode::Look {
                    // The picture was the last resort.
                    return if self.model_calls >= MAX_MODEL_CALLS {
                        self.fail(Recovery::Budget)
                    } else {
                        self.fail(Recovery::NotFound { miss: None })
                    };
                }
                if self.can_replan() {
                    self.revision += 1;
                    self.model_calls += 1;
                    self.replanning = true;
                    vec![
                        WalkEffect::Replan { revision: self.revision, index: self.index, done: self.index },
                        WalkEffect::Coach(self.coach()),
                    ]
                } else {
                    self.look_or_fail(now)
                }
            }
            GroundError::Transient(message) => {
                if used_vision {
                    self.spend_vision();
                }
                if self.transients == 0 {
                    let mode = self.mode;
                    let effects = self.ground(MIN_CAPTURE_GAP, mode, now);
                    self.transients = 1;
                    effects
                } else {
                    self.fail(Recovery::Failed { message })
                }
            }
            GroundError::NoText => self.fail(Recovery::NoText),
            GroundError::Fatal(message) => {
                self.fatal = true;
                self.fail(Recovery::Failed { message })
            }
        }
    }

    fn fail(&mut self, recovery: Recovery) -> Vec<WalkEffect> {
        self.revision += 1;
        self.phase = WalkPhase::ErrorRecovery;
        self.recovery = Some(recovery);
        self.target = None;
        self.replanning = false;
        vec![
            WalkEffect::Hide,
            WalkEffect::Track(false),
            WalkEffect::Coach(self.coach()),
        ]
    }

    fn waiting(&mut self, now: Instant) -> Vec<WalkEffect> {
        self.phase = WalkPhase::WaitingForUserAction;
        self.last_input = now;
        vec![WalkEffect::Coach(self.coach())]
    }

    fn reset_step(&mut self) {
        self.vision_this_step = 0;
        self.off_target = 0;
        self.hinted = false;
        self.clicks = 0;
        self.nothing_changed = false;
    }

    /// Whether the plan may be extended once more.
    fn can_replan(&self) -> bool {
        self.replans < MAX_REPLANS && self.model_calls < MAX_MODEL_CALLS
    }

    /// The person acted (or the control vanished): read what it shows before moving on.
    fn settling(&mut self, clicked: bool, present: bool, now: Instant) -> Vec<WalkEffect> {
        let Some(target) = self.target.clone() else {
            return vec![];
        };
        self.phase = WalkPhase::Advancing;
        self.last_input = now;
        let revision = self.revision;
        let mut effects = Vec::new();
        if present {
            effects.push(WalkEffect::Present { revision, index: self.index, target, pulse: false });
        }
        effects.push(WalkEffect::Settle { revision, index: self.index, clicked });
        effects.push(WalkEffect::Coach(self.coach()));
        effects
    }

    /// What the step's control showed after the person acted.
    fn settled(&mut self, evidence: Evidence, clicked: bool, now: Instant) -> Vec<WalkEffect> {
        // Selecting is the one step everything after it depends on, and only a
        // real selection finishes it: a click on the document selects nothing.
        if self.current().is_some_and(|step| step.action == ExpectedAction::Select) {
            return match evidence {
                Evidence::TextSelected => self.advance(now, true),
                Evidence::Nothing if !clicked => self.ground(REGROUND_DEBOUNCE, GroundMode::Quick, now),
                _ => {
                    self.hinted = true;
                    self.waiting(now)
                }
            };
        }
        let last = self.index + 1 >= self.steps.len();
        match evidence {
            Evidence::Nothing if !clicked => self.ground(REGROUND_DEBOUNCE, GroundMode::Quick, now),
            Evidence::Nothing if self.clicks < 2 => {
                self.nothing_changed = true;
                self.waiting(now)
            }
            Evidence::Nothing => self.advance(now, false),
            // A menu that just opened is not the end of a task.
            Evidence::Opened if last && self.can_replan() => self.replan_onward(),
            other => self.advance(now, other.proven()),
        }
    }

    /// Plans what comes after the current step, which is done.
    fn replan_onward(&mut self) -> Vec<WalkEffect> {
        self.revision += 1;
        self.model_calls += 1;
        self.continuing = true;
        self.replanning = true;
        self.phase = WalkPhase::CapturingOrAnalyzing;
        self.target = None;
        vec![
            WalkEffect::Hide,
            WalkEffect::Track(false),
            WalkEffect::Replan { revision: self.revision, index: self.index, done: self.index + 1 },
            WalkEffect::Coach(self.coach()),
        ]
    }

    /// Moves past the current step: to the next one, or to the end.
    /// `proven`: the control showed that the step worked.
    fn advance(&mut self, now: Instant, proven: bool) -> Vec<WalkEffect> {
        self.back = false;
        if self.index + 1 < self.steps.len() {
            self.index += 1;
            self.reset_step();
            self.ground(Duration::ZERO, GroundMode::Quick, now)
        } else {
            self.complete(proven)
        }
    }

    fn complete(&mut self, proven: bool) -> Vec<WalkEffect> {
        self.proven = proven;
        self.continuing = false;
        self.revision += 1;
        self.phase = WalkPhase::Completed;
        self.target = None;
        self.recovery = None;
        self.replanning = false;
        vec![
            WalkEffect::Hide,
            WalkEffect::Track(false),
            WalkEffect::Coach(self.coach()),
            WalkEffect::Finish { proven },
        ]
    }

    fn stop(&mut self) -> Vec<WalkEffect> {
        self.revision += 1;
        self.phase = WalkPhase::Idle;
        self.target = None;
        vec![WalkEffect::Hide, WalkEffect::Track(false), WalkEffect::Exit]
    }

    fn pause(&mut self, reason: PauseReason, now: Instant) -> Vec<WalkEffect> {
        self.pause = Some((reason, self.phase));
        self.revision += 1;
        self.phase = WalkPhase::Paused;
        self.entered = now;
        self.target = None;
        self.replanning = false;
        vec![
            WalkEffect::Hide,
            WalkEffect::Track(false),
            WalkEffect::Coach(self.coach()),
        ]
    }

    fn foreground(&mut self, state: ForegroundState, now: Instant) -> Vec<WalkEffect> {
        let reason = match state {
            ForegroundState::Other => PauseReason::ForegroundLost,
            ForegroundState::Minimized => PauseReason::Minimized,
            ForegroundState::Blocked => PauseReason::Blocked,
            ForegroundState::Source | ForegroundState::SameProcess => {
                let automatic = matches!(
                    self.pause,
                    Some((
                        PauseReason::ForegroundLost | PauseReason::Minimized | PauseReason::Blocked,
                        _
                    ))
                );
                return if self.phase == WalkPhase::Paused && automatic {
                    self.ground(Duration::ZERO, GroundMode::Quick, now)
                } else {
                    vec![]
                };
            }
        };
        if self.is_active() {
            self.pause(reason, now)
        } else {
            vec![]
        }
    }

    fn command(&mut self, command: WalkCommand, now: Instant) -> Vec<WalkEffect> {
        use WalkCommand as C;
        let flow = self.is_active() || (self.phase == WalkPhase::ErrorRecovery && !self.fatal);
        match command {
            C::Next | C::Skip
                if matches!(
                    self.phase,
                    WalkPhase::StepActive | WalkPhase::WaitingForUserAction
                ) || (self.phase == WalkPhase::ErrorRecovery && !self.fatal) =>
            {
                self.advance(now, false)
            }
            C::Back if flow && self.index > 0 => {
                self.index -= 1;
                self.back = true;
                self.reset_step();
                self.ground(Duration::ZERO, GroundMode::Quick, now)
            }
            C::Retry if self.phase == WalkPhase::ErrorRecovery && !self.fatal => {
                // Asked to try again: all the means, the picture included.
                self.vision_this_step = 0;
                self.ground(Duration::ZERO, GroundMode::Look, now)
            }
            C::Pause if self.is_active() => self.pause(PauseReason::User, now),
            C::Resume if self.phase == WalkPhase::Paused => self.ground(Duration::ZERO, GroundMode::Quick, now),
            C::Continue if self.phase == WalkPhase::Completed && !self.proven && self.can_replan() => {
                self.replan_onward()
            }
            C::Replay if self.phase == WalkPhase::Completed => {
                self.index = 0;
                self.back = false;
                self.reset_step();
                self.ground(Duration::ZERO, GroundMode::Quick, now)
            }
            C::Stop => self.stop(),
            _ => vec![],
        }
    }

    fn tick(&mut self, at: Instant, now: Instant) -> Vec<WalkEffect> {
        let at = at.max(now);
        match self.phase {
            WalkPhase::StepActive
                if at.saturating_duration_since(self.entered) >= PRESENT_TIMEOUT =>
            {
                self.waiting(at)
            }
            WalkPhase::WaitingForUserAction => {
                let idle = at.saturating_duration_since(self.last_input);
                if idle >= IDLE_PAUSE {
                    self.pause(PauseReason::Idle, at)
                } else if idle >= HINT_AFTER && !self.hinted {
                    self.hinted = true;
                    vec![WalkEffect::Coach(self.coach())]
                } else {
                    vec![]
                }
            }
            WalkPhase::Paused if at.saturating_duration_since(self.entered) >= PAUSE_EXIT => {
                vec![WalkEffect::Exit]
            }
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ExpectedAction, Grounding, Role, Seen, TargetSpec};
    use super::*;

    fn planned(label: &str) -> PlannedStep {
        PlannedStep {
            instruction: format!("Click {label}"),
            target: TargetSpec {
                label: label.into(),
                role: Role::Button,
                near: String::new(),
                ..Default::default()
            },
            action: ExpectedAction::Click,
            hint: format!("Look for {label}"),
            needs_selection: false,
        }
    }

    fn plan(count: usize) -> Vec<PlannedStep> {
        (0..count).map(|i| planned(&format!("step {i}"))).collect()
    }

    /// A re-planned route that starts with a different control.
    fn other_plan(count: usize) -> Vec<PlannedStep> {
        named_plan("other", count)
    }

    fn named_plan(name: &str, count: usize) -> Vec<PlannedStep> {
        (0..count).map(|i| planned(&format!("{name} {i}"))).collect()
    }

    fn target(grounding: Grounding) -> Target {
        Target {
            rect: Rect::new(100, 100, 80, 24),
            grounding,
            frame: Rect::new(0, 0, 800, 600),
            confidence: 0.9,
            next_was_visible: false,
            open: false,
            look: Seen::default(),
        }
    }

    fn at(base: Instant, seconds: u64) -> Instant {
        base + Duration::from_secs(seconds)
    }

    /// A walk that has started and is grounding step 0.
    fn started(count: usize) -> (Walk, Instant) {
        let now = Instant::now();
        let mut walk = Walk::new(now, 1);
        walk.step(WalkEvent::Start { steps: plan(count) }, now);
        (walk, now)
    }

    fn ground_with(walk: &mut Walk, grounding: Grounding, now: Instant) -> Vec<WalkEffect> {
        let revision = walk.revision();
        walk.step(
            WalkEvent::Grounded { revision, target: target(grounding), used_vision: false },
            now,
        )
    }

    /// A walk waiting for the person to act on step 0.
    fn waiting(count: usize, grounding: Grounding) -> (Walk, Instant) {
        let (mut walk, now) = started(count);
        ground_with(&mut walk, grounding, now);
        walk.step(WalkEvent::Presented { revision: walk.revision() }, now);
        assert_eq!(walk.phase(), WalkPhase::WaitingForUserAction);
        (walk, now)
    }

    fn grounds(effects: &[WalkEffect]) -> Vec<(u32, usize, GroundMode, Duration)> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                WalkEffect::Ground { revision, index, mode, after, .. } => {
                    Some((*revision, *index, *mode, *after))
                }
                _ => None,
            })
            .collect()
    }

    fn has(effects: &[WalkEffect], wanted: fn(&WalkEffect) -> bool) -> bool {
        effects.iter().any(wanted)
    }

    fn is_exit(effect: &WalkEffect) -> bool {
        matches!(effect, WalkEffect::Exit)
    }

    fn is_hide(effect: &WalkEffect) -> bool {
        matches!(effect, WalkEffect::Hide)
    }

    #[test]
    fn starting_grounds_the_first_step_and_hides_stale_highlights_first() {
        let now = Instant::now();
        let mut walk = Walk::new(now, 1);
        let effects = walk.step(WalkEvent::Start { steps: plan(3) }, now);
        assert_eq!(walk.phase(), WalkPhase::CapturingOrAnalyzing);
        assert!(matches!(effects[0], WalkEffect::Hide));
        assert!(matches!(effects[1], WalkEffect::Track(false)));
        assert_eq!(grounds(&effects), vec![(1, 0, GroundMode::Quick, Duration::ZERO)]);
        let WalkEffect::Coach(coach) = effects.last().unwrap() else {
            panic!("the coach is updated last");
        };
        assert_eq!((coach.index, coach.count), (0, 3));
        assert_eq!(coach.instruction, "Click step 0");
        assert_eq!(coach.status.as_deref(), Some("Finding it…"));
        assert!(!coach.can_back && !coach.can_next);
    }

    #[test]
    fn an_empty_plan_is_an_error_with_only_stop() {
        let now = Instant::now();
        let mut walk = Walk::new(now, 1);
        let effects = walk.step(WalkEvent::Start { steps: vec![] }, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert_eq!(effects.len(), 1);
        let coach = walk.coach();
        assert!(matches!(coach.recovery, Some(Recovery::Failed { .. })));
        assert!(!coach.can_next && !coach.can_retry && !coach.can_back);
    }

    #[test]
    fn plans_longer_than_the_cap_are_truncated() {
        let (walk, _) = started(MAX_STEPS + 5);
        assert_eq!(walk.coach().count, MAX_STEPS);
    }

    #[test]
    fn grounding_presents_the_target_and_the_overlay_ack_starts_the_wait() {
        let (mut walk, now) = started(2);
        let effects = ground_with(&mut walk, Grounding::Uia, now);
        assert_eq!(walk.phase(), WalkPhase::StepActive);
        assert!(matches!(
            &effects[0],
            WalkEffect::Present { revision: 1, index: 0, pulse: false, .. }
        ));
        assert!(matches!(effects[1], WalkEffect::Track(true)));
        walk.step(WalkEvent::Presented { revision: 1 }, now);
        assert_eq!(walk.phase(), WalkPhase::WaitingForUserAction);
    }

    #[test]
    fn a_missing_overlay_ack_times_out_into_waiting() {
        let (mut walk, now) = started(2);
        ground_with(&mut walk, Grounding::Uia, now);
        walk.step(WalkEvent::Tick(now + Duration::from_millis(100)), now);
        assert_eq!(walk.phase(), WalkPhase::StepActive);
        walk.step(WalkEvent::Tick(now + PRESENT_TIMEOUT), now);
        assert_eq!(walk.phase(), WalkPhase::WaitingForUserAction);
    }

    #[test]
    fn stale_revisions_cannot_move_the_walk() {
        let (mut walk, now) = started(3);
        let old = walk.revision();
        walk.step(WalkEvent::Command(WalkCommand::Pause), now);
        walk.step(WalkEvent::Command(WalkCommand::Resume), now);
        assert!(walk.revision() > old + 1);
        let before = walk.phase();
        for event in [
            WalkEvent::Grounded { revision: old, target: target(Grounding::Uia), used_vision: true },
            WalkEvent::GroundFailed { revision: old, error: GroundError::NotFound(None), used_vision: true },
            WalkEvent::Replanned { revision: old, steps: plan(2) },
            WalkEvent::ReplanFailed { revision: old, message: "x".into() },
            WalkEvent::Presented { revision: old },
            WalkEvent::UserAction { revision: old },
            WalkEvent::OffTarget { revision: old },
            WalkEvent::Settled { revision: old, evidence: Evidence::Toggled, clicked: true },
            WalkEvent::Changed { revision: old, evidence: Evidence::Toggled },
            WalkEvent::TargetMoved { revision: old, rect: Rect::new(0, 0, 9, 9) },
            WalkEvent::TargetLost { revision: old },
        ] {
            assert!(walk.step(event, now).is_empty());
            assert_eq!(walk.phase(), before);
        }
        assert_eq!(walk.coach().index, 0);
    }

    #[test]
    fn an_early_click_before_the_ring_is_acknowledged_still_counts() {
        let (mut walk, now) = started(2);
        assert!(walk.step(WalkEvent::UserAction { revision: walk.revision() }, now).is_empty());
        ground_with(&mut walk, Grounding::Uia, now);
        assert_eq!(walk.phase(), WalkPhase::StepActive);
        let effects = walk.step(WalkEvent::UserAction { revision: walk.revision() }, now);
        assert_eq!(walk.phase(), WalkPhase::Advancing);
        assert!(has(&effects, |e| matches!(e, WalkEffect::Settle { index: 0, clicked: true, .. })));
        assert_eq!(walk.coach().status.as_deref(), Some("Checking…"));
        // The late acknowledgement of the ring changes nothing.
        assert!(walk.step(WalkEvent::Presented { revision: walk.revision() }, now).is_empty());
        assert_eq!(walk.phase(), WalkPhase::Advancing);
    }

    /// A walk of `count` steps that has been clicked once and is settling.
    fn clicked(count: usize) -> (Walk, Instant) {
        let (mut walk, now) = waiting(count, Grounding::Uia);
        walk.step(WalkEvent::UserAction { revision: walk.revision() }, now);
        assert_eq!(walk.phase(), WalkPhase::Advancing);
        (walk, now)
    }

    fn settled(walk: &mut Walk, evidence: Evidence, clicked: bool, now: Instant) -> Vec<WalkEffect> {
        walk.step(WalkEvent::Settled { revision: walk.revision(), evidence, clicked }, now)
    }

    #[test]
    fn nothing_seen_and_no_click_grounds_again_after_the_debounce() {
        let (mut walk, now) = waiting(3, Grounding::Uia);
        // Enter on a menu item: the control vanishes with no click.
        let effects = walk.step(WalkEvent::TargetLost { revision: walk.revision() }, now);
        assert_eq!(walk.phase(), WalkPhase::Advancing);
        assert!(has(&effects, |e| matches!(e, WalkEffect::Settle { index: 0, clicked: false, .. })));
        assert!(!has(&effects, |e| matches!(e, WalkEffect::Present { .. })));
        let effects = settled(&mut walk, Evidence::Nothing, false, now);
        assert_eq!(grounds(&effects)[0].1, 0);
        assert_eq!(grounds(&effects)[0].3, REGROUND_DEBOUNCE);
        assert_eq!(walk.coach().index, 0);
    }

    #[test]
    fn a_first_click_that_changed_nothing_keeps_waiting_with_the_hint() {
        let (mut walk, now) = clicked(3);
        let effects = settled(&mut walk, Evidence::Nothing, true, now);
        assert_eq!(walk.phase(), WalkPhase::WaitingForUserAction);
        assert!(grounds(&effects).is_empty());
        assert_eq!(walk.coach().index, 0);
        assert_eq!(walk.coach().hint.as_deref(), Some("Nothing changed yet. Try again, or choose Skip."));
    }

    #[test]
    fn a_second_click_that_changed_nothing_advances_unproven() {
        let (mut walk, now) = clicked(2);
        settled(&mut walk, Evidence::Nothing, true, now);
        walk.step(WalkEvent::UserAction { revision: walk.revision() }, now);
        let effects = settled(&mut walk, Evidence::Nothing, true, now);
        assert_eq!(walk.coach().index, 1);
        assert_eq!(grounds(&effects)[0].1, 1);
        assert_eq!(walk.coach().hint, None);
    }

    #[test]
    fn any_other_evidence_advances() {
        for evidence in [
            Evidence::Toggled,
            Evidence::Valued,
            Evidence::Selected,
            Evidence::Opened,
            Evidence::NextVisible,
            Evidence::Gone,
            Evidence::Clicked,
        ] {
            let (mut walk, now) = clicked(2);
            let effects = settled(&mut walk, evidence, true, now);
            assert_eq!(walk.coach().index, 1, "{evidence:?}");
            assert_eq!(grounds(&effects)[0].1, 1);
        }
    }

    #[test]
    fn only_the_controls_own_state_makes_a_finish_proven() {
        for (evidence, proven) in [
            (Evidence::Toggled, true),
            (Evidence::Valued, true),
            (Evidence::Selected, true),
            (Evidence::Clicked, false),
            (Evidence::Gone, false),
            (Evidence::NextVisible, false),
        ] {
            let (mut walk, now) = clicked(1);
            let effects = settled(&mut walk, evidence, true, now);
            assert_eq!(walk.phase(), WalkPhase::Completed, "{evidence:?}");
            assert!(effects.contains(&WalkEffect::Finish { proven }));
            let coach = walk.coach();
            assert_eq!(coach.proven, proven);
            assert_eq!(coach.label, "step 0");
            assert_eq!(coach.can_continue, !proven);
        }
    }

    #[test]
    fn nothing_left_is_never_called_done() {
        // Skipping the last step proves nothing.
        let (mut walk, now) = waiting(1, Grounding::Uia);
        let effects = walk.step(WalkEvent::Command(WalkCommand::Skip), now);
        assert_eq!(walk.phase(), WalkPhase::Completed);
        assert!(has(&effects, |e| matches!(e, WalkEffect::Finish { proven: false })));
        assert!(!walk.coach().proven);
        // Nor does a click that changed nothing, twice.
        let (mut walk, now) = clicked(1);
        settled(&mut walk, Evidence::Nothing, true, now);
        walk.step(WalkEvent::UserAction { revision: walk.revision() }, now);
        settled(&mut walk, Evidence::Nothing, true, now);
        assert_eq!(walk.phase(), WalkPhase::Completed);
        assert!(!walk.coach().proven);
    }

    #[test]
    fn keyboard_changes_advance_a_step() {
        // Ctrl+B flips Bold with no click: the poll reports it.
        let (mut walk, now) = waiting(2, Grounding::Uia);
        let effects = walk.step(WalkEvent::Changed { revision: walk.revision(), evidence: Evidence::Toggled }, now);
        assert_eq!(walk.coach().index, 1);
        assert_eq!(grounds(&effects)[0].1, 1);
        // Even before the ring was acknowledged.
        let (mut walk, now) = started(1);
        ground_with(&mut walk, Grounding::Uia, now);
        assert_eq!(walk.phase(), WalkPhase::StepActive);
        walk.step(WalkEvent::Changed { revision: walk.revision(), evidence: Evidence::Opened }, now);
        assert_eq!(walk.phase(), WalkPhase::CapturingOrAnalyzing);
        // The last step finishing by keyboard is proven when the control says so.
        let (mut walk, now) = waiting(1, Grounding::Uia);
        walk.step(WalkEvent::Changed { revision: walk.revision(), evidence: Evidence::Toggled }, now);
        assert!(walk.coach().proven);
        // A selection made with Shift+arrows finishes a select step.
        let (mut walk, now) = selecting(2);
        walk.step(WalkEvent::Changed { revision: walk.revision(), evidence: Evidence::TextSelected }, now);
        assert_eq!(walk.coach().index, 1);
    }

    #[test]
    fn the_card_names_the_control_and_says_where_it_is() {
        let (mut walk, now) = started(2);
        let look = Seen { name: "Settings".into(), keys: "Ctrl+,".into(), toggle: None, role: Role::Button };
        let shown = Target { rect: Rect::new(700, 10, 60, 24), look, ..target(Grounding::Uia) };
        let revision = walk.revision();
        walk.step(WalkEvent::Grounded { revision, target: shown, used_vision: false }, now);
        walk.step(WalkEvent::Presented { revision: walk.revision() }, now);
        let coach = walk.coach();
        assert_eq!(coach.instruction, "Click \u{201c}Settings\u{201d}.");
        assert_eq!(coach.detail, "It's at the top right. Next: \u{201c}step 1\u{201d}. Or press Ctrl+,.");
        assert!(!coach.unsure);
        // Nothing read from the control: the planner's wording stays.
        let (plain, _) = waiting(2, Grounding::Uia);
        assert_eq!(plain.coach().instruction, "Click step 0");
    }

    #[test]
    fn a_picture_target_says_it_is_a_guess() {
        let (walk, _) = waiting(2, Grounding::VisionSnapped);
        let coach = walk.coach();
        assert!(coach.unsure);
        assert!(coach.detail.starts_with("I think it's this one. Check the name first."), "{}", coach.detail);
        assert!(coach.detail.contains("It's at the top left."));
    }

    #[test]
    fn an_open_menu_is_skipped_forward_but_not_after_back() {
        let now = Instant::now();
        let mut walk = Walk::new(now, 1);
        walk.step(WalkEvent::Start { steps: plan(3) }, now);
        let open = Target { open: true, ..target(Grounding::Uia) };
        let revision = walk.revision();
        let effects = walk.step(WalkEvent::Grounded { revision, target: open.clone(), used_vision: false }, now);
        assert_eq!(walk.coach().index, 1, "already open: on to the next");
        assert_eq!(grounds(&effects)[0].1, 1);
        // Go back to it: it is shown, though it is open.
        walk.step(WalkEvent::Command(WalkCommand::Back), now);
        assert_eq!(walk.coach().index, 0);
        let revision = walk.revision();
        walk.step(WalkEvent::Grounded { revision, target: open.clone(), used_vision: false }, now);
        assert_eq!(walk.phase(), WalkPhase::StepActive);
        assert_eq!(walk.coach().index, 0);
        // The last step is never skipped.
        let mut last = Walk::new(now, 1);
        last.step(WalkEvent::Start { steps: plan(1) }, now);
        let revision = last.revision();
        last.step(WalkEvent::Grounded { revision, target: open, used_vision: false }, now);
        assert_eq!(last.phase(), WalkPhase::StepActive);
    }

    #[test]
    fn a_menu_opened_last_continues_the_route() {
        let (mut walk, now) = clicked(1);
        let effects = settled(&mut walk, Evidence::Opened, true, now);
        assert_eq!(walk.phase(), WalkPhase::CapturingOrAnalyzing);
        assert!(has(&effects, |e| matches!(e, WalkEffect::Replan { index: 0, done: 1, .. })));
        assert_eq!(walk.coach().status.as_deref(), Some("Looking again…"));
        // The new steps go after the current one and the walk moves on to them.
        let revision = walk.revision();
        let effects = walk.step(WalkEvent::Replanned { revision, steps: plan(2) }, now);
        assert_eq!(walk.coach().count, 3);
        assert_eq!(walk.coach().index, 1);
        assert_eq!(grounds(&effects)[0].1, 1);
        // Nothing to add, or a failed re-plan, ends it without a claim that it worked.
        for failed in [false, true] {
            let (mut walk, now) = clicked(1);
            settled(&mut walk, Evidence::Opened, true, now);
            let revision = walk.revision();
            let event = if failed {
                WalkEvent::ReplanFailed { revision, message: "x".into() }
            } else {
                WalkEvent::Replanned { revision, steps: vec![] }
            };
            let effects = walk.step(event, now);
            assert_eq!(walk.phase(), WalkPhase::Completed);
            assert!(has(&effects, |e| matches!(e, WalkEffect::Finish { proven: false })));
        }
        // With no re-plans left, an opened menu just ends the walk.
        let (mut walk, now) = clicked(1);
        walk.replans = MAX_REPLANS;
        settled(&mut walk, Evidence::Opened, true, now);
        assert_eq!(walk.phase(), WalkPhase::Completed);
    }

    #[test]
    fn keep_going_after_an_unproven_finish_plans_onward() {
        let (mut walk, now) = clicked(1);
        settled(&mut walk, Evidence::Clicked, true, now);
        assert!(walk.coach().can_continue);
        let effects = walk.step(WalkEvent::Command(WalkCommand::Continue), now);
        assert!(has(&effects, |e| matches!(e, WalkEffect::Replan { done: 1, .. })));
        let revision = walk.revision();
        walk.step(WalkEvent::Replanned { revision, steps: plan(1) }, now);
        assert_eq!(walk.coach().count, 2);
        assert_eq!(walk.coach().index, 1);
        // A proven finish has nothing to continue, and neither does a walk out of re-plans.
        let (mut proven, now) = clicked(1);
        settled(&mut proven, Evidence::Toggled, true, now);
        assert!(proven.step(WalkEvent::Command(WalkCommand::Continue), now).is_empty());
        let (mut spent, now) = clicked(1);
        spent.replans = MAX_REPLANS;
        settled(&mut spent, Evidence::Clicked, true, now);
        assert!(!spent.coach().can_continue);
        assert!(spent.step(WalkEvent::Command(WalkCommand::Continue), now).is_empty());
    }

    #[test]
    fn last_step_completes_and_replay_restarts_from_zero() {
        let (mut walk, now) = waiting(1, Grounding::Uia);
        walk.step(WalkEvent::UserAction { revision: walk.revision() }, now);
        let effects = settled(&mut walk, Evidence::Toggled, true, now);
        assert_eq!(walk.phase(), WalkPhase::Completed);
        assert!(has(&effects, is_hide));
        assert!(has(&effects, |e| matches!(e, WalkEffect::Finish { proven: true })));
        let coach = walk.coach();
        assert_eq!(coach.status.as_deref(), Some("Done"));
        assert!(coach.can_replay && !coach.can_next);
        assert_eq!(coach.instruction, "");

        let effects = walk.step(WalkEvent::Command(WalkCommand::Replay), now);
        assert_eq!(walk.phase(), WalkPhase::CapturingOrAnalyzing);
        assert_eq!(grounds(&effects)[0].1, 0);
    }

    #[test]
    fn next_and_skip_advance_without_verification_and_back_returns() {
        let (mut walk, now) = waiting(3, Grounding::Uia);
        let effects = walk.step(WalkEvent::Command(WalkCommand::Skip), now);
        assert_eq!(grounds(&effects)[0].1, 1);
        ground_with(&mut walk, Grounding::Uia, now);
        walk.step(WalkEvent::Presented { revision: walk.revision() }, now);
        assert!(walk.coach().can_back);
        let effects = walk.step(WalkEvent::Command(WalkCommand::Back), now);
        assert_eq!(grounds(&effects)[0].1, 0);
        // Back at the first step does nothing.
        ground_with(&mut walk, Grounding::Uia, now);
        assert!(walk.step(WalkEvent::Command(WalkCommand::Back), now).is_empty());
        // Next on the last step completes.
        let (mut last, now) = waiting(1, Grounding::Uia);
        last.step(WalkEvent::Command(WalkCommand::Next), now);
        assert_eq!(last.phase(), WalkPhase::Completed);
    }

    #[test]
    fn escape_pauses_and_resume_regrounds_current_step() {
        let (mut walk, now) = waiting(3, Grounding::Uia);
        walk.step(WalkEvent::Command(WalkCommand::Skip), now);
        ground_with(&mut walk, Grounding::Uia, now);
        walk.step(WalkEvent::Presented { revision: walk.revision() }, now);
        let before = walk.revision();
        let effects = walk.step(WalkEvent::Escape, now);
        assert_eq!(walk.phase(), WalkPhase::Paused);
        assert!(walk.revision() > before);
        assert!(has(&effects, is_hide));
        assert!(matches!(effects[1], WalkEffect::Track(false)));
        assert_eq!(walk.coach().pause, Some(PauseReason::Escape));
        // The first pause remembers where it was; resume grounds the same step.
        let effects = walk.step(WalkEvent::Command(WalkCommand::Resume), now);
        assert_eq!(walk.phase(), WalkPhase::CapturingOrAnalyzing);
        assert_eq!(grounds(&effects)[0].1, 1);
        assert_eq!(walk.coach().pause, None);
    }

    #[test]
    fn a_second_escape_while_paused_exits() {
        let (mut walk, now) = waiting(2, Grounding::Uia);
        walk.step(WalkEvent::Escape, now);
        assert_eq!(walk.step(WalkEvent::Escape, now), vec![WalkEffect::Exit]);
    }

    #[test]
    fn explicit_pause_resumes_only_when_asked() {
        let (mut walk, now) = waiting(2, Grounding::Uia);
        walk.step(WalkEvent::Command(WalkCommand::Pause), now);
        assert_eq!(walk.coach().pause, Some(PauseReason::User));
        // Coming back to the app does not undo a pause the person asked for.
        assert!(walk.step(WalkEvent::Foreground(ForegroundState::Source), now).is_empty());
        assert_eq!(walk.phase(), WalkPhase::Paused);
        // Pausing again is a no-op.
        assert!(walk.step(WalkEvent::Command(WalkCommand::Pause), now).is_empty());
    }

    #[test]
    fn foreground_loss_auto_pauses_and_return_auto_resumes() {
        for (state, reason) in [
            (ForegroundState::Other, PauseReason::ForegroundLost),
            (ForegroundState::Minimized, PauseReason::Minimized),
            (ForegroundState::Blocked, PauseReason::Blocked),
        ] {
            let (mut walk, now) = waiting(2, Grounding::Uia);
            walk.step(WalkEvent::Foreground(state), now);
            assert_eq!(walk.phase(), WalkPhase::Paused);
            assert_eq!(walk.coach().pause, Some(reason));
            let effects = walk.step(WalkEvent::Foreground(ForegroundState::SameProcess), now);
            assert_eq!(walk.phase(), WalkPhase::CapturingOrAnalyzing);
            assert_eq!(grounds(&effects).len(), 1);
        }
        let (mut walk, now) = waiting(2, Grounding::Uia);
        assert!(walk.step(WalkEvent::Foreground(ForegroundState::Source), now).is_empty());
        assert_eq!(walk.phase(), WalkPhase::WaitingForUserAction);
    }

    #[test]
    fn off_target_clicks_pulse_the_ring_and_show_the_hint() {
        let (mut walk, now) = waiting(2, Grounding::Uia);
        let revision = walk.revision();
        assert!(walk.step(WalkEvent::OffTarget { revision }, now).is_empty());
        assert_eq!(walk.coach().hint, None);
        let effects = walk.step(WalkEvent::OffTarget { revision }, now);
        assert!(matches!(&effects[0], WalkEffect::Present { pulse: true, .. }));
        assert_eq!(walk.coach().hint.as_deref(), Some("Look for step 0"));
        assert_eq!(walk.phase(), WalkPhase::WaitingForUserAction);
        // Further misses do not re-pulse.
        assert!(walk.step(WalkEvent::OffTarget { revision }, now).is_empty());
    }

    #[test]
    fn idling_shows_a_hint_then_pauses_then_exits() {
        let (mut walk, now) = waiting(2, Grounding::Uia);
        assert!(walk.step(WalkEvent::Tick(at(now, 10)), now).is_empty());
        assert_eq!(walk.coach().hint, None);
        let effects = walk.step(WalkEvent::Tick(now + HINT_AFTER), now);
        assert!(matches!(effects.as_slice(), [WalkEffect::Coach(_)]));
        assert!(walk.coach().hint.is_some());
        // The hint is shown once.
        assert!(walk.step(WalkEvent::Tick(at(now, 60)), now).is_empty());
        walk.step(WalkEvent::Tick(now + IDLE_PAUSE), now);
        assert_eq!(walk.phase(), WalkPhase::Paused);
        assert_eq!(walk.coach().pause, Some(PauseReason::Idle));
        let paused_at = now + IDLE_PAUSE;
        assert!(walk.step(WalkEvent::Tick(paused_at + Duration::from_secs(60)), now).is_empty());
        let effects = walk.step(WalkEvent::Tick(paused_at + PAUSE_EXIT), now);
        assert_eq!(effects, vec![WalkEffect::Exit]);
    }

    #[test]
    fn input_resets_the_idle_clock() {
        let (mut walk, now) = waiting(2, Grounding::Uia);
        let revision = walk.revision();
        walk.step(WalkEvent::OffTarget { revision }, at(now, 40));
        walk.step(WalkEvent::Tick(at(now, 80)), at(now, 80));
        assert_eq!(walk.coach().hint, None);
    }

    #[test]
    fn the_target_following_the_window_updates_the_highlight_in_place() {
        let (mut walk, now) = waiting(2, Grounding::Uia);
        let revision = walk.revision();
        let moved = Rect::new(140, 120, 80, 24);
        let effects = walk.step(WalkEvent::TargetMoved { revision, rect: moved }, now);
        let [WalkEffect::Present { target, revision: r, .. }] = effects.as_slice() else {
            panic!("one present expected, got {effects:?}");
        };
        assert_eq!((target.rect, *r), (moved, revision));
        assert_eq!(walk.target().unwrap().rect, moved);
        assert_eq!(walk.revision(), revision);
    }

    #[test]
    fn a_lost_target_regrounds_after_the_debounce() {
        // On the last step there is nothing next to have moved on to.
        let (mut walk, now) = waiting(1, Grounding::Uia);
        let effects = walk.step(WalkEvent::TargetLost { revision: walk.revision() }, now);
        assert!(has(&effects, is_hide));
        let ground = grounds(&effects);
        assert_eq!(ground.len(), 1);
        assert_eq!(ground[0].3, REGROUND_DEBOUNCE);
        assert_eq!(walk.phase(), WalkPhase::CapturingOrAnalyzing);
        assert!(walk.target().is_none());
    }

    #[test]
    fn scroll_regrounds_only_vision_targets() {
        let (mut uia, now) = waiting(2, Grounding::Uia);
        assert!(uia.step(WalkEvent::Scrolled, now).is_empty());
        assert_eq!(uia.phase(), WalkPhase::WaitingForUserAction);

        let (mut vision, now) = waiting(2, Grounding::Vision);
        let effects = vision.step(WalkEvent::Scrolled, now);
        assert_eq!(vision.phase(), WalkPhase::CapturingOrAnalyzing);
        assert_eq!(grounds(&effects)[0].3, REGROUND_DEBOUNCE);
        // Scrolling outside the waiting phase is ignored.
        assert!(vision.step(WalkEvent::Scrolled, now).is_empty());
    }

    #[test]
    fn display_changes_reground_with_ui_automation_only() {
        let (mut walk, now) = waiting(2, Grounding::Uia);
        let effects = walk.step(WalkEvent::DisplaysChanged, now);
        let ground = grounds(&effects);
        assert_eq!(ground[0].2, GroundMode::Quick);
        assert_eq!(ground[0].3, REGROUND_DEBOUNCE);
        // Nothing to re-ground while idle or paused.
        let (mut paused, now) = waiting(2, Grounding::Uia);
        paused.step(WalkEvent::Command(WalkCommand::Pause), now);
        assert!(paused.step(WalkEvent::DisplaysChanged, now).is_empty());
    }

    fn fail(walk: &mut Walk, used_vision: bool, now: Instant) -> Vec<WalkEffect> {
        let revision = walk.revision();
        walk.step(
            WalkEvent::GroundFailed { revision, error: GroundError::NotFound(None), used_vision },
            now,
        )
    }

    #[test]
    fn second_not_found_triggers_replan_then_error_recovery() {
        let (mut walk, now) = started(3);
        // The first miss re-plans from this screen (one planning call + one re-plan so far).
        let effects = fail(&mut walk, false, now);
        assert!(matches!(effects[0], WalkEffect::Replan { index: 0, .. }));
        assert_eq!(walk.phase(), WalkPhase::CapturingOrAnalyzing);
        assert_eq!(walk.coach().status.as_deref(), Some("Looking again…"));
        // The re-plan returns new steps and grounding restarts on the first of them.
        let revision = walk.revision();
        let effects = walk.step(WalkEvent::Replanned { revision, steps: other_plan(2) }, now);
        assert_eq!(grounds(&effects).len(), 1);
        assert_eq!(grounds(&effects)[0].2, GroundMode::Quick);
        assert_eq!(walk.coach().count, 2);
        assert_eq!(walk.coach().status.as_deref(), Some("Finding it…"));
        // Later misses re-plan until the budget (three) is spent.
        for round in 1..MAX_REPLANS {
            let effects = fail(&mut walk, false, now);
            assert!(matches!(effects[0], WalkEffect::Replan { .. }));
            let revision = walk.revision();
            walk.step(WalkEvent::Replanned { revision, steps: named_plan(&format!("round {round}"), 2) }, now);
        }
        // Then the picture is the next thing to try.
        let effects = fail(&mut walk, false, now);
        assert_eq!(grounds(&effects)[0].2, GroundMode::Look);
        // When that fails too, the person is asked.
        let effects = fail(&mut walk, true, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert!(has(&effects, is_hide));
        let coach = walk.coach();
        assert_eq!(coach.recovery, Some(Recovery::NotFound { miss: None }));
        assert!(coach.can_retry && coach.can_next);
        let label = &walk.steps()[coach.index].target.label;
        assert_eq!(coach.hint, Some(format!("Look for {label}")));
        // The steps that were left are named, so the person can carry on alone.
        let next = &walk.steps()[coach.index + 1].target.label;
        assert!(coach.status.unwrap().ends_with(&format!(" After it: \u{201c}{next}\u{201d}.")));
    }

    #[test]
    fn a_missing_control_replans_before_using_the_picture() {
        let (mut walk, now) = started(3);
        let calls = walk.model_calls;
        let effects = fail(&mut walk, false, now);
        assert!(grounds(&effects).is_empty(), "no picture yet");
        assert!(matches!(effects[0], WalkEffect::Replan { index: 0, done: 0, .. }));
        assert_eq!(walk.model_calls, calls + 1);
        // A different first control is grounded the quick way.
        let revision = walk.revision();
        let effects = walk.step(WalkEvent::Replanned { revision, steps: other_plan(2) }, now);
        assert_eq!(grounds(&effects)[0].1, 0);
        assert_eq!(grounds(&effects)[0].2, GroundMode::Quick);
        assert_eq!(walk.steps()[0].target.label, "other 0");
    }

    #[test]
    fn the_same_answer_twice_uses_the_picture() {
        let (mut walk, now) = started(3);
        fail(&mut walk, false, now);
        let revision = walk.revision();
        // The re-plan starts with the control that was just missed (in other words).
        let mut again = plan(2);
        again[0].target.label = "STEP 0".into();
        let effects = walk.step(WalkEvent::Replanned { revision, steps: again }, now);
        let ground = grounds(&effects);
        assert_eq!((ground.len(), ground[0].1, ground[0].2), (1, 0, GroundMode::Look));
        // The plan stays as it was.
        assert_eq!(walk.coach().count, 3);
        assert_eq!(walk.steps()[0].target.label, "step 0");
    }

    #[test]
    fn an_empty_replan_keeps_the_original_step_for_retry() {
        let (mut walk, now) = started(3);
        fail(&mut walk, false, now);
        let revision = walk.revision();
        let effects = walk.step(WalkEvent::Replanned { revision, steps: vec![] }, now);
        assert_eq!(grounds(&effects)[0].2, GroundMode::Look);
        assert_eq!(walk.steps().len(), 3);
        // The picture finds nothing either.
        fail(&mut walk, true, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert_eq!(walk.coach().recovery, Some(Recovery::NotFound { miss: None }));
        assert_eq!(walk.steps().len(), 3);
        let effects = walk.step(WalkEvent::Command(WalkCommand::Retry), now);
        assert_eq!((grounds(&effects)[0].1, grounds(&effects)[0].2), (0, GroundMode::Look));
    }

    #[test]
    fn with_no_replans_left_a_quick_miss_goes_to_the_picture_and_then_to_recovery() {
        let (mut walk, now) = started(2);
        walk.replans = MAX_REPLANS;
        let effects = fail(&mut walk, false, now);
        assert_eq!(grounds(&effects)[0].2, GroundMode::Look);
        // Vision was not available (no OCR): the job reports a plain miss.
        fail(&mut walk, false, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert_eq!(walk.coach().recovery, Some(Recovery::NotFound { miss: None }));
    }

    #[test]
    fn a_replan_that_finds_nothing_says_so_after_the_picture_finds_nothing() {
        let (mut walk, now) = waiting(3, Grounding::Uia);
        walk.step(WalkEvent::Command(WalkCommand::Next), now);
        fail(&mut walk, false, now);
        let revision = walk.revision();
        walk.step(WalkEvent::Replanned { revision, steps: vec![] }, now);
        let effects = fail(&mut walk, true, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert_eq!(walk.coach().recovery, Some(Recovery::NotFound { miss: None }));
        assert!(!has(&effects, |e| matches!(e, WalkEffect::Finish { .. })));
    }

    #[test]
    fn an_empty_replan_before_any_step_is_not_found_rather_than_done() {
        let (mut walk, now) = started(3);
        fail(&mut walk, false, now);
        let revision = walk.revision();
        walk.step(WalkEvent::Replanned { revision, steps: vec![] }, now);
        let effects = fail(&mut walk, true, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert_eq!(walk.coach().recovery, Some(Recovery::NotFound { miss: None }));
        assert!(!has(&effects, |e| matches!(e, WalkEffect::Finish { .. })));
        assert_eq!(walk.steps().len(), 3);
    }

    #[test]
    fn a_failed_replan_uses_the_picture_and_then_asks_the_person() {
        let (mut walk, now) = started(3);
        fail(&mut walk, false, now);
        let revision = walk.revision();
        let effects = walk.step(WalkEvent::ReplanFailed { revision, message: "model".into() }, now);
        assert_eq!(grounds(&effects)[0].2, GroundMode::Look);
        fail(&mut walk, true, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert_eq!(walk.coach().recovery, Some(Recovery::NotFound { miss: None }));
    }

    #[test]
    fn a_replan_keeps_finished_steps_and_caps_the_total() {
        let (mut walk, now) = waiting(4, Grounding::Uia);
        walk.step(WalkEvent::Command(WalkCommand::Skip), now);
        fail(&mut walk, false, now);
        let revision = walk.revision();
        walk.step(WalkEvent::Replanned { revision, steps: other_plan(20) }, now);
        assert_eq!(walk.coach().count, MAX_STEPS);
        assert_eq!(walk.coach().index, 1);
        assert_eq!(walk.steps()[0].instruction, "Click step 0");
    }

    #[test]
    fn budget_exhaustion_lands_in_error_recovery_with_a_quick_retry() {
        let (mut walk, now) = started(3);
        walk.model_calls = MAX_MODEL_CALLS;
        // No call is left for a re-plan or the picture.
        fail(&mut walk, false, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert_eq!(walk.coach().recovery, Some(Recovery::Budget));
        assert_eq!(walk.coach().status.as_deref(), Some("Out of automatic attempts"));
        let effects = walk.step(WalkEvent::Command(WalkCommand::Retry), now);
        let ground = grounds(&effects);
        assert_eq!(ground.len(), 1);
        assert_eq!(ground[0].2, GroundMode::Quick);
        // A miss with no calls left stays a budget failure.
        fail(&mut walk, false, now);
        assert_eq!(walk.coach().recovery, Some(Recovery::Budget));
    }

    #[test]
    fn each_step_gets_at_most_two_vision_locates() {
        let (mut walk, now) = started(3);
        walk.step(WalkEvent::Command(WalkCommand::Pause), now);
        // Two vision locates already spent on this step.
        walk.vision_this_step = MAX_VISION_PER_STEP;
        let effects = walk.step(WalkEvent::Command(WalkCommand::Resume), now);
        assert_eq!(grounds(&effects)[0].2, GroundMode::Quick);
        // A miss now replans from the screen instead of spending a third locate.
        let effects = fail(&mut walk, false, now);
        assert!(matches!(effects[0], WalkEffect::Replan { .. }));
        // With no re-plan left either, it asks the person rather than look again.
        let (mut walk, now) = started(3);
        walk.vision_this_step = MAX_VISION_PER_STEP;
        walk.replans = MAX_REPLANS;
        fail(&mut walk, false, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
    }

    #[test]
    fn retry_restores_the_vision_allowance() {
        let (mut walk, now) = started(3);
        walk.vision_this_step = MAX_VISION_PER_STEP;
        walk.replans = MAX_REPLANS;
        let revision = walk.revision();
        walk.step(
            WalkEvent::GroundFailed { revision, error: GroundError::NotFound(None), used_vision: false },
            now,
        );
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        let effects = walk.step(WalkEvent::Command(WalkCommand::Retry), now);
        assert_eq!(grounds(&effects)[0].2, GroundMode::Look);
    }

    #[test]
    fn a_transient_failure_retries_once_after_the_capture_gap() {
        let (mut walk, now) = started(2);
        let revision = walk.revision();
        let effects = walk.step(
            WalkEvent::GroundFailed {
                revision,
                error: GroundError::Transient("slow".into()),
                used_vision: false,
            },
            now,
        );
        let ground = grounds(&effects);
        assert_eq!(ground.len(), 1);
        assert_eq!(ground[0].3, MIN_CAPTURE_GAP);
        assert!(ground[0].0 > revision);
        assert_eq!(walk.phase(), WalkPhase::CapturingOrAnalyzing);
        // The second one is reported.
        let revision = walk.revision();
        walk.step(
            WalkEvent::GroundFailed {
                revision,
                error: GroundError::Transient("slow again".into()),
                used_vision: false,
            },
            now,
        );
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert_eq!(
            walk.coach().recovery,
            Some(Recovery::Failed { message: "slow again".into() })
        );
    }

    #[test]
    fn a_fatal_failure_offers_only_stop() {
        let (mut walk, now) = started(3);
        let revision = walk.revision();
        walk.step(
            WalkEvent::GroundFailed {
                revision,
                error: GroundError::Fatal("administrator".into()),
                used_vision: false,
            },
            now,
        );
        let coach = walk.coach();
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert!(!coach.can_next && !coach.can_back && !coach.can_retry);
        for command in [WalkCommand::Next, WalkCommand::Skip, WalkCommand::Back, WalkCommand::Retry] {
            assert!(walk.step(WalkEvent::Command(command), now).is_empty());
        }
        let effects = walk.step(WalkEvent::Command(WalkCommand::Stop), now);
        assert!(has(&effects, is_exit));
    }

    #[test]
    fn stop_exits_from_any_phase_and_drops_in_flight_work() {
        let (mut walk, now) = started(3);
        let revision = walk.revision();
        let effects = walk.step(WalkEvent::Command(WalkCommand::Stop), now);
        assert!(matches!(
            effects.as_slice(),
            [WalkEffect::Hide, WalkEffect::Track(false), WalkEffect::Exit]
        ));
        assert!(walk.step(
            WalkEvent::Grounded { revision, target: target(Grounding::Uia), used_vision: false },
            now
        )
        .is_empty());
    }

    #[test]
    fn escape_ends_a_failed_or_finished_walkthrough_instead_of_hanging() {
        let (mut walk, now) = started(2);
        walk.replans = MAX_REPLANS;
        fail(&mut walk, false, now);
        fail(&mut walk, true, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert!(has(&walk.step(WalkEvent::Escape, now), is_exit));

        let (mut done, now) = waiting(1, Grounding::Uia);
        done.step(WalkEvent::Command(WalkCommand::Next), now);
        assert!(has(&done.step(WalkEvent::Escape, now), is_exit));
    }

    #[test]
    fn commands_in_the_wrong_phase_do_nothing() {
        let (mut walk, now) = started(2);
        for command in [WalkCommand::Next, WalkCommand::Resume, WalkCommand::Replay, WalkCommand::Retry] {
            assert!(walk.step(WalkEvent::Command(command), now).is_empty());
        }
        assert_eq!(walk.phase(), WalkPhase::CapturingOrAnalyzing);
        // A walk that never started ignores everything but Stop.
        let mut idle = Walk::new(now, 1);
        assert!(idle.step(WalkEvent::Escape, now).is_empty());
        assert!(idle.step(WalkEvent::Foreground(ForegroundState::Other), now).is_empty());
        assert!(idle.step(WalkEvent::Tick(now), now).is_empty());
    }

    #[test]
    fn coach_state_serializes_for_the_webview() {
        let (walk, _) = started(2);
        let json = serde_json::to_value(walk.coach()).unwrap();
        assert_eq!(json["phase"], "capturing_or_analyzing");
        assert_eq!(json["status"], "Finding it…");
        assert_eq!(json["can_back"], false);
        let recovery = serde_json::to_value(Recovery::Failed { message: "x".into() }).unwrap();
        assert_eq!(recovery, serde_json::json!({"kind": "failed", "message": "x"}));
        assert_eq!(serde_json::to_value(Recovery::NotFound { miss: None }).unwrap(), serde_json::json!({"kind": "not_found", "miss": null}));
        assert_eq!(serde_json::to_value(PauseReason::ForegroundLost).unwrap(), "foreground_lost");
        assert_eq!(serde_json::from_str::<WalkCommand>("\"replay\"").unwrap(), WalkCommand::Replay);
    }

    fn selecting(count: usize) -> (Walk, Instant) {
        let now = Instant::now();
        let mut walk = Walk::new(now, 1);
        let mut steps = plan(count);
        steps[0].action = ExpectedAction::Select;
        walk.step(WalkEvent::Start { steps }, now);
        ground_with(&mut walk, Grounding::Uia, now);
        walk.step(WalkEvent::Presented { revision: walk.revision() }, now);
        (walk, now)
    }

    #[test]
    fn a_select_step_without_a_selection_keeps_waiting_with_the_hint() {
        let (mut walk, now) = selecting(2);
        let revision = walk.revision();
        walk.step(WalkEvent::UserAction { revision }, now);
        let effects = walk.step(WalkEvent::Settled { revision, evidence: Evidence::Nothing, clicked: true }, now);
        assert_eq!(walk.phase(), WalkPhase::WaitingForUserAction);
        assert_eq!(walk.coach().index, 0);
        assert!(grounds(&effects).is_empty());
        assert!(walk.coach().hint.is_some());
        // The same highlight takes the next try.
        walk.step(WalkEvent::UserAction { revision }, now);
        assert_eq!(walk.phase(), WalkPhase::Advancing);
        walk.step(WalkEvent::Settled { revision, evidence: Evidence::TextSelected, clicked: true }, now);
        assert_eq!(walk.coach().index, 1);
    }

    #[test]
    fn next_still_skips_a_select_step() {
        let (mut walk, now) = selecting(2);
        walk.step(WalkEvent::Command(WalkCommand::Next), now);
        assert_eq!(walk.coach().index, 1);
    }

    /// Whether the Ground effect among `effects` asks for the selection check.
    fn checks_selection(effects: &[WalkEffect]) -> bool {
        effects
            .iter()
            .find_map(|effect| match effect {
                WalkEffect::Ground { check_selection, .. } => Some(*check_selection),
                _ => None,
            })
            .expect("a grounding job")
    }

    /// Grounds, presents and skips the step in front of the walk.
    fn skip_current(walk: &mut Walk, now: Instant) -> Vec<WalkEffect> {
        ground_with(walk, Grounding::Uia, now);
        walk.step(WalkEvent::Presented { revision: walk.revision() }, now);
        walk.step(WalkEvent::Command(WalkCommand::Next), now)
    }

    /// A walk grounding step `index` (which needs a selection) of `count`.
    fn grounding_flagged(index: usize, count: usize) -> (Walk, Instant) {
        let now = Instant::now();
        let mut walk = Walk::new(now, 1);
        let mut steps = plan(count);
        steps[index].needs_selection = true;
        if index > 0 {
            steps[index - 1].action = ExpectedAction::Select;
        }
        walk.step(WalkEvent::Start { steps }, now);
        for _ in 0..index {
            skip_current(&mut walk, now);
        }
        assert_eq!(walk.coach().index, index);
        (walk, now)
    }

    #[test]
    fn a_lost_selection_goes_back_to_the_select_step() {
        // The step before is the select step: go back to it.
        let (mut walk, now) = grounding_flagged(1, 3);
        let revision = walk.revision();
        let effects = walk.step(WalkEvent::NeedSelection { revision }, now);
        assert_eq!(walk.coach().index, 0);
        assert_eq!(walk.coach().count, 3);
        assert_eq!(grounds(&effects).len(), 1);
        assert_eq!(grounds(&effects)[0].1, 0);
        // No select step before it: one goes in at this index.
        let (mut walk, now) = grounding_flagged(0, 2);
        let revision = walk.revision();
        let effects = walk.step(WalkEvent::NeedSelection { revision }, now);
        assert_eq!(walk.coach().index, 0);
        assert_eq!(walk.coach().count, 3);
        assert_eq!(walk.steps()[0].action, ExpectedAction::Select);
        assert!(walk.steps()[1].needs_selection);
        assert_eq!(grounds(&effects)[0].1, 0);
        // A stale answer changes nothing.
        walk.step(WalkEvent::NeedSelection { revision }, now);
        assert_eq!(walk.coach().count, 3);
    }

    #[test]
    fn the_selection_check_gives_up_after_two_tries() {
        let (mut walk, now) = grounding_flagged(0, 1);
        let revision = walk.revision();
        let effects = walk.step(WalkEvent::NeedSelection { revision }, now);
        assert!(checks_selection(&effects));
        // Back on the select step, the person selects, and the flagged step comes again.
        let first = skip_current(&mut walk, now);
        assert!(checks_selection(&first));
        let revision = walk.revision();
        let effects = walk.step(WalkEvent::NeedSelection { revision }, now);
        assert!(!checks_selection(&effects), "two resets are all a walkthrough gets");
        let after = skip_current(&mut walk, now);
        assert!(!checks_selection(&after));
    }

    #[test]
    fn a_select_step_with_no_text_area_asks_for_the_document() {
        let (mut walk, now) = started(2);
        let revision = walk.revision();
        walk.step(WalkEvent::GroundFailed { revision, error: GroundError::NoText, used_vision: false }, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert_eq!(walk.coach().recovery, Some(Recovery::NoText));
        assert_eq!(walk.coach().status.as_deref(), Some("Open the document you want to change, then choose Retry."));
        assert!(walk.coach().can_retry);
    }

    #[test]
    fn the_card_says_why_a_control_cannot_be_shown() {
        let say = not_found_text;
        assert_eq!(say(Some(Miss::Disabled), "Bold", None), "\u{201c}Bold\u{201d} is greyed out right now.");
        assert_eq!(
            say(Some(Miss::Offscreen), "Size", Some("Font")),
            "\u{201c}Size\u{201d} is out of view. Scroll to find it, then choose Retry."
        );
        assert_eq!(
            say(Some(Miss::Covered), "Settings", None),
            "Something is covering \u{201c}Settings\u{201d}. Move it, then choose Retry."
        );
        assert_eq!(
            say(None, "Size", Some("Font")),
            "I can't find \u{201c}Size\u{201d}. It may be under \u{201c}Font\u{201d}."
        );
        assert_eq!(say(None, "Settings", None), "I can't find \u{201c}Settings\u{201d} on this screen.");
    }

    #[test]
    fn a_control_that_is_there_but_unusable_is_reported_at_once() {
        for miss in [Miss::Disabled, Miss::Offscreen, Miss::Covered] {
            let (mut walk, now) = started(3);
            let revision = walk.revision();
            let effects = walk.step(
                WalkEvent::GroundFailed { revision, error: GroundError::NotFound(Some(miss)), used_vision: false },
                now,
            );
            // No re-plan and no picture: neither can fix it.
            assert!(grounds(&effects).is_empty());
            assert!(!has(&effects, |e| matches!(e, WalkEffect::Replan { .. })));
            assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
            assert_eq!(walk.coach().recovery, Some(Recovery::NotFound { miss: Some(miss) }));
            assert_eq!(walk.coach().status, Some(not_found_text(Some(miss), "step 0", None)));
        }
    }

    #[test]
    fn the_card_names_the_step_before_when_it_cannot_find_a_later_one() {
        let (mut walk, now) = waiting(3, Grounding::Uia);
        walk.step(WalkEvent::Command(WalkCommand::Skip), now);
        walk.replans = MAX_REPLANS;
        fail(&mut walk, false, now);
        fail(&mut walk, true, now);
        assert_eq!(
            walk.coach().status.as_deref(),
            Some("I can't find \u{201c}step 1\u{201d}. It may be under \u{201c}step 0\u{201d}. After it: \u{201c}step 2\u{201d}.")
        );
    }
}
