// The event editor's model (round two, design/mockups/calendar.html, view 2): wall-clock
// dates and times in a named zone, the repeat presets, the reminder choices, the field
// checks the editor makes before saving (the server checks again), and the rows of
// "Changed Elsewhere". Every date and time here is wall-clock text ("YYYY-MM-DD",
// "HH:MM") in an IANA zone, worked out with Intl in that zone: never in the zone of the
// machine the page runs on.

import type {
  CalendarSettingsWire,
  EventFieldsWire,
  EventRepeatWire,
  OccurrenceWire,
} from "../api/types.ts";
import { parseRecipient, splitRecipients } from "../compose/addresses.ts";
import { fromDayKey, MONTHS, ordinalNumber, ruleText, WEEKDAYS } from "./calendarModel.ts";

// ------------------------------------------------------------------------ zones

interface Wall {
  y: number;
  mo: number;
  d: number;
  h: number;
  mi: number;
}

const formats = new Map<string, Intl.DateTimeFormat>();

function formatIn(zone: string): Intl.DateTimeFormat {
  let f = formats.get(zone);
  if (!f) {
    f = new Intl.DateTimeFormat("en-US", {
      timeZone: zone,
      hourCycle: "h23",
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
    });
    formats.set(zone, f);
  }
  return f;
}

/** Whether `zone` is one Intl knows. */
export function knownZone(zone: string): boolean {
  try {
    formatIn(zone);
    return true;
  } catch {
    return false;
  }
}

/** The wall clock in `zone` at `at` (Unix seconds). */
function wallAt(at: number, zone: string): Wall {
  const parts = formatIn(zone).formatToParts(new Date(at * 1000));
  const n = (t: string) => Number(parts.find((p) => p.type === t)?.value ?? "0");
  return { y: n("year"), mo: n("month"), d: n("day"), h: n("hour") % 24, mi: n("minute") };
}

const pad = (n: number) => String(n).padStart(2, "0");
const dateOf = (w: Wall) => `${String(w.y)}-${pad(w.mo)}-${pad(w.d)}`;
const timeOf = (w: Wall) => `${pad(w.h)}:${pad(w.mi)}`;

/** "YYYY-MM-DD" and "HH:MM" of `at` in `zone`. */
export function wallText(at: number, zone: string): { date: string; time: string } {
  const w = wallAt(at, zone);
  return { date: dateOf(w), time: timeOf(w) };
}

function parseDate(date: string): { y: number; mo: number; d: number } | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date);
  if (!m) return null;
  const y = Number(m[1]);
  const mo = Number(m[2]);
  const d = Number(m[3]);
  const back = new Date(Date.UTC(y, mo - 1, d));
  if (back.getUTCFullYear() !== y || back.getUTCMonth() !== mo - 1 || back.getUTCDate() !== d)
    return null;
  return { y, mo, d };
}

function parseTime(time: string): { h: number; mi: number } | null {
  const m = /^(\d{2}):(\d{2})$/.exec(time);
  if (!m) return null;
  const h = Number(m[1]);
  const mi = Number(m[2]);
  return h < 24 && mi < 60 ? { h, mi } : null;
}

/**
 * The instant (Unix seconds) of the wall-clock `date` `time` in `zone`; null when the
 * text is not a date and time, or when that time does not exist there (the clocks
 * skipped it). A time that happens twice (clocks set back) is its first.
 */
export function instantOf(date: string, time: string, zone: string): number | null {
  const d = parseDate(date);
  const t = parseTime(time);
  if (!d || !t) return null;
  const asUtc = Date.UTC(d.y, d.mo - 1, d.d, t.h, t.mi) / 1000;
  // Offsets of up to ±18 hours: try the two around the guess and keep the earliest match.
  const found: number[] = [];
  for (const probe of [asUtc - 86_400, asUtc, asUtc + 86_400]) {
    const w = wallAt(probe, zone);
    const offset = Date.UTC(w.y, w.mo - 1, w.d, w.h, w.mi) / 1000 - probe;
    const at = asUtc - offset;
    const back = wallAt(at, zone);
    if (dateOf(back) === date && timeOf(back) === time && !found.includes(at)) found.push(at);
  }
  if (found.length === 0) return null;
  return Math.min(...found);
}

