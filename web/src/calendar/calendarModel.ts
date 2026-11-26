/**
 * The Calendar window's dates, layout and words (design/mockups/calendar.html). Pure
 * functions only. Dates are local `Date`s at midnight in the viewer's zone (the zone the
 * window asks the server with); event times are Unix seconds. Everything an event holds
 * comes from the mail server: it is shown as text, and links are built only from
 * validated http/https addresses.
 */

import type {
  CalendarSyncWire,
  CalendarWire,
  ContactsTriedWire,
  EventPersonWire,
  EventRuleWire,
  OccurrenceWire,
} from "../api/types.ts";
import { safeWebsite } from "../contacts/contactsModel.ts";
import { withoutHidden } from "../contacts/names.ts";

export { plural } from "../contacts/contactsModel.ts";

/** The desktop views, in the order of their keys (1–5). */
export type CalView = "day" | "workweek" | "week" | "month" | "agenda";
/** The phone's views. */
export type PhoneView = "agenda" | "day" | "month";

export const VIEWS: readonly { id: CalView; label: string }[] = [
  { id: "day", label: "Day" },
  { id: "workweek", label: "Work Week" },
  { id: "week", label: "Week" },
  { id: "month", label: "Month" },
  { id: "agenda", label: "Agenda" },
];

export const PHONE_VIEWS: readonly { id: PhoneView; label: string }[] = [
  { id: "agenda", label: "Agenda" },
  { id: "day", label: "Day" },
  { id: "month", label: "Month" },
];

/** Days the Agenda shows. */
export const AGENDA_DAYS = 14;
/** Working hours (shaded outside). */
export const WORK_START_HOUR = 8;
export const WORK_END_HOUR = 18;
/** The time grids open scrolled to this hour (07:30). */
export const OPEN_AT_HOUR = 7.5;
/** Timed events shorter than this show on one line. */
export const SHORT_MINUTES = 45;
/** Events are at least this tall, and overlap as if they were. */
export const MIN_MINUTES = 20;
/** Event chips a month cell shows before "N More". */
export const MONTH_CHIPS = 3;

export const WEEKDAYS = [
  "Sunday",
  "Monday",
  "Tuesday",
  "Wednesday",
  "Thursday",
  "Friday",
  "Saturday",
] as const;
export const MONTHS = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
] as const;

const wd = (d: Date): string => WEEKDAYS[d.getDay()] ?? "";
const mon = (d: Date): string => MONTHS[d.getMonth()] ?? "";

// ------------------------------------------------------------------------ dates

export function startOfDay(d: Date): Date {
  return new Date(d.getFullYear(), d.getMonth(), d.getDate());
}

/** Local midnight `n` days later (DST-safe). */
export function addDays(d: Date, n: number): Date {
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + n);
}

/** The same day `n` months later, kept inside the month (31 January + 1 → 28 February). */
export function addMonths(d: Date, n: number): Date {
  const first = new Date(d.getFullYear(), d.getMonth() + n, 1);
  const last = new Date(first.getFullYear(), first.getMonth() + 1, 0).getDate();
  return new Date(first.getFullYear(), first.getMonth(), Math.min(d.getDate(), last));
}

export function sameDay(a: Date, b: Date): boolean {
  return (
    a.getFullYear() === b.getFullYear() &&
    a.getMonth() === b.getMonth() &&
    a.getDate() === b.getDate()
  );
}

