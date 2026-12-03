import { AlertTriangle, ExternalLink } from "lucide-react";
import type { Issue } from "../../ipc/types";
import { clockLabel, dayOf, minutesOf, rangeLabel, spanLabel, weekdayLabel } from "./dates";

export type Problem = { key: string; title: string; issue: Issue };

function interval(start: string, end: string) {
  return dayOf(start) === dayOf(end)
    ? clockLabel(minutesOf(start)) + " – " + clockLabel(minutesOf(end))
    : spanLabel(start, end, false);
}

const duration = (minutes: number) => minutes ? minutes + " min" : "less than 1 min";

export function describe(issue: Issue, titleOf: (index: number) => string) {
  switch (issue.kind) {
    case "conflict": return issue.with + " on " + issue.calendar + " overlaps by " + duration(issue.minutes) +
      " (" + interval(issue.start, issue.end) + ").";
    case "overlap": return "Overlaps the proposal “" + titleOf(issue.with) + "” by " + duration(issue.minutes) +
      " (" + interval(issue.start, issue.end) + ").";
    case "duplicate": return "“" + issue.with + "” is already on " + issue.calendar + " at about the same time.";
    case "transition": {
      const gap = issue.minutes === 0 ? "Back-to-back" : issue.minutes + " min";
      const venues = issue.from && issue.to ? " (" + issue.from + " → " + issue.to + ")"
        : issue.from || issue.to ? " (" + (issue.from || issue.to) + ")" : "";
      return gap + (issue.before ? " after " : " before ") + "“" + issue.with + "” on " + issue.calendar + venues + ".";
    }
    case "workload": return issue.count + (issue.count === 1 ? " open task planned " : " open tasks planned ") +
      (issue.weekly ? "for the week of " + rangeLabel(issue.start, issue.end) : "for " + weekdayLabel(issue.start) + " " + rangeLabel(issue.start, issue.start)) + ".";
    case "past": return "The event’s start time has passed.";
    case "invalid": case "assumption": return issue.message;
  }
}

const order: Record<Issue["kind"], number> = {
  invalid: 0, assumption: 1, past: 1, conflict: 2, overlap: 2, duplicate: 2, workload: 3, transition: 3,
};

export function IssueList({ problems, titleOf, locked, onOpen, onLeaveOut, onExisting }: {
  problems: Problem[]; titleOf: (index: number) => string; locked: boolean;
  onOpen: (problem: Problem) => void; onLeaveOut: (key: string) => void; onExisting: (link: string) => void;
}) {
  if (!problems.length) return null;
  return <section className="review-issues" aria-label="Issues and conflicts">
    <h3>Issues &amp; conflicts</h3>
    <ul className="issue-list">
      {[...problems].sort((a, b) => order[a.issue.kind] - order[b.issue.kind]).map((problem, index) => {
        const issue = problem.issue;
        const info = issue.kind === "workload" && !issue.weekly && issue.count < 3;
        return <li key={problem.key + "-" + index} data-info={info || undefined}>
          <button onClick={() => onOpen(problem)}>
            {!info && <AlertTriangle size={14} aria-hidden />}
            <span><strong>{problem.title || "New event"}</strong>{describe(issue, titleOf)}</span>
          </button>
          {issue.kind === "duplicate" && <div className="issue-actions">
            {issue.link && <button className="text-button" onClick={() => onExisting(issue.link!)}><ExternalLink size={13} /> View existing event</button>}
            <button className="text-button" disabled={locked} onClick={() => onLeaveOut(problem.key)}>Leave this proposal out</button>
          </div>}
        </li>;
      })}
    </ul>
  </section>;
}
