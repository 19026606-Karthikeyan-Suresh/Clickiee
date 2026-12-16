# Clickiee

Clickiee is a Windows tray assistant for calendar previews, screen guidance, and rewriting selected text. Scheduley is the calendar source of truth. Ollama runs model inference on this computer.

## Run

Install Node.js, the Rust MSVC toolchain, Microsoft C++ Build Tools, WebView2, and Ollama. Run these commands in the Clickiee directory:

```powershell
npm ci
npm run tauri dev
```

Install Ollama and at least one local model, for example `ollama pull qwen3:8b` (add `qwen2.5vl:7b` for on-screen walkthroughs). If Ollama isn't running, Clickiee starts `ollama serve` itself with cloud features turned off (`OLLAMA_NO_CLOUD=1`).

Voice questions use whisper.cpp, which also needs CMake and LLVM (libclang) to build. The Visual Studio 2022 C++ workload includes both (add "C++ Clang tools for Windows" in the Visual Studio Installer if `VC\Tools\Llvm` is missing). Point the build at them once per shell, adjusting the edition folder if yours isn't Community:

```powershell
$vs = "C:\Program Files\Microsoft Visual Studio\2022\Community"
$env:CMAKE = "$vs\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe"
$env:LIBCLANG_PATH = "$vs\VC\Tools\Llvm\x64\bin"
```