/** "2027-01-15". */
export function dayKey(d: Date): string {
  const p = (n: number) => String(n).padStart(2, "0");
  return `${String(d.getFullYear())}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}

/** The local midnight of "2027-01-15", or null for anything else. */
export function fromDayKey(key: string | null | undefined): Date | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(key ?? "");
  if (!m) return null;
  const d = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  return Number.isNaN(d.getTime()) || dayKey(d) !== key ? null : d;
}

export const unix = (d: Date): number => Math.round(d.getTime() / 1000);

/** Work hours shaded around when Settings → Calendar has none (or an odd pair). */
export const DEFAULT_WORK_HOURS = { start: 8, end: 18 } as const;

/**
 * Settings → Calendar's Work Hours ("08:00", "18:00") as hours of the day (8.5 for
 * 08:30); the default when either is missing or the end is not after the start.
 */
export function workHoursOf(
  start: string | null | undefined,
  end: string | null | undefined,
): { start: number; end: number } {
  const hours = (t: string | null | undefined) => {
    const m = /^(\d{2}):(\d{2})$/.exec(t ?? "");
    if (!m) return null;
    const h = Number(m[1]);
    const min = Number(m[2]);
    return h <= 24 && min < 60 && h * 60 + min <= 1440 ? h + min / 60 : null;
  };
  const a = hours(start);
  const b = hours(end);
  return a !== null && b !== null && b > a ? { start: a, end: b } : { ...DEFAULT_WORK_HOURS };
}

/** The viewer's zone (the one the window asks the server with). */
export function viewerZone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  } catch {
    return "UTC";
  }
}

/** The first day of the week for `locale` (0 = Sunday … 6 = Saturday); Monday if unknown. */
export function weekStartOf(locale?: string): number {
  try {
    const l = new Intl.Locale(locale ?? navigator.language) as Intl.Locale & {
      weekInfo?: { firstDay?: number };
      getWeekInfo?: () => { firstDay?: number };
    };
    const info = typeof l.getWeekInfo === "function" ? l.getWeekInfo() : l.weekInfo;
    const first = info?.firstDay;
    if (typeof first === "number" && first >= 1 && first <= 7) return first % 7;
  } catch {
    // An unknown locale: Monday.
  }
  return 1;
}

/** Whether `locale` writes times with AM and PM. */
export function hour12Of(locale?: string): boolean {
  try {
    const cycle = new Intl.DateTimeFormat(locale ?? navigator.language, {
      hour: "numeric",
    }).resolvedOptions().hourCycle;
    return cycle === "h11" || cycle === "h12";
  } catch {
    return false;
  }
}

export function startOfWeek(d: Date, weekStart: number): Date {
  const back = (d.getDay() - weekStart + 7) % 7;
  return addDays(startOfDay(d), -back);
}

/** What a view shows: its days (grid views), and the range asked of the server. */
export interface Range {
  from: Date;
  /** Exclusive. */
  to: Date;
  days: Date[];
}

const daysFrom = (first: Date, n: number): Date[] =>
  Array.from({ length: n }, (_, i) => addDays(first, i));

/** `workDays`: the work week (0 = Sunday … 6 = Saturday), from Settings → Calendar. */
export function rangeOf(
  view: CalView,
  anchor: Date,
  weekStart: number,
  workDays: readonly number[] = [1, 2, 3, 4, 5],
): Range {
  const day = startOfDay(anchor);
  let days: Date[];
  switch (view) {
    case "day":
      days = [day];
      break;
    case "week":
      days = daysFrom(startOfWeek(day, weekStart), 7);
      break;
    case "workweek": {
      const week = daysFrom(startOfWeek(day, weekStart), 7);
      const work = week.filter((d) => workDays.includes(d.getDay()));
      days = work.length > 0 ? work : week;
      break;
    }
    case "month": {
      const first = startOfWeek(new Date(day.getFullYear(), day.getMonth(), 1), weekStart);
      const last = new Date(day.getFullYear(), day.getMonth() + 1, 0);
      const end = addDays(startOfWeek(last, weekStart), 7);
      days = [];
      for (let d = first; d < end; d = addDays(d, 1)) days.push(d);
      break;
    }
    case "agenda":
      days = daysFrom(day, AGENDA_DAYS);
      break;
  }
  const first = days[0] ?? day;
  const last = days[days.length - 1] ?? day;
  return { from: first, to: addDays(last, 1), days };
}

/** The anchor after Previous (-1) or Next (1). */
export function stepAnchor(view: CalView | PhoneView, anchor: Date, dir: -1 | 1): Date {
  switch (view) {
    case "day":
      return addDays(anchor, dir);
    case "week":
    case "workweek":
      return addDays(anchor, 7 * dir);
    case "month":
      return addMonths(anchor, dir);
    case "agenda":
      return addDays(anchor, AGENDA_DAYS * dir);
  }
}

/** "Friday, 15 January 2027". */
export function longDate(d: Date): string {
  return `${wd(d)}, ${String(d.getDate())} ${mon(d)} ${String(d.getFullYear())}`;
}

/** "Friday, 15 January" (this year) or with the year. */
export function dayTitle(d: Date, today: Date): string {
  return d.getFullYear() === today.getFullYear()
    ? `${wd(d)}, ${String(d.getDate())} ${mon(d)}`
    : longDate(d);
}

/** "15 Jan". */
export function shortDate(d: Date): string {
  return `${String(d.getDate())} ${mon(d).slice(0, 3)}`;
}

/** "Fri". */
export const shortWeekday = (d: Date): string => wd(d).slice(0, 3);

/** "11 – 17 January 2027", "28 December 2026 – 3 January 2027", "January 2027"… */
export function rangeLabel(view: CalView | PhoneView, range: Range, anchor: Date): string {
  if (view === "month") return `${mon(anchor)} ${String(anchor.getFullYear())}`;
  if (view === "day") return longDate(anchor);
  return spanLabel(range.from, addDays(range.to, -1));
}

/** Two days as one span ("11 – 17 January 2027"). */
export function spanLabel(a: Date, b: Date): string {
  if (sameDay(a, b)) return longDate(a);
  const y = (d: Date) => String(d.getFullYear());
  if (a.getFullYear() !== b.getFullYear())
    return `${String(a.getDate())} ${mon(a)} ${y(a)} – ${String(b.getDate())} ${mon(b)} ${y(b)}`;
  if (a.getMonth() !== b.getMonth())
    return `${String(a.getDate())} ${mon(a)} – ${String(b.getDate())} ${mon(b)} ${y(b)}`;
  return `${String(a.getDate())} – ${String(b.getDate())} ${mon(b)} ${y(b)}`;
}

// ------------------------------------------------------------------------ times

const pad2 = (n: number) => String(n).padStart(2, "0");

function clockText(h: number, m: number, hour12: boolean): string {
  if (!hour12) return `${pad2(h)}:${pad2(m)}`;
  const am = h < 12;
  const h12 = h % 12 === 0 ? 12 : h % 12;
  return `${String(h12)}:${pad2(m)} ${am ? "AM" : "PM"}`;
}

/** "09:30" or "9:30 AM", in the viewer's zone. */
export function timeText(d: Date, hour12: boolean): string {
  return clockText(d.getHours(), d.getMinutes(), hour12);
}

/** The hour labels of the gutter ("09:00" / "9 AM"). */
export function hourLabel(h: number, hour12: boolean): string {
  if (!hour12) return `${pad2(h)}:00`;
  const h12 = h % 12 === 0 ? 12 : h % 12;
  return `${String(h12)} ${h < 12 ? "AM" : "PM"}`;
}

/** "09:30–10:00" (one day) or "Fri 15 Jan, 22:00 – Sat 16 Jan, 02:00". */
export function timeRangeText(start: number, end: number, hour12: boolean): string {
  const a = new Date(start * 1000);
  const b = new Date(end * 1000);
  const lastMoment = new Date(Math.max(start, end - 1) * 1000);
  if (sameDay(a, lastMoment)) return `${timeText(a, hour12)}–${timeText(b, hour12)}`;
  const day = (d: Date) => `${shortWeekday(d)} ${shortDate(d)}`;
  return `${day(a)}, ${timeText(a, hour12)} – ${day(b)}, ${timeText(b, hour12)}`;
}

/**
 * The real start and end (Unix seconds) of an occurrence whose times were moved so that
 * this device's clock shows the wall clock of another zone (`shownZone.ts`).
 */
const REAL_TIMES = new WeakMap<object, { start: number; end: number }>();

/** Remembers the real times of `shown`, a moved copy of an occurrence. */
export function rememberRealTimes(shown: object, real: { start: number; end: number }): void {
  REAL_TIMES.set(shown, { start: real.start, end: real.end });
}

/** The real times of `o` (itself when it was not moved). */
export function realTimes(o: { start: number; end: number }): { start: number; end: number } {
  return REAL_TIMES.get(o) ?? o;
}

/** The wall clock of `at` (Unix seconds) in `zone`, or null for an unknown zone. */
function clockIn(at: number, zone: string, hour12: boolean): { text: string; day: string } | null {
  try {
    const parts = new Intl.DateTimeFormat("en-GB", {
      timeZone: zone,
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      hourCycle: "h23",
    }).formatToParts(new Date(at * 1000));
    const get = (t: string) => Number(parts.find((p) => p.type === t)?.value ?? "0");
    return {
      text: clockText(get("hour") % 24, get("minute"), hour12),
      day: `${String(get("year"))}-${String(get("month"))}-${String(get("day"))}`,
    };
  } catch {
    return null;
  }
}

/**
 * An event's times in its own zone when that is not the viewer's and its clock differs
 * ("14:00–15:00 Europe/London"); null otherwise (all-day, floating, same zone).
 */
export function otherZoneText(
  o: { start: number; end: number; allDay: boolean; timeZone?: string | null | undefined },
  zone: string,
  hour12: boolean,
): string | null {
  if (o.allDay || !o.timeZone || o.timeZone === zone) return null;
  // An occurrence moved to the zone shown (Settings → Calendar → Time Zone): its real times.
  const real = REAL_TIMES.get(o) ?? o;
  const a = clockIn(real.start, o.timeZone, hour12);
  const b = clockIn(real.end, o.timeZone, hour12);
  const here = clockIn(real.start, zone, hour12);
  if (!a || !b) return null;
  if (here && here.text === a.text && here.day === a.day) return null;
  return `${a.text}–${b.text} ${o.timeZone}`;
}

// ------------------------------------------------------------------------ placing

/** The same wall-clock time `n` days later, in the viewer's zone (not `n` × 24 hours). */
export function addDaysKeepTime(d: Date, n: number): Date {
  return new Date(
    d.getFullYear(),
    d.getMonth(),
    d.getDate() + n,
    d.getHours(),
    d.getMinutes(),
    d.getSeconds(),
  );
}

/**
 * All-day events and timed ones of a whole day or longer go in the all-day row. A whole
 * day is from a time to the same wall-clock time the next day, so a day of 23 or 25 hours
 * (the clocks change) counts as one day.
 */
export function inAllDayRow(o: OccurrenceWire): boolean {
  if (o.allDay) return true;
  return o.end >= unix(addDaysKeepTime(new Date(o.start * 1000), 1));
}

/** The minutes on the wall clock of `at` (Unix seconds) after its local midnight. */
function wallMinutes(at: number): number {
  const d = new Date(at * 1000);
  return d.getHours() * 60 + d.getMinutes() + d.getSeconds() / 60;
}

/** The first and last day (local midnights) an event is on. */
export function daysOf(o: OccurrenceWire): { first: Date; last: Date } {
  if (o.allDay) {
    const first = fromDayKey(o.startDate) ?? startOfDay(new Date(o.start * 1000));
    const end = fromDayKey(o.endDate);
    const last = end && end > first ? addDays(end, -1) : first;
    return { first, last };
  }
  const first = startOfDay(new Date(o.start * 1000));
  const last = startOfDay(new Date(Math.max(o.start, o.end - 1) * 1000));
  return { first, last };
}

export function occursOn(o: OccurrenceWire, day: Date): boolean {
  const { first, last } = daysOf(o);
  return startOfDay(day) >= first && startOfDay(day) <= last;
}

/** The events of one day: all-day ones first, then by start, longer first. */
export function eventsOn(occs: readonly OccurrenceWire[], day: Date): OccurrenceWire[] {
  return occs
    .filter((o) => occursOn(o, day))
    .sort(
      (a, b) =>
        Number(inAllDayRow(b)) - Number(inAllDayRow(a)) ||
        a.start - b.start ||
        b.end - b.start - (a.end - a.start) ||
        a.key.localeCompare(b.key),
    );
}

/** A timed event on one day of a time grid, in minutes after that day's midnight. */
export interface Placed {
  occ: OccurrenceWire;
  /** `key` and the day (a timed event over midnight is placed on both days). */
  id: string;
  dayIndex: number;
  startMin: number;
  endMin: number;
  col: number;
  cols: number;
}

/**
 * Side by side: events that overlap (directly or through others) share the width; each
 * takes the first column free at its start (design/mockups/calendar.html, `lay`).
 */
export function layOut(
  items: readonly { id: string; startMin: number; endMin: number }[],
): Map<string, { col: number; cols: number }> {
  const sorted = [...items].sort(
    (a, b) => a.startMin - b.startMin || b.endMin - a.endMin || a.id.localeCompare(b.id),
  );
  const out = new Map<string, { col: number; cols: number }>();
  let group: { id: string; col: number }[] = [];
  let colsEnd: number[] = [];
  let groupEnd = -Infinity;
  const close = () => {
    const cols = colsEnd.length;
    for (const g of group) out.set(g.id, { col: g.col, cols });
    group = [];
    colsEnd = [];
  };
  for (const it of sorted) {
    const end = Math.max(it.endMin, it.startMin + MIN_MINUTES);
    if (it.startMin >= groupEnd) close();
    let col = colsEnd.findIndex((e) => e <= it.startMin);
    if (col < 0) {
      col = colsEnd.length;
      colsEnd.push(end);
    } else colsEnd[col] = end;
    group.push({ id: it.id, col });
    groupEnd = Math.max(groupEnd === -Infinity ? end : groupEnd, end);
  }
  close();
  return out;
}

/** Minutes in a day of the time grid (its 24 hour rows). */
const GRID_MINUTES = 24 * 60;

/**
 * The timed events of each day shown, placed side by side. Events are placed by the wall
 * clock in the viewer's zone, as the hour labels and the current time line are: on the
 * day the clocks go forward (23 hours) a 10:00 meeting is on the 10:00 row, and on the
 * day they go back (25 hours) both runs of the repeated hour are on its row and 23:30 is
 * still inside the grid.
 */
export function placeTimed(occs: readonly OccurrenceWire[], days: readonly Date[]): Placed[][] {
  return days.map((day, dayIndex) => {
    const dayStart = unix(day);
    const dayEnd = unix(addDays(day, 1));
    const items: Omit<Placed, "col" | "cols">[] = [];
    for (const o of occs) {
      if (inAllDayRow(o)) continue;
      const touches =
        (o.end > dayStart && o.start < dayEnd) ||
        (o.start === o.end && o.start >= dayStart && o.start < dayEnd);
      if (!touches) continue;
      const s = Math.max(o.start, dayStart);
      const e = Math.min(Math.max(o.end, o.start), dayEnd);
      // A part that began on an earlier day starts at the top; one that runs past the
      // day's end ends at the bottom.
      const startMin = o.start <= dayStart ? 0 : Math.min(wallMinutes(s), GRID_MINUTES);
      let endMin = e >= dayEnd ? GRID_MINUTES : wallMinutes(e);
      // Inside the repeated hour the wall clock goes back: keep the event's real length.
      if (endMin < startMin) endMin = Math.min(GRID_MINUTES, startMin + (e - s) / 60);
      items.push({
        occ: o,
        id: `${o.key}#${String(dayIndex)}`,
        dayIndex,
        startMin,
        endMin,
      });
    }
    const lay = layOut(items);
    return items
      .map((it) => ({ ...it, ...(lay.get(it.id) ?? { col: 0, cols: 1 }) }))
      .sort((a, b) => a.startMin - b.startMin || a.col - b.col);
  });
}

