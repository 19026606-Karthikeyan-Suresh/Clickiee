// An on/off switch for cursor mode, used in the panel title bar and Settings.

import { useCursorMode } from "./useCursorMode";
import "./toggle.css";

export function CursorSwitch({ label = "Clickiee cursor", compact = false }: { label?: string; compact?: boolean }) {
  const { on, pending, toggle } = useCursorMode();
  return <button type="button" role="switch" aria-checked={on} aria-busy={pending}
    className={`cursor-switch${compact ? " compact" : ""}`} data-on={on} data-pending={pending}
    title={`Clickiee cursor: ${on ? "on" : "off"} · Alt+Shift+X`} onClick={toggle}>
    <span className="track" aria-hidden="true"><span className="thumb" /></span>
    <span className="switch-label">{label}</span>
  </button>;
}
