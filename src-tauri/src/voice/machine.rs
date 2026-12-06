//! The voice state machine: hotkey presses, the end of speech, transcripts
//! and speech go in; microphone, transcription, speech and UI effects come out.
//!
//! Rules it enforces:
//! - The microphone opens on a press and closes when the person pauses, asks
//!   to stop (the key again, Stop or Esc), or after [`super::MAX_LISTEN`]
//!   (the actor's timer sends [`VoiceEvent::Cap`]).
//! - Stopping within [`MIN_LISTEN`] is a double press: dropped without transcribing.
//! - One transcription at a time; results from an older recording are
//!   dropped by revision.
//! - A new press, Esc or the end of the session stops speech at once.

use super::{MIN_LISTEN, NOT_HEARD, SPEAK_NOW, VoicePayload, VoiceState, clean_transcript, endpoint::Endpoint};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoicePhase {
    Idle,
    Listening { session: u64, started: Instant },
    Transcribing { session: u64, rev: u32 },
    Speaking { session: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceEvent {
    /// The hotkey went down and the session's foreground window passed its guard.
    Pressed { session: u64 },
    /// The person asked to stop listening: the hotkey again or the panel's Stop.
    Stop,
    /// The microphone delivered its first audio.
    Live,
    /// The person finished speaking, or never started.
    Endpoint(Endpoint),
    /// [`super::MAX_LISTEN`] passed while listening.
    Cap,
    /// Esc while listening, transcribing or speaking.
    Escape,
    /// The session was dismissed, cancelled or replaced.
    SessionEnded { session: u64 },
    /// Whisper finished. `text` is already scrubbed.
    Transcribed { rev: u32, text: String },
    /// The microphone, Whisper or the speaker failed.
    Failed(String),
    /// Text to read aloud for a voice session.
    Speak { session: u64, text: String },
    /// The speaker finished everything queued.
    Spoken,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceEffect {
    StartMic,
    /// Close the microphone and keep the audio for [`VoiceEffect::Transcribe`].
    StopMic,
    /// Close the microphone and wipe the audio.
    DiscardMic,
    Transcribe { rev: u32 },
    Speak(String),
    StopSpeech,
    /// What the status badge shows (`Idle` hides the voice stage).
    Badge(VoiceState),
    /// The `voice` event for the panel.
    Emit(VoicePayload),
    Notice(String),
}

#[derive(Debug)]
pub struct Voice {
    phase: VoicePhase,
    rev: u32,
}

impl Default for Voice {
    fn default() -> Self {
        Self { phase: VoicePhase::Idle, rev: 0 }
    }
}

fn emit(session: u64, state: VoiceState) -> VoiceEffect {
    VoiceEffect::Emit(VoicePayload { session, state, text: None })
}

/// Back to Idle after the microphone or a transcription ended without a question.
fn settle(session: u64) -> [VoiceEffect; 2] {
    [VoiceEffect::Badge(VoiceState::Idle), emit(session, VoiceState::Idle)]
}

impl Voice {
    pub fn phase(&self) -> VoicePhase {
        self.phase
    }

    /// The session the machine is busy with, if any.
    pub fn session(&self) -> Option<u64> {
        match self.phase {
            VoicePhase::Idle => None,
            VoicePhase::Listening { session, .. }
            | VoicePhase::Transcribing { session, .. }
            | VoicePhase::Speaking { session } => Some(session),
        }
    }

    #[cfg(test)]
    pub fn is_listening(&self) -> bool {
        matches!(self.phase, VoicePhase::Listening { .. })
    }

    pub fn step(&mut self, event: VoiceEvent, now: Instant) -> Vec<VoiceEffect> {
        use VoiceEffect as E;
        use VoicePhase as P;
        match (self.phase, event) {
            (phase, VoiceEvent::Pressed { session }) => {
                let mut effects = match phase {
                    P::Speaking { .. } => vec![E::StopSpeech],
                    // Not expected (the hotkey doesn't repeat), but never leave a mic open.
                    P::Listening { .. } => vec![E::DiscardMic],
                    _ => vec![],
                };
                self.phase = P::Listening { session, started: now };
                effects.extend([
                    E::StartMic,
                    E::Badge(VoiceState::Listening),
                    emit(session, VoiceState::Listening),
                ]);
                effects
            }
            (P::Listening { .. }, VoiceEvent::Live) => vec![E::Notice(SPEAK_NOW.into())],
            (P::Listening { session, .. }, VoiceEvent::Endpoint(Endpoint::SpeechEnded)) => self.transcribe(session),
            (P::Listening { session, .. }, VoiceEvent::Endpoint(Endpoint::NoSpeech)) => {
                let mut effects = self.stop(session, E::DiscardMic);
                effects.push(E::Notice(NOT_HEARD.into()));
                effects
            }
            (P::Listening { session, started }, VoiceEvent::Stop) => {
                if now.saturating_duration_since(started) < MIN_LISTEN {
                    self.phase = P::Idle;
                    let mut effects = vec![E::DiscardMic];
                    effects.extend(settle(session));
                    effects
                } else {
                    self.transcribe(session)
                }
            }
            (P::Listening { session, .. }, VoiceEvent::Cap) => self.transcribe(session),
            (P::Listening { session, .. }, VoiceEvent::Escape) => self.stop(session, E::DiscardMic),
            (P::Transcribing { session, .. }, VoiceEvent::Escape) => {
                self.rev += 1;
                self.phase = P::Idle;
                settle(session).into()
            }
            (P::Speaking { session }, VoiceEvent::Escape) => self.stop(session, E::StopSpeech),
            (phase, VoiceEvent::SessionEnded { session }) if self.session() == Some(session) => {
                match phase {
                    P::Listening { .. } => self.stop(session, E::DiscardMic),
                    P::Speaking { .. } => self.stop(session, E::StopSpeech),
                    _ => {
                        self.rev += 1;
                        self.phase = P::Idle;
                        vec![E::Badge(VoiceState::Idle)]
                    }
                }
            }
            (P::Transcribing { session, rev }, VoiceEvent::Transcribed { rev: done, text })
                if rev == done =>
            {
                self.phase = P::Idle;
                let text = clean_transcript(&text);
                if text.is_empty() {
                    let mut effects = settle(session).to_vec();
                    effects.push(E::Notice(NOT_HEARD.into()));
                    effects
                } else {
                    vec![
                        E::Badge(VoiceState::Idle),
                        E::Emit(VoicePayload { session, state: VoiceState::Heard, text: Some(text) }),
                    ]
                }
            }
            (phase, VoiceEvent::Failed(message)) => {
                let mut effects = match phase {
                    P::Listening { .. } => vec![E::DiscardMic],
                    P::Speaking { .. } => vec![E::StopSpeech],
                    _ => vec![],
                };
                if let P::Transcribing { .. } = phase {
                    self.rev += 1;
                }
                if let Some(session) = self.session() {
                    effects.extend(settle(session));
                }
                self.phase = P::Idle;
                effects.push(E::Notice(message));
                effects
            }
            (P::Idle, VoiceEvent::Speak { session, text }) => self.speak(session, text, vec![]),
            (P::Speaking { session: current }, VoiceEvent::Speak { session, text }) => {
                // A newer session interrupts the old answer; the same session queues.
                let prefix = if current == session { vec![] } else { vec![E::StopSpeech] };
                self.speak(session, text, prefix)
            }
            (P::Speaking { .. }, VoiceEvent::Spoken) => {
                self.phase = P::Idle;
                vec![]
            }
            _ => vec![],
        }
    }

    fn transcribe(&mut self, session: u64) -> Vec<VoiceEffect> {
        self.rev += 1;
        self.phase = VoicePhase::Transcribing { session, rev: self.rev };
        vec![
            VoiceEffect::StopMic,
            VoiceEffect::Transcribe { rev: self.rev },
            VoiceEffect::Badge(VoiceState::Transcribing),
            emit(session, VoiceState::Transcribing),
        ]
    }

    fn stop(&mut self, session: u64, first: VoiceEffect) -> Vec<VoiceEffect> {
        self.phase = VoicePhase::Idle;
        let mut effects = vec![first];
        effects.extend(settle(session));
        effects
    }

    fn speak(&mut self, session: u64, text: String, mut effects: Vec<VoiceEffect>) -> Vec<VoiceEffect> {
        if text.trim().is_empty() {
            return effects;
        }
        self.phase = VoicePhase::Speaking { session };
        effects.push(VoiceEffect::Speak(text));
        effects
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use VoiceEffect as E;

    const S: u64 = 7;

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    fn listening(start: Instant) -> Voice {
        let mut voice = Voice::default();
        voice.step(VoiceEvent::Pressed { session: S }, start);
        voice
    }

    fn transcribing(start: Instant) -> Voice {
        let mut voice = listening(start);
        voice.step(VoiceEvent::Stop, at(start, 2000));
        voice
    }

    fn speaking(start: Instant) -> Voice {
        let mut voice = Voice::default();
        voice.step(VoiceEvent::Speak { session: S, text: "Hello.".into() }, start);
        voice
    }

    fn payload(state: VoiceState) -> E {
        E::Emit(VoicePayload { session: S, state, text: None })
    }

    #[test]
    fn a_press_opens_the_microphone() {
        let start = Instant::now();
        let mut voice = Voice::default();
        let effects = voice.step(VoiceEvent::Pressed { session: S }, start);
        assert_eq!(effects, [E::StartMic, E::Badge(VoiceState::Listening), payload(VoiceState::Listening)]);
        assert!(voice.is_listening());
    }

    #[test]
    fn a_press_while_speaking_stops_the_speech_first() {
        let start = Instant::now();
        let mut voice = speaking(start);
        let effects = voice.step(VoiceEvent::Pressed { session: S + 1 }, start);
        assert_eq!(effects[..2], [E::StopSpeech, E::StartMic]);
        assert_eq!(voice.session(), Some(S + 1));
    }

    #[test]
    fn a_second_press_while_listening_never_leaves_a_microphone_open() {
        let start = Instant::now();
        let mut voice = listening(start);
        let effects = voice.step(VoiceEvent::Pressed { session: S + 1 }, at(start, 500));
        assert_eq!(effects[..2], [E::DiscardMic, E::StartMic]);
    }

    #[test]
    fn stopping_transcribes() {
        let start = Instant::now();
        let mut voice = listening(start);
        let effects = voice.step(VoiceEvent::Stop, at(start, 1500));
        assert_eq!(
            effects,
            [E::StopMic, E::Transcribe { rev: 1 }, E::Badge(VoiceState::Transcribing), payload(VoiceState::Transcribing)]
        );
        assert_eq!(voice.phase(), VoicePhase::Transcribing { session: S, rev: 1 });
    }

    #[test]
    fn a_double_press_is_dropped() {
        let start = Instant::now();
        let mut voice = listening(start);
        let effects = voice.step(VoiceEvent::Stop, at(start, 299));
        assert_eq!(effects, [E::DiscardMic, E::Badge(VoiceState::Idle), payload(VoiceState::Idle)]);
        assert_eq!(voice.phase(), VoicePhase::Idle);
    }

    #[test]
    fn the_cap_transcribes_and_a_later_stop_does_nothing() {
        let start = Instant::now();
        let mut voice = listening(start);
        let effects = voice.step(VoiceEvent::Cap, at(start, 30_000));
        assert_eq!(effects[..2], [E::StopMic, E::Transcribe { rev: 1 }]);
        assert!(voice.step(VoiceEvent::Stop, at(start, 31_000)).is_empty());
    }

    #[test]
    fn live_audio_tells_the_person_to_speak() {
        let start = Instant::now();
        let mut voice = listening(start);
        assert_eq!(voice.step(VoiceEvent::Live, at(start, 300)), [E::Notice(SPEAK_NOW.into())]);
        assert!(voice.is_listening());
        assert!(Voice::default().step(VoiceEvent::Live, start).is_empty());
    }

    #[test]
    fn a_pause_after_speech_transcribes() {
        let start = Instant::now();
        let mut voice = listening(start);
        let effects = voice.step(VoiceEvent::Endpoint(Endpoint::SpeechEnded), at(start, 4000));
        assert_eq!(effects[..2], [E::StopMic, E::Transcribe { rev: 1 }]);
        assert_eq!(voice.phase(), VoicePhase::Transcribing { session: S, rev: 1 });
    }

    #[test]
    fn no_speech_wipes_the_audio_and_says_so() {
        let start = Instant::now();
        let mut voice = listening(start);
        let effects = voice.step(VoiceEvent::Endpoint(Endpoint::NoSpeech), at(start, 8000));
        assert_eq!(
            effects,
            [E::DiscardMic, E::Badge(VoiceState::Idle), payload(VoiceState::Idle), E::Notice(NOT_HEARD.into())]
        );
        assert_eq!(voice.phase(), VoicePhase::Idle);
    }

    #[test]
    fn a_late_endpoint_after_stopping_does_nothing() {
        let start = Instant::now();
        let mut voice = transcribing(start);
        assert!(voice.step(VoiceEvent::Endpoint(Endpoint::SpeechEnded), at(start, 2100)).is_empty());
        assert!(voice.step(VoiceEvent::Endpoint(Endpoint::NoSpeech), at(start, 2100)).is_empty());
    }

    #[test]
    fn esc_while_listening_wipes_the_audio() {
        let start = Instant::now();
        let mut voice = listening(start);
        let effects = voice.step(VoiceEvent::Escape, at(start, 800));
        assert_eq!(effects, [E::DiscardMic, E::Badge(VoiceState::Idle), payload(VoiceState::Idle)]);
    }

    #[test]
    fn esc_while_transcribing_drops_the_result() {
        let start = Instant::now();
        let mut voice = transcribing(start);
        let effects = voice.step(VoiceEvent::Escape, at(start, 2100));
        assert_eq!(effects, [E::Badge(VoiceState::Idle), payload(VoiceState::Idle)]);
        let late = voice.step(VoiceEvent::Transcribed { rev: 1, text: "hello".into() }, at(start, 2500));
        assert!(late.is_empty());
    }

    #[test]
    fn esc_while_speaking_stops_the_speech() {
        let start = Instant::now();
        let mut voice = speaking(start);
        let effects = voice.step(VoiceEvent::Escape, start);
        assert_eq!(effects[0], E::StopSpeech);
        assert_eq!(voice.phase(), VoicePhase::Idle);
    }

    #[test]
    fn the_end_of_the_session_closes_the_microphone_or_the_speech() {
        let start = Instant::now();
        let mut voice = listening(start);
        assert_eq!(voice.step(VoiceEvent::SessionEnded { session: S }, start)[0], E::DiscardMic);
        let mut voice = speaking(start);
        assert_eq!(voice.step(VoiceEvent::SessionEnded { session: S }, start)[0], E::StopSpeech);
        let mut voice = transcribing(start);
        assert_eq!(voice.step(VoiceEvent::SessionEnded { session: S }, start), [E::Badge(VoiceState::Idle)]);
        assert!(voice.step(VoiceEvent::Transcribed { rev: 1, text: "hi".into() }, start).is_empty());
    }

    #[test]
    fn the_end_of_another_session_changes_nothing() {
        let start = Instant::now();
        let mut voice = listening(start);
        assert!(voice.step(VoiceEvent::SessionEnded { session: S + 1 }, start).is_empty());
        assert!(voice.is_listening());
    }

    #[test]
    fn a_transcript_is_cleaned_and_handed_to_the_panel() {
        let start = Instant::now();
        let mut voice = transcribing(start);
        let effects = voice.step(VoiceEvent::Transcribed { rev: 1, text: " [BLANK_AUDIO] what  is this? ".into() }, start);
        assert_eq!(
            effects,
            [
                E::Badge(VoiceState::Idle),
                E::Emit(VoicePayload { session: S, state: VoiceState::Heard, text: Some("what is this?".into()) }),
            ]
        );
        assert_eq!(voice.phase(), VoicePhase::Idle);
    }

    #[test]
    fn silence_says_it_did_not_catch_that() {
        let start = Instant::now();
        let mut voice = transcribing(start);
        let effects = voice.step(VoiceEvent::Transcribed { rev: 1, text: "[BLANK_AUDIO]".into() }, start);
        assert_eq!(effects, [E::Badge(VoiceState::Idle), payload(VoiceState::Idle), E::Notice(NOT_HEARD.into())]);
    }

    #[test]
    fn a_stale_transcript_is_dropped() {
        let start = Instant::now();
        let mut voice = transcribing(start);
        voice.step(VoiceEvent::Pressed { session: S + 1 }, start);
        voice.step(VoiceEvent::Stop, at(start, 1000));
        assert!(voice.step(VoiceEvent::Transcribed { rev: 1, text: "old".into() }, start).is_empty());
        let fresh = voice.step(VoiceEvent::Transcribed { rev: 2, text: "new".into() }, start);
        assert!(matches!(&fresh[1], E::Emit(VoicePayload { session, text: Some(text), .. }) if *session == S + 1 && text == "new"));
    }

    #[test]
    fn a_failure_while_listening_wipes_the_audio_and_tells_the_person() {
        let start = Instant::now();
        let mut voice = listening(start);
        let effects = voice.step(VoiceEvent::Failed("No microphone.".into()), start);
        assert_eq!(
            effects,
            [E::DiscardMic, E::Badge(VoiceState::Idle), payload(VoiceState::Idle), E::Notice("No microphone.".into())]
        );
        assert_eq!(voice.phase(), VoicePhase::Idle);
    }

    #[test]
    fn a_failure_while_transcribing_drops_any_late_result() {
        let start = Instant::now();
        let mut voice = transcribing(start);
        voice.step(VoiceEvent::Failed("Whisper failed.".into()), start);
        assert!(voice.step(VoiceEvent::Transcribed { rev: 1, text: "hi".into() }, start).is_empty());
    }

    #[test]
    fn speech_starts_when_idle_and_queues_for_the_same_session() {
        let start = Instant::now();
        let mut voice = Voice::default();
        assert_eq!(voice.step(VoiceEvent::Speak { session: S, text: "One.".into() }, start), [E::Speak("One.".into())]);
        assert_eq!(voice.step(VoiceEvent::Speak { session: S, text: "Two.".into() }, start), [E::Speak("Two.".into())]);
        assert_eq!(voice.phase(), VoicePhase::Speaking { session: S });
    }

    #[test]
    fn a_newer_session_interrupts_the_old_answer() {
        let start = Instant::now();
        let mut voice = speaking(start);
        let effects = voice.step(VoiceEvent::Speak { session: S + 1, text: "New.".into() }, start);
        assert_eq!(effects, [E::StopSpeech, E::Speak("New.".into())]);
    }

    #[test]
    fn nothing_is_spoken_while_the_person_is_asking() {
        let start = Instant::now();
        let mut voice = listening(start);
        assert!(voice.step(VoiceEvent::Speak { session: S, text: "Hi.".into() }, start).is_empty());
        let mut voice = transcribing(start);
        assert!(voice.step(VoiceEvent::Speak { session: S, text: "Hi.".into() }, start).is_empty());
    }

    #[test]
    fn empty_speech_is_ignored() {
        let start = Instant::now();
        let mut voice = Voice::default();
        assert!(voice.step(VoiceEvent::Speak { session: S, text: "  ".into() }, start).is_empty());
        assert_eq!(voice.phase(), VoicePhase::Idle);
    }

    #[test]
    fn finishing_the_queue_returns_to_idle() {
        let start = Instant::now();
        let mut voice = speaking(start);
        assert!(voice.step(VoiceEvent::Spoken, start).is_empty());
        assert_eq!(voice.phase(), VoicePhase::Idle);
    }

    #[test]
    fn stray_events_when_idle_do_nothing() {
        let start = Instant::now();
        let mut voice = Voice::default();
        for event in [VoiceEvent::Stop, VoiceEvent::Live, VoiceEvent::Cap, VoiceEvent::Escape, VoiceEvent::Spoken] {
            assert!(voice.step(event, start).is_empty());
        }
        assert!(voice.step(VoiceEvent::Transcribed { rev: 0, text: "x".into() }, start).is_empty());
    }
}
