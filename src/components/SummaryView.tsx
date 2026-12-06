// A structured summary: gist, key points, key terms and to-dos. React escapes
// every string here; nothing from the model is ever rendered as HTML.

import type { ReactElement } from "react";
import type { Digest } from "../ipc/types";

export function SummaryView({ digest }: { digest: Digest }) {
  return <div className="summary">
    <p className="summary-gist">{digest.gist}</p>
    {digest.points.length > 0 && <ul className="summary-points">
      {digest.points.map((point, index) => <li key={index}>{point}</li>)}
    </ul>}
    {digest.terms.length > 0 && <section>
      <h2>Key terms</h2>
      <dl>{digest.terms.map((term, index) => <div className="summary-term" key={index}>
        <dt>{term.term}</dt><dd>{term.meaning}</dd>
      </div>)}</dl>
    </section>}
    {digest.actions.length > 0 && <section>
      <h2>To do</h2>
      <ul className="summary-actions">{digest.actions.map((action, index) => <li key={index}>{action}</li>)}</ul>
    </section>}
  </div>;
}

export type PreviewLine = { kind: "gist" | "point" | "heading"; text: string };

const BULLET = /^(?:•\s*|[-*–—]\s+|\d+[.)]\s+)(.*)$/;
const GIST_NAMES = new Set(["gist", "tl;dr", "tldr", "summary"]);
const TERMS_NAMES = new Set(["terms", "key terms"]);
const TODO_NAMES = new Set(["todo", "to-do", "to do", "action items", "actions"]);

/** Live preview of the streamed line format: the same rules as Rust `parse`, but lenient
 *  because the text is cut off mid-line while it streams. */
export function previewLines(text: string): PreviewLine[] {
  const lines: PreviewLine[] = [];
  let hasGist = false;
  let gistNext = false;
  for (const raw of text.split("\n")) {
    const line = raw.replace(/\*\*|__/g, "").trim();
    if (!line) continue;
    const bullet = BULLET.exec(line);
    if (!bullet) {
      const header = /^#*\s*([^:]{1,24}?)\s*(:|$)\s*(.*)$/.exec(line);
      const name = header?.[1].toLowerCase() ?? "";
      const rest = header?.[3] ?? "";
      if (header && header[2] === ":" && GIST_NAMES.has(name)) {
        gistNext = !rest && !hasGist;
        if (rest) {
          lines.push({ kind: hasGist ? "point" : "gist", text: rest });
          hasGist = true;
        }
        continue;
      }
      if (header && (TERMS_NAMES.has(name) || TODO_NAMES.has(name))) {
        gistNext = false;
        lines.push({ kind: "heading", text: TERMS_NAMES.has(name) ? "Key terms" : "To do" });
        if (rest) lines.push({ kind: "point", text: rest });
        continue;
      }
    }
    const body = bullet ? bullet[1].trim() : line;
    if (!body) continue;
    if (gistNext || (!bullet && !hasGist)) {
      gistNext = false;
      hasGist = true;
      lines.push({ kind: "gist", text: body });
    } else {
      lines.push({ kind: "point", text: body });
    }
  }
  return lines;
}

/** The summary as it streams in, with a blinking caret at the end. */
export function StreamingSummary({ text }: { text: string }) {
  const lines = previewLines(text);
  const points = (from: number) => {
    const items: PreviewLine[] = [];
    for (let i = from; i < lines.length && lines[i].kind === "point"; i++) items.push(lines[i]);
    return items;
  };
  const blocks: ReactElement[] = [];
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (line.kind === "gist") blocks.push(<p className="summary-gist" key={i}>{line.text}</p>);
    else if (line.kind === "heading") blocks.push(<h2 key={i}>{line.text}</h2>);
    else {
      const run = points(i);
      blocks.push(<ul className="summary-points" key={i}>{run.map((point, index) => <li key={index}>{point.text}</li>)}</ul>);
      i += run.length - 1;
    }
  }
  return <div className="summary streaming" aria-live="polite">
    {blocks}
    <i className="caret" aria-hidden="true" />
  </div>;
}