Use `npm run tauri build` to build the Windows installer. See [Updates](#updates) for signed local builds and GitHub releases.

### Fast answers

Clickiee keeps the model loaded between answers (**Settings → Local AI → Keep the model ready for**, 15 minutes by default) and starts loading it as soon as cursor mode turns on, a suggestion appears or the panel opens. The first answer after a long break takes a few seconds while the model loads; the card says so. Later answers usually take about a second, and repeating the same question reuses the previous answer.

If the model chosen in Settings isn't installed, Clickiee uses the best installed one and says which.

## Connect Scheduley

Create a Clickiee credential in Scheduley’s Connected Apps. Choose each calendar to share and grant availability, event details, or write access. Enter the Scheduley API URL and the app credential in Clickiee Settings. Clickiee stores the credential in Windows Credential Manager.

Choose **Add to calendar** in the panel to enter an event yourself, or select an invitation or snap a schedule table (up to 24 events). The calendar opens on the first proposal. Snap uses printed table borders to keep dates, times, descriptions and room choices together. You can edit an event while later rows arrive, or choose **Retry this row** in its details.

**Assignment deadlines.** Snap an assignment page (a "Graded Assignment" or quiz card with a single "Due …" line) and Clickiee recognizes it locally, without a model. The event is titled with the assignment, carries what the page says (attempts, whether it is required) and the page address (host and path only, never the query), and offers a Windows reminder.

- **About this page.** The review shows a course or site name and notes, filled in ahead of time. Edit them and choose **Apply**. Tick **Remember for {site}** to reuse them the next time you snap that site; remembered sites are listed, and can be edited or removed, in **Settings → Remembered sites**.
- **Reminders.** Windows reminders use the lead times in **Settings → Deadlines** (by default 1 day and 1 hour before). Untick every lead time to turn Windows reminders off. Scheduled reminders need the installed Clickiee app, not `tauri dev`. **Undo** removes them again.
- **Practice time.** Clickiee also proposes practice sessions in free calendar time before the deadline, using the hours and length from **Settings → Deadlines**. They are only proposals, marked "suggested": nothing is saved until you choose **Add**. If you change the deadline's time, choose **Re-plan practice**.

Every calendar result opens as a calendar review in a wider panel:

- **A week grid** with everything already on your shared calendars (calendars you can only see as free/busy show hatched **Busy** blocks) and the new events as dashed mint **NEW** blocks. Use the arrows or the month strip to move between weeks.
- **Problems are flagged** in the list beside the grid and on the grid itself: clashes with your calendar (the overlapping time is hatched in red), new events that overlap each other, events that look already added, times in the past, and times that need fixing.
- **Click an event** to change it or leave it out. Edits are checked again as you type. When several venues are offered ("one of the following"), they go into the notes so you can pick one.
- Nothing is saved until you choose **Add N events**. Clickiee checks your calendar again right before writing and asks you to look again if something changed. **Undo** is available for four seconds after the results appear.

Without a Scheduley connection the grid still shows the new events, and says it can't see your calendar.

The production Scheduley adapter currently serves Google Calendar. Hosted Scheduley uses HTTPS. The local demo can use loopback HTTP.

## Using Clickiee

### Cursor mode

Cursor mode starts off each time Clickiee launches. Turn it on or off with:

- the floating paper-plane button (drag it anywhere; it remembers where you leave it, and **Settings → Show the floating cursor button** hides it),
- the **Cursor** switch in the panel or the switch in Settings,
- the tray menu, or **Alt+Shift+X**.

While it is on, the pointer becomes Clickiee's paper plane, the button glows, and the original Windows cursor scheme comes back when it ends.

- **Hover to peek.** Rest the pointer on a word or short phrase in any app. A small bubble grows out of the pointer with suggestions in plain words, such as "What is "Barbarian" on dndbeyond.com?", "Translate this into English", "Add "Lunch Friday" to my calendar" or "Press "Save" for me". Choose one to see the result on a card. Choose **Something else…** or press **Alt+Shift+C** to open the full panel.
- **Highlight text for an explanation or paraphrase.** Drag across text or double-click a word. Clickiee checks where the drag began and ended, so you can release just past the words. Choose **Paraphrase** (or **Rewrite as a message** in Telegram) to preview new wording. When Windows cannot read the selection directly, **Use the highlighted text** tries copying from the original window. **Alt+Shift+Space** also opens the selection. Manage highlight suggestions in **Settings → Clickiee cursor**.
- **Double-click empty space to select an area.** Double-clicking blank background, where there is no text or control, starts Snap Mode.

You can turn either gesture off, or change how long the pointer must rest, in **Settings → Clickiee cursor**.

### Improve a prompt

Clickiee turns a rough draft for an AI into a clear prompt with **Goal**, **Context**, **Requirements** and **Output** sections.

- **In AI chat apps and sites** (the Claude, ChatGPT, Codex and Copilot apps, and sites such as claude.ai, chatgpt.com, gemini.google.com and perplexity.ai), highlight the text you are typing and **Improve this prompt** comes first. The assistant's replies still get the explanation and summary first.
- **In Notepad, Obsidian, Notion and Notes**, it comes first when the highlighted text reads like a request to an AI ("write…", "can you…", "help me…"). In a terminal running Claude Code or Codex it works the same way, but you copy the result, because a terminal can't replace selected text.
- **Anywhere else**, choose **As a prompt** among the rewrite styles, **Improve as a prompt** in the panel, or type "improve my prompt". Without the Clickiee cursor, press Ctrl+A in the message box and then **Alt+Shift+Space**.
- **Questions first.** When a short draft leaves out something only you can tell (who it's for, how long, which format), Clickiee asks up to three short questions in the panel, each with suggested answers. Detailed drafts (25 words or more, or with code or a file path) go straight to the rewrite. Each question you skip becomes a line such as `- Who is it for? [audience]` in the prompt, to fill in before sending.
- **Replace my text** puts the new prompt in the message box; **Copy** copies it. Facts, names, numbers, file paths, code and links are kept exactly, and the prompt stays in the draft's language.
- **When you pause typing.** With the Clickiee cursor on, pausing for about a second and a half after typing a draft in an AI chat box shows **Improve this prompt** beside the box. Typing again hides it, and it comes back only after you send the message. After three ignored offers it stops until you turn the Clickiee cursor on again. Turn it off in **Settings → Prompts**.
- **Settings → Prompts** also lists more AI chat apps or sites, and the apps where you draft prompts.

Clickiee notices only that a key was pressed, never which one. It reads a message box only after you pause, only in a listed AI chat app or site, never in blocked windows or password fields, and the local model runs only when you choose **Improve this prompt**. The model sees only your draft and your answers, not the rest of the screen.

The rewrite is only as good as the local model. With `qwen3:8b` it sometimes adds background you didn't give, so check the preview before replacing your text; a larger text model in **Settings → Local AI** does better.

### Snap Mode

Choose **Paraphrase** on the card to rewrite text recognized in the rectangle. You can copy the result. For images of messages, drag tightly around the words you want to rewrite.

Drag a rectangle over anything: text, images or parts of several apps, across monitors. Every window under the rectangle is privacy-checked first:

- Password managers and other blocked windows are blacked out.
- A browser whose address cannot be checked stops the capture.

The area is then read with Windows OCR, and secrets are hidden before anything reaches the local model.

To start Snap Mode, choose **Menu → Snip an area** on the floating launcher, press **Alt+Shift+S**, or use the tray.

### Browser selection prompts (Chrome and Edge on Windows)

Install a Clickiee Windows build with browser support. The installer registers the local helper. In the browser's extensions manager, turn on **Developer mode**, choose **Load unpacked**, and select the installed Clickiee folder's `browser-extension` subfolder. The repository's `browser-extension` folder works with the same installed helper.

Open a site, click the Clickiee extension button, and choose **Enable on this site**. Select page text with the mouse or keyboard, or select part of a draft in a text field. Choose **Paraphrase** to send that selection to Clickiee's local model. The result appears beside the text with a **Copy** button. Use the extension button again to disable the site.

The extension works independently of desktop Cursor Mode. Embedded pages need site access for both the frame and its containing page. It skips password fields, and the local helper checks Clickiee's highlight preference and blocked sites before running a rewrite. Use Snap for words in images.

### Show me how

Choose **Show me how** (in the Ask Clickiee command bar, or use `desktopai://guide`; it has no hotkey of its own) in the app you want help with, then say what you want to do, such as "change the font size". Clickiee looks at that app only, plans a few steps, and walks you through them on screen:

- A glowing ring marks the control to use next, and a small card beside it says what to do, what the control is called on screen, where it is in the window and what comes next ("Click “Settings”. It's at the top right. Next: “Font”."). It adds a keyboard shortcut when the control has one, and says when a switch is on already. You do the clicking; Clickiee never clicks, types or scrolls for you.
- A step is finished when the control shows that it worked (a menu opens, a value changes, a switch flips), not just when you click it. If it can't tell, it moves on after a second click and says it can't tell; at the end, **Keep going** asks for more steps and **Replay** starts again.
- For well-known tasks in Notepad (font and size, word wrap, the status bar, bold, italic) Clickiee already knows the route and uses no model for the plan. For other apps, the local text model plans from the names of the controls on screen, and it re-plans when the screen turns out different from what it expected.
- When a step acts on text (making a word bold), Clickiee first asks you to select the text, and checks that something is selected before it points at the control.
- Clickiee finds controls with Windows accessibility first, then re-plans from what is on screen, then reads the text on screen (OCR) and uses the local vision model (`qwen2.5vl`) only as the last resort. A picture result is shown only when a name or the text on screen agrees with it; otherwise the card says it can't find the control, and says why when it's disabled, out of view or covered by another window.
- Use the card's **Back**, **Skip**, **Pause**, **Retry** and **Stop** buttons. If you wander off the target, the ring pulses and a hint appears.
- It works on websites as well as apps: Clickiee reads the buttons and links of the page you have open.
- When it can't point at anything, for example in a game or an app running as administrator, it writes out the usual steps instead. These come from the local model's memory, so names may differ.
- **Esc** pauses the walkthrough (it still reaches the app, so it can close a menu). Press **Esc** again to stop.
- It pauses by itself when you switch to another app, minimize the app, or reach a private window such as a password field, and it continues when you come back.
- Apps running as administrator can't be guided, because Windows stops Clickiee from reading them.
- **Settings → Local AI** says whether the text and vision models run on your GPU, only partly on it or on the CPU, and suggests an installed model that fits when the one you chose doesn't. **Check GPU** loads the text model and reads again. If the text model isn't fully on the GPU, Clickiee tells you once, the first time it plans with it.

### Ask out loud

Turn on **Settings → Voice**, download the speech model once (about 148 MB for `base.en`, or 78 MB for `tiny.en`), and save. Then hold **Alt+Shift+V**, ask about what's on screen, and let go:

- The badge beside the pointer says **Listening…** while the microphone is on and **Transcribing…** while your words become text. Both happen on this computer with Whisper.
- The panel shows what it heard and answers it like a typed question. "How do I …" questions start an on-screen walkthrough.
- With **Read answers aloud** on, Clickiee speaks the answer, or each walkthrough step (the instruction and where the control is, such as "Click “Settings”. It's at the top right."), with a Windows voice. Press the shortcut again or Esc to stop.
- The microphone opens only while you hold the keys, never over blocked or private windows. A spoken request never approves a calendar event or a tool plan for you.

### Review a highlighted invitation

With highlight suggestions enabled in Cursor Mode, select an invitation to open its calendar review. **Alt+Shift+Space** also reviews selected text. The event appears as soon as the local model recognizes it. Calendar and Google Tasks checks load independently.

Choose a finding to inspect a calendar block, fix a field, or see the tasks planned for that date. **Show all months** opens the yearly task list. Drag a writable open task onto another day header or choose **Change date…** to save its planned date. **Add 1 event** separately confirms the meeting on the selected calendar.

### The card

When you release the rectangle, or pick a suggestion in the peek, a card grows out of the pointer and gently follows it. It stays inside the current monitor and pauses when you move toward it, so its buttons are easy to reach.

- Clickiee runs the best suggestion right away. Other suggestions sit at the bottom of the card.
- Highlight readable text to choose **Paraphrase** beside the explanation. Copy the wording from any readable selection, or use **Replace my text** for a verified editable selection. Calendar proposals open directly and **Add** saves the selected events.
- **Esc** or **Not now** dismisses the card.

### Hotkeys, deep links and command-line flags

| Action | URI | CLI | Default hotkey |
| --- | --- | --- | --- |
| Use my selected text | `desktopai://capture-selection` | `--mode=selection` | Alt+Shift+Space |
| Select an area | `desktopai://snip` | `--mode=snip` | Alt+Shift+S |
| Show me how | `desktopai://guide` | `--mode=guide` | None |
| Ask Clickiee (command bar) | `desktopai://palette` | `--mode=palette` | |
| Ask out loud (hold, then let go) | | | Alt+Shift+V, once voice is on |
| Turn cursor mode on or off | | | Alt+Shift+X |
| Open the launcher menu when idle, open a peek in the panel, or focus the card | | | Alt+Shift+C |

**Esc** works everywhere. It cancels Snap Mode, closes the peek, card or panel, and stops running tools.

Clickiee follows the Windows **Animation effects** setting (`prefers-reduced-motion`). With it off, surfaces fade instead of growing, and the card jumps to its new position instead of gliding.

Answers use the context around what you point at: the app, the window title, the paragraphs around the word and, in browsers, the site and page path (never the query string). Secrets are removed first, and none of it leaves this computer.

### Connected tools

In Settings, under **Connected tools (MCP)**, define tool servers as a JSON array. Give each one a name and either an executable with arguments or a loopback HTTP URL.

- Tool steps run only after you choose **Run these steps**.
- **Esc** stops a running plan.
- For a server that controls the mouse or keyboard, set its `gui` flag to `true` so that moving the mouse also stops it. Each server decides how to handle a step already in progress.

## Updates

### GitHub releases

The [Windows release workflow](.github/workflows/release.yml) starts when you push a stable version tag such as `v0.1.7`. It uses the tag as the app and installer version, signs the installer, verifies the assets with Clickiee's updater code, and publishes them together. GitHub builds check the repository's public Releases feed every minute. With automatic updates enabled, Clickiee installs a newer verified version when idle and restarts.

Set up these GitHub Actions values in the public repository before pushing the first tag. Use the existing updater key pair from the release PC if you want its current local installs to trust the first GitHub installer.

| Kind | Name | Value |
| --- | --- | --- |
| Variable | `CLICKIEE_UPDATE_PUBKEY` | Contents of `%USERPROFILE%\.clickiee\updater.key.pub` |
| Secret | `TAURI_SIGNING_PRIVATE_KEY` | Contents of `%USERPROFILE%\.clickiee\updater.key` |
| Secret, if needed | `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Password for the signing key, if it has one |

`npm run release` creates the key pair on a new release PC. Keep the private key out of Git and restrict who can create or move release tags. Once the workflow is committed and pushed to GitHub, tag the release commit.

```powershell
git tag v0.1.7
git push origin v0.1.7
```

Install the `.exe` from the first GitHub release on each PC. An existing local-only install can also get that release by placing its `.exe`, `.sig`, and `latest.json` together in the folder it watches, provided the release uses its existing signing key and a higher version. In **Settings → Updates**, leave **Update folder** empty to use GitHub. A folder entered there overrides the GitHub feed.

### Local releases

Local builds continue to use the `releases/` folder by default.

```powershell
npm run release
```

This bumps the patch version, builds the installer, signs it, and writes it with a `latest.json` manifest in `releases/`. Clickiee verifies the installer checksum and signature against its built-in public key before installing either kind of update. GitHub downloads also require the signature to match the announced version.

- Install the first signed release yourself; it updates itself after that.
- **Settings → Updates** shows the version, changes the folder, and turns automatic installs off. With them off, choose **Update to … now** in the tray or Settings.
- The tray's **Check for updates** checks right away.

See [ARCHITECTURE.md](ARCHITECTURE.md) for the module layout and how to add new actions.

## Verification

```powershell
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml
cargo test --locked --manifest-path src-tauri/Cargo.toml -- --ignored windows_ocr
cargo test --locked --manifest-path src-tauri/Cargo.toml -- --ignored --nocapture walk_eval_live
cargo test --locked --manifest-path src-tauri/Cargo.toml -- --ignored --nocapture walk_vision_live
cargo test --locked --manifest-path src-tauri/Cargo.toml -- --ignored voice_
cargo test --locked --manifest-path src-tauri/Cargo.toml -- --ignored --nocapture prompt_eval_live
python scripts/test_scheduley.py C:\dev\Scheduley
```

`prompt_eval_live` runs the drafts in `src-tauri/tests/fixtures/prompt` through **Improve this prompt** with your local text model (`CLICKIEE_EVAL_MODEL`, default `qwen3:8b`): the questions, then the rewrite with every question skipped. It fails when a draft is answered instead of rewritten, and prints how many must-keep words survived, how many complete drafts got no questions and how many skipped questions became placeholders.

The OCR test needs an installed Windows OCR language pack. `walk_eval_live` replays the recorded “Show me how” fixtures (`src-tauri/tests/fixtures/walk`) against your local text model (set `CLICKIEE_EVAL_MODEL`, default `qwen3:8b`) and prints how many tasks and steps it got right, the wrong points, model calls per walkthrough and the first-step times; `walk_vision_live` does the same for the vision model's boxes. Add a fixture from a real app with `walk_record_live`: set `CLICKIEE_RECORD="fixture id|screen number|goal"` (for example `paint-resize|0|resize the picture`), start the test, and within five seconds bring a blank document of the app to the front. Or set `CLICKIEE_RECORD_WINDOW="chrome.exe|part of the title"` to record that window without a picture. It reads only, saves only the masked screenshot and scrubbed control names, and blanks text boxes; look at the files before committing them. The plan for this work is in `docs/plans/show-me-how-accuracy.md`. The `voice_` tests need a microphone, speakers, and `CLICKIEE_VOICE_MODEL_DIR` set to a folder holding `ggml-tiny.en.bin` or `ggml-base.en.bin`; `voice_model_download_live` downloads tiny.en (about 78 MB) into that folder. After editing `src/assets/paper-plane.svg`, run `node scripts/cursor-assets.mjs` to regenerate the Snap Mode cursor images. The Rust tests check that the system cursor still matches the SVG.

The contract test uses Scheduley’s Python cloud dependencies and a disposable demo database. Pass `--site-packages` if the packages live in a separate environment.
