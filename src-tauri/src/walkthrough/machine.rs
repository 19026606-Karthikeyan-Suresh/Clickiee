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
    ExpectedAction, Target, TargetSpec, needs, MAX_SELECTION_RESETS,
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
    NotFound,
    Budget,
    /// A select step found no document or text box to point at.
    NoText,
    Failed { message: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum GroundError {
    /// The control is not on screen (or the model could not find it).
    NotFound,
    /// Worth one more try: a capture timed out or focus could not be restored.
    Transient(String),
    /// A select step found no document or text box.
    NoText,
    /// Retrying cannot help, such as an app running as administrator.
    Fatal(String),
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verification {
    Verified,
    Unverified,
}

/// What should be true after a step, used to verify it without a model call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Expectation {
    None,
    /// A control appears, such as the "Save As" menu item.
    ElementAppears { target: TargetSpec },
    /// The target goes away, such as a menu or dialog closing. A toggle
    /// button never goes away, so its state flipping also counts.
    TargetGone,
    /// An on/off control such as Bold or Word wrap changed state.
    Toggled,
    /// Text is highlighted in the target (after a [`ExpectedAction::Select`] step).
    ///
    /// [`ExpectedAction::Select`]: super::ExpectedAction::Select
    TextSelected,
    /// The foreground title contains this text (at most 60 characters).
    TitleContains { text: String },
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
    Settled { revision: u32, verification: Verification },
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
    /// UI Automation, then the vision model within budget.
    Full,
    UiaOnly,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WalkEffect {
    /// `check_selection`: first look for selected text if the step needs it.
    Ground { revision: u32, index: usize, mode: GroundMode, after: Duration, check_selection: bool },
    /// Plan again from the screen after step `index` couldn't be found.
    Replan { revision: u32, index: usize },
    Present { revision: u32, index: usize, target: Target, pulse: bool },
    /// Clear the highlight now, without a fade.
    Hide,
    Coach(CoachState),
    /// Sleep for the settle time, verify the step's expectation, post `Settled`.
    Settle { revision: u32, index: usize },
    /// Start or stop polling the target and the window.
    Track(bool),
    /// Schedule `Exit` after the done-linger.
    Finish,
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
    pub status: Option<&'static str>,
    pub pause: Option<PauseReason>,
    pub recovery: Option<Recovery>,
    pub can_back: bool,
    pub can_next: bool,
    pub can_retry: bool,
    pub can_replay: bool,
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
            mode: GroundMode::Full,
            transients: 0,
            fatal: false,
            replanning: false,
            selection_resets: 0,
        }
    }

    pub fn phase(&self) -> WalkPhase {
        self.phase
    }

    #[cfg(test)]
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
            WalkPhase::CapturingOrAnalyzing if self.replanning => Some("Looking again…"),
            WalkPhase::CapturingOrAnalyzing => Some("Finding it…"),
            WalkPhase::Advancing => Some("Checking…"),
            WalkPhase::Completed => Some("Done"),
            WalkPhase::Paused => Some(match self.pause.map(|(reason, _)| reason) {
                Some(PauseReason::ForegroundLost) => "Paused: switch back to the app",
                Some(PauseReason::Minimized) => "Paused: the app is minimized",
                Some(PauseReason::Blocked) => "Paused: this window is private",
                Some(PauseReason::Idle) => "Paused: no activity",
                Some(PauseReason::Escape | PauseReason::User) | None => "Paused",
            }),
            WalkPhase::ErrorRecovery => match &self.recovery {
                Some(Recovery::NotFound) => Some("Couldn't find it on screen"),
                Some(Recovery::Budget) => Some("Out of automatic attempts"),
                Some(Recovery::NoText) => Some("Open the document you want to change, then choose Retry."),
                Some(Recovery::Failed { .. }) | None => None,
            },
        };
        CoachState {
            phase: self.phase,
            index: self.index,
            count: self.steps.len(),
            instruction: step.map(|s| s.instruction.clone()).unwrap_or_default(),
            hint: step
                .filter(|s| (self.hinted || self.recovery.is_some()) && !s.hint.is_empty())
                .map(|s| s.hint.clone()),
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
                self.ground(Duration::ZERO, false, now)
            }
            E::Replanned { revision, steps } => {
                if self.stale(revision) || self.phase != WalkPhase::CapturingOrAnalyzing {
                    return vec![];
                }
                self.replans += 1;
                // The step could not be found, so nothing left to do is not
                // "done": say so, and keep the plan so Retry and Skip still work.
                if steps.is_empty() {
                    return self.fail(Recovery::NotFound);
                }
                self.steps.truncate(self.index);
                self.steps.extend(steps);
                self.steps.truncate(MAX_STEPS);
                self.ground(Duration::ZERO, false, now)
            }
            E::ReplanFailed { revision, .. } => {
                if self.stale(revision) || self.phase != WalkPhase::CapturingOrAnalyzing {
                    return vec![];
                }
                self.fail(Recovery::NotFound)
            }
            E::Presented { revision } => {
                if self.stale(revision) || self.phase != WalkPhase::StepActive {
                    return vec![];
                }
                self.waiting(now)
            }
            E::UserAction { revision } => {
                if self.stale(revision) || self.phase != WalkPhase::WaitingForUserAction {
                    return vec![];
                }
                let Some(target) = self.target.clone() else {
                    return vec![];
                };
                self.phase = WalkPhase::Advancing;
                self.last_input = now;
                vec![
                    WalkEffect::Present { revision, index: self.index, target, pulse: false },
                    WalkEffect::Settle { revision, index: self.index },
                    WalkEffect::Coach(self.coach()),
                ]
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
            E::Settled { revision, verification } => {
                if self.stale(revision) || self.phase != WalkPhase::Advancing {
                    return vec![];
                }
                // Selecting is the one step whose effect is cheap to check and
                // that everything after it depends on: a click on Bold with
                // nothing selected changes nothing. Keep waiting, with the hint.
                let selecting = self.current().is_some_and(|step| {
                    step.action == ExpectedAction::Select && step.expect == Expectation::TextSelected
                });
                if selecting && verification == Verification::Unverified {
                    self.hinted = true;
                    return self.waiting(now);
                }
                self.advance(now)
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
                self.ground(REGROUND_DEBOUNCE, false, now)
            }
            E::Scrolled => {
                if self.phase != WalkPhase::WaitingForUserAction {
                    return vec![];
                }
                self.last_input = now;
                if self.target.as_ref().is_some_and(|t| t.grounding != super::Grounding::Uia) {
                    self.ground(REGROUND_DEBOUNCE, false, now)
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
                    self.ground(REGROUND_DEBOUNCE, true, now)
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
        self.ground(Duration::ZERO, false, now)
    }

    /// Starts grounding the current step: hide the old highlight, stop
    /// polling, and ask for a new target. Bumping the revision drops every
    /// result still in flight.
    fn ground(&mut self, after: Duration, uia_only: bool, now: Instant) -> Vec<WalkEffect> {
        self.revision += 1;
        self.phase = WalkPhase::CapturingOrAnalyzing;
        self.entered = now;
        self.target = None;
        self.recovery = None;
        self.pause = None;
        self.transients = 0;
        self.replanning = false;
        self.mode = if !uia_only
            && self.model_calls < MAX_MODEL_CALLS
            && self.vision_this_step < MAX_VISION_PER_STEP
        {
            GroundMode::Full
        } else {
            GroundMode::UiaOnly
        };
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

    fn spend_vision(&mut self) {
        self.vision_this_step = self.vision_this_step.saturating_add(1);
        self.model_calls = self.model_calls.saturating_add(1);
    }

    fn ground_failed(&mut self, error: GroundError, used_vision: bool, now: Instant) -> Vec<WalkEffect> {
        match error {
            GroundError::NotFound => {
                if used_vision {
                    self.spend_vision();
                }
                let out_of_calls = self.model_calls >= MAX_MODEL_CALLS;
                let tried_everything = used_vision || self.mode == GroundMode::UiaOnly;
                if tried_everything && self.replans < MAX_REPLANS && !out_of_calls {
                    self.revision += 1;
                    self.model_calls += 1;
                    self.replanning = true;
                    vec![
                        WalkEffect::Replan { revision: self.revision, index: self.index },
                        WalkEffect::Coach(self.coach()),
                    ]
                } else if out_of_calls {
                    self.fail(Recovery::Budget)
                } else {
                    self.fail(Recovery::NotFound)
                }
            }
            GroundError::Transient(message) => {
                if used_vision {
                    self.spend_vision();
                }
                if self.transients == 0 {
                    let effects = self.ground(MIN_CAPTURE_GAP, false, now);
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
    }

    /// Moves past the current step: to the next one, or to the end.
    fn advance(&mut self, now: Instant) -> Vec<WalkEffect> {
        if self.index + 1 < self.steps.len() {
            self.index += 1;
            self.reset_step();
            self.ground(Duration::ZERO, false, now)
        } else {
            self.complete()
        }
    }

    fn complete(&mut self) -> Vec<WalkEffect> {
        self.revision += 1;
        self.phase = WalkPhase::Completed;
        self.target = None;
        self.recovery = None;
        self.replanning = false;
        vec![
            WalkEffect::Hide,
            WalkEffect::Track(false),
            WalkEffect::Coach(self.coach()),
            WalkEffect::Finish,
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
                    self.ground(Duration::ZERO, false, now)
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
                self.advance(now)
            }
            C::Back if flow && self.index > 0 => {
                self.index -= 1;
                self.reset_step();
                self.ground(Duration::ZERO, false, now)
            }
            C::Retry if self.phase == WalkPhase::ErrorRecovery && !self.fatal => {
                self.vision_this_step = 0;
                self.ground(Duration::ZERO, false, now)
            }
            C::Pause if self.is_active() => self.pause(PauseReason::User, now),
            C::Resume if self.phase == WalkPhase::Paused => self.ground(Duration::ZERO, false, now),
            C::Replay if self.phase == WalkPhase::Completed => {
                self.index = 0;
                self.reset_step();
                self.ground(Duration::ZERO, false, now)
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
    use super::super::{ExpectedAction, Grounding, Role};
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
            expect: Expectation::TargetGone,
            hint: format!("Look for {label}"),
            needs_selection: false,
        }
    }

    fn plan(count: usize) -> Vec<PlannedStep> {
        (0..count).map(|i| planned(&format!("step {i}"))).collect()
    }

    fn target(grounding: Grounding) -> Target {
        Target {
            rect: Rect::new(100, 100, 80, 24),
            grounding,
            frame: Rect::new(0, 0, 800, 600),
            confidence: 0.9,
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
        assert_eq!(grounds(&effects), vec![(1, 0, GroundMode::Full, Duration::ZERO)]);
        let WalkEffect::Coach(coach) = effects.last().unwrap() else {
            panic!("the coach is updated last");
        };
        assert_eq!((coach.index, coach.count), (0, 3));
        assert_eq!(coach.instruction, "Click step 0");
        assert_eq!(coach.status, Some("Finding it…"));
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
            WalkEvent::GroundFailed { revision: old, error: GroundError::NotFound, used_vision: true },
            WalkEvent::Replanned { revision: old, steps: plan(2) },
            WalkEvent::ReplanFailed { revision: old, message: "x".into() },
            WalkEvent::Presented { revision: old },
            WalkEvent::UserAction { revision: old },
            WalkEvent::OffTarget { revision: old },
            WalkEvent::Settled { revision: old, verification: Verification::Verified },
            WalkEvent::TargetMoved { revision: old, rect: Rect::new(0, 0, 9, 9) },
            WalkEvent::TargetLost { revision: old },
        ] {
            assert!(walk.step(event, now).is_empty());
            assert_eq!(walk.phase(), before);
        }
        assert_eq!(walk.coach().index, 0);
    }

    #[test]
    fn user_action_ignored_until_presented() {
        let (mut walk, now) = started(2);
        ground_with(&mut walk, Grounding::Uia, now);
        assert_eq!(walk.phase(), WalkPhase::StepActive);
        assert!(walk.step(WalkEvent::UserAction { revision: walk.revision() }, now).is_empty());
        assert_eq!(walk.phase(), WalkPhase::StepActive);
        walk.step(WalkEvent::Presented { revision: walk.revision() }, now);
        let effects = walk.step(WalkEvent::UserAction { revision: walk.revision() }, now);
        assert_eq!(walk.phase(), WalkPhase::Advancing);
        assert!(has(&effects, |e| matches!(e, WalkEffect::Settle { index: 0, .. })));
        assert_eq!(walk.coach().status, Some("Checking…"));
    }

    #[test]
    fn unverified_settle_still_advances() {
        let (mut walk, now) = waiting(3, Grounding::Uia);
        walk.step(WalkEvent::UserAction { revision: walk.revision() }, now);
        let effects = walk.step(
            WalkEvent::Settled { revision: walk.revision(), verification: Verification::Unverified },
            now,
        );
        assert_eq!(walk.phase(), WalkPhase::CapturingOrAnalyzing);
        assert_eq!(walk.coach().index, 1);
        assert_eq!(grounds(&effects).len(), 1);
        assert_eq!(grounds(&effects)[0].1, 1);
    }

    #[test]
    fn last_step_completes_and_replay_restarts_from_zero() {
        let (mut walk, now) = waiting(1, Grounding::Uia);
        walk.step(WalkEvent::UserAction { revision: walk.revision() }, now);
        let effects = walk.step(
            WalkEvent::Settled { revision: walk.revision(), verification: Verification::Verified },
            now,
        );
        assert_eq!(walk.phase(), WalkPhase::Completed);
        assert!(has(&effects, is_hide));
        assert!(has(&effects, |e| matches!(e, WalkEffect::Finish)));
        let coach = walk.coach();
        assert_eq!(coach.status, Some("Done"));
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
        let (mut walk, now) = waiting(2, Grounding::Uia);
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
        assert_eq!(ground[0].2, GroundMode::UiaOnly);
        assert_eq!(ground[0].3, REGROUND_DEBOUNCE);
        // Nothing to re-ground while idle or paused.
        let (mut paused, now) = waiting(2, Grounding::Uia);
        paused.step(WalkEvent::Command(WalkCommand::Pause), now);
        assert!(paused.step(WalkEvent::DisplaysChanged, now).is_empty());
    }

    fn fail(walk: &mut Walk, used_vision: bool, now: Instant) -> Vec<WalkEffect> {
        let revision = walk.revision();
        walk.step(
            WalkEvent::GroundFailed { revision, error: GroundError::NotFound, used_vision },
            now,
        )
    }

    #[test]
    fn second_not_found_triggers_replan_then_error_recovery() {
        let (mut walk, now) = started(3);
        // The first failure replans (one outline call + one locate + one replan so far).
        let effects = fail(&mut walk, true, now);
        assert!(matches!(effects[0], WalkEffect::Replan { index: 0, .. }));
        assert_eq!(walk.phase(), WalkPhase::CapturingOrAnalyzing);
        assert_eq!(walk.coach().status, Some("Looking again…"));
        // The replan returns new steps and grounding restarts on the first of them.
        let revision = walk.revision();
        let effects = walk.step(WalkEvent::Replanned { revision, steps: plan(2) }, now);
        assert_eq!(grounds(&effects).len(), 1);
        assert_eq!(walk.coach().count, 2);
        assert_eq!(walk.coach().status, Some("Finding it…"));
        // A second failure replans once more.
        let effects = fail(&mut walk, true, now);
        assert!(matches!(effects[0], WalkEffect::Replan { .. }));
        let revision = walk.revision();
        walk.step(WalkEvent::Replanned { revision, steps: plan(2) }, now);
        // The replan budget is spent: the third failure asks the person.
        let effects = fail(&mut walk, true, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert!(has(&effects, is_hide));
        let coach = walk.coach();
        assert_eq!(coach.recovery, Some(Recovery::NotFound));
        assert!(coach.can_retry && coach.can_next);
        assert_eq!(coach.hint.as_deref(), Some("Look for step 0"));
    }

    #[test]
    fn a_ui_automation_only_failure_without_vision_goes_straight_to_recovery() {
        let (mut walk, now) = started(2);
        // Vision was not available (no OCR): the job reports a plain miss.
        fail(&mut walk, false, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert_eq!(walk.coach().recovery, Some(Recovery::NotFound));
    }

    #[test]
    fn a_replan_that_finds_nothing_says_so() {
        let (mut walk, now) = waiting(3, Grounding::Uia);
        walk.step(WalkEvent::Command(WalkCommand::Next), now);
        fail(&mut walk, true, now);
        let revision = walk.revision();
        let effects = walk.step(WalkEvent::Replanned { revision, steps: vec![] }, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert_eq!(walk.coach().recovery, Some(Recovery::NotFound));
        assert!(!has(&effects, |e| matches!(e, WalkEffect::Finish)));
    }

    #[test]
    fn an_empty_replan_before_any_step_is_not_found_rather_than_done() {
        let (mut walk, now) = started(3);
        fail(&mut walk, true, now);
        let revision = walk.revision();
        let effects = walk.step(WalkEvent::Replanned { revision, steps: vec![] }, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert_eq!(walk.coach().recovery, Some(Recovery::NotFound));
        assert!(!has(&effects, |e| matches!(e, WalkEffect::Finish)));
        assert_eq!(walk.steps().len(), 3);
    }

    #[test]
    fn a_failed_replan_asks_the_person() {
        let (mut walk, now) = started(3);
        fail(&mut walk, true, now);
        let revision = walk.revision();
        walk.step(WalkEvent::ReplanFailed { revision, message: "model".into() }, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert_eq!(walk.coach().recovery, Some(Recovery::NotFound));
    }

    #[test]
    fn a_replan_keeps_finished_steps_and_caps_the_total() {
        let (mut walk, now) = waiting(4, Grounding::Uia);
        walk.step(WalkEvent::Command(WalkCommand::Skip), now);
        fail(&mut walk, true, now);
        let revision = walk.revision();
        walk.step(WalkEvent::Replanned { revision, steps: plan(20) }, now);
        assert_eq!(walk.coach().count, MAX_STEPS);
        assert_eq!(walk.coach().index, 1);
        assert_eq!(walk.steps()[0].instruction, "Click step 0");
    }

    #[test]
    fn budget_exhaustion_lands_in_error_recovery_with_uia_only_retry() {
        let (mut walk, now) = started(3);
        walk.model_calls = MAX_MODEL_CALLS - 1;
        // The last allowed call is a vision locate that fails: no replan is possible.
        fail(&mut walk, true, now);
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        assert_eq!(walk.coach().recovery, Some(Recovery::Budget));
        assert_eq!(walk.coach().status, Some("Out of automatic attempts"));
        let effects = walk.step(WalkEvent::Command(WalkCommand::Retry), now);
        let ground = grounds(&effects);
        assert_eq!(ground.len(), 1);
        assert_eq!(ground[0].2, GroundMode::UiaOnly);
        // A UI Automation miss with no calls left stays a budget failure.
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
        assert_eq!(grounds(&effects)[0].2, GroundMode::UiaOnly);
        // A miss now replans from the screen instead of spending a third locate.
        let effects = fail(&mut walk, false, now);
        assert!(matches!(effects[0], WalkEffect::Replan { .. }));
    }

    #[test]
    fn retry_restores_the_vision_allowance() {
        let (mut walk, now) = started(3);
        walk.vision_this_step = MAX_VISION_PER_STEP;
        walk.replans = MAX_REPLANS;
        let revision = walk.revision();
        walk.step(
            WalkEvent::GroundFailed { revision, error: GroundError::NotFound, used_vision: false },
            now,
        );
        assert_eq!(walk.phase(), WalkPhase::ErrorRecovery);
        let effects = walk.step(WalkEvent::Command(WalkCommand::Retry), now);
        assert_eq!(grounds(&effects)[0].2, GroundMode::Full);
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
        fail(&mut walk, false, now);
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
        assert_eq!(serde_json::to_value(Recovery::NotFound).unwrap(), serde_json::json!({"kind": "not_found"}));
        assert_eq!(serde_json::to_value(PauseReason::ForegroundLost).unwrap(), "foreground_lost");
        assert_eq!(serde_json::from_str::<WalkCommand>("\"replay\"").unwrap(), WalkCommand::Replay);
    }

    fn selecting(count: usize) -> (Walk, Instant) {
        let now = Instant::now();
        let mut walk = Walk::new(now, 1);
        let mut steps = plan(count);
        steps[0].action = ExpectedAction::Select;
        steps[0].expect = Expectation::TextSelected;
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
        let effects = walk.step(WalkEvent::Settled { revision, verification: Verification::Unverified }, now);
        assert_eq!(walk.phase(), WalkPhase::WaitingForUserAction);
        assert_eq!(walk.coach().index, 0);
        assert!(grounds(&effects).is_empty());
        assert!(walk.coach().hint.is_some());
        // The same highlight takes the next try.
        walk.step(WalkEvent::UserAction { revision }, now);
        assert_eq!(walk.phase(), WalkPhase::Advancing);
        walk.step(WalkEvent::Settled { revision, verification: Verification::Verified }, now);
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
            steps[index - 1].expect = Expectation::TextSelected;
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
        assert_eq!(walk.coach().status, Some("Open the document you want to change, then choose Retry."));
        assert!(walk.coach().can_retry);
    }
}
