// One week as a 2D grid: days across, hours down. Existing events are muted,
// proposed ones are mint with a dashed edge, and where a proposal collides
// with something the overlapping time is hatched in red.

import { Check, RotateCw, X } from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useRef, type CSSProperties, type DragEvent } from "react";
import type { Existing } from "../../ipc/types";
import { targetLabel } from "./TaskPane";
import { clockLabel, coversDay, dayMonthLabel, dayOf, minutesOf, onDay, weekdayLabel } from "./dates";

export type Proposal = {
  key: string; index: number; title: string; start: string; end: string; allDay: boolean;
  selected: boolean; edited: boolean; problems: number;
  status?: "added" | "retry" | "failed" | "undone";
  /** Overlapping spans to hatch (local wall times). */
  clashes: { start: string; end: string }[];
};

const HOUR = 112;

type Placed = { id: string; top: number; bottom: number; lane: number; lanes: number };

/** Side-by-side lanes for blocks that overlap within one day. */
function pack(blocks: { id: string; top: number; bottom: number }[]): Map<string, Placed> {
  const sorted = [...blocks].sort((a, b) => a.top - b.top || b.bottom - a.bottom);
  const placed = new Map<string, Placed>();
  let group: Placed[] = [];
  let groupEnd = -1;
  const close = () => { const lanes = Math.max(...group.map(item => item.lane)) + 1; group.forEach(item => { item.lanes = lanes; }); group = []; };
  for (const block of sorted) {
    if (group.length && block.top >= groupEnd) close();
    const busy = new Set(group.filter(item => item.bottom > block.top).map(item => item.lane));
    let lane = 0;
    while (busy.has(lane)) lane++;
    const item = { ...block, lane, lanes: 1 };
    group.push(item);
    placed.set(block.id, item);
    groupEnd = Math.max(groupEnd, block.bottom);
  }
  if (group.length) close();
  return placed;
}

