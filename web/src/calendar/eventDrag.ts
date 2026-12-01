// Moving an event to another time by dragging, resizing or the keyboard
// (design/mockups/calendar-next.html, view 7): the snapping, the change as the person
// sees it, the occurrence drawn at its new place while it moves, and the editor's fields
// after the change. Nothing here talks to the server: the change is saved through the
// editor's own write path (`updateEvent` over the revision read, with the fields as read).

import type { EventFieldsWire, OccurrenceWire } from "../api/types.ts";
import {
  addDaysKeepTime,
  addDays,
  dayKey,
  fromDayKey,
  inAllDayRow,
  MONTHS,
  shortWeekday,
  startOfDay,
  timeText,
  unix,
  WEEKDAYS,
} from "./calendarModel.ts";
import { addDaysText, instantOf, repeatFollowingStart, wallText } from "./eventEdit.ts";

/** Times snap to a quarter of an hour (decision 2). */
export const SNAP_MINUTES = 15;
/** With Alt held: five minutes. */
export const FINE_MINUTES = 5;
/** A press moves this far (pixels) before the event lifts: a click stays a click. */
export const DRAG_THRESHOLD_PX = 6;
/** On a touch screen the event lifts after a press of this long. */
export const HOLD_MS = 500;
/** The Undo note stays this long. */
export const UNDO_MS = 10_000;
/** The shortest a timed event becomes by resizing (minutes). */
export const SHORTEST_MINUTES = 15;

/**
 * A change of an event's time as the person sees it: `days` later (calendar days),
 * its start `minutes` later on the clock, and its end `length` minutes later than the
 * start's move (resizing). An all-day event: `minutes` is 0 and `length` counts days.
 */
export interface TimeChange {
  days: number;
  minutes: number;
  length: number;
}

export const NO_CHANGE: TimeChange = { days: 0, minutes: 0, length: 0 };

export function isNoChange(c: TimeChange): boolean {
  return c.days === 0 && c.minutes === 0 && c.length === 0;
}

/** `minutes` rounded to the nearest step (15, or 5 with Alt). */
export function snap(minutes: number, fine: boolean): number {
  const step = fine ? FINE_MINUTES : SNAP_MINUTES;
  return Math.round(minutes / step) * step;
}

/** The minutes on the clock of `at` (Unix seconds, as shown) after its midnight. */
export function clockMinutes(at: number): number {
  const d = new Date(at * 1000);
  return d.getHours() * 60 + d.getMinutes();
}

/** Whole calendar days from `a` to `b` (local midnights). */
export function daysFrom(a: Date, b: Date): number {
  // Rounded: a day the clocks change has 23 or 25 hours.
  return Math.round((unix(startOfDay(b)) - unix(startOfDay(a))) / 86_400);
}

/**
 * The change when an event grabbed at `fromMinute` of `fromDay` is let go at `toMinute`
 * of `toDay` (pointer positions, minutes after midnight): the start lands on the snap
 * grid. `resize`: the end moves instead, never closer to the start than 15 minutes.
 */
export function dragChange(
  o: Pick<OccurrenceWire, "start" | "end" | "allDay">,
  from: { day: Date; minute: number },
  to: { day: Date; minute: number | null },
  fine: boolean,
  resize: boolean,
): TimeChange {
  const days = daysFrom(from.day, to.day);
  if (o.allDay || to.minute === null) return resize ? NO_CHANGE : { days, minutes: 0, length: 0 };
  const moved = to.minute - from.minute;
  if (resize) {
    // The end may go past midnight into the next day's column (and back).
    const lengthNow = (o.end - o.start) / 60;
    const end =
      snap(clockMinutes(o.start) + lengthNow + moved + days * 1440, fine) - clockMinutes(o.start);
    return { days: 0, minutes: 0, length: Math.max(SHORTEST_MINUTES, end) - lengthNow };
  }
  const startMin = clockMinutes(o.start);
  const minutes = snap(startMin + moved, fine) - startMin;
  return { days, minutes, length: 0 };
}

