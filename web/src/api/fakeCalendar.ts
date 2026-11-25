// The fake server's calendars (round one): calendars found on the first calendar sync,
// show/hide, the occurrences of a range and one event's details, with the server's wire
// shapes, checks and codes (a subset). Every person's calendars are their own, as on the
// server; another person's id is a 404.
//
// The events are fictional (example.test), modelled on design/mockups/calendar.html, and
// placed around the week of the fake server's clock. The fake keeps every time in the
// zone of the machine it runs on (the zone the window asks with).

import type {
  CalendarSyncWire,
  CalendarWire,
  ContactsOutcome,
  EventPersonWire,
  EventRuleWire,
  EventStatus,
  EventWire,
  OccurrenceWire,
} from "./types.ts";

type Answer = { status: number; body?: unknown; headers?: Record<string, string> };

const ok = (body: unknown): Answer => ({ status: 200, body });
const err = (
  status: number,
  code: string,
  message: string,
  extra: { fields?: unknown[]; retryAfterSeconds?: number } = {},
): Answer => ({
  status,
  body: { code, message, ...extra },
  ...(extra.retryAfterSeconds === undefined
    ? {}
    : { headers: { "Retry-After": String(extra.retryAfterSeconds) } }),
});
const fields = (field: string, code: string, message: string): Answer =>
  err(422, "validation_failed", "Some values need attention.", {
    fields: [{ field, code, message }],
  });

/** The server's limits (`calendar::MAX_*`). */
export const CALENDAR_LIMITS = {
  /** Most days between `from` and `to`. */
  rangeDays: 62,
  /** Most characters of a time zone name. */
  zoneChars: 64,
} as const;

/** A fake event: a series (`rule`) or a single event; times are local (the machine's zone). */
interface FakeEvent {
  id: string;
  calendarId: string;
  summary: string;
  location: string;
  description: string;
  status: EventStatus;
  free: boolean;
  /** Days after the Monday of the clock's week, and minutes after midnight (local). */
  day: number;
  startMin: number;
  endMin: number;
  /** All-day: how many days. */
  allDayDays?: number;
  timeZone?: string;
  /** A series: on these weekdays (0 = Monday), from `day` on. */
  weekdays?: number[];
  rule?: EventRuleWire;
  /** Series days (after the Monday) left out, and changed (by a separate event). */
  exceptions?: number[];
  changedDays?: number[];
  /** A changed occurrence of `seriesOf`, on its own day. */
  seriesOf?: string;
  originalStartMin?: number;
  organizer?: EventPersonWire;
  attendees?: EventPersonWire[];
}

interface CalendarOf {
  found: boolean;
  calendars: CalendarWire[];
  events: FakeEvent[];
  sync: CalendarSyncWire;
  pollsLeft: number;
  /** Unix seconds of local midnight of the Monday the events are placed around. */
  monday: number;
}

const idleSync = (): CalendarSyncWire => ({
  state: "idle",
  running: false,
  background: false,
  lastSyncedAt: null,
  events: 0,
  startedAt: null,
  finding: false,
  calendarsDone: 0,
  calendarsTotal: 0,
  finishedAt: null,
  outcome: null,
  complete: false,
  tried: [],
  reason: null,
  limit: null,
  errorCode: null,
  errorMessage: null,
  failedCalendars: [],
});

const person = (
  address: string,
  name: string | null,
  status: EventPersonWire["status"] | undefined,
  you = false,
): EventPersonWire => ({ name, address, you, status: status ?? null, role: "required" });

const WEEKDAYS = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];

/** The fictional calendars every mailbox finds on its first calendar sync. */
export function fakeCalendars(accountId: string): CalendarWire[] {
  const cal = (
    id: string,
    name: string,
    colorIndex: number,
    readOnly: boolean,
    shown: boolean,
  ): CalendarWire => ({
    id,
    accountId,
    name,
    colorIndex,
    serverColor: null,
    readOnly,
    shown,
    events: 0,
    lastSyncedAt: null,
  });
  return [
    cal("k1", "Personal Calendar", 1, false, true),
    cal("k2", "Team Projects", 2, false, true),
    cal("k3", "Company Holidays", 4, true, true),
    cal("k4", "Sam Lee", 5, true, false),
    cal("k5", "Family", 6, false, true),
  ];
}