/** An event of the all-day row: the columns it spans and its lane. */
export interface Lane {
  occ: OccurrenceWire;
  first: number;
  last: number;
  lane: number;
}

export function allDayLanes(
  occs: readonly OccurrenceWire[],
  days: readonly Date[],
): { lanes: Lane[]; count: number } {
  const lanes: Lane[] = [];
  const ends: number[] = [];
  const list = occs
    .filter(inAllDayRow)
    .map((o) => {
      const { first, last } = daysOf(o);
      const fi = days.findIndex((d) => d >= first);
      let li = -1;
      for (let i = days.length - 1; i >= 0; i--) {
        const d = days[i];
        if (d && d <= last) {
          li = i;
          break;
        }
      }
      return { o, fi, li };
    })
    .filter((x) => x.fi >= 0 && x.li >= x.fi)
    .sort((a, b) => a.fi - b.fi || b.li - a.li || a.o.key.localeCompare(b.o.key));
  for (const x of list) {
    let lane = ends.findIndex((e) => e < x.fi);
    if (lane < 0) {
      lane = ends.length;
      ends.push(x.li);
    } else ends[lane] = x.li;
    lanes.push({ occ: x.o, first: x.fi, last: x.li, lane });
  }
  return { lanes, count: ends.length };
}

// ------------------------------------------------------------------------ words

