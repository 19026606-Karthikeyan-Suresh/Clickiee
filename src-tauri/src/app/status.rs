//! The status badge that rides beside the pointer while the local model
//! works: "Thinking…" until the first words stream in, then "Generating…".
//! While a voice question is being recorded or transcribed it shows
//! "Listening…" or "Transcribing…" instead, so the microphone is never open
//! without a visible sign.
//!
//! Every model run holds a [`Working`] guard for as long as it lasts. The
//! guard's `Drop` ends the job, so errors, cancellations and dropped futures
//! all clear the badge; it can never stay on screen after the work is gone.
//! The `status` window is click-through, no-activate and excluded from
//! capture. The interaction driver moves it with the pointer.

use super::state::AppState;
use crate::{
    analysis::ActionId,
    interaction::{
        driver::{Badge, Command},
        placement::badge_rect,
    },
    platform::{Displays, Native, Overlays},
};
use serde::Serialize;
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

pub const STATUS: &str = "status";
/// The badge window's size in DIP. The pill inside is sized to its text and
/// sits at the window's top left, so the rest stays transparent.
pub const SIZE: (f64, f64) = (176., 40.);
/// How long the badge's exit fade plays before the window is hidden.
const EXIT_TIME: Duration = Duration::from_millis(220);

/// Changes to what the badge shows; a hide only happens if none came since.
static SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    #[default]
    Idle,
    /// Waiting for the model: classifying, reading context, first token.
    Thinking,
    /// Text is streaming in.
    Generating,
    /// The microphone is open for a voice question.
    Listening,
    /// Whisper is turning the voice question into text.
    Transcribing,
}

/// What the badge shows, plus how many model runs are holding it open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Generation {
    pub stage: Stage,
    /// The action being run, once it is known, so the badge can say
    /// "Translating…" rather than only "Thinking…".
    pub action: Option<ActionId>,
    #[serde(skip)]
    jobs: u32,
    /// Bumped when a session is cancelled. Model calls are not aborted on
    /// cancel, so their guards outlive it; guards from an older epoch end
    /// without touching the count.
    #[serde(skip)]
    epoch: u64,
    /// A voice stage shown in place of the model stage while it lasts.
    #[serde(skip)]
    voice: Option<Stage>,
}

impl Generation {
    /// Returns the epoch the new run belongs to.
    fn begin(&mut self, action: Option<ActionId>) -> u64 {
        self.jobs += 1;
        self.stage = Stage::Thinking;
        if action.is_some() {
            self.action = action;
        }
        self.epoch
    }

    fn streaming(&mut self) {
        if self.jobs > 0 {
            self.stage = Stage::Generating;
        }
    }

    fn end(&mut self, epoch: u64) {
        if epoch != self.epoch {
            return;
        }
        self.jobs = self.jobs.saturating_sub(1);
        if self.jobs == 0 {
            self.idle();
        }
    }

    /// The user cancelled: hide the badge now, whatever is still running.
    fn reset(&mut self) {
        self.epoch += 1;
        self.idle();
        self.voice = None;
    }

    fn idle(&mut self) {
        *self = Self {
            epoch: self.epoch,
            voice: self.voice,
            ..Self::default()
        };
    }

    /// What the badge shows: a voice stage wins over the model stage.
    fn visible(self) -> Self {
        match self.voice {
            Some(stage) => Self { stage, action: None, ..self },
            None => self,
        }
    }

    /// The part the webview sees; job counts alone never repaint it.
    fn shown(self) -> (Stage, Option<ActionId>) {
        let visible = self.visible();
        (visible.stage, visible.action)
    }
}

/// Holds the badge open while a model run lasts.
#[must_use = "the badge clears as soon as the guard is dropped"]
pub struct Working {
    app: AppHandle,
    epoch: u64,
}

impl Drop for Working {
    fn drop(&mut self) {
        let epoch = self.epoch;
        update(&self.app, |generation| generation.end(epoch));
    }
}

/// Starts a model run. `action` is `None` while the request is still being
/// classified.
pub fn begin(app: &AppHandle, action: Option<ActionId>) -> Working {
    let mut epoch = 0;
    update(app, |generation| epoch = generation.begin(action));
    Working {
        app: app.clone(),
        epoch,
    }
}

/// A session was cancelled (Esc, dismiss, replaced): hide the badge at once,
/// even though its model call may keep running in the background.
pub fn reset(app: &AppHandle) {
    update(app, Generation::reset);
}

/// The first streamed text arrived.
pub fn streaming(app: &AppHandle) {
    update(app, Generation::streaming);
}

/// Shows `Listening` or `Transcribing` for a voice question, or clears it.
pub fn voice(app: &AppHandle, stage: Option<Stage>) {
    let stage = stage.filter(|stage| matches!(stage, Stage::Listening | Stage::Transcribing));
    update(app, |generation| generation.voice = stage);
}