/** The change after one key of the keyboard move (`null`: not a key of it). */
export function keyChange(
  c: TimeChange,
  o: Pick<OccurrenceWire, "start" | "end" | "allDay">,
  key: string,
  shift: boolean,
  fine: boolean,
): TimeChange | null {
  const step = fine ? FINE_MINUTES : SNAP_MINUTES;
  const allDay = o.allDay;
  if (key === "ArrowLeft" || key === "ArrowRight") {
    if (shift) return null;
    return { ...c, days: c.days + (key === "ArrowLeft" ? -1 : 1) };
  }
  if (key !== "ArrowUp" && key !== "ArrowDown") return null;
  // A timed event of a day or longer sits in the all-day row: it moves by days only.
  if (!allDay && inAllDayRow(o as OccurrenceWire)) return null;
  const dir = key === "ArrowUp" ? -1 : 1;
  if (shift) {
    // The length: a quarter of an hour (a day for an all-day event), never below the
    // shortest.
    if (allDay) {
      const days = Math.round((o.end - o.start) / 86_400);
      return { ...c, length: Math.max(1 - days, c.length + dir) };
    }
    const lengthNow = (o.end - o.start) / 60;
    return { ...c, length: Math.max(SHORTEST_MINUTES - lengthNow, c.length + dir * step) };
  }
  // An all-day event has no time of day: Left and Right move it.
  if (allDay) return null;
  return { ...c, minutes: c.minutes + dir * step };
}

/** `o` drawn at its new place (the shown times; an all-day event's days too). */
export function movedOccurrence(o: OccurrenceWire, c: TimeChange): OccurrenceWire {
  if (o.allDay) {
    const first = fromDayKey(o.startDate) ?? startOfDay(new Date(o.start * 1000));
    const end = fromDayKey(o.endDate) ?? addDays(first, 1);
    const newFirst = addDays(first, c.days);
    const newEnd = addDays(end, c.days + c.length);
    return {
      ...o,
      start: unix(newFirst),
      end: unix(newEnd),
      startDate: dayKey(newFirst),
      endDate: dayKey(newEnd),
    };
  }
  const start = new Date(
    addDaysKeepTime(new Date(o.start * 1000), c.days).getTime() + c.minutes * 60_000,
  );
  const end = new Date(
    addDaysKeepTime(new Date(o.end * 1000), c.days).getTime() + (c.minutes + c.length) * 60_000,
  );
  return { ...o, start: unix(start), end: unix(end) };
}

/**
 * Where a moved occurrence is now, in words, with its date (a move of a week or more in
 * Month reads the same weekday): "Tuesday 3 December 13:00" (all-day: "Tuesday 3 December").
 */
export function whereText(o: OccurrenceWire, hour12: boolean): string {
  const d = new Date(o.start * 1000);
  const day = `${WEEKDAYS[d.getDay()] ?? ""} ${String(d.getDate())} ${MONTHS[d.getMonth()] ?? ""}`;
  return o.allDay ? day : `${day} ${timeText(d, hour12)}`;
}

/** "1 h 45 min", "45 min", "2 h" (a length in minutes). */
export function lengthText(minutes: number): string {
  const h = Math.floor(minutes / 60);
  const m = Math.round(minutes - h * 60);
  if (h === 0) return `${String(m)} min`;
  return m === 0 ? `${String(h)} h` : `${String(h)} h ${String(m)} min`;
}

/**
 * The tip beside an event while it moves: "Tue 13:00–14:00" (all-day: "Tue 3"); while it
 * is resized, its end and length: "Ends 12:45 · 1 h 45 min" (all-day: "Ends Thu 5 · 3 days").
 */
export function tipText(o: OccurrenceWire, hour12: boolean, resize = false): string {
  const s = new Date(o.start * 1000);
  const e = new Date(o.end * 1000);
  if (resize && o.allDay) {
    const last = new Date((o.end - 86_400) * 1000);
    const days = Math.max(1, Math.round((o.end - o.start) / 86_400));
    return `Ends ${shortWeekday(last)} ${String(last.getDate())} · ${String(days)} ${days === 1 ? "day" : "days"}`;
  }
  if (resize) return `Ends ${timeText(e, hour12)} · ${lengthText((o.end - o.start) / 60)}`;
  if (o.allDay) return `${shortWeekday(s)} ${String(s.getDate())}`;
  return `${shortWeekday(s)} ${timeText(s, hour12)}–${timeText(e, hour12)}`;
}

/**
 * Why "All Events In The Series" is not offered for `change` of the series `f` (review
 * H2), or null when it is. Moving the series' start to another day moves every day of the
 * series only when its rule follows the start: every day, every week on the start's own
 * weekday, every month on the start's day of the month (up to the 28th: not every month
 * has a later day), every year on the start's date. A rule of several weekdays (Monday,
 * Wednesday and Friday; Monday to Friday), a weekday's place in the month or any other
 * list would keep its days while the start moves: then only this one day moves. A change
 * of time on the same day is always offered for the series.
 */
