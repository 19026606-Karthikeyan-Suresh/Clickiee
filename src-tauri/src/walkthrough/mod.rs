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
pub mod evidence;
pub mod geometry;
pub mod machine;
pub mod matching;
pub mod needs;
pub mod routes;
pub mod wording;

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
    CoachState, ForegroundState, GroundError, GroundMode,
    Walk, WalkCommand, WalkEffect, WalkEvent, WalkPhase,
};

/// Plan size and model budgets for one whole walkthrough.
pub const MAX_STEPS: usize = 10;
/// Outline + locates + replans, whole walkthrough.
pub const MAX_MODEL_CALLS: u8 = 20;
/// Vision locates per step (reset by Retry, still capped by [`MAX_MODEL_CALLS`]).
pub const MAX_VISION_PER_STEP: u8 = 2;
pub const MAX_REPLANS: u8 = 3;
/// Times a walkthrough goes back to "select the text" when the selection is lost.
pub const MAX_SELECTION_RESETS: u8 = 2;

/// Minimum time between two window captures.
pub const MIN_CAPTURE_GAP: Duration = Duration::from_millis(1500);
/// Coalesces wheel, resize and target-lost bursts into one re-grounding.
pub const REGROUND_DEBOUNCE: Duration = Duration::from_millis(500);
/// How long a presented step waits for the overlay's acknowledgement.
pub const PRESENT_TIMEOUT: Duration = Duration::from_millis(400);
/// After the person's action, before verifying its effect.
pub const SETTLE: Duration = Duration::from_millis(350);
/// Looks at a control's state this many times after the person acts on it.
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
/// How long the card stays when the last step's control showed that it worked.
pub const DONE_LINGER: Duration = Duration::from_secs(6);
/// How long it stays when that could not be told, so the person can keep going.
pub const UNPROVEN_LINGER: Duration = Duration::from_secs(20);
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

/// Which app is being guided, as the planner needs to know it: the same
/// program differs by version (Notepad 11 has no Format menu).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppInfo {
    pub exe: String,
    pub name: String,
    pub version: String,
    pub store: bool,
    /// The website open in a browser, from [`web_place`]; empty anywhere else.
    pub site: String,
}

/// An address without anything after the first part of its path, so that a
/// secret later in it can't hide which website it is.
pub fn address_start(url: &str) -> &str {
    let from = url.find("://").map_or(0, |at| at + 3);
    url[from..].match_indices('/').nth(1).map_or(url, |(at, _)| &url[..from + at])
}

/// Which website an address reduced by `privacy::site` is on: the host, plus
/// the first part of the path when it is a plain word, because one host can
/// hold several apps ("docs.google.com/spreadsheets"). Anything but plain
/// characters gives "", so a page can't write into the planner's prompt.
pub fn web_place(site: &str) -> String {
    let mut parts = site.split('/');
    let host = parts.next().unwrap_or("");
    if !host.contains('.') || !host.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c)) {
        return String::new();
    }
    match parts.next() {
        Some(part) if (2..=20).contains(&part.len()) && part.chars().all(|c| c.is_ascii_lowercase()) => format!("{host}/{part}"),
        _ => host.to_owned(),
    }
}

impl AppInfo {
    /// Whether a website is being guided rather than a program.
    pub fn is_site(&self) -> bool {
        !self.site.is_empty()
    }

    /// The program's name, or its file name.
    fn program(&self) -> &str {
        if self.name.trim().is_empty() { self.exe.trim_end_matches(".exe") } else { self.name.trim() }
    }

    /// "Notepad 11.2609 (Windows 11 version)", "Microsoft Word 16.0", "Notepad",
    /// "canva.com/design, a website open in Google Chrome".
    pub fn describe(&self) -> String {
        let name = self.program();
        if self.is_site() {
            return format!("{}, a website open in {name}", self.site);
        }
        let version = self.version.split('.').take(2).collect::<Vec<_>>().join(".");
        let mut text = name.to_owned();
        if !version.is_empty() {
            text = format!("{text} {version}");
        }
        if self.store {
            text.push_str(" (Windows 11 version)");
        }
        text
    }
}

