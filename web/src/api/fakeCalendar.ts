// The fake server's calendars (round one): calendars found on the first calendar sync,
// show/hide, the occurrences of a range and one event's details, with the server's wire
// shapes, checks and codes (a subset). Every person's calendars are their own, as on the
// server; another person's id is a 404.
//
// The events are fictional (example.test), modelled on design/mockups/calendar.html, and
// placed around the week of the fake server's clock. The fake keeps every time in the
// zone of the machine it runs on (the zone the window asks with).

import type {
  CalendarSettingsWire,
  CalendarSyncWire,
  CalendarWire,
  ContactsOutcome,
  EventEditorWire,
  EventFieldsWire,
  EventLockedField,
  EventNotEditable,
  EventPersonWire,
  EventRepeatWire,
  EventRuleWire,
  EventStatus,
  EventWire,
  OccurrenceWire,
  ReminderWire,
} from "./types.ts";
import { editProblems, instantOf, knownZone, sameFields, wallText } from "../calendar/eventEdit.ts";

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
  /** The day (after the Monday) of the series it was on before it was changed. */
  originalDay?: number;
  organizer?: EventPersonWire;
  attendees?: EventPersonWire[];
  /** Round two: the version (the server's ETag), counted up by every change. */
  rev?: number;
  /** Minutes before the start, or null/undefined: no reminder. */
  reminder?: number | null;
}

interface CalendarOf {
  found: boolean;
  calendars: CalendarWire[];
  events: FakeEvent[];
  sync: CalendarSyncWire;
  pollsLeft: number;
  /** Unix seconds of local midnight of the Monday the events are placed around. */
  monday: number;
  /** Round two: Recently Deleted (newest last). */
  deleted: { id: string; event: FakeEvent; deletedAt: number }[];
  settings: CalendarSettingsWire;
  /** Reminder states by `${eventId}@${occurrence}`. */
  reminderStates: Map<string, { dismissed: boolean; until: number | null }>;
}

/** The server's defaults of Settings → Calendar. */
export const DEFAULT_CALENDAR_SETTINGS: CalendarSettingsWire = {
  timedReminder: 15,
  allDayReminder: "none",
  systemNotifications: false,
  sound: false,
  weekStart: "auto",
  openIn: "last",
  workDays: ["MO", "TU", "WE", "TH", "FR"],
  workStart: "08:00",
  workEnd: "18:00",
  timeZone: null,
};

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

/** The zone of the machine the fake runs on (its events' local times). */
function localZone(): string {
  return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
}

/** The engine's reasons (`NotEditable::reason`), without the final full stop. */
const NOT_EDITABLE: Record<EventNotEditable, string> = {
  read_only_calendar:
    "This calendar is read-only for this account: changes come from its owner. Nothing was changed",
  meeting:
    "This is a meeting with other people. Changing or deleting it means telling them, which WeMailIt does not do yet; change it in SOGo for now. Nothing was changed",
  cancelled: "A cancelled event cannot be changed. Nothing was changed",
  rule_unsupported:
    "WeMailIt cannot work out how this event repeats, so it does not change it. Nothing was changed",
  unreadable:
    "WeMailIt cannot read this event safely, so it does not change it. Nothing was changed",
  no_version:
    "The version of this event on the server is not known yet. Sync the calendars and try again. Nothing was changed",
  too_large: "This event is larger than WeMailIt changes safely. Nothing was changed",
  not_kept: "This event shows here after the next sync; change it then. Nothing was changed",
  not_an_occurrence: "This day is no longer part of the series. Nothing was changed",
};

/** Control characters the server refuses (line breaks only in notes; never tabs). */
function hasControls(text: string, multiline: boolean): boolean {
  for (const ch of text) {
    const c = ch.codePointAt(0) ?? 0;
    if (multiline && c === 10) continue;
    if (c < 32 || c === 127 || (c >= 0x80 && c < 0xa0) || HIDDEN.has(c)) return true;
  }
  return false;
}

const HIDDEN = new Set([
  0x061c, 0x200e, 0x200f, 0x2028, 0x2029, 0x202a, 0x202b, 0x202c, 0x202d, 0x202e, 0x2066, 0x2067,
  0x2068, 0x2069,
]);

