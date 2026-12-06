// The calendar review: proposed events on a week grid with everything already
// on your calendars, problems flagged, and nothing saved until you click Add.
// Rust checks every proposal (calendar_review) and re-checks again right
// before writing (add_selected).

import { CalendarDays, ChevronLeft, ChevronRight, Plus } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { commands } from "../../ipc/commands";
import {
  errorText, type Availability, type Badge, type Booking, type Calendar, type DeadlinePreferences, type Draft, type EditorField, type Line, type PageInfo, type Results, type Review,
} from "../../ipc/types";
import { addDays, dated, dayOf, mondayOf, rangeLabel, spanLabel, weekDays } from "./dates";
import { EventEditor } from "./EventEditor";
import { IssueList, type Problem } from "./IssueList";
import { MonthStrip } from "./MonthStrip";
import { TaskPane, useTasks, type TaskRange } from "./TaskPane";
import { WeekGrid, type Proposal } from "./WeekGrid";
import "./calendar.css";

export const availabilityLabel: Record<Availability, string> = { Free: "Free", Busy: "Conflict", Unknown: "Can't tell" };
const MAX_EVENTS = 24;

type Row = { key: string; event: Draft; selected: boolean; original: string; sourceIndex?: number; practiceFor?: string };
type Checked = { signature: string; keys: string[]; review: Review };

const fields = (event: Draft) => JSON.stringify(event);
const signature = (rows: Row[]) => JSON.stringify(rows.map(row => [row.key, row.selected, fields(row.event)]));
const makeRow = (event: Draft, sourceIndex: number): Row => ({ key: crypto.randomUUID(), event, selected: true, original: fields(event), sourceIndex });

/** A re-read proposal with the fields the user already changed kept as they edited them. */
function mergeKeepingEdits(row: Row, next: Draft): Row {
  const original: Draft = row.original ? JSON.parse(row.original) : next;
  const event = { ...next };
  for (const field of ["title", "notes", "location"] as const) {
    if (row.event[field] !== original[field]) event[field] = row.event[field];
  }
  if (row.event.start !== original.start || row.event.end !== original.end || row.event.all_day !== original.all_day) {
    Object.assign(event, { start: row.event.start, end: row.event.end, all_day: row.event.all_day });
  }
  if (JSON.stringify(row.event.assumptions) !== JSON.stringify(original.assumptions)) event.assumptions = row.event.assumptions;
  if (row.event.assignment_reminder !== original.assignment_reminder) event.assignment_reminder = row.event.assignment_reminder;
  return { ...row, event, original: fields(next) };
}

const LEAD_UNITS: [number, string][] = [[10080, "week"], [1440, "day"], [60, "hour"], [1, "minute"]];

/** "1 day and 1 hour before", from the lead times in Settings. */
export function reminderLabel(leads: number[]) {
  const names = leads.map(minutes => {
    const [size, unit] = LEAD_UNITS.find(([size]) => minutes % size === 0) ?? LEAD_UNITS[3];
    const count = minutes / size;
    return count + " " + unit + (count === 1 ? "" : "s");
  });
  return names.length === 1 ? names[0] + " before" : names.slice(0, -1).join(", ") + " and " + names[names.length - 1] + " before";
}

