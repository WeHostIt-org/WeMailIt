// Small helpers shared by the event editor, the reminder notices and Settings → Calendar
// (kept out of the component files so those export components only).

import { ApiError, type ReminderWire } from "../api/types.ts";
import { clean, dayKey, timeText } from "./calendarModel.ts";
import { dateWords } from "./eventEdit.ts";
import { shownDate } from "./shownZone.ts";

/** The time zones Intl knows (a short list when it cannot say). */
export function zoneNames(): string[] {
  try {
    const all = (Intl as { supportedValuesOf?: (k: string) => string[] }).supportedValuesOf?.(
      "timeZone",
    );
    if (all && all.length > 0) return all.includes("UTC") ? all : ["UTC", ...all];
  } catch {
    // Older engines: the short list below.
  }
  return [
    "UTC",
    "Europe/London",
    "Europe/Berlin",
    "Europe/Paris",
    "America/New_York",
    "America/Chicago",
    "America/Los_Angeles",
    "Asia/Tokyo",
    "Australia/Sydney",
  ];
}

/** The text of an error for the person (the server's text is shown as text). */
export function writeErrorText(e: unknown): string {
  if (e instanceof ApiError && e.status === 0)
    return "WeMailIt cannot reach the server, so nothing was changed. Try again when the connection is back.";
  return e instanceof Error ? e.message : String(e);
}

export const SNOOZE_CHOICES: readonly { value: string; label: string }[] = [
  { value: "5", label: "5 Minutes" },
  { value: "10", label: "10 Minutes" },
  { value: "15", label: "15 Minutes" },
  { value: "60", label: "1 Hour" },
  { value: "start", label: "Until It Starts" },
];

/**
 * "In 15 Minutes", "Now", "Started 5 Minutes Ago", "Today, All Day"; clock times in
 * `zone` (Settings → Calendar → Time Zone; null: this device's).
 */
export function dueText(
  r: ReminderWire,
  now: number,
  hour12: boolean,
  zone: string | null = null,
): string {
  const dateKeyOf = (at: number) => dayKey(shownDate(at, zone));
  if (r.allDay) {
    const day = r.startDate ?? "";
    return day === dateKeyOf(now) ? "Today, All Day" : `${dateWords(day)}, All Day`;
  }
  const mins = Math.round((r.start - now) / 60);
  const minutes = (m: number) => `${String(m)} ${m === 1 ? "Minute" : "Minutes"}`;
  const words = (m: number) => {
    if (m < 60) return minutes(m);
    const h = Math.floor(m / 60);
    const hours = `${String(h)} ${h === 1 ? "Hour" : "Hours"}`;
    return m % 60 === 0 ? hours : `${hours} ${minutes(m % 60)}`;
  };
  const at = timeText(shownDate(r.start, zone), hour12);
  if (mins > 0 && mins < 24 * 60) return `In ${words(mins)} (${at})`;
  if (mins === 0) return `Now (${at})`;
  if (mins < 0 && r.end > now) return `Started ${words(-mins)} Ago (${at})`;
  return `${dateWords(dateKeyOf(r.start))}, ${at}`;
}

/** The longest title a system notification or the tab title shows of an event. */
export const NOTICE_TITLE_MAX = 60;
/** The longest place a system notification shows. */
export const NOTICE_PLACE_MAX = 80;

/**
 * Text from the mail server (an event's title or place, which an outside organizer can
 * choose) for places outside the page: a system notification, the tab title. One line of
 * plain text (hidden characters dropped, any run of white space one space), at most `max`
 * characters, cut with "…".
 */
export function noticeText(text: string | null | undefined, max: number): string {
  const line = clean(text).replace(/\s+/gu, " ");
  const chars = Array.from(line);
  return chars.length <= max
    ? line
    : `${chars
        .slice(0, Math.max(1, max - 1))
        .join("")
        .trimEnd()}…`;
}

/** Whether the browser already allows WeMailIt's notifications (never asks). */
export function notificationsAllowed(): boolean {
  return typeof Notification !== "undefined" && Notification.permission === "granted";
}