function isFields(v: unknown): v is EventFieldsWire {
  if (typeof v !== "object" || v === null) return false;
  const f = v as Record<string, unknown>;
  const str = (k: string) => typeof f[k] === "string";
  const zone = (k: string) => f[k] === null || typeof f[k] === "string";
  const repeat = f.repeat as Record<string, unknown> | null | undefined;
  return (
    ["summary", "location", "description", "startDate", "startTime", "endDate", "endTime"].every(
      str,
    ) &&
    typeof f.allDay === "boolean" &&
    typeof f.free === "boolean" &&
    zone("startZone") &&
    zone("endZone") &&
    (f.reminder === null || typeof f.reminder === "number") &&
    typeof repeat === "object" &&
    repeat !== null &&
    ["none", "kept", "rule"].includes(String(repeat.kind))
  );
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
        deleted: [],
        settings: {
          ...DEFAULT_CALENDAR_SETTINGS,
          workDays: [...DEFAULT_CALENDAR_SETTINGS.workDays],
        },
        reminderStates: new Map(),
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
    else
      of.events = of.events.map((e) =>
        e.id === id ? { ...e, ...change, rev: (e.rev ?? 1) + 1 } : e,
      );
    this.recount(of);
  }

  /** Tests: the person's fake event `id` as it is now (a copy), or undefined. */
  eventOf(owner: string, id: string): Readonly<FakeEvent> | undefined {
    const e = this.of(owner).events.find((x) => x.id === id);
    return e ? { ...e } : undefined;
  }

  /** Tests: Settings → Calendar of the person (a copy). */
  settingsOf(owner: string): CalendarSettingsWire {
    return { ...this.of(owner).settings };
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
    // As on the server: the number after `@` is the occurrence (its start as first
    // planned; a changed occurrence keeps the start it had in its series).
    const planned =
      e.seriesOf !== undefined && e.originalDay !== undefined
        ? atMinute(addDays(of.monday, e.originalDay), e.originalStartMin ?? e.startMin)
        : start;
    return {
      key: `${e.id}@${String(planned)}`,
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
        if (!this.occursOn(of, e, n, day)) continue;
        const { start, end } = this.timesOn(e, day);
        if (end > from && start < to) out.push(this.occurrence(of, e, day));
      }
    }
    return out.sort((a, b) => a.start - b.start || a.key.localeCompare(b.key));
  }

  /** Whether `e` happens on day `n` (after the Monday; `day` its local midnight). */
  private occursOn(of: CalendarOf, e: FakeEvent, n: number, day: number): boolean {
    if (!e.rule && !e.weekdays) return n === e.day;
    if (n < e.day) return false;
    if ((e.exceptions ?? []).includes(n) || (e.changedDays ?? []).includes(n)) return false;
    if (!this.planned(of, e, n, day)) return false;
    const count = e.rule?.count;
    if (count) {
      let seen = 0;
      for (let k = e.day; k < n; k++)
        if (this.planned(of, e, k, addDays(of.monday, k))) {
          seen += 1;
          if (seen >= count) return false;
        }
    }
    return true;
  }

  /** The series' rule alone (before days left out or changed). */
  private planned(of: CalendarOf, e: FakeEvent, n: number, day: number): boolean {
    const rule = e.rule;
    if (rule?.untilDate && dateKey(day) > rule.untilDate) return false;
    const d = new Date(day * 1000);
    const f = new Date(addDays(of.monday, e.day) * 1000);
    const interval = Math.max(1, rule?.interval ?? 1);
    const dow = (d.getDay() + 6) % 7;
    switch (rule?.frequency ?? "weekly") {
      case "daily":
        return (n - e.day) % interval === 0;
      case "weekly": {
        const days = e.weekdays ?? (rule?.byDay ?? []).map((x) => WEEKDAYS.indexOf(x));
        const weeks = Math.floor(n / 7) - Math.floor(e.day / 7);
        return days.includes(dow) && weeks % interval === 0;
      }
      case "monthly": {
        const months = (d.getFullYear() - f.getFullYear()) * 12 + d.getMonth() - f.getMonth();
        if (months % interval !== 0) return false;
        const byMonthDay = rule?.byMonthDay ?? [];
        if (byMonthDay.length > 0) return byMonthDay.includes(d.getDate());
        const m = /^(\d)([A-Z]{2})$/.exec(rule?.byDay[0] ?? "");
        if (m) return WEEKDAYS[dow] === m[2] && Math.ceil(d.getDate() / 7) === Number(m[1]);
        return d.getDate() === f.getDate();
      }
      case "yearly":
        return (
          (d.getFullYear() - f.getFullYear()) % interval === 0 &&
          d.getMonth() === f.getMonth() &&
          d.getDate() === f.getDate()
        );
    }
  }

  // ---------------------------------------------------------------------- round two

  /** Tests: the next change of an event answers `changed` (a newer version first). */
  readonly changedElsewhere = new Set<string>();
  /** Tests: writes fail with this status (502: the mail server cannot be reached). */
  failWrites: number | null = null;
  /** Tests: the Recently Deleted copy cannot be kept (`copy_not_kept`). */
  noDeletedCopy = false;
  private nextEvent = 100;
  private nextDeleted = 1;

  private repeatOf(e: FakeEvent): EventRepeatWire {
    const r = e.rule;
    if (!r) return { kind: "none" };
    if (r.byMonth.length > 0 || r.bySetPos.length > 0) return { kind: "kept" };
    return {
      kind: "rule",
      frequency: r.frequency,
      interval: r.interval,
      byDay: [...r.byDay],
      byMonthDay: [...r.byMonthDay],
      until: r.untilDate ?? null,
      count: r.count ?? null,
    };
  }

  /** The editor's fields of `e` (on day `n` for one occurrence of a series). */
  private fieldsOf(of: CalendarOf, e: FakeEvent, n = e.day, occurrence = false): EventFieldsWire {
    const day = addDays(of.monday, n);
    const zone = e.timeZone ?? localZone();
    const { start, end } = this.timesOn(e, day);
    const allDay = e.allDayDays !== undefined;
    const s = wallText(start, zone);
    const en = wallText(end, zone);
    return {
      summary: e.summary,
      location: e.location,
      description: e.description,
      allDay,
      startDate: allDay ? dateKey(day) : s.date,
      startTime: allDay ? "" : s.time,
      endDate: allDay ? dateKey(addDays(day, Math.max(1, e.allDayDays ?? 1) - 1)) : en.date,
      endTime: allDay ? "" : en.time,
      startZone: allDay ? null : zone,
      endZone: allDay ? null : zone,
      repeat: occurrence ? { kind: "none" } : this.repeatOf(e),
      reminder: e.reminder ?? null,
      free: e.free,
    };
  }

  private notEditableOf(of: CalendarOf, e: FakeEvent): EventNotEditable | null {
    const cal = of.calendars.find((c) => c.id === e.calendarId);
    if (cal?.readOnly) return "read_only_calendar";
    const series = e.seriesOf ? of.events.find((s) => s.id === e.seriesOf) : undefined;
    const meeting = (x: FakeEvent | undefined) =>
      x !== undefined && ((x.attendees?.length ?? 0) > 0 || (x.organizer && !x.organizer.you));
    if (meeting(e) || meeting(series)) return "meeting";
    if (e.status === "cancelled") return "cancelled";
    return null;
  }

  /** The editor of `e`, or of its occurrence on day `n`. */
  private editorOf(of: CalendarOf, e: FakeEvent, n: number | null): EventEditorWire {
    const cal = of.calendars.find((c) => c.id === e.calendarId);
    const why = this.notEditableOf(of, e);
    const occurrence = n !== null;
    const scope = occurrence || e.seriesOf ? "occurrence" : e.rule ? "series" : "single";
    const locked: EventLockedField[] = ["calendar"];
    if (scope === "occurrence") locked.push("repeat");
    if (this.repeatOf(e).kind === "kept") locked.push("start", "end", "allDay", "repeat");
    return {
      eventId: e.id,
      seriesEventId: e.seriesOf ?? null,
      calendarId: e.calendarId,
      accountId: cal?.accountId ?? "",
      calendarName: cal?.name ?? "",
      scope,
      occurrence: occurrence ? atMinute(addDays(of.monday, n), e.startMin) : null,
      revision: `"${String(e.rev ?? 1)}"`,
      editable: why === null,
      notEditable: why,
      reason: why === null ? null : `${NOT_EDITABLE[why]}.`,
      fields: this.fieldsOf(of, e, n ?? e.day, occurrence),
      locked,
      changedDays:
        scope === "series" ? (e.changedDays ?? []).map((d) => dateKey(addDays(of.monday, d))) : [],
      removedDays: scope === "series" ? (e.exceptions?.length ?? 0) : 0,
    };
  }

  /** The day (after the Monday) of occurrence `occ` (its planned start) of the series `e`. */
  private dayOfOccurrence(of: CalendarOf, e: FakeEvent, occ: number): number | null {
    if (!e.rule && !e.weekdays) return null;
    const local = new Date(occ * 1000);
    const day = new Date(local.getFullYear(), local.getMonth(), local.getDate()).getTime() / 1000;
    const n = Math.round((day - of.monday) / 86_400);
    if (!this.occursOn(of, e, n, day)) return null;
    return this.timesOn(e, day).start === occ ? n : null;
  }

  /** Writes `f` onto `e` (times, rule and the rest). */
  private apply(of: CalendarOf, e: FakeEvent, f: EventFieldsWire, series: boolean): void {
    e.summary = f.summary;
    e.location = f.location;
    e.description = f.description;
    e.free = f.free;
    e.reminder = f.reminder;
    const [y, mo, d] = f.startDate.split("-").map(Number);
    if (f.allDay) {
      const day = new Date(y ?? 1970, (mo ?? 1) - 1, d ?? 1).getTime() / 1000;
      e.day = Math.round((day - of.monday) / 86_400);
      const [y2, mo2, d2] = f.endDate.split("-").map(Number);
      const last = new Date(y2 ?? 1970, (mo2 ?? 1) - 1, d2 ?? 1).getTime() / 1000;
      e.allDayDays = Math.round((last - day) / 86_400) + 1;
      e.startMin = 0;
      e.endMin = 0;
      delete e.timeZone;
    } else {
      const zone = f.startZone ?? localZone();
      const start = instantOf(f.startDate, f.startTime, zone) ?? 0;
      const end = instantOf(f.endDate, f.endTime, f.endZone ?? zone) ?? start;
      const s = new Date(start * 1000);
      const day = new Date(s.getFullYear(), s.getMonth(), s.getDate()).getTime() / 1000;
      const en = new Date(end * 1000);
      const endDay = new Date(en.getFullYear(), en.getMonth(), en.getDate()).getTime() / 1000;
      e.day = Math.round((day - of.monday) / 86_400);
      e.startMin = s.getHours() * 60 + s.getMinutes();
      e.endMin = Math.round((endDay - day) / 86_400) * 1440 + en.getHours() * 60 + en.getMinutes();
      delete e.allDayDays;
      if (zone === localZone()) delete e.timeZone;
      else e.timeZone = zone;
    }
    if (!series) return;
    const r = f.repeat;
    if (r.kind === "none") {
      delete e.rule;
      delete e.weekdays;
    } else if (r.kind === "rule" && r.frequency) {
      e.rule = {
        frequency: r.frequency,
        interval: r.interval ?? 1,
        byDay: r.byDay ?? [],
        byMonthDay: r.byMonthDay ?? [],
        byMonth: [],
        bySetPos: [],
        count: r.count ?? null,
        untilDate: r.until ?? null,
      };
      if (r.frequency === "weekly")
        e.weekdays = (r.byDay ?? []).map((x) => WEEKDAYS.indexOf(x)).filter((x) => x >= 0);
      else delete e.weekdays;
    }
  }

  /** The server's checks of the fields (a subset, with its codes and words). */
  private problems(
    f: EventFieldsWire,
    base: EventFieldsWire | null,
    stored: EventEditorWire | null,
  ): Answer | null {
    const out: { field: string; code: string; message: string }[] = [];
    if (stored && base) {
      const same: Record<string, boolean> = {
        summary: base.summary === f.summary,
        location: base.location === f.location,
        description: base.description === f.description,
        start:
          base.startDate === f.startDate &&
          base.startTime === f.startTime &&
          base.startZone === f.startZone,
        end: base.endDate === f.endDate && base.endTime === f.endTime && base.endZone === f.endZone,
        allDay: base.allDay === f.allDay,
        repeat: JSON.stringify(base.repeat) === JSON.stringify(f.repeat),
        reminder: base.reminder === f.reminder,
      };
      for (const [field, ok] of Object.entries(same))
        if (!ok && stored.locked.includes(field as EventLockedField))
          out.push({
            field,
            code: "not_editable",
            message: "WeMailIt cannot change this field of this event.",
          });
    }
    for (const [field, text, multi] of [
      ["summary", f.summary, false],
      ["location", f.location, false],
      ["description", f.description, true],
    ] as const)
      if (hasControls(text, multi))
        out.push({
          field,
          code: "control_characters",
          message: "Remove the control characters (such as tabs or line breaks) from this field.",
        });
    const zoneBad = (z: string | null) => z !== null && z !== "UTC" && !knownZone(z);
    if (!f.allDay && (zoneBad(f.startZone) || zoneBad(f.endZone)))
      out.push({
        field: "startZone",
        code: "time_zone",
        message: "Choose a time zone from the list.",
      });
    // As the engine: only what changed from the stored event is checked.
    for (const p of editProblems(f, stored?.fields ?? null)) out.push(p);
    if (f.reminder !== null && (f.reminder < -1440 || f.reminder > 40_320))
      out.push({
        field: "reminder",
        code: "reminder",
        message: "Choose a reminder from four weeks before to a day after the start.",
      });
    if (f.repeat.kind === "kept" && base?.repeat.kind !== "kept")
      out.push({ field: "repeat", code: "repeat", message: "Choose how the event repeats." });
    if (
      stored?.scope === "series" &&
      base &&
      base.allDay !== f.allDay &&
      (stored.changedDays.length > 0 || stored.removedDays > 0)
    )
      out.push({
        field: "allDay",
        code: "series_exceptions",
        message:
          "Some days of this series were changed or left out on their own, so All Day cannot be changed for the whole series.",
      });
    if (out.length === 0) return null;
    return err(422, "validation_failed", "Some values need attention.", { fields: out });
  }

  private refusal(why: EventNotEditable): Answer {
    return err(422, "mail_action_refused", `${NOT_EDITABLE[why]}.`);
  }

  private writeRoute(
    of: CalendarOf,
    method: string,
    parts: string[],
    query: string,
    body: unknown,
  ): Answer | null {
    const notFound = err(404, "not_found", "Not found.");
    const shownEvent = (id: string | undefined) => {
      const e = of.events.find((x) => x.id === id);
      return e && of.calendars.find((c) => c.id === e.calendarId)?.shown === true ? e : undefined;
    };
    const record =
      body !== null && typeof body === "object" ? (body as Record<string, unknown>) : null;
    const badBody = err(400, "invalid_body", "The request body could not be read.");
    const path = `${method} ${parts.join("/")}`;
    if (path === "GET calendar-settings") return ok({ ...of.settings });
    if (path === "PUT calendar-settings") {
      const s = record as unknown as CalendarSettingsWire | null;
      if (!s || !Array.isArray(s.workDays)) return badBody;
      const out: { field: string; code: string; message: string }[] = [];
      const bad = (field: string, message: string) => {
        out.push({ field, code: "invalid", message });
      };
      if (!["none", "day_before", "on_the_day"].includes(s.allDayReminder))
        bad("allDayReminder", "Choose a reminder from the list.");
      if (!["auto", "monday", "sunday", "saturday"].includes(s.weekStart))
        bad("weekStart", "Choose a day from the list.");
      if (!["last", "day", "work_week", "week", "month", "agenda"].includes(s.openIn))
        bad("openIn", "Choose a view from the list.");
      if (s.timedReminder !== null && (s.timedReminder < 0 || s.timedReminder > 40_320))
        bad("timedReminder", "Choose a reminder from the list.");
      if (s.workDays.length === 0) bad("workDays", "Choose at least one day.");
      else if (
        new Set(s.workDays).size !== s.workDays.length ||
        !s.workDays.every((d) => WEEKDAYS.includes(d))
      )
        bad("workDays", "Choose the days of the work week.");
      const hm = (t: string) => (/^([01]\d|2[0-3]):[0-5]\d$/.test(t) ? t : null);
      if (!hm(s.workStart) || !hm(s.workEnd)) bad("workStart", "Enter a time (HH:MM).");
      else if (s.workStart >= s.workEnd) bad("workEnd", "The end must be after the start.");
      if (s.timeZone !== null && !knownZone(s.timeZone))
        bad("timeZone", "Choose a time zone from the list.");
      if (out.length > 0)
        return err(422, "validation_failed", "Some values need attention.", { fields: out });
      of.settings = { ...s, workDays: [...s.workDays] };
      return ok({ ...of.settings });
    }
    if (path === "GET calendars/deleted")
      return ok({
        items: of.deleted
          .filter((d) => d.deletedAt > this.clock() - 30 * 86_400)
          .map((d) => this.deletedView(of, d))
          .reverse(),
      });
    if (path === "POST calendars/deleted/restore") {
      const ids = record?.ids;
      if (!Array.isArray(ids) || !ids.every((x) => typeof x === "string")) return badBody;
      // Every id is checked before anything is put back.
      if (ids.some((id) => !of.deleted.some((d) => d.id === id))) return notFound;
      if (ids.length === 0 || ids.length > 100)
        return fields("ids", "invalid", "Check the request and try again.");
      const results = ids.map((id) => {
        const at = of.deleted.findIndex((d) => d.id === id);
        const d = of.deleted[at];
        if (!d) return { id, outcome: "not_tried", eventId: null };
        if (!of.calendars.some((c) => c.id === d.event.calendarId))
          return { id, outcome: "calendar_gone", eventId: null };
        if (of.events.some((e) => e.id === d.event.id))
          return { id, outcome: "exists", eventId: null };
        of.deleted.splice(at, 1);
        of.events.push({ ...d.event, rev: (d.event.rev ?? 1) + 1 });
        return { id, outcome: "restored", eventId: d.event.id };
      });
      this.recount(of);
      return ok({ results });
    }
    if (path.startsWith("GET calendars/reminders") && parts.length === 2) {
      const params = new URLSearchParams(query);
      const from = Number(params.get("from"));
      const to = Number(params.get("to"));
      if (!Number.isInteger(from) || !Number.isInteger(to) || from >= to)
        return fields("to", "invalid", "Use a range whose end is after its start.");
      if (to - from > 8 * 86_400)
        return fields("to", "too_long", "Ask for at most eight days at once.");
      return ok({ items: this.remindersIn(of, from, to) });
    }
    if (path === "POST calendars/reminders/state") {
      const e = shownEvent(typeof record?.eventId === "string" ? record.eventId : undefined);
      // The event id is checked before the rest of the body.
      if (!e) return notFound;
      const occurrence = record?.occurrence;
      const action = record?.action;
      if (typeof occurrence !== "number" || (action !== "dismiss" && action !== "snooze"))
        return badBody;
      const until = typeof record?.until === "number" ? record.until : null;
      const now = this.clock();
      if (action === "snooze" && (until === null || until <= now || until > now + 7 * 86_400))
        return fields("request", "invalid", "Check the request and try again.");
      of.reminderStates.set(`${e.id}@${String(occurrence)}`, {
        dismissed: action === "dismiss",
        until: action === "snooze" ? until : null,
      });
      return { status: 204 };
    }
    if (method === "POST" && parts.length === 3 && parts[2] === "events") {
      const cal = of.calendars.find((c) => c.id === parts[1]);
      // The calendar is checked before the body is looked at.
      if (!cal) return notFound;
      const f = record?.fields as EventFieldsWire | undefined;
      if (!isFields(f)) return badBody;
      if (cal.readOnly) return this.refusal("read_only_calendar");
      const problem = this.problems(f, null, null);
      if (problem) return problem;
      if (this.failWrites !== null) return this.writeFailure();
      const e: FakeEvent = {
        id: `e${String(this.nextEvent++)}`,
        calendarId: cal.id,
        summary: "",
        location: "",
        description: "",
        status: "confirmed",
        free: false,
        day: 0,
        startMin: 0,
        endMin: 0,
        rev: 1,
      };
      this.apply(of, e, f, true);
      of.events.push(e);
      this.recount(of);
      return ok({
        outcome: "saved",
        eventId: e.id,
        kept: true,
        current: this.editorOf(of, e, null),
      });
    }
    if (parts[0] !== "calendars" || parts[1] !== "events" || parts.length < 3) return null;
    const e = shownEvent(parts[2]);
    if (method === "GET" && parts.length === 4 && parts[3] === "editor") {
      if (!e) return notFound;
      const raw = new URLSearchParams(query).get("occurrence");
      if (raw === null) return ok(this.editorOf(of, e, null));
      const occ = Number(raw);
      if (!Number.isSafeInteger(occ)) return fields("occurrence", "invalid", "Use a whole number.");
      const n = this.dayOfOccurrence(of, e, occ);
      if (n === null) return this.refusal("not_an_occurrence");
      return ok(this.editorOf(of, e, n));
    }
    if (method === "PUT" && parts.length === 3) {
      if (!e) return notFound;
      const change = record as {
        occurrence?: unknown;
        revision?: unknown;
        base?: unknown;
        fields?: unknown;
      } | null;
      if (
        !change ||
        typeof change.revision !== "string" ||
        !isFields(change.base) ||
        !isFields(change.fields) ||
        (change.occurrence !== undefined &&
          change.occurrence !== null &&
          typeof change.occurrence !== "number")
      )
        return badBody;
      if (change.revision === "" || change.revision.length > 1024)
        return fields("revision", "revision", "Open the event again, then save.");
      const why = this.notEditableOf(of, e);
      if (why) return this.refusal(why);
      const occ = typeof change.occurrence === "number" ? change.occurrence : null;
      const n = occ === null ? null : this.dayOfOccurrence(of, e, occ);
      if (occ !== null && n === null) return this.refusal("not_an_occurrence");
      if (this.changedElsewhere.delete(e.id)) {
        e.rev = (e.rev ?? 1) + 1;
        e.summary = `${e.summary} (Changed Elsewhere)`;
      }
      // The engine's order: a stale revision first (nothing else is looked at), then the
      // fields, then whether `base` is what the stored event reads as.
      const stored = this.editorOf(of, e, n);
      if (change.revision !== stored.revision)
        return ok({ outcome: "changed", eventId: null, kept: false, current: stored });
      const problem = this.problems(change.fields, change.base, stored);
      if (problem) return problem;
      if (!stored.fields || !sameFields(change.base, stored.fields))
        return ok({ outcome: "changed", eventId: null, kept: false, current: stored });
      if (this.failWrites !== null) return this.writeFailure();
      if (n !== null) {
        // "This Event Only": the day becomes a changed occurrence of its own.
        const own: FakeEvent = {
          ...e,
          id: `e${String(this.nextEvent++)}`,
          seriesOf: e.id,
          originalDay: n,
          originalStartMin: e.startMin,
          exceptions: [],
          changedDays: [],
          rev: 1,
        };
        delete own.rule;
        delete own.weekdays;
        this.apply(of, own, change.fields, false);
        e.changedDays = [...(e.changedDays ?? []), n];
        e.rev = (e.rev ?? 1) + 1;
        of.events.push(own);
        this.recount(of);
        return ok({
          outcome: "saved",
          eventId: own.id,
          kept: true,
          current: this.editorOf(of, own, null),
        });
      }
      const before = { day: e.day, startMin: e.startMin };
      this.apply(of, e, change.fields, stored.scope === "series");
      // A series moved: its changed and left-out days move with it (by whole days here).
      const moved = e.day - before.day;
      if (stored.scope === "series" && moved !== 0) {
        e.exceptions = (e.exceptions ?? []).map((d) => d + moved);
        e.changedDays = (e.changedDays ?? []).map((d) => d + moved);
        for (const o of of.events)
          if (o.seriesOf === e.id && o.originalDay !== undefined) o.originalDay += moved;
      }
      e.rev = (e.rev ?? 1) + 1;
      this.recount(of);
      return ok({
        outcome: "saved",
        eventId: e.id,
        kept: true,
        current: this.editorOf(of, e, null),
      });
    }
    if (method === "POST" && parts.length === 4 && parts[3] === "delete") {
      if (!e) return notFound;
      const req = record as { occurrence?: unknown; series?: unknown; revision?: unknown } | null;
      if (
        !req ||
        typeof req.series !== "boolean" ||
        typeof req.revision !== "string" ||
        (req.occurrence !== undefined &&
          req.occurrence !== null &&
          typeof req.occurrence !== "number")
      )
        return badBody;
      if (req.revision === "" || req.revision.length > 1024)
        return fields("revision", "revision", "Open the event again, then save.");
      const why = this.notEditableOf(of, e);
      if (why) return this.refusal(why);
      const occ = typeof req.occurrence === "number" ? req.occurrence : null;
      const n = occ === null ? null : this.dayOfOccurrence(of, e, occ);
      if (occ !== null && n === null) return this.refusal("not_an_occurrence");
      if (this.changedElsewhere.delete(e.id)) e.rev = (e.rev ?? 1) + 1;
      if (req.revision !== `"${String(e.rev ?? 1)}"`)
        return ok({ outcome: "changed", deletedId: null, current: this.editorOf(of, e, n) });
      if (this.failWrites !== null) return this.writeFailure();
      if (!req.series) {
        if (n !== null) {
          // One day of a series: left out (a change, no copy).
          e.exceptions = [...(e.exceptions ?? []), n];
          e.rev = (e.rev ?? 1) + 1;
          this.recount(of);
          return ok({ outcome: "deleted", deletedId: null, current: null });
        }
        const series = e.seriesOf ? of.events.find((s) => s.id === e.seriesOf) : undefined;
        if (series && e.originalDay !== undefined) {
          // A changed day: it is left out of its series.
          series.changedDays = (series.changedDays ?? []).filter((d) => d !== e.originalDay);
          series.exceptions = [...(series.exceptions ?? []), e.originalDay];
          series.rev = (series.rev ?? 1) + 1;
          of.events = of.events.filter((x) => x.id !== e.id);
          this.recount(of);
          return ok({ outcome: "deleted", deletedId: null, current: null });
        }
      }
      // The whole event: a copy under Recently Deleted first; no copy, no delete.
      if (this.noDeletedCopy)
        return ok({ outcome: "copy_not_kept", deletedId: null, current: null });
      const whole = e.seriesOf ? (of.events.find((s) => s.id === e.seriesOf) ?? e) : e;
      const id = `d${String(this.nextDeleted++)}`;
      of.deleted.push({ id, event: { ...whole }, deletedAt: this.clock() });
      of.events = of.events.filter((x) => x.id !== whole.id && x.seriesOf !== whole.id);
      this.recount(of);
      return ok({ outcome: "deleted", deletedId: id, current: null });
    }
    return null;
  }

  private writeFailure(): Answer {
    const status = this.failWrites ?? 502;
    return status === 504
      ? err(504, "mail_server_timeout", "The mail server took too long to answer.")
      : err(status, "mail_server_unavailable", "The mail server could not be reached.");
  }

  private deletedView(of: CalendarOf, d: { id: string; event: FakeEvent; deletedAt: number }) {
    const cal = of.calendars.find((c) => c.id === d.event.calendarId);
    const day = addDays(of.monday, d.event.day);
    const allDay = d.event.allDayDays !== undefined;
    return {
      id: d.id,
      summary: d.event.summary,
      start: this.timesOn(d.event, day).start,
      allDay,
      startDate: allDay ? dateKey(day) : null,
      calendarId: d.event.calendarId,
      calendarName: cal?.name ?? "",
      account: cal?.accountId ?? "",
      deletedAt: d.deletedAt,
    };
  }

  /** The reminders due in `[from, to)` (shown, writable or not, calendars). */
  private remindersIn(of: CalendarOf, from: number, to: number): ReminderWire[] {
    const out: ReminderWire[] = [];
    // Occurrences whose reminder (a day after to four weeks before) or snooze (at most a
    // week) can fall in the window.
    for (const o of this.range(of, from - 8 * 86_400, to + 29 * 86_400)) {
      const e = of.events.find((x) => x.id === o.eventId);
      // Read-only (shared) calendars remind nobody here, as on the server.
      if (o.readOnly) continue;
      const occurrence = Number(o.key.slice(o.key.lastIndexOf("@") + 1));
      const state = of.reminderStates.get(`${o.eventId}@${String(occurrence)}`);
      if (!e || state?.dismissed) continue;
      let due: number | null = null;
      let snoozed = false;
      if (state?.until) {
        due = state.until;
        snoozed = true;
      } else if (e.reminder !== null && e.reminder !== undefined) due = o.start - e.reminder * 60;
      if (due === null || due < from || due >= to) continue;
      const cal = of.calendars.find((c) => c.id === o.calendarId);
      out.push({
        key: `${o.eventId}@${String(occurrence)}`,
        eventId: o.eventId,
        occurrence,
        calendarId: o.calendarId,
        calendarName: cal?.name ?? "",
        summary: o.summary,
        location: o.location,
        start: o.start,
        end: o.end,
        allDay: o.allDay,
        startDate: o.startDate ?? null,
        alarmAt: due,
        snoozed,
      });
    }
    return out.sort((a, b) => a.alarmAt - b.alarmAt).slice(0, 200);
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
      parts[0] === "calendar-settings" ||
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
    const written = this.writeRoute(of, method, parts, query, body);
    if (written) return written;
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
