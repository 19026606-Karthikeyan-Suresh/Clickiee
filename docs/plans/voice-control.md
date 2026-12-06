# Voice control for Clickiee: implementation plan

> Implementer: Claude, phase by phase, on the feature branch `feature/voice-control`.
> Decisions already made with the user:
> - **Activation:** press a global shortcut to start; listening ends on a pause, the shortcut again, Stop or Esc (changed from hold-to-talk after manual testing). No wake word and no background listening.
> - **Speech-to-text:** local Whisper (whisper.cpp through `whisper-rs`), English model `base.en`.
> - **Spoken replies:** the built-in Windows speech synthesizer, fully offline, with an on/off switch in Settings.
> - **Scope:** voice is a new way to ask, not a new action. Transcripts go through the same request path as typed text.

## Context

The user wants to hold a shortcut, ask a question out loud about whatever is on screen, and get the answer shown and spoken. When the question is "how do I…", Clickiee should point at the controls.

Clickiee already does almost all of that for typed requests:
- It captures and guards the foreground app (`flows::begin`).
- It classifies the request and runs an action (`pipeline::resolve` → `flows::run_action`).
- It streams answers to the panel (`"answer-stream"`).
- It runs on-screen walkthroughs with highlights and a coach card (the Guide action).

But input is text only, and `on-screen-walkthroughs.md` ruled out the microphone and TTS for v1. There is no audio code and no audio crate.

This plan adds two pieces around the existing pipeline:
- A microphone → transcript front end.
- A speech back end that reads answers and walkthrough steps aloud.

All audio stays in Rust and all inference stays local.

---

## 1. Codebase findings and integration points

### Rules this feature must follow
From `CLAUDE.md` and `ARCHITECTURE.md`:
1. Capture, credentials and network clients stay in Rust. **Microphone audio is capture:** it never reaches a webview, is never written to disk, and is zeroed when dropped, like `platform/frame.rs::Frame`.
2. Validate the foreground window before capturing anything. The mic opens only after `Source::guard(blocklist)` passes for the session.
3. Inference is local: Whisper runs in-process, and answers still come from local Ollama. The only new network call is the one-time model download, from a pinned URL with a pinned SHA-256.
4. Voice never approves anything. Calendar writes still go through the panel review, and MCP plans still need `run_agent` with the exact approved plan id.
5. Transcripts are text from the user, not screen data. They still go through `privacy::scrub` before leaving Rust, and again in `process`.
6. Dependencies point one way. The new pure module `voice` depends only on `serde` and std. Platform audio and speech expose neutral types, with no WinRT types outside `platform/win`.

### Verified facts
- **Key release works.** `tauri-plugin-global-shortcut` 2.4.1 uses `global-hotkey` 0.8.0. On Windows that crate:
  - registers with `MOD_NOREPEAT`, so holding the key sends one `Pressed`;
  - starts a thread on `WM_HOTKEY` that polls `GetAsyncKeyState` for the main key every 50 ms and sends `Released` when it goes up (`global-hotkey/src/platform_impl/windows/mod.rs:146-172`).

  Release is reported for the **main key only**, so letting go of Alt or Shift first doesn't end the recording.
- `app/hotkeys.rs::handle` (line 150) currently returns early for anything except `ShortcutState::Pressed`.
- `ActionHost::stream` (`app/flows.rs:810`) receives the **whole text so far** and emits only the new part. A speaker can track its own spoken offset the same way.
- The tray tooltip "Clickiee is listening" (`flows.rs:1082`) means **cursor mode**, not the microphone. The mic indicator must use different words.

### Existing code reused or extended

