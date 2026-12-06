import { useState } from "react";

const PREVIEW_LENGTH = 280;

export function RewriteText({ original, suggestion, label = "Suggested rewrite" }: { original: string; suggestion: string; label?: string }) {
  const [expanded, setExpanded] = useState(false);
  const long = original.length > PREVIEW_LENGTH;
  return <div className="rewrite-text">
    <section>
      <h2>Original</h2>
      <p>{long && !expanded ? original.slice(0, PREVIEW_LENGTH) + "…" : original}</p>
      {long && <button type="button" className="text-button" aria-expanded={expanded} onClick={() => setExpanded(value => !value)}>
        {expanded ? "Show less" : "Show full original"}
      </button>}
    </section>
    <section>
      <h2>{label}</h2>
      <p>{suggestion}</p>
    </section>
  </div>;
}
