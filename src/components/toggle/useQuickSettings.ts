// The settings the radial menu flips (hover suggestions, highlight
// suggestions, double-click to snip). Rust saves each change, hands it to
// the interaction driver and sends `quick-settings` to the menu and the
// Settings window, so both always agree. A flip stays `pending` until then.

import { useState } from "react";
import { commands } from "../../ipc/commands";
import { useEvent } from "../../ipc/events";
import type { QuickSetting, QuickSettings } from "../../ipc/types";

export function useQuickSettings() {
  const [values, setValues] = useState<QuickSettings | null>(null);
  const [pending, setPending] = useState<QuickSetting | null>(null);

  function settle(next: QuickSettings) {
    setValues(next);
    setPending(null);
  }

  useEvent("quick-settings", settle, () => void commands.quickSettings().then(settle).catch(() => {}));

  function toggle(key: QuickSetting) {
    if (!values || pending) return;
    setPending(key);
    void commands.setQuickSetting(key, !values[key]).catch(() => setPending(null));
  }

  return { values, pending, toggle };
}
