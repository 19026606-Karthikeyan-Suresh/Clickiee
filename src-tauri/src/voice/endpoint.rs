//! Hands-free end of a voice question: from the microphone level, decides
//! when the person has finished speaking, or that they never started.
//!
//! The level of the room (the floor) is learned as the recording runs, so a
//! fan or a loud microphone doesn't count as speech for long. Speech is
//! anything clearly above the floor.

use std::time::Duration;

/// How often the actor measures the level.
pub const FRAME: Duration = Duration::from_millis(100);
/// Speech needed before a pause can end the question; a key click is shorter.
pub const MIN_SPEECH: Duration = Duration::from_millis(400);
/// A pause this long after speech ends the question.
pub const END_PAUSE: Duration = Duration::from_millis(1_200);
/// Stop waiting when nobody has spoken for this long.
pub const NO_SPEECH: Duration = Duration::from_secs(8);
/// The quietest level (RMS) counted as speech, however quiet the room.
const MIN_LEVEL: f32 = 0.002;
/// Speech is at least this many times the room's level.
const ABOVE_FLOOR: f32 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Endpoint {
    /// The person spoke and then paused: transcribe.
    SpeechEnded,
    /// Nothing was said: drop the audio.
    NoSpeech,
}

#[derive(Debug, Default)]
pub struct Endpointer {
    floor: Option<f32>,
    elapsed: Duration,
    speech: Duration,
    pause: Duration,
}

impl Endpointer {
    /// Takes the RMS level of the latest `frame` of audio.
    pub fn push(&mut self, level: f32, frame: Duration) -> Option<Endpoint> {
        let level = if level.is_finite() { level.abs() } else { 0.0 };
        let floor = *self.floor.get_or_insert(level.min(MIN_LEVEL));
        let speaking = level >= (floor * ABOVE_FLOOR).max(MIN_LEVEL);
        // The floor drops at once, climbs quickly through quiet frames and
        // only slowly through speech, so a long sentence isn't learned as noise.
        let rise = if speaking { 0.001 } else { 0.2 };
        self.floor = Some(if level < floor { level } else { floor + (level - floor) * rise });
        self.elapsed += frame;
        if speaking {
            self.speech += frame;
            self.pause = Duration::ZERO;
        } else {
            self.pause += frame;
        }
        if self.speech >= MIN_SPEECH {
            (self.pause >= END_PAUSE).then_some(Endpoint::SpeechEnded)
        } else {
            (self.elapsed >= NO_SPEECH).then_some(Endpoint::NoSpeech)
        }
    }

    /// The room's level so far, for traces.
    pub fn floor(&self) -> f32 {
        self.floor.unwrap_or_default()
    }

    /// How much speech was heard, for traces.
    pub fn speech(&self) -> Duration {
        self.speech
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds `seconds` of a steady `level`; returns the first endpoint.
    fn feed(endpointer: &mut Endpointer, level: f32, seconds: f32) -> Option<Endpoint> {
        let frames = (seconds / FRAME.as_secs_f32()).round() as usize;
        (0..frames).find_map(|_| endpointer.push(level, FRAME))
    }

    #[test]
    fn a_pause_after_speech_ends_the_question() {
        let mut endpointer = Endpointer::default();
        assert_eq!(feed(&mut endpointer, 0.0005, 0.5), None);
        assert_eq!(feed(&mut endpointer, 0.05, 2.0), None);
        assert_eq!(feed(&mut endpointer, 0.0005, 1.0), None, "a short pause keeps listening");
        assert_eq!(feed(&mut endpointer, 0.05, 1.0), None);
        assert_eq!(feed(&mut endpointer, 0.0005, END_PAUSE.as_secs_f32()), Some(Endpoint::SpeechEnded));
    }

    #[test]
    fn speaking_straight_away_still_counts() {
        let mut endpointer = Endpointer::default();
        assert_eq!(feed(&mut endpointer, 0.08, 1.5), None);
        assert_eq!(feed(&mut endpointer, 0.0008, 1.3), Some(Endpoint::SpeechEnded));
    }

    #[test]
    fn a_long_sentence_is_not_learned_as_noise() {
        let mut endpointer = Endpointer::default();
        feed(&mut endpointer, 0.0005, 0.3);
        assert_eq!(feed(&mut endpointer, 0.03, 20.0), None);
    }

    #[test]
    fn silence_gives_up() {
        let mut endpointer = Endpointer::default();
        assert_eq!(feed(&mut endpointer, 0.0004, NO_SPEECH.as_secs_f32() - 0.2), None);
        assert_eq!(feed(&mut endpointer, 0.0004, 0.2), Some(Endpoint::NoSpeech));
    }

    #[test]
    fn a_key_click_is_not_speech() {
        let mut endpointer = Endpointer::default();
        feed(&mut endpointer, 0.0005, 0.2);
        feed(&mut endpointer, 0.2, 0.1);
        assert_eq!(feed(&mut endpointer, 0.0005, NO_SPEECH.as_secs_f32()), Some(Endpoint::NoSpeech));
    }

    #[test]
    fn a_steady_noisy_room_is_learned() {
        let mut endpointer = Endpointer::default();
        // A fan well above the quietest speech level, and no one talking.
        assert_eq!(feed(&mut endpointer, 0.004, 3.0), None);
        assert!(endpointer.floor() > 0.003, "floor {}", endpointer.floor());
        assert_eq!(feed(&mut endpointer, 0.05, 1.0), None);
        assert_eq!(feed(&mut endpointer, 0.004, END_PAUSE.as_secs_f32()), Some(Endpoint::SpeechEnded));
    }

    #[test]
    fn broken_levels_are_silence() {
        let mut endpointer = Endpointer::default();
        assert_eq!(feed(&mut endpointer, f32::NAN, NO_SPEECH.as_secs_f32()), Some(Endpoint::NoSpeech));
    }
}
