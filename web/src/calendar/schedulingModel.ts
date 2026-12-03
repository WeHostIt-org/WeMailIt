// The Scheduling Assistant's arithmetic (design/mockups/calendar-next.html, view 4): the
// day's window, the times free for everyone required, clashes with the meeting and the words
// a screen reader hears for each row. Pure: no clock, no zone of its own (the caller's).

import type { BusyPeriodWire, PersonBusyWire } from "../api/types.ts";
import { addDaysText, instantOf, wallText } from "./eventEdit.ts";

/** The hours the grid shows, and where suggestions are looked for (8:00 to 19:00). */
export const DAY_START_HOUR = 8;
export const DAY_END_HOUR = 19;
/** Suggestions start on the half hour. */
export const SUGGESTION_STEP = 30 * 60;
/** At most this many suggestions are offered. */
export const MAX_SUGGESTIONS = 3;
/** The meeting band moves by a quarter of an hour (arrow keys, dragging). */
export const MOVE_STEP = 15 * 60;

const pad = (n: number) => String(n).padStart(2, "0");

/** The person's part in the meeting: you organise it; others are required unless optional. */
export type SchedulingRole = "organiser" | "required" | "optional";

/** One row of the grid: what the server said, and the person's part. */
export interface SchedulingRow {
  person: PersonBusyWire;
  role: SchedulingRole;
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

/** The rows whose busy times count for a suggestion: you and the required people known. */
function counted(rows: readonly SchedulingRow[]): SchedulingRow[] {
  return rows.filter((r) => r.role !== "optional" && r.person.state === "known");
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

/** The people (not you) busy, tentative or away during the meeting, with how. */
export function clashes(
  rows: readonly SchedulingRow[],
  start: number,
  end: number,
): { address: string; kind: BusyPeriodWire["kind"] }[] {
  const out: { address: string; kind: BusyPeriodWire["kind"] }[] = [];
  for (const r of rows) {
    if (r.person.state !== "known") continue;
    const hit = r.person.busy.find((b) => b.start < end && b.end > start);
    if (hit) out.push({ address: r.person.address, kind: hit.kind });
  }
  return out;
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
  if (p.state === "outside") return "Not known: outside your mail server.";
  if (p.state === "not_known") return "Not known.";
  const window = gridWindow(day, zone);
  const shown = window
    ? p.busy.filter((b) => b.start < window.end && b.end > window.start)
    : p.busy;
  const span = `${pad(DAY_START_HOUR)}:00 to ${pad(DAY_END_HOUR)}:00`;
  if (shown.length === 0) return `Free from ${span}.`;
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