/** The colour class of a calendar ("c1" … "c6"). */
export function colorClass(colorIndex: number | null | undefined): string {
  const n = Math.round(colorIndex ?? 1);
  return `c${String(n >= 1 && n <= 6 ? n : (Math.abs(n) % 6) + 1)}`;
}

const DAY_CODES: Record<string, number> = { SU: 0, MO: 1, TU: 2, WE: 3, TH: 4, FR: 5, SA: 6 };
const ORDINAL_WORDS: Record<number, string> = {
  1: "First",
  2: "Second",
  3: "Third",
  4: "Fourth",
  5: "Fifth",
};

/** 1 → "1st", 2 → "2nd", 3 → "3rd", 11 → "11th", 21 → "21st". */
export function ordinalNumber(n: number): string {
  const tens = Math.abs(n) % 100;
  const suffix =
    tens >= 11 && tens <= 13
      ? "th"
      : tens % 10 === 1
        ? "st"
        : tens % 10 === 2
          ? "nd"
          : tens % 10 === 3
            ? "rd"
            : "th";
  return `${String(n)}${suffix}`;
}

/**
 * A weekday's place in the month or year in words: 1 → "First", 4 → "Fourth", 9 → "9th",
 * -1 → "Last", -2 → "Second-To-Last", -7 → "7th-To-Last".
 */