/// The current state, so a reloaded badge does not wait for the next change.
#[tauri::command]
pub fn generation(app: AppHandle, window: WebviewWindow) -> Result<Generation, String> {
    super::allow(&window, &[STATUS])?;
    Ok(app.state::<AppState>().generation.lock().unwrap().visible())
}

fn update(app: &AppHandle, change: impl FnOnce(&mut Generation)) {
    let state = app.state::<AppState>();
    let (before, after) = {
        let mut generation = state.generation.lock().unwrap();
        let before = *generation;
        change(&mut generation);
        (before, *generation)
    };
    if before.shown() != after.shown() {
        publish(app, after.visible(), before.visible().stage == Stage::Idle);
    }
}

fn publish(app: &AppHandle, generation: Generation, appearing: bool) {
    let seq = SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    let _ = app.emit_to(STATUS, "status", generation);
    let Some(window) = app.get_webview_window(STATUS) else {
        return;
    };
    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    let hwnd = hwnd.0 as isize;
    let driver = app.state::<AppState>().driver.get().cloned();
    if generation.stage != Stage::Idle {
        if appearing {
            // Start beside the pointer, not wherever the badge was last.
            if let Some(pointer) = Native::cursor_position()
                && let Some(monitor) = Native::monitor_at(pointer)
            {
                Native::move_to(hwnd, badge_rect(monitor.work, pointer, SIZE, monitor.scale));
            }
            let _ = window.set_ignore_cursor_events(true);
            let _ = window.show();
        }
        if let Some(driver) = driver {
            driver.send(Command::Badge(Some(Badge {
                window: hwnd,
                size: SIZE,
            })));
        }
        return;
    }
    // Let the badge play its exit, then hide it unless new work started.
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(EXIT_TIME).await;
        if SEQ.load(Ordering::Acquire) != seq {
            return;
        }
        let _ = window.hide();
        if let Some(driver) = driver {
            driver.send(Command::Badge(None));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_runs_keep_the_badge_until_the_last_one_ends() {
        let mut generation = Generation::default();
        // `process` classifies first, then `run_action` names the action.
        let outer = generation.begin(None);
        let inner = generation.begin(Some(ActionId::Translate));
        assert_eq!(generation.shown(), (Stage::Thinking, Some(ActionId::Translate)));
        generation.streaming();
        assert_eq!(generation.stage, Stage::Generating);
        generation.end(inner);
        assert_eq!(generation.stage, Stage::Generating);
        generation.end(outer);
        assert_eq!(generation, Generation::default());
    }

    #[test]
    fn streaming_without_a_run_does_nothing_and_extra_ends_are_harmless() {
        let mut generation = Generation::default();
        generation.streaming();
        assert_eq!(generation.stage, Stage::Idle);
        generation.end(0);
        assert_eq!(generation, Generation::default());
    }

    #[test]
    fn a_cancel_hides_the_badge_and_late_ends_cannot_hide_the_next_run() {
        let mut generation = Generation::default();
        let cancelled = generation.begin(Some(ActionId::Explain));
        generation.streaming();
        generation.reset();
        assert_eq!(generation.shown(), (Stage::Idle, None));
        // The next request starts while the cancelled call is still running.
        let next = generation.begin(Some(ActionId::Rewrite));
        generation.end(cancelled);
        assert_eq!(generation.shown(), (Stage::Thinking, Some(ActionId::Rewrite)));
        generation.end(next);
        assert_eq!(generation.shown(), (Stage::Idle, None));
    }

    #[test]
    fn a_voice_stage_shows_over_the_model_and_survives_its_end() {
        let mut generation = Generation::default();
        let run = generation.begin(Some(ActionId::Explain));
        generation.voice = Some(Stage::Listening);
        assert_eq!(generation.shown(), (Stage::Listening, None));
        generation.end(run);
        assert_eq!(generation.shown(), (Stage::Listening, None));
        generation.voice = None;
        assert_eq!(generation.shown(), (Stage::Idle, None));
    }

    #[test]
    fn a_cancel_clears_the_voice_stage() {
        let mut generation = Generation::default();
        generation.voice = Some(Stage::Transcribing);
        generation.reset();
        assert_eq!(generation.shown(), (Stage::Idle, None));
    }

    #[test]
    fn the_webview_sees_lowercase_stages_and_kebab_case_actions() {
        let mut generation = Generation::default();
        generation.begin(Some(ActionId::Explain));
        assert_eq!(
            serde_json::to_string(&generation).unwrap(),
            r#"{"stage":"thinking","action":"explain"}"#
        );
    }
}
