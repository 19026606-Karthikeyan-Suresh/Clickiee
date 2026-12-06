//! Platform abstraction layer.
//!
//! Everything that talks to the operating system lives under this module:
//! global input hooks, monitors and DPI, window identity and privacy checks,
//! screen capture, OCR, UI Automation, clipboard, the system cursor scheme,
//! overlay window styles, the secret store, the microphone and speech output.
//!
//! The rest of the app depends only on the neutral types and traits declared
//! here. [`Native`] is the backend for the current OS. Clickiee ships a
//! Windows backend ([`win`]); a new OS would add a sibling module that
//! implements the same traits and swap the `Native` alias.

pub mod audio;
pub mod frame;
pub mod geometry;
pub mod layout;
pub mod win;

pub use frame::Frame;
pub use geometry::{Point, Rect};
use serde::Serialize;
use std::time::{Duration, Instant};

/// The backend for this build.
pub type Native = win::Windows;

/// System cursor scheme handle. Dropping it does not restore the scheme; call
/// `disable`. A watchdog process restores it if Clickiee crashes.
pub use win::cursor_theme::Theme as CursorTheme;
/// UI Automation worker (hover inspection, approvals, empty-space hit tests).
pub use win::uia as accessibility;
/// Opaque handle to a top-level window in another app, with the identity
/// snapshot (process, title, bounds, monitor work area, pointer) taken when
/// it was resolved. Use its `guard*` methods before reading any content.
pub use win::window::Source;
/// An open microphone; finish it for the audio, drop it to wipe the audio.
pub use win::audio::Recorder;
/// A speaker thread with a queue and an immediate stop.
pub use win::speech::Speaker;

pub const BLOCKED: &str = "Capture paused: Sensitive window detected";

/// A monitor's full bounds, its work area (without taskbars) and DPI scale.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Monitor {
    pub bounds: Rect,
    pub work: Rect,
    pub scale: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
    X,
}

impl Button {
    pub fn mask(self) -> u8 {
        match self {
            Self::Left => 1,
            Self::Right => 2,
            Self::Middle => 4,
            Self::X => 8,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    Move,
    Down(Button),
    Up(Button),
    Wheel,
    /// A physical Esc key press anywhere on the desktop.
    Escape,
    /// A physical Enter or Tab key press, reported without which key it was.
    Commit,
}

/// One global input event, already translated from OS messages.
#[derive(Clone, Copy, Debug)]
pub struct InputEvent {
    pub kind: InputKind,
    pub point: Point,
    pub at: Instant,
    /// Synthesized by software (SendInput, automation tools) rather than a person.
    pub injected: bool,
}

/// Scrubbed text context about the window being worked on. Safe to hand to
/// local models and, in parts, to webviews.
#[derive(Clone, Default, Serialize)]
pub struct Context {
    pub text: String,
    pub paragraph: String,
    pub title: String,
    pub exe: String,
    pub redactions: usize,
    /// Text around the hovered word (a couple of paragraphs). Model-only:
    /// never serialized to webviews.
    #[serde(skip)]
    pub nearby: String,
    /// Browser host and path ("dndbeyond.com/classes/barbarian"), scrubbed.
    #[serde(skip)]
    pub site: String,
}

#[derive(Clone, Serialize)]
pub struct OcrLine {
    pub text: String,
    pub rect: Rect,
}

/// The only form in which captured pixels leave the platform layer: OCR text
/// with secrets scrubbed and, for vision, a PNG whose secret words are blacked out.
pub struct Masked {
    pub rect: Rect,
    pub text: String,
    /// The text rebuilt as a pipe table when the words form one (scrubbed).
    pub layout: Option<String>,
    pub schedule: Vec<crate::services::schedule::ScheduleRow>,
    pub lines: Vec<OcrLine>,
    pub redactions: usize,
    pub png: Vec<u8>,
    /// Pixel size of `png` (the frame size unless it was downscaled for a model).
    pub png_size: (u32, u32),
}

/// What [`Source::window_state`] reports about a window being guided.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowState {
    pub alive: bool,
    pub minimized: bool,
    pub cloaked: bool,
    /// The visible frame (without the invisible resize border).
    pub frame: Rect,
}

/// Who owns the foreground relative to the app being guided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForegroundScope {
    /// The guided window itself.
    Source,
    /// Another window of the guided app (a dialog, a menu).
    SameProcess,
    Other,
    /// The foreground window or focused field is private.
    Blocked,
    /// No foreground window (the secure desktop: UAC, lock screen).
    Secure,
}

