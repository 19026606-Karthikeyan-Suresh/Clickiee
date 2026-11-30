// Details of the proposal picked on the grid: whether to include it, its
// fields, and its problems in plain words.

import { ExternalLink } from "lucide-react";
import type { Draft, Issue, SaveRow } from "../../ipc/types";
import { addDays, inputValue, spanLabel } from "./dates";
import { describe } from "./IssueList";

export function EventEditor({ event, selected, issues, locked, result, titleOf, onEdit, onSelect, onOpen }: {
  event: Draft; selected: boolean; issues: Issue[]; locked: boolean; result?: SaveRow;
  titleOf: (index: number) => string;
  onEdit: (fields: Partial<Draft>) => void; onSelect: (selected: boolean) => void; onOpen?: () => void;
}) {
  function setAllDay(allDay: boolean) {
    const day = inputValue(event.start, true) || inputValue(event.start.slice(0, 10), true);
    if (allDay) {
      onEdit({ all_day: true, start: day, end: day ? addDays(day, 1) : "" });
    } else {
      onEdit({ all_day: false, start: day ? day + "T09:00" : "", end: day ? day + "T10:00" : "" });
    }
  }
  return <div className="event-editor card reveal">
    <label className="check include">
      <input type="checkbox" checked={selected} disabled={locked} onChange={change => onSelect(change.target.checked)} />
      Add this event
    </label>
    <fieldset disabled={locked}>
      <label className="field">Title <input value={event.title} onChange={change => onEdit({ title: change.target.value })} /></label>
      <div className="two">
        <label className="field">Starts<input type={event.all_day ? "date" : "datetime-local"} value={inputValue(event.start, event.all_day)}
          onChange={change => onEdit({ start: change.target.value })} /></label>
        <label className="field">{event.all_day ? "Ends (day after)" : "Ends"}<input type={event.all_day ? "date" : "datetime-local"}
          value={inputValue(event.end, event.all_day)} onChange={change => onEdit({ end: change.target.value })} /></label>
      </div>
      <label className="check"><input type="checkbox" checked={event.all_day} onChange={change => setAllDay(change.target.checked)} /> All day</label>
      <label className="field">Place<input value={event.location} placeholder="Add a place" onChange={change => onEdit({ location: change.target.value })} /></label>
      <label className="field">Notes<textarea rows={3} value={event.notes} onChange={change => onEdit({ notes: change.target.value })} /></label>
    </fieldset>
    <p className="muted">{spanLabel(event.start, event.end, event.all_day)}</p>
    {issues.length > 0 && <ul className="editor-issues">
      {issues.map((issue, i) => <li key={i}>{describe(issue, titleOf)}</li>)}
    </ul>}
    {result && <p className={"save-result " + (result.status === "added" || result.status === "undone" ? "good" : "message")}>
      {result.message}
      {result.link && onOpen && <button className="text-button" onClick={onOpen}><ExternalLink size={13} /> Open in calendar</button>}
    </p>}
  </div>;
}
