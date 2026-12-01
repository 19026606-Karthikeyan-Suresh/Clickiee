// An on/off switch for the Alt+Shift+C shortcut (open the current suggestion,
// or focus the card). The panel and Settings switches stay in sync through
// the `open-hotkey` event; Rust registers or releases the key and saves it.

import { useState } from "react";
import { commands } from "../../ipc/commands";
import { useEvent } from "../../ipc/events";
import { errorText } from "../../ipc/types";
import "./toggle.css";

export function OpenHotkeySwitch({ label = "Alt+Shift+C", compact = false, onError }: {
  label?: string; compact?: boolean; onError?: (message: string) => void;
}) {
  const [on, setOn] = useState(true);
  const [pending, setPending] = useState(false);

  function settle(next: boolean) {
    setOn(next);
    setPending(false);
  }

  useEvent("open-hotkey", settle, () => void commands.openHotkey().then(settle).catch(() => {}));

  function toggle() {
    if (pending) return;
    setPending(true);
    void commands.setOpenHotkey(!on).catch(error => {
      setPending(false);
      onError?.(errorText(error));
    });
  }

  return <button type="button" role="switch" aria-checked={on} aria-busy={pending}
    className={`cursor-switch${compact ? " compact" : ""}`} data-on={on} data-pending={pending}
    title={`Alt+Shift+C opens the current suggestion: ${on ? "on" : "off"}`} onClick={toggle}>
    <span className="track" aria-hidden="true"><span className="thumb" /></span>
    <span className="switch-label">{label}</span>
  </button>;
}
