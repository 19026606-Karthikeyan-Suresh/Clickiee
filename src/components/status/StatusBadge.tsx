// The pill beside the pointer while the local model works. Rust shows the
// window and moves it with the pointer; this only renders the stage. When the
// work ends it keeps its last phrase and fades out before Rust hides it.

import { useState } from "react";
import { useGeneration, usePhrase } from "./useGeneration";
import "./status.css";

export function StatusBadge() {
  const generation = useGeneration();
  const active = generation.stage !== "idle";
  // Keep showing what it was doing while the exit plays.
  const [last, setLast] = useState(generation);
  if (active && generation !== last) setLast(generation);
  const phrase = usePhrase(last);

  return <div className="status-badge" data-state={active ? "on" : "off"} data-stage={last.stage}
    role="status" aria-live="polite">
    <span className="status-spinner" aria-hidden="true" />
    <span key={phrase} className="status-text">{phrase}</span>
  </div>;
}
