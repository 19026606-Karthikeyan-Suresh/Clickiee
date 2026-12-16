//! The voice actor: runs the pure state machine in `crate::voice` against the
//! real microphone, Whisper and the Windows speech synthesizer.
//!
//! One thread owns the [`Voice`] machine, the open [`Recorder`] and the
//! [`Speaker`]. Transcription runs on a worker thread that posts its result
//! back with the revision it was started for. Hotkey handlers and other
//! threads only ever `send` into the inbox.
//!
//! The microphone opens only after the session's foreground window passed
//! its privacy guard. While it is open the actor measures the level every
//! [`FRAME`] and closes it when the person pauses (see `voice::endpoint`).

use super::{
    state::AppState,
    status::{self, Stage},
    surfaces::PANEL,
};
use crate::{
    analysis::Outcome,
    platform::{Microphone, Native, Recorder, Speaker, Speech, audio::Recording},
    services::{
        privacy,
        settings::{self, Settings},
        stt::{self, Transcriber},
        voice_model,
    },
    voice::{
        MAX_LISTEN, Voice, VoiceEffect, VoiceEvent, VoiceState,
        endpoint::{Endpointer, FRAME},
        speech_text::{SpeechFeed, speakable},
    },
};
use std::{
    sync::{
        Arc, Mutex, mpsc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
use tauri::{AppHandle, Emitter, Manager};

/// Debug builds narrate the voice actor on stderr, for manual testing.
macro_rules! trace {
    ($($arg:tt)*) => {
        if cfg!(debug_assertions) {
            eprintln!("[clickiee voice] {}", format_args!($($arg)*));
        }
    };
}

/// What the rest of the app holds on to for the voice actor.
pub struct VoiceHandle {
    inbox: mpsc::Sender<Inbound>,
    /// True while listening, transcribing or speaking, so Esc can be routed
    /// here without waiting on the actor.
    busy: Arc<AtomicBool>,
    /// True while the microphone is open, so the hotkey can stop it.
    listening: Arc<AtomicBool>,
}

impl VoiceHandle {
    fn send(&self, message: Inbound) {
        let _ = self.inbox.send(message);
    }
}

enum Inbound {
    KeyDown,
    /// The hotkey again (any session), or the panel's Stop button (its session).
    Stop { session: Option<u64> },
    /// The voice session's foreground window passed its guard.
    Guarded { session: u64 },
    SessionEnded { session: u64 },
    Escape,
    /// The answer so far for a voice session's model job.
    Answer { session: u64, job: u64, text: String },
    /// The model job finished; speak whatever is left.
    Finished { session: u64, job: u64, text: String },
    /// A line to say as is (walkthrough steps, review prompts).
    Say { session: u64, text: String },
    Spoken,
    Transcribed { rev: u32, text: String },
    Failed(String),
    /// Settings changed: reload the speaker and model on next use.
    Reload,
}

/// Sends to the voice actor, starting it the first time.
fn send(app: &AppHandle, message: Inbound) {
    let state = app.state::<AppState>();
    let voice = state.voice.get_or_init(|| {
        let (inbox, receiver) = mpsc::channel();
        let busy = Arc::new(AtomicBool::new(false));
        let listening = Arc::new(AtomicBool::new(false));
        let actor = Actor {
            app: app.clone(),
            inbox: inbox.clone(),
            machine: Voice::default(),
            busy: Arc::clone(&busy),
            listening: Arc::clone(&listening),
            down_at: None,
            recorder: None,
            recording: None,
            cap_at: None,
            tick_at: None,
            endpointer: None,
            speaker: None,
            transcriber: Arc::new(Mutex::new(None)),
            cancel: None,
            reading: None,
            speaker_failed: false,
        };
        let _ = std::thread::Builder::new()
            .name("clickiee-voice".into())
            .spawn(move || actor.run(receiver));
        VoiceHandle { inbox, busy, listening }
    });
    voice.send(message);
}

/// The voice hotkey went down: stop any answer being read and get Whisper ready.
pub fn key_down(app: &AppHandle) {
    send(app, Inbound::KeyDown);
}

/// Whether the microphone is open for a voice question right now.
pub fn listening(app: &AppHandle) -> bool {
    app.state::<AppState>()
        .voice
        .get()
        .is_some_and(|voice| voice.listening.load(Ordering::Acquire))
}

/// Stop listening and transcribe what was said: for `session` only, when given.
pub fn stop(app: &AppHandle, session: Option<u64>) {
    if let Some(voice) = app.state::<AppState>().voice.get() {
        voice.send(Inbound::Stop { session });
    }
}

/// The voice session's window passed its guard; open the mic.
pub fn guarded(app: &AppHandle, session: u64) {
    send(app, Inbound::Guarded { session });
}

/// A session was cancelled, dismissed or replaced.
pub fn session_ended(app: &AppHandle, session: u64) {
    if let Some(voice) = app.state::<AppState>().voice.get() {
        voice.send(Inbound::SessionEnded { session });
    }
}

/// Esc: stops listening or speaking. Returns whether voice took the key.
pub fn escape(app: &AppHandle) -> bool {
    match app.state::<AppState>().voice.get() {
        Some(voice) if voice.busy.load(Ordering::Acquire) => {
            voice.send(Inbound::Escape);
            true
        }
        _ => false,
    }
}

pub fn reload(app: &AppHandle) {
    if let Some(voice) = app.state::<AppState>().voice.get() {
        voice.send(Inbound::Reload);
    }
}

/// Whether answers for `session` should be read aloud.
fn speaks(app: &AppHandle, session: u64) -> bool {
    app.state::<AppState>()
        .with_session(session, |active| {
            active.view.mode == super::entry::Mode::Voice && active.config.speak_answers
        })
        .unwrap_or(false)
}

/// The scrubbed answer so far for a model job of `session`.
pub fn answer(app: &AppHandle, session: u64, job: u64, text: &str) {
    if speaks(app, session) {
        send(app, Inbound::Answer { session, job, text: text.to_owned() });
    }
}

/// A model job of `session` finished with `outcome`.
pub fn finished(app: &AppHandle, session: u64, job: u64, outcome: &Outcome) {
    if !speaks(app, session) {
        return;
    }
    match outcome {
        Outcome::Answer { text, .. } | Outcome::Summary { text, .. } => {
            send(app, Inbound::Finished { session, job, text: text.clone() });
        }
        Outcome::Calendar { .. } => send(app, Inbound::Say {
            session,
            text: "Here\u{2019}s the event. Review it before saving.".into(),
        }),
        Outcome::Agent { .. } => send(app, Inbound::Say {
            session,
            text: "Here\u{2019}s the plan. Review it before running it.".into(),
        }),
        Outcome::Press { .. } => send(app, Inbound::Say {
            session,
            text: "Review the control before pressing it.".into(),
        }),
        Outcome::Questions { .. } => send(app, Inbound::Say {
            session,
            text: "First, a question or two about your prompt.".into(),
        }),
        // Walkthrough steps are read by the coach as they appear.
        Outcome::Guide { .. } => {}
    }
}

/// Reads a walkthrough step aloud for a voice session.
pub fn say(app: &AppHandle, session: u64, text: &str) {
    if speaks(app, session) {
        send(app, Inbound::Say { session, text: text.to_owned() });
    }
}

struct Actor {
    app: AppHandle,
    inbox: mpsc::Sender<Inbound>,
    machine: Voice,
    busy: Arc<AtomicBool>,
    listening: Arc<AtomicBool>,
    /// When the hotkey last went down, for timing traces.
    down_at: Option<Instant>,
    recorder: Option<Recorder>,
    /// Audio between `StopMic` and `Transcribe`.
    recording: Option<Recording>,
    cap_at: Option<Instant>,
    /// When to measure the microphone level next.
    tick_at: Option<Instant>,
    /// Set once the microphone delivers audio; decides when speech ended.
    endpointer: Option<Endpointer>,
    speaker: Option<Speaker>,
    /// Shared with transcription workers, so a loaded model is reused.
    transcriber: Arc<Mutex<Option<Arc<Transcriber>>>>,
    /// The speaker couldn't start; stay quiet until the settings change.
    speaker_failed: bool,
    /// Cancels the transcription in flight.
    cancel: Option<Arc<AtomicBool>>,
    /// The answer being read: its session, model job, latest text and feed.
    reading: Option<(u64, u64, String, SpeechFeed)>,
}

impl Actor {
    fn run(mut self, receiver: mpsc::Receiver<Inbound>) {
        loop {
            let deadline = [self.cap_at, self.tick_at].into_iter().flatten().min();
            let message = match deadline {
                Some(at) => match receiver.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(message) => Some(message),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                },
                None => match receiver.recv() {
                    Ok(message) => Some(message),
                    Err(_) => return,
                },
            };
            match message {
                Some(message) => self.handle(message),
                None => self.timer(),
            }
        }
    }

    fn timer(&mut self) {
        let now = Instant::now();
        if self.cap_at.is_some_and(|at| at <= now) {
            self.cap_at = None;
            self.feed(VoiceEvent::Cap);
        } else if self.tick_at.is_some_and(|at| at <= now) {
            self.tick_at = Some(now + FRAME);
            self.measure();
        }
    }

    /// Reads the microphone level and ends the question after a pause.
    fn measure(&mut self) {
        let Some(level) = self.recorder.as_ref().and_then(|recorder| recorder.level(FRAME)) else {
            return;
        };
        if self.endpointer.is_none() {
            trace!("mic live {:?} after key down", self.down_at.map(|at| at.elapsed()));
            self.endpointer = Some(Endpointer::default());
            self.feed(VoiceEvent::Live);
        }
        let Some(endpointer) = self.endpointer.as_mut() else { return };
        if let Some(end) = endpointer.push(level, FRAME) {
            trace!("{end:?}: speech {:?}, room level {:.4}", endpointer.speech(), endpointer.floor());
            self.feed(VoiceEvent::Endpoint(end));
        }
    }

    fn handle(&mut self, message: Inbound) {
        match message {
            Inbound::KeyDown => {
                trace!("key down");
                self.down_at = Some(Instant::now());
                if matches!(self.machine.phase(), crate::voice::VoicePhase::Speaking { .. }) {
                    self.feed(VoiceEvent::Escape);
                }
                self.preload();
            }
            Inbound::Stop { session } => {
                if session.is_none() || session == self.machine.session() {
                    self.feed(VoiceEvent::Stop);
                }
            }
            Inbound::Guarded { session } => {
                trace!("guarded {:?} after key down", self.down_at.map(|at| at.elapsed()));
                self.feed(VoiceEvent::Pressed { session });
            }
            Inbound::SessionEnded { session } => {
                if self.reading.as_ref().is_some_and(|(current, ..)| *current == session) {
                    self.reading = None;
                }
                self.feed(VoiceEvent::SessionEnded { session });
            }
            Inbound::Escape => {
                self.reading = None;
                self.feed(VoiceEvent::Escape);
            }
            Inbound::Answer { session, job, text } => {
                let sentences = self.feed_for(session, job, text, false);
                self.speak(session, sentences);
            }
            Inbound::Finished { session, job, text } => {
                let sentences = self.feed_for(session, job, text, true);
                self.speak(session, sentences);
            }
            Inbound::Say { session, text } => {
                let text = speakable(&text);
                self.feed(VoiceEvent::Speak { session, text });
            }
            Inbound::Spoken => self.feed(VoiceEvent::Spoken),
            Inbound::Transcribed { rev, text } => self.feed(VoiceEvent::Transcribed { rev, text }),
            Inbound::Failed(message) => self.feed(VoiceEvent::Failed(message)),
            Inbound::Reload => {
                self.speaker = None;
                self.speaker_failed = false;
                // A model change is picked up by `loaded` anyway; this only frees
                // memory, so skip it while a load or transcription holds the slot.
                if !self.transcribing()
                    && let Ok(mut slot) = self.transcriber.try_lock()
                {
                    *slot = None;
                }
            }
        }
    }

    /// New sentences of the answer for `(session, job)`; a new job starts a new feed.
    fn feed_for(&mut self, session: u64, job: u64, text: String, done: bool) -> Vec<String> {
        if !self.reading.as_ref().is_some_and(|(s, j, ..)| *s == session && *j == job) {
            self.reading = Some((session, job, String::new(), SpeechFeed::default()));
        }
        let Some((_, _, latest, feed)) = self.reading.as_mut() else { return Vec::new() };
        *latest = text;
        let sentences = if done { feed.finish(latest) } else { feed.push(latest) };
        if done {
            self.reading = None;
        }
        sentences
    }

    fn speak(&mut self, session: u64, sentences: Vec<String>) {
        for text in sentences {
            self.feed(VoiceEvent::Speak { session, text });
        }
    }

    fn transcribing(&self) -> bool {
        matches!(self.machine.phase(), crate::voice::VoicePhase::Transcribing { .. })
    }

    fn feed(&mut self, event: VoiceEvent) {
        let was_transcribing = self.transcribing();
        trace!("{event:?} in {:?}", self.machine.phase());
        let effects = self.machine.step(event, Instant::now());
        trace!("  -> {:?} {effects:?}", self.machine.phase());
        // Anything that leaves transcription early (Esc, a new press, the
        // end of the session) stops the work in flight.
        if was_transcribing
            && !self.transcribing()
            && let Some(cancel) = self.cancel.take()
        {
            cancel.store(true, Ordering::Release);
        }
        for effect in effects {
            self.apply(effect);
        }
        self.busy.store(self.machine.session().is_some(), Ordering::Release);
        self.listening.store(
            matches!(self.machine.phase(), crate::voice::VoicePhase::Listening { .. }),
            Ordering::Release,
        );
    }

    fn apply(&mut self, effect: VoiceEffect) {
        match effect {
            VoiceEffect::StartMic => {
                self.recorder = None;
                self.endpointer = None;
                match Native::record(MAX_LISTEN) {
                    Ok(recorder) => {
                        self.recorder = Some(recorder);
                        self.cap_at = Some(Instant::now() + MAX_LISTEN);
                        self.tick_at = Some(Instant::now() + FRAME);
                    }
                    Err(error) => {
                        let _ = self.inbox.send(Inbound::Failed(error));
                    }
                }
            }
            VoiceEffect::StopMic => {
                self.cap_at = None;
                self.tick_at = None;
                self.endpointer = None;
                self.recording = self.recorder.take().map(|recorder| recorder.finish(stt::RATE));
                if let Some(recording) = &self.recording {
                    let peak = recording.samples.as_slice().iter().fold(0f32, |peak, s| peak.max(s.abs()));
                    trace!("recorded {:.2} s, peak {peak:.4}", recording.samples.len() as f32 / recording.rate.max(1) as f32);
                }
            }
            VoiceEffect::DiscardMic => {
                self.cap_at = None;
                self.tick_at = None;
                self.endpointer = None;
                if let Some(recorder) = self.recorder.take() {
                    recorder.discard();
                }
                self.recording = None;
            }
            VoiceEffect::Transcribe { rev } => self.transcribe(rev),
            VoiceEffect::Speak(text) => {
                if self.speaker_failed {
                    let _ = self.inbox.send(Inbound::Spoken);
                    return;
                }
                if self.speaker.is_none() {
                    let voice = settings::load(&self.app).ok().and_then(|config| config.voice_name);
                    let inbox = self.inbox.clone();
                    match Native::speaker(voice.as_deref(), move || {
                        let _ = inbox.send(Inbound::Spoken);
                    }) {
                        Ok(speaker) => self.speaker = Some(speaker),
                        Err(error) => {
                            self.speaker_failed = true;
                            let _ = self.inbox.send(Inbound::Failed(error));
                            return;
                        }
                    }
                }
                if let Some(speaker) = &self.speaker {
                    speaker.say(&text);
                }
            }
            VoiceEffect::StopSpeech => {
                if let Some(speaker) = &self.speaker {
                    speaker.stop();
                }
            }
            VoiceEffect::Badge(state) => status::voice(
                &self.app,
                match state {
                    VoiceState::Listening => Some(Stage::Listening),
                    VoiceState::Transcribing => Some(Stage::Transcribing),
                    VoiceState::Idle | VoiceState::Heard => None,
                },
            ),
            VoiceEffect::Emit(payload) => {
                let _ = self.app.emit_to(PANEL, "voice", payload);
            }
            VoiceEffect::Notice(message) => {
                self.app.state::<AppState>().surfaces.notice(&self.app, &message);
            }
        }
    }

    /// Starts loading Whisper while the person speaks, so the first
    /// transcription doesn't wait for it.
    fn preload(&self) {
        // Busy means a load or transcription is already under way.
        match self.transcriber.try_lock() {
            Ok(slot) if slot.is_none() => {}
            _ => return,
        }
        let slot = Arc::clone(&self.transcriber);
        let app = self.app.clone();
        let _ = std::thread::Builder::new()
            .name("clickiee-whisper-load".into())
            .spawn(move || {
                let _ = loaded(&app, &slot);
            });
    }

    fn transcribe(&mut self, rev: u32) {
        let Some(recording) = self.recording.take() else {
            let _ = self.inbox.send(Inbound::Transcribed { rev, text: String::new() });
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        let slot = Arc::clone(&self.transcriber);
        let inbox = self.inbox.clone();
        let app = self.app.clone();
        let spawned = std::thread::Builder::new()
            .name("clickiee-whisper".into())
            .spawn(move || {
                let started = Instant::now();
                let result = loaded(&app, &slot)
                    .and_then(|transcriber| transcriber.transcribe(&recording, &cancel));
                trace!("whisper {:?} in {:?}", result, started.elapsed());
                drop(recording);
                let _ = inbox.send(match result {
                    // Transcripts are what the person said; still scrub before they leave Rust.
                    Ok(text) => Inbound::Transcribed { rev, text: privacy::scrub(&text).0 },
                    Err(error) => Inbound::Failed(error),
                });
            });
        if spawned.is_err() {
            let _ = self.inbox.send(Inbound::Failed("Clickiee couldn\u{2019}t transcribe that. Try again.".into()));
        }
    }
}

/// The loaded Whisper model for the current settings, loading it if needed.
/// The slot's lock serializes loads, so a preload and a transcription never
/// load the model twice.
fn loaded(app: &AppHandle, slot: &Mutex<Option<Arc<Transcriber>>>) -> Result<Arc<Transcriber>, String> {
    let mut slot = slot.lock().unwrap();
    let config: Settings = settings::load(app)?;
    let model = voice_model::model(&config.voice_model)?;
    if let Some(current) = slot.as_ref().filter(|current| current.model() == model) {
        return Ok(Arc::clone(current));
    }
    let dir = voice_model::models_dir(app)?;
    let transcriber = Arc::new(Transcriber::load(&voice_model::path(&dir, model), model)?);
    *slot = Some(Arc::clone(&transcriber));
    Ok(transcriber)
}