export function seriesDayProblem(f: EventFieldsWire, change: TimeChange): string | null {
  const after = retimedFields(f, change);
  if (!after || after.startDate === f.startDate) return null;
  const r = after.repeat;
  const why =
    "This series repeats on more than one day, so moving all of it to another day would not move each of its days. Only this one moves; change the series' days in the editor.";
  // A rule made elsewhere, kept as it is: its days are not known here.
  if (r.kind === "kept")
    return "WeMailIt does not know every day of this series' rule, so moving all of it to another day could leave days behind. Only this one moves.";
  if (r.kind !== "rule") return null;
  const byDay = r.byDay ?? [];
  const byMonthDay = r.byMonthDay ?? [];
  switch (r.frequency) {
    case "daily":
      return byDay.length > 0 || byMonthDay.length > 0 ? why : null;
    case "weekly": {
      if (byMonthDay.length > 0 || byDay.length > 1) return why;
      // One weekday: the new start's own (the rule followed the start).
      const at = fromDayKey(after.startDate);
      const own = at ? ["SU", "MO", "TU", "WE", "TH", "FR", "SA"][at.getDay()] : undefined;
      return byDay.length === 0 || byDay[0] === own ? null : why;
    }
    case "monthly": {
      // A weekday's place in the month ("the 2nd Wednesday") is not the same number of
      // days away in every month.
      if (byDay.length > 0 || byMonthDay.length > 1) return why;
      const day = Number(after.startDate.slice(8, 10));
      if (day > 28 || Number(f.startDate.slice(8, 10)) > 28)
        return "Not every month has this day, so the series cannot move to it. Only this one moves.";
      return byMonthDay.length === 0 || byMonthDay[0] === day ? null : why;
    }
    case "yearly":
      if (after.startDate.endsWith("-02-29") || f.startDate.endsWith("-02-29"))
        return "Not every year has 29 February, so the series cannot move to or from it. Only this one moves.";
      return byDay.length > 0 || byMonthDay.length > 0 ? why : null;
    default:
      return why;
  }
}

/**
 * The editor's fields after the change: the start (and the end) move by the same days
 * and minutes on the clock of the event's own zone (a floating time by the clock alone);
 * `length` moves the end only. A repeat that follows the start's day (every week on its
 * weekday…) follows it to the new day. Null when the change makes no sense (an end
 * before the start, a time the clocks skip).
 */
export function retimedFields(f: EventFieldsWire, c: TimeChange): EventFieldsWire | null {
  let after: EventFieldsWire;
  if (f.allDay) {
    const startDate = addDaysText(f.startDate, c.days);
    const endDate = addDaysText(f.endDate, c.days + c.length);
    if (endDate < startDate) return null;
    after = { ...f, startDate, endDate };
  } else {
    // A floating time (no zone) is moved by its clock: as if in UTC, kept without a zone.
    const sz = f.startZone ?? "UTC";
    const ez = f.endZone ?? (f.startZone ? sz : "UTC");
    const s = instantOf(addDaysText(f.startDate, c.days), f.startTime, sz);
    const e = instantOf(addDaysText(f.endDate, c.days), f.endTime, ez);
    if (s === null || e === null) return null;
    const start = s + c.minutes * 60;
    const end = e + (c.minutes + c.length) * 60;
    if (end - start < 60) return null;
    const a = wallText(start, sz);
    const b = wallText(end, ez);
    after = { ...f, startDate: a.date, startTime: a.time, endDate: b.date, endTime: b.time };
  }
  return repeatFollowingStart(f, after);
}

/**
 * Why This One And All After It is not offered for a series with people invited: a split
 * makes a new series, and the calendar server would send them new invitations.
 */
export const SPLIT_MEETING_TEXT =
  "This series has people invited, so This One And All After It is not offered: splitting it would make a new series and send them new invitations. Change only this one or all events in the series.";

/**
 * The series' fields started at one of its days (This One And All After It): the times of
 * `day` (that day's editor), the rest (repeat, people, text) the series'.
 */
export function fromDay(series: EventFieldsWire, day: EventFieldsWire): EventFieldsWire {
  return {
    ...series,
    allDay: day.allDay,
    startDate: day.startDate,
    startTime: day.startTime,
    endDate: day.endDate,
    endTime: day.endTime,
    startZone: day.startZone,
    endZone: day.endZone,
  };
}

/** `day` is the series' first day: This One And All After It is then the whole series. */
export function isFirstDay(series: EventFieldsWire, day: EventFieldsWire): boolean {
  return (
    series.startDate === day.startDate &&
    series.startTime === day.startTime &&
    series.allDay === day.allDay
  );
}