export function WeekGrid({ days, existing, proposals, now, focus, onFocus, blockFocus, counts,
  dragging, target, onTarget, onDrop, onTasks }: {
  days: string[]; existing: Existing[]; proposals: Proposal[]; now: string;
  focus: string; onFocus: (key: string) => void;
  blockFocus: { key: string; sequence: number } | null;
  counts: Record<string, number>; dragging: boolean; target: string;
  onTarget: (day: string) => void; onDrop: (event: DragEvent, day: string) => void;
  onTasks: (day: string) => void;
}) {
  const appliedFocus = useRef(0);
  const grid = useRef<HTMLDivElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const timedExisting = existing.filter(item => !item.all_day);
  const timedProposals = proposals.filter(item => !item.allDay && item.start && item.end);

  // Visible hours: everything this week, with an hour of room, at least 8-18.
  const [firstHour, lastHour] = useMemo(() => {
    let low = 8 * 60, high = 18 * 60;
    for (const day of days) {
      for (const item of [...timedExisting, ...timedProposals]) {
        const span = onDay(item.start, item.end, day);
        if (span) { low = Math.min(low, span[0]); high = Math.max(high, span[1]); }
      }
    }
    return [Math.max(0, Math.floor(low / 60) - 1), Math.min(24, Math.ceil(high / 60) + 1)];
  }, [days, timedExisting, timedProposals]);

  const selected = timedProposals.find(item => item.key === focus);
  const focusDay = dayOf(selected?.start ?? "");
  const columns = "52px " + days.map(day => day === focusDay ? "minmax(0, 3.5fr)" : "minmax(0, 1fr)").join(" ");
  // Keep the proposal visible when a late calendar response extends the hours.
  useLayoutEffect(() => {
    const visible = selected && days.includes(focusDay) ? [selected] : timedProposals;
    const first = Math.min(...days.flatMap(day => visible.flatMap(item => onDay(item.start, item.end, day)?.[0] ?? [])));
    if (scroller.current && Number.isFinite(first)) scroller.current.scrollTop = Math.max(0, (first / 60 - firstHour - 1) * HOUR);
  }, [days[0], selected?.start, firstHour]);

  useEffect(() => {
    if (!blockFocus || appliedFocus.current === blockFocus.sequence) return;
    const block = [...(grid.current?.querySelectorAll<HTMLElement>("[data-existing-key]") ?? [])]
      .find(element => element.dataset.existingKey === blockFocus.key);
    if (block) {
      appliedFocus.current = blockFocus.sequence;
      block.focus({ preventScroll: true });
      block.scrollIntoView({ block: "nearest" });
    }
  }, [blockFocus, days[0], existing]);

  const y = (minutes: number) => (minutes / 60 - firstHour) * HOUR;
  const hours = Array.from({ length: lastHour - firstHour }, (_, i) => firstHour + i);
  const today = dayOf(now);
  const allDay = days.map(day => ({
    day,
    existing: existing.filter(item => item.all_day && coversDay(item.start, item.end, day)),
    proposals: proposals.filter(item => item.allDay && item.start && coversDay(item.start, item.end, day)),
  }));
  const hasAllDay = allDay.some(cell => cell.existing.length || cell.proposals.length);

  return <div ref={grid} className="week" style={{ "--week-columns": columns } as CSSProperties}
    role="grid" aria-label={"Week of " + dayMonthLabel(days[0])}>
    <div className="week-head" role="row">
      <span />
      {days.map(day => <div key={day} role="columnheader" className="day-head"
        data-today={day === today || undefined} data-drop={target === day || undefined}
        onDragOver={event => {
          if (!dragging) return;
          event.preventDefault();
          event.dataTransfer.dropEffect = "move";
          onTarget(day);
        }}
        onDragLeave={event => { if (!event.currentTarget.contains(event.relatedTarget as Node | null)) onTarget(""); }}
        onDrop={event => onDrop(event, day)}
        title={dragging ? "Move to " + targetLabel(day) : undefined}>
        <small>{weekdayLabel(day)}</small> {Number(day.slice(8))}
        {counts[day] > 0 && <button className="day-tasks" data-busy={counts[day] >= 3 || undefined}
          onClick={() => onTasks(day)} aria-label={counts[day] + " open tasks planned for " + targetLabel(day)}>
          {counts[day]} {counts[day] === 1 ? "task" : "tasks"}
        </button>}
      </div>)}
    </div>
    {hasAllDay && <div className="all-day-row" role="row">
      <span className="gutter-label">All day</span>
      {allDay.map(cell => <div key={cell.day} className="all-day-cell">
        {cell.existing.map(item => <span key={item.key} className="chip-event existing" tabIndex={-1}
          data-existing-key={item.key} title={item.title + " · " + item.calendar_name}>{item.title} · {item.calendar_name}</span>)}
        {cell.proposals.map(item => <button key={item.key} className="chip-event proposal" data-problem={item.problems > 0 || undefined}
          data-off={!item.selected || undefined} aria-pressed={focus === item.key} onClick={() => onFocus(item.key)}>{item.title || "New event"}</button>)}
      </div>)}
    </div>}
    <div className="week-body" ref={scroller}>
      <div className="week-canvas" style={{ height: hours.length * HOUR }}>
        <div className="gutter">
          {hours.map(hour => <span key={hour} style={{ top: (hour - firstHour) * HOUR }}>{clockLabel(hour * 60)}</span>)}
        </div>
        {days.map(day => {
          const blocks = [
            ...timedExisting.flatMap((item, i) => { const span = onDay(item.start, item.end, day); return span ? [{ id: "e" + i, top: span[0], bottom: span[1] }] : []; }),
            ...timedProposals.flatMap(item => { const span = onDay(item.start, item.end, day); return span ? [{ id: item.key, top: span[0], bottom: span[1] }] : []; }),
          ];
          const placed = pack(blocks);
          const style = (id: string) => {
            const block = placed.get(id)!;
            return { top: y(block.top), height: Math.max(18, y(block.bottom) - y(block.top) - 2),
              left: `calc(${(block.lane / block.lanes) * 100}% + 2px)`, width: `calc(${100 / block.lanes}% - 4px)` };
          };
          return <div key={day} className="day-column" role="gridcell" data-today={day === today || undefined}>
            {hours.map(hour => <i key={hour} className="hour-line" style={{ top: (hour - firstHour) * HOUR }} />)}
            {timedExisting.map((item, i) => {
              if (!placed.has("e" + i)) return null;
              const span = onDay(item.start, item.end, day)!;
              return <div key={item.key} className="block existing" data-busy-only={!item.event || undefined}
                tabIndex={-1} data-existing-key={item.key} style={style("e" + i)}
                aria-label={item.title + " on " + item.calendar_name}
                title={item.title + " · " + item.calendar_name + (item.location ? " · " + item.location : "") +
                  ", " + clockLabel(span[0]) + " – " + clockLabel(span[1])}>
                <strong>{item.title}</strong>
                <span>{item.calendar_name}</span>
                <span>{clockLabel(span[0])} – {clockLabel(span[1])}</span>
              </div>;
            })}
            {timedProposals.map(item => {
              if (!placed.has(item.key)) return null;
              const box = style(item.key);
              const top = placed.get(item.key)!.top;
              return <button key={item.key} className="block proposal" style={box}
                data-problem={item.problems > 0 || undefined} data-off={!item.selected || undefined}
                data-status={item.status} aria-pressed={focus === item.key} onClick={() => onFocus(item.key)}
                aria-label={(item.title || "New event") + (item.problems ? ", needs a look" : "")}>
                <strong>{item.title || "New event"}{item.edited && <i className="edited-dot" title="Edited" />}</strong>
                <span>{clockLabel(minutesOf(item.start))} – {clockLabel(minutesOf(item.end))}</span>
                <span className="block-tag">{item.status === "added" ? <><Check size={10} /><em>Added</em></>
                  : item.status === "retry" ? <><RotateCw size={10} /><em>Retry</em></>
                  : item.status === "failed" ? <><X size={10} /><em>Failed</em></>
                  : <em>New</em>}</span>
                {item.selected && item.clashes.map((clash, i) => {
                  const span = onDay(clash.start, clash.end, day);
                  return span && <i key={i} className="clash" aria-hidden="true"
                    style={{ top: y(span[0]) - y(top), height: y(span[1]) - y(span[0]) }} />;
                })}
              </button>;
            })}
            {day === today && minutesOf(now) / 60 >= firstHour && minutesOf(now) / 60 <= lastHour &&
              <i className="now-line" style={{ top: y(minutesOf(now)) }} />}
          </div>;
        })}
      </div>
    </div>
  </div>;
}
