//! Spoken replies through the built-in Windows speech synthesizer. Fully
//! offline: text is synthesized with `SpeechSynthesizer` and played with a
//! `MediaPlayer` on a dedicated thread, one utterance at a time.

use super::WinRtSession;
use crate::platform::VoiceInfo;
use std::{
    collections::VecDeque,
    sync::mpsc,
    thread::JoinHandle,
    time::Duration,
};
use windows::{
    Foundation::TypedEventHandler,
    Media::{
        Core::MediaSource,
        Playback::{MediaPlayer, MediaPlayerAudioCategory},
        SpeechSynthesis::{SpeechSynthesizer, VoiceInformation},
    },
    core::HSTRING,
};

/// Longest a single utterance may play before it is abandoned.
const UTTERANCE_LIMIT: Duration = Duration::from_secs(60);

enum Message {
    Say(String),
    Stop,
    /// Playback of utterance `id` ended or failed.
    Ended(u64),
    Quit,
}

/// The installed Windows voices.
pub fn voices() -> Result<Vec<VoiceInfo>, String> {
    let _runtime = WinRtSession::new().ok_or("Windows speech is unavailable.")?;
    let all = SpeechSynthesizer::AllVoices().map_err(|_| "Windows speech is unavailable.")?;
    let mut out = Vec::new();
    for i in 0..all.Size().unwrap_or(0) {
        let Ok(voice) = all.GetAt(i) else { continue };
        out.push(VoiceInfo {
            id: voice.Id().map(|s| s.to_string()).unwrap_or_default(),
            name: voice.DisplayName().map(|s| s.to_string()).unwrap_or_default(),
            language: voice.Language().map(|s| s.to_string()).unwrap_or_default(),
        });
    }
    Ok(out)
}

/// A speaker thread. `say` queues text, `stop` silences it at once and drops
/// the queue. `on_idle` runs on the speaker thread when the queue runs out on
/// its own (not after `stop`).
pub struct Speaker {
    sender: mpsc::Sender<Message>,
    thread: Option<JoinHandle<()>>,
}