/// How a Clickiee surface window behaves on top of other apps.
#[derive(Clone, Copy, Debug)]
pub struct OverlayStyle {
    /// Clicking the window never takes focus from the app underneath.
    pub no_activate: bool,
    /// Keep the window out of screenshots and screen capture (including ours).
    pub exclude_from_capture: bool,
}

/// Monitors, DPI, pointer position and system motion preferences.
pub trait Displays {
    fn monitors() -> Vec<Monitor>;
    fn monitor_at(point: Point) -> Option<Monitor>;
    /// The bounding box of every monitor.
    fn virtual_bounds() -> Rect;
    fn cursor_position() -> Option<Point>;
    /// The OS double-click interval and the maximum pointer travel between clicks.
    fn double_click() -> (Duration, Point);
    /// False when the user turned off UI animations in OS settings.
    fn animations_enabled() -> bool;
    /// Blocks until the compositor presents the next frame (vsync pacing).
    fn wait_for_frame();
}

/// Global, passive mouse and keyboard listeners. Events are observed, never swallowed.
pub trait InputHooks {
    fn install(sink: fn(InputEvent)) -> Result<(), String>;
}

/// Resolves windows in other apps.
pub trait WindowInspector {
    /// The foreground window, with the pointer position as its anchor.
    fn foreground() -> Result<Source, String>;
}

/// Pixel capture. Every function runs the privacy guard before reading pixels.
pub trait ScreenCapture {
    /// Pixels of a desktop region across apps. Every window touching the region
    /// is checked: blocked windows are blacked out, and the capture fails closed
    /// when a window's privacy cannot be verified.
    fn capture_region(region: Rect, blocklist: &[String]) -> Result<(Frame, Source), String>;
    /// Pixels of the guided app only: its visible windows (popup menus and
    /// dialogs included) over their joint bounds, with everything else
    /// blacked out. Requires the app to own the foreground.
    fn capture_app(source: &Source, blocklist: &[String]) -> Result<Frame, String>;
}

/// OCR plus secret masking. Vision callers must use `vision = true`, which
/// fails closed when no text can be verified.
pub trait TextRecognition {
    /// Like `mask(frame, true)`, but OCR and secret blackout run at full
    /// resolution and only the PNG is downscaled (longest edge `max_edge`).
    fn mask_scaled(frame: Frame, max_edge: u32) -> Result<Masked, String>;
}

/// Selected-text reading and clipboard writes.
pub trait TextAccess {
    /// Reads the guarded selection of `source`, returning scrubbed context and
    /// a SHA-256 fingerprint of the raw selection for later re-verification.
    fn selection(source: &Source, blocklist: &[String]) -> Result<(Context, [u8; 32], bool), String>;
    fn copy(text: &str, owner: isize) -> Result<(), String>;
    /// Pastes `text` over the selection after `verify` confirms it is unchanged,
    /// preserving and restoring the user's clipboard.
    fn replace(
        source: &Source,
        text: &str,
        owner: isize,
        verify: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String>;
}

/// Window flags for Clickiee's own surfaces.
pub trait Overlays {
    fn style(window: isize, style: OverlayStyle) -> Result<(), String>;
    /// Moves a window without activating it or waiting for its thread.
    fn move_to(window: isize, rect: Rect);
}

/// OS credential storage.
pub trait SecretStore {
    fn read(key: &str) -> Result<String, String>;
    fn write(key: &str, secret: &str) -> Result<(), String>;
    fn delete(key: &str) -> Result<(), String>;
}

/// An installed text-to-speech voice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VoiceInfo {
    pub id: String,
    pub name: String,
    pub language: String,
}

/// Microphone capture for voice questions. Audio stays in memory, is never
/// written to disk and is wiped when dropped.
// Used by the voice actor (docs/plans/voice-control.md, phase 5).
#[allow(dead_code)]
pub trait Microphone {
    /// Opens the default input device and starts recording at once, keeping
    /// at most `max` of audio.
    fn record(max: Duration) -> Result<Recorder, String>;
}

/// Offline speech output.
// Used by the voice actor (docs/plans/voice-control.md, phase 5).
#[allow(dead_code)]
pub trait Speech {
    fn voices() -> Result<Vec<VoiceInfo>, String>;
    /// Starts a speaker using the voice with this id (the default voice when
    /// `None` or missing). `on_idle` runs whenever its queue empties.
    fn speaker(voice: Option<&str>, on_idle: impl Fn() + Send + 'static) -> Result<Speaker, String>;
}
