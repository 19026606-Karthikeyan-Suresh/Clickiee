//! Voice questions: press a hotkey, ask out loud, hear the answer.
//!
//! Everything here is pure: no microphone, no speech synthesis, no model calls
//! and no I/O. The state machine decides when the microphone opens and closes,
//! when audio is transcribed and when speech starts or stops; `speech_text`
//! turns answer text into something worth saying. The actor that runs the
//! effects lives in `app::voice`.

pub mod endpoint;
pub mod machine;
pub mod speech_text;

use serde::Serialize;
use std::time::Duration;

pub use machine::{Voice, VoiceEffect, VoiceEvent, VoicePhase};

/// Stopping sooner than this after the microphone opened is a double press:
/// the audio is dropped and nothing is shown.
pub const MIN_LISTEN: Duration = Duration::from_millis(300);
/// The microphone closes on its own after this long.
pub const MAX_LISTEN: Duration = Duration::from_secs(30);
/// What Whisper expects.
pub const SAMPLE_RATE: u32 = 16_000;
/// Longest transcript passed on; well under `process`'s 8 KB limit.
pub const MAX_TRANSCRIPT: usize = 2_000;
/// Longest stretch of one answer read aloud.
pub const MAX_SPOKEN: usize = 1_200;
/// Said after an answer was cut at [`MAX_SPOKEN`].
pub const SPOKEN_TAIL: &str = "The rest is on screen.";

/// Shown when the microphone heard nothing Whisper could read.
pub const NOT_HEARD: &str = "Didn\u{2019}t catch that. Press the voice key and try again.";
/// Shown once the microphone is delivering audio.
pub const SPEAK_NOW: &str = "Speak now. Clickiee stops listening when you pause.";

/// What the panel shows for the current voice question.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceState {
    Idle,
    Listening,
    Transcribing,
    /// The transcript is ready; the panel submits it as the request.
    Heard,
}

/// The `voice` event payload. `text` is only present for [`VoiceState::Heard`]
/// and is already scrubbed and capped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VoicePayload {
    pub session: u64,
    pub state: VoiceState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// Trims a transcript, collapses whitespace, drops Whisper's non-speech
/// markers ("[BLANK_AUDIO]", "(music)") and caps the length at a char
/// boundary. Returns an empty string when nothing was said.
pub fn clean_transcript(raw: &str) -> String {
    let mut out = String::new();
    let mut depth: Option<char> = None;
    for c in raw.chars() {
        match (depth, c) {
            (None, '[') => depth = Some(']'),
            (None, '(') => depth = Some(')'),
            (Some(close), _) if c == close => depth = None,
            (Some(_), _) => {}
            (None, _) => out.push(c),
        }
    }
    let words: Vec<&str> = out.split_whitespace().collect();
    let joined = words.join(" ");
    if joined.chars().all(|c| !c.is_alphanumeric()) || is_filler(&joined) {
        return String::new();
    }
    match joined.char_indices().nth(MAX_TRANSCRIPT) {
        Some((cut, _)) => joined[..cut].trim_end().to_owned(),
        None => joined,
    }
}

/// What Whisper tends to produce from a quiet room rather than from speech.
/// A question made only of these words is treated as nothing heard.
const FILLER: [&str; 6] = ["you", "thank you", "thanks", "thank you for watching", "thanks for watching", "bye"];

fn is_filler(transcript: &str) -> bool {
    let plain: String = transcript
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    FILLER.contains(&plain.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whispers_silence_fillers_count_as_nothing_heard() {
        for filler in ["you", " You. ", "Thank you.", "Thanks for watching!", "Bye."] {
            assert_eq!(clean_transcript(filler), "", "{filler}");
        }
        assert_eq!(clean_transcript("Thank you, what does this say?"), "Thank you, what does this say?");
        assert_eq!(clean_transcript("you there?"), "you there?");
    }

    #[test]
    fn transcripts_lose_markers_and_extra_spaces() {
        assert_eq!(clean_transcript("  [BLANK_AUDIO]  what   does\nthis say? "), "what does this say?");
        assert_eq!(clean_transcript("(music) hello (applause)"), "hello");
    }

    #[test]
    fn transcripts_without_words_are_empty() {
        assert_eq!(clean_transcript("[BLANK_AUDIO]"), "");
        assert_eq!(clean_transcript(" ... "), "");
        assert_eq!(clean_transcript(""), "");
    }

    #[test]
    fn long_transcripts_are_capped_on_a_char_boundary() {
        let text = "é".repeat(MAX_TRANSCRIPT + 50);
        assert_eq!(clean_transcript(&text).chars().count(), MAX_TRANSCRIPT);
    }

    #[test]
    fn payload_omits_text_unless_heard() {
        let idle = VoicePayload { session: 3, state: VoiceState::Listening, text: None };
        assert_eq!(serde_json::to_string(&idle).unwrap(), r#"{"session":3,"state":"listening"}"#);
        let heard = VoicePayload { session: 3, state: VoiceState::Heard, text: Some("hi".into()) };
        assert_eq!(serde_json::to_string(&heard).unwrap(), r#"{"session":3,"state":"heard","text":"hi"}"#);
    }
}