export function placeWord(pos: number): string {
  if (pos === -1) return "Last";
  const n = Math.abs(pos);
  const word = ORDINAL_WORDS[n] ?? ordinalNumber(n);
  return pos < 0 ? `${word}-To-Last` : word;
}

/** A day of the month: 15 → "15th", -1 → "Last Day", -2 → "Second-To-Last Day". */
function monthDayWord(d: number): string {
  return d < 0 ? `${placeWord(d)} Day` : ordinalNumber(d);
}

function joinAnd(words: string[]): string {
  if (words.length <= 1) return words.join("");
  return `${words.slice(0, -1).join(", ")} And ${words[words.length - 1] ?? ""}`;
}

/** "MO" → Monday, "2WE" → { pos: 2, day: Wednesday }. */
function byDayOf(code: string): { pos: number | null; day: number } | null {
  const m = /^([+-]?\d{1,2})?(MO|TU|WE|TH|FR|SA|SU)$/.exec(code.trim().toUpperCase());
  if (!m) return null;
  return { pos: m[1] ? Number(m[1]) : null, day: DAY_CODES[m[2] ?? ""] ?? 0 };
}

const every = (n: number, one: string, many: string) =>
  n <= 1 ? `Every ${one}` : `Every ${String(n)} ${many}`;

