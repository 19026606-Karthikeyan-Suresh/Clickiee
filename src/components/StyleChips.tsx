// Chips for switching a result between styles (summary or rewrite variants).

import { useRef } from "react";
import type { ActionId, Style } from "../ipc/types";
import { stylesFor } from "../ipc/styles";

export function StyleChips({ action, active, disabled, onPick }: {
  action: ActionId | null;
  active: Style | null;
  disabled: boolean;
  onPick: (style: Style) => void;
}) {
  const group = useRef<HTMLDivElement>(null);
  const choices = stylesFor(action);
  if (choices.length === 0) return null;
  const current = Math.max(0, choices.findIndex(choice => choice.style === active));

  function move(event: React.KeyboardEvent, index: number) {
    const step = event.key === "ArrowRight" || event.key === "ArrowDown" ? 1
      : event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 0;
    if (!step) return;
    event.preventDefault();
    const next = (index + step + choices.length) % choices.length;
    group.current?.querySelectorAll<HTMLButtonElement>("[role=radio]")[next]?.focus();
    if (!disabled) onPick(choices[next].style);
  }

  return <div ref={group} className="style-chips" role="radiogroup" aria-label="Style">
    {choices.map((choice, index) => <button key={choice.style} type="button" role="radio" className="chip"
      aria-checked={choice.style === active} tabIndex={index === current ? 0 : -1} disabled={disabled}
      onKeyDown={event => move(event, index)}
      onClick={() => { if (choice.style !== active) onPick(choice.style); }}>
      {choice.label}
    </button>)}
  </div>;
}
