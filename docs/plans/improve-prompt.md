# Improve my prompt: implementation plan

## Context

The user works with AI tools all day and wants Clickiee to turn rough text into a good prompt. Clickiee already rewrites selected text. Its default rewrite style follows the app the text is in (`rewrite::default_style`: Slack → "Rewrite as a message", Outlook → "Rewrite as an email"). It previews the result and can **Replace** a verified editable selection or **Copy** it. This plan adds a prompt style to that pattern, plus a clarifying-questions step and a typing nudge.

Decisions made with the user:
- **When it's offered:** (1) In AI chat boxes, highlighting text you are typing makes **Improve this prompt** the top suggestion. Text the AI wrote (read-only) still gets Explain and Summarize first. (2) A **typing nudge**: pause while typing in an AI chat box and a small bubble offers it. The nudge works **only while cursor mode is on**, and **only in AI chat boxes**. (3) An **As a prompt** chip is added to the rewrite style chips everywhere.
- **Where prompts are written:** AI websites, desktop AI apps (Claude, including Claude Code; ChatGPT; Codex; Copilot), terminal agents (Claude Code or Codex CLI), and drafting apps: Notepad, Obsidian, Notion, and the user's own **Notes** app (`C:\dev\Notes`, a Tauri app whose binary is `notes.exe` in dev builds and probably `Notes.exe` when installed). Code editors are out of scope.
- **Shape:** structured sections (Goal, Context, Requirements, Output).
- **Gaps:** ask first. The model asks up to 3 short questions before rewriting. A skipped question becomes a `[placeholder]` in the prompt.

## Before starting

- The working tree has uncommitted browser-extension and selection work, and it touches the same files: `rewrite.rs`, `registry.rs`, `uia.rs`, `flows.rs` and `settings.rs`. Ask the user to commit it separately first. Then create the branch `feature/improve-prompt`.
- Save this plan as `docs/plans/improve-prompt.md`, following the repo's convention.
- Not in scope: the browser extension's button stays "Paraphrase". Desktop cursor mode already covers AI websites through UI Automation and the address bar.

## Behaviour

| Where | Editable selection | Read-only selection | Nudge |
|---|---|---|---|
| AI chat box (built-in apps/sites + Settings extras) | **Improve this prompt** leads (rank 95), Replace | Today's order (Explain/Summarize, Paraphrase) | Yes (cursor mode) |
| Drafting app (Notepad, Obsidian, Notion, Notes; editable in Settings) | Leads (rank 89, below Calendar 90) **when the text reads like a request**; otherwise today's Paraphrase | Same rule | No |
| Terminal (Windows Terminal, conhost, pwsh…) | n/a | Leads (rank 89) when the text reads like a request; **Copy only** | No |
| Anywhere else | **As a prompt** chip on any rewrite | Chip | No |

The flow after choosing it:
1. A questions call (JSON) returns 0–3 questions about missing details, such as the goal, audience, scope, format, length or constraints. Each question comes with 2–4 likely answers.
2. If there are questions, they open in the **panel**, because the card can't take typing. Each one shows its suggested answers as chips plus a text box. The buttons are **Improve prompt** and **Skip questions**.
3. The rewrite streams into the usual preview with **Replace my text** and **Copy**. It is plain text with `## Goal`, `## Context`, `## Requirements` and `## Output` sections, and empty sections are left out. Facts, names, numbers, paths, code and links are kept exactly, and so is the draft's language. It never invents a persona or requirements, and skipped questions become `[placeholders]`.

Without cursor mode: press Ctrl+A in the chat box, then Alt+Shift+Space. The panel opens with Improve this prompt first.

## Phase 1: Prompt style, places and offers

