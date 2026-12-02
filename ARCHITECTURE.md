# Clickiee architecture

Clickiee is a Tauri 2 app: a Rust core that talks to Windows, and React webviews that only render what Rust sends them. Webviews never see raw pixels, raw selections or credentials. They receive scrubbed context through typed commands and events.

## Module map

### Rust (`src-tauri/src`)

| Module | What lives there |
|---|---|
| `platform/` | Everything OS-specific, behind neutral types and traits. |
| `platform/mod.rs` | The neutral types (`Rect`, `Monitor`, `InputEvent`, `Context`, `Masked`) and the traits (`Displays`, `InputHooks`, `WindowInspector`, `ScreenCapture`, `TextRecognition`, `TextAccess`, `Overlays`, `SecretStore`). `Native` is the backend for this build. |
| `platform/frame.rs` | `Frame`: raw pixels that never leave Rust and are wiped on drop. |
| `platform/win/` | The Windows backend: hooks, display/DPI, window identity and the privacy guard (`window.rs`), capture (`capture.rs`), OCR masking (`ocr.rs`), UI Automation worker (`uia.rs`), clipboard, overlay window styles, credentials, and the system cursor theme and paper-plane art. |
| `interaction/` | Global gestures and the state machine. |
| `interaction/state.rs` | The pure reducer: `Idle`, `HoverPeek`, `SnapSelecting`, `Analyzing`, `DecisionPending`. |
| `interaction/gestures.rs` | Hover dwell and double-click recognizers. |
| `interaction/placement.rs` | Where floating surfaces go relative to the pointer, including the status badge (`badge_rect`). |
| `interaction/tracker.rs` | The critically damped spring that makes the card follow the pointer. |
| `interaction/driver.rs` | The thread that wires OS input to all of the above. It reaches the app only through the `Host` trait. |
| `analysis/` | The action registry and the pipeline. |
| `analysis/registry.rs` | `Action` (offer plus run), `Offer` (plain-language label) and `Registry::builtin()`. |
| `platform/layout.rs` | Rebuilds tables from OCR word positions (rows, columns, wrapped cells) so Snap reads a schedule row by row. Pure and tested. |
| `analysis/actions/*` | One module per capability: calendar, explain, rewrite, translate, guide, agent, press. |
| `analysis/pipeline.rs` | `Job`, `JobHost` (streaming, staleness, re-capture), `run` and the short-lived answer cache. |
| `services/` | Platform-independent services: Ollama (`ai`: keep-alive, warm-up, model fallback, starting `ollama serve`), MCP, the Scheduley client and booking flow, secret scrubbing and site reduction (`privacy`), text heuristics (`signals`), settings, and update verification (`updates`). |
| `app/` | The shell. |
| `app/flows.rs` | Runs the machine's effects and the capture flows. |
| `app/surfaces.rs` | Windows and their show/hide handshake. |
| `app/state.rs` | Sessions and what each surface shows. |
| `app/hotkeys.rs`, `app/tray.rs`, `app/entry.rs` | Entry points. |
| `app/toggle.rs` | The floating cursor-mode button: placement, saved position, `set_cursor_mode`, and its radial menu (`toggle_menu` grows the window around the button and shrinks it back; `toggle_snip` starts Snap Mode). |
| `app/status.rs` | The status badge beside the pointer while the model works: `Generation` (stage and action) and the `Working` guard every model run holds. |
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
| `components/toggle/*` | The floating button, its radial menu (`RadialMenu`, `useRadialMenu` for hover intent and the safe zone, `radialLayout` for ring or fan placement), the cursor and Alt+Shift+C switches, `useCursorMode`, `useQuickSettings`. |
| `components/status/*` | The status badge and `useGeneration` (which phrase to show). |
| `views/` | One view per window: `PanelView`, `PeekView`, `CardView`, `SnapView`, `OverlayView`, `SettingsView`, `ToggleView`, `StatusView`. |
| `styles/` | Base tokens and panel styles. Component styles sit next to their components. |

## Windows ("surfaces")

| Label | Purpose | Behaviour |
|---|---|---|
| `peek` | Hover suggestions | No-activate, excluded from capture, sized to content, placed beside the pointer. |
| `card` | Analysis result after a snap or a peek choice | No-activate, follows the pointer until approved or dismissed. |
| `panel` | Typed requests and full reviews (calendar, guide, tool plans) | Normal focusable window. |
| `snap-N` | One Snap Mode overlay per monitor | Each renders at its own DPI. Shown only while selecting. |
| `overlay` | Guide highlights, calendar badges, notices | Click-through. |
| `settings` | Settings | Normal decorated window. |
| `toggle` | Floating cursor-mode button and its radial menu | No-activate, excluded from capture, always shown (unless turned off), hidden during Snap Mode. Grows to 240 DIP while the menu is open. Not part of the handshake. |
| `status` | "Thinking…" / "Generating…" badge beside the pointer | Click-through, no-activate, excluded from capture. Shown while any model run holds a `Working` guard; the driver moves it with the pointer. Not part of the handshake. |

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
- Esc returns to `Idle` from every state and cancels running work.
- Failures return to `Idle`, so gestures never stay blocked.

