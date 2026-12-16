// The analysis card: grows out of the pointer after a snap or a peek choice,
// follows the pointer, and waits for an explicit Approve or Dismiss.

import { useEffect, useState } from "react";
import { Check, Copy, RotateCcw, ShieldCheck, X } from "lucide-react";
import type { ActionId, Card, Offer, Outcome, Style } from "../../ipc/types";
import { rewriteLabel, stylesFor } from "../../ipc/styles";
import { OfferIcon } from "../offers/OfferIcon";
import { RewriteText } from "../RewriteText";
import { StreamingSummary, SummaryView } from "../SummaryView";
import { StyleChips } from "../StyleChips";
import { PaperPlane } from "../cursor/PaperPlane";
import "./card.css";

/** Placeholder until the first words arrive. A slow start almost always means
 *  the local model is still loading into memory, so say that. */
function Waiting() {
  const [slow, setSlow] = useState(false);
  useEffect(() => {
    const timer = window.setTimeout(() => setSlow(true), 1200);
    return () => window.clearTimeout(timer);
  }, []);
  return <div role="status">
    <div className="shimmer" aria-hidden="true"><i /><i /><i /></div>
    <p className="waiting">{slow ? "Loading the local model… the first answer takes a few seconds." : "Asking the local model…"}</p>
  </div>;
}

/** The primary decision for an outcome, in plain words. */
export function decision(outcome: Outcome): { label: string; kind: "copy" | "replace" | "press" | "expand" } {
  switch (outcome.kind) {
    case "answer": return outcome.replace ? { label: "Replace my text", kind: "replace" } : { label: "Copy", kind: "copy" };
    case "summary": return { label: "Copy", kind: "copy" };
    case "press": return {
      label: outcome.preview.state === "On" ? "Turn it off" : outcome.preview.state === "Off" ? "Turn it on" : "Press it",
      kind: "press",
    };
    case "calendar": return { label: "Open calendar", kind: "expand" };
    case "guide": return { label: "Show me the steps", kind: "expand" };
    case "agent": return { label: "Review the plan", kind: "expand" };
    case "questions": return { label: outcome.questions.length === 1 ? "Answer 1 question" : `Answer ${outcome.questions.length} questions`, kind: "expand" };
  }
}

function Summary({ outcome }: { outcome: Outcome }) {
  switch (outcome.kind) {
    case "answer": return outcome.original ? <RewriteText original={outcome.original} suggestion={outcome.text} label={rewriteLabel(outcome.style)} /> : <p className="card-answer">{outcome.text}</p>;
    case "summary": return <SummaryView digest={outcome.digest} />;
    case "press": return <p className="card-summary">
      Clickiee will press <strong>{outcome.preview.control}</strong> in {outcome.preview.app}, after checking it's still the same control.
    </p>;
    case "calendar": return <div className="card-summary">
      <p>{outcome.drafts.length === 1 ? "Found 1 event." : "Found " + outcome.drafts.length + " events."} Nothing is saved until you review it.</p>
      <ul className="card-list">{outcome.drafts.slice(0, 3).map((draft, i) => <li key={i}>{draft.title || "Untitled event"}</li>)}</ul>
    </div>;
    case "guide": return <p className="card-summary">{outcome.steps.length} {outcome.steps.length === 1 ? "step" : "steps"} ready.</p>;
    case "agent": return <p className="card-summary">{outcome.plan.steps.length} tool {outcome.plan.steps.length === 1 ? "step" : "steps"} planned. Nothing runs until you approve.</p>;
    case "questions": return <div className="card-summary">
      <p>A few details would make this prompt better:</p>
      <ul className="card-list">{outcome.questions.map((asked, i) => <li key={i}>{asked.question}</li>)}</ul>
    </div>;
  }
}

export function ActionCard({ card, stream, busy, message, onApprove, onCopy, onDismiss, onChoose }: {
  card: Card;
  stream: string;
  busy: boolean;
  message: string;
  onApprove: () => void;
  onCopy: () => void;
  onDismiss: () => void;
  onChoose: (action: ActionId, style?: Style) => void;
}) {
  const offer: Offer | null = card.offer;
  const outcome = card.outcome;
  const primary = outcome ? decision(outcome) : null;
  return <article className="action-card" aria-live="polite" aria-busy={card.status === "working"}>
    <header className="card-heading">
      <span className="card-mark"><PaperPlane size={15} /></span>
      <h1>{offer?.label ?? "Looking at your selection"}</h1>
      <button className="icon-button" title="Dismiss (Esc)" aria-label="Dismiss" onClick={onDismiss}><X size={16} /></button>
    </header>

    <div className="card-body">
      {card.status === "working" && (stream
        ? offer?.action === "summarize"
          ? <StreamingSummary text={stream} />
          : <p className="card-answer streaming">{stream}<i className="caret" aria-hidden="true" /></p>
        : <Waiting />)}
      {card.status === "ready" && outcome && <div className="reveal" key={card.offer?.action}><Summary outcome={outcome} /></div>}
      {card.status === "failed" && <p className="message reveal" role="alert">{card.message}</p>}
      {message && <p className="message reveal" role="status">{message}</p>}
    </div>

    {offer && (card.status === "ready" || card.status === "failed" || card.status === "working") && stylesFor(offer.action).length > 0 &&
      <div className="card-styles">
        <StyleChips action={offer.action} active={card.style} disabled={busy || card.status === "working"}
          onPick={style => onChoose(offer.action, style)} />
      </div>}

    <footer className="card-actions">
      {card.status === "ready" && primary && <button className="primary" autoFocus disabled={busy} onClick={onApprove}>
        <Check size={15} /> {busy ? "Working…" : primary.label}
      </button>}
      {card.status === "ready" && outcome?.kind === "answer" && outcome.replace && <button className="secondary" disabled={busy} onClick={onCopy}>
        <Copy size={14} /> Copy
      </button>}
      {card.status === "failed" && offer && <button className="secondary" onClick={() => onChoose(offer.action, card.style ?? undefined)}>
        <RotateCcw size={14} /> Try again
      </button>}
      <button className="text-button" onClick={onDismiss}>Not now <kbd>Esc</kbd></button>
    </footer>

    {card.others.length > 0 && <nav className="card-others" aria-label="Other suggestions">
      {card.others.slice(0, 3).map(other => <button key={other.action} className="chip" title={other.detail}
        disabled={busy || card.status === "working"} onClick={() => onChoose(other.action)}>
        <OfferIcon action={other.action} size={13} /> {other.label}
      </button>)}
    </nav>}

    {card.redactions > 0 && <p className="card-privacy"><ShieldCheck size={12} /> {card.redactions === 1 ? "1 secret was" : card.redactions + " secrets were"} hidden before reading.</p>}
  </article>;
}