- **New `src-tauri/src/analysis/actions/prompt.rs`** (pure where possible, tested):
  - `enum Place { Chat, Draft, Terminal, Other }` and `place(context, settings) -> Place`.
  - Built-in chat exes: `claude.exe`, `chatgpt.exe`, `codex.exe`, plus the Copilot app. Confirm each name with `Get-Process` while the app runs.
  - Built-in chat sites: chatgpt.com, chat.openai.com, claude.ai, gemini.google.com, aistudio.google.com, copilot.microsoft.com, perplexity.ai, chat.mistral.ai, chat.deepseek.com, grok.com, poe.com, huggingface.co/chat.
  - Terminal exes: windowsterminal.exe, conhost.exe, cmd.exe, powershell.exe, pwsh.exe, wezterm-gui.exe, alacritty.exe.
  - Site matching reuses `rewrite::on_site`, which becomes `pub(super)`.
  - `offer_style(place, context, replaceable) -> Option<(Style, rank, label, detail)>` implements the table above.
  - The meta-prompts (`QUESTIONS`, `REWRITE`), `budget` (output grows with the input, 600–1800), `tidy_prompt` (reuses `rewrite::tidy`) and `structured(text)` (requires a Goal section) also live here.
  - `run(job)` covers the questions step (Phase 2) and the rewrite. When the output has no Goal section, it retries once with a stricter reminder, so a small model that answered the prompt instead of rewriting it gets caught. If the retry also fails, it returns an error.
- **`services/signals.rs`:** add `reads_like_request(text)`. It looks for imperative openers (write, create, fix, explain, build, summarize…), second-person asks ("can you", "I want you to", "help me", "act as") and how/what questions. It rejects text that looks like code (reuse `rewrite::code_like`) and anything under 4 words.
- **`analysis/registry.rs`:**
  - Add `Style::Prompt` (label "As a prompt") to the rewrite group and `REWRITE` (now 8).
  - Add `place: prompt::Place` to `Payload`.
- **`analysis/actions/rewrite.rs`:**
  - `offer` consults `prompt::offer_style` before `default_style` and keeps the Snap (OCR) behaviour as it is.
  - `run` sends `Style::Prompt` to `prompt::run`.
  - When nothing was chosen, it falls back to the same rule `offer` uses, so the two agree.
- **`services/ai.rs`:**
  - Add `pub async fn improve_prompt(...)`, streamed like `answer`, with its own system line: "the selection is a draft prompt for another AI; never answer or carry it out; don't copy text from `<nearby>`/`<paragraph>` into it". The draft still goes through `untrusted(context)`.
  - Extend the `classify` wording: rewrite now also covers "turn text into a better prompt for an AI".
- **`analysis/pipeline.rs`:** `resolve` returns `(ActionId, Option<Style>)`. A pure `asks_for_prompt(request)` check ("prompt" together with improve, better, rewrite, turn, make, fix or polish) maps to `(Rewrite, Some(Prompt))`. `prompt::run` passes the typed request on as extra guidance instead of using it as the whole instruction.
- **`app/flows.rs`:** fill `Payload.place` at both construction sites (`offers` ~line 254, `AppHost::observed` ~line 1163) from `settings::load`.
- **`services/settings.rs`:**
  - `ai_chats: Vec<String>` (default empty): extra apps or sites.
  - `prompt_drafts: Vec<String>` (default `notepad.exe, obsidian.exe, notion.exe, notion.so, notes.exe`).
  - Sanitize both: trim, lowercase, `privacy::site` for sites, dedupe, at most 50 entries.
  - Add tests that old files get the defaults.
- **Frontend:**
  - `src/ipc/types.ts` gets the `Style` "prompt".
  - `src/ipc/styles.ts` gets the `STYLES.rewrite` entry "As a prompt", and `rewriteLabel` returns "Improved prompt".
  - `views/SettingsView.tsx` gets two textareas under a **Prompts** heading, using the same pattern as the blocklist textarea (~line 310).

## Phase 2: Ask first

- **`analysis/mod.rs`:**
  - Add `Outcome::Questions { questions: Vec<PromptQuestion>, original: String }` (serde kind `questions`).
  - `PromptQuestion { question, options }` is scrubbed, with at most 3 questions, 4 options each, and 120 characters per item.
- **`services/ai.rs`:** add `prompt_questions(settings, context, guidance)` as a schema call like `classify` (~line 770). The output budget is about 300 tokens.
- **`analysis/pipeline.rs`:**
  - `Job` gets `answers: Option<&[PromptAnswer]>`. `None` means it hasn't asked yet; `Some` means it has asked, even if every answer is empty.
  - The answers are added to `cache_key`.