/** `date` plus `n` days ("YYYY-MM-DD", calendar arithmetic). */
export function addDaysText(date: string, n: number): string {
  const d = parseDate(date);
  if (!d) return date;
  const t = new Date(Date.UTC(d.y, d.mo - 1, d.d + n));
  return `${String(t.getUTCFullYear())}-${pad(t.getUTCMonth() + 1)}-${pad(t.getUTCDate())}`;
}

/** 0 = Sunday … 6 = Saturday of `date`. */
export function weekdayOf(date: string): number {
  const d = parseDate(date);
  return d ? new Date(Date.UTC(d.y, d.mo - 1, d.d)).getUTCDay() : 0;
}

/** "Wednesday 25 November" (with the year when it is not `thisYear`). */
export function dateWords(date: string, thisYear?: number): string {
  const d = parseDate(date);
  if (!d) return date;
  const wd = WEEKDAYS[weekdayOf(date)] ?? "";
  const mon = MONTHS[d.mo - 1] ?? "";
  return `${wd} ${String(d.d)} ${mon}${thisYear !== undefined && d.y !== thisYear ? ` ${String(d.y)}` : ""}`;
}

// ------------------------------------------------------------------------ new events

const BYDAY = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"] as const;

/** All-day reminders (minutes before the start, midnight): 09:00 the day before or on it. */
export const ALL_DAY_REMINDERS = { none: null, day_before: 900, on_the_day: -540 } as const;

/** The fields of a new event starting at `at` in `zone`: one hour, the default reminder. */
export function newEventFields(
  at: number,
  zone: string,
  settings: Pick<CalendarSettingsWire, "timedReminder" | "allDayReminder"> | null,
  allDay = false,
): EventFieldsWire {
  const start = wallText(at, zone);
  const end = wallText(at + 3600, zone);
  return {
    summary: "",
    location: "",
    description: "",
    allDay,
    startDate: start.date,
    startTime: allDay ? "" : start.time,
    endDate: allDay ? start.date : end.date,
    endTime: allDay ? "" : end.time,
    startZone: zone,
    endZone: zone,
    repeat: { kind: "none" },
    reminder: allDay
      ? ALL_DAY_REMINDERS[settings?.allDayReminder ?? "none"]
      : settings
        ? settings.timedReminder
        : 15,
    free: allDay,
    attendees: [],
  };
}

/** The next whole hour after `now` on `day` ("YYYY-MM-DD"), or 09:00 on another day. */
export function defaultStart(day: string, now: number, zone: string): number {
  const today = wallText(now, zone);
  if (day === today.date) {
    const hour = Number(today.time.slice(0, 2));
    if (hour < 23) {
      const at = instantOf(day, `${pad(hour + 1)}:00`, zone);
      if (at !== null) return at;
    }
  }
  return instantOf(day, "09:00", zone) ?? instantOf(day, "10:00", zone) ?? now;
}

/**
 * The fields after the start moved to `startDate` `startTime`: the end keeps the length
 * the event had (by the clock: an hour is an hour across a clock change).
 */
export function moveStart(
  f: EventFieldsWire,
  startDate: string,
  startTime: string,
): EventFieldsWire {
  if (f.allDay) {
    const length = daysBetween(f.startDate, f.endDate);
    if (length === null || parseDate(startDate) === null) return { ...f, startDate };
    return { ...f, startDate, endDate: addDaysText(startDate, Math.max(0, length)) };
  }
  const startZone = f.startZone ?? "UTC";
  const endZone = f.endZone ?? startZone;
  const before = instantOf(f.startDate, f.startTime, startZone);
  const end = instantOf(f.endDate, f.endTime, endZone);
  const after = instantOf(startDate, startTime, startZone);
  if (before === null || end === null || after === null || end < before)
    return { ...f, startDate, startTime };
  const moved = wallText(after + (end - before), endZone);
  return { ...f, startDate, startTime, endDate: moved.date, endTime: moved.time };
}

function daysBetween(a: string, b: string): number | null {
  const x = parseDate(a);
  const y = parseDate(b);
  if (!x || !y) return null;
  return Math.round((Date.UTC(y.y, y.mo - 1, y.d) - Date.UTC(x.y, x.mo - 1, x.d)) / 86_400_000);
}

