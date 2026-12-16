// The panel: the full surface for typed requests and for results that need
// review (calendar drafts, guides, tool plans). Opens from hotkeys, the tray,
// the peek, card actions, and automatically detected events.

import { Mic, Settings2, ShieldCheck, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { PaperPlane } from "../components/cursor/PaperPlane";
import { CursorSwitch } from "../components/toggle/CursorSwitch";
import { OpenHotkeySwitch } from "../components/toggle/OpenHotkeySwitch";
import { CalendarReview } from "../components/calendar/CalendarReview";
import { CommandBar, type PanelMode } from "../components/panel/CommandBar";
import { AnswerView, PressReview, PromptQuestions, SavedEvents, SummaryResult, ToolPlanReview, UnsavedNotice } from "../components/panel/Views";
import { StreamingSummary } from "../components/SummaryView";
import { StyleChips } from "../components/StyleChips";
import { commands } from "../ipc/commands";
import { useEvent } from "../ipc/events";
import { rewriteLabel, stylesFor } from "../ipc/styles";
import { errorText, type ActionId, type Capture, type Outcome, type Progress, type PromptAnswer, type Results, type Style, type VoiceState } from "../ipc/types";
import { useSurface } from "../motion/useSurface";

const presets: { label: string; action: ActionId; request: string; style?: Style }[] = [
  { label: "Paraphrase", action: "rewrite", request: "", style: "paraphrase" },
  { label: "Improve as a prompt", action: "rewrite", request: "", style: "prompt" },
  { label: "Summarize", action: "summarize", request: "" },
  { label: "Rewrite as email", action: "rewrite", request: "", style: "email" },
  { label: "Rewrite as message", action: "rewrite", request: "", style: "message" },
  { label: "Make it shorter", action: "rewrite", request: "", style: "shorter" },
  { label: "Translate", action: "translate", request: "" },
  { label: "Fix the code", action: "explain", request: "Fix any mistakes in the selected code. Return only the corrected code." },
];

function modeFor(action: ActionId | null): PanelMode | null {
  switch (action) {
    case "calendar": case "guide": case "agent": return action;
    case "explain": case "summarize": case "rewrite": case "translate": return "explain";
    default: return null;
  }
}

export function PanelView() {
  const root = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  // A prompt rewrite's questions take the keyboard first; otherwise the command bar does.
  const focusInput = () => (document.getElementById("prompt-answer-0") ?? input.current)?.focus();
  const surface = useSurface(root, { onEnter: focusInput });
  const [capture, setCapture] = useState<Capture | null>(null);
  const [request, setRequest] = useState("");
  const [mode, setMode] = useState<PanelMode | null>(null);
  const [showCommands, setShowCommands] = useState(false);
  const [response, setResponse] = useState<Outcome | null>(null);
  const [partial, setPartial] = useState("");
  // The action and style behind the current result, for the style chips.
  const [chosen, setChosen] = useState<ActionId | null>(null);
  const [style, setStyle] = useState<Style | null>(null);
  const [summarizing, setSummarizing] = useState(false);
  const [unsaved, setUnsaved] = useState<Results | null>(null);
  const [showUnsaved, setShowUnsaved] = useState(false);
  const [retrying, setRetrying] = useState(false);
  const [undoable, setUndoable] = useState(false);
  const [revision, setRevision] = useState(0);
  const [loading, setLoading] = useState(false);
  const [message, setMessage] = useState("");
  const [pressing, setPressing] = useState(false);
  const [pressed, setPressed] = useState(false);
  const [progress, setProgress] = useState<Record<number, Progress>>({});
  const [toolState, setToolState] = useState<"pending" | "running" | "finished">("pending");
  // A question asked out loud: what the microphone is doing, and what was heard.
  const [voice, setVoice] = useState<VoiceState>("idle");
  const [heard, setHeard] = useState("");
  const activeSession = useRef(0);
  const automatic = useRef(0);
  const manuallyChosen = useRef(0);
  const ticket = useRef(0);

  function receive(next: Capture) {
    if (next.session < activeSession.current) return;
    if (next.session > activeSession.current) {
      activeSession.current = next.session;
      ticket.current++;
      setRequest("");
      setShowCommands(false);
      setMode(next.mode === "guide" ? "guide" : modeFor(next.chosen) ??
        (next.mode === "selection" || next.suggestion === "rewrite" || next.suggestion === "highlight" || next.suggestion === "draft" ? "explain"
          : next.suggestion === "review_event" ? "calendar" : null));
      setResponse(next.outcome);
      setChosen(next.chosen);
      setStyle(next.style);
      setSummarizing(false);
      if (next.outcome) {
        automatic.current = next.session;
        setRevision(value => value + 1);
      }
      setPartial("");
      setUnsaved(null);
      setShowUnsaved(false);
      setRetrying(false);
      void commands.pendingBatch().then(results => {
        if (activeSession.current === next.session) setUnsaved(results);
      }).catch(() => {});
      setLoading(false);
      setProgress({});
      setToolState("pending");
      setPressed(false);
      setPressing(false);
      setVoice("idle");
      setHeard("");
    } else if (next.automatic_calendar && next.outcome?.kind === "calendar" && manuallyChosen.current !== next.session) {
      automatic.current = next.session;
      setMode("calendar");
      setResponse(next.outcome);
    }
    setCapture(next);
    setMessage(next.message);
  }

  useEvent("capture", receive, () => {
    void commands.currentCapture().then(current => { if (current) receive(current); })
      .catch(error => setMessage(errorText(error)));
  });
  useEvent("agent-progress", payload => {
    if (payload.session === activeSession.current) setProgress(current => ({ ...current, [payload.index]: payload }));
  });
  useEvent("answer-stream", delta => {
    if (delta.session !== activeSession.current || delta.request_id !== ticket.current) return;
    setPartial(current => delta.offset === 0 ? delta.text : current.slice(0, delta.offset) + delta.text);
  });

  // Rust sends the transcript once Whisper is done; it is asked like typed text,
  // and the model picks the action unless a mode button is already chosen.
  useEvent("voice", payload => {
    if (payload.session !== activeSession.current) return;
    setVoice(payload.state);
    if (payload.state !== "heard" || !payload.text) return;
    setHeard(payload.text);
    setRequest(payload.text);
    void process(payload.session, payload.text, mode);
  });

  async function process(session: number, text: string, action: ActionId | null, picked: Style | null = null,
    answers: PromptAnswer[] | null = null) {
    manuallyChosen.current = session;
    const run = ++ticket.current;
    setLoading(true);
    setChosen(action);
    setStyle(picked);
    setSummarizing(action === "summarize" && !text.trim());
    setResponse(null);
    setPartial("");
    setMessage("");
    setProgress({});
    setToolState("pending");
    try {
      const result = await commands.process(session, text, action, run, picked, answers);
      if (ticket.current !== run) return;
      if (result.kind === "summary") {
        setChosen("summarize");
        setStyle(result.style);
      } else if (result.kind === "answer" && result.style) {
        setChosen("rewrite");
        setStyle(result.style);
      } else if (result.kind === "questions") {
        setChosen("rewrite");
        setStyle("prompt");
      }
      setResponse(result);
      setRevision(value => value + 1);
    } catch (error) {
      if (ticket.current === run) setMessage(errorText(error));
    } finally {
      if (ticket.current === run) setLoading(false);
    }
  }

  // Selections, snipped areas and meeting text get a first answer right away.
  useEffect(() => {
    if (!capture?.ready || capture.message || capture.calendar_pending || !surface.shown
        || automatic.current === capture.session || manuallyChosen.current === capture.session) return;
    const calendar = capture.suggestion === "review_event";
    if (calendar || capture.mode === "selection" || capture.mode === "snip") {
      automatic.current = capture.session;
      void process(capture.session, "", calendar ? "calendar" : capture.offers.find(offer => capture.mode !== "selection" || offer.action !== "calendar")?.action ?? "explain");
    }
  }, [capture, surface.shown]);

  useEffect(() => {
    if (surface.shown && capture?.ready && !capture.automatic_calendar) focusInput();
  }, [capture?.session, surface.shown]);

  function submit() {
    if (!capture?.ready || loading) return;
    if (request.trim() || mode === "calendar" || (mode === "explain" && capture.selection)) {
      void process(capture.session, request, mode);
    }
  }

  function act(run: (session: number) => Promise<unknown>) {
    if (capture) void run(capture.session).catch(error => setMessage(errorText(error)));
  }

  useEffect(() => {
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape" && capture && !event.defaultPrevented) {
        void (toolState === "running" ? commands.stopAgent(capture.session) : commands.dismiss(capture.session)).catch(() => {});
      }
    };
    window.addEventListener("keydown", escape);
    return () => window.removeEventListener("keydown", escape);
  }, [capture, toolState]);

  async function runTools(id: string) {
    if (!capture || toolState !== "pending") return;
    const session = capture.session;
    setToolState("running");
    setMessage("");
    try {
      await commands.runAgent(session, id);
      if (activeSession.current === session) setMessage("All steps finished.");
    } catch (error) {
      if (activeSession.current === session) setMessage(errorText(error));
    } finally {
      if (activeSession.current === session) setToolState("finished");
    }
  }

  async function press(id: string) {
    if (!capture || pressing || pressed) return;
    const session = capture.session;
    setPressing(true);
    setPressed(true);
    setMessage("");
    try {
      await commands.approveCursor(session, id);
      if (activeSession.current === session) setMessage("Done.");
    } catch (error) {
      if (activeSession.current === session) setMessage(errorText(error));
    } finally {
      if (activeSession.current === session) setPressing(false);
    }
  }

  useEffect(() => {
    setUndoable(!!unsaved && unsaved.undo_ms > 0 && unsaved.rows.some(row => row.status === "added"));
    if (!unsaved?.undo_ms) return;
    const timer = window.setTimeout(() => setUndoable(false), unsaved.undo_ms);
    return () => window.clearTimeout(timer);
  }, [unsaved]);

  async function finishUnsaved(undo = false) {
    if (!unsaved || retrying) return;
    const session = activeSession.current;
    setRetrying(true);
    setMessage("");
    try {
      const result = await commands.finishBatch(unsaved.id, undo);
      if (activeSession.current === session && result.kind === "results") setUnsaved(result);
    } catch (error) {
      if (activeSession.current === session) setMessage(errorText(error));
    } finally {
      if (activeSession.current === session) setRetrying(false);
    }
  }

  function chooseMode(next: PanelMode) {
    if (next === "calendar" && (response?.kind === "calendar" || capture?.calendar_pending && !request.trim())) return;
    if (capture) manuallyChosen.current = capture.session;
    setMode(next);
    setMessage("");
    if (next === "calendar" && capture) {
      if (request.trim() || capture.mode === "selection" || capture.mode === "snip") {
        void process(capture.session, request, next);
      } else {
        setResponse({ kind: "calendar", drafts: [], preferred_calendar: "", lines: [] });
        setRevision(value => value + 1);
      }
    } else {
      setResponse(null);
      input.current?.focus();
    }
  }

  const ready = capture?.ready ?? false;
  const working = loading || pressing || toolState === "running";
  const pressPreview = response?.kind === "press" ? response.preview
    : !mode && !response && !loading && !pressed ? capture?.activation : null;
  const probing = capture?.calendar_pending && manuallyChosen.current !== capture.session;
  const reviewing = response?.kind === "calendar";
  const snapRewrite = capture?.mode === "snip" && capture.offers.some(offer => offer.action === "rewrite")
    && (!reviewing || showCommands);
  const draggable = reviewing || capture?.mode !== "cursor" || undefined;
  return <div ref={root} className="frame">
    <main className="surface panel" data-state={surface.state} style={surface.style}
      data-wide={reviewing || undefined}>
      <header className="titlebar" data-tauri-drag-region={draggable}>
        <span className="brand-icon"><PaperPlane size={16} /></span>
        <h1 data-tauri-drag-region={draggable}>Clickiee</h1>
        {!!capture?.redactions && <span className="privacy" title="Passwords, keys and tokens are hidden before anything is read.">
          <ShieldCheck size={14} />{capture.redactions} hidden for privacy</span>}
        {reviewing ? <button className="text-button" aria-expanded={showCommands}
          onClick={() => setShowCommands(open => !open)}>Other actions</button> :
          <><CursorSwitch label="Cursor" /><OpenHotkeySwitch label="Alt+Shift+C" /></>}
        <button className="icon-button" title="Settings" aria-label="Settings" onClick={() => void commands.openSettings().catch(() => {})}><Settings2 size={17} /></button>
        <button className="icon-button" title="Close (Esc)" aria-label="Close" onClick={() => act(commands.dismiss)}><X size={18} /></button>
      </header>
      {(!reviewing || showCommands) && <CommandBar input={input} request={request} mode={mode} disabled={!ready || working}
        voice={voice} onRequest={setRequest} onSubmit={submit} onMode={chooseMode}
        onStopVoice={() => void commands.stopListening(activeSession.current).catch(() => {})} />}
      <div className="content">
        {unsaved && !showUnsaved && <UnsavedNotice onOpen={() => setShowUnsaved(true)} />}
        {probing && !reviewing && !loading && <p className="loading" role="status"><i /> Checking the selection on this computer…</p>}
        {voice === "transcribing" && <p className="loading" role="status"><i /> Turning your question into text on this computer&hellip;</p>}
        {heard && voice === "heard" && <p className="voice-heard panel-content" role="status"><Mic size={13} aria-hidden="true" /> Heard: “{heard}”</p>}
        {loading && !partial && <p className="loading" role="status"><i /> Thinking on this computer&hellip;</p>}
        {loading && partial && (summarizing
          ? <div className="panel-content"><StreamingSummary text={partial} /></div>
          : <p className="answer panel-content streaming">{partial}<i className="caret" aria-hidden="true" /></p>)}
        {message && <p className="message panel-content reveal" role="status">{message}</p>}
        {pressPreview && <PressReview preview={pressPreview} busy={pressing} onApprove={() => void press(pressPreview.id)} />}
        {unsaved && showUnsaved && <SavedEvents results={unsaved} retrying={retrying} undoable={undoable}
          onRetry={() => void finishUnsaved()} onUndo={() => void finishUnsaved(true)} onError={setMessage}
          onDone={() => {
            setShowUnsaved(false);
            if (!unsaved.rows.some(row => row.status === "retry")) {
              setUnsaved(null);
              const session = activeSession.current;
              void commands.pendingBatch().then(results => {
                if (activeSession.current === session) setUnsaved(results);
              }).catch(() => {});
            }
          }} />}
        {ready && ((mode === "explain" && capture?.selection) || snapRewrite) && <div className="panel-content preset-list reveal">
          {presets.filter(preset => !snapRewrite || preset.style === "paraphrase").map(preset => <button className="secondary" key={preset.label} onClick={() => {
            if (snapRewrite) setMode("explain");
            setRequest(preset.label);
            if (capture) void process(capture.session, preset.request, preset.action, preset.style ?? null);
          }}>{preset.label}</button>)}
        </div>}
        {ready && capture && stylesFor(chosen).length > 0 && (loading ? summarizing || chosen === "rewrite" : response?.kind === "answer" || response?.kind === "summary") &&
          <div className="panel-content"><StyleChips action={chosen} active={style} disabled={loading || working}
            onPick={next => void process(capture.session, "", chosen, next)} /></div>}
        {response?.kind === "summary" && <SummaryResult digest={response.digest}
          onCopy={() => act(session => commands.useAnswer(session, false).then(() => setMessage("Copied.")))} />}
        {response?.kind === "questions" && capture && <PromptQuestions key={capture.session + "-" + revision}
          questions={response.questions} original={response.original} busy={loading}
          onSubmit={answers => void process(capture.session, "", "rewrite", "prompt", answers)} />}
        {response?.kind === "answer" && <AnswerView text={response.text} replace={response.replace} original={response.original} label={rewriteLabel(response.style)}
          onCopy={() => act(session => commands.useAnswer(session, false).then(() => setMessage("Copied.")))}
          onReplace={() => act(session => commands.useAnswer(session, true))} />}
        {response?.kind === "calendar" && capture && <CalendarReview key={capture.session + "-" + revision} drafts={response.drafts} preferred={response.preferred_calendar}
          lines={response.lines} page={response.page} zone={capture.time_zone} session={capture.session} snip={capture.mode === "snip"}
          extracting={!!probing} warnings={capture.scan_warnings}
          autoFocus={surface.shown && capture.automatic_calendar && manuallyChosen.current !== capture.session} />}
        {response?.kind === "guide" && <p className="muted reveal">Walkthrough started: {response.steps.length} {response.steps.length === 1 ? "step" : "steps"}. Follow the card beside each highlight.</p>}
        {response?.kind === "agent" && <ToolPlanReview steps={response.plan.steps} progress={progress} state={toolState}
          onRun={() => void runTools(response.id)} onStop={() => act(commands.stopAgent)} />}
      </div>
      <footer className="statusbar"><span className="local-dot" /> Runs on this computer <span className="status-escape"><kbd>Esc</kbd> Close</span></footer>
    </main>
  </div>;
}