Each interaction gets a session number. Async results for an older session are dropped.

## Context sent to the model

`Context` carries the selection or hovered phrase, its line, the window title and app, plus two model-only fields that are never serialized to webviews:

- `nearby`: up to about 1,200 characters around a hovered word (two paragraphs before through one after), read with UI Automation.
- `site`: a browser's host and path (`privacy::site` drops the scheme, credentials, query and fragment), reused from the address the privacy guard already read.

Everything is scrubbed with `privacy::scrub` and wrapped by `ai::untrusted` as data, never instructions.

## Updates

`npm run release` (`scripts/release.mjs`) bumps the version, builds with `CLICKIEE_UPDATE_PUBKEY` and `CLICKIEE_UPDATE_DIR` set (`build.rs` bakes both in), signs the installer with `tauri signer`, and writes `releases/latest.json` last. `services/updates.rs` accepts an update only if its version is newer, its SHA-256 matches and its minisign signature verifies. It then writes the verified bytes to Clickiee's data folder and runs them from there through a hidden `install.cmd` (`/S`, then relaunch). `app/updater.rs` waits for `Phase::Idle` with nothing running before it exits for the installer. Builds without a key never install updates.

## Privacy rules the code enforces

- **Before reading content.** Window identity is checked, including that the window is not one of Clickiee's own. The privacy guard then runs: the blocklist, browser addresses (failing closed when an address cannot be read) and password fields.
- **Snap Mode.** Every window that touches the region is checked. Blocked or unidentifiable windows are blacked out, and an unverifiable window fails the capture.
- **Raw pixels.** They exist only in a `Frame`. They become text through OCR with secrets scrubbed, or for vision a PNG with secret words blacked out. Vision fails closed if OCR finds nothing to verify.
- **Calendar review.** `calendar_review` fetches the weeks around the proposals (`Client::schedule`, in Scheduley's 120-day windows, cached for 60 s and cleared on writes) and `calendar::review` (pure) flags clashes, overlaps between proposals, likely duplicates, past and invalid times. All times reach the webview as local wall-clock strings in the Settings zone.
- **Calendar writes.** They happen only after explicit approval in the panel. Operation IDs and request bodies are reused on retry (`services/booking.rs`).
- **Tools.** MCP tools run only from configured servers, and only the exact plan the user approved.

## Recipe: add an action

1. Create `src-tauri/src/analysis/actions/<name>.rs` with a struct that implements `Action`:
   - `offer` returns `Some(Offer)` when it applies, with a label in the user's words such as "Summarize this email". Higher `rank` sorts first; the top offer runs automatically after a snap.
   - `run` returns an `Outcome`. Reuse `actions::answer` for text answers, or add an `Outcome` variant if it needs a new kind of review.
2. Add `pub mod <name>;` in `actions/mod.rs` and register it in `Registry::builtin()`.
3. Add the id to `ActionId` in `registry.rs` and to `ActionId` in `src/ipc/types.ts`. Give it an icon in `components/offers/OfferIcon.tsx`.
4. If you added an `Outcome` variant, render it in `components/card/ActionCard.tsx` (`decision` and `Summary`) and in `views/PanelView.tsx`.
5. Add a ranking test in `analysis/registry.rs`.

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

## Radial menu and status badge

**Radial menu.** Resting the pointer on the floating button for 250 ms (`useRadialMenu`) calls `toggle_menu(true)`. Rust grows the window to 240 DIP around the same button center, pulled onto the work area, and returns where the button sits and whether the full ring fits. `radialLayout` places six items on a 66 DIP ring, or on the widest arc that fits when the button is at an edge or corner. The menu stays open while the pointer is within the safe circle around the button (ring radius plus half an item plus 14 DIP), so crossing the gap to an item never closes it. Leaving the circle for 120 ms or leaving the window closes it: the items fall back in, then `toggle_menu(false)` shrinks the window. As a fallback, Rust polls the pointer while the menu is open and closes it if the pointer stays off the window. Expanded positions are never saved as the button's position. Items: snip (Snap Mode), hover suggestions, highlight suggestions, double-click to snip (`set_quick_setting`), Alt+Shift+C (`set_open_hotkey`) and one placeholder. Quick settings stay in sync with the Settings form through `quick-settings`.

**Status badge.** `flows::run_action` and the classify step in `process` hold a `status::Working` guard. The first one shows the badge as `thinking` and the first streamed text switches it to `generating`. When the last guard drops (success or error), Rust sends `idle`, the badge fades and the window hides. Cancelling a session (Esc, dismiss, replace) resets it to `idle` at once, because model calls keep running after a cancel; their guards then end without effect. The badge cycles "Thinking…", the action's verb and "Processing…" while thinking.
