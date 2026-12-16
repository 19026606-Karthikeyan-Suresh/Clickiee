// Style chips for the text actions. Labels and order match `Style::label` in
// src-tauri/src/analysis/registry.rs; keep both in step.

import type { ActionId, Style } from "./types";

export type StyleChoice = { style: Style; label: string };

export const STYLES: Record<"summarize" | "rewrite", StyleChoice[]> = {
  summarize: [
    { style: "key-points", label: "Key points" },
    { style: "brief", label: "Brief" },
    { style: "simple", label: "Explain simply" },
  ],
  rewrite: [
    { style: "paraphrase", label: "Paraphrase" },
    { style: "message", label: "As a message" },
    { style: "email", label: "As an email" },
    { style: "formal", label: "More formal" },
    { style: "friendly", label: "Friendlier" },
    { style: "shorter", label: "Shorter" },
    { style: "proofread", label: "Fix grammar" },
    { style: "prompt", label: "As a prompt" },
  ],
};

/** Heading for a rewrite in `style` ("Rewritten: As an email"); undefined keeps the default. */
export function rewriteLabel(style: Style | null | undefined): string | undefined {
  if (style === "prompt") return "Improved prompt";
  const label = STYLES.rewrite.find(choice => choice.style === style)?.label;
  return label && style !== "paraphrase" ? "Rewritten: " + label : undefined;
}

/** The styles that can be picked for `action`; empty for actions without any. */
export function stylesFor(action: ActionId | null | undefined): StyleChoice[] {
  return action === "summarize" || action === "rewrite" ? STYLES[action] : [];
}