| Area | File(s) | What happens to it |
|---|---|---|
| Entry modes | `app/entry.rs:8` `Mode` | **Extended** with `Voice`, plus `--mode=voice` and `desktopai://voice`. |
| Trigger and begin | `app/flows.rs:152` `trigger`, `:269` `begin` | **Reused.** `Mode::Voice` snapshots and guards the foreground like `Palette`, warms the text model, and sets `Session.voice = true`. |
| Hotkeys | `app/hotkeys.rs` `register`, `handle` | **Extended** with a third configurable key, `voice_hotkey`. It must differ from selection and snip and can't use the reserved cursor keys. `handle` forwards `Pressed` and `Released` for the voice key only. |
| Request path | `app/commands/session.rs:44` `process` | **Unchanged.** The panel submits the transcript through it, so scrubbing, the 8 KB limit, stale-job checks and the `PANEL`-only `allow()` all apply. |
| Answer stream | `app/flows.rs:810` `ActionHost::stream` | **Hooked:** when `Session.voice` and `speak_answers` are on, completed sentences are queued to the speaker. |
| Walkthrough coach | `app/walkthrough.rs:451` `Actor::coach` | **Hooked:** a voice session speaks each new step instruction once, per step and revision. |
| Status badge | `app/status.rs:38` `Stage` | **Extended** with `Listening` and `Transcribing`. The badge is click-through, never takes focus and is excluded from capture. |
| Cancellation | `flows::cancel`, `Host::consume_escape` | **Hooked:** Esc or cancel stops the mic and any speech at once. |
| WinRT setup | `platform/win/mod.rs:20` `WinRtSession` | **Reused** for TTS. |
| Wipe on drop | `platform/frame.rs:44` `impl Drop for Frame` | **Pattern copied** for the audio buffer. |
| Settings | `services/settings.rs:94` `Settings`, `:132` `Default`, `:162` `sanitized`, `:296` old-file test | **Extended** with voice fields, defaults, sanitizing and an old-file test. |
| Hash check | `sha2` (already a dependency) | **Reused** to verify the model file. |

---

## 2. Architecture and data contracts

### 2.1 Module layout (new)
```
src-tauri/src/voice/mod.rs          constants, VoiceState, VoicePayload (serde)
src-tauri/src/voice/machine.rs      pure reducer VoiceMachine: events in, effects out
src-tauri/src/voice/speech_text.rs  pure: markdown → speakable text, sentence splitter
src-tauri/src/app/voice.rs          thin actor: owns mic, Whisper and speaker handles; runs effects
src-tauri/src/platform/win/audio.rs cpal (WASAPI) default input → mono 16 kHz f32, wiped on drop
src-tauri/src/platform/win/speech.rs WinRT SpeechSynthesizer + MediaPlayer queue with stop()
src-tauri/src/services/stt.rs       whisper-rs wrapper: lazy model load, transcribe on a blocking thread
src-tauri/src/services/voice_model.rs model download, SHA-256 check, temp file + rename
```

### 2.2 Constants (`voice/mod.rs`)
| Name | Value | Why |
|---|---|---|
| `MIN_HOLD` | 300 ms | Shorter presses are taps: drop the audio, show nothing. |
| `MAX_HOLD` | 30 s | Hard cap; recording stops and is transcribed. |
| `SAMPLE_RATE` | 16 000 Hz | What Whisper expects. |
| `MAX_TRANSCRIPT` | 2 000 chars | Well under `process`'s 8 KB limit. |
| `MAX_SPOKEN` | 1 200 chars per answer | Long answers are cut at a sentence boundary, ending "The rest is on screen." |

### 2.3 State machine (`voice/machine.rs`)
States: `Idle`, `Listening { session, started }`, `Transcribing { session, rev }`, `Speaking { session }`.