/** The fictional events (see the mockup's data). */
export function fakeEvents(you: string): FakeEvent[] {
  const h = (hh: number, mm = 0) => hh * 60 + mm;
  const base = { location: "", description: "", status: "confirmed" as const, free: false };
  return [
    {
      ...base,
      id: "e1",
      calendarId: "k2",
      summary: "Daily Stand-Up",
      location: "Video Call",
      day: -14,
      startMin: h(9),
      endMin: h(9, 15),
      weekdays: [0, 1, 2, 3, 4],
      rule: {
        frequency: "weekly",
        interval: 1,
        byDay: ["MO", "TU", "WE", "TH", "FR"],
        byMonthDay: [],
        byMonth: [],
        bySetPos: [],
      },
      exceptions: [4],
      changedDays: [3],
      organizer: person(you, null, null, true),
      attendees: [
        person("lee.chen@example.test", "Lee Chen", "accepted"),
        person("priya.shah@example.test", "Priya Shah", "accepted"),
      ],
    },
    {
      ...base,
      id: "e2",
      calendarId: "k2",
      summary: "Daily Stand-Up",
      location: "Video Call",
      day: 3,
      startMin: h(9, 30),
      endMin: h(9, 45),
      seriesOf: "e1",
      originalStartMin: h(9),
    },
    {
      ...base,
      id: "e3",
      calendarId: "k2",
      summary: "Example Summit",
      location: "Conference Centre, Example City",
      day: 0,
      startMin: 0,
      endMin: 0,
      allDayDays: 2,
    },
    {
      ...base,
      id: "e4",
      calendarId: "k3",
      summary: "Office Closed",
      day: 4,
      startMin: 0,
      endMin: 0,
      allDayDays: 1,
    },
    {
      ...base,
      id: "e5",
      calendarId: "k1",
      summary: "Budget Review",
      location: "Room 2",
      description:
        "Numbers for next year. <b>Please bring the third-quarter sheet.</b>\nAgenda: https://example.test/budget-agenda.\nNot a link: javascript:alert(1)",
      day: 2,
      startMin: h(10),
      endMin: h(11),
      organizer: person(you, null, null, true),
      attendees: [
        person("lee.chen@example.test", "Lee Chen", "accepted"),
        person("priya.shah@example.test", "Priya Shah", "tentative"),
        person("finance@example.test", null, "needs_action"),
      ],
    },
    {
      ...base,
      id: "e6",
      calendarId: "k1",
      summary: "Call With Supplier",
      location: "Phone",
      status: "tentative",
      day: 2,
      startMin: h(10, 30),
      endMin: h(11, 30),
      organizer: person("jo.miller@example.test", "Jo Miller", null),
      attendees: [person(you, null, "tentative", true)],
    },
    {
      ...base,
      id: "e7",
      calendarId: "k1",
      summary: "Dentist",
      location: "12 Example Street",
      day: 2,
      startMin: h(10, 15),
      endMin: h(10, 45),
    },
    {
      ...base,
      id: "e8",
      calendarId: "k5",
      summary: "Lunch With Alex",
      day: 2,
      startMin: h(12, 30),
      endMin: h(13, 30),
    },
    {
      ...base,
      id: "e9",
      calendarId: "k2",
      summary: "Release Planning Workshop",
      location: "Room 4",
      day: 1,
      startMin: h(13),
      endMin: h(15, 30),
    },
    {
      ...base,
      id: "e10",
      calendarId: "k2",
      summary: "Design Review",
      location: "Room 4",
      status: "cancelled",
      day: 3,
      startMin: h(14),
      endMin: h(15),
      organizer: person("lee.chen@example.test", "Lee Chen", null),
    },
    {
      ...base,
      id: "e11",
      calendarId: "k5",
      summary: "Swimming",
      location: "Example Pool",
      day: -24,
      startMin: h(17, 30),
      endMin: h(18, 30),
      weekdays: [4],
      rule: {
        frequency: "weekly",
        interval: 1,
        byDay: ["FR"],
        byMonthDay: [],
        byMonth: [],
        bySetPos: [],
      },
    },
    {
      ...base,
      id: "e12",
      calendarId: "k4",
      summary: "Customer Visit",
      location: "Example City",
      day: 3,
      startMin: h(9),
      endMin: h(12),
    },
    {
      ...base,
      id: "e13",
      calendarId: "k2",
      summary: "Call With The Tokyo Office",
      location: "https://meet.example.test/tokyo",
      day: 1,
      startMin: h(8),
      endMin: h(8, 30),
      timeZone: "Asia/Tokyo",
    },
    {
      ...base,
      id: "e14",
      calendarId: "k5",
      summary: "Farmers Market",
      free: true,
      day: 5,
      startMin: h(10),
      endMin: h(12),
    },
  ];
}

