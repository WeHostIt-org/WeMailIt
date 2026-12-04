// The fake server's subscribed calendars and calendar files (calendar-next.html, view 5):
// the address checks, the fixed sentences and a small reader of calendar files, with the
// server's wire names (a subset). The fake never fetches anything: a subscribed address
// "answers" with fictional holidays, and a host with "unreachable" in it does not answer.

import type { FeedProblem } from "./types.ts";

/** The engine's fixed sentences (`FeedProblem::reason`). */
export const FEED_REASONS: Record<FeedProblem, string> = {
  not_https: "Only https addresses on the internet can be used.",
  private_address:
    "Only https addresses on the internet can be used. This one is on a private network.",
  not_allowed:
    "This address cannot be used: only https addresses on the usual port, without a user name or password in them, can be read.",
  unreachable: "The site did not answer.",
  timed_out: "The site did not answer within 20 seconds.",
  too_large: "The calendar is larger than 5 MB.",
  not_found: "The site has no calendar at this address.",
  refused: "The site refused to give the calendar.",
  too_many_redirects: "The site sent WeMailIt on to other addresses too many times.",
  not_calendar: "The address does not give a calendar WeMailIt can read.",
  too_many_events: "The calendar has more than 2,000 events.",
  emptied: "The site answered with an empty calendar, so the events read before are kept.",
  busy: "Many calendars are being read at once; try again in a moment.",
  too_large_to_keep: "There is no room to keep all of this calendar's events.",
  address_lost:
    "WeMailIt can no longer read this calendar's address. Remove the subscription and subscribe again.",
};

/** The engine's fixed sentences for a calendar file (`FileProblem::reason`). */
export const FILE_REASONS = {
  not_calendar: "This is not a calendar file (.ics).",
  no_events: "The calendar has no events.",
  too_many_events: "The calendar has more than 2,000 events.",
} as const;

/** Is `host` (an address literal or a name) off the public internet? */
function privateHost(host: string): boolean {
  const h = host.replace(/^\[|\]$/g, "").toLowerCase();
  if (h === "localhost" || h.endsWith(".localhost") || h.endsWith(".internal")) return true;
  if (h.endsWith(".local") || h.endsWith(".lan") || h.endsWith(".home.arpa")) return true;
  const v4 = /^(\d+)\.(\d+)\.(\d+)\.(\d+)$/.exec(h);
  if (v4) {
    const [a, b] = [Number(v4[1]), Number(v4[2])];
    return (
      a === 0 ||
      a === 10 ||
      a === 127 ||
      (a === 100 && b >= 64 && b <= 127) ||
      (a === 169 && b === 254) ||
      (a === 172 && b >= 16 && b <= 31) ||
      (a === 192 && b === 168) ||
      a >= 224
    );
  }
  if (h.includes(":"))
    return (
      h === "::" ||
      h === "::1" ||
      h.startsWith("fc") ||
      h.startsWith("fd") ||
      h.startsWith("fe8") ||
      h.startsWith("fe9") ||
      h.startsWith("fea") ||
      h.startsWith("feb") ||
      h.startsWith("::ffff:")
    );
  return false;
}

/**
 * The address checked as the engine checks it before anything is asked: `webcal://` and
 * `webcals://` become `https://`; then https only, port 443, no user name or password, and a
 * public host.
 */
export function feedAddress(text: string): { url: URL } | { problem: FeedProblem } {
  const t = text.trim();
  const lower = t.toLowerCase();
  const withScheme = lower.startsWith("webcal://")
    ? `https://${t.slice("webcal://".length)}`
    : lower.startsWith("webcals://")
      ? `https://${t.slice("webcals://".length)}`
      : t;
  let url: URL;
  try {
    url = new URL(withScheme);
  } catch {
    return { problem: "not_https" };
  }
  if (url.protocol !== "https:") return { problem: "not_https" };
  if (url.username !== "" || url.password !== "" || url.port !== "")
    return { problem: "not_allowed" };
  if (privateHost(url.hostname)) return { problem: "private_address" };
  return { url };
}