| From | Event | To | Effects |
|---|---|---|---|
| Idle | `Pressed { session }` (guard passed) | Listening | `StartMic`, `Stage(Listening)`, `Emit(listening)` |
| Speaking | `Pressed` | Listening | `StopSpeech`, then as above |
| Listening | `Live` (first audio arrived) | unchanged | `Notice("Speak now…")` |
| Listening | `Endpoint(SpeechEnded)`, or `Stop` after ≥ `MIN_LISTEN` | Transcribing(rev+1) | `StopMic`, `Transcribe(rev)`, `Stage(Transcribing)`, `Emit(transcribing)` |
| Listening | `Stop` within `MIN_LISTEN` (double press) | Idle | `DiscardMic`, `Stage(Idle)`, `Emit(idle)` |
| Listening | `Endpoint(NoSpeech)` | Idle | `DiscardMic`, `Stage(Idle)`, `Emit(idle)`, `Notice("Didn't catch that…")` |
| Listening | `Cap` | Transcribing(rev+1) | as for `SpeechEnded` |
| Listening / Transcribing / Speaking | `Escape` or `SessionEnded` | Idle | `DiscardMic` / `StopSpeech`, `Stage(Idle)` |
| Transcribing(rev) | `Transcribed { rev, text }` (non-empty) | Idle | `Emit(heard { text })` |
| Transcribing(rev) | `Transcribed { rev, "" }` | Idle | `Notice("Didn't catch that. Press the voice key and try again.")` |
| Transcribing(rev) | `Transcribed { rev' ≠ rev }` | unchanged | none (stale) |
| any | `Failed(message)` | Idle | `Notice(message)`, `Stage(Idle)` |
| Idle | `Speak { session, text }` | Speaking | `Speak(text)` |
| Speaking | `Spoken` (queue empty) | Idle | none |

Every row gets a table-driven test.

### 2.4 IPC contracts
- **Event `voice` → panel:** `{ session: u64, state: "listening" | "transcribing" | "heard" | "idle", text?: string }`. `text` is present only for `heard`, and is already scrubbed and capped.
- **Panel behaviour:** on `heard`, the CommandBar shows "Heard: …", fills the input and calls the existing `commands.process(session, text, null, requestId, null)`.
- **New commands** (allow `SETTINGS` only):
  - `voice_model_status() -> { installed, size, path }`
  - `download_voice_model() -> ()`, with progress through the `voice-model` event `{ received, total }`
  - `voices() -> Vec<{ id, name, language }>`
- **No command takes audio.** No webview can start the mic; only the global hotkey can.

### 2.5 Settings (`services/settings.rs`)
| Field | Default | Notes |
|---|---|---|
| `voice_enabled` | `false` | The hotkey is registered only when this is on and the model is installed. |
| `voice_hotkey` | `"Alt+Shift+V"` | Validated with the other hotkeys. |
| `voice_model` | `"base.en"` | Only known names with pinned hashes are accepted. |
| `speak_answers` | `true` | Applies only to voice-started sessions. |
| `voice_name` | `None` | A Windows voice id; falls back to the default voice when missing. |

---

## 3. Pipeline, platform and guardrails

### 3.1 End-to-end flow
1. **Key down:** `hotkeys::handle` → `trigger(app, Mode::Voice)`.
2. `begin` snapshots `Native::foreground()` and runs `guard(blocklist)`. If the guard fails, Clickiee shows the normal BLOCKED notice and the mic never opens.
3. The panel opens in **Listening** state, the badge shows Listening, and the voice actor gets `Pressed { session }` → `StartMic`.
4. **Key up** (or `MAX_HOLD`, or Esc) → `StopMic` → Whisper on `spawn_blocking` (badge: Transcribing) → `privacy::scrub` → `voice` event `heard`.
5. The panel submits the transcript through `process`. The model classifies it as answer, guide, calendar, agent and so on, exactly as for typed text.
6. **Speaking:**
   - `ActionHost::stream` queues completed sentences (after `speech_text` strips markdown, code blocks and URLs).
   - Walkthrough coach steps are spoken as they appear.
   - Calendar and agent outcomes speak one short line: "Here's the event. Review it before saving."
7. **Stopping speech:** Esc, a new voice press, dismissing the panel or `flows::cancel` all stop it.

### 3.2 Platform additions
- **Audio** (`cpal`): open the default input device in shared mode, downmix to mono, then linearly resample to 16 kHz. The buffer is capped at `MAX_HOLD`.
  - Errors: no device, or access denied, give "Clickiee can't use the microphone. Check Windows Settings › Privacy & security › Microphone."