/** Local midnight (Unix seconds) of the Monday of the week holding `at` (Unix seconds). */
export function mondayOf(at: number): number {
  const d = new Date(at * 1000);
  const back = (d.getDay() + 6) % 7;
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() - back).getTime() / 1000;
}

/** Local midnight `n` days after the local midnight `day` (Unix seconds). */
function addDays(day: number, n: number): number {
  const d = new Date(day * 1000);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + n).getTime() / 1000;
}

/** The wall-clock minute `min` of the local day `day` (Unix seconds). */
function atMinute(day: number, min: number): number {
  const d = new Date(day * 1000);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate(), 0, min).getTime() / 1000;
}

function dateKey(day: number): string {
  const d = new Date(day * 1000);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${String(d.getFullYear())}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}

/** The fake calendars of every person, by email (the owner). */
export class FakeCalendar {
  /** Tests: what the next calendar syncs end with (then `synced` again). */
  readonly nextOutcomes: ContactsOutcome[] = [];
  /** Tests: the calendars (ids) the next sync that ends with a problem fails for alone. */
  readonly nextFailedCalendars: string[] = [];
  /** Tests: GET polls a sync stays running for before it finishes (0: at once). */
  runningPolls = 0;
  /** Tests: a running sync stays running, however often it is asked about, while true. */
  holdRunning = false;
  /** Tests: every calendar request answers `403 forbidden`. */
  forbidden = false;
  /** Tests: syncs found nothing at all (no calendars). */
  empty = false;
  /** Tests: requests that were throttled (`429 rate_limited`) next, one per request. */
  throttleNext = 0;
  /** Tests: event range requests fail with this status (500: an internal error). */
  failEvents: number | null = null;
  /** Tests: range answers say that some occurrences were left out. */
  truncate = false;
  private readonly people = new Map<string, CalendarOf>();
  private readonly clock: () => number;

  constructor(clock: () => number) {
    this.clock = clock;
  }

  private of(owner: string): CalendarOf {
    let found = this.people.get(owner);
    if (!found) {
      found = {
        found: false,
        calendars: [],
        events: [],
        sync: idleSync(),
        pollsLeft: 0,
        monday: mondayOf(this.clock()),
      };
      this.people.set(owner, found);
    }
    return found;
  }

  /** Tests: the person's calendars as last synced at `at` (Unix seconds), without a sync. */
  syncedAt(owner: string, accountId: string, at: number): void {
    const of = this.of(owner);
    of.found = true;
    if (of.calendars.length === 0) this.seed(of, owner, accountId);
    for (const c of of.calendars) c.lastSyncedAt = c.shown ? at : null;
    of.sync = {
      ...idleSync(),
      state: "finished",
      startedAt: at,
      finishedAt: at,
      outcome: "synced",
      complete: true,
    };
    this.recount(of);
  }

  /**
   * Tests: an event changed on the server (it keeps its id, as on the server), or removed
   * (`null`); seen by the window with the next sync.
   */
  changeEvent(
    owner: string,
    id: string,
    change: Partial<Pick<FakeEvent, "summary" | "location" | "startMin" | "endMin">> | null,
  ): void {
    const of = this.of(owner);
    if (change === null) of.events = of.events.filter((e) => e.id !== id);
    else of.events = of.events.map((e) => (e.id === id ? { ...e, ...change } : e));
    this.recount(of);
  }

