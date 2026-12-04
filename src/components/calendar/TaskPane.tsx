import { GripVertical } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type DragEvent, type RefObject } from "react";
import { commands } from "../../ipc/commands";
import { useEvent } from "../../ipc/events";
import { errorText, type Candidate, type Task, type TaskChange, type TaskReview } from "../../ipc/types";
import { dayMonthLabel, monthLabel, rangeLabel, weekdayLabel } from "./dates";

export type TaskRange = { start: string; end: string; sequence: number };
type Pending = { task: Task; change: TaskChange; connection: number[] };

const taskKey = (task: Task) => JSON.stringify([task.list_id, task.id]);
export const targetLabel = (day: string) => weekdayLabel(day) + " " + dayMonthLabel(day);

export function useTasks(session: number, candidates: Candidate[], signature: string, visibleDays: string[]) {
  const [response, setResponse] = useState<{ key: string; review: TaskReview } | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [refresh, setRefresh] = useState(0);
  const forced = useRef(0);
  const [extraYears, setExtraYears] = useState<number[]>([]);
  const [notice, setNotice] = useState("");
  const [pending, setPending] = useState<Pending | null>(null);
  const [saving, setSaving] = useState(false);
  const [dragging, setDragging] = useState<Task | null>(null);
  const [target, setTarget] = useState("");
  const drag = useRef<{ task: Task; registered: Promise<void> } | null>(null);
  const request = useRef(0);
  const yearsKey = [...new Set([...visibleDays.map(day => Number(day.slice(0, 4))), ...extraYears])].sort().join(",");
  const key = JSON.stringify([signature, yearsKey, refresh]);
  const fresh = response?.key === key && !loading && !error;

  useEffect(() => {
    const current = ++request.current;
    const requery = forced.current !== refresh;
    setLoading(true);
    setError("");
    const timer = window.setTimeout(() => {
      forced.current = refresh;
      commands.taskReview(session, candidates, yearsKey ? yearsKey.split(",").map(Number) : [], requery)
        .then(review => { if (request.current === current) setResponse({ key, review }); })
        .catch(error => { if (request.current === current) setError(errorText(error)); })
        .finally(() => { if (request.current === current) setLoading(false); });
    }, refresh || !response ? 0 : 250);
    return () => { request.current++; window.clearTimeout(timer); };
  }, [session, key]);

  function retryRead() {
    setRefresh(value => value + 1);
  }

  async function save(operation: Pending) {
    setSaving(true);
    setPending(null);
    setNotice("");
    try {
      const { task, change, connection } = operation;
      const result = await commands.moveTask(session, task.list_id, task.id, change, connection);
      if (result.status === "failed") {
        setNotice(result.message);
        if (result.retryable) setPending(operation);
        else retryRead();
        return;
      }
      const confirmed = result.task;
      const destination = confirmed?.planned_date;
      if (destination) {
        const year = Number(destination.slice(0, 4));
        setExtraYears(previous => previous.includes(year) ? previous : [...previous, year].slice(-48));
      }
      ++request.current;
      setResponse(previous => {
        if (!previous) return previous;
        const tasks = previous.review.tasks.filter(item => taskKey(item) !== taskKey(task));
        if (confirmed?.planned_date) tasks.push(confirmed);
        return { ...previous, review: { ...previous.review, tasks } };
      });
      retryRead();
      if (result.status === "conflict") {
        setNotice(confirmed ? "This task changed elsewhere. Review its latest date before moving it again." : "This task is no longer available.");
      } else if (destination) {
        setNotice(confirmed.title + " moved to " + targetLabel(destination) + ".");
      }
    } catch (error) {
      setNotice(errorText(error));
    } finally {
      setSaving(false);
    }
  }

  function move(task: Task, day: string) {
    const connection = response?.review.connection;
    if (!connection || !fresh || !task.writable || task.completed || saving || day === task.planned_date) return;
    void save({ task, connection, change: { operation_id: crypto.randomUUID(), planned_date: day, version: task.version } });
  }

  function endDrag() {
    const active = drag.current;
    drag.current = null;
    setDragging(null);
    setTarget("");
    if (active) void active.registered.then(() => commands.taskDrag(session, false)).catch(() => {});
  }

  function startDrag(event: DragEvent, task: Task) {
    if (!fresh || saving || task.completed || !task.writable) { event.preventDefault(); return; }
    event.dataTransfer.effectAllowed = "move";
    event.dataTransfer.setData("application/x-clickiee-task", taskKey(task));
    drag.current = { task, registered: commands.taskDrag(session, true) };
    void drag.current.registered.catch(endDrag);
    setDragging(task);
  }

  function drop(event: DragEvent, day: string) {
    const task = drag.current?.task;
    if (!task || event.dataTransfer.getData("application/x-clickiee-task") !== taskKey(task)) return;
    event.preventDefault();
    endDrag();
    move(task, day);
  }

  useEvent("task-drag-cancelled", cancelled => {
    if (cancelled === session) endDrag();
  });
  useEffect(() => {
    function escape(event: KeyboardEvent) {
      if (event.key === "Escape" && drag.current) {
        event.preventDefault();
        endDrag();
      }
    }
    window.addEventListener("keydown", escape, true);
    return () => {
      window.removeEventListener("keydown", escape, true);
      const active = drag.current;
      if (active) void active.registered.then(() => commands.taskDrag(session, false)).catch(() => {});
    };
  }, [session]);

  return {
    data: response?.review, error, loading, fresh,
    saving, notice, retryRead, move, startDrag, endDrag, drop, dragging, target, setTarget,
    retryMove: pending ? () => void save(pending) : undefined,
  };
}

