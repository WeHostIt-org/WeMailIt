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
    const lengthNow = (o.end - o.start) / 60;
    const end = snap(clockMinutes(o.start) + lengthNow + moved, fine) - clockMinutes(o.start);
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

/** Where a moved occurrence is now, in words: "Tuesday 13:00" (all-day: "Tuesday"). */
export function whereText(o: OccurrenceWire, hour12: boolean): string {
  const d = new Date(o.start * 1000);
  const day = WEEKDAYS[d.getDay()] ?? "";
  return o.allDay ? day : `${day} ${timeText(d, hour12)}`;
}

/** The tip beside an event while it moves: "Tue 13:00–14:00" (all-day: "Tue 3 Dec"). */
export function tipText(o: OccurrenceWire, hour12: boolean): string {
  const s = new Date(o.start * 1000);
  if (o.allDay) return `${shortWeekday(s)} ${String(s.getDate())}`;
  return `${shortWeekday(s)} ${timeText(s, hour12)}–${timeText(new Date(o.end * 1000), hour12)}`;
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