  /** Tests: background sync starts a calendar sync of the person's account. */
  startBackgroundSync(owner: string): void {
    const of = this.of(owner);
    if (of.sync.state === "running") return;
    of.sync = { ...idleSync(), state: "running", running: true, background: true };
    of.sync.startedAt = this.clock();
    of.sync.finding = of.calendars.length === 0;
    of.pollsLeft = this.runningPolls;
    this.recount(of);
  }

  private seed(of: CalendarOf, owner: string, accountId: string): void {
    of.calendars = fakeCalendars(accountId);
    of.events = fakeEvents(owner);
  }

  private view(of: CalendarOf): CalendarSyncWire {
    const times = of.calendars.map((c) => c.lastSyncedAt ?? 0).filter((t) => t > 0);
    return {
      ...of.sync,
      running: of.sync.state === "running",
      background: of.sync.state === "running" && of.sync.background,
      lastSyncedAt: times.length > 0 ? Math.max(...times) : null,
      tried: [...of.sync.tried],
      failedCalendars: [...of.sync.failedCalendars],
    };
  }

  /** Hidden calendars' events are not downloaded (as on the server): they count 0. */
  private recount(of: CalendarOf): void {
    for (const c of of.calendars)
      c.events = c.shown ? of.events.filter((e) => e.calendarId === c.id).length : 0;
    of.sync.events = of.calendars.reduce((n, c) => n + c.events, 0);
  }

  /** Starts a calendar sync of the person's account (POST sync, or a calendar ticked). */
  private startSync(of: CalendarOf, owner: string, accountId: string, finding: boolean): void {
    if (of.sync.state === "running") return;
    of.sync = {
      ...idleSync(),
      state: "running",
      running: true,
      startedAt: this.clock(),
      finding,
      calendarsTotal: finding ? 0 : of.calendars.length,
    };
    of.pollsLeft = this.runningPolls;
    this.recount(of);
    if (this.runningPolls === 0 && !this.holdRunning) this.finish(of, owner, accountId);
  }

  private finish(of: CalendarOf, owner: string, accountId: string): void {
    const outcome = this.nextOutcomes.shift() ?? "synced";
    const now = this.clock();
    const done: CalendarSyncWire = {
      ...idleSync(),
      state: "finished",
      startedAt: of.sync.startedAt ?? now,
      finishedAt: now,
      outcome,
    };
    // Some calendars failed, the others synced (as on the server: the outcome is the
    // worst of their problems).
    const failed = this.nextFailedCalendars.splice(0);
    if (failed.length > 0 && outcome !== "synced" && outcome !== "none_found") {
      for (const c of of.calendars) if (c.shown && !failed.includes(c.id)) c.lastSyncedAt = now;
      done.failedCalendars = failed;
    }
    if (outcome === "synced") {
      if (!this.empty && of.calendars.length === 0) this.seed(of, owner, accountId);
      // Hidden calendars are not downloaded: never synced.
      for (const c of of.calendars) c.lastSyncedAt = c.shown ? now : null;
      done.complete = true;
    } else if (outcome === "none_found") {
      done.tried = [
        { url: "https://mail.example.test/.well-known/caldav", reason: "not_found" },
        { url: "https://mail.example.test/SOGo/dav/", reason: "not_dav" },
      ];
    } else if (outcome === "unavailable") {
      done.reason = "unreachable";
    } else if (outcome === "too_large_to_keep") {
      done.limit = "account";
    } else if (outcome === "failed") {
      done.errorCode = "dav_failed";
      done.errorMessage = "The calendars could not be synced.";
    }
    of.sync = done;
    this.recount(of);
  }

  /**
   * Local start and end (Unix seconds) of `e` on day `day` (local midnight), by the wall
   * clock (a day the clocks change has 23 or 25 hours).
   */
  private timesOn(e: FakeEvent, day: number): { start: number; end: number } {
    if (e.allDayDays !== undefined) return { start: day, end: addDays(day, e.allDayDays) };
    return { start: atMinute(day, e.startMin), end: atMinute(day, e.endMin) };
  }