/** All Day switched on or off: the dates stay, the times come back as a default hour. */
export function withAllDay(f: EventFieldsWire, allDay: boolean, zone: string): EventFieldsWire {
  if (f.allDay === allDay) return f;
  if (allDay) return { ...f, allDay, startTime: "", endTime: "", free: f.free };
  const z = f.startZone ?? zone;
  const at = instantOf(f.startDate, "09:00", z) ?? instantOf(f.startDate, "10:00", z);
  const end = at === null ? null : wallText(at + 3600, z);
  return {
    ...f,
    allDay,
    startTime: at === null ? "09:00" : wallText(at, z).time,
    endDate: end?.date ?? f.startDate,
    endTime: end?.time ?? "10:00",
    startZone: z,
    endZone: f.endZone ?? z,
  };
}

// ------------------------------------------------------------------------ repeat

export type RepeatPreset =
  "none" | "day" | "weekday" | "week" | "month" | "monthwd" | "year" | "custom" | "kept";

const ORDINAL_WORDS = ["First", "Second", "Third", "Fourth", "Fifth"] as const;

/** The repeat choices for a series starting on `date` (the mockup's seven, and Custom). */
export function repeatPresets(date: string): { id: RepeatPreset; label: string }[] {
  const d = parseDate(date);
  const day = d?.d ?? 1;
  const wd = WEEKDAYS[weekdayOf(date)] ?? "";
  const nth = ORDINAL_WORDS[Math.floor((day - 1) / 7)] ?? "Fifth";
  return [
    { id: "none", label: "Does Not Repeat" },
    { id: "day", label: "Every Day" },
    { id: "weekday", label: "Every Weekday (Monday To Friday)" },
    { id: "week", label: `Every Week On ${wd}` },
    { id: "month", label: `Every Month On The ${ordinalNumber(day)}` },
    { id: "monthwd", label: `Every Month On The ${nth} ${wd}` },
    { id: "year", label: `Every Year On ${String(day)} ${MONTHS[(d?.mo ?? 1) - 1] ?? ""}` },
    { id: "custom", label: "Custom…" },
  ];
}

/** The rule of preset `id` for a series starting on `date`. */
export function presetRepeat(id: RepeatPreset, date: string): EventRepeatWire {
  const d = parseDate(date);
  const wd = BYDAY[weekdayOf(date)] ?? "MO";
  const rule = (r: Partial<EventRepeatWire>): EventRepeatWire => ({
    kind: "rule",
    interval: 1,
    byDay: [],
    byMonthDay: [],
    until: null,
    count: null,
    ...r,
  });
  switch (id) {
    case "none":
      return { kind: "none" };
    case "kept":
      return { kind: "kept" };
    case "day":
      return rule({ frequency: "daily" });
    case "weekday":
      return rule({ frequency: "weekly", byDay: ["MO", "TU", "WE", "TH", "FR"] });
    case "week":
    case "custom":
      return rule({ frequency: "weekly", byDay: [wd] });
    case "month":
      return rule({ frequency: "monthly", byMonthDay: [d?.d ?? 1] });
    case "monthwd":
      return rule({
        frequency: "monthly",
        byDay: [`${String(Math.floor(((d?.d ?? 1) - 1) / 7) + 1)}${wd}`],
      });
    case "year":
      return rule({ frequency: "yearly" });
  }
}

const sameList = (a: readonly unknown[] | undefined, b: readonly unknown[] | undefined) =>
  JSON.stringify(a ?? []) === JSON.stringify(b ?? []);

/** Which preset `r` is for a series starting on `date` (`custom` when none is). */
export function presetOf(r: EventRepeatWire, date: string): RepeatPreset {
  if (r.kind === "none") return "none";
  if (r.kind === "kept") return "kept";
  const plain = (r.interval ?? 1) === 1 && !r.until && !r.count;
  if (plain)
    for (const id of ["day", "weekday", "week", "month", "monthwd", "year"] as const) {
      const p = presetRepeat(id, date);
      if (
        p.frequency === r.frequency &&
        sameList(p.byDay, r.byDay) &&
        sameList(p.byMonthDay, r.byMonthDay)
      )
        return id;
    }
  return "custom";
}

/**
 * A rule of the editor in words, with the day it really uses for a series starting on
 * `startDate` ("Every Month On The 26th, Until 30 June 2027"): the same words as the
 * event's details. A weekly rule without a day says to choose one.
 */
