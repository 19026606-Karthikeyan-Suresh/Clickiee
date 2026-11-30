import { CalendarPlus, Compass, CornerDownLeft, Sparkles, Workflow } from "lucide-react";
import type { FormEvent, RefObject } from "react";
import type { ActionId } from "../../ipc/types";

/** The four things the panel can do with a typed request, in plain words. */
export const modes = [
  { action: "calendar", label: "Add to calendar", icon: CalendarPlus, hint: "Which event should I add?" },
  { action: "explain", label: "Ask or rewrite", icon: Sparkles, hint: "Ask about this, or say how to rewrite it…" },
  { action: "guide", label: "Show me how", icon: Compass, hint: "What do you want to do in this app?" },
  { action: "agent", label: "Use my tools", icon: Workflow, hint: "What should your connected tools do?" },
] as const satisfies readonly { action: ActionId; label: string; icon: unknown; hint: string }[];

export type PanelMode = (typeof modes)[number]["action"];

export function CommandBar({ input, request, mode, disabled, onRequest, onSubmit, onMode }: {
  input: RefObject<HTMLInputElement | null>;
  request: string;
  mode: PanelMode | null;
  disabled: boolean;
  onRequest: (value: string) => void;
  onSubmit: () => void;
  onMode: (mode: PanelMode) => void;
}) {
  const hint = modes.find(item => item.action === mode)?.hint ?? "Ask anything about this…";
  function submit(event: FormEvent) {
    event.preventDefault();
    onSubmit();
  }
  return <>
    <form className="command" onSubmit={submit}>
      <input ref={input} value={request} onChange={event => onRequest(event.target.value)} disabled={disabled}
        aria-label={hint} placeholder={hint} />
      <button type="submit" title="Go (Enter)" aria-label="Go" disabled={disabled}><CornerDownLeft size={17} /></button>
    </form>
    <nav className="mode-nav" aria-label="What Clickiee should do">
      {modes.map(({ action, label, icon: Icon }) => <button key={action} disabled={disabled}
        aria-pressed={mode === action} onClick={() => onMode(action)}>
        <Icon size={15} /> {label}
      </button>)}
    </nav>
  </>;
}
