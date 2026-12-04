// The Scheduling Assistant's arithmetic (design/mockups/calendar-next.html, view 4): the
// day's window, the times free for everyone required, clashes with the meeting and the words
// a screen reader hears for each row. Pure: no clock, no zone of its own (the caller's).

import type { BusyPeriodWire, PersonBusyWire } from "../api/types.ts";
import { addDaysText, dateWords, instantOf, wallText } from "./eventEdit.ts";

/** The hours the grid shows, and where suggestions are looked for (8:00 to 19:00). */
export const DAY_START_HOUR = 8;
export const DAY_END_HOUR = 19;
/** Suggestions start on the half hour. */
export const SUGGESTION_STEP = 30 * 60;
/** At most this many suggestions are offered. */
export const MAX_SUGGESTIONS = 3;
/** The meeting band moves by a quarter of an hour (arrow keys, dragging). */
export const MOVE_STEP = 15 * 60;
/** At most this many people are asked about at once (the server's limit). */
export const MAX_FREE_BUSY_PEOPLE = 30;

const pad = (n: number) => String(n).padStart(2, "0");

/** The person's part in the meeting: you organise it; others are required unless optional. */
export type SchedulingRole = "organiser" | "required" | "optional";

/** One row of the grid: what the server said, and the person's part. */
export interface SchedulingRow {
  person: PersonBusyWire;
  role: SchedulingRole;
  /** A mistyped attendee: shown, never asked. */
  invalid?: boolean;
}

/** The whole day asked about (`day` "YYYY-MM-DD" in `zone`): midnight to midnight. */
export function dayRange(day: string, zone: string): { from: number; to: number } | null {
  const from = instantOf(day, "00:00", zone) ?? instantOf(day, "01:00", zone);
  const to =
    instantOf(addDaysText(day, 1), "00:00", zone) ?? instantOf(addDaysText(day, 1), "01:00", zone);
  if (from === null || to === null || to <= from) return null;
  return { from, to };
}

/** The grid's window on `day` in `zone` (8:00 to 19:00), or null on a day without it. */
export function gridWindow(day: string, zone: string): { start: number; end: number } | null {
  const start = instantOf(day, `${pad(DAY_START_HOUR)}:00`, zone);
  const end = instantOf(day, `${pad(DAY_END_HOUR)}:00`, zone);
  if (start === null || end === null || end <= start) return null;
  return { start, end };
}

/** Whether `[start, end)` overlaps any of `busy`. */
function overlaps(busy: readonly BusyPeriodWire[], start: number, end: number): boolean {
  return busy.some((b) => b.start < end && b.end > start);
}

/** `busy` with `[start, end)` taken out (a period across it is cut in two). */
export function subtract(
  busy: readonly BusyPeriodWire[],
  start: number,
  end: number,
): BusyPeriodWire[] {
  const out: BusyPeriodWire[] = [];
  for (const b of busy) {
    if (b.end <= start || b.start >= end) {
      out.push(b);
      continue;
    }
    if (b.start < start) out.push({ ...b, end: start });
    if (b.end > end) out.push({ ...b, start: end });
  }
  return out;
}

/**
 * The rows with the meeting's own stored time taken out of every known row: the server
 * answers from the calendars as saved, so an existing meeting is busy for you and for
 * everyone who accepted it, and must not clash with itself. `own` is null for a new event
 * (or one stored as free).
 */
export function withoutMeeting(
  rows: readonly SchedulingRow[],
  own: { start: number; end: number } | null,
): SchedulingRow[] {
  if (!own || own.end <= own.start) return [...rows];
  return rows.map((r) =>
    r.person.state === "known"
      ? { ...r, person: { ...r.person, busy: subtract(r.person.busy, own.start, own.end) } }
      : r,
  );
}

/** Whether a row's busy times count: known and not cut off by a limit. */
export function isCounted(row: SchedulingRow): boolean {
  return row.role !== "optional" && row.person.state === "known" && !row.person.truncated;
}

/** The rows whose busy times count for a suggestion: you and the required people known. */
function counted(rows: readonly SchedulingRow[]): SchedulingRow[] {
  return rows.filter(isCounted);
}

/** `at` moved down to the quarter hour on the clock of `zone`. */
export function floorQuarter(at: number, zone: string): number {
  const minute = Number(wallText(at, zone).time.slice(3, 5));
  const seconds = ((at % 60) + 60) % 60;
  return at - (minute % 15) * 60 - seconds;
}

/** `at` to the nearest quarter hour on the clock of `zone`. */
export function roundQuarter(at: number, zone: string): number {
  return floorQuarter(at + MOVE_STEP / 2, zone);
}

/** The next quarter hour after (`direction` 1) or before (-1) `at` in `zone`. */
export function stepQuarter(at: number, direction: 1 | -1, zone: string): number {
  const down = floorQuarter(at, zone);
  if (direction > 0) return down + MOVE_STEP;
  return down < at ? down : down - MOVE_STEP;
}

/** A start kept inside the window so that a meeting of `length` fits (its first slot when not). */
export function clampStart(
  at: number,
  window: { start: number; end: number },
  length: number,
): number {
  const last = window.end - length;
  if (last <= window.start) return window.start;
  return Math.min(Math.max(at, window.start), last);
}

/**
 * The times on `day` between 8:00 and 19:00 (in `zone`) when a meeting of `length` seconds
 * is free for you and every required person whose busy times are known, on the half hour,
 * at most three, the one nearest `near` first then by time. People not known do not count
 * (the caller says so).
 */
