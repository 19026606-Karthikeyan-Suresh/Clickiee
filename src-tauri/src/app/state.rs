//! App-wide state: the interaction machine, the active session's data, and
//! what each surface currently shows.

use super::{entry::Mode, status::Generation, surfaces::Surfaces};
use crate::{
    analysis::{ActionId, Offer, Outcome, Registry, Style},
    interaction::{Machine, driver},
    platform::{
        Context, Masked, Point, Rect, Source,
        accessibility::{Observation, Preview, Suggestion},
    },
    services::{booking, deadline, mcp, settings},
    walkthrough::PlannedStep,
};
use serde::{Deserialize, Serialize};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use tauri_plugin_global_shortcut::Shortcut;
use uuid::Uuid;

/// What the panel shows about a session.
#[derive(Clone, Serialize)]
pub struct View {
    pub session: u64,
    pub mode: Mode,
    pub redactions: usize,
    pub selection: bool,
    pub ready: bool,
    pub calendar_pending: bool,
    pub automatic_calendar: bool,
    /// OCR findings in the same source order as the scanned drafts.
    pub scan_warnings: Vec<String>,
    pub message: String,
    pub time_zone: String,
    pub suggestion: Option<Suggestion>,
    pub activation: Option<Preview>,
    /// Suggested actions, best first.
    pub offers: Vec<Offer>,
    /// The action the user already picked (from the peek or card), if any.
    pub chosen: Option<ActionId>,
    /// The result produced for the card, carried over when it expands.
    pub outcome: Option<Outcome>,
    /// The style of the current result, for actions that have styles.
    pub style: Option<Style>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OverlayKind {
    #[default]
    None,
    Badges,
    Notice,
}

/// Whether the local model is loading, shown as a ring on the cursor button.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelStatus {
    #[default]
    Idle,
    Loading,
    /// Just finished loading; the button plays its settle animation.
    Ready,
}

