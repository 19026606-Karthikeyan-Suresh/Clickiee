// The local model's load state for the floating button's ring. Rust sends
// `loading` when a load starts and `ready` once when it finishes; `ready`
// lasts just long enough for the ring to close and settle, then reads `idle`.

import { useEffect, useRef, useState } from "react";
import { commands } from "../../ipc/commands";
import { useEvent } from "../../ipc/events";
import type { ModelStatus } from "../../ipc/types";

const SETTLE_TIME = 900;

export function useModelStatus(): ModelStatus {
  const [status, setStatus] = useState<ModelStatus>("idle");
  const timer = useRef<number | undefined>(undefined);

  function apply(next: ModelStatus) {
    window.clearTimeout(timer.current);
    setStatus(next);
    if (next === "ready") timer.current = window.setTimeout(() => setStatus("idle"), SETTLE_TIME);
  }

  // A seeded `ready` is an old load: show it as idle so a reload doesn't
  // replay the settle animation.
  useEvent("model-status", apply, () => void commands.modelStatus()
    .then(seed => apply(seed === "loading" ? "loading" : "idle")).catch(() => {}));
  useEffect(() => () => window.clearTimeout(timer.current), []);

  return status;
}