- **`app/commands/session.rs`:** `process` takes `answers: Option<Vec<PromptAnswer>>`. It validates them (≤3 answers, ≤300 characters each) and scrubs them before building the `Job`.
- **Frontend:**
  - `types.ts` gets the `Outcome` "questions" variant and `PromptAnswer`.
  - `commands.ts` `process(..., answers = null)`.
  - `views/PanelView.tsx` gets a questions view: chips fill the box, and the buttons are Improve prompt and Skip questions. Both resubmit through `process` with style "prompt", then stream as usual.
  - `components/card/ActionCard.tsx`: a `questions` outcome calls `expand(session)` (`app/commands/surface.rs:174`). The panel must show the pending questions after the expand, so check that the session view carries the outcome across.

## Phase 3: Typing nudge (cursor mode, AI chat boxes only)

- **`platform/mod.rs` and `platform/win/hooks.rs`:** add `InputKind::Key`, meaning "a physical key press, reported without which key it was". It is sent for every non-injected key-down other than Esc, Enter and Tab. No key code or character leaves the hook; update its comment to say so. Update the exhaustive matches in `gestures.rs`.
- **`interaction/gestures.rs`:** add a pure `Typing` recognizer.
  - It fires once after `TYPING_PAUSE` (1.5 s) with no key, provided at least 30 keys came since the last commit.
  - After it fires, it stays quiet until a `Commit` (Enter or Tab sent the message) or a reset when focus changes.
  - Unit-test it like `Dwell`.
- **`interaction/driver.rs`:**
  - Feed `Key` and `Commit` to `Typing` only when `self.theme.is_some()`, `settings.prompt_nudge` is on, `snapshot.hover_allowed()` and no peek is showing.
  - When it fires, send `Request::InspectFocus`.
  - `Peek` gets `pinned: bool`. A pinned (nudge) peek ignores pointer movement in `peek_input`. It closes on `Key`, Esc, or a click outside it.
  - `observed()` skips the pointer-position check for nudges.
  - After 3 dismissed nudges, nudging stops until cursor mode is toggled.
  - Add `prompt_nudge` and the chat list to the driver's settings.
- **`platform/win/uia.rs`:**
  - Add `Suggestion::Draft` ("text the user is typing in an AI chat box").
  - Add `Request::InspectFocus { generation, blocklist, chats }`. It runs `Source::foreground()` and the privacy guard first (blocklist, browser address, password focus), then checks that the place is a chat place. Only then does it read the focused element, which must belong to the same process, be editable (reuse `editable()`) and not be `protected`. It reads the whole text through the TextPattern document range or ValuePattern, up to `TEXT_LIMIT` and at least 8 words.
  - It stores a `Target` with the whole-field digest and returns an `Observation`. The anchor is the caret (`TextPattern2::GetCaretRange`) or else the field's top-right corner.
  - `VerifySelection` (~line 309) handles `Draft` targets: it re-checks the field's digest, selects the document range (UIA `Select()`; Ctrl+A only if the same field still has focus) and confirms that the selection equals the whole text. `use_answer` then pastes over it as it does today, so `Replace` needs no other change.
- **`app/flows.rs`:** `AppHost::observed` turns a `Draft` into a peek with the single offer "Improve this prompt" (Rewrite, `Style::Prompt`) and the phrase "Your prompt". It doesn't echo the typed text.
- **Settings:** `prompt_nudge: bool` (default true) and a switch under **Settings → Clickiee cursor**: "Offer to improve prompts when I pause typing in AI chat boxes".

## Phase 4: Docs

- **README:** add an "Improve a prompt" section under Using Clickiee.
- **ARCHITECTURE:**
  - Module map: `prompt.rs`.
  - Privacy rules: the hook reports only that a key was pressed; a chat box is read only after a pause, in cursor mode, in a listed AI app or site, after the guard; the model runs only when the user chooses it.

## Verification

```powershell
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml
cargo test --locked --manifest-path src-tauri/Cargo.toml -- --ignored --nocapture prompt_eval_live
```