  private occurrence(of: CalendarOf, e: FakeEvent, day: number): OccurrenceWire {
    const cal = of.calendars.find((c) => c.id === e.calendarId);
    const { start, end } = this.timesOn(e, day);
    const allDay = e.allDayDays !== undefined;
    const series = e.seriesOf ? of.events.find((s) => s.id === e.seriesOf) : undefined;
    return {
      key: `${e.id}@${dateKey(day)}`,
      eventId: e.id,
      calendarId: e.calendarId,
      accountId: cal?.accountId ?? "",
      summary: e.summary,
      location: e.location,
      start,
      end,
      allDay,
      startDate: allDay ? dateKey(day) : null,
      endDate: allDay ? dateKey(addDays(day, e.allDayDays ?? 1)) : null,
      timeZone: e.timeZone ?? null,
      status: e.status,
      free: e.free,
      repeats: e.rule !== undefined || series !== undefined,
      changed: series !== undefined,
      ruleUnsupported: false,
      readOnly: cal?.readOnly ?? false,
    };
  }

  /** The occurrences of the shown calendars between `from` and `to`. */
  private range(of: CalendarOf, from: number, to: number): OccurrenceWire[] {
    const shown = new Set(of.calendars.filter((c) => c.shown).map((c) => c.id));
    const out: OccurrenceWire[] = [];
    // Every local day that touches the range (a few before, for events that span days).
    const first = addDays(mondayOf(from), -7);
    for (let day = first; day < to; day = addDays(day, 1)) {
      const n = Math.round((day - of.monday) / 86_400);
      for (const e of of.events) {
        if (!shown.has(e.calendarId)) continue;
        let on: boolean;
        if (e.weekdays) {
          const dow = (new Date(day * 1000).getDay() + 6) % 7;
          on =
            n >= e.day &&
            e.weekdays.includes(dow) &&
            !(e.exceptions ?? []).includes(n) &&
            !(e.changedDays ?? []).includes(n);
        } else on = n === e.day;
        if (!on) continue;
        const { start, end } = this.timesOn(e, day);
        if (end > from && start < to) out.push(this.occurrence(of, e, day));
      }
    }
    return out.sort((a, b) => a.start - b.start || a.key.localeCompare(b.key));
  }

  private details(of: CalendarOf, e: FakeEvent): EventWire {
    const cal = of.calendars.find((c) => c.id === e.calendarId);
    const day = addDays(of.monday, e.day);
    const { start, end } = this.timesOn(e, day);
    const allDay = e.allDayDays !== undefined;
    return {
      id: e.id,
      calendarId: e.calendarId,
      accountId: cal?.accountId ?? "",
      calendarName: cal?.name ?? "",
      readOnly: cal?.readOnly ?? false,
      summary: e.summary,
      location: e.location,
      description: e.description,
      status: e.status,
      free: e.free,
      start,
      end,
      allDay,
      startDate: allDay ? dateKey(day) : null,
      endDate: allDay ? dateKey(addDays(day, e.allDayDays ?? 1)) : null,
      timeZone: e.timeZone ?? null,
      // The fake has no floating events: no wall-clock texts.
      startLocal: null,
      organizer: e.organizer ?? null,
      attendees: e.attendees ?? [],
      attendeesMore: 0,
      rule: e.rule ?? null,
      ruleUnsupported: false,
      exceptions: e.exceptions?.length ?? 0,
      changed: e.seriesOf !== undefined,
      originalStart: e.originalStartMin === undefined ? null : atMinute(day, e.originalStartMin),
      originalStartLocal: null,
    };
  }

  private events(of: CalendarOf, query: string): Answer {
    if (this.failEvents !== null)
      return err(this.failEvents, "internal", "Something went wrong on the server.");
    const params = new URLSearchParams(query);
    const from = Number(params.get("from"));
    const to = Number(params.get("to"));
    const zone = params.get("timeZone") ?? "";
    if (!Number.isInteger(from) || !Number.isInteger(to) || from >= to)
      return fields("to", "invalid", "Use a range whose end is after its start.");
    if (to - from > CALENDAR_LIMITS.rangeDays * 86_400)
      return fields("to", "too_long", "Ask for at most 62 days at once.");
    if (zone === "" || zone.length > CALENDAR_LIMITS.zoneChars || !/^[A-Za-z0-9_+\-/]+$/.test(zone))
      return fields("timeZone", "invalid", "Use a time zone name such as Europe/Berlin.");
    return ok({
      from,
      to,
      timeZone: zone,
      occurrences: this.range(of, from, to),
      truncated: this.truncate,
    });
  }