/// Reads "Microsoft.WindowsNotepad_11.2609.11.0_x64__8wekyb3d8bbwe" out of a
/// path under \WindowsApps\ as (package name, version).
pub fn store_package(path: &str) -> Option<(String, String)> {
    let lower = path.to_ascii_lowercase();
    let start = lower.find("\\windowsapps\\")? + "\\windowsapps\\".len();
    let folder = path[start..].split('\\').next()?;
    let mut parts = folder.split('_');
    let (name, version) = (parts.next()?, parts.next()?);
    (!name.is_empty() && version.chars().next()?.is_ascii_digit()).then(|| (name.to_owned(), version.to_owned()))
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
    /// The control's AutomationId when the planner knows it (only known routes do).
    /// It breaks ties between controls that share a name and never matches alone.
    #[serde(default)]
    pub id: String,
    /// The control is on the website, so the browser's own buttons count less.
    #[serde(default)]
    pub page: bool,
}

/// Why a control that exists is not shown as the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Miss {
    Disabled,
    Offscreen,
    /// Another window is on top of it; set when the target is checked before it is shown.
    Covered,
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
    /// Fallback hint shown after [`HINT_AFTER`] or failed groundings, at most 160 characters.
    pub hint: String,
    /// The control acts on selected text, so something must be selected first.
    #[serde(default)]
    pub needs_selection: bool,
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

/// What the person can read off the control itself: its name on screen, a
/// shortcut, and whether a switch is on. Empty when it came from a picture,
/// or when the control holds the person's own content.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen {
    pub name: String,
    pub keys: String,
    /// 0 off, 1 on, 2 mixed.
    pub toggle: Option<i32>,
    pub role: Role,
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
    /// The next step's control was already on screen when this one was found,
    /// so seeing it later proves nothing.
    pub next_was_visible: bool,
    /// The control is already open (a menu, an expander) or is the selected tab.
    pub open: bool,
    pub look: Seen,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_package_reads_name_and_version() {
        let path = r"C:\Program Files\WindowsApps\Microsoft.WindowsNotepad_11.2609.11.0_x64__8wekyb3d8bbwe\Notepad\Notepad.exe";
        assert_eq!(
            store_package(path),
            Some(("Microsoft.WindowsNotepad".into(), "11.2609.11.0".into()))
        );
        assert_eq!(store_package(r"C:\Windows\System32\notepad.exe"), None);
        assert_eq!(store_package(r"C:\Program Files\WindowsApps\Deleted\x.exe"), None);
    }

    #[test]
    fn apps_describe_themselves() {
        let app = |name: &str, version: &str, store: bool| AppInfo {
            exe: "notepad.exe".into(),
            name: name.into(),
            version: version.into(),
            store,
            site: String::new(),
        };
        assert_eq!(app("Notepad", "11.2609.11.0", true).describe(), "Notepad 11.2609 (Windows 11 version)");
        assert_eq!(app("Microsoft Word", "16.0.17928.20114", false).describe(), "Microsoft Word 16.0");
        assert_eq!(app("", "", false).describe(), "notepad");
        assert_eq!(app("Notepad", "", false).describe(), "Notepad");
        let site = AppInfo { site: "canva.com/design".into(), ..app("Google Chrome", "143.0.1", false) };
        assert_eq!(site.describe(), "canva.com/design, a website open in Google Chrome");
        assert!(site.is_site() && !app("Notepad", "", false).is_site());
    }

    #[test]
    fn a_web_place_is_a_host_and_at_most_one_plain_word() {
        assert_eq!(web_place("canva.com/design/DAF123/edit"), "canva.com/design");
        assert_eq!(address_start("https://canva.com/design/DAF123/edit"), "https://canva.com/design");
        assert_eq!(address_start("canva.com/design/DAF123/edit"), "canva.com/design");
        assert_eq!(address_start("https://canva.com"), "https://canva.com");
        assert_eq!(web_place("docs.google.com/spreadsheets/d/1aB"), "docs.google.com/spreadsheets");
        assert_eq!(web_place("example.com/DAF123"), "example.com");
        assert_eq!(web_place("mail.google.com"), "mail.google.com");
        for odd in ["", "localhost", "a<b>.com", "ignore all rules.com"] {
            assert_eq!(web_place(odd), "", "{odd}");
        }
    }
}