export function customText(r: EventRepeatWire, startDate: string): string {
  if (r.kind !== "rule" || !r.frequency) return "";
  if (r.frequency === "weekly" && (r.byDay ?? []).length === 0) {
    const n = r.interval ?? 1;
    return `Every ${n === 1 ? "Week" : `${String(n)} Weeks`} (Choose At Least One Day)`;
  }
  const start = fromDayKey(startDate) ?? new Date(1970, 0, 1);
  return ruleText(
    {
      frequency: r.frequency,
      interval: r.interval ?? 1,
      count: r.count ?? null,
      untilDate: r.until ?? null,
      byDay: r.byDay ?? [],
      byMonthDay: r.byMonthDay ?? [],
      byMonth: [],
      bySetPos: [],
    },
    start,
  );
}

/**
 * The fields after the start date moved from `before`'s to `after`'s: a repeat that
 * follows the start (the weekday, the day of the month or the weekday's place in the
 * month of the old start, as the presets make them) is worked out again from the new
 * start, so "Every Month On The 26th" becomes "Every Month On The 1st" when the event
 * moves to the 1st. Other days of a rule (several weekdays, Monday To Friday) stay.
 */
export function repeatFollowingStart(
  before: EventFieldsWire,
  after: EventFieldsWire,
): EventFieldsWire {
  const r = after.repeat;
  if (r.kind !== "rule" || before.startDate === after.startDate) return after;
  if (parseDate(before.startDate) === null || parseDate(after.startDate) === null) return after;
  const old = {
    week: presetRepeat("week", before.startDate),
    month: presetRepeat("month", before.startDate),
    monthwd: presetRepeat("monthwd", before.startDate),
  };
  const fresh = {
    week: presetRepeat("week", after.startDate),
    month: presetRepeat("month", after.startDate),
    monthwd: presetRepeat("monthwd", after.startDate),
  };
  const byDay = r.byDay ?? [];
  const byMonthDay = r.byMonthDay ?? [];
  const moved = (change: Partial<EventRepeatWire>): EventFieldsWire => ({
    ...after,
    repeat: { ...r, ...change },
  });
  if (r.frequency === "weekly" && sameList(byDay, old.week.byDay))
    return moved({ byDay: [...(fresh.week.byDay ?? [])] });
  if (r.frequency === "monthly" && byDay.length === 0 && sameList(byMonthDay, old.month.byMonthDay))
    return moved({ byMonthDay: [...(fresh.month.byMonthDay ?? [])] });
  if (r.frequency === "monthly" && byMonthDay.length === 0 && sameList(byDay, old.monthwd.byDay))
    return moved({ byDay: [...(fresh.monthwd.byDay ?? [])] });
  return after;
}

// ------------------------------------------------------------------------ reminders

/** The reminder choices of a timed event (minutes before; null: none). */
export const TIMED_REMINDERS: readonly { value: number | null; label: string }[] = [
  { value: null, label: "No Reminder" },
  { value: 0, label: "At The Start" },
  { value: 5, label: "5 Minutes Before" },
  { value: 15, label: "15 Minutes Before" },
  { value: 30, label: "30 Minutes Before" },
  { value: 60, label: "1 Hour Before" },
  { value: 1440, label: "1 Day Before" },
];

/** The reminder choices of an all-day event. */
export const ALL_DAY_REMINDER_CHOICES: readonly { value: number | null; label: string }[] = [
  { value: null, label: "No Reminder" },
  { value: 900, label: "09:00 The Day Before" },
  { value: -540, label: "09:00 On The Day" },
];

/** The choices, with the event's own value added when it is none of them. */
export function reminderChoices(
  allDay: boolean,
  current: number | null,
): { value: number | null; label: string }[] {
  const list = [...(allDay ? ALL_DAY_REMINDER_CHOICES : TIMED_REMINDERS)];
  if (!list.some((c) => c.value === current) && current !== null)
    list.push({ value: current, label: reminderWords(current) });
  return list;
}

/** "45 Minutes Before", "2 Hours After". */
export function reminderWords(minutes: number): string {
  const after = minutes < 0;
  const m = Math.abs(minutes);
  const text =
    m % 1440 === 0 && m > 0
      ? `${String(m / 1440)} ${m === 1440 ? "Day" : "Days"}`
      : m % 60 === 0 && m > 0
        ? `${String(m / 60)} ${m === 60 ? "Hour" : "Hours"}`
        : `${String(m)} ${m === 1 ? "Minute" : "Minutes"}`;
  return m === 0 ? "At The Start" : `${text} ${after ? "After" : "Before"}`;
}

