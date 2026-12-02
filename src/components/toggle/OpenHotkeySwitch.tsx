// An on/off switch for the Alt+Shift+C shortcut (open the current suggestion,
// or focus the card), used in the panel and Settings.

import { useOpenHotkey } from "./useOpenHotkey";
import "./toggle.css";

export function OpenHotkeySwitch({ label = "Alt+Shift+C", compact = false, onError }: {
  label?: string; compact?: boolean; onError?: (message: string) => void;
}) {
  const { on, pending, toggle } = useOpenHotkey(onError);
  return <button type="button" role="switch" aria-checked={on} aria-busy={pending}
    className={`cursor-switch${compact ? " compact" : ""}`} data-on={on} data-pending={pending}
    title={`Alt+Shift+C opens the current suggestion: ${on ? "on" : "off"}`} onClick={toggle}>
    <span className="track" aria-hidden="true"><span className="thumb" /></span>
    <span className="switch-label">{label}</span>
  </button>;
}
