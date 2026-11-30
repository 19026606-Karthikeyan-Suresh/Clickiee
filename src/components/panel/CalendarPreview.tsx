import { invoke } from "@tauri-apps/api/core";
import { CalendarDays, RefreshCw, ExternalLink, Plus } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { commands } from "../../ipc/commands";
import { errorText, type Availability, type Badge, type Draft, type Line } from "../../ipc/types";

type Calendar = { id: string; name: string; writable: boolean; primary: boolean };
type CalendarList = { calendars: Calendar[]; connection: number[] };
type Item = { calendar_id: string; title: string; start: string; end: string; busy: boolean };
type Preview = { state: Availability; timeline: Item[]; start: string; end: string; candidate_start: string; candidate_end: string };
type Checked = { signature: string; preview: Preview };
type Row = { key: string; event: Draft; selected: boolean };
type Result = { key: string; title: string; status: string; message: string; link?: string };
export type Results = { kind: "results"; id: string; rows: Result[]; undo_ms: number };
type Outcome = Results | { kind: "review"; changed: string[] };

const blank = (time_zone: string): Draft => ({ title: "", start: "", end: "", all_day: false, time_zone, location: "", notes: "" });
const signature = (event: Draft) => JSON.stringify([event.title, event.start, event.end, event.all_day, event.time_zone]);
export const availabilityLabel: Record<Availability, string> = { Free: "Free", Busy: "Conflict", Unknown: "Can't tell" };

function formatTime(value: string, timeZone: string) {
  return new Intl.DateTimeFormat(undefined, { timeZone, hour: "numeric", minute: "2-digit", month: "short", day: "numeric" }).format(new Date(value));
}

function Timeline({ preview, zone }: { preview: Preview; zone: string }) {
  const left = Date.parse(preview.start);
  const span = Date.parse(preview.end) - left;
  const percent = (value: string) => Math.min(100, Math.max(0, (Date.parse(value) - left) * 100 / span));
  return <div className="timeline">
    <div className="track" aria-hidden="true">
      {preview.timeline.map((item, i) => <i key={i} className={item.busy ? "occupied" : ""} style={{
        left: percent(item.start) + "%", width: Math.max(0.75, percent(item.end) - percent(item.start)) + "%",
      }} />)}
      <b className="proposed" style={{ left: percent(preview.candidate_start) + "%",
        width: Math.max(0.75, percent(preview.candidate_end) - percent(preview.candidate_start)) + "%" }} />
    </div>
    <div className="axis"><span>{formatTime(preview.start, zone)}</span><span>{formatTime(preview.end, zone)}</span></div>
    {preview.timeline.length > 0 && <ul className="timeline-list">
      {preview.timeline.map((item, i) => <li key={i}><span>{item.title}</span><span>{formatTime(item.start, zone)}</span></li>)}
    </ul>}
  </div>;
}

function badgeFor(draft: Draft, label: Availability, lines: Line[]): Badge | null {
  const time = draft.start.match(/T(\d{2}):(\d{2})/);
  if (!time) return null;
  const [, h, m] = time;
  const hour = Number(h);
  if (hour > 23 || Number(m) > 59) return null;
  const suffix = hour < 12 ? "am" : "pm";
  const variants = [h + ":" + m, (hour % 12 || 12) + ":" + m + suffix];
  if (m === "00") variants.push((hour % 12 || 12) + suffix);
  const matching = lines.filter(line => {
    const compact = line.text.toLowerCase().replace(/\s+/g, "").replace(/\./g, "");
    return variants.some(time => new RegExp("(^|\\D)" + time + "(\\D|$)").test(compact));
  });
  return matching.length === 1 ? { rect: matching[0].rect, label } : null;
}