- **Speech** (`windows` features `Media_SpeechSynthesis`, `Media_Playback`, `Media_Core`):
  - `SpeechSynthesizer::SynthesizeTextToStreamAsync` → `MediaSource::CreateFromStream` → `MediaPlayer`.
  - One utterance at a time, from a queue, on a dedicated STA/MTA thread with `WinRtSession`.
  - `stop()` clears the queue and pauses the player.
- **Whisper** (`whisper-rs`): the context loads lazily on first use and is kept while voice is enabled. Settings: greedy sampling, `language = "en"`, `no_timestamps`, `single_segment = false`, threads = min(physical cores, 8).

### 3.3 Permissions and fallback UX (Windows)
| Capability | Need | Detection | Fallback UX |
|---|---|---|---|
| Microphone | Windows mic privacy switch for desktop apps | `cpal` build/play error | Notice with the Settings path above; voice stays enabled. |
| Whisper model | `ggml-<name>.bin` in `app_data_dir/models/` | `voice_model_status` | The Settings Voice section offers Download; the hotkey stays unregistered until it's installed. |
| Hash mismatch | n/a | SHA-256 after download | The file is deleted, with "The voice model failed its integrity check." |
| Windows voices | at least one installed voice | `SpeechSynthesizer::AllVoices` empty | Spoken replies off, with a Settings hint. |
| Private window | n/a | `guard` → BLOCKED | Nothing recorded. |

### 3.4 Guardrails
- The mic is open only between key down and key up, capped at `MAX_HOLD`. While it's open, the badge shows Listening and the tray tooltip reads "Clickiee is recording your voice".
- At most one recording and one transcription at a time; stale transcripts are dropped by `rev`.
- Raw audio is zeroed on drop, never logged and never written to disk. Debug builds log durations only.
- Spoken text comes only from already-scrubbed answer text or coach text, never from raw screen text.

---

## 4. Phased implementation plan

Rules for every phase:
- Keep the tree compiling.
- Run `npm run build` and `cargo test --locked --manifest-path src-tauri/Cargo.toml` at the end of each phase.
- Commit once per phase.

### Phase 1: Save the plan
- Write this document and create `feature/voice-control`.
- Update the "text only" decision and the Microphone permission row in `on-screen-walkthroughs.md`.

### Phase 2: Pure core
- Add `voice/mod.rs`, `voice/machine.rs` (§2.3 with a test per row) and `voice/speech_text.rs` (strip markdown, split sentences, cap length).
- Add the settings fields (§2.5), sanitizing, hotkey-clash validation and an old-file test.

### Phase 3: Platform audio and speech
- Add `cpal` and the `windows` speech and playback features.
- Add a `Microphone` trait in `platform/mod.rs`, `platform/win/audio.rs` and `platform/win/speech.rs`.
- Tests: resampler and downmix unit tests; ignored live tests `voice_mic_live` and `voice_speak_live`.

### Phase 4: Whisper
- Add `whisper-rs`, `services/stt.rs` and `services/voice_model.rs` (pinned URL and SHA-256 recorded in code).
- Add CMake + LLVM to the dev setup notes and to `.github/workflows/release.yml`.
- Add an ignored live test `voice_transcribe_live` with the fixture `src-tauri/tests/fixtures/hello.wav`.

### Phase 5: Wiring
- `Mode::Voice`, voice hotkey register/handle (`Released`), the `app/voice.rs` actor, `AppState.voice`, `Session.voice`.
- Status stages, the `voice` event, and speaking from `ActionHost::stream` and `Actor::coach`.
- Cancel and Esc hooks.

### Phase 6: UI and docs
- `src/ipc/events.ts`: the `voice` event.
- `CommandBar.tsx`: Listening, Transcribing and Heard states, plus auto-submit.
- `SettingsView.tsx`: a Voice section (enable switch, hotkey, model download with progress, speak answers, voice picker, "Runs on this computer").
- `ARCHITECTURE.md` (module map, privacy rules) and the `README.md` hotkey table.

---

## 5. Open assumptions and verification checklist

