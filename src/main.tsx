import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ArrowDownLeft, ArrowLeft, ArrowRight, CalendarDays, Check, Compass, Copy, CornerDownLeft, Settings2, ShieldCheck, Sparkles, Workflow, X } from "lucide-react";
import { useEffect, useRef, useState, type FormEvent } from "react";
import { createRoot } from "react-dom/client";
import { CalendarPreview, type Results } from "./CalendarPreview";
import { OverlayView } from "./Overlay";
import { SettingsView } from "./Settings";
import { errorText, type Capture, type Intent, type Progress, type Response } from "./types";
import "./styles.css";

const views = [
  { intent: "calendar", label: "Schedule", icon: CalendarDays },
  { intent: "answer", label: "Rewrite", icon: Sparkles },
  { intent: "guide", label: "Guide", icon: Compass },
  { intent: "agent", label: "Agent", icon: Workflow },
] as const;

const presets = ["Polish", "Shorten", "Translate", "Fix code"];

function Popover() {
  const [capture, setCapture] = useState<Capture | null>(null);
  const [request, setRequest] = useState("");
  const [intent, setIntent] = useState<Intent | null>(null);
  const [response, setResponse] = useState<Response | null>(null);
  const [partialAnswer, setPartialAnswer] = useState("");
  const [pending, setPending] = useState<Results | null>(null);
  const [showPending, setShowPending] = useState(false);
  const [retrying, setRetrying] = useState(false);
  const [pendingUndo, setPendingUndo] = useState(false);
  const [revision, setRevision] = useState(0);
  const [loading, setLoading] = useState(false);
  const [message, setMessage] = useState("");
  const [activationUsed, setActivationUsed] = useState(false);
  const [activating, setActivating] = useState(false);
  const [step, setStep] = useState(0);
  const [progress, setProgress] = useState<Record<number, Progress>>({});
  const [agentState, setAgentState] = useState<"pending" | "running" | "finished">("pending");
  const input = useRef<HTMLInputElement>(null);
  const activeSession = useRef(0);
  const auto = useRef(0);
  const ticket = useRef(0);

  useEffect(() => {
    let live = true;
    const receive = (next: Capture) => {
      if (!live || next.session < activeSession.current) return;
      if (next.session > activeSession.current) {
        activeSession.current = next.session;
        ticket.current++;
        setRequest("");
        setIntent(next.mode === "guide" ? "guide" :
          next.suggestion === "rewrite" ? "answer" :
          next.suggestion === "review_event" ? "calendar" : null);
        setResponse(null);
        setPartialAnswer("");
        setPending(null);
        setShowPending(false);
        setRetrying(false);
        void invoke<Results | null>("pending_batch").then(results => {
          if (live && activeSession.current === next.session) setPending(results);
        }).catch(() => {});
        setLoading(false);
        setStep(0);
        setProgress({});
        setAgentState("pending");
        setActivationUsed(false);
        setActivating(false);
        input.current?.focus();
      }
      setCapture(next);
      setMessage(next.message);
    };
    const subscriptions = [
      listen<Capture>("capture", ({ payload }) => receive(payload)),
      listen<[number, number]>("guide-index", ({ payload }) => {
        if (live && payload[0] === activeSession.current) setStep(payload[1]);
      }),
      listen<Progress>("agent-progress", ({ payload }) => {
        if (live && payload.session === activeSession.current) setProgress(current => ({ ...current, [payload.index]: payload }));
      }),
      listen<[number, number, string]>("answer-stream", ({ payload }) => {
        if (live && payload[0] === activeSession.current && payload[1] === ticket.current) setPartialAnswer(payload[2]);
      }),
    ];
    void Promise.all(subscriptions).then(() => invoke<Capture | null>("current_capture"))
      .then(current => { if (current) receive(current); })
      .catch(error => { if (live) setMessage(errorText(error)); });
    return () => { live = false; for (const off of subscriptions) void off.then(unlisten => unlisten()); };
  }, []);

  async function process(session: number, text: string, selectedIntent: Intent | null) {
    const run = ++ticket.current;
    setLoading(true);
    setResponse(null);
    setPartialAnswer("");
    setMessage("");
    setStep(0);
    setProgress({});
    setAgentState("pending");
    try {
      const result = await invoke<Response>("process", { session, request: text, intent: selectedIntent, requestId: run });
      if (ticket.current !== run) return;
      setResponse(result);
      setRevision(value => value + 1);
    } catch (error) {
      if (ticket.current === run) setMessage(errorText(error));
    } finally {
      if (ticket.current === run) setLoading(false);
    }
  }

  useEffect(() => {
    const calendar = capture?.suggestion === "review_event";
    if (capture?.ready && !capture.message && (calendar || capture.mode === "selection" || capture.mode === "snip") && auto.current !== capture.session) {
      auto.current = capture.session;
      void process(capture.session, "", calendar ? "calendar" : null);
    }
  }, [capture]);

  useEffect(() => {
    if (capture?.ready && !loading) input.current?.focus();
  }, [capture?.session, capture?.ready, loading]);

  function submit(event: FormEvent) {
    event.preventDefault();
    if (capture?.ready && !loading && (request.trim() || intent === "calendar" || (intent === "answer" && capture.selection))) {
      void process(capture.session, request, intent);
    }
  }

  function invokeAction(command: string, args: Record<string, unknown> = {}) {
    if (capture) void invoke(command, { session: capture.session, ...args }).catch(error => setMessage(errorText(error)));
  }

  useEffect(() => {
    const esc = (event: KeyboardEvent) => {
      if (event.key === "Escape" && capture && !event.defaultPrevented) {
        void invoke(agentState === "running" ? "stop_agent" : "dismiss", { session: capture.session }).catch(() => {});
      }
    };
    window.addEventListener("keydown", esc);
    return () => window.removeEventListener("keydown", esc);
  }, [capture, agentState]);

  async function runAgent(id: string) {
    if (!capture || agentState !== "pending") return;
    const session = capture.session;
    setAgentState("running");
    setMessage("");
    try {
      await invoke("run_agent", { session, id });
      if (activeSession.current === session) setMessage("Approved actions completed.");
    } catch (error) {
      if (activeSession.current === session) setMessage(errorText(error));
    } finally {
      if (activeSession.current === session) setAgentState("finished");
    }
  }

  async function activate() {
    if (!capture?.activation || activating || activationUsed) return;
    const { session, activation } = capture;
    setActivating(true);
    setActivationUsed(true);
    setMessage("");
    try {
      await invoke("approve_cursor", { session, id: activation.id });
      if (activeSession.current === session) setMessage("The approved action completed.");
    } catch (error) {
      if (activeSession.current === session) setMessage(errorText(error));
    } finally {
      if (activeSession.current === session) setActivating(false);
    }
  }

  useEffect(() => {
    setPendingUndo(!!pending && pending.undo_ms > 0 && pending.rows.some(row => row.status === "added"));
    if (!pending?.undo_ms) return;
    const timer = window.setTimeout(() => setPendingUndo(false), pending.undo_ms);
    return () => window.clearTimeout(timer);
  }, [pending]);

  async function retryCalendar(undo = false) {
    if (!pending || retrying) return;
    const session = activeSession.current;
    setRetrying(true);
    setMessage("");
    try {
      const result = await invoke<Results>("finish_batch", { id: pending.id, undo });
      if (activeSession.current === session) setPending(result);
    } catch (error) {
      if (activeSession.current === session) setMessage(errorText(error));
    } finally {
      if (activeSession.current === session) setRetrying(false);
    }
  }

  const ready = capture?.ready ?? false;
  const working = loading || activating || agentState === "running";
  const nativePreview = !intent && !response && !loading && !activationUsed ? capture?.activation : null;
  const draggable = capture?.mode !== "cursor" || undefined;
  return <main className="popover">
    <header className="titlebar" data-tauri-drag-region={draggable}>
      <span className="brand-icon"><ArrowDownLeft size={16} strokeWidth={2.5} /></span>
      <h1 data-tauri-drag-region={draggable}>Clickiee</h1>
      {!!capture?.redactions && <span className="privacy"><ShieldCheck size={14} />{capture.redactions} redacted</span>}
      <button className="icon-button" title="Settings" aria-label="Settings" onClick={() => invokeAction("open_settings")}><Settings2 size={17} /></button>
      <button className="icon-button" title="Close" aria-label="Close" onClick={() => invokeAction("dismiss")}><X size={18} /></button>
    </header>
    <form className="command" onSubmit={submit}>
      <input ref={input} value={request} onChange={e => setRequest(e.target.value)} disabled={!ready || working}
        aria-label="Ask or instruct about this" placeholder={intent === "guide" ? "What do you want to do on screen?" : "Ask or instruct about this…"} />
      <button type="submit" title="Submit" aria-label="Submit" disabled={!ready || working}><CornerDownLeft size={17} /></button>
    </form>
    <nav className="mode-nav" aria-label="Actions">
      {views.map(({ intent: mode, label, icon: Icon }) => <button key={mode} disabled={!ready || working}
        aria-pressed={(intent ?? response?.kind) === mode} onClick={() => {
          setIntent(mode); setMessage("");
          if (mode === "calendar" && capture) {
            if (request.trim() || capture.mode === "selection" || capture.mode === "snip") {
              void process(capture.session, request, mode);
            } else {
              setResponse({ kind: "calendar", drafts: [], preferred_calendar: "", lines: [] });
              setRevision(value => value + 1);
            }
          } else { setResponse(null); input.current?.focus(); }
        }}><Icon size={15} /> {label}</button>)}
    </nav>
    <div className="content">
      {pending && !showPending && <div className="panel-content">
        <button className="secondary" onClick={() => setShowPending(true)}>Pending saves</button>
      </div>}
      {loading && <p className="loading" role="status"><i /> Working locally…</p>}
      {loading && partialAnswer && <p className="answer panel-content">{partialAnswer}</p>}
      {message && <p className="message panel-content" role="status">{message}</p>}
      {nativePreview && <section className="panel-content">
        <h2>{nativePreview.action === "Toggle" ? "Toggle control" : "Activate control"}</h2>
        <div className="card">
          <strong>{nativePreview.control}</strong>
          <p className="muted">{nativePreview.app}{nativePreview.state ? " · " + nativePreview.state : ""}</p>
        </div>
        <div className="actions">
          <button className="primary" onClick={() => void activate()}>
            <Check size={16} /> {nativePreview.action === "Toggle" ? "Approve Toggle" : "Approve Activation"}
          </button>
        </div>
      </section>}
      {activating && <p className="loading" role="status"><i /> Running approved action…</p>}
      {pending && showPending && <section className="panel-content">
        <h2>Calendar save results</h2>
        <ul className="agent-plan">
          {pending.rows.map(row => <li className="card" key={row.key}><strong>{row.title}</strong><p className="muted">{row.message}</p>
            {row.link && <button className="text-button" onClick={() => void invoke("open_event", {
              id: pending.id, key: row.key,
            }).catch(error => setMessage(errorText(error)))}>Open in Calendar</button>}
          </li>)}
        </ul>
        <div className="actions">
          {pending.rows.some(row => row.status === "retry") && <button className="primary" disabled={retrying} onClick={() => void retryCalendar()}>{retrying ? "Retrying…" : "Retry pending"}</button>}
          {pendingUndo && <button className="secondary" disabled={retrying} onClick={() => void retryCalendar(true)}>Undo</button>}
          <button className="text-button" onClick={() => {
            setShowPending(false);
            if (!pending.rows.some(row => row.status === "retry")) {
              setPending(null);
              const session = activeSession.current;
              void invoke<Results | null>("pending_batch").then(results => {
                if (activeSession.current === session) setPending(results);
              }).catch(() => {});
            }
          }}>Done</button>
        </div>
      </section>}
      {!response && !loading && ready && intent === "answer" && <div className="panel-content preset-list">
        {presets.map(preset => <button className="secondary" key={preset} onClick={() => {
          if (preset === "Translate") { setRequest("Translate to "); input.current?.focus(); return; }
          setRequest(preset);
          if (capture) void process(capture.session, preset + " the selected text.", "answer");
        }}>{preset}</button>)}
      </div>}
      {response?.kind === "answer" && <section className="panel-content">
        <p className="answer">{response.text}</p>
        <div className="actions">
          <button className="secondary" onClick={() => {
            if (!capture) return;
            void invoke("use_answer", { session: capture.session, replace: false }).then(() => setMessage("Copied.")).catch(error => setMessage(errorText(error)));
          }}><Copy size={15} /> Copy</button>
          {response.replace && <button className="primary" onClick={() => invokeAction("use_answer", { replace: true })}>Replace Selection</button>}
        </div>
      </section>}
      {response?.kind === "calendar" && capture && <CalendarPreview key={revision} drafts={response.drafts} preferred={response.preferred_calendar}
        lines={response.lines} zone={capture.time_zone} session={capture.session} snip={capture.mode === "snip"} />}
      {response?.kind === "guide" && <section className="panel-content guide-panel">
        <p className="muted">{step < response.steps.length ? "Step " + (step + 1) + " of " + response.steps.length : "Guide complete"}</p>
        <h2>{response.steps[step]?.instruction ?? "You’ve reached the end of the guide."}</h2>
        <div className="actions">
          <button className="secondary" disabled={step <= 0} onClick={() => invokeAction("guide_step", { delta: -1 })}><ArrowLeft size={15} /> Previous</button>
          <button className="secondary" disabled={step >= response.steps.length} onClick={() => invokeAction("guide_step", { delta: 1 })}>Next <ArrowRight size={15} /></button>
          <button className="text-button" onClick={() => invokeAction("dismiss")}>Exit guide</button>
        </div>
      </section>}
      {response?.kind === "agent" && <section className="panel-content">
        <h2>Review proposed actions</h2>
        <ol className="agent-plan">
          {response.plan.steps.map((call, index) => <li className="card" key={index}>
            <div className="section-heading"><span>{index + 1}</span><strong>{call.server} / {call.tool}</strong></div>
            <pre>{JSON.stringify(call.arguments, null, 2)}</pre>
            {progress[index] && <p className="muted">{progress[index].state}{progress[index].message && " · " + progress[index].message}</p>}
          </li>)}
        </ol>
        <div className="actions">
          {agentState === "pending" && <button className="primary" onClick={() => void runAgent(response.id)}><Check size={16} /> Approve &amp; Run</button>}
          {agentState === "running" && <button className="secondary" onClick={() => invokeAction("stop_agent")}>Stop <kbd>Esc</kbd></button>}
        </div>
      </section>}
    </div>
    <footer className="statusbar"><span className="local-dot" /> Local Ollama <span className="status-escape"><kbd>Esc</kbd> Close</span></footer>
  </main>;
}

const view = new URLSearchParams(location.search).get("view");
document.body.dataset.view = view ?? "popover";
createRoot(document.getElementById("root")!).render(view === "overlay" ? <OverlayView /> : view === "settings" ? <SettingsView /> : <Popover />);
