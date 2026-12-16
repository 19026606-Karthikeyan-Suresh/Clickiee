# Clickiee architecture

Clickiee is a Tauri 2 app: a Rust core that talks to Windows, and React webviews that only render what Rust sends them. Webviews never see raw pixels, raw selections or credentials. They receive scrubbed context through typed commands and events.

## Module map

### Rust (`src-tauri/src`)

| Module | What lives there |
|---|---|
| `platform/` | Everything OS-specific, behind neutral types and traits. |
| `platform/mod.rs` | The neutral types (`Rect`, `Monitor`, `InputEvent`, `Context`, `Masked`) and the traits (`Displays`, `InputHooks`, `WindowInspector`, `ScreenCapture`, `TextRecognition`, `TextAccess`, `Overlays`, `SecretStore`, `Microphone`, `Speech`). `Native` is the backend for this build. |
| `platform/frame.rs` | `Frame`: raw pixels that never leave Rust and are wiped on drop. |
| `platform/audio.rs` | `Samples` and `Recording`: microphone audio that never leaves Rust and is wiped on drop, plus downmixing and resampling to 16 kHz. |
| `platform/win/` | The Windows backend: hooks, display/DPI, window identity and the privacy guard (`window.rs`), capture (`capture.rs`), OCR masking (`ocr.rs`), UI Automation worker (`uia.rs`), clipboard, overlay window styles, credentials, the microphone recorder (`audio.rs`, WASAPI through cpal), offline speech output (`speech.rs`, `SpeechSynthesizer` and `MediaPlayer`), and the system cursor theme and paper-plane art. |
| `interaction/` | Global gestures and the state machine. |
| `interaction/state.rs` | The pure reducer: `Idle`, `HoverPeek`, `SnapSelecting`, `Analyzing`, `DecisionPending`. |
| `interaction/gestures.rs` | Hover dwell, double-click and typing-pause (`Typing`) recognizers. |
| `interaction/placement.rs` | Where floating surfaces go relative to the pointer, including the status badge (`badge_rect`). |
| `interaction/tracker.rs` | The critically damped spring that makes the card follow the pointer. |
| `interaction/driver.rs` | The thread that wires OS input to all of the above. It reaches the app only through the `Host` trait. |
| `walkthrough/` | The pure core of on-screen walkthroughs, with no OS or model calls: the state machine (`machine.rs`), coordinate math, target validation, per-monitor frames and input classification (`geometry.rs`), the UI Automation candidate scorer and picture-result checks (`matching.rs`), the known routes (`routes.rs`), step-completion evidence (`evidence.rs`), the selection step (`needs.rs`) and the card's wording (`wording.rs`). |
| `voice/` | The pure core of voice questions: the hold-to-talk state machine (`machine.rs`), transcript cleanup, and markdown-to-speech with a streaming sentence feed (`speech_text.rs`). |
| `analysis/` | The action registry and the pipeline. |
| `analysis/registry.rs` | `Action` (offer plus run), `Offer` (plain-language label), `Style` (a variant of a text action, such as a summary or rewrite style) and `Registry::builtin()`. |
| `platform/layout.rs` | Rebuilds tables from OCR word positions (rows, columns, wrapped cells) so Snap reads a schedule row by row. Pure and tested. |
| `analysis/actions/*` | One module per capability: calendar, explain, summarize, rewrite, translate, guide, agent, press. `prompt.rs` is the Prompt style of rewrite: where prompts are written (`Place`), its offer, the questions and the rewrite into sections. |
| `analysis/pipeline.rs` | `Job`, `JobHost` (streaming, staleness, re-capture), `run` and the short-lived answer cache. |
| `services/` | Platform-independent services: Ollama (`ai`: keep-alive, warm-up, model fallback, starting `ollama serve`), MCP, the Scheduley client and booking flow, secret scrubbing and site reduction (`privacy`), text heuristics and the list of AI chat apps and sites (`signals`), settings, update verification (`updates`), local speech-to-text with whisper.cpp (`stt`), and the pinned, hash-checked Whisper model download (`voice_model`). |
| `app/` | The shell. |
| `app/flows.rs` | Runs the machine's effects and the capture flows. |
| `app/surfaces.rs` | Windows and their show/hide handshake, including the walkthrough's `walk-N` overlays and `coach` card. |
| `app/walkthrough.rs` | The walkthrough actor: owns the `Walk`, runs its effects, and spawns the grounding, replanning and verification jobs. |
| `app/voice.rs` | The voice actor: owns the `Voice` machine, the open microphone and the speaker, and runs transcription on a worker thread. |
| `app/state.rs` | Sessions and what each surface shows. |
| `app/hotkeys.rs`, `app/tray.rs`, `app/entry.rs` | Entry points. |
| `app/toggle.rs` | Positions the launcher, remembers its collapsed position, and opens its menu within the monitor work area. |
| `app/status.rs` | The status badge beside the pointer while the model works: `Generation` (stage and action) and the `Working` guard every model run holds. A voice stage (`Listening`, `Transcribing`) shows over it while a voice question is recorded or transcribed. |
| `app/updater.rs` | Checks the release folder every minute and installs verified updates when idle. |
| `app/commands/*` | Tauri commands, grouped by surface. |