/** "Second Wednesday", "Last Friday And First Monday"… (weekdays with a place). */
function placedDays(days: { pos: number | null; day: number }[], setPos: number[]): string | null {
  const withPos = days.filter((d) => d.pos !== null);
  if (withPos.length > 0)
    return joinAnd(withPos.map((d) => `${placeWord(d.pos ?? 1)} ${WEEKDAYS[d.day] ?? ""}`));
  const plain = days.filter((d) => d.pos === null);
  const first = plain[0];
  if (plain.length === 1 && first && setPos.length > 0)
    return joinAnd(setPos.map((p) => `${placeWord(p)} ${WEEKDAYS[first.day] ?? ""}`));
  return null;
}

/**
 * The day a series' rule is worded from, in the viewer's frame: an all-day event's own
 * date (`startDate`, never its UTC instant), and a timed event's start in the viewer's
 * zone. `startLocal` ("YYYY-MM-DD…", when the wire gives it) is preferred for timed
 * events whose start the server cannot place in a zone (floating).
 */
export function ruleDayOf(e: {
  start: number;
  allDay: boolean;
  startDate?: string | null | undefined;
  startLocal?: string | null | undefined;
}): Date {
  if (e.allDay) {
    const d = fromDayKey(e.startDate);
    if (d) return d;
  }
  const local = fromDayKey(e.startLocal?.slice(0, 10));
  if (local) return local;
  return startOfDay(new Date(e.start * 1000));
}

/**
 * A repeat rule in words, as the mockup's choices read ("Every Weekday", "Every Week On
 * Friday", "Every Month On The Second Wednesday", "Every Year On 15 January", "Every Year
 * On The Fourth Thursday Of November"), with its end (", 10 Times", ", Until 30 June
 * 2027"). `start` is the series' first day in the viewer's frame (`ruleDayOf`).
 */
export function ruleText(rule: EventRuleWire, start: Date): string {
  const n = Math.max(1, Math.round(rule.interval || 1));
  const days = rule.byDay.map(byDayOf).filter((x) => x !== null);
  const plain = days.filter((d) => d.pos === null).map((d) => d.day);
  let text: string;
  switch (rule.frequency) {
    case "daily":
      text = every(n, "Day", "Days");
      break;
    case "weekly": {
      const list = plain.length > 0 ? plain : [start.getDay()];
      const weekdays = [1, 2, 3, 4, 5];
      if (n === 1 && list.length === 5 && weekdays.every((d) => list.includes(d)))
        text = "Every Weekday";
      else {
        const ordered = [...new Set(list)].sort((a, b) => ((a + 6) % 7) - ((b + 6) % 7));
        text = `${every(n, "Week", "Weeks")} On ${joinAnd(ordered.map((d) => WEEKDAYS[d] ?? ""))}`;
      }
      break;
    }
    case "monthly": {
      const placed = placedDays(days, rule.bySetPos);
      if (placed) text = `${every(n, "Month", "Months")} On The ${placed}`;
      else if (plain.length > 0 && rule.byMonthDay.length === 0)
        text = `${every(n, "Month", "Months")} On Every ${joinAnd(
          [...new Set(plain)].map((d) => WEEKDAYS[d] ?? ""),
        )}`;
      else {
        const md = rule.byMonthDay.length > 0 ? rule.byMonthDay : [start.getDate()];
        text = `${every(n, "Month", "Months")} On The ${joinAnd(md.map(monthDayWord))}`;
      }
      break;
    }
    case "yearly": {
      const months = (rule.byMonth.length > 0 ? rule.byMonth : [start.getMonth() + 1]).map(
        (m) => MONTHS[m - 1] ?? "",
      );
      const placed = placedDays(days, rule.bySetPos);
      const head = every(n, "Year", "Years");
      if (placed)
        text =
          rule.byMonth.length > 0
            ? `${head} On The ${placed} Of ${joinAnd(months)}`
            : `${head} On The ${placed} Of The Year`;
      else if (plain.length > 0 && rule.byMonthDay.length === 0)
        text = `${head} On Every ${joinAnd([...new Set(plain)].map((d) => WEEKDAYS[d] ?? ""))} In ${joinAnd(months)}`;
      else {
        const md = rule.byMonthDay.length > 0 ? rule.byMonthDay : [start.getDate()];
        text = md.every((d) => d > 0)
          ? `${head} On ${joinAnd(months.flatMap((m) => md.map((d) => `${String(d)} ${m}`)))}`
          : `${head} On The ${joinAnd(md.map(monthDayWord))} Of ${joinAnd(months)}`;
      }
      break;
    }
  }
  if (rule.count) text += `, ${String(rule.count)} ${rule.count === 1 ? "Time" : "Times"}`;
  else {
    const until = fromDayKey(rule.untilDate) ?? (rule.until ? new Date(rule.until * 1000) : null);
    if (until)
      text += `, Until ${String(until.getDate())} ${mon(until)} ${String(until.getFullYear())}`;
  }
  return text;
}

