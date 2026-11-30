// Cursor mode as every control sees it: the floating button, the panel switch
// and the Settings switch all read the same `interaction` snapshots, so they
// always agree. Turning it on takes a moment (the system cursor scheme is
// swapped), so a change stays `pending` until Rust confirms it.

import { useEffect, useRef, useState } from "react";
import { commands } from "../../ipc/commands";
import { useEvent } from "../../ipc/events";

const CONFIRM_TIMEOUT = 4000;

export function useCursorMode() {
  const [on, setOn] = useState(false);
  const [pending, setPending] = useState(false);
  const timer = useRef<number | undefined>(undefined);

  function settle(next: boolean) {
    window.clearTimeout(timer.current);
    setOn(next);
    setPending(false);
  }

  useEvent("interaction", snapshot => settle(snapshot.cursor_mode),
    () => void commands.interactionState().then(snapshot => settle(snapshot.cursor_mode)).catch(() => {}));
  useEffect(() => () => window.clearTimeout(timer.current), []);

  function set(next: boolean) {
    if (pending) return;
    setPending(true);
    timer.current = window.setTimeout(() => setPending(false), CONFIRM_TIMEOUT);
    void commands.setCursorMode(next).catch(() => setPending(false));
  }

  return { on, pending, set, toggle: () => set(!on) };
}