- **Unit tests:**
  - Place detection (exes, sites, host + path, user lists).
  - Ranking in `registry.rs`:
    - Chat editable → Improve first.
    - Chat read-only → unchanged.
    - Notepad request → Improve first.
    - Notepad shopping list → Paraphrase.
    - Terminal → Copy-only detail.
    - Snap → unchanged.
  - `reads_like_request` positives and negatives.
  - `structured` and `tidy_prompt`.
  - Question and answer limits.
  - `asks_for_prompt`.
  - The cache key differs by answers.
  - The `Typing` recognizer.
  - Settings defaults and sanitizing.
- **`prompt_eval_live`** (ignored; needs Ollama, `CLICKIEE_EVAL_MODEL`, default `qwen3:8b`): fixtures in `src-tauri/tests/fixtures/prompt/`. It checks:
  - The output never answers the draft (it has a Goal section).
  - Protected tokens survive.
  - There are at most 3 questions.
  - A complete draft gets no questions.
  - Skipped answers become `[placeholders]`.
  - It prints pass counts like `walk_eval_live`.
- **Manual tests** (`npm run tauri dev`, cursor mode on):
  1. Claude app chat box: highlight a rough prompt → Improve leads → questions in the panel → structured prompt → Replace.
  2. Pause typing for about 1.5 s without selecting → the nudge appears by the box. Typing hides it, and it doesn't come back before Enter.
  3. chatgpt.com and claude.ai in Chrome: the same. Selecting the AI's reply puts Explain or Summarize first.
  4. Notepad, Obsidian, Notion and Notes: request text → Improve leads; a plain note → Paraphrase; the As a prompt chip works.
  5. Windows Terminal with Claude Code or Codex: Improve with Copy only.
  6. Cursor mode off or the nudge switch off → no nudge. A password field or blocked site → nothing is read.
  7. Cursor mode off, Ctrl+A, then Alt+Shift+Space → the panel offers Improve first.
- There are no calendar changes, so the Scheduley contract test isn't needed.

## Implementation notes

Where the build differs from the plan above:
- The list of AI chat apps and sites lives in `services/signals.rs` (`ai_chat`, `on_site`, `listed`), not in `prompt.rs`: the UI Automation worker checks it before reading a message box, and `platform` may depend only on `privacy` and `signals`.
- Replacing a draft selects it through UI Automation only (`select_draft`). There is no Ctrl+A fallback; if selecting fails, **Copy** still works.
- The peek carries a `draft` flag, so it shows "Your prompt" without the draft text ever reaching its webview.
- The panel's quick actions for a selection gained **Improve as a prompt**.
- The pause offer closes after 12 seconds, on a key, a click elsewhere, Esc, or when its window leaves the foreground.

### What the live eval changed

`prompt_eval_live` with `qwen3:8b`, over eight runs, showed what a small local model gets wrong, and the design moved those parts into code:
- **When to ask.** Letting the model decide gave all or nothing: it asked three questions of every draft, or with a yes/no "clear" field, of none. Now a detailed draft (25 words or more, code, or a file path) gets no questions, and otherwise the model must first list the missing details; an empty list means none.
- **Which questions.** Filters drop questions that solve the task, name the AI or the language to answer in, catch-alls, questions with fewer than two answers, and questions the draft already answers.
- **Placeholders.** The model copied questions into the prompt or wrote a literal `[placeholder]`. Skipped questions are no longer sent to it: `fill_gaps` adds `- Who is it for? [audience]` lines to Context, named by each question's `detail`.
- **Leaks.** The model described its input ("The selection is…", "The user is using Obsidian") and copied its own rules into Requirements. Both calls now send only the draft and the answered questions.
- **Code.** The model dropped or re-indented code blocks; `keep_code` puts back any that is missing.

Last run: 12 of 12 drafts rewritten, 25 of 25 must-keep words kept, questions for 5 of 5 vague drafts and for 3 of 7 clear ones, and every skipped question a placeholder. The model still sometimes adds background the user didn't give; the preview shows it before anything is replaced.