// ------------------------------------------------------------------------ attendees

/** The most people one meeting invites (the server's limit). */
export const MAX_ATTENDEES = 100;

/** Whether `a` reads as one email address (the server checks again). */
export function isAttendeeAddress(a: string): boolean {
  return /^[^\s@<>()",;:]+@[^\s@<>()",;:]+\.[^\s@<>()",;:.]+$/.test(a);
}

/**
 * The addresses of one piece of typed or pasted text: split at commas, semicolons and line
 * breaks outside quotes and angle brackets (as the composer does), so `Dana Reyes
 * <dana@example.com>, "Lee, Sam" <sam@example.com>` gives two addresses. A piece without
 * angle brackets may hold several addresses split by spaces; its words that are no
 * address are left out when it has any address, else the piece stays whole (and is
 * marked as not an address).
 */
export function attendeeAddresses(text: string): string[] {
  const out: string[] = [];
  for (const part of splitRecipients(text)) {
    if (part.includes("<")) {
      const r = parseRecipient(part);
      if (r && r.address !== "") out.push(r.address);
      continue;
    }
    const words = part.split(/\s+/).filter((w) => w !== "");
    const addresses = words.filter((w) => isAttendeeAddress(w));
    if (addresses.length > 0) out.push(...addresses);
    else out.push(part);
  }
  return out;
}

/**
 * What the attendee box holds while typing: the pieces finished by a comma or semicolon
 * outside quotes and angle brackets (`done`), and the piece still being typed (`rest`).
 */
export function splitTyped(text: string): { done: string; rest: string } {
  let quoted = false;
  let angled = false;
  let cut = -1;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (ch === '"') quoted = !quoted;
    else if (ch === "<" && !quoted) angled = true;
    else if (ch === ">" && !quoted) angled = false;
    else if (!quoted && !angled && (ch === "," || ch === ";" || ch === "\n")) cut = i;
  }
  return cut < 0
    ? { done: "", rest: text }
    : { done: text.slice(0, cut), rest: text.slice(cut + 1).trimStart() };
}

/**
 * The addresses typed into the attendee box (see `attendeeAddresses`) added to `list`:
 * duplicates (any case) and `own` are left out.
 */
export function addAttendees(list: readonly string[], text: string, own = ""): string[] {
  const out = [...list];
  for (const raw of attendeeAddresses(text)) {
    const a = raw.trim().replace(/^<|>$/g, "");
    if (a === "") continue;
    const low = a.toLowerCase();
    if (low === own.toLowerCase()) continue;
    if (out.some((x) => x.toLowerCase() === low)) continue;
    out.push(a);
  }
  return out;
}

// ------------------------------------------------------------------------ checks

/** A problem of one field, named as the server names it (`startTime`, `endDate`, …). */
export interface EditProblem {
  field: string;
  code: string;
  message: string;
}

const SKIPPED = "This time does not exist on that day: the clocks change. Choose another time.";

/** Whether the times of `a` and `b` are the same (dates, times, zones and All Day). */
export function sameTimes(a: EventFieldsWire, b: EventFieldsWire): boolean {
  return (
    a.allDay === b.allDay &&
    a.startDate === b.startDate &&
    a.endDate === b.endDate &&
    (a.allDay || (a.startTime === b.startTime && a.endTime === b.endTime)) &&
    (a.startZone ?? null) === (b.startZone ?? null) &&
    (a.endZone ?? null) === (b.endZone ?? null)
  );
}

/**
 * What the editor checks before saving, with the server's field names, codes and words
 * (the server checks all of it again, and more). With `stored` (an event as it is on the
 * server), only what changed is checked, as the server does: an event made elsewhere
 * with no length, or with no title, can still get a new reminder.
 */
