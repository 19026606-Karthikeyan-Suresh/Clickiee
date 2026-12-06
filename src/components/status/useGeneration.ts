// What the local model is doing (or that Clickiee is listening to a voice
// question), for the badge beside the pointer. Rust sends
// `status` whenever the stage or action changes (src-tauri/src/app/status.rs)
// and hides the window shortly after it returns to `idle`.

import { useEffect, useState } from "react";
import { commands } from "../../ipc/commands";
import { useEvent } from "../../ipc/events";
import type { ActionId, Generation } from "../../ipc/types";

const IDLE: Generation = { stage: "idle", action: null };
/** How long each phrase stays up while the model is thinking. */
export const CYCLE_TIME = 1800;

const verbs: Record<ActionId, string> = {
  calendar: "Drafting events…",
  explain: "Explaining…",
  summarize: "Summarizing…",
  rewrite: "Rewriting…",
  translate: "Translating…",
  guide: "Planning steps…",
  agent: "Planning tools…",
  press: "Checking control…",
};

/** The phrases the badge cycles through for `generation`, in order. */
export function phrases(generation: Generation): string[] {
  if (generation.stage === "generating") return ["Generating…"];
  if (generation.stage === "listening") return ["Listening…"];
  if (generation.stage === "transcribing") return ["Transcribing…"];
  return ["Thinking…", ...(generation.action ? [verbs[generation.action]] : []), "Processing…"];
}

export function useGeneration(): Generation {
  const [generation, setGeneration] = useState<Generation>(IDLE);
  useEvent("status", setGeneration, () => void commands.generation().then(setGeneration).catch(() => {}));
  return generation;
}

/** The phrase to show now: cycles while thinking, restarts on every change. */
export function usePhrase(generation: Generation): string {
  const list = phrases(generation);
  const key = list.join("|");
  const [step, setStep] = useState(0);
  useEffect(() => {
    setStep(0);
    if (list.length < 2) return;
    const timer = window.setInterval(() => setStep(current => (current + 1) % list.length), CYCLE_TIME);
    return () => window.clearInterval(timer);
  }, [key, list.length]); // `key` captures every change to the list

  return list[step % list.length];
}