function todayIn(zone: string) {
  const parts = new Intl.DateTimeFormat("en", { timeZone: zone, year: "numeric", month: "2-digit", day: "2-digit" })
    .formatToParts(new Date());
  return ["year", "month", "day"].map(type => parts.find(part => part.type === type)?.value).join("-");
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

export function CalendarReview({ drafts, zone, preferred, lines, page, session, snip, autoFocus, extracting, warnings }: {
  drafts: Draft[]; zone: string; preferred: string; lines: Line[]; page?: PageInfo; session: number; snip: boolean; autoFocus: boolean; extracting: boolean; warnings: string[];
}) {
  const [rows, setRows] = useState<Row[]>(() => drafts.map(makeRow));
  const [checked, setChecked] = useState<Checked | null>(null);
  const [checking, setChecking] = useState(true);
  const [reviewError, setReviewError] = useState("");
  const [calendars, setCalendars] = useState<Calendar[]>([]);
  const [calendarId, setCalendarId] = useState("");
  const [connection, setConnection] = useState<number[] | null>(null);
  const [calendarError, setCalendarError] = useState("");
  const [weekOverride, setWeek] = useState("");
  const [focus, setFocus] = useState("");
  const [showEditor, setShowEditor] = useState(false);
  const [fieldFocus, setFieldFocus] = useState<{ field: EditorField; sequence: number }>();
  const [blockFocus, setBlockFocus] = useState<{ key: string; sequence: number } | null>(null);
  const [taskRange, setTaskRange] = useState<TaskRange | null>(null);
  const sequence = useRef(0);
  const taskSection = useRef<HTMLElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const initialFocus = useRef(false);
  const streamed = useRef(drafts.length);
  const forced = useRef(0);
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [retryingRow, setRetryingRow] = useState<string | null>(null);
  const [results, setResults] = useState<Results | null>(null);
  const [undo, setUndo] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [prefs, setPrefs] = useState<DeadlinePreferences | null>(null);
  const [practiceNote, setPracticeNote] = useState("");
  const [plannedStarts, setPlannedStarts] = useState<Record<string, string>>({});
  const planned = useRef(new Set<string>());
  const [pageName, setPageName] = useState(page?.name ?? "");
  const [pageAbout, setPageAbout] = useState(page?.about ?? "");
  const [remember, setRemember] = useState(!!page?.site);
  const [applying, setApplying] = useState(false);

  const current = signature(rows);
  const review = checked?.review ?? null;
  const initialDay = rows.map(row => row.event.start).find(dated);
  const week = weekOverride || mondayOf(initialDay ? dayOf(initialDay) : dayOf(review?.now ?? todayIn(zone)));
  const days = weekDays(week);
  const calendarKey = JSON.stringify([current, week, refresh]);
  const fresh = checked?.signature === calendarKey && !checking && !reviewError;
  const candidates = rows.map(row => ({ event: row.event, selected: row.selected }));
  const taskSignature = JSON.stringify(rows.map(row => [row.key, row.selected, row.event.start, row.event.end,
    row.event.all_day, row.event.time_zone]));
  const tasks = useTasks(session, candidates, taskSignature, days);
  const indexOf = (key: string) => checked?.keys.indexOf(key) ?? -1;
  const checkOf = (key: string) => { const index = indexOf(key); return index >= 0 ? review?.drafts[index] : undefined; };
  const selected = rows.filter(row => row.selected);
  const locked = busy || !!results;
  const rowCount = useRef(rows.length);
  rowCount.current = rows.length;
  const titleOf = (index: number) => rows.find(row => row.key === checked?.keys[index])?.event.title || "New event";

  useEffect(() => {
    if (autoFocus && !initialFocus.current) {
      initialFocus.current = true;
      heading.current?.focus({ preventScroll: true });
    }
  }, [autoFocus]);

  useEffect(() => {
    const offset = streamed.current;
    const added = drafts.slice(offset);
    if (!added.length) return;
    streamed.current = drafts.length;
    const incoming = added.map((event, i) => makeRow(event, offset + i));
    setRows(previous => [...previous, ...incoming].slice(0, MAX_EVENTS));
  }, [drafts]);

  // Calendars to add to (writable ones, preferring the skill's, then primary).
  useEffect(() => {
    let live = true;
    setConnection(null);
    setCalendarError("");
    commands.calendars().then(({ calendars: list, connection: identity }) => {
      if (!live) return;
      const writable = list.filter(calendar => calendar.writable && calendar.grants?.includes("write"));
      setCalendars(writable);
      setConnection(identity);
      setCalendarId(previous => writable.some(c => c.id === previous) ? previous :
        writable.find(c => c.id === preferred)?.id ?? writable.find(c => c.primary)?.id ?? writable[0]?.id ?? "");
      setCalendarError(writable.length ? "" : list.some(calendar => calendar.grants == null)
        ? "Update Scheduley to verify which calendars can accept new events."
        : "None of your shared calendars allow new events.");
    }).catch(error => { if (live) { setCalendars([]); setCalendarId(""); setCalendarError(errorText(error)); } });
    return () => { live = false; };
  }, [preferred, refresh]);

  useEffect(() => {
    let live = true;
    setChecking(true);
    setReviewError("");
    const requery = forced.current !== refresh;
    const timer = window.setTimeout(() => {
      forced.current = refresh;
      commands.calendarReview(session, candidates, week, requery)
        .then(review => {
          if (live) setChecked({ signature: calendarKey, keys: rows.map(row => row.key), review });
        })
        .catch(error => { if (live) setReviewError(errorText(error)); })
        .finally(() => { if (live) setChecking(false); });
    }, requery || !checked ? 0 : 250);
    return () => { live = false; window.clearTimeout(timer); };
  }, [session, calendarKey]);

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
    setUndo(results.undo_ms > 0 && results.rows.some(row => row.status === "added" || row.status === "reminder_retry"));
    const timer = window.setTimeout(() => setUndo(false), results.undo_ms);
    return () => window.clearTimeout(timer);
  }, [results]);

  function edit(key: string, changes: Partial<Draft>) {
    setRows(current => current.map(row => {
      if (row.key !== key) return row;
      const event = { ...row.event, ...changes };
      if (event.assumptions) {
        event.assumptions = { ...event.assumptions };
        if (changes.start !== undefined) event.assumptions.ambiguous_date = "";
        if (changes.end !== undefined) event.assumptions.assumed_end = false;
        if (changes.location !== undefined) event.assumptions.alternative_venues = [];
      }
      return { ...row, event };
    }));
  }

  function select(key: string, selected: boolean) {
    setRows(current => current.map(row => row.key === key ? { ...row, selected } : row));
  }

  async function retryRow(target: Row) {
    if (target.sourceIndex === undefined || locked || extracting || retryingRow) return;
    setRetryingRow(target.key);
    setNotice("");
    try {
      const next = await commands.retryScheduleRow(session, target.sourceIndex);
      setRows(current => current.map(row => row.key === target.key ? mergeKeepingEdits(row, next) : row));
      setNotice("Row re-read. Check the details against the screenshot.");
    } catch (error) { setNotice(errorText(error)); }
    finally { setRetryingRow(null); }
  }

  const isDeadline = (row: Row) => row.event.assignment_reminder !== undefined && !row.practiceFor;

  async function applyPage() {
    if (!page || locked || extracting || applying) return;
    setApplying(true);
    setNotice("");
    try {
      const [next, saved] = await commands.applyPageContext(session, pageName, pageAbout, remember);
      setRows(current => current.map(row => isDeadline(row) ? mergeKeepingEdits(row, next) : row));
      setNotice(saved.remembered ? "Applied. Clickiee will remember this for " + saved.site + "." : "Applied.");
    } catch (error) { setNotice(errorText(error)); }
    finally { setApplying(false); }
  }

  // Proposes practice sessions in free time before a deadline. They are ordinary
  // unsaved rows: nothing reaches the calendar until Add.
  async function planPractice(target: Row, replace: boolean) {
    try {
      const plan = await commands.planPractice(session, target.event);
      const room = Math.max(0, MAX_EVENTS - rowCount.current + (replace ? rows.filter(row => row.practiceFor === target.key && fields(row.event) === row.original).length : 0));
      const added = plan.drafts.slice(0, room).map((event): Row => ({
        key: crypto.randomUUID(), event, selected: true, original: fields(event), practiceFor: target.key,
      }));
      setRows(current => {
        const kept = replace ? current.filter(row => !(row.practiceFor === target.key && fields(row.event) === row.original)) : current;
        return [...kept, ...added].slice(0, MAX_EVENTS);
      });
      setPlannedStarts(current => ({ ...current, [target.key]: target.event.start }));
      const day = dated(target.event.start) ? new Date(dayOf(target.event.start) + "T00:00").toLocaleDateString("en", { month: "short", day: "numeric" }) : "the deadline";
      const found = added.length
        ? added.length + " practice " + (added.length === 1 ? "session fits" : "sessions fit") + " your free time before " + day + "."
        : "";
      const cut = plan.drafts.length > added.length ? "Some practice sessions were left out to stay within " + MAX_EVENTS + " events." : "";
      setPracticeNote([found, cut, plan.notice].filter(Boolean).join(" "));
    } catch { /* The session ended or the deadline is not plannable. */ }
  }

  useEffect(() => {
    let live = true;
    commands.deadlinePreferences().then(value => { if (live) setPrefs(value); }).catch(() => {});
    return () => { live = false; };
  }, []);

  // Once for each deadline row, after reading finishes.
  useEffect(() => {
    if (extracting) return;
    for (const row of rows) {
      if (!isDeadline(row) || planned.current.has(row.key)) continue;
      planned.current.add(row.key);
      void planPractice(row, false);
    }
  }, [rows, extracting]);

  const replanFor = rows.find(row => isDeadline(row) && row.key in plannedStarts && plannedStarts[row.key] !== row.event.start && dated(row.event.start));

  function open(key: string, field: EditorField = "title") {
    setShowEditor(true);
    setBlockFocus(null);
    setFocus(key);
    setFieldFocus(field ? { field, sequence: ++sequence.current } : undefined);
    const start = checkOf(key)?.start || rows.find(row => row.key === key)?.event.start;
    if (start && dated(start)) setWeek(mondayOf(dayOf(start)));
  }

  function openTasks(start: string, end = start) {
    setShowEditor(false);
    setTaskRange({ start, end, sequence: ++sequence.current });
  }

  function openIssue({ key, issue }: Problem) {
    switch (issue.kind) {
      case "workload":
        setWeek(mondayOf(issue.start));
        openTasks(issue.start, issue.end);
        break;
      case "overlap": {
        const other = checked?.keys[issue.with];
        if (other) open(other);
        break;
      }
      case "conflict": case "duplicate": case "transition":
        setWeek(mondayOf(issue.kind === "conflict" ? dayOf(issue.start) : issue.day));
        setBlockFocus({ key: issue.block, sequence: ++sequence.current });
        break;
      case "assumption": case "invalid": open(key, issue.field); break;
      case "past": open(key, "start"); break;
    }
  }

  function addAnother() {
    const day = week || mondayOf(dayOf(review?.now ?? new Date().toISOString()));
    const event: Draft = { title: "", start: day + "T09:00", end: day + "T10:00", all_day: false, time_zone: zone, location: "", notes: "" };
    const key = crypto.randomUUID();
    setRows(current => [...current, { key, event, selected: true, original: "" }]);
    setFocus(key);
    setShowEditor(true);
    setFieldFocus({ field: "title", sequence: ++sequence.current });
  }

  async function save(run: () => Promise<Booking>) {
    setNotice("");
    setBusy(true);
    try {
      const outcome = await run();
      if (outcome.kind === "review") {
        setRefresh(value => value + 1);
        if (outcome.changed[0]) open(outcome.changed[0]);
        setNotice("Your calendar changed since you looked. Check the updated week before adding.");
      } else {
        setResults(outcome);
        setShowEditor(true);
        const saved = outcome.rows.find(result => result.status !== "added") ?? outcome.rows[0];
        if (saved) setFocus(saved.key);
      }
    } catch (error) { setNotice(errorText(error)); }
    finally { setBusy(false); }
  }

  function add() {
    void save(() => commands.addSelected(session, selected.map(row => ({
      key: row.key, event: row.event, calendar_id: calendarId, availability: checkOf(row.key)?.availability ?? "Unknown",
      availability_key: checkOf(row.key)?.availability_key ?? "",
    })), connection ?? []));
  }

  // Everything the grid, month strip and problem list need, from the latest check.
  const statusOf = (key: string) => {
    const status = results?.rows.find(row => row.key === key)?.status;
    if (status === "reminder_retry" || status === "cancel_retry") return "retry";
    return status === "added" || status === "retry" || status === "failed" || status === "undone" ? status : undefined;
  };
  const proposals: Proposal[] = rows.map((row, index) => {
    const check = checkOf(row.key);
    const issues = fresh ? check?.issues ?? [] : [];
    const event = row.event;
    const hasRange = dated(event.start) && dated(event.end) && event.start < event.end;
    const start = fresh ? check?.start ?? "" : hasRange ? event.start : "";
    const end = fresh ? check?.end ?? "" : hasRange ? event.end : "";
    return {
      key: row.key, index, title: row.event.title, allDay: row.event.all_day,
      start, end, selected: row.selected,
      edited: !!row.original && fields(row.event) !== row.original,
      problems: issues.length, status: statusOf(row.key),
      clashes: issues.flatMap(issue => issue.kind === "conflict" || issue.kind === "overlap" ? [{ start: issue.start, end: issue.end }] : []),
    };
  });
  const problems: Problem[] = fresh ? rows.filter(row => row.selected).flatMap(row =>
    (checkOf(row.key)?.issues ?? []).map(issue => ({ key: row.key, title: row.event.title, issue }))) : [];
  if (tasks.fresh) {
    for (const { draft, ...workload } of tasks.data?.workload ?? []) {
      const row = rows[draft];
      if (row?.selected) problems.push({ key: row.key, title: row.event.title, issue: { kind: "workload", ...workload } });
    }
  }
  const marks = new Map<string, "ok" | "problem">();
  for (const row of selected) {
    if (!dated(row.event.start)) continue;
    const day = dayOf(row.event.start);
    if (problems.some(p => p.key === row.key && (p.issue.kind !== "workload" ||
      p.issue.weekly || p.issue.count >= 3))) marks.set(day, "problem");
    else if (!marks.has(day)) marks.set(day, "ok");
  }
  const focused = rows.find(row => row.key === focus) ?? rows[0];
  const event = focused?.event;
  const detail = event ? spanLabel(event.start, event.end, event.all_day) : "";
  const invalidSelected = selected.some(row => checkOf(row.key)?.issues.some(issue => issue.kind === "invalid"));
  const canAdd = !locked && !retryingRow && !extracting && streamed.current === drafts.length && fresh && !!connection && !!calendarId && selected.length > 0 && !invalidSelected;
  const addLabel = selected.length === 1 ? "Add 1 event" : "Add " + selected.length + " events";
  const taskUnavailable = !!tasks.error || !!tasks.data?.unavailable.length;
  const calendarUnavailable = !!reviewError || (fresh && !review?.complete);
  const allClear = fresh && tasks.fresh && review?.complete && !taskUnavailable && selected.length > 0
    && !problems.some(problem => problem.issue.kind !== "workload" || problem.issue.weekly || problem.issue.count >= 3);
  const availabilityNotice = reviewError || review?.notice ||
    (review?.unavailable.length ? "Calendar checks unavailable for " + review.unavailable.join(", ") + "." : "Calendar checks unavailable.");
  const weekCount = tasks.fresh ? tasks.data?.weeks[week] ?? 0 : 0;

  return <section className="calendar-review reveal" aria-label="Review calendar events">
    <header className="review-head">
      <CalendarDays size={17} />
      <div className="review-title">
        <p className="review-count">Calendar review · {rows.length} {rows.length === 1 ? "proposal" : "proposals"}</p>
        <h2 ref={heading} tabIndex={-1}>{event?.title || (rows.length ? "Untitled event" : "New calendar event")}</h2>
        <p className="muted">{[detail || "Date and time needed", event?.location].filter(Boolean).join(" · ")}</p>
      </div>
      {focused && <button className="secondary" onClick={() => open(focused.key)}>Event details</button>}
      <label className="calendar-pick">Add to
        <select value={calendarId} disabled={locked || !calendars.length} onChange={change => setCalendarId(change.target.value)}>
          {!calendars.length && <option value="">{calendarError ? "No destination available" : "Loading calendars…"}</option>}
          {calendars.map(calendar => <option value={calendar.id} key={calendar.id}>{calendar.name}</option>)}
        </select>
      </label>
    </header>
    <div className="review-coverage" role="status" aria-live="polite" aria-atomic="true">
      {extracting && <span>{snip ? "Reading the remaining events…" : "Reading the rest of the selection…"}</span>}
      {!extracting && allClear && <span className="good">No conflicts found</span>}
      {practiceNote && <span>{practiceNote}{replanFor && !locked && !extracting && <>{" "}
        <button className="text-button" onClick={() => void planPractice(replanFor, true)}>Re-plan practice</button></>}</span>}
      {!practiceNote && replanFor && !locked && !extracting && <span>
        <button className="text-button" onClick={() => void planPractice(replanFor, true)}>Re-plan practice</button></span>}
      {checking && <span>Checking calendars…</span>}
      {tasks.loading && <span>Checking Google Tasks…</span>}
      {!checking && calendarUnavailable && <span>
        {availabilityNotice} <button className="text-button" onClick={() => setRefresh(value => value + 1)}>Retry calendar check</button>
      </span>}
      {!tasks.loading && taskUnavailable && <span>
        {fresh && review?.complete ? "Calendar checked. " : ""}Tasks unavailable.
        {" "}{tasks.error || tasks.data?.unavailable.join(" ")}
        {" "}<button className="text-button" onClick={tasks.retryRead}>Retry tasks</button>
      </span>}
      {calendarError && <span>{calendarError} <button className="text-button"
        onClick={() => setRefresh(value => value + 1)}>Reload destinations</button></span>}
      {!checking && !tasks.loading && problems.length > 0 &&
        <span className="sr-only">{problems.length} findings for the selected proposals.</span>}
    </div>
    <IssueList problems={allClear ? [] : problems} titleOf={titleOf} onOpen={openIssue} locked={locked}
          onLeaveOut={key => select(key, false)} onExisting={link => void commands.openExisting(session, link).catch(error => setNotice(errorText(error)))} />
    {snip && page && rows.some(isDeadline) && <details className="page-context" open={!page.remembered}>
      <summary>About this page{page.remembered ? " · remembered" : ""}</summary>
      <fieldset disabled={locked || extracting || applying}>
        <label className="field">Course or site name
          <input value={pageName} maxLength={60} placeholder="Course or site" onChange={change => setPageName(change.target.value)} /></label>
        <label className="field">About
          <textarea rows={3} maxLength={500} value={pageAbout} placeholder="Anything worth keeping with these events"
            onChange={change => setPageAbout(change.target.value)} /></label>
        {page.site && <label className="check"><input type="checkbox" checked={remember} onChange={change => setRemember(change.target.checked)} />
          {" "}Remember for {page.site}</label>}
        <button type="button" className="secondary" onClick={() => void applyPage()}>{applying ? "Applying…" : "Apply"}</button>
      </fieldset>
    </details>}
    <div className="review-body">
      <div className="review-main">
        <div className="week-nav">
          <button className="icon-button" aria-label="Previous week" onClick={() => setWeek(addDays(week, -7))}><ChevronLeft size={16} /></button>
          <strong>{rangeLabel(days[0], days[6])}</strong>
          <button className="icon-button" aria-label="Next week" onClick={() => setWeek(addDays(week, 7))}><ChevronRight size={16} /></button>
          {weekCount > 0 && <button className="week-tasks text-button" data-busy={weekCount >= 10 || undefined}
            onClick={() => openTasks(days[0], days[6])}>{weekCount} open {weekCount === 1 ? "task" : "tasks"} this week</button>}
          <span className="legend" aria-hidden="true">
            <span><i className="swatch new" />New</span>
            <span><i className="swatch existing" />Calendar</span>
            <span><i className="swatch problem" />Clash</span>
          </span>
        </div>
        <div className="week-frame" data-stale={!fresh && !!review || undefined}>
          <WeekGrid days={days} existing={review?.existing ?? []} proposals={proposals} now={review?.now ?? todayIn(zone)}
            focus={focused?.key ?? ""} onFocus={open} blockFocus={blockFocus}
            counts={tasks.fresh ? tasks.data?.days ?? {} : {}} dragging={!!tasks.dragging} target={tasks.target}
            onTarget={tasks.setTarget} onDrop={tasks.drop} onTasks={openTasks} />
        </div>
      </div>
      <aside className="review-side">
        {focused?.sourceIndex !== undefined && focused.sourceIndex < warnings.length && (warnings[focused.sourceIndex] || showEditor) && <div role="status">
          {warnings[focused.sourceIndex]} <button className="text-button" disabled={locked || extracting || !!retryingRow}
            onClick={() => void retryRow(focused)}>{retryingRow === focused.key ? "Reading…" : "Retry this row"}</button>
        </div>}
        {showEditor && <button className="text-button back-tasks" onClick={() => setShowEditor(false)}>Back to Google Tasks</button>}
        {rows.length > 1 && <label className="field proposal-pick">Proposal
          <select value={focused?.key ?? ""} onChange={event => open(event.target.value)}>
            {rows.map(row => <option value={row.key} key={row.key}>{(row.event.title || "Untitled event") + (row.practiceFor ? " · suggested" : "")}</option>)}
          </select>
        </label>}
        {showEditor && focused && <EventEditor key={focused.key} event={focused.event} selected={focused.selected} locked={locked}
          issues={fresh ? checkOf(focused.key)?.issues.filter(issue => issue.kind === "invalid" || issue.kind === "assumption" || issue.kind === "past") ?? [] : []}
          titleOf={titleOf} focus={fieldFocus} reminderLabel={reminderLabel(prefs?.reminders ?? [1440, 60])} remindersOff={!!prefs && prefs.reminders.length === 0} practice={!!focused.practiceFor}
          result={results?.rows.find(row => row.key === focused.key)}
          onOpen={results ? () => void commands.openEvent(results.id, focused.key).catch(error => setNotice(errorText(error))) : undefined}
          onEdit={changes => edit(focused.key, changes)} onSelect={on => select(focused.key, on)} />}
        <div hidden={showEditor}><TaskPane tasks={tasks} focus={taskRange}
          proposalDay={event && dated(event.start) ? dayOf(event.start) : ""} section={taskSection} /></div>
        <MonthStrip week={week} marks={marks} today={dayOf(review?.now ?? todayIn(zone))} onWeek={setWeek} />
      </aside>
    </div>
    {notice && <p className="message review-notice reveal" role="status">{notice}</p>}
    <footer className="review-actions">
      <span className="muted">{selected.length} of {rows.length} selected</span>
      <button className="text-button" disabled={locked} onClick={() => {
        const all = selected.length === rows.length;
        setRows(current => current.map(row => ({ ...row, selected: !all })));
      }}>{selected.length === rows.length ? "Select none" : "Select all"}</button>
      {!results && rows.length < MAX_EVENTS && <button className="text-button" disabled={locked || extracting} onClick={addAnother}><Plus size={14} /> Add another</button>}
      <span className="muted zone">Times in {zone}</span>
      {!results && <button className="primary" disabled={!canAdd} onClick={add}>
        {busy ? "Checking and saving…" : addLabel}</button>}
      {undo && results && <button className="secondary" disabled={busy} onClick={() => void save(() => commands.finishBatch(results.id, true))}>Undo</button>}
      {results?.rows.some(row => ["retry", "reminder_retry", "cancel_retry"].includes(row.status)) && <button className="secondary" disabled={busy}
        onClick={() => void save(() => commands.finishBatch(results.id, false))}>{busy ? "Trying again…" : "Retry unfinished changes"}</button>}
    </footer>
  </section>;
}