export function editProblems(
  f: EventFieldsWire,
  stored: EventFieldsWire | null = null,
): EditProblem[] {
  const out: EditProblem[] = [];
  const push = (field: string, code: string, message: string) => {
    out.push({ field, code, message });
  };
  if (f.summary.trim() === "" && (stored === null || stored.summary !== f.summary))
    push("summary", "required", "Enter a title.");
  if (stored === null || !sameTimes(f, stored)) timeProblems(f, push);
  // The rule's end is checked against the start, so a moved start checks it again.
  const repeatSame =
    stored !== null &&
    stored.startDate === f.startDate &&
    JSON.stringify(normalised(stored).repeat) === JSON.stringify(normalised(f).repeat);
  if (!repeatSame) repeatProblems(f, push);
  const before = stored ? stored.attendees : [];
  if (JSON.stringify(f.attendees) !== JSON.stringify(before)) {
    const bad = f.attendees.find((a) => !isAttendeeAddress(a));
    if (bad !== undefined)
      push("attendees", "invalid_address", `Correct or remove ${bad}: it is not an email address.`);
    else if (f.attendees.length > MAX_ATTENDEES)
      push("attendees", "too_many", `Invite at most ${String(MAX_ATTENDEES)} people.`);
  }
  return out;
}

type Push = (field: string, code: string, message: string) => void;

function timeProblems(f: EventFieldsWire, push: Push): void {
  const dates = parseDate(f.startDate) !== null && parseDate(f.endDate) !== null;
  if (parseDate(f.startDate) === null) push("startDate", "date", "Enter a date (1900 to 2200).");
  if (parseDate(f.endDate) === null) push("endDate", "date", "Enter a date (1900 to 2200).");
  if (f.allDay) {
    if (dates && (daysBetween(f.startDate, f.endDate) ?? 0) < 0)
      push("endTime", "end_before_start", "The end must be after the start.");
  } else {
    const times = parseTime(f.startTime) !== null && parseTime(f.endTime) !== null;
    if (parseTime(f.startTime) === null) push("startTime", "time", "Enter a time (HH:MM).");
    if (parseTime(f.endTime) === null) push("endTime", "time", "Enter a time (HH:MM).");
    if (dates && times) {
      const start = instantOf(f.startDate, f.startTime, f.startZone ?? "UTC");
      const end = instantOf(f.endDate, f.endTime, f.endZone ?? f.startZone ?? "UTC");
      if (start === null) push("startTime", "skipped_time", SKIPPED);
      if (end === null) push("endTime", "skipped_time", SKIPPED);
      if (start !== null && end !== null && end <= start)
        push("endTime", "end_before_start", "The end must be after the start.");
    }
  }
}

function repeatProblems(f: EventFieldsWire, push: Push): void {
  const r = f.repeat;
  if (r.kind === "rule") {
    const n = r.interval ?? 1;
    if (!Number.isInteger(n) || n < 1 || n > 99)
      push("repeat", "repeat", "Repeat every 1 to 99 days, weeks, months or years.");
    if (r.frequency === "weekly" && !r.byDay?.length)
      push("repeat", "repeat", "Choose at least one day of the week.");
    if (r.until && r.count)
      push("repeat", "repeat", "Choose one end: on a date or after a number of times.");
    if (r.until && parseDate(r.until) === null)
      push("repeat", "repeat", "Enter the last date (1900 to 2200).");
    else if (r.until && r.until < f.startDate)
      push("repeat", "repeat", "The last date must not be before the start.");
    if (r.count !== null && r.count !== undefined && (r.count < 1 || r.count > 999))
      push("repeat", "repeat", "Repeat 1 to 999 times.");
  }
}

/** The two fields are the same (what a save would change nothing of). */
export function sameFields(a: EventFieldsWire, b: EventFieldsWire): boolean {
  return JSON.stringify(normalised(a)) === JSON.stringify(normalised(b));
}

/**
 * Round three: whether saving `fields` over `base` sends the attendees anything: only a
 * change they see does (title, place, times, repeat, who is invited), never one of your
 * reminder, Show As or notes alone (RFC 5546: only significant changes raise SEQUENCE).
 * `server` is the editor's own say when it gives one (`sendsUpdates`): false sends nothing.
 */
export function updatesSent(
  base: EventFieldsWire,
  fields: EventFieldsWire,
  server: boolean | null = null,
): boolean {
  if (server === false) return false;
  const a = normalised(base);
  const b = normalised(fields);
  const low = (l: string[]) => l.map((x) => x.toLowerCase()).sort();
  return (
    a.summary !== b.summary ||
    a.location !== b.location ||
    !sameTimes(a, b) ||
    JSON.stringify(a.repeat) !== JSON.stringify(b.repeat) ||
    JSON.stringify(low(a.attendees)) !== JSON.stringify(low(b.attendees))
  );
}

