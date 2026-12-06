//! Local speech-to-text with Whisper (whisper.cpp). The model file is checked
//! against its pinned hash before it is loaded; audio goes in, text comes out,
//! and nothing leaves the computer. Transcription is CPU-heavy, so callers run
//! it on a blocking thread.

use super::voice_model::{self, ModelFile};
use crate::platform::audio::Recording;
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

const FAILED: &str = "Clickiee couldn\u{2019}t transcribe that. Try again.";

/// Whisper wants 16 kHz mono.
pub const RATE: u32 = crate::voice::SAMPLE_RATE;

/// A loaded Whisper model. Loading takes a second or two; keep it while voice
/// questions are on.
pub struct Transcriber {
    context: WhisperContext,
    model: ModelFile,
}

impl Transcriber {
    /// Verifies the model file, then loads it.
    pub fn load(file: &Path, model: ModelFile) -> Result<Self, String> {
        voice_model::verify(file, model)?;
        // Route whisper.cpp's console logging away from stderr.
        whisper_rs::install_logging_hooks();
        let context = WhisperContext::new_with_params(file, WhisperContextParameters::default())
            .map_err(|_| "The voice model could not be loaded.".to_owned())?;
        Ok(Self { context, model })
    }

    pub fn model(&self) -> ModelFile {
        self.model
    }

    /// Transcribes English speech. Returns the raw text (possibly with
    /// Whisper's non-speech markers) or an empty string for silence. Setting
    /// `cancel` stops the work early and returns an empty string.
    pub fn transcribe(&self, recording: &Recording, cancel: &Arc<AtomicBool>) -> Result<String, String> {
        if recording.rate != RATE {
            return Err(FAILED.into());
        }
        // Whisper pads anything shorter than a second; very short clips are noise.
        if recording.samples.len() < RATE as usize / 4 {
            return Ok(String::new());
        }
        // A muted or disconnected microphone delivers digital silence, which
        // whisper.cpp fails on rather than transcribing as nothing.
        if is_silent(recording.samples.as_slice()) {
            return Ok(String::new());
        }
        let mut state = self.context.create_state().map_err(|_| FAILED.to_owned())?;
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(Some("en"));
        params.set_n_threads(threads());
        params.set_no_timestamps(true);
        params.set_no_context(true);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_special(false);
        params.set_print_timestamps(false);
        let flag = Arc::clone(cancel);
        params.set_abort_callback_safe(move || flag.load(Ordering::Relaxed));
        if state.full(params, recording.samples.as_slice()).is_err() {
            return if cancel.load(Ordering::Relaxed) { Ok(String::new()) } else { Err(FAILED.into()) };
        }
        if cancel.load(Ordering::Relaxed) {
            return Ok(String::new());
        }
        let mut text = String::new();
        for segment in state.as_iter() {
            // Segments Whisper itself rates as probably silence are dropped.
            if segment.no_speech_probability() > 0.8 {
                continue;
            }
            if let Ok(part) = segment.to_str_lossy() {
                text.push_str(&part);
                text.push(' ');
            }
        }
        Ok(text.trim().to_owned())
    }
}

/// Below this peak level (about -80 dBFS) a recording holds no speech.
const SILENCE_PEAK: f32 = 1e-4;

fn is_silent(samples: &[f32]) -> bool {
    samples.iter().all(|sample| sample.abs() < SILENCE_PEAK)
}

