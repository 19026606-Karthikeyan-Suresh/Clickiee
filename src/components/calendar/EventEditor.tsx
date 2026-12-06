// Details of the proposal picked on the grid: whether to include it, its
// fields, and its problems in plain words.

import { ExternalLink } from "lucide-react";
import { useEffect, useRef } from "react";
import type { Draft, EditorField, Issue, SaveRow } from "../../ipc/types";
import { addDays, inputValue, spanLabel } from "./dates";
import { describe } from "./IssueList";

export function EventEditor({ event, selected, issues, locked, result, titleOf, onEdit, onSelect, onOpen, focus, reminderLabel, remindersOff, practice }: {
  event: Draft; selected: boolean; reminderLabel: string; remindersOff?: boolean; practice?: boolean; issues: Issue[]; locked: boolean; result?: SaveRow;
  focus?: { field: EditorField; sequence: number };
  titleOf: (index: number) => string;
  onEdit: (fields: Partial<Draft>) => void; onSelect: (selected: boolean) => void; onOpen?: () => void;
}) {
  const form = useRef<HTMLFieldSetElement>(null);
  useEffect(() => {
    if (focus) form.current?.querySelector<HTMLInputElement>('[name="' + focus.field + '"]')?.focus();
  }, [focus]);
  function setAllDay(allDay: boolean) {
    const day = inputValue(event.start, true) || inputValue(event.start.slice(0, 10), true);
    if (allDay) {
      onEdit({ all_day: true, start: day, end: day ? addDays(day, 1) : "" });
    } else {
      onEdit({ all_day: false, start: day ? day + "T09:00" : "", end: day ? day + "T10:00" : "" });
    }
  }
  return <div className="event-editor card reveal">
    {practice && <p className="muted suggested">Suggested practice. Nothing is saved until you add it.</p>}
    <label className="check include">
      <input type="checkbox" checked={selected} disabled={locked} onChange={change => onSelect(change.target.checked)} />
      Add this event
    </label>
    <fieldset ref={form} disabled={locked}>
      <label className="field">Title <input name="title" value={event.title} onChange={change => onEdit({ title: change.target.value })} /></label>
      {/^\d{4}-\d{2}-\d{2}$/.test(event.start) && !event.all_day &&
        <p className="muted">Date understood: {event.start}. Enter the start time below.</p>}
      <div className="two">
        <label className="field">Starts<input name="start" type={event.all_day ? "date" : "datetime-local"} value={inputValue(event.start, event.all_day)}
          onChange={change => onEdit({ start: change.target.value })} /></label>
        <label className="field">{event.all_day ? "Ends (day after)" : "Ends"}<input name="end" type={event.all_day ? "date" : "datetime-local"}
          value={inputValue(event.end, event.all_day)} onChange={change => onEdit({ end: change.target.value })} /></label>
      </div>
      <label className="check"><input type="checkbox" checked={event.all_day} onChange={change => setAllDay(change.target.checked)} /> All day</label>
      {event.assignment_reminder !== undefined && remindersOff && <label className="check"><input type="checkbox" checked={false} disabled />
        Reminders are off in Settings → Deadlines</label>}
      {event.assignment_reminder !== undefined && !remindersOff && <label className="check"><input type="checkbox" checked={event.assignment_reminder}
        onChange={change => onEdit({ assignment_reminder: change.target.checked })} /> Remind me on this PC {reminderLabel}</label>}
      <label className="field">Place<input name="location" value={event.location} placeholder="Add a place" onChange={change => onEdit({ location: change.target.value })} /></label>
      {!!event.assumptions?.alternative_venues.length && <div aria-label="Room options">
        {event.assumptions.alternative_venues.map((venue, i) => <button key={i} className="secondary" type="button"
          onClick={() => onEdit({ location: venue })}>{venue}</button>)}
      </div>}
      <label className="field">Notes<textarea rows={3} value={event.notes} onChange={change => onEdit({ notes: change.target.value })} /></label>
    </fieldset>
    <p className="muted">{spanLabel(event.start, event.end, event.all_day)}</p>
    {issues.length > 0 && <ul className="editor-issues">
      {issues.map((issue, i) => <li key={i}>{describe(issue, titleOf)}
        {issue.kind === "assumption" && (issue.field === "end" && event.end || issue.field === "location") &&
          <button className="text-button" type="button" disabled={locked} onClick={() => onEdit({ [issue.field]: event[issue.field] })}>
            {issue.field === "end" ? "Keep this end time" : "Leave the venue blank"}
          </button>}
      </li>)}
    </ul>}
    {result && <p className={"save-result " + (result.status === "added" || result.status === "undone" ? "good" : "message")}>
      {result.message}
      {result.link && onOpen && <button className="text-button" onClick={onOpen}><ExternalLink size={13} /> Open in calendar</button>}
    </p>}
  </div>;
}
