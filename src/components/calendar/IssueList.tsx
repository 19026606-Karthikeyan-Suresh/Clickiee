// The problems with the selected proposals, one line each. Clicking a line
// shows that event's week and opens it in the editor.

import { AlertTriangle, CheckCircle2 } from "lucide-react";
import type { Issue } from "../../ipc/types";
import { clockLabel, dayOf, minutesOf, spanLabel } from "./dates";

export type Problem = { key: string; title: string; issue: Issue };

function between(start: string, end: string) {
  return dayOf(start) === dayOf(end) && start.includes("T")
    ? clockLabel(minutesOf(start)) + " – " + clockLabel(minutesOf(end))
    : spanLabel(start, end, !start.includes("T"));
}

/** One problem in plain words. `titleOf` names another proposal by index. */
export function describe(issue: Issue, titleOf: (index: number) => string) {
  switch (issue.kind) {
    case "conflict": return issue.busy_only
      ? `Overlaps a busy time on your calendar, ${between(issue.start, issue.end)}`
      : `Overlaps “${issue.with}”, ${between(issue.start, issue.end)}`;
    case "overlap": return `Overlaps “${titleOf(issue.with)}” (also new), ${between(issue.start, issue.end)}`;
    case "duplicate": return `Looks already added: “${issue.with}” is at the same time`;
    case "past": return "This time has already passed";
    case "invalid": return issue.message;
  }
}

export function IssueList({ problems, checking, titleOf, onOpen }: {
  problems: Problem[]; checking: boolean; titleOf: (index: number) => string; onOpen: (key: string) => void;
}) {
  if (!problems.length) return <p className="all-clear" role="status">
    <CheckCircle2 size={15} /> {checking ? "Checking your calendar…" : "No clashes with your calendar"}
  </p>;
  return <ul className="issue-list" aria-label="Problems to review">
    {problems.map((problem, i) => <li key={problem.key + i}>
      <button onClick={() => onOpen(problem.key)}>
        <AlertTriangle size={14} />
        <span><strong>{problem.title || "New event"}</strong>{describe(problem.issue, titleOf)}</span>
      </button>
    </li>)}
  </ul>;
}