export function CalendarPreview({ drafts, zone, preferred, lines, session, snip }: {
  drafts: Draft[]; zone: string; preferred: string; lines: Line[]; session: number; snip: boolean;
}) {
  const [rows, setRows] = useState<Row[]>(() => (drafts.length ? drafts : [blank(zone)]).map(event =>
    ({ key: crypto.randomUUID(), event, selected: true })));
  const [calendars, setCalendars] = useState<Calendar[]>([]);
  const [calendarId, setCalendarId] = useState("");
  const [connection, setConnection] = useState<number[] | null>(null);
  const [expanded, setExpanded] = useState(rows[0].key);
  const [checked, setChecked] = useState<Record<string, Checked>>({});
  const [previewErrors, setPreviewErrors] = useState<Record<string, string>>({});
  const [calendarError, setCalendarError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [results, setResults] = useState<Results | null>(null);
  const [undo, setUndo] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [reviewRequired, setReviewRequired] = useState(false);
  const selected = rows.filter(row => row.selected);
  const retry = results?.rows.some(row => row.status === "retry") ?? false;
  /** The availability check for a row, only if it matches the row as edited now. */
  const fresh = (row: Row) => checked[row.key]?.signature === signature(row.event) ? checked[row.key].preview : undefined;

  useEffect(() => {
    let live = true;
    invoke<CalendarList>("calendars").then(({ calendars: list, connection: identity }) => {
      if (!live) return;
      const candidates = list.filter(calendar => calendar.writable);
      setCalendars(candidates);
      setConnection(identity);
      setCalendarId(previous => candidates.some(c => c.id === previous) ? previous :
        candidates.find(c => c.id === preferred)?.id ?? candidates.find(c => c.primary)?.id ?? candidates[0]?.id ?? "");
      setCalendarError(candidates.length ? "" : "None of your shared calendars allow new events.");
    }).catch(error => {
      if (live) { setConnection(null); setCalendarError(errorText(error)); }
    });
    return () => { live = false; };
  }, [preferred, refresh]);

  // Re-check availability shortly after edits stop. Earlier results stay on
  // screen (dimmed) meanwhile instead of disappearing on every keystroke.
  const lastRefresh = useRef(refresh);
  useEffect(() => {
    let live = true;
    const forced = lastRefresh.current !== refresh;
    lastRefresh.current = refresh;
    const timer = window.setTimeout(() => {
      for (const row of rows) {
        const sig = signature(row.event);
        if (!row.event.start || !row.event.end || !row.event.title.trim()) continue;
        if (!forced && checked[row.key]?.signature === sig) continue;
        invoke<Preview>("calendar_preview", { event: row.event })
          .then(preview => {
            if (!live) return;
            setChecked(current => ({ ...current, [row.key]: { signature: sig, preview } }));
            setPreviewErrors(current => { const next = { ...current }; delete next[row.key]; return next; });
          })
          .catch(error => { if (live) setPreviewErrors(current => ({ ...current, [row.key]: errorText(error) })); });
      }
    }, 275);
    return () => { live = false; window.clearTimeout(timer); };
    // `checked` is read for skipping only; re-running on it would loop.
  }, [rows, refresh]);

  // Badges beside times in the snipped area. Rust ignores unchanged sets, so
  // sending on every change is cheap; they are cleared only when this closes.
  useEffect(() => {
    if (!snip) return;
    const badges = rows.flatMap(row => {
      const preview = fresh(row);
      const badge = preview && badgeFor(row.event, preview.state, lines);
      return badge ? [badge] : [];
    });
    void commands.calendarBadges(session, badges).catch(() => {});
  }, [snip, lines, checked, rows, session]);
  useEffect(() => () => { if (snip) void commands.calendarBadges(session, []).catch(() => {}); }, [snip, session]);

  useEffect(() => {
    if (!results) return;
    setUndo(results.undo_ms > 0 && results.rows.some(row => row.status === "added"));
    const timer = window.setTimeout(() => setUndo(false), results.undo_ms);
    return () => window.clearTimeout(timer);
  }, [results]);

  function edit(key: string, fields: Partial<Draft>) {
    setRows(current => current.map(row => row.key === key ? { ...row, event: { ...row.event, ...fields } } : row));
  }

  async function action(command: string, args: Record<string, unknown>) {
    setNotice("");
    setBusy(true);
    try {
      const outcome = await invoke<Outcome>(command, args);
      if (outcome.kind === "review") {
        setExpanded(outcome.changed[0]);
        setReviewRequired(true);
        setRefresh(value => value + 1);
        setNotice("Your calendar changed since you looked. Check the updated times before adding.");
      } else {
        setResults(outcome);
        setReviewRequired(false);
      }
    } catch (error) { setNotice(errorText(error)); }
    finally { setBusy(false); }
  }

  function add() {
    void action("add_selected", { session, approvedConnection: connection, chosen: selected.map(row => ({
      key: row.key, event: row.event, calendar_id: calendarId, availability: fresh(row)?.state ?? "Unknown",
    })) });
  }

  const canAdd = !busy && !results && !!connection && !!calendarId && selected.length > 0 && selected.every(row => fresh(row));
  const addLabel = selected.length === 1 ? "Add to calendar" : "Add " + selected.length + " to calendar";
  return <section className="calendar panel-content reveal">
    <div className="section-heading"><CalendarDays size={17} /><h2>Add to your calendar</h2><button type="button" className="icon-button" title="Check availability again" aria-label="Check availability again" onClick={() => setRefresh(value => value + 1)} disabled={busy}><RefreshCw size={15} /></button></div>
    <label className="field">Calendar
      <select value={calendarId} disabled={busy || !!results || !calendars.length} onChange={event => setCalendarId(event.target.value)}>
        {!calendars.length && <option value="">Choose a calendar</option>}
        {calendars.map(calendar => <option value={calendar.id} key={calendar.id}>{calendar.name}</option>)}
      </select>
    </label>
    {calendarError && <p className="message" role="status">{calendarError}</p>}
    <div className="list-controls">
      <span>{rows.length} {rows.length === 1 ? "event" : "events"}</span>
      <button className="text-button" disabled={busy || !!results} onClick={() => {
        const allSelected = selected.length === rows.length;
        setRows(current => current.map(row => ({ ...row, selected: !allSelected })));
      }}>{selected.length === rows.length ? "Select none" : "Select all"}</button>
    </div>
    <div className="draft-list">
      {rows.map(row => {
        const preview = fresh(row) ?? checked[row.key]?.preview;
        const stale = !!preview && !fresh(row);
        const result = results?.rows.find(result => result.key === row.key);
        const open = expanded === row.key;
        return <article className="card draft" key={row.key}>
          <div className="draft-heading">
            <input aria-label={"Include " + (row.event.title || "new event")} type="checkbox" checked={row.selected}
              onChange={event => setRows(current => current.map(item => item.key === row.key ? { ...item, selected: event.target.checked } : item))}
              disabled={busy || !!results} />
            <button className="draft-title" aria-expanded={open} onClick={() => setExpanded(open ? "" : row.key)}>
              {row.event.title || "New event"}
            </button>
            {preview && <span className={"badge " + preview.state.toLowerCase()} data-stale={stale || undefined}
              title={stale ? "Checking again…" : undefined}>{availabilityLabel[preview.state]}</span>}
          </div>
          <div className="draft-body" data-open={open}>
            <div className="draft-body-inner" inert={!open}>
              <fieldset disabled={busy || !!results}>
                <label className="field">Title <input value={row.event.title} onChange={event => edit(row.key, { title: event.target.value })} /></label>
                <div className="two">
                  <label className="field">Starts<input type={row.event.all_day ? "date" : "text"} value={row.event.start}
                    placeholder="YYYY-MM-DDTHH:MM" onChange={event => edit(row.key, { start: event.target.value })} /></label>
                  <label className="field">Ends<input type={row.event.all_day ? "date" : "text"} value={row.event.end}
                    placeholder="YYYY-MM-DDTHH:MM" onChange={event => edit(row.key, { end: event.target.value })} /></label>
                </div>
                <label className="check"><input type="checkbox" checked={row.event.all_day} onChange={event => edit(row.key, {
                  all_day: event.target.checked, start: event.target.checked ? row.event.start.split("T")[0] : "",
                  end: event.target.checked ? row.event.end.split("T")[0] : "",
                })} /> All day</label>
                <details><summary>Place and notes</summary>
                  <label className="field">Place<input value={row.event.location} onChange={event => edit(row.key, { location: event.target.value })} /></label>
                  <label className="field">Notes<textarea rows={2} value={row.event.notes} onChange={event => edit(row.key, { notes: event.target.value })} /></label>
                </details>
              </fieldset>
              {preview && <Timeline preview={preview} zone={zone} />}
              {previewErrors[row.key] && <p className="message">{previewErrors[row.key]}</p>}
            </div>
          </div>
          {result && <div className="draft-result reveal">
            <span className={result.status === "added" || result.status === "undone" ? "good" : ""}>{result.message}</span>
            {result.link && results && <button className="text-button" onClick={() => void invoke("open_event", { id: results.id, key: row.key }).catch(error => setNotice(errorText(error)))}><ExternalLink size={13} /> Open in calendar</button>}
          </div>}
        </article>;
      })}
    </div>
    {!results && rows.length < 12 && <button className="text-button" disabled={busy} onClick={() => {
      const key = crypto.randomUUID();
      setRows(current => [...current, { key, event: blank(zone), selected: true }]); setExpanded(key);
    }}><Plus size={15} /> Add another event</button>}
    <p className="muted">Times in {zone}</p>
    {notice && <p className="message reveal" role="status">{notice}</p>}
    <div className="actions calendar-actions">
      {!results && <button className="primary" disabled={!canAdd} onClick={add}>{busy ? "Checking and saving…" : reviewRequired ? "Looks right, add it" : addLabel}</button>}
      {undo && results && <button className="secondary" disabled={busy} onClick={() => void action("finish_batch", { id: results.id, undo: true })}>Undo</button>}
      {retry && results && <button className="secondary" disabled={busy} onClick={() => void action("finish_batch", { id: results.id, undo: false })}>{busy ? "Trying again…" : "Try saving again"}</button>}
    </div>
  </section>;
}
