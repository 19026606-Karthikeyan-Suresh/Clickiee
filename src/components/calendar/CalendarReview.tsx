// The calendar review: proposed events on a week grid with everything already
// on your calendars, problems flagged, and nothing saved until you click Add.
// Rust checks every proposal (calendar_review) and re-checks again right
// before writing (add_selected).

import { CalendarDays, ChevronLeft, ChevronRight, Plus, RefreshCw } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { commands } from "../../ipc/commands";
import {
  errorText, type Availability, type Badge, type Booking, type Calendar, type Draft, type Line, type Results, type Review,
} from "../../ipc/types";
import { dayOf, mondayOf, rangeLabel, weekDays } from "./dates";
import { EventEditor } from "./EventEditor";
import { IssueList, type Problem } from "./IssueList";
import { MonthStrip } from "./MonthStrip";
import { WeekGrid, type Proposal } from "./WeekGrid";
import "./calendar.css";

export const availabilityLabel: Record<Availability, string> = { Free: "Free", Busy: "Conflict", Unknown: "Can't tell" };
const MAX_EVENTS = 24;

type Row = { key: string; event: Draft; selected: boolean; original: string };
type Checked = { signature: string; keys: string[]; review: Review };

const fields = (event: Draft) => JSON.stringify([event.title, event.start, event.end, event.all_day, event.location, event.notes]);
const signature = (rows: Row[]) => JSON.stringify(rows.map(row => [row.key, row.selected, row.event.title, row.event.start,
  row.event.end, row.event.all_day, row.event.time_zone]));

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