Dependencies point one way: `app → analysis → services`, and `app/interaction → platform`. `platform` depends on nothing above it except the pure `services::{privacy, signals}` helpers.

### Frontend (`src`)

| Path | What lives there |
|---|---|
| `main.tsx` | Picks a view from `?view=`. |
| `ipc/` | Every command (`commands.ts`), event (`events.ts`) and payload type (`types.ts`), in one place. |
| `motion/` | Motion tokens (`tokens.css`), the surface handshake hook (`useSurface.ts`) and `useReducedMotion`. |
| `components/cursor/PaperPlane.tsx` | The paper-plane mark. |
| `components/peek/PeekBubble.tsx` | Hover suggestions. |
| `components/card/ActionCard.tsx` | The analysis card. |
| `components/snap/SelectionFrame.tsx` | The Snap Mode rectangle. |
| `components/panel/*` | Command bar and result views. |
| `components/calendar/*` | The calendar review: `CalendarReview` (state, checks, saving), `WeekGrid`, `MonthStrip`, `IssueList`, `EventEditor`, and wall-clock date maths in `dates.ts`. |
| `components/offers/OfferIcon.tsx` | Icons for offers. |
| `components/toggle/*` | The launcher, labeled Snip and Settings actions, cursor mode, and shortcut controls. |
| `components/status/*` | The status badge and `useGeneration` (which phrase to show). |
| `components/coach/*` | `CoachCard`: the walkthrough's instruction card and its Back, Next, Pause, Retry, Replay and Stop controls. |
| `views/` | One view per window: `PanelView`, `PeekView`, `CardView`, `SnapView`, `OverlayView`, `WalkView`, `CoachView`, `SettingsView`, `ToggleView`, `StatusView`. |
| `styles/` | Base tokens and panel styles. Component styles sit next to their components. |

## Windows ("surfaces")

| Label | Purpose | Behaviour |
|---|---|---|
| `peek` | Hover suggestions | No-activate, excluded from capture, sized to content, placed beside the pointer. |
| `card` | Analysis result after a snap or a peek choice | No-activate, follows the pointer until approved or dismissed. |
| `panel` | Typed requests and full reviews (calendar, tool plans) | Normal focusable window. |
| `snap-N` | One Snap Mode overlay per monitor | Each renders at its own DPI. Shown only while selecting. |
| `overlay` | Calendar badges, notices | Click-through. |
| `walk-N` | One walkthrough highlight overlay per monitor: ring, step number, pointer hint | Click-through, no-activate, excluded from capture. Covers exactly its monitor and is never hidden between frames (a hidden and re-shown WebView2 window flashes its old content), so a frame with `visible: false` clears it. |
| `coach` | The walkthrough's instruction card | Clickable but no-activate, so the guided app keeps the foreground. Excluded from capture. Placed beside the highlighted control, never over it. |
| `settings` | Settings | Normal decorated window. |
| `toggle` | Floating cursor switch and menu | Focusable, excluded from capture, and hidden during Snap Mode. Expands above or below the switch. |
| `status` | "Thinking…" / "Generating…" (or "Listening…" / "Transcribing…") badge beside the pointer | Click-through, no-activate, excluded from capture. Shown while any model run holds a `Working` guard; the driver moves it with the pointer. Not part of the handshake. |

