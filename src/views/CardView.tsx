import { useEffect, useRef, useState } from "react";
import { ActionCard, decision } from "../components/card/ActionCard";
import { commands } from "../ipc/commands";
import { useEvent } from "../ipc/events";
import { errorText, type Card } from "../ipc/types";
import { useSurface } from "../motion/useSurface";

export function CardView() {
  const root = useRef<HTMLDivElement>(null);
  const surface = useSurface(root);
  const [card, setCard] = useState<Card | null>(null);
  const [stream, setStream] = useState("");
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const action = useRef<string | null>(null);

  function receive(next: Card) {
    const restarted = next.session !== card?.session || next.offer?.action !== action.current || next.status === "working";
    if (restarted && next.status === "working") setStream("");
    if (next.session !== card?.session) {
      setBusy(false);
      setMessage("");
    }
    action.current = next.offer?.action ?? null;
    setCard(next);
  }

  useEvent("card", receive, () => {
    void commands.currentCard().then(current => { if (current) receive(current); }).catch(() => {});
  });
  useEvent("answer-stream", delta => {
    if (!card || delta.session !== card.session || delta.request_id !== null) return;
    setStream(current => delta.offset === 0 ? delta.text : current.slice(0, delta.offset) + delta.text);
  });

  async function run(task: () => Promise<unknown>) {
    setBusy(true);
    setMessage("");
    try {
      await task();
    } catch (error) {
      setMessage(errorText(error));
    } finally {
      setBusy(false);
    }
  }

  function approve() {
    if (!card?.outcome || busy) return;
    const session = card.session;
    const outcome = card.outcome;
    switch (decision(outcome).kind) {
      case "copy": void run(() => commands.useAnswer(session, false)); break;
      case "replace": void run(() => commands.useAnswer(session, true)); break;
      case "press": if (outcome.kind === "press") void run(() => commands.approveCursor(session, outcome.preview.id)); break;
      case "expand": void run(() => commands.expand(session)); break;
    }
  }

  const dismiss = () => { if (card) void commands.dismiss(card.session).catch(() => {}); };

  // A prompt rewrite's questions need typing, which the card can't take:
  // they open in the panel. The card's button does the same if this fails.
  const expanded = useRef(0);
  useEffect(() => {
    if (card?.status !== "ready" || card.outcome?.kind !== "questions" || expanded.current === card.session) return;
    expanded.current = card.session;
    void run(() => commands.expand(card.session));
  }, [card]);

  useEffect(() => {
    const keys = (event: KeyboardEvent) => {
      if (event.key === "Escape") dismiss();
      if (event.key === "Enter" && !(event.target instanceof HTMLButtonElement)) approve();
    };
    window.addEventListener("keydown", keys);
    return () => window.removeEventListener("keydown", keys);
  });

  return <div ref={root} className="frame">
    <div className="surface" data-state={surface.state} style={surface.style}>
      {card && <ActionCard card={card} stream={stream} busy={busy} message={message}
        onApprove={approve} onDismiss={dismiss}
        onCopy={() => void run(() => commands.useAnswer(card.session, false))}
        onChoose={(next, style) => { setStream(""); void commands.cardChoose(card.session, next, style ?? null).catch(error => setMessage(errorText(error))); }} />}
    </div>
  </div>;
}