export function CalendarReview({ drafts, zone, preferred, lines, session, snip }: {
  drafts: Draft[]; zone: string; preferred: string; lines: Line[]; session: number; snip: boolean;
}) {
  const [rows, setRows] = useState<Row[]>(() => drafts.map(event => ({ key: crypto.randomUUID(), event, selected: true, original: fields(event) })));
  const [checked, setChecked] = useState<Checked | null>(null);
  const [checking, setChecking] = useState(true);
  const [reviewError, setReviewError] = useState("");
  const [calendars, setCalendars] = useState<Calendar[]>([]);
  const [calendarId, setCalendarId] = useState("");
  const [connection, setConnection] = useState<number[] | null>(null);
  const [calendarError, setCalendarError] = useState("");
  const [week, setWeek] = useState("");
  const [focus, setFocus] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [results, setResults] = useState<Results | null>(null);
  const [undo, setUndo] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [reviewRequired, setReviewRequired] = useState(false);
  const normalized = useRef(false);

  const current = signature(rows);
  const review = checked?.review ?? null;
  const fresh = checked?.signature === current;
  const indexOf = (key: string) => checked?.keys.indexOf(key) ?? -1;
  const checkOf = (key: string) => { const index = indexOf(key); return index >= 0 ? review?.drafts[index] : undefined; };
  const selected = rows.filter(row => row.selected);
  const locked = busy || !!results;
  const titleOf = (index: number) => rows.find(row => row.key === checked?.keys[index])?.event.title || "New event";

  // Calendars to add to (writable ones, preferring the skill's, then primary).
  useEffect(() => {
    let live = true;
    commands.calendars().then(({ calendars: list, connection: identity }) => {
      if (!live) return;
      const writable = list.filter(calendar => calendar.writable);
      setCalendars(writable);
      setConnection(identity);
      setCalendarId(previous => writable.some(c => c.id === previous) ? previous :
        writable.find(c => c.id === preferred)?.id ?? writable.find(c => c.primary)?.id ?? writable[0]?.id ?? "");
      setCalendarError(writable.length ? "" : "None of your shared calendars allow new events.");
    }).catch(error => { if (live) { setConnection(null); setCalendarError(errorText(error)); } });
    return () => { live = false; };
  }, [preferred, refresh]);

  // Check the proposals shortly after edits stop. The previous result stays
  // on screen meanwhile; Rust reuses the fetched calendar range for a minute.
  useEffect(() => {
    let live = true;
    setChecking(true);
    const snapshot = rows;
    const timer = window.setTimeout(() => {
      commands.calendarReview(snapshot.map(row => ({ event: row.event, selected: row.selected })))
        .then(review => {
          if (!live) return;
          setReviewError("");
          setChecked({ signature: signature(snapshot), keys: snapshot.map(row => row.key), review });
          // Show the model's times in the calendar's own zone, once.
          if (!normalized.current) {
            normalized.current = true;
            setRows(current => current.map((row, i) => {
              const check = review.drafts[i];
              if (!check?.start || row.key !== snapshot[i]?.key) return row;
              const event = { ...row.event, start: check.start, end: check.end };
              return { ...row, event, original: fields(event) };
            }));
          }
        })
        .catch(error => { if (live) setReviewError(errorText(error)); })
        .finally(() => { if (live) setChecking(false); });
    }, checked ? 300 : 0);
    return () => { live = false; window.clearTimeout(timer); };
  }, [current, refresh]);

  // Start on the first week with a proposal; keep the week valid as it changes.
  useEffect(() => {
    if (!review) return;
    if (!review.weeks.includes(week)) {
      const first = review.drafts.find(check => check.start)?.start;
      setWeek(first && review.weeks.includes(mondayOf(dayOf(first))) ? mondayOf(dayOf(first)) : review.weeks[0]);
    }
  }, [review]);

  // Badges beside times in the snipped area.
  useEffect(() => {
    if (!snip || !fresh) return;
    const badges = rows.flatMap(row => {
      const check = checkOf(row.key);
      const badge = check && row.selected && badgeFor(row.event, check.availability, lines);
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

  function edit(key: string, changes: Partial<Draft>) {
    setRows(current => current.map(row => row.key === key ? { ...row, event: { ...row.event, ...changes } } : row));
  }

  function open(key: string) {
    setFocus(key);
    const start = checkOf(key)?.start || rows.find(row => row.key === key)?.event.start;
    if (start && /^\d{4}-\d{2}-\d{2}/.test(start)) {
      const monday = mondayOf(dayOf(start));
      if (review?.weeks.includes(monday)) setWeek(monday);
    }
  }

  function addAnother() {
    const day = week || mondayOf(dayOf(review?.now ?? new Date().toISOString()));
    const event: Draft = { title: "", start: day + "T09:00", end: day + "T10:00", all_day: false, time_zone: zone, location: "", notes: "" };
    const key = crypto.randomUUID();
    setRows(current => [...current, { key, event, selected: true, original: "" }]);
    setFocus(key);
  }

  async function save(run: () => Promise<Booking>) {
    setNotice("");
    setBusy(true);
    try {
      const outcome = await run();
      if (outcome.kind === "review") {
        setReviewRequired(true);
        setRefresh(value => value + 1);
        if (outcome.changed[0]) open(outcome.changed[0]);
        setNotice("Your calendar changed since you looked. Check the updated week before adding.");
      } else {
        setResults(outcome);
        setReviewRequired(false);
      }
    } catch (error) { setNotice(errorText(error)); }
    finally { setBusy(false); }
  }

  function add() {
    void save(() => commands.addSelected(session, selected.map(row => ({
      key: row.key, event: row.event, calendar_id: calendarId, availability: checkOf(row.key)?.availability ?? "Unknown",
    })), connection ?? []));
  }

  // Everything the grid, month strip and problem list need, from the latest check.
  const statusOf = (key: string) => {
    const status = results?.rows.find(row => row.key === key)?.status;
    return status === "added" || status === "retry" || status === "failed" || status === "undone" ? status : undefined;
  };
  const proposals: Proposal[] = rows.map((row, index) => {
    const check = checkOf(row.key);
    const issues = check?.issues ?? [];
    return {
      key: row.key, index, title: row.event.title, allDay: row.event.all_day,
      start: check?.start ?? "", end: check?.end ?? "", selected: row.selected,
      edited: !!row.original && fields(row.event) !== row.original,
      problems: issues.length, status: statusOf(row.key),
      clashes: issues.flatMap(issue => issue.kind === "conflict" || issue.kind === "overlap" ? [{ start: issue.start, end: issue.end }] : []),
    };
  });
  const problems: Problem[] = rows.filter(row => row.selected).flatMap(row =>
    (checkOf(row.key)?.issues ?? []).map(issue => ({ key: row.key, title: row.event.title, issue })));
  const marks = useMemo(() => {
    const map = new Map<string, "ok" | "problem">();
    for (const item of proposals) {
      if (!item.start || !item.selected) continue;
      const day = dayOf(item.start);
      if (item.problems) map.set(day, "problem");
      else if (!map.has(day)) map.set(day, "ok");
    }
    return map;
  }, [checked, rows]);
  const days = week ? weekDays(week) : [];
  const weekIndex = review?.weeks.indexOf(week) ?? -1;
  const starts = proposals.filter(item => item.start).map(item => dayOf(item.start)).sort();
  const focused = rows.find(row => row.key === focus);
  const invalidSelected = selected.some(row => checkOf(row.key)?.issues.some(issue => issue.kind === "invalid"));
  const canAdd = !locked && fresh && !!connection && !!calendarId && selected.length > 0 && !invalidSelected;
  const addLabel = selected.length === 1 ? "Add 1 event" : `Add ${selected.length} events`;

  return <section className="calendar-review reveal" aria-label="Review calendar events">
    <header className="review-head">
      <CalendarDays size={17} />
      <div className="review-title">
        <h2>{rows.length === 1 ? "1 new event" : `${rows.length} new events`}</h2>
        <p className="muted">
          {starts.length ? rangeLabel(starts[0], starts[starts.length - 1]) : "No dates yet"}
          {" · "}
          {checking && !review ? "Checking your calendar…" : problems.length === 0 ? "No problems found" : problems.length === 1 ? "1 thing to check" : `${problems.length} things to check`}
        </p>
      </div>
      <label className="calendar-pick">Add to
        <select value={calendarId} disabled={locked || !calendars.length} onChange={change => setCalendarId(change.target.value)}>
          {!calendars.length && <option value="">No calendar</option>}
          {calendars.map(calendar => <option value={calendar.id} key={calendar.id}>{calendar.name}</option>)}
        </select>
      </label>
      <button type="button" className="icon-button" title="Check your calendar again" aria-label="Check your calendar again"
        onClick={() => setRefresh(value => value + 1)} disabled={busy}><RefreshCw size={15} className={checking ? "spinning" : undefined} /></button>
    </header>
    {(calendarError || review?.notice || reviewError) && <p className="message review-notice" role="status">{review?.notice || calendarError || reviewError}</p>}
    {review && !review.complete && !review.notice && <p className="muted review-notice">Some calendars only share part of your schedule, so a clash there may not show.</p>}
    <div className="review-body">
      <div className="review-main">
        <div className="week-nav">
          <button className="icon-button" aria-label="Previous week" disabled={weekIndex <= 0} onClick={() => setWeek(review!.weeks[weekIndex - 1])}><ChevronLeft size={16} /></button>
          <strong>{week ? rangeLabel(days[0], days[6]) : ""}</strong>
          <button className="icon-button" aria-label="Next week" disabled={!review || weekIndex >= review.weeks.length - 1} onClick={() => setWeek(review!.weeks[weekIndex + 1])}><ChevronRight size={16} /></button>
          {review && review.weeks.length > 1 && <span className="muted">Week {weekIndex + 1} of {review.weeks.length}</span>}
          <span className="legend" aria-hidden="true">
            <span><i className="swatch new" />New</span>
            <span><i className="swatch existing" />Your calendar</span>
            <span><i className="swatch problem" />Clash</span>
          </span>
        </div>
        {week && <div className="week-frame" key={week} data-stale={(!fresh && !!checked) || undefined}>
          <WeekGrid days={days} existing={review?.existing ?? []} proposals={proposals} now={review?.now ?? ""} focus={focus} onFocus={open} />
        </div>}
      </div>
      <aside className="review-side">
        {review && week && <MonthStrip weeks={review.weeks} week={week} marks={marks} today={dayOf(review.now)} onWeek={setWeek} />}
        <IssueList problems={problems} checking={checking} titleOf={titleOf} onOpen={open} />
        {focused ? <EventEditor key={focused.key} event={focused.event} selected={focused.selected} locked={locked}
          issues={checkOf(focused.key)?.issues ?? []} titleOf={titleOf}
          result={results?.rows.find(row => row.key === focused.key)}
          onOpen={results ? () => void commands.openEvent(results.id, focused.key).catch(error => setNotice(errorText(error))) : undefined}
          onEdit={changes => edit(focused.key, changes)}
          onSelect={on => setRows(current => current.map(row => row.key === focused.key ? { ...row, selected: on } : row))} />
          : <p className="muted editor-hint">Click an event on the calendar to check or change it.</p>}
      </aside>
    </div>
    {notice && <p className="message review-notice reveal" role="status">{notice}</p>}
    <footer className="review-actions">
      <span className="muted">{selected.length} of {rows.length} selected</span>
      <button className="text-button" disabled={locked} onClick={() => {
        const all = selected.length === rows.length;
        setRows(current => current.map(row => ({ ...row, selected: !all })));
      }}>{selected.length === rows.length ? "Select none" : "Select all"}</button>
      {!results && rows.length < MAX_EVENTS && <button className="text-button" disabled={busy} onClick={addAnother}><Plus size={14} /> Add another</button>}
      <span className="muted zone">Times in {zone}</span>
      {!results && <button className="primary" disabled={!canAdd} onClick={add}>
        {busy ? "Checking and saving…" : reviewRequired ? "Looks right, add them" : addLabel}</button>}
      {undo && results && <button className="secondary" disabled={busy} onClick={() => void save(() => commands.finishBatch(results.id, true))}>Undo</button>}
      {results?.rows.some(row => row.status === "retry") && <button className="secondary" disabled={busy}
        onClick={() => void save(() => commands.finishBatch(results.id, false))}>{busy ? "Trying again…" : "Try saving again"}</button>}
    </footer>
  </section>;
}
