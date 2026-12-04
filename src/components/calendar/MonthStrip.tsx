// Small month calendars spanning the review. Days with proposed events get a
// dot (mint when fine, amber when something needs a look); the week on the
// grid is highlighted, and clicking a day shows its week.

import { addDays, daysBetween, mondayOf, monthLabel, toDate } from "./dates";

export function MonthStrip({ week, marks, today, onWeek }: {
  week: string; today: string;
  /** Day → "ok" | "problem" for days with proposed events. */
  marks: Map<string, "ok" | "problem">;
  onWeek: (monday: string) => void;
}) {
  const shown = [addDays(week, 3), week, ...marks.keys()];
  const months = [...new Set(shown.filter(day => /^\d{4}-\d{2}-\d{2}$/.test(day)).map(day => day.slice(0, 7) + "-01"))];
  return <div className="month-strip">
    {months.map(first => {
      const start = mondayOf(first);
      const lastDay = addDays(first, 32).slice(0, 8) + "01";
      const count = Math.ceil(daysBetween(start, lastDay) / 7);
      return <div className="month" key={first}>
        <strong>{monthLabel(first)}</strong>
        <div className="month-grid" role="grid">
          {["M", "T", "W", "T", "F", "S", "S"].map((label, i) => <span key={i} className="weekday" aria-hidden="true">{label}</span>)}
          {Array.from({ length: count * 7 }, (_, i) => {
            const day = addDays(start, i);
            const monday = mondayOf(day);
            const inMonth = day.slice(0, 7) === first.slice(0, 7);
            const mark = marks.get(day);
            return <button key={day} className="month-day" onClick={() => onWeek(monday)}
              data-out={!inMonth || undefined} data-week={monday === week || undefined} data-today={day === today || undefined}
              aria-label={toDate(day).toLocaleDateString(undefined, { dateStyle: "full", timeZone: "UTC" }) + (mark ? mark === "problem" ? ", new event needs a look" : ", new event" : "")}>
              {Number(day.slice(8))}
              {mark && <i data-mark={mark} />}
            </button>;
          })}
        </div>
      </div>;
    })}
  </div>;
}
