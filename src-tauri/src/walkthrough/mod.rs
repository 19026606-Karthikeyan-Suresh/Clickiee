//! Interactive on-screen walkthroughs.
//!
//! A walkthrough is a short plan of steps the person performs themselves. Each
//! step is grounded against the live screen (UI Automation first, the vision
//! model as a budgeted fallback), highlighted on click-through overlays and
//! advanced when the person acts on the target.
//!
//! Everything here is pure: no OS calls, no model calls, no I/O. It depends
//! only on [`crate::platform`] geometry types and `serde`, so the state
//! machine, coordinate math and candidate scoring can be tested exhaustively.
//! The actor that runs the effects lives in `app::walkthrough`.

#[cfg(test)]
mod eval;
#[cfg(test)]
pub mod fixture;
pub mod geometry;
pub mod machine;
pub mod matching;

use crate::platform::Rect;
use serde::{Deserialize, Serialize};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

/// When the current "Show me how" request started, until its first step is shown.
static FIRST_STEP: Mutex<Option<Instant>> = Mutex::new(None);

/// Debug builds only: prints how long a stage took, as `[clickiee time] stage N ms`.
pub fn log_stage(stage: &str, started: Instant) {
    if cfg!(debug_assertions) {
        eprintln!("[clickiee time] {stage} {} ms", started.elapsed().as_millis());
    }
}

/// Starts the clock for `first_step`.
pub fn start_first_step() {
    *FIRST_STEP.lock().unwrap() = Some(Instant::now());
}

/// Logs `first_step` the first time a step is shown after [`start_first_step`].
pub fn finish_first_step() {
    if let Some(started) = FIRST_STEP.lock().unwrap().take() {
        log_stage("first_step", started);
    }
}

pub use machine::{
    CoachState, Expectation, ForegroundState, GroundError, GroundMode,
    Verification, Walk, WalkCommand, WalkEffect, WalkEvent, WalkPhase,
};

/// Plan size and model budgets for one whole walkthrough.
pub const MAX_STEPS: usize = 10;
/// Outline + locates + replans, whole walkthrough.
pub const MAX_MODEL_CALLS: u8 = 20;
/// Vision locates per step (reset by Retry, still capped by [`MAX_MODEL_CALLS`]).
pub const MAX_VISION_PER_STEP: u8 = 2;
pub const MAX_REPLANS: u8 = 2;

/// Minimum time between two window captures.
pub const MIN_CAPTURE_GAP: Duration = Duration::from_millis(1500);
/// Coalesces wheel, resize and target-lost bursts into one re-grounding.
pub const REGROUND_DEBOUNCE: Duration = Duration::from_millis(500);
/// How long a presented step waits for the overlay's acknowledgement.
pub const PRESENT_TIMEOUT: Duration = Duration::from_millis(400);
/// After the person's action, before verifying its effect.
pub const SETTLE: Duration = Duration::from_millis(350);
pub const VERIFY_POLLS: u8 = 3;
/// Target bounds, window state and foreground polling interval.
pub const POLL: Duration = Duration::from_millis(250);
pub const DISPLAY_POLL: Duration = Duration::from_secs(1);
/// Idle in a waiting step before the fallback hint appears.
pub const HINT_AFTER: Duration = Duration::from_secs(45);
/// No input while waiting this long pauses the walkthrough.
pub const IDLE_PAUSE: Duration = Duration::from_secs(600);
/// Paused this long ends the walkthrough.
pub const PAUSE_EXIT: Duration = Duration::from_secs(900);
pub const DONE_LINGER: Duration = Duration::from_secs(6);
pub const UIA_FIND_BUDGET: Duration = Duration::from_millis(1500);
pub const UIA_MAX_NODES: usize = 2500;
/// Longest image edge sent to the vision model: a multiple of 28 (Qwen2.5-VL patch size).
pub const VISION_MAX_EDGE: u32 = 1344;
/// Off-target clicks before the ring pulses.
pub const OFF_TARGET_PULSE: u8 = 2;

/// The kind of control a step points at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Button,
    MenuItem,
    Tab,
    TextField,
    Checkbox,
    Radio,
    Link,
    ListItem,
    TreeItem,
    ComboBox,
    Slider,
    #[default]
    Other,
}

/// How a step's control is found on screen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetSpec {
    /// Visible text or name of the control, at most 80 characters, scrubbed.
    pub label: String,
    pub role: Role,
    /// Optional nearby visible text for disambiguation, at most 80 characters ("" for none).
    #[serde(default)]
    pub near: String,
}

/// What the person is expected to do to the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpectedAction {
    Click,
    DoubleClick,
    RightClick,
    Type,
    Scroll,
    /// Highlight text inside the target (a document or text box) by dragging
    /// across it. Only a real selection completes the step.
    Select,
    /// Nothing to do; the step completes through Next.
    Observe,
}

/// One step of the plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedStep {
    /// At most 200 characters, scrubbed, second person ("Click File").
    pub instruction: String,
    pub target: TargetSpec,
    pub action: ExpectedAction,
    pub expect: Expectation,
    /// Fallback hint shown after [`HINT_AFTER`] or failed groundings, at most 160 characters.
    pub hint: String,
}

/// What the webview may see about a step: no target labels beyond the instruction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StepSummary {
    pub instruction: String,
}

impl From<&PlannedStep> for StepSummary {
    fn from(step: &PlannedStep) -> Self {
        Self {
            instruction: step.instruction.clone(),
        }
    }
}

/// How a target was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Grounding {
    Uia,
    Vision,
    /// A vision box snapped to a UI Automation element.
    VisionSnapped,
}

/// A located, validated control.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    /// Physical virtual-desktop pixels.
    pub rect: Rect,
    pub grounding: Grounding,
    /// The source window's frame (extended bounds) when grounded.
    pub frame: Rect,
    /// 0..1: the matcher score, or 0.5 for a raw vision box.
    pub confidence: f32,
}

/// What the coach card shows and which walkthrough it belongs to.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CoachPayload {
    pub walk: u64,
    pub session: u64,
    pub state: CoachState,
}

/// The highlight for one monitor, in monitor-local physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct WalkHighlight {
    pub rect: Rect,
    pub index: usize,
    pub pulse: bool,
}

/// A pointer-to-target hint arc, in monitor-local physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Beacon {
    pub from: (i32, i32),
    pub to: (i32, i32),
}

/// What one monitor's overlay draws. `(revision, frame)` increase monotonically
/// so the overlay can drop frames that arrive late.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct WalkFrame {
    pub walk: u64,
    pub revision: u32,
    pub frame: u32,
    /// The monitor's desktop bounds.
    pub monitor: Rect,
    pub visible: bool,
    pub highlight: Option<WalkHighlight>,
    pub beacon: Option<Beacon>,
}
