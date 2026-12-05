// The words and limits of subscribed calendars and calendar files (calendar-next.html,
// view 5), kept apart from the dialogs in CalendarFeeds.tsx.

import type { CalendarWire, FeedProblem, SubscriptionRefresh } from "../api/types.ts";
import { clean } from "./calendarModel.ts";

/** The limits of a calendar file (the server's and the app's). */
export const IMPORT_LIMITS = { bytes: 5 * 1024 * 1024, events: 2000 } as const;

/** Events added per request (the server takes at most 50). */
export const IMPORT_BATCH = 50;

/**
 * Refusals the address itself causes (the engine's `FeedProblem::of_address`): trying the same
 * address again cannot help, so Subscribe stays off until it is changed. Any other refusal
 * (busy, no answer, too slow …) may pass when tried again.
 */
export const ADDRESS_PROBLEMS: readonly FeedProblem[] = [
  "not_https",
  "private_address",
  "not_allowed",
  "not_found",
];

export const REFRESH_WORDS: Record<SubscriptionRefresh, string> = {
  daily: "Every Day",
  six_hours: "Every 6 Hours",
  weekly: "Every Week",
};

export const count = (n: number, one: string, many: string): string =>
  `${String(n)} ${n === 1 ? one : many}`;

/** "29 Nov" (and the year when not this one). */
export function shortDate(at: number, now: Date): string {
  const d = new Date(at * 1000);
  return d.toLocaleDateString(undefined, {
    day: "numeric",
    month: "short",
    ...(d.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }),
  });
}

/** A fixed sentence as part of another: no capital first letter, no full stop. */
export function lowerFirst(sentence: string): string {
  const s = clean(sentence).replace(/\.$/, "");
  return s.charAt(0).toLowerCase() + s.slice(1);
}

/**
 * The toast of a subscribed calendar that could not be refreshed: "'UK Holidays' could not be
 * refreshed since yesterday (the site did not answer). The events from 29 Nov are still shown."
 */
export function failingText(cal: CalendarWire, now: Date): string | null {
  const sub = cal.subscription;
  if (!sub || sub.failingSince == null) return null;
  const name = clean(cal.name) || "Calendar";
  const since = new Date(sub.failingSince * 1000);
  const days = Math.round(
    (new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime() -
      new Date(since.getFullYear(), since.getMonth(), since.getDate()).getTime()) /
      86_400_000,
  );
  const when =
    days <= 0
      ? "today"
      : days === 1
        ? "since yesterday"
        : `since ${shortDate(sub.failingSince, now)}`;
  const why = sub.problemMessage ? ` (${lowerFirst(sub.problemMessage)})` : "";
  const kept =
    sub.fetchedAt != null
      ? ` The events from ${shortDate(sub.fetchedAt, now)} are still shown.`
      : " None of its events could be read yet.";
  return `“${name}” could not be refreshed ${when}${why}.${kept}`;
}

/** A calendar file chosen or dropped, read as text. */
export interface CalendarFile {
  name: string;
  text: string;
}

/**
 * Reads a chosen or dropped file when it may be a calendar file: else why not, in words
 * (larger than 5 MB, or not an .ics file).
 */
export async function readCalendarFile(file: File): Promise<CalendarFile | { problem: string }> {
  const name = file.name || "calendar.ics";
  const looks =
    /\.(ics|ical|ifb|icalendar)$/i.test(name) ||
    file.type.toLowerCase().startsWith("text/calendar");
  if (!looks) return { problem: `“${name}” is not a calendar file (.ics).` };
  if (file.size > IMPORT_LIMITS.bytes)
    return { problem: `“${name}” is larger than 5 MB, so it cannot be imported.` };
  try {
    return { name, text: await file.text() };
  } catch {
    return { problem: `“${name}” could not be read.` };
  }
}

// Export As Calendar File (calendar-export-save-all.html, view 2).

/** `YYYY-MM-DD` of a local date. */
function dayOf(d: Date): string {
  const p = (n: number) => String(n).padStart(2, "0");
  return `${String(d.getFullYear())}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}

/** "today at 09:12", "on 29 Nov at 09:12", or null when never synced. */
export function syncedWords(
  at: number | null | undefined,
  clock: (d: Date) => string,
  now: Date,
): string | null {
  if (at == null || at <= 0) return null;
  const d = new Date(at * 1000);
  return dayOf(d) === dayOf(now)
    ? `today at ${clock(d)}`
    : `on ${shortDate(at, now)} at ${clock(d)}`;
}

/** "2 events could not be read and were left out." */
export function leftOutText(skipped: number): string {
  return `${count(skipped, "event", "events")} could not be read and ${skipped === 1 ? "was" : "were"} left out.`;
}

/**
 * The toast once a file was downloaded or saved: "Work.ics downloaded: 412 events.", or
 * "Work.ics saved in Downloads: 412 events." when the folder is known.
 */
export function exportedText(
  fileName: string,
  verb: "downloaded" | "saved",
  n: number,
  skipped: number,
  folder: string | null = null,
): string {
  const left = skipped > 0 ? ` ${leftOutText(skipped)}` : "";
  const where = folder ? ` in ${clean(folder)}` : "";
  return `${fileName} ${verb}${where}: ${count(n, "event", "events")}.${left}`;
}

/** The file name shown before exporting (as the server names it: the name, then the dates). */
export function plannedExportName(
  name: string,
  dates: { from: string; to: string } | null,
): string {
  const stem =
    name
      .replace(/[\\/:*?"<>|\p{Cc}]/gu, "_")
      .replace(/\s+/g, " ")
      .trim() || "calendar";
  return `${stem}${dates ? ` ${dates.from} to ${dates.to}` : ""}.ics`;
}
