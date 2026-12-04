// Wall-clock date maths for the calendar review. Rust sends every time as a
// zone-free local string in the user's calendar time zone ("2027-04-06T18:00",
// or "2027-04-06" for all-day), so the grid never converts time zones: dates
// are handled as UTC midnights purely for arithmetic.

const DAY = 86_400_000;

export function toDate(day: string) {
  return new Date(day.slice(0, 10) + "T00:00:00Z");
}

export function fromDate(date: Date) {
  return date.toISOString().slice(0, 10);
}

export const dayOf = (wall: string) => wall.slice(0, 10);

export function dated(value: string) {
  const date = toDate(value);
  return Number.isFinite(date.getTime()) && fromDate(date) === dayOf(value);
}

export function addDays(day: string, count: number) {
  return fromDate(new Date(toDate(day).getTime() + count * DAY));
}

export function mondayOf(day: string) {
  const date = toDate(day);
  return addDays(day, -((date.getUTCDay() + 6) % 7));
}

export function daysBetween(from: string, to: string) {
  return Math.round((toDate(to).getTime() - toDate(from).getTime()) / DAY);
}

/** Minutes after midnight; a bare date counts as midnight. */
export function minutesOf(wall: string) {
  const time = wall.match(/T(\d{2}):(\d{2})/);
  return time ? Number(time[1]) * 60 + Number(time[2]) : 0;
}

export function weekDays(monday: string) {
  return Array.from({ length: 7 }, (_, i) => addDays(monday, i));
}

const weekday = new Intl.DateTimeFormat(undefined, { weekday: "short", timeZone: "UTC" });
const dayMonth = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short", timeZone: "UTC" });
const monthYear = new Intl.DateTimeFormat(undefined, { month: "long", year: "numeric", timeZone: "UTC" });
const fullDay = new Intl.DateTimeFormat(undefined, { weekday: "short", day: "numeric", month: "short", timeZone: "UTC" });
const clock = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit", timeZone: "UTC" });

export const weekdayLabel = (day: string) => weekday.format(toDate(day));
export const dayMonthLabel = (day: string) => dayMonth.format(toDate(day));
export const monthLabel = (day: string) => monthYear.format(toDate(day));

export function clockLabel(minutes: number) {
  return clock.format(new Date(Date.UTC(2000, 0, 1) + minutes * 60_000));
}

/** "Tue 6 Apr, 18:00 – 22:00", or just the day(s) for all-day events. */
export function spanLabel(start: string, end: string, allDay: boolean) {
  if (!dated(start) || !dated(end) || (!allDay && (!inputValue(start, false) || !inputValue(end, false)))) {
    return [start, end].filter(Boolean).join(" – ") || "Date and time needed";
  }
  if (allDay) {
    const last = addDays(dayOf(end), -1);
    return last === dayOf(start) ? fullDay.format(toDate(start)) : fullDay.format(toDate(start)) + " – " + fullDay.format(toDate(last));
  }
  const sameDay = dayOf(start) === dayOf(end);
  return fullDay.format(toDate(start)) + ", " + clockLabel(minutesOf(start)) + " – " +
    (sameDay ? "" : fullDay.format(toDate(end)) + ", ") + clockLabel(minutesOf(end));
}

/** "2 – 21 Apr 2027" for the whole review. */
export function rangeLabel(first: string, last: string) {
  const a = toDate(first), b = toDate(last);
  const sameYear = a.getUTCFullYear() === b.getUTCFullYear();
  const start = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short", year: sameYear ? undefined : "numeric", timeZone: "UTC" }).format(a);
  const end = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short", year: "numeric", timeZone: "UTC" }).format(b);
  return first === last ? end : start + " – " + end;
}

/** The part of [start, end) that falls on `day`, in minutes (end may be 1440). */
export function onDay(start: string, end: string, day: string): [number, number] | null {
  const from = dayOf(start), to = dayOf(end);
  if (day < from || day > to) return null;
  const top = day === from ? minutesOf(start) : 0;
  const bottom = day === to ? minutesOf(end) : 1440;
  return bottom > top ? [top, bottom] : null;
}

/** All-day events cover dates from start up to (not including) end. */
export function coversDay(start: string, end: string, day: string) {
  return day >= dayOf(start) && day < dayOf(end);
}

/** Local wall string for an <input type="datetime-local">, or "" when not a timed value. */
export function inputValue(value: string, allDay: boolean) {
  if (allDay) return /^\d{4}-\d{2}-\d{2}/.test(value) ? value.slice(0, 10) : "";
  const match = value.match(/^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2})/);
  return match ? match[1] : "";
}