  /**
   * The calendar routes below `/mail` for `owner` (`parts`: the path after `/mail/`,
   * `query`: after `?`), or null when the path is not a calendar route.
   */
  route(
    method: string,
    parts: string[],
    query: string,
    body: unknown,
    owner: string,
    accountId: string | null,
  ): Answer | null {
    const isCalendar =
      parts[0] === "calendars" ||
      (parts[0] === "accounts" && parts[2] === "calendars" && parts[3] === "sync");
    if (!isCalendar) return null;
    if (this.forbidden)
      return err(403, "forbidden", "Single sign-on sessions cannot open mail yet.");
    if (this.throttleNext > 0) {
      this.throttleNext -= 1;
      return err(429, "rate_limited", "Too many requests.", { retryAfterSeconds: 60 });
    }
    const of = this.of(owner);
    const notFound = err(404, "not_found", "Not found.");
    const path = `${method} ${parts.join("/")}`;
    if (path === "GET calendars") {
      if (accountId === null) return ok({ found: of.found, accounts: [] });
      return ok({
        found: of.found,
        accounts: [
          { accountId, calendars: of.calendars.map((c) => ({ ...c })), sync: this.view(of) },
        ],
      });
    }
    if (parts[0] === "accounts" && parts.length === 4) {
      if (accountId === null || parts[1] !== accountId) return notFound;
      if (method === "POST") {
        of.found = true;
        this.startSync(of, owner, accountId, true);
        return ok(this.view(of));
      }
      if (method === "GET") {
        if (of.sync.state === "running") {
          if (of.pollsLeft <= 0 && !this.holdRunning) this.finish(of, owner, accountId);
          else {
            of.pollsLeft = Math.max(0, of.pollsLeft - 1);
            if (!this.holdRunning) {
              // The first sync: the calendars are found, their events come one by one.
              if (!this.empty && of.calendars.length === 0) this.seed(of, owner, accountId);
              of.sync.finding = false;
              of.sync.calendarsTotal = of.calendars.length;
              of.sync.calendarsDone = Math.min(2, of.calendars.length);
              this.recount(of);
            }
          }
        }
        return ok(this.view(of));
      }
      return null;
    }
    if (method === "POST" && parts.length === 3 && parts[2] === "shown") {
      // The id is checked before the body is looked at.
      const cal = of.calendars.find((c) => c.id === parts[1]);
      if (!cal) return notFound;
      if (
        typeof body !== "object" ||
        body === null ||
        typeof (body as { shown?: unknown }).shown !== "boolean"
      )
        return err(400, "invalid_body", "The request body could not be read.");
      const was = cal.shown;
      cal.shown = (body as { shown: boolean }).shown;
      // Hiding drops the calendar's stored events; it was then never synced.
      if (!cal.shown || !was) cal.lastSyncedAt = null;
      this.recount(of);
      // A hidden calendar's events are not downloaded: ticking one starts a sync of its
      // account (as on the server); unticking drops them.
      if (cal.shown && !was && accountId !== null) this.startSync(of, owner, accountId, false);
      return ok({ ...cal });
    }
    if (method === "GET" && parts.length === 2 && parts[1] === "events")
      return this.events(of, query);
    if (method === "GET" && parts.length === 3 && parts[1] === "events") {
      const e = of.events.find((x) => x.id === parts[2]);
      // An event of a hidden calendar is not kept: 404, as for one that is gone.
      if (!e || of.calendars.find((c) => c.id === e.calendarId)?.shown !== true) return notFound;
      return ok(this.details(of, e));
    }
    return null;
  }
}

/** The rule text helper's weekday names (tests). */
export const FAKE_WEEKDAYS = WEEKDAYS;