/// The click-through overlay: calendar badges and notices.
#[derive(Clone, Default, Serialize)]
pub struct Overlay {
    pub session: u64,
    pub kind: OverlayKind,
    pub bounds: Option<Rect>,
    pub cursor: Option<Point>,
    pub index: usize,
    pub count: usize,
    pub badges: Vec<Badge>,
    pub message: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Badge {
    pub rect: Rect,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CardStatus {
    /// The chosen action is running (streaming text arrives meanwhile).
    Working,
    /// A result is ready for approval.
    Ready,
    /// Something went wrong; `message` says what.
    Failed,
}

/// What the card shows.
#[derive(Clone, Serialize)]
pub struct Card {
    pub session: u64,
    pub status: CardStatus,
    pub offer: Option<Offer>,
    pub others: Vec<Offer>,
    pub outcome: Option<Outcome>,
    pub message: String,
    pub app: String,
    pub redactions: usize,
    pub style: Option<Style>,
}

/// What the peek shows.
#[derive(Clone, Serialize)]
pub struct Peek {
    pub id: u64,
    pub phrase: String,
    pub app: String,
    pub offers: Vec<Offer>,
    /// The highlight couldn't be read directly; offer to copy it instead.
    pub copy: bool,
    /// Offered after a pause in typing in an AI chat box. The draft itself
    /// isn't sent to the peek.
    pub draft: bool,
}

/// All data for one interaction, from capture until it is decided.
pub struct Session {
    pub view: View,
    pub source: Option<Source>,
    pub config: settings::Settings,
    pub context: Arc<Context>,
    pub fingerprint: Option<[u8; 32]>,
    pub image: Option<Arc<Masked>>,
    /// The assignment deadline read from a snip, so its page context can be edited.
    pub deadline: Option<deadline::Deadline>,
    /// The planned walkthrough and the model calls planning used, kept here
    /// (never sent to a webview) until the walkthrough actor takes it.
    pub walk_steps: Option<(Vec<PlannedStep>, u8)>,
    pub last_answer: String,
    pub agent: Option<(Uuid, mcp::Plan, Vec<settings::Server>)>,
    pub cancellation: Arc<AtomicBool>,
    pub running: bool,
    pub cancel_on_mouse: bool,
    pub model_job: u64,
    pub pointer_generation: Option<u64>,
    /// Where the card grows from.
    pub anchor: Point,
    pub card: Card,
}

impl Session {
    pub fn new(id: u64, mode: Mode, config: settings::Settings, anchor: Point) -> Self {
        Self {
            view: View {
                session: id,
                mode,
                redactions: 0,
                selection: false,
                ready: false,
                calendar_pending: false,
                automatic_calendar: false,
                scan_warnings: Vec::new(),
                message: String::new(),
                time_zone: config.time_zone.clone(),
                suggestion: None,
                activation: None,
                offers: Vec::new(),
                chosen: None,
                outcome: None,
                style: None,
            },
            source: None,
            config,
            context: Arc::new(Context::default()),
            fingerprint: None,
            image: None,
            deadline: None,
            walk_steps: None,
            last_answer: String::new(),
            agent: None,
            cancellation: Arc::new(AtomicBool::new(false)),
            running: false,
            cancel_on_mouse: false,
            model_job: 0,
            pointer_generation: None,
            anchor,
            card: Card {
                session: id,
                status: CardStatus::Working,
                offer: None,
                others: Vec::new(),
                outcome: None,
                message: String::new(),
                app: String::new(),
                redactions: 0,
                style: None,
            },
        }
    }

    pub fn from_observation(id: u64, observation: Observation, config: settings::Settings) -> Self {
        let mut session = Self::new(id, Mode::Cursor, config, observation.source.cursor);
        session.view.redactions = observation.context.redactions;
        session.view.selection = observation.fingerprint.is_some() || observation.selection_digest.is_some();
        session.view.ready = true;
        session.view.suggestion = Some(observation.kind);
        session.view.activation = observation.preview;
        session.card.app = observation.context.exe.clone();
        session.card.redactions = observation.context.redactions;
        session.source = Some(observation.source);
        session.context = Arc::new(observation.context);
        session.fingerprint = observation.fingerprint;
        session.pointer_generation = Some(observation.generation);
        session
    }

    pub fn cancel(&self) {
        self.cancellation.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub struct AppState {
    pub machine: Mutex<Machine>,
    pub session: Mutex<Option<Session>>,
    /// The latest hover observation, waiting for the user to pick an offer.
    pub hover: Mutex<Option<(Peek, Observation)>>,
    /// The action picked in the peek (`None` opens the panel instead).
    pub chosen: Mutex<Option<ActionId>>,
    pub calendar_probe: Mutex<Option<super::flows::CalendarProbe>>,
    pub pending_highlight: Mutex<Option<Observation>>,
    pub task_drag: Mutex<Option<u64>>,
    /// The capture mode a hotkey asked for, consumed by `Effect::Begin`.
    pub requested: Mutex<Option<(Mode, Option<Source>)>>,
    /// The tray item that toggles cursor mode.
    pub cursor_item: OnceLock<tauri::menu::MenuItem<tauri::Wry>>,
    /// The tray item that checks for (or installs) updates.
    pub update_item: OnceLock<tauri::menu::MenuItem<tauri::Wry>>,
    pub overlay: Mutex<Overlay>,
    /// The local model's load state, mirrored to the cursor button.
    pub model: Mutex<ModelStatus>,
    /// Model runs in progress, shown as the status badge beside the pointer.
    pub generation: Mutex<Generation>,
    pub surfaces: Surfaces,
    /// The running walkthrough, if any.
    pub walk: Mutex<Option<super::walkthrough::WalkHandle>>,
    pub registry: Registry,
    pub bookings: booking::Bookings,
    pub calendar_lock: tokio::sync::Mutex<()>,
    pub hotkeys: Mutex<Option<(Shortcut, Shortcut)>>,
    /// The voice key, while voice questions are on and the model is installed.
    pub voice_key: Mutex<Option<Shortcut>>,
    /// The voice actor, started the first time it is needed.
    pub voice: OnceLock<super::voice::VoiceHandle>,
    /// Serializes blocking desktop work (capture, OCR, paste).
    pub capture_lock: Mutex<()>,
    pub driver: OnceLock<driver::Handle>,
}

impl AppState {
    /// Fails unless `session` is still the active session.
    pub fn check(&self, session: u64) -> Result<(), String> {
        self.with_session(session, |active| !active.cancellation.load(Ordering::Acquire))
            .filter(|current| *current).map(|_| ())
            .ok_or_else(|| "This capture has expired.".into())
    }

    /// Runs `update` on the active session if it is `session`.
    pub fn with_session<T>(
        &self,
        session: u64,
        update: impl FnOnce(&mut Session) -> T,
    ) -> Option<T> {
        self.session
            .lock()
            .unwrap()
            .as_mut()
            .filter(|active| active.view.session == session)
            .map(update)
    }
}