export function TaskPane({ tasks, focus, proposalDay, section }: {
  tasks: ReturnType<typeof useTasks>;
  focus: TaskRange | null;
  proposalDay: string;
  section: RefObject<HTMLElement | null>;
}) {
  const [filter, setFilter] = useState<"open" | "completed" | "all">("open");
  const [scope, setScope] = useState<TaskRange | "proposal" | null>("proposal");
  const range = scope === "proposal" ? (proposalDay ? { start: proposalDay, end: proposalDay } : null) : scope;
  const [editing, setEditing] = useState("");
  const [newDate, setNewDate] = useState("");
  useEffect(() => {
    if (!focus) return;
    setFilter("open");
    setScope(focus);
    section.current?.focus();
  }, [focus, section]);
  const months = useMemo(() => {
    const grouped = new Map<string, Task[]>();
    for (const task of [...(tasks.data?.tasks ?? [])].sort((a, b) =>
      (a.planned_date ?? "").localeCompare(b.planned_date ?? "") || a.title.localeCompare(b.title))) {
      const day = task.planned_date;
      if (!day || filter === "open" && task.completed || filter === "completed" && !task.completed
          || range && (day < range.start || day > range.end)) continue;
      const month = day.slice(0, 7) + "-01";
      const group = grouped.get(month) ?? [];
      group.push(task);
      grouped.set(month, group);
    }
    return grouped;
  }, [tasks.data?.tasks, filter, range?.start, range?.end]);

  return <section className="task-pane card" ref={section} tabIndex={-1} aria-label="Google Tasks">
    <header>
      <h3>Google Tasks</h3>
      <label className="task-filter"><span className="sr-only">Task status</span>
        <select value={filter} onChange={event => setFilter(event.target.value as typeof filter)}>
          <option value="open">Open</option><option value="completed">Completed</option><option value="all">All</option>
        </select>
      </label>
    </header>
    {range && <p className="task-range">
      {rangeLabel(range.start, range.end)} <button className="text-button" onClick={() => setScope(null)}>Show all months</button>
    </p>}
    {tasks.dragging && <p className="task-move-target" role="status" aria-live="polite">
      {tasks.target ? "Move to " + targetLabel(tasks.target) : "Drag to a day header. Escape cancels."}
    </p>}
    {!tasks.loading && !months.size && (tasks.error || !!tasks.data?.unavailable.length) &&
      <p className="muted">Task coverage is incomplete.</p>}
    {!months.size && !tasks.loading && tasks.data && !tasks.data.unavailable.length && !tasks.error &&
      <p className="muted">No {filter === "all" ? "" : filter + " "}tasks planned for {range ? "these dates" : "this review"}.</p>}
    {[...months.entries()].map(([month, entries]) => <section key={month} className="task-month">
      <h4>{monthLabel(month)}</h4>
      <ul>{entries.map(task => {
        const key = taskKey(task);
        const eligible = task.writable && !task.completed;
        const day = task.planned_date!;
        return <li key={key} data-past={day < (tasks.data?.today ?? "") || undefined}>
          <div className="task-row">
            {eligible && <span className="task-grip" draggable={!tasks.saving && tasks.fresh} title="Drag onto a day header"
              onDragStart={event => tasks.startDrag(event, task)} onDragEnd={tasks.endDrag}>
              <GripVertical size={15} aria-hidden />
            </span>}
            <div>
              <strong>{task.title}</strong>
              <span className="muted">{targetLabel(day)} · {task.list_name}</span>
              <span className="task-access muted">
                {task.completed ? "Completed" : day < (tasks.data?.today ?? "") ? "Past planned date" : "Upcoming"}
                {task.assigned ? " · Assigned" : ""}{!eligible && !task.completed ? " · Read-only" : ""}
              </span>
            </div>
          </div>
          {eligible && editing !== key && <button className="text-button" disabled={tasks.saving || !tasks.fresh}
            onClick={() => { setEditing(key); setNewDate(day); }}>Change date…</button>}
          {eligible && editing === key && <form className="task-date" onSubmit={event => {
            event.preventDefault();
            tasks.move(task, newDate);
            setEditing("");
          }}>
            <label className="field">New planned date
              <input autoFocus type="date" min="0001-01-01" max="9998-12-31" required value={newDate}
                onChange={event => setNewDate(event.target.value)} />
            </label>
            <button className="secondary" type="submit" disabled={!newDate || tasks.saving || !tasks.fresh}>Save date</button>
            <button className="text-button" type="button" onClick={() => setEditing("")}>Cancel</button>
          </form>}
        </li>;
      })}</ul>
    </section>)}
    <p aria-live="polite" role="status" className="task-status">{tasks.saving ? "Saving planned date…" : tasks.notice}</p>
    {tasks.retryMove && <button className="secondary" disabled={tasks.saving} onClick={tasks.retryMove}>Retry move</button>}
  </section>;
}
