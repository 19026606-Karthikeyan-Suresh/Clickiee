// Result views inside the panel. Each one explains, in plain words, what
// will happen and offers one clear decision.

import { ArrowLeft, ArrowRight, Check, ChevronRight, Copy, ExternalLink, Square } from "lucide-react";
import { RewriteText } from "../RewriteText";
import { SummaryView } from "../SummaryView";
import { commands } from "../../ipc/commands";
import { errorText, type Activation, type Call, type Digest, type Progress, type Results, type Step } from "../../ipc/types";

export function AnswerView({ text, replace, original, label, onCopy, onReplace }: {
  text: string; replace: boolean; original: string | null; label?: string; onCopy: () => void; onReplace: () => void;
}) {
  return <section className="panel-content reveal">
    {original ? <RewriteText original={original} suggestion={text} label={label} /> : <p className="answer">{text}</p>}
    <div className="actions">
      {replace && <button className="primary" onClick={onReplace}><Check size={15} /> Replace my text</button>}
      <button className={replace ? "secondary" : "primary"} onClick={onCopy}><Copy size={15} /> Copy</button>
    </div>
  </section>;
}

export function SummaryResult({ digest, onCopy }: { digest: Digest; onCopy: () => void }) {
  return <section className="panel-content reveal">
    <SummaryView digest={digest} />
    <div className="actions">
      <button className="primary" onClick={onCopy}><Copy size={15} /> Copy</button>
    </div>
  </section>;
}

export function PressReview({ preview, busy, onApprove }: { preview: Activation; busy: boolean; onApprove: () => void }) {
  const verb = preview.state === "On" ? "Turn off" : preview.state === "Off" ? "Turn on" : "Press";
  return <section className="panel-content reveal">
    <h2>{verb} &ldquo;{preview.control}&rdquo;?</h2>
    <p className="muted">In {preview.app}. Clickiee checks it&rsquo;s still the same control before it acts.</p>
    <div className="actions">
      <button className="primary" disabled={busy} onClick={onApprove}><Check size={16} /> {busy ? "Working…" : verb + " it"}</button>
    </div>
  </section>;
}

export function GuideView({ steps, step, onStep, onExit }: {
  steps: Step[]; step: number; onStep: (delta: number) => void; onExit: () => void;
}) {
  const done = step >= steps.length;
  return <section className="panel-content guide-panel reveal">
    <p className="muted">{done ? "All done" : "Step " + (step + 1) + " of " + steps.length}</p>
    <h2 key={step} className="reveal">{steps[step]?.instruction ?? "That’s every step."}</h2>
    <p className="muted">Click the highlighted spot yourself; Clickiee moves on when you do.</p>
    <div className="actions">
      <button className="secondary" disabled={step <= 0} onClick={() => onStep(-1)}><ArrowLeft size={15} /> Back</button>
      <button className="secondary" disabled={done} onClick={() => onStep(1)}>Skip <ArrowRight size={15} /></button>
      <button className="text-button" onClick={onExit}>Stop guiding</button>
    </div>
  </section>;
}

const humanize = (name: string) => name.replace(/[_-]+/g, " ").replace(/([a-z])([A-Z])/g, "$1 $2").toLowerCase();
const progressLabel: Record<Progress["state"], string> = { running: "Running…", done: "Done", failed: "Didn’t work", cancelled: "Stopped" };

export function ToolPlanReview({ steps, progress, state, onRun, onStop }: {
  steps: Call[]; progress: Record<number, Progress>; state: "pending" | "running" | "finished";
  onRun: () => void; onStop: () => void;
}) {
  return <section className="panel-content reveal">
    <h2>Here&rsquo;s what your tools will do</h2>
    <p className="muted">Nothing runs until you say so. Press Esc to stop at any point.</p>
    <ol className="agent-plan">
      {steps.map((call, index) => <li className="card" key={index} data-state={progress[index]?.state}>
        <div className="section-heading">
          <span className="step-number">{index + 1}</span>
          <strong>{humanize(call.tool)}</strong>
          <span className="muted">with {humanize(call.server)}</span>
        </div>
        <details><summary>Details</summary><pre>{JSON.stringify(call.arguments, null, 2)}</pre></details>
        {progress[index] && <p className="muted">{progressLabel[progress[index].state]}{progress[index].message && " · " + progress[index].message}</p>}
      </li>)}
    </ol>
    <div className="actions">
      {state === "pending" && <button className="primary" onClick={onRun}><Check size={16} /> Run these steps</button>}
      {state === "running" && <button className="secondary" onClick={onStop}><Square size={13} /> Stop <kbd>Esc</kbd></button>}
    </div>
  </section>;
}

export function SavedEvents({ results, retrying, undoable, onRetry, onUndo, onDone, onError }: {
  results: Results; retrying: boolean; undoable: boolean;
  onRetry: () => void; onUndo: () => void; onDone: () => void; onError: (message: string) => void;
}) {
  return <section className="panel-content reveal">
    <h2>Calendar updates</h2>
    <ul className="agent-plan">
      {results.rows.map(row => <li className="card" key={row.key}><strong>{row.title}</strong><p className="muted">{row.message}</p>
        {row.link && <button className="text-button" onClick={() => void commands.openEvent(results.id, row.key)
          .catch(error => onError(errorText(error)))}><ExternalLink size={13} /> Open in calendar</button>}
      </li>)}
    </ul>
    <div className="actions">
      {results.rows.some(row => row.status === "retry") && <button className="primary" disabled={retrying} onClick={onRetry}>{retrying ? "Trying again…" : "Try saving again"}</button>}
      {undoable && <button className="secondary" disabled={retrying} onClick={onUndo}>Undo</button>}
      <button className="text-button" onClick={onDone}>Done</button>
    </div>
  </section>;
}

export function UnsavedNotice({ onOpen }: { onOpen: () => void }) {
  return <div className="panel-content">
    <button className="notice-row" onClick={onOpen}>Some calendar events weren&rsquo;t saved yet <ChevronRight size={15} /></button>
  </div>;
}