/** "2026-11-26T09:00" (local wall-clock text, seconds optional) as a local `Date`, or null. */
function fromLocalText(text: string | null | undefined): { day: Date; time: Date | null } | null {
  const m = /^(\d{4}-\d{2}-\d{2})(?:[T ](\d{2}):(\d{2})(?::\d{2})?)?$/.exec(text ?? "");
  const day = fromDayKey(m?.[1]);
  if (!m || !day) return null;
  if (m[2] === undefined) return { day, time: null };
  const h = Number(m[2]);
  const min = Number(m[3]);
  if (h > 23 || min > 59) return null;
  return { day, time: new Date(day.getFullYear(), day.getMonth(), day.getDate(), h, min) };
}

/**
 * Where a changed occurrence was before it was changed: "Thursday, 26 November, 09:00",
 * or the day only for an all-day event. `originalLocal` (the wall-clock text, when the
 * wire gives it) is preferred: a floating event's instant is not in any zone. An all-day
 * event's original start is its date at UTC midnight. Null when it is not known.
 */
export function movedFromText(
  e: { originalStart?: number | null | undefined; allDay: boolean },
  now: Date,
  hour12: boolean,
  originalLocal?: string | null,
): string | null {
  const local = fromLocalText(originalLocal);
  if (local) {
    const title = dayTitle(local.day, now);
    return local.time && !e.allDay ? `${title}, ${timeText(local.time, hour12)}` : title;
  }
  if (e.originalStart == null) return null;
  const at = new Date(e.originalStart * 1000);
  if (e.allDay)
    return dayTitle(new Date(at.getUTCFullYear(), at.getUTCMonth(), at.getUTCDate()), now);
  return `${dayTitle(at, now)}, ${timeText(at, hour12)}`;
}

/** A piece of a description: text, or a link built from a validated http/https address. */
export type TextPiece = { text: string; href?: undefined } | { text: string; href: string };

const URL_RE = /\bhttps?:\/\/[^\s<>"'`]+/gi;

/** `text` with its http/https addresses as links (nothing else becomes a link). */
export function withLinks(text: string): TextPiece[] {
  const out: TextPiece[] = [];
  let at = 0;
  for (const m of text.matchAll(URL_RE)) {
    let url = m[0];
    // Punctuation after an address belongs to the sentence.
    while (/[.,;:!?)\]}]$/.test(url)) url = url.slice(0, -1);
    const start = m.index;
    const href = safeWebsite(url);
    if (!href) continue;
    if (start > at) out.push({ text: text.slice(at, start) });
    out.push({ text: url, href });
    at = start + url.length;
  }
  if (at < text.length) out.push({ text: text.slice(at) });
  return out;
}

/** An attendee's answer as a tag. */
export function answerTag(status: EventPersonWire["status"]): { text: string; className: string } {
  switch (status) {
    case "accepted":
      return { text: "Accepted", className: "tag tag-on" };
    case "tentative":
      return { text: "Tentative", className: "tag tag-amber" };
    case "declined":
      return { text: "Declined", className: "tag cal-tag-bad" };
    case "delegated":
      return { text: "Delegated", className: "tag tag-neutral" };
    default:
      return { text: "No Answer", className: "tag tag-neutral" };
  }
}

/** What one address tried while looking for calendars gave. */
export function triedText(t: ContactsTriedWire): string {
  switch (t.reason) {
    case "not_found":
      return "Not found";
    case "redirect_refused":
      return "Sent on to another host, which WeMailIt does not follow";
    case "no_principal":
      return "Did not say whose calendars these are";
    case "no_home":
      return "Did not say where the calendars are";
    default:
      return "No answer for calendars";
  }
}

const UNAVAILABLE: Record<string, string> = {
  unreachable: "could not be reached",
  no_answer: "did not answer in time",
  not_https: "does not offer an encrypted connection",
  tls: "has a certificate WeMailIt does not accept",
  not_allowed: "is on an address WeMailIt may not connect to",
};

/** A finished calendar sync that did not bring the calendars up to date, in plain words. */
export interface CalendarProblem {
  title: string;
  text: string;
  tone: "warn" | "bad";
}

/** Some calendars of the account could not be synced; the others were. */
export function isPartial(sync: CalendarSyncWire): boolean {
  return sync.state === "finished" && sync.outcome !== "synced" && sync.failedCalendars.length > 0;
}

/**
 * A finished sync that left calendars out of date, in plain words. `names` gives the
 * names of the calendars (by id) for a sync where only some failed.
 */