export function suggestTimes(
  rows: readonly SchedulingRow[],
  day: string,
  zone: string,
  length: number,
  near: number,
): number[] {
  const window = gridWindow(day, zone);
  if (!window || length <= 0 || length > window.end - window.start) return [];
  const busy = counted(rows).flatMap((r) => r.person.busy);
  const free: number[] = [];
  for (let at = window.start; at + length <= window.end; at += SUGGESTION_STEP) {
    if (!overlaps(busy, at, at + length)) free.push(at);
  }
  // The nearest to the meeting's own time first, then the next ones by time.
  const nearest = [...free].sort((a, b) => Math.abs(a - near) - Math.abs(b - near) || a - b);
  return nearest.slice(0, MAX_SUGGESTIONS).sort((a, b) => a - b);
}

/** The people (not you) busy, tentative or away during the meeting, with how and until when. */
export function clashes(
  rows: readonly SchedulingRow[],
  start: number,
  end: number,
): { address: string; kind: BusyPeriodWire["kind"]; until: number }[] {
  const out: { address: string; kind: BusyPeriodWire["kind"]; until: number }[] = [];
  for (const r of rows) {
    if (r.person.you || r.person.state !== "known") continue;
    const hit = r.person.busy.find((b) => b.start < end && b.end > start);
    if (hit) out.push({ address: r.person.address, kind: hit.kind, until: hit.end });
  }
  return out;
}

/** "14:00 clashes with lee@example.org (busy until 14:30)." (the mockup's words). */
export function clashWords(
  found: readonly { address: string; kind: BusyPeriodWire["kind"]; until: number }[],
  start: number,
  zone: string,
): string {
  if (found.length === 0) return "";
  const who = found.map(
    (c) => `${c.address} (${KIND_WORDS[c.kind].toLowerCase()} until ${clock(c.until, zone)})`,
  );
  const last = who.pop() ?? "";
  const list = who.length === 0 ? last : `${who.join(", ")} and ${last}`;
  return `${clock(start, zone)} clashes with ${list}.`;
}

/** "Thu 14:30 – 15:30": a suggested time, in `zone`. */
export function suggestionWords(at: number, length: number, zone: string): string {
  const day = dateWords(wallText(at, zone).date).slice(0, 3);
  return `${day} ${clock(at, zone)} – ${clock(at + length, zone)}`;
}

/** The same clock time `days` later in `zone`; on a day without it, the next quarter hour. */
export function shiftDays(at: number, days: number, zone: string): number | null {
  const w = wallText(at, zone);
  const date = addDaysText(w.date, days);
  const same = instantOf(date, w.time, zone);
  if (same !== null) return same;
  // A clock change skips that time: the first quarter hour after the gap.
  const [h, m] = w.time.split(":").map(Number);
  for (let step = 1; step <= 16; step += 1) {
    const total = (h ?? 0) * 60 + (m ?? 0) + step * 15;
    if (total >= 24 * 60) break;
    const later = instantOf(date, `${pad(Math.floor(total / 60))}:${pad(total % 60)}`, zone);
    if (later !== null) return later;
  }
  return null;
}

/** How busy someone is during the meeting (the phone's list). */
export function stateDuring(
  person: PersonBusyWire,
  start: number,
  end: number,
): "free" | BusyPeriodWire["kind"] | "not_known" | "outside" {
  if (person.state === "outside") return "outside";
  if (person.state !== "known") return "not_known";
  const hits = person.busy.filter((b) => b.start < end && b.end > start);
  if (hits.some((b) => b.kind === "busy")) return "busy";
  if (hits.some((b) => b.kind === "away")) return "away";
  if (hits.some((b) => b.kind === "tentative")) return "tentative";
  return "free";
}

/** "13:00" of `at` in `zone` (24-hour, as the editor's time fields). */
export function clock(at: number, zone: string): string {
  return wallText(at, zone).time;
}

export const KIND_WORDS: Record<BusyPeriodWire["kind"], string> = {
  busy: "Busy",
  tentative: "Tentative",
  away: "Away",
};

/**
 * What a screen reader hears for a row (each row has a text summary): "Free from 8:00 to
 * 19:00", or the busy times in the window, or why nothing is known.
 */
export function rowSummary(row: SchedulingRow, day: string, zone: string): string {
  const p = row.person;
  if (row.invalid) return "Not an email address.";
  if (p.state === "outside") return "Not known: outside your mail server.";
  if (p.state === "not_known") return "Not known.";
  const window = gridWindow(day, zone);
  const shown = window
    ? p.busy.filter((b) => b.start < window.end && b.end > window.start)
    : p.busy;
  const span = `${pad(DAY_START_HOUR)}:00 to ${pad(DAY_END_HOUR)}:00`;
  // Cut off by a limit: never read as free.
  if (shown.length === 0) return p.truncated ? "Not all known." : `Free from ${span}.`;
  const parts = shown.map(
    (b) => `${KIND_WORDS[b.kind]} ${clock(b.start, zone)} to ${clock(b.end, zone)}`,
  );
  return `${parts.join(", ")}${p.truncated ? ", and more" : ""}.`;
}

/** Where `[start, end)` falls in the window, as percentages of its width (clipped). */
export function placeIn(
  window: { start: number; end: number },
  start: number,
  end: number,
): { left: number; width: number } | null {
  const a = Math.max(start, window.start);
  const b = Math.min(end, window.end);
  if (b <= a) return null;
  const span = window.end - window.start;
  return { left: ((a - window.start) / span) * 100, width: ((b - a) / span) * 100 };
}