impl Speaker {
    pub fn start(voice: Option<&str>, on_idle: impl Fn() + Send + 'static) -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel();
        let (ready, started) = mpsc::channel::<Result<(), String>>();
        let events = sender.clone();
        let voice = voice.map(str::to_owned);
        let thread = std::thread::Builder::new()
            .name("clickiee-speech".into())
            .spawn(move || {
                let Some(_runtime) = WinRtSession::new() else {
                    let _ = ready.send(Err("Windows speech is unavailable.".into()));
                    return;
                };
                let synthesizer = match synthesizer(voice.as_deref()) {
                    Ok(synthesizer) => synthesizer,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                let _ = ready.send(Ok(()));
                run(&synthesizer, &receiver, &events, &on_idle);
            })
            .map_err(|_| "Windows speech is unavailable.".to_owned())?;
        match started.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self { sender, thread: Some(thread) }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                let _ = sender.send(Message::Quit);
                Err("Windows speech is unavailable.".into())
            }
        }
    }

    pub fn say(&self, text: &str) {
        if !text.trim().is_empty() {
            let _ = self.sender.send(Message::Say(text.to_owned()));
        }
    }

    pub fn stop(&self) {
        let _ = self.sender.send(Message::Stop);
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        let _ = self.sender.send(Message::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn synthesizer(voice: Option<&str>) -> Result<SpeechSynthesizer, String> {
    let synthesizer = SpeechSynthesizer::new().map_err(|_| "Windows speech is unavailable.")?;
    if let Some(id) = voice
        && let Some(info) = find_voice(id)
    {
        // A missing or broken voice falls back to the default one.
        let _ = synthesizer.SetVoice(&info);
    }
    Ok(synthesizer)
}

fn find_voice(id: &str) -> Option<VoiceInformation> {
    let all = SpeechSynthesizer::AllVoices().ok()?;
    (0..all.Size().ok()?)
        .filter_map(|i| all.GetAt(i).ok())
        .find(|voice| voice.Id().is_ok_and(|voice_id| voice_id.to_string() == id))
}

/// The speaker loop: plays queued utterances in order until `Quit`.
fn run(
    synthesizer: &SpeechSynthesizer,
    receiver: &mpsc::Receiver<Message>,
    events: &mpsc::Sender<Message>,
    on_idle: &dyn Fn(),
) {
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut playing: Option<(u64, MediaPlayer)> = None;
    let mut next_id = 0u64;
    loop {
        if playing.is_none()
            && let Some(text) = queue.pop_front()
        {
            next_id += 1;
            match play(synthesizer, &text, next_id, events) {
                Ok(player) => playing = Some((next_id, player)),
                // Skip what can't be spoken; carry on with the rest.
                Err(_) => {
                    if queue.is_empty() {
                        on_idle();
                    }
                    continue;
                }
            }
        }
        let message = if playing.is_some() {
            match receiver.recv_timeout(UTTERANCE_LIMIT) {
                Ok(message) => message,
                Err(mpsc::RecvTimeoutError::Timeout) => Message::Ended(playing.as_ref().map_or(0, |(id, _)| *id)),
                Err(mpsc::RecvTimeoutError::Disconnected) => Message::Quit,
            }
        } else {
            receiver.recv().unwrap_or(Message::Quit)
        };
        match message {
            Message::Say(text) => queue.push_back(text),
            // The caller asked for silence, so it already knows; no idle callback.
            Message::Stop => {
                queue.clear();
                if let Some((_, player)) = playing.take() {
                    halt(&player);
                }
            }
            Message::Ended(id) => {
                if playing.as_ref().is_some_and(|(current, _)| *current == id) {
                    if let Some((_, player)) = playing.take() {
                        halt(&player);
                    }
                    if queue.is_empty() {
                        on_idle();
                    }
                }
            }
            Message::Quit => {
                if let Some((_, player)) = playing.take() {
                    halt(&player);
                }
                return;
            }
        }
    }
}

/// Synthesizes `text` and starts playing it; `Ended(id)` arrives when it stops.
fn play(
    synthesizer: &SpeechSynthesizer,
    text: &str,
    id: u64,
    events: &mpsc::Sender<Message>,
) -> windows::core::Result<MediaPlayer> {
    let stream = synthesizer.SynthesizeTextToStreamAsync(&HSTRING::from(text))?.join()?;
    let source = MediaSource::CreateFromStream(&stream, &stream.ContentType()?)?;
    let player = MediaPlayer::new()?;
    player.SetAudioCategory(MediaPlayerAudioCategory::Speech)?;
    let ended = events.clone();
    player.MediaEnded(&TypedEventHandler::new(move |_, _| {
        let _ = ended.send(Message::Ended(id));
        Ok(())
    }))?;
    let failed = events.clone();
    player.MediaFailed(&TypedEventHandler::new(move |_, _| {
        let _ = failed.send(Message::Ended(id));
        Ok(())
    }))?;
    player.SetSource(&source)?;
    player.Play()?;
    Ok(player)
}

fn halt(player: &MediaPlayer) {
    let _ = player.Pause();
    let _ = player.Close();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

    #[test]
    #[ignore = "needs Windows speech and audio output"]
    fn voice_speak_live() {
        let idle = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&idle);
        let speaker = Speaker::start(None, move || flag.store(true, Ordering::SeqCst)).expect("speaker");
        speaker.say("This is the Clickiee voice test.");
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while !idle.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(idle.load(Ordering::SeqCst), "speech never finished");
    }

    #[test]
    #[ignore = "needs Windows speech and audio output"]
    fn voice_speak_live_stops_at_once() {
        let speaker = Speaker::start(None, || {}).expect("speaker");
        speaker.say("This sentence is long enough that it would still be playing when the stop arrives.");
        std::thread::sleep(Duration::from_millis(700));
        let start = std::time::Instant::now();
        speaker.stop();
        drop(speaker);
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    #[ignore = "needs Windows speech"]
    fn voice_list_live() {
        let voices = voices().expect("voices");
        assert!(!voices.is_empty());
        eprintln!("{} voices, first: {}", voices.len(), voices[0].name);
    }
}