export function calendarProblem(
  sync: CalendarSyncWire,
  email: string,
  names?: (id: string) => string,
): CalendarProblem | null {
  if (sync.state !== "finished") return null;
  if (isPartial(sync)) {
    // In a sentence: "and", not the title-case "And" of the rule texts.
    const list = sync.failedCalendars.map((id) => names?.(id) || "One calendar");
    const which =
      list.length <= 1
        ? list.join("")
        : `${list.slice(0, -1).join(", ")} and ${list[list.length - 1] ?? ""}`;
    const why =
      sync.outcome === "unavailable"
        ? `the calendar service ${UNAVAILABLE[sync.reason ?? ""] ?? "could not be reached"} for ${sync.failedCalendars.length === 1 ? "it" : "them"}`
        : sync.outcome === "too_large_to_keep"
          ? `${sync.failedCalendars.length === 1 ? "it is" : "they are"} larger than WeMailIt keeps`
          : sync.errorMessage?.trim() || "they could not be synced";
    return {
      title: "Some Calendars Could Not Be Synced",
      text: `${which} of ${email} could not be brought up to date: ${why.replace(/\.$/, "")}. The other calendars are up to date, and the events already here stay as they are.`,
      tone: "warn",
    };
  }
  switch (sync.outcome) {
    case "none_found":
      return {
        title: "No Calendars Found",
        text: `WeMailIt looked on the mail server of ${email} and found no calendar service (CalDAV) there. On a Mailcow server, calendars are kept by SOGo and WeMailIt finds them by itself; this server keeps them elsewhere or not at all. Your mail is not affected.`,
        tone: "warn",
      };
    case "sign_in_refused":
      return {
        title: "The Mail Server Refused The Sign-In For Calendars",
        text: `The mail server did not accept the password of ${email} for calendars (CalDAV), although mail works with it. Your mail is not affected. In Mailcow, an app password allows only the services ticked for it: tick DAV for it, or use one that has it. Your mail administrator can also check that SOGo is on for your mailbox.`,
        tone: "bad",
      };
    case "unavailable":
      return {
        title: "The Calendar Service Cannot Be Reached",
        text: `The calendar service of ${email} ${UNAVAILABLE[sync.reason ?? ""] ?? "could not be reached"}.`,
        tone: "warn",
      };
    case "too_large_to_keep":
      return {
        title: "Too Many Events To Keep",
        text: `The calendars of ${email} are larger than WeMailIt keeps. The events already here stay as they are.`,
        tone: "warn",
      };
    case "failed":
      return {
        title: "Calendars Could Not Be Synced",
        text: sync.errorMessage?.trim() || "The calendars could not be synced. Try again later.",
        tone: "bad",
      };
    default:
      return null;
  }
}

// ------------------------------------------------------------------------ events

/** What the window knows of a calendar, for the events of it. */
export interface CalInfo {
  cal: CalendarWire;
  email: string;
}

export type CalIndex = ReadonlyMap<string, CalInfo>;

/** The text of a server field, without hidden characters. */
export const clean = (text: string | null | undefined): string => withoutHidden(text ?? "").trim();

export const titleOf = (o: { summary: string }): string => clean(o.summary) || "No Title";

/** The time an occurrence shows ("All Day", "10:00–11:00"). */
export function whenText(o: OccurrenceWire, hour12: boolean): string {
  if (inAllDayRow(o)) {
    const { first, last } = daysOf(o);
    return sameDay(first, last) ? "All Day" : `${shortDate(first)} – ${shortDate(last)}`;
  }
  return timeRangeText(o.start, o.end, hour12);
}

/**
 * Round three: a meeting you declined (shown only with Show Declined Meetings). Read
 * defensively: `declined` (or `myAnswer: "declined"`) comes from newer servers only.
 */
export function isDeclined(o: OccurrenceWire): boolean {
  const x = o as { declined?: unknown; myAnswer?: unknown };
  return x.declined === true || x.myAnswer === "declined";
}

/** The accessible name of an event's button. */
export function eventLabel(o: OccurrenceWire, info: CalInfo | undefined, hour12: boolean): string {
  return [
    titleOf(o),
    whenText(o, hour12),
    info ? clean(info.cal.name) : "",
    isDeclined(o) ? "Declined" : "",
    o.status === "tentative" || o.myAnswer === "tentative" ? "Tentative" : "",
    o.myAnswer === "needs_action" ? "Not Answered Yet" : "",
    o.status === "cancelled" ? "Cancelled" : "",
    o.changed ? "Changed Occurrence" : o.repeats ? "Repeats" : "",
    o.readOnly ? "Read Only" : "",
  ]
    .filter(Boolean)
    .join(", ");
}