/** One event of a calendar file, as far as the fake reads it. */
export interface FileEvent {
  uid: string;
  summary: string;
  location: string;
  /** Unix seconds (all-day: UTC midnight). */
  start: number;
  /** Unix seconds; null: none given. */
  end: number | null;
  allDay: boolean;
  /** All-day: `YYYY-MM-DD`. */
  startDate: string | null;
  repeats: boolean;
  people: number;
}

/** The server's limits of a calendar file. */
export const FILE_LIMITS = { bytes: 5 * 1024 * 1024, events: 2000 } as const;

/** `YYYYMMDD` or `YYYYMMDDTHHMMSS[Z]` as Unix seconds (a time without `Z`: UTC here). */
function timeOf(value: string): { at: number; date: string | null } | null {
  const m = /^(\d{4})(\d{2})(\d{2})(?:T(\d{2})(\d{2})(\d{2})Z?)?$/.exec(value.trim());
  if (!m) return null;
  const [y, mo, d] = [Number(m[1]), Number(m[2]), Number(m[3])];
  if (m[4] === undefined)
    return {
      at: Date.UTC(y, mo - 1, d) / 1000,
      date: `${String(m[1])}-${String(m[2])}-${String(m[3])}`,
    };
  return {
    at: Date.UTC(y, mo - 1, d, Number(m[4]), Number(m[5]), Number(m[6])) / 1000,
    date: null,
  };
}

/** A line's value with the iCalendar escapes undone, as one plain line. */
function plain(value: string): string {
  return value
    .replace(/\\n/gi, " ")
    .replace(/\\([,;\\])/g, "$1")
    .replace(/[\p{Cc}]/gu, " ")
    .trim();
}

/**
 * Reads a calendar file as the engine does, roughly: unfolds its lines, then one event per
 * `VEVENT` (an identity once: the first). Not a calendar, or more than 2,000 events: why.
 */
export function readFile(
  text: string,
): { events: FileEvent[] } | { problem: keyof typeof FILE_REASONS } {
  const lines = text.replace(/\r?\n[ \t]/g, "").split(/\r?\n/);
  if (!lines.some((l) => l.trim().toUpperCase() === "BEGIN:VCALENDAR"))
    return { problem: "not_calendar" };
  const events: FileEvent[] = [];
  const seen = new Set<string>();
  let current: Record<string, string> | null = null;
  let people = new Set<string>();
  let made = 0;
  for (const line of lines) {
    const upper = line.trim().toUpperCase();
    if (upper === "BEGIN:VEVENT") {
      current = {};
      people = new Set();
      continue;
    }
    if (upper === "END:VEVENT" && current) {
      const start = timeOf(current.DTSTART ?? "");
      const uid = (current.UID ?? "").trim() || `wemailit-import-${String(made++)}`;
      if (start && !seen.has(uid)) {
        seen.add(uid);
        events.push({
          uid,
          summary: plain(current.SUMMARY ?? ""),
          location: plain(current.LOCATION ?? ""),
          start: start.at,
          end: timeOf(current.DTEND ?? "")?.at ?? null,
          allDay: start.date !== null,
          startDate: start.date,
          repeats: current.RRULE !== undefined || current.RDATE !== undefined,
          people: people.size,
        });
      }
      current = null;
      continue;
    }
    if (!current) continue;
    const colon = line.indexOf(":");
    if (colon < 0) continue;
    const name = (line.slice(0, colon).split(";")[0] ?? "").toUpperCase();
    const value = line.slice(colon + 1);
    if (name === "ORGANIZER" || name === "ATTENDEE") people.add(value.trim().toLowerCase());
    else current[name] ??= value;
  }
  if (events.length > FILE_LIMITS.events) return { problem: "too_many_events" };
  // An empty calendar is a calendar; there is just nothing to import.
  if (events.length === 0) return { problem: "no_events" };
  return { events };
}

/** The last part of a file name as the engine shows it ("calendar.ics" when none). */
export function shownFileName(name: string): string {
  const last = (name.split(/[/\\]/).pop() ?? "").replace(/[\p{Cc}]/gu, " ").trim();
  return last === "" ? "calendar.ics" : Array.from(last).slice(0, 120).join("");
}