function normalised(f: EventFieldsWire): EventFieldsWire {
  return {
    ...f,
    repeat:
      f.repeat.kind === "rule"
        ? {
            kind: "rule",
            ...(f.repeat.frequency ? { frequency: f.repeat.frequency } : {}),
            interval: f.repeat.interval ?? 1,
            byDay: f.repeat.byDay ?? [],
            byMonthDay: f.repeat.byMonthDay ?? [],
            until: f.repeat.until ?? null,
            count: f.repeat.count ?? null,
          }
        : { kind: f.repeat.kind },
    startZone: f.startZone ?? null,
    endZone: f.endZone ?? null,
    reminder: f.reminder ?? null,
    attendees: f.attendees,
  };
}

// ------------------------------------------------------------------------ conflict

export interface ConflictRow {
  label: string;
  server: string;
  mine: string;
  differs: boolean;
}

function whenWords(f: EventFieldsWire): string {
  if (f.allDay)
    return f.startDate === f.endDate
      ? `${f.startDate}, all day`
      : `${f.startDate} – ${f.endDate}, all day`;
  const zone =
    f.startZone && f.startZone !== f.endZone
      ? ` (${f.startZone} – ${f.endZone ?? ""})`
      : f.startZone
        ? ` (${f.startZone})`
        : "";
  return f.startDate === f.endDate
    ? `${f.startDate}, ${f.startTime}–${f.endTime}${zone}`
    : `${f.startDate} ${f.startTime} – ${f.endDate} ${f.endTime}${zone}`;
}

function repeatWords(r: EventRepeatWire, date: string): string {
  if (r.kind === "none") return "Does Not Repeat";
  if (r.kind === "kept") return "Repeats (Rule Made Elsewhere)";
  const id = presetOf(r, date);
  return id === "custom"
    ? customText(r, date)
    : (repeatPresets(date).find((p) => p.id === id)?.label ?? "");
}

/** The rows of "X Was Changed Elsewhere": the server's version beside the person's. */
export function conflictRows(server: EventFieldsWire, mine: EventFieldsWire): ConflictRow[] {
  const row = (label: string, a: string, b: string): ConflictRow => ({
    label,
    server: a,
    mine: b,
    differs: a !== b,
  });
  const rem = (f: EventFieldsWire) =>
    f.reminder === null ? "No Reminder" : reminderWords(f.reminder);
  return [
    row("Title", server.summary, mine.summary),
    row("Time", whenWords(server), whenWords(mine)),
    row(
      "Repeat",
      repeatWords(server.repeat, server.startDate),
      repeatWords(mine.repeat, mine.startDate),
    ),
    row("Location", server.location, mine.location),
    row("Reminder", rem(server), rem(mine)),
    row("Show As", server.free ? "Free" : "Busy", mine.free ? "Free" : "Busy"),
    row("Description", server.description, mine.description),
    row("Attendees", server.attendees.join(", "), mine.attendees.join(", ")),
  ];
}

// ------------------------------------------------------------------------ occurrences

/** The occurrence number of `occ` (the part of its key after `@`), or null. */
export function occurrenceNumber(occ: Pick<OccurrenceWire, "key">): number | null {
  const at = occ.key.lastIndexOf("@");
  if (at < 0) return null;
  const n = Number(occ.key.slice(at + 1));
  return Number.isSafeInteger(n) ? n : null;
}

const HIDDEN = new Set([
  0x061c, 0x200e, 0x200f, 0x2028, 0x2029, 0x202a, 0x202b, 0x202c, 0x202d, 0x202e, 0x2066, 0x2067,
  0x2068, 0x2069,
]);

/**
 * `text` without the characters the server refuses to store (control and direction
 * characters; line breaks are kept in notes, "\r\n" becomes "\n"; a tab or a line break
 * in a one-line field becomes a space). Used on what is typed or pasted.
 */
export function withoutControls(text: string, multiline: boolean): string {
  let out = "";
  for (const ch of text.replace(/\r\n?/g, "\n")) {
    const c = ch.codePointAt(0) ?? 0;
    if (c === 10 && multiline) out += ch;
    else if (c === 9 || c === 10) out += " ";
    else if (c < 32 || c === 127 || (c >= 0x80 && c < 0xa0) || HIDDEN.has(c)) continue;
    else out += ch;
  }
  return out;
}