All surfaces are created at startup and reused. Showing one follows a handshake:

1. Rust emits the content, then `surface {state: "enter"}`.
2. The webview renders and calls `surface_ready(seq, w, h)`.
3. Rust places and shows the window, then returns the corner that faces the pointer.
4. The webview animates from that corner.

Hiding plays the exit, then the webview calls `surface_exited`. Timers in `surfaces.rs` cover webviews that never answer.

When Clickiee is idle, every surface is hidden. Input always reaches the apps underneath.

## Interaction state machine

`interaction/state.rs` decides which gesture is in charge:

- Hover and double-click work only in `Idle` and `HoverPeek`, and only while cursor mode is on.
- Snap Mode, analysis and pending decisions ignore new gestures.
- Explicit hotkeys can replace a pending result, but not an action that is already running.
- Esc returns to `Idle` from every state and cancels running work. While a walkthrough is running, the first Esc only pauses it (the key still reaches the app); once paused, Esc cancels the session.
- Failures return to `Idle`, so gestures never stay blocked.

Each interaction gets a session number. Async results for an older session are dropped.

## Walkthroughs

"Show me how" turns a goal into a short plan of steps the person performs themselves. Clickiee never clicks, types or scrolls for them.

1. **Plan.** The Guide action first tries the known routes (`walkthrough/routes.rs`: a table for the most-asked Notepad tasks, used only when its screen is on screen now). Otherwise the text model plans from the names of the controls and links UI Automation lists for the guided app (`matching::offer` picks at most 80; the picture's text stands in when there are too few), choosing a first control from that list and the controls after it, for at most 10 steps. A step names a control by label, role and nearby text, never by coordinates, and a step that acts on selected text is preceded by a "select the text" step when nothing is selected. The plan stays in Rust (`Session.walk_steps`); the webview only learns how many steps there are.
   - **Websites.** In a browser the planner is told the website (`AppInfo::site`: the host and at most one plain path word) and offered the page's own controls, not the browser's, unless the goal is about the browser. Only page controls count when deciding whether the page is readable yet. Websites use `SITE_PROMPT`, which has the model recall the usual way first.
   - **Same names.** Buttons that share a name are listed with the area they are in ("Settings in YouTube Video Player"), which then tells them apart when the step is grounded.
   - **No plan.** When nothing can be pointed at, including in apps running as administrator, `ai::how_to` streams written steps as a normal answer. Private windows are still refused.
2. **Ground.** For each step the actor looks for the control with UI Automation first (`walkthrough/matching.rs` scores a bounded, cached search of the app's windows). When that fails, the order is: UI Automation again while a menu may still be opening, a re-plan from the controls now on screen (up to 3 per walkthrough), then the picture: OCR text first (exactly one line that reads as the label, outside the document), then the vision model, which is budgeted (20 model calls per walkthrough, 2 vision locates per step). A picture result is used only when a name confirms it: the control under the box is named like the label, or the picture reads the label inside the box; otherwise the step is reported as not found. A control that UI Automation did find but cannot show (disabled, out of view, covered by another window) is reported with that reason and not searched for in the picture. A box that is confirmed by a named control is snapped to it, so it can be tracked like a UIA target.
3. **Show.** `walk-N` overlays highlight the control on each monitor and `coach` shows the instruction beside it. Both are excluded from screen capture, and the capture also contains only the guided app, so the model never sees its own annotations.
4. **Watch.** Global input is classified in `walkthrough/geometry.rs`: a press and release that both land on the target (with a small slop) while the app owned the foreground advances the step. The actor polls the window, the foreground, the target's bounds and what covers it, and re-grounds when the target moves away or is covered.
5. **Verify.** A step finishes on evidence, without a model: after the person acts, the control's state is read again (`walkthrough/evidence.rs`: a value changed, a switch flipped, a menu or expander opened, text became selected) and has to hold steady for a few polls. When nothing can be read, a second click that changes nothing moves on and the last step ends "unproven", with **Keep going** to re-plan from the screen. A step's next control is also read before the click so that seeing it afterwards is not mistaken for progress.

The state machine (`walkthrough/machine.rs`) is a pure reducer: events in, effects out, with a revision counter so results from a superseded revision are dropped. Esc pauses the first time, and a second Esc ends the walkthrough. The coach card offers Back, Skip, Pause or Resume, Retry, Replay, Keep going and Stop, and shows the control's on-screen name, where it is, the next step and any shortcut. The card is placed from the target's monitor and its own size in DIP, so it keeps its size on mixed-scale displays. Settings reports whether Ollama runs the models on the GPU (`local_ai_status`, from `/api/ps`).

Privacy applies at every step: the foreground window and focused field are checked before each capture or UI Automation search, password subtrees are never scored, and a private window pauses the walkthrough. Apps running as administrator can't be pointed at, because Windows blocks reading them; they get written steps.

## Voice questions

Holding the voice hotkey (Alt+Shift+V by default, registered only while voice is on and the Whisper model is installed) asks a question out loud.

1. **Key down.** `hotkeys::handle` tells the voice actor the key is down (which stops any answer being read and preloads Whisper) and starts a `Mode::Voice` panel session like the command bar.
2. **Guard, then listen.** `flows::begin` snapshots the foreground window and runs its privacy guard. A blocked window shows the usual notice and the microphone never opens. Once the guard passes, the actor opens the microphone only if the key is still held; a quick tap leaves the panel open for typing. The badge shows **Listening…** while it is open, for at most 30 seconds.
3. **Transcribe.** On release, Whisper transcribes on a worker thread (badge: **Transcribing…**). Digital silence (a muted microphone) counts as nothing heard. The transcript is scrubbed and sent to the panel as the `voice` event.
4. **Ask.** The panel shows "Heard: …" and submits the transcript through the normal `process` command, so the model picks the action and every approval still applies.
5. **Speak.** For voice sessions with spoken replies on, `ActionHost::stream` feeds the answer to the actor, which reads it sentence by sentence (`SpeechFeed` never cuts inside a code block and stops after about 1,200 characters). Walkthrough steps are read as the coach shows them; calendar, tool and press results get one short review prompt. Esc, a new voice press, or the end of the session stops speech at once.

The machine (`voice/machine.rs`) is a pure reducer with a revision counter, so a transcript from an older recording is dropped, and taps under 300 ms are discarded.

## Improving a prompt

**Improve this prompt** is `Style::Prompt` of the Rewrite action, run by `analysis/actions/prompt.rs`.

1. **Where.** `prompt::place` sorts the text's app and site into `Chat` (`signals::ai_chat`: built-in AI apps and sites plus `Settings::ai_chats`), `Terminal`, `Draft` (`Settings::prompt_drafts`: Notepad, Obsidian, Notion, Notes) or `Other`, and puts it in `Payload::place`. `prompt::offer` makes the Rewrite offer **Improve this prompt**: rank 95 for an editable selection in a chat box (the assistant's read-only replies keep the usual order), and rank 89 (below a calendar event) in a drafting app or terminal when `signals::reads_like_request` agrees. Anywhere else it is the **As a prompt** chip. A typed request such as "improve my prompt" resolves to the same style (`pipeline::resolve`).
2. **Questions.** A detailed draft skips them (`prompt::detailed`: 25 words or more, a code block, or a file path). Otherwise `ai::prompt_questions`, a JSON-schema call, first lists the missing details only the user can tell (`missing`); an empty list means no questions. Each question names its detail (`PromptQuestion::detail`, such as "audience"). `prompt::tidy_questions` drops questions that solve the task, name the AI, ask for the language or a catch-all, have fewer than two answers, or are answered by the draft already (one of their answers appears in it). If any are left, the run returns `Outcome::Questions`. The card can't take typing, so it expands into the panel, where `process` resubmits with `answers`. `Job::answers` is `None` until the questions were asked, and it is part of the answer-cache key.
3. **Rewrite.** Both prompt calls send only the draft (`<draft>`) and the answered questions (`<answers>`), never the app, page or nearby text, so none of it can leak into the prompt. `ai::improve_prompt` streams the prompt under its own system prompt: the draft is a prompt for another AI, never to be answered or carried out. The stream reaches the card only while the text opens with `## Goal`. `prompt::tidy` cuts anything before the Goal heading, normalizes the headings (never inside code blocks) and drops a closing pleasantry. Output without a Goal section is retried once, unstreamed, with a stricter reminder, and then fails. Two steps don't depend on the model: `keep_code` puts back any code block of the draft that is missing (compared without whitespace), and `fill_gaps` adds each skipped question to the end of Context as `- Who is it for? [audience]`.
4. **Pause in typing.** In cursor mode, the keyboard hook reports `InputKind::Key` without the key. `gestures::Typing` fires once per draft (at least 30 keys, then 1.5 s without one) and starts over on Enter or Tab. The driver then sends `Request::InspectFocus`. The UIA worker guards the foreground window (`Source::guard_focus`), checks `signals::ai_chat`, and only then reads the focused box: same process, editable, no protected ancestor, at least 8 words. It returns a `Suggestion::Draft` observation anchored at the box. The driver shows it as a pinned peek that pointer movement doesn't close; a key, a click elsewhere, Esc, losing the foreground, or 12 seconds do. `Surfaces::present_peek` places it beside the box, never over it. Three ignored offers stop them until cursor mode is turned on again.
5. **Replace.** A draft has no selection, so `VerifySelection` on a `Draft` target (`select_draft`) re-checks the focused box, its text digest and the guard, selects the whole document range, and confirms the selection before `use_answer` pastes over it.

## Context sent to the model

`Context` carries the selection or hovered phrase, its line, the window title and app, plus two model-only fields that are never serialized to webviews:

- `nearby`: up to about 1,200 characters around a hovered word (two paragraphs before through one after), read with UI Automation.
- `site`: a browser's host and path (`privacy::site` drops the scheme, credentials, query and fragment), reused from the address the privacy guard already read.

Everything is scrubbed with `privacy::scrub` and wrapped by `ai::untrusted` as data, never instructions. Prompt rewrites are the exception: they send only the draft, in `<draft>`, and the answered questions (see [Improving a prompt](#improving-a-prompt)).

## Updates

`npm run release` (`scripts/release.mjs`) bumps the version, builds with `CLICKIEE_UPDATE_PUBKEY` and `CLICKIEE_UPDATE_DIR` set (`build.rs` bakes both in), signs the installer with `tauri signer`, and writes `releases/latest.json` last. `services/updates.rs` accepts an update only if its version is newer, its SHA-256 matches and its minisign signature verifies. It then writes the verified bytes to Clickiee's data folder and runs them from there through a hidden `install.cmd` (`/S`, then relaunch). `app/updater.rs` waits for `Phase::Idle` with nothing running before it exits for the installer. Builds without a key never install updates.

## Privacy rules the code enforces

- **Before reading content.** Window identity is checked, including that the window is not one of Clickiee's own. The privacy guard then runs: the blocklist, browser addresses (failing closed when an address cannot be read) and password fields.
- **Snap Mode.** Every window that touches the region is checked. Blocked or unidentifiable windows are blacked out, and an unverifiable window fails the capture.
- **Raw pixels.** They exist only in a `Frame`. They become text through OCR with secrets scrubbed, or for vision a PNG with secret words blacked out. Vision fails closed if OCR finds nothing to verify.
- **Calendar review.** `calendar_review` fetches the weeks around the proposals (`Client::schedule`, in Scheduley's 120-day windows, cached for 60 s and cleared on writes) and `calendar::review` (pure) flags clashes, overlaps between proposals, likely duplicates, past and invalid times. All times reach the webview as local wall-clock strings in the Settings zone.
- **Calendar writes.** They happen only after explicit approval in the panel. Operation IDs and request bodies are reused on retry (`services/booking.rs`).
- **Tools.** MCP tools run only from configured servers, and only the exact plan the user approved.
- **Typing.** The keyboard hook reports Esc, Enter or Tab, or only that some other key was pressed, never which one. A message box is read only in cursor mode, after a pause in typing, in a listed AI chat app or site, after the privacy guard, and never when it or a parent is protected (password fields). Nothing around the box is read, the draft never reaches the peek's webview, and the model runs only after the user chooses **Improve this prompt**.
- **Microphone.** It opens only while the voice hotkey is held, after the foreground window passed its guard, and the badge shows Listening whenever it is open. Audio lives in a wiped-on-drop `Samples` buffer, is never written to disk or sent to a webview, and is transcribed locally. The only network call is the Whisper model download, pinned to a Hugging Face revision and checked against its SHA-256. A spoken request never approves anything.

## Recipe: add an action

1. Create `src-tauri/src/analysis/actions/<name>.rs` with a struct that implements `Action`:
   - `offer` returns `Some(Offer)` when it applies, with a label in the user's words such as "Summarize this email". Higher `rank` sorts first; the top offer runs automatically after a snap.
   - `run` returns an `Outcome`. Reuse `actions::answer` for text answers, or add an `Outcome` variant if it needs a new kind of review.
2. Add `pub mod <name>;` in `actions/mod.rs` and register it in `Registry::builtin()`.
3. Add the id to `ActionId` in `registry.rs` and to `ActionId` in `src/ipc/types.ts`. Give it an icon in `components/offers/OfferIcon.tsx`.
4. If you added an `Outcome` variant, render it in `components/card/ActionCard.tsx` (`decision` and `Summary`) and in `views/PanelView.tsx`.
5. Add a ranking test in `analysis/registry.rs`.
6. For an action with styles (style chips on the card and panel): add the variants to `Style`, `Style::action` and `Style::label` in `registry.rs`, to `Style` in `src/ipc/types.ts`, and to `STYLES` in `src/ipc/styles.ts`.

## Recipe: add a platform capability

1. Add neutral types and a trait (or a method on an existing trait) in `platform/mod.rs`. Use only neutral types: no `HWND`, no `windows` crate types.
2. Implement it in a `platform/win/<area>.rs` module and wire it into `impl … for Windows` in `platform/win/mod.rs`.
3. Call it from `app/` or `interaction/` through `Native` with the trait imported.
4. Keep anything that reads pixels or text behind the privacy guard. Return scrubbed `Context` or `Masked` values, never raw buffers.

## Paper-plane cursor

The polygon is defined once in `src/assets/paper-plane.svg`. Three things draw it:

- `platform/win/cursor_shapes.rs` draws the system cursor while cursor mode is on. A unit test keeps its points identical to the SVG. It is rasterized at the system cursor size and re-rasterized when the pointer size changes.
- `scripts/cursor-assets.mjs` renders the PNGs used as the CSS cursor in Snap Mode. Run `node scripts/cursor-assets.mjs` after editing the SVG.
- `components/cursor/PaperPlane.tsx` draws it inside the UI.

## Launcher and status badge

**Launcher.** The cursor switch toggles cursor mode and supports dragging. Menu opens Snip an area and Settings. When enabled, Alt+Shift+C opens the visible launcher menu while idle. Arrow keys move between actions and Escape closes the menu. Rust saves the collapsed launcher position.

**Status badge.** `flows::run_action` and the classify step in `process` hold a `status::Working` guard. The first one shows the badge as `thinking` and the first streamed text switches it to `generating`. When the last guard drops (success or error), Rust sends `idle`, the badge fades and the window hides. Cancelling a session (Esc, dismiss, replace) resets it to `idle` at once, because model calls keep running after a cancel; their guards then end without effect. The badge cycles "Thinking…", the action's verb and "Processing…" while thinking.
