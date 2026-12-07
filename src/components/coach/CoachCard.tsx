// The walkthrough's instruction card. It sits beside the highlighted control
// and never takes focus, so the app being guided stays in front.

import { ArrowLeft, ArrowRight, Check, Pause, Play, RotateCcw, Square, X } from "lucide-react";
import type { CoachPayload, WalkCommand } from "../../ipc/types";
import { PaperPlane } from "../cursor/PaperPlane";
import "./coach.css";

export function CoachCard({ payload, onCommand }: { payload: CoachPayload; onCommand: (command: WalkCommand) => void }) {
  const { state } = payload;
  const done = state.phase === "completed";
  const paused = state.phase === "paused";
  const failed = state.phase === "error_recovery";
  const working = state.phase === "capturing_or_analyzing" || state.phase === "advancing";
  const canPause = state.phase === "step_active" || state.phase === "waiting_for_user_action" || state.phase === "capturing_or_analyzing";
  const message = state.recovery?.kind === "failed" ? state.recovery.message : state.status;
  const step = state.count > 0 ? "Step " + Math.min(state.index + 1, state.count) + " of " + state.count : "Walkthrough";

  return <div className="coach reveal" role="dialog" aria-label="Walkthrough">
    <header className="coach-heading">
      <PaperPlane size={14} />
      <span className="coach-step">{done ? "Done" : step}</span>
      {!done && <button className="icon-button coach-close" title="Stop the walkthrough" aria-label="Stop the walkthrough"
        onClick={() => onCommand("stop")}><X size={15} /></button>}
    </header>
    {!done && <p key={state.index} className="coach-instruction reveal">{state.instruction || "Getting ready…"}</p>}
    {done && <p className="coach-instruction reveal">{state.proven
      ? "Done. “" + state.label + "” changed."
      : "That was the last step. I can't tell whether it worked."}</p>}
    {state.detail && !done && <p className="coach-detail muted">{state.detail}</p>}
    {state.hint && !done && <p className="coach-hint">{state.hint}</p>}
    <p className="coach-status muted" role="status" aria-live="polite" data-working={working || undefined}>
      {done ? "Replay it any time while the app is open." : message}
    </p>
    <div className="coach-actions">
      {done ? <>
        {!state.proven && <button className="primary" disabled={!state.can_continue} onClick={() => onCommand("continue")}><ArrowRight size={14} /> Keep going</button>}
        <button className="secondary" disabled={!state.can_replay} onClick={() => onCommand("replay")}><RotateCcw size={14} /> Replay</button>
        <button className={state.proven ? "primary" : "secondary"} onClick={() => onCommand("stop")}><Check size={14} /> Close</button>
      </> : <>
        <button className="secondary" disabled={!state.can_back} onClick={() => onCommand("back")}><ArrowLeft size={14} /> Back</button>
        {failed && <button className="primary" disabled={!state.can_retry} onClick={() => onCommand("retry")}><RotateCcw size={14} /> Retry</button>}
        <button className="secondary" disabled={!state.can_next} onClick={() => onCommand("next")}>
          Skip <ArrowRight size={14} />
        </button>
        {paused
          ? <button className="primary" onClick={() => onCommand("resume")}><Play size={14} /> Resume</button>
          : !failed && <button className="secondary" disabled={!canPause} onClick={() => onCommand("pause")}><Pause size={14} /> Pause</button>}
        {failed && <button className="text-button" onClick={() => onCommand("stop")}><Square size={12} /> Stop</button>}
      </>}
    </div>
  </div>;
}