/// Half the logical cores, between 2 and 8: fast without starving the desktop.
fn threads() -> i32 {
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    (cores / 2).clamp(2, 8) as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::audio::{Samples, resample};
    use std::path::PathBuf;

    /// Reads a 16-bit PCM WAV (any rate, any channel count) as mono at [`RATE`].
    fn read_wav(file: &Path) -> Recording {
        let bytes = std::fs::read(file).expect("fixture");
        assert_eq!(&bytes[..4], b"RIFF");
        let mut offset = 12;
        let (mut channels, mut rate, mut data) = (0u16, 0u32, None);
        while offset + 8 <= bytes.len() {
            let id = &bytes[offset..offset + 4];
            let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
            let body = &bytes[offset + 8..(offset + 8 + size).min(bytes.len())];
            match id {
                b"fmt " => {
                    assert_eq!(u16::from_le_bytes([body[0], body[1]]), 1, "PCM only");
                    channels = u16::from_le_bytes([body[2], body[3]]);
                    rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
                    assert_eq!(u16::from_le_bytes([body[14], body[15]]), 16, "16-bit only");
                }
                b"data" => data = Some(body),
                _ => {}
            }
            offset += 8 + size + (size & 1);
        }
        let samples: Vec<f32> = data
            .expect("data chunk")
            .chunks_exact(2)
            .map(|pair| f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32768.0)
            .collect();
        let mono: Vec<f32> = crate::platform::audio::downmix(&samples, usize::from(channels)).collect();
        let samples: Samples = resample(&mono, rate, RATE);
        Recording { samples, rate: RATE }
    }

    fn model_dir() -> PathBuf {
        std::env::var("CLICKIEE_VOICE_MODEL_DIR")
            .map(PathBuf::from)
            .expect("set CLICKIEE_VOICE_MODEL_DIR to a folder holding ggml-tiny.en.bin or ggml-base.en.bin")
    }

    fn loaded() -> Transcriber {
        let dir = model_dir();
        let model = ["base.en", "tiny.en"]
            .into_iter()
            .map(|name| voice_model::model(name).unwrap())
            .find(|model| voice_model::installed(&dir, *model))
            .expect("no voice model in CLICKIEE_VOICE_MODEL_DIR");
        Transcriber::load(&voice_model::path(&dir, model), model).expect("load")
    }

    #[test]
    fn digital_silence_is_detected() {
        assert!(is_silent(&[0.0; 100]));
        assert!(is_silent(&[0.00005, -0.00005]));
        assert!(!is_silent(&[0.0, 0.01, 0.0]));
    }

    #[test]
    fn threads_stay_in_range() {
        assert!((2..=8).contains(&threads()));
    }

    #[test]
    #[ignore = "needs CLICKIEE_VOICE_MODEL_DIR with a Whisper model"]
    fn voice_transcribe_live() {
        let transcriber = loaded();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello.wav");
        let recording = read_wav(&fixture);
        let started = std::time::Instant::now();
        let text = transcriber.transcribe(&recording, &Arc::new(AtomicBool::new(false))).expect("transcribe");
        eprintln!("{:?} in {:?} with {}", text, started.elapsed(), transcriber.model().name);
        let lower = text.to_lowercase();
        // The fixture says "Hey, how do I change the font size in this document?"
        assert!(lower.contains("font size"), "heard {text:?}");
    }

    #[test]
    #[ignore = "needs CLICKIEE_VOICE_MODEL_DIR with a Whisper model"]
    fn voice_transcribe_live_silence_is_empty() {
        let transcriber = loaded();
        let mut samples = Samples::default();
        samples.extend_up_to(std::iter::repeat_n(0.0, RATE as usize * 2), RATE as usize * 2);
        let text = transcriber
            .transcribe(&Recording { samples, rate: RATE }, &Arc::new(AtomicBool::new(false)))
            .expect("transcribe");
        assert_eq!(crate::voice::clean_transcript(&text), "", "heard {text:?}");
    }

    #[test]
    #[ignore = "needs CLICKIEE_VOICE_MODEL_DIR with a Whisper model"]
    fn voice_transcribe_live_cancel_returns_nothing() {
        let transcriber = loaded();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello.wav");
        let recording = read_wav(&fixture);
        let text = transcriber.transcribe(&recording, &Arc::new(AtomicBool::new(true))).expect("transcribe");
        assert_eq!(text, "");
    }
}
