// Whether Alt+Shift+C is on (open the current suggestion, or focus the card).
// The panel and Settings switches and the radial menu stay in sync through
// the `open-hotkey` event; Rust registers or releases the key and saves it.

import { useState } from "react";
import { commands } from "../../ipc/commands";
import { useEvent } from "../../ipc/events";
import { errorText } from "../../ipc/types";

export function useOpenHotkey(onError?: (message: string) => void) {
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

  return { on, pending, toggle };
}
