import { CalendarPlus, Compass, CornerDownLeft, Mic, Sparkles, Square, Workflow } from "lucide-react";
import type { FormEvent, RefObject } from "react";
import type { ActionId, VoiceState } from "../../ipc/types";

/** The four things the panel can do with a typed request, in plain words. */
export const modes = [
  { action: "calendar", label: "Add to calendar", icon: CalendarPlus, hint: "Which event should I add?" },
  { action: "explain", label: "Ask or rewrite", icon: Sparkles, hint: "Ask about this, or say how to rewrite it…" },
  { action: "guide", label: "Show me how", icon: Compass, hint: "What do you want to do in this app?" },
  { action: "agent", label: "Use my tools", icon: Workflow, hint: "What should your connected tools do?" },
] as const satisfies readonly { action: ActionId; label: string; icon: unknown; hint: string }[];

export type PanelMode = (typeof modes)[number]["action"];

/** What the input says while a voice question is being recorded or transcribed. */
const voiceHints: Partial<Record<VoiceState, string>> = {
  listening: "Listening\u2026 I\u2019ll stop when you pause",
  transcribing: "Transcribing on this computer\u2026",
};

export function CommandBar({ input, request, mode, disabled, voice = "idle", onRequest, onSubmit, onMode, onStopVoice }: {
  input: RefObject<HTMLInputElement | null>;
  request: string;
  mode: PanelMode | null;
  disabled: boolean;
  voice?: VoiceState;
  onRequest: (value: string) => void;
  onSubmit: () => void;
  onMode: (mode: PanelMode) => void;
  /** Stops listening and sends what was said so far. */
  onStopVoice?: () => void;
}) {
  const hint = voiceHints[voice] ?? modes.find(item => item.action === mode)?.hint ?? "Ask anything about this…";
  const hearing = voice === "listening" || voice === "transcribing";
  function submit(event: FormEvent) {
    event.preventDefault();
    onSubmit();
  }
  return <>
    <form className="command" onSubmit={submit} data-voice={hearing ? voice : undefined}>
      {hearing && <Mic className="voice-mic" size={17} aria-hidden="true" />}
      <input ref={input} value={hearing ? "" : request} onChange={event => onRequest(event.target.value)} disabled={disabled || hearing}
        aria-label={hint} placeholder={hint} />
      {voice === "listening" && onStopVoice
        ? <button type="button" title="Stop listening" aria-label="Stop listening" onClick={onStopVoice}><Square size={13} fill="currentColor" /></button>
        : <button type="submit" title="Go (Enter)" aria-label="Go" disabled={disabled || hearing}><CornerDownLeft size={17} /></button>}
    </form>
    <nav className="mode-nav" aria-label="What Clickiee should do">
      {modes.map(({ action, label, icon: Icon }) => <button key={action} disabled={disabled}
        aria-pressed={mode === action} onClick={() => onMode(action)}>
        <Icon size={15} /> {label}
      </button>)}
    </nav>
  </>;
}