### Assumptions to confirm at runtime
1. Opening the panel on key-down doesn't interfere with release detection. `global-hotkey` polls `GetAsyncKeyState`, so focus shouldn't matter. If it does, show only the badge while listening and open the panel on release.
2. `whisper-rs` builds with the toolchain used by `release.yml` (MSVC + CMake + LLVM/clang for bindgen).
3. `base.en` transcribes a 5-second question in under 1.5 s on the target machine's CPU. If not, offer `tiny.en` in Settings.
4. A WinRT `MediaPlayer` can play from a background thread without a window.

### Manual verification matrix
| # | Scenario | Expect | Phase |
|---|---|---|---|
| 1 | Press Alt+Shift+V in Notepad, wait for "Speak now", ask "what does this say?" and pause | Badge Listening → Transcribing after about a second of quiet; panel shows "Heard: …"; answer streams and is spoken | P5–6 |
| 2 | "How do I change the font?" in Notepad | Guide walkthrough starts; each coach step is spoken; highlights shown | P5–6 |
| 3 | Press the key twice quickly (< 300 ms) | Nothing happens | P5 |
| 4 | Keep talking > 30 s | Auto-stop and transcribe | P5 |
| 4a | Press the key and say nothing | "Didn't catch that" after 8 s; mic closes | P5 |
| 4b | Press the key again, or Stop in the panel, mid-sentence | Stops and transcribes what was said | P5 |
| 5 | Esc while listening, transcribing or speaking | Stops at once; badge clears | P5 |
| 6 | Voice key over a blocklisted window or private browser tab | BLOCKED notice; mic never opens | P5 |
| 7 | Mic access off in Windows privacy | Clear notice | P3, P5 |
| 8 | Model missing or corrupted | Settings offers download; hash mismatch rejected | P4, P6 |
| 9 | "Add a meeting tomorrow at 3" | Calendar review still needs a click to save | P5 |
| 10 | Speak answers off | Text only, no audio | P6 |
| 11 | Snipping Tool during Listening | Badge not in the capture | P5 |

### What changed while building it
- **No deep link or flag for voice.** Only the hotkey may open the microphone, so `Mode::Voice` is reachable only from it.
- **Press to start, stop on a pause.** Holding the keys while talking was awkward. The key now starts listening; `voice::endpoint` ends it after 1.2 s of quiet following at least 0.4 s of speech (the room's level is learned as it records), or gives up after 8 s with no speech. The key again, the panel's Stop button or Esc also end it.
- **"Speak now" waits for audio.** WASAPI delivers its first samples a few hundred milliseconds after the stream starts, which cut off people's first word. The notice appears only once audio is arriving.
- **Follow-ups from the panel.** Pressing the key while Clickiee's panel has focus brings the app behind it (the previous session's window) back to the front and guards it, instead of failing with no source app.
- **No tray tooltip.** "Clickiee is listening" already means cursor mode; the Listening badge is the microphone indicator.
- **No local-file model import.** Nothing in the UI could pick a file; the download is the only way in.
- **The mic opens after the guard.** The guard takes about 10 ms; the microphone's own start-up is what's slow, hence "Speak now".
- **Digital silence is "nothing heard".** A muted microphone delivers all-zero audio, so the transcriber checks the level first and skips Whisper.
- **Our own abort callback.** whisper-rs 0.16's `set_abort_callback_safe` reads its boxed closure as the wrong type, so it returned garbage and whisper.cpp aborted encoding (`GenericError(-6)`) on most recordings. `stt.rs` sets a plain `extern "C"` callback that reads the cancel flag instead.
- **Silence fillers are "nothing heard".** Whisper turns a quiet room into "you" or "Thank you."; a transcript made only of those is dropped rather than sent as a question.
- **The bundled whisper-rs bindings are Linux-only.** Building needs libclang to generate them (the Visual Studio C++ Clang tools work), plus CMake.
- **Esc inside the focused panel closes it.** The first-Esc-stops-speech rule applies when another app has focus.

**Command checks for each phase:**

```powershell
npm run build
```
```powershell
cargo test --locked --manifest-path src-tauri/Cargo.toml
```
```powershell
cargo test --locked --manifest-path src-tauri/Cargo.toml -- --ignored voice_
```
