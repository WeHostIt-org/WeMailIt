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
  FeedProblem,
  ImportEventWire,
  SubscriptionRefresh,
  ContactsOutcome,
  EventEditorWire,
  EventFieldsWire,
  EventHalfDone,
  EventLockedField,
  EventNotEditable,
  EventPersonWire,
  EventRepeatWire,
  EventRuleWire,
  EventSearchField,
  EventSearchHitWire,
  EventStatus,
  EventTransferWire,
  EventWire,
  OccurrenceWire,
  OpenTransferWire,
  ReminderWire,
  SeriesSplitWire,
} from "./types.ts";
import { editProblems, instantOf, knownZone, sameFields, wallText } from "../calendar/eventEdit.ts";
import {
  FEED_REASONS,
  FILE_LIMITS,
  FILE_REASONS,
  feedAddress,
  readFile,
  shownFileName,
  type FileEvent,
} from "./fakeCalendarFiles.ts";
import { matches, parseSearch, searchProblem } from "../mail/searchText.ts";
import { FakeFreeBusy } from "./fakeFreeBusy.ts";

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

/** How far a search looks either way (`calendar::search`), in days. */
const SEARCH_DAYS = 731;

/** Compares two strings as the server compares numbers (by number when both are numbers). */
function byNumber(a: string, b: string): number {
  const x = Number(a);
  const y = Number(b);
  if (Number.isFinite(x) && Number.isFinite(y) && x !== y) return x - y;
  return a < b ? -1 : a > b ? 1 : 0;
}

/**
 * The server's order of search results: upcoming soonest first, then past newest first;
 * then by event id (a number on the server) and key.
 */
function searchOrder(a: EventSearchHitWire, b: EventSearchHitWire): number {
  if (a.upcoming !== b.upcoming) return a.upcoming ? -1 : 1;
  const byTime = a.upcoming
    ? a.occurrence.start - b.occurrence.start
    : b.occurrence.start - a.occurrence.start;
  if (byTime !== 0) return byTime;
  const byEvent = byNumber(a.occurrence.eventId, b.occurrence.eventId);
  if (byEvent !== 0) return byEvent;
  return a.occurrence.key < b.occurrence.key ? -1 : a.occurrence.key > b.occurrence.key ? 1 : 0;
}

/** The server's choice per event: one that is not cancelled first, then `searchOrder`. */
function betterHit(a: EventSearchHitWire, b: EventSearchHitWire): boolean {
  const off = (h: EventSearchHitWire) => (h.occurrence.status === "cancelled" ? 1 : 0);
  return off(a) - off(b) < 0 || (off(a) === off(b) && searchOrder(a, b) < 0);
}

/**
 * The server's excerpt of the notes: up to 5 words before and 12 after the first word a
 * search word finds, "…" where cut, at most 160 characters.
 */
function notesExcerpt(notes: string, hit: (word: string) => boolean): string | null {
  const words = notes.split(/\s+/).filter((w) => w !== "");
  const at = words.findIndex(hit);
  if (at < 0) return null;
  const start = Math.max(0, at - 5);
  const end = Math.min(words.length, at + 13);
  let out = `${start > 0 ? "…" : ""}${words.slice(start, end).join(" ")}${end < words.length ? "…" : ""}`;
  // Counted in code points, as the server counts characters.
  const chars = Array.from(out);
  if (chars.length > 160) out = `${chars.slice(0, 159).join("")}…`;
  return out;
}

const RULE_DAYS = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];

/** A fake series' rule as the server shows it. */
function seriesRule(e: FakeEvent): EventRuleWire | null {
  if (e.seriesOf !== undefined) return null;
  if (e.rule) return e.rule;
  if (!e.weekdays) return null;
  return {
    frequency: "weekly",
    interval: 1,
    byDay: e.weekdays.map((d) => RULE_DAYS[d] ?? "MO"),
    byMonthDay: [],
    byMonth: [],
    bySetPos: [],
  };
}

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
  /** Round three, an invitation to you: who sends your answer (default: the server). */
  repliesBy?: "server" | "wemailit";
  /** Round three: the invitation version (SEQUENCE) your copy has (default 1). */
  inviteVersion?: number;
  /** Its identity (UID), for an event imported from a file or read from a subscription. */
  uid?: string;
}

/** Round three: an invitation carried by a message of the fake mailbox. */
interface FakeInvitation {
  messageId: string;
  method: "request" | "cancel" | "reply";
  junk: boolean;
  summary: string;
  location: string;
  /** Days after the Monday, minutes after midnight (local). */
  day: number;
  startMin: number;
  endMin: number;
  /** The organizer's zone, when it is not the machine's. */
  timeZone?: string;
  organizer: { name: string | null; address: string };
  sender: string;
  attendeeCount: number;
  youAnswerAs: string | null;
  /** The event it is about (its UID), when that is in your calendar. */
  eventId: string | null;
  /** SEQUENCE: newer than the copy's `inviteVersion` is an update. */
  version: number;
  replyBy: "server" | "wemailit";
  occurrence?: boolean;
  /** `reply`: who answered what. */
  reply?: { name: string | null; address: string; answer: "accepted" | "tentative" | "declined" };
  /** The person's own mail server verified the sender (default true; tests set false). */
  verified?: boolean;
  /** Added with Add To My Calendar Only: your own copy, without people (Meetings D3). */
  ownCopy?: boolean;
  /** One day of a series: that day was updated, or left out (Meetings D2). */
  dayDone?: boolean;
  /** One day "and every day after it" (RECURRENCE-ID with RANGE): nothing is offered. */
  range?: boolean;
  /** Not addressed to you: the list address it came through, when the mail names one. */
  via?: string;
}

/** Round three: what the fake mailbox shows for one invitation message. */
export interface FakeInvitationMail {
  messageId: string;
  conversationId: string;
  junk: boolean;
  subject: string;
  from: { name: string; address: string };
  text: string;
}

interface CalendarOf {
  /** The person (their address). */
  owner: string;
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
  /** Round three: the invitations of the person's messages, by message id. */
  invitations: Map<string, FakeInvitation>;
  /** Subscriptions removed (kept with their events for 30 days), newest last. */
  removedSubs: { calendar: CalendarWire; events: FakeEvent[]; removedAt: number }[];
}

/** A calendar file read for an import (kept 30 minutes, for its person only). */
interface FakeImport {
  owner: string;
  token: string;
  fileName: string;
  events: FileEvent[];
  readAt: number;
}

/** Round three: one answer, cancellation or decline that went out (tests). */
export interface FakeSent {
  kind: "answer" | "cancellation" | "decline";
  eventId: string | null;
  answer?: string;
  by: "server" | "wemailit";
  comment?: string;
  to: string[];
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

/** Round three: the event the "Updated" invitation is about (seeded with the invitations). */
function fakeInvitationEvents(you: string): FakeEvent[] {
  return [
    {
      id: "e15",
      calendarId: "k2",
      summary: "Product Demo",
      location: "Room 4",
      description: "",
      status: "confirmed",
      free: false,
      day: 4,
      startMin: 14 * 60,
      endMin: 15 * 60,
      organizer: person("priya.shah@example.test", "Priya Shah", null),
      attendees: [
        person(you, null, "accepted", true),
        person("lee.chen@example.test", "Lee Chen", "accepted"),
      ],
      inviteVersion: 1,
    },
  ];
}

/** Round three: the fictional invitations (the mockup's six cases and a look-alike sender). */
function fakeInvitations(you: string): FakeInvitation[] {
  const h = (hh: number, mm = 0) => hh * 60 + mm;
  const base = { junk: false, version: 1, youAnswerAs: null, attendeeCount: 1 };
  return [
    {
      ...base,
      messageId: "m20",
      method: "request",
      summary: "Supplier Quarterly Review",
      location: "Video Call",
      day: 2,
      startMin: h(12),
      endMin: h(13),
      timeZone: "America/New_York",
      organizer: { name: "Jo Miller", address: "jo.miller@example.org" },
      sender: "jo.miller@example.org",
      attendeeCount: 4,
      // Sent to a team address of yours: you answer as the account.
      youAnswerAs: you,
      eventId: null,
      replyBy: "wemailit",
    },
    {
      ...base,
      messageId: "m21",
      method: "request",
      summary: "Call With Supplier",
      location: "Phone",
      day: 2,
      startMin: h(10, 30),
      endMin: h(11, 30),
      organizer: { name: "Jo Miller", address: "jo.miller@example.test" },
      sender: "jo.miller@example.test",
      eventId: "e6",
      replyBy: "server",
    },
    {
      ...base,
      messageId: "m22",
      method: "request",
      summary: "Product Demo",
      location: "Room 5",
      day: 4,
      startMin: h(16),
      endMin: h(17),
      organizer: { name: "Priya Shah", address: "priya.shah@example.test" },
      sender: "priya.shah@example.test",
      attendeeCount: 2,
      eventId: "e15",
      version: 2,
      // A copy WeMailIt answers itself: only those are updated from a mail (the calendar
      // server updates its own).
      replyBy: "wemailit",
    },
    {
      ...base,
      messageId: "m23",
      method: "cancel",
      summary: "Design Review",
      location: "Room 4",
      day: 3,
      startMin: h(14),
      endMin: h(15),
      organizer: { name: "Lee Chen", address: "lee.chen@example.test" },
      sender: "lee.chen@example.test",
      attendeeCount: 3,
      eventId: "e10",
      version: 2,
      replyBy: "server",
    },
    {
      ...base,
      messageId: "m24",
      method: "reply",
      summary: "Budget Review",
      location: "Room 2",
      day: 2,
      startMin: h(10),
      endMin: h(11),
      organizer: { name: null, address: you },
      sender: "lee.chen@example.test",
      attendeeCount: 3,
      eventId: "e5",
      replyBy: "server",
      reply: { name: "Lee Chen", address: "lee.chen@example.test", answer: "accepted" },
    },
    {
      ...base,
      messageId: "m25",
      method: "request",
      junk: true,
      summary: "Free Webinar On Growth",
      location: "Online",
      day: 1,
      startMin: h(18),
      endMin: h(19),
      organizer: { name: "Event Team", address: "events@example.net" },
      sender: "events@example.net",
      attendeeCount: 2,
      eventId: null,
      replyBy: "wemailit",
    },
    {
      ...base,
      messageId: "m26",
      method: "request",
      summary: "Contract Signing",
      location: "Room 1",
      day: 3,
      startMin: h(11),
      endMin: h(12),
      organizer: { name: "Ana Silva", address: "ana.silva@example.test" },
      // A look-alike address: not the organizer's.
      sender: "ana.silva@examp1e.test",
      attendeeCount: 2,
      eventId: null,
      replyBy: "wemailit",
    },
  ];
}

/** Round three: the messages of the fake mailbox that carry the invitations above. */
export function fakeInvitationMail(): FakeInvitationMail[] {
  const mail = (
    messageId: string,
    subject: string,
    name: string,
    address: string,
    text: string,
    junk = false,
  ): FakeInvitationMail => ({
    messageId,
    conversationId: `c${messageId.slice(1)}`,
    junk,
    subject,
    from: { name, address },
    text,
  });
  return [
    mail(
      "m20",
      "Invitation: Supplier Quarterly Review",
      "Jo Miller",
      "jo.miller@example.org",
      "Our usual quarterly review. The agenda follows next week.",
    ),
    mail(
      "m21",
      "Invitation: Call With Supplier",
      "Jo Miller",
      "jo.miller@example.test",
      "Jo Miller has invited you to Call With Supplier.",
    ),
    mail(
      "m22",
      "Updated Invitation: Product Demo",
      "Priya Shah",
      "priya.shah@example.test",
      "Sorry, we need to move it to later in the afternoon.",
    ),
    mail(
      "m23",
      "Cancelled: Design Review",
      "Lee Chen",
      "lee.chen@example.test",
      "We will find a new date.",
    ),
    mail(
      "m24",
      "Accepted: Budget Review",
      "Lee Chen",
      "lee.chen@example.test",
      "Lee Chen has accepted your invitation.",
    ),
    mail(
      "m25",
      "You Are Invited: Free Webinar On Growth",
      "Event Team",
      "events@example.net",
      "Reserve your seat now. Limited places.",
      true,
    ),
    mail(
      "m26",
      "Invitation: Contract Signing",
      "Ana Silva",
      "ana.silva@examp1e.test",
      "Please come to sign the contract.",
    ),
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

/**
 * The frame seconds of the local instant `at`, as the server words an occurrence: the
 * event's wall-clock time written as if it were UTC (an all-day day is its date at UTC
 * midnight).
 */
export function frameOf(at: number): number {
  const d = new Date(at * 1000);
  return Date.UTC(d.getFullYear(), d.getMonth(), d.getDate(), d.getHours(), d.getMinutes()) / 1000;
}

/** The local instant of frame seconds `frame` (the reverse of `frameOf`). */
function fromFrame(frame: number): number {
  const d = new Date(frame * 1000);
  return (
    new Date(
      d.getUTCFullYear(),
      d.getUTCMonth(),
      d.getUTCDate(),
      d.getUTCHours(),
      d.getUTCMinutes(),
    ).getTime() / 1000
  );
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
    "Only the organizer can change this event. You can change your answer. Nothing was changed",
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

/** The engine's `SPLIT_MEETING`, without the final full stop. */
const SPLIT_MEETING =
  "This series has people invited. Splitting it would make a new series, and the calendar server would send them new invitations and changes, so WeMailIt does not split meetings. Change only this one or all events in the series instead. Nothing was changed";

/** The engine's `TRANSFER_OPEN`, without the final full stop. */
const TRANSFER_OPEN =
  "A move or split of this event is not finished yet. Finish it or keep it as it is under Half Done first. Nothing was changed";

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
    ["none", "kept", "rule"].includes(String(repeat.kind)) &&
    (f.attendees === undefined ||
      (Array.isArray(f.attendees) && f.attendees.every((a) => typeof a === "string")))
  );
}

/** Fields as the server reads them: ttendees defaults to none. */
function withAttendees(f: EventFieldsWire): EventFieldsWire {
  return { ...f, attendees: Array.isArray(f.attendees) ? f.attendees : [] };
}

/** The server's address check of an attendee (a simple, strict form). */
const isAddress = (a: string) => /^[^\s@<>()",;:]+@[^\s@<>()",;:]+\.[^\s@<>()",;:.]+$/.test(a);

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
  /** Tests: searches fail with this status (500: an internal error). */
  failSearch: number | null = null;
  /**
   * Tests: searches stop at the server's row, byte or time cap: only the first `n` events
   * (in stored order) are looked at, and the answer says it was cut (`truncated`).
   */
  searchCap: number | null = null;
  /** The Scheduling Assistant's busy times, with its test knobs. */
  readonly freeBusy = new FakeFreeBusy();
  private readonly people = new Map<string, CalendarOf>();
  private readonly clock: () => number;

  constructor(clock: () => number) {
    this.clock = clock;
  }

  private of(owner: string): CalendarOf {
    let found = this.people.get(owner);
    if (!found) {
      found = {
        owner,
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
        invitations: new Map(),
        removedSubs: [],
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

  /** Tests: the person's address is left out of the people of `id` (sent to a list). */
  leaveYouOut(owner: string, id: string): void {
    const e = this.of(owner).events.find((x) => x.id === id);
    if (e) e.attendees = (e.attendees ?? []).filter((a) => !a.you);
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
    if (this.withInvitations) of.events.push(...fakeInvitationEvents(owner));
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
    // planned, in frame seconds; a changed occurrence keeps the start it had in its series).
    const planned =
      e.seriesOf !== undefined && e.originalDay !== undefined
        ? atMinute(addDays(of.monday, e.originalDay), e.originalStartMin ?? e.startMin)
        : start;
    return {
      key: `${e.id}@${String(frameOf(planned))}`,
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
      myAnswer: this.yourAnswer(of, e),
      declined: this.yourAnswer(of, e) === "declined",
    };
  }

  /** Round three: what you are to `e` (a changed day: as its series). */
  private roleOf(of: CalendarOf, e: FakeEvent): "none" | "organizer" | "attendee" {
    const x = e.seriesOf ? (of.events.find((s) => s.id === e.seriesOf) ?? e) : e;
    if (x.organizer && !x.organizer.you) return "attendee";
    return (x.attendees ?? []).some((a) => !a.you) ? "organizer" : "none";
  }

  /** Round three: your answer to someone else's meeting (null: not invited). */
  private yourAnswer(
    of: CalendarOf,
    e: FakeEvent,
  ): "accepted" | "tentative" | "declined" | "needs_action" | null {
    if (this.roleOf(of, e) !== "attendee") return null;
    const x = e.seriesOf ? (of.events.find((s) => s.id === e.seriesOf) ?? e) : e;
    const me = (e.attendees ?? x.attendees ?? []).find((a) => a.you);
    // As the engine: not named among the people, there is no answer of yours (Meetings D3).
    if (!me) return null;
    const s = me.status;
    return s === "accepted" || s === "tentative" || s === "declined" ? s : "needs_action";
  }

  /**
   * The occurrences of the shown calendars between `from` and `to` (`showDeclined`: also
   * the meetings you declined, as the server's query).
   */
  private range(of: CalendarOf, from: number, to: number, showDeclined = false): OccurrenceWire[] {
    const shown = new Set(of.calendars.filter((c) => c.shown).map((c) => c.id));
    const out: OccurrenceWire[] = [];
    // Every local day that touches the range (a few before, for events that span days).
    const first = addDays(mondayOf(from), -7);
    for (let day = first; day < to; day = addDays(day, 1)) {
      const n = Math.round((day - of.monday) / 86_400);
      for (const e of of.events) {
        if (!shown.has(e.calendarId)) continue;
        // Round three: an invitation you declined is not shown (unless asked for).
        if (!showDeclined && this.yourAnswer(of, e) === "declined") continue;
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
  /**
   * Tests: the calendar server does not move items between calendars (an event without people
   * is then copied, checked and removed; a meeting is not moved).
   */
  refuseMoves = false;
  /** Tests: a move stops half way for this reason (the copy made, the original kept). */
  halfDone: EventHalfDone | null = null;
  /** Moves that ended half done, per owner (as the engine's `calendar_transfers`). */
  readonly openMoves: { owner: string; t: OpenTransferWire }[] = [];
  private nextMove = 1;
  /**
   * Round three: the first calendar sync also finds the event of the "Updated" invitation,
   * and the fake mailbox gets the invitation messages (development and tests).
   */
  withInvitations = false;
  /** Round three: the answers, cancellations and declines that went out (tests). */
  readonly sent: FakeSent[] = [];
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
      // Round three: the invited people (never you, the organizer).
      attendees: this.attendeesOf(of, e),
    };
  }

  /** The addresses of the people invited to `e` (a changed day: as its series). */
  private attendeesOf(of: CalendarOf, e: FakeEvent): string[] {
    const x = e.attendees ? e : e.seriesOf ? of.events.find((s) => s.id === e.seriesOf) : e;
    return (x?.attendees ?? []).filter((a) => !a.you && a.address).map((a) => a.address ?? "");
  }

  private notEditableOf(of: CalendarOf, e: FakeEvent): EventNotEditable | null {
    const cal = of.calendars.find((c) => c.id === e.calendarId);
    if (cal?.readOnly) return "read_only_calendar";
    // Round three: only meetings organized by someone else cannot be changed here.
    if (this.roleOf(of, e) === "attendee") return "meeting";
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
    // Round three: "This Event Only" keeps the series' attendees; more than 100 are kept as
    // they are.
    if (scope === "occurrence" || this.attendeesOf(of, e).length > 100) locked.push("attendees");
    const fields = this.fieldsOf(of, e, n ?? e.day, occurrence);
    return {
      eventId: e.id,
      seriesEventId: e.seriesOf ?? null,
      calendarId: e.calendarId,
      accountId: cal?.accountId ?? "",
      calendarName: cal?.name ?? "",
      scope,
      occurrence: occurrence ? frameOf(atMinute(addDays(of.monday, n), e.startMin)) : null,
      revision: `"${String(e.rev ?? 1)}"`,
      editable: why === null,
      notEditable: why,
      reason: why === null ? null : `${NOT_EDITABLE[why]}.`,
      fields,
      locked,
      changedDays:
        scope === "series" ? (e.changedDays ?? []).map((d) => dateKey(addDays(of.monday, d))) : [],
      removedDays: scope === "series" ? (e.exceptions?.length ?? 0) : 0,
      // As the engine: something can be sent when there are attendees or some can be added.
      sendsUpdates: fields.attendees.length > 0 || !locked.includes("attendees"),
    };
  }

  /**
   * The day (after the Monday) of occurrence `occ` (its planned start, frame seconds) of the
   * series `e`.
   */
  private dayOfOccurrence(of: CalendarOf, e: FakeEvent, occ: number): number | null {
    if (!e.rule && !e.weekdays) return null;
    const at = fromFrame(occ);
    const local = new Date(at * 1000);
    const day = new Date(local.getFullYear(), local.getMonth(), local.getDate()).getTime() / 1000;
    const n = Math.round((day - of.monday) / 86_400);
    if (!this.occursOn(of, e, n, day)) return null;
    return this.timesOn(e, day).start === at ? n : null;
  }

  /** Writes `f` onto `e` (times, rule and the rest). */
  private apply(of: CalendarOf, e: FakeEvent, f: EventFieldsWire, series: boolean): void {
    e.summary = f.summary;
    e.location = f.location;
    e.description = f.description;
    e.free = f.free;
    e.reminder = f.reminder;
    // Round three: the attendees (each keeps their answer); you become the organizer.
    const wanted = f.attendees;
    if (series || !e.seriesOf) {
      const before = e.attendees ?? [];
      const others = wanted.map(
        (address) =>
          before.find((a) => !a.you && a.address?.toLowerCase() === address.toLowerCase()) ??
          person(address, null, "needs_action"),
      );
      const mine = before.filter((a) => a.you);
      if (others.length > 0 || before.length > 0) e.attendees = [...mine, ...others];
      if (others.length === 0 && mine.length === 0) delete e.attendees;
      if (others.length > 0 && !e.organizer) e.organizer = person(of.owner, null, null, true);
    }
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
    owner = "",
  ): Answer | null {
    const out: { field: string; code: string; message: string }[] = [];
    // Round three: the attendees (each address once, never you, at most 100).
    const attendees = f.attendees;
    const attendeesSame =
      base !== null &&
      JSON.stringify(base.attendees.map((a) => a.toLowerCase())) ===
        JSON.stringify(attendees.map((a) => a.toLowerCase()));
    if (stored && base && !attendeesSame && stored.locked.includes("attendees"))
      out.push({
        field: "attendees",
        code: "not_editable",
        message: "WeMailIt cannot change the attendees of this event.",
      });
    else if (!attendeesSame) {
      const seen = new Set<string>();
      for (const a of attendees) {
        const key = a.toLowerCase();
        if (!isAddress(a))
          out.push({
            field: "attendees",
            code: "invalid_address",
            message: `${a} is not an email address.`,
          });
        else if (seen.has(key))
          out.push({
            field: "attendees",
            code: "duplicate",
            message: `${a} is in the list twice.`,
          });
        else if (key === owner.toLowerCase())
          out.push({
            field: "attendees",
            code: "own_address",
            message: `${a} is your own address: you are the organizer.`,
          });
        seen.add(key);
      }
      if (attendees.length > 100)
        out.push({
          field: "attendees",
          code: "too_many",
          message: "Invite at most 100 people to one event.",
        });
    }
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

  /** Tests: the next subscription refreshes fail with this (null: they work). */
  feedFails: FeedProblem | null = null;

  /**
   * Tests: an import batch adds this many events, then the mail server fails for the next
   * one and the batch stops there (the rest are `not_tried`); null: it does not fail.
   */
  importFailsAfter: number | null = null;
  /** Export As Calendar File: the next export is over 16 MB (`413`), once. */
  exportTooLargeNext = false;
  /** Calendar files read for an import, by token. */
  private readonly imports = new Map<string, FakeImport>();
  private nextSub = 1;
  private nextImport = 1;

  /** The fictional holidays every subscribed address "answers" with. */
  private feedEvents(calendarId: string): FakeEvent[] {
    const base = { location: "", description: "", status: "confirmed" as const, free: true };
    return [
      ["St Andrew's Day", 3],
      ["Christmas Day", 24],
      ["Boxing Day", 25],
    ].map(([summary, day], i) => ({
      ...base,
      id: `e${String(this.nextEvent++)}`,
      uid: `holiday-${String(i + 1)}`,
      calendarId,
      summary: summary as string,
      day: day as number,
      startMin: 0,
      endMin: 0,
      allDayDays: 1,
      rev: 1,
    }));
  }

  /** An event of a file, placed as the fake keeps times (local, around the Monday). */
  private placed(of: CalendarOf, calendarId: string, f: FileEvent): FakeEvent {
    const local = (t: number): Date => new Date(t * 1000);
    const dayOf = (d: Date): number => {
      const midnight = new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime() / 1000;
      return Math.round((midnight - of.monday) / 86_400);
    };
    const base = { location: f.location, description: "", status: "confirmed" as const };
    if (f.allDay && f.startDate) {
      const [y, m, d] = f.startDate.split("-").map(Number);
      const day = dayOf(new Date(y ?? 1970, (m ?? 1) - 1, d ?? 1));
      return {
        ...base,
        id: `e${String(this.nextEvent++)}`,
        uid: f.uid,
        calendarId,
        summary: f.summary,
        free: true,
        day,
        startMin: 0,
        endMin: 0,
        allDayDays: 1,
        rev: 1,
      };
    }
    const start = local(f.start);
    const minutes = (d: Date) => d.getHours() * 60 + d.getMinutes();
    const startMin = minutes(start);
    const end = f.end !== null && f.end > f.start ? local(f.end) : null;
    const endMin =
      end && dayOf(end) === dayOf(start) ? Math.max(minutes(end), startMin + 15) : startMin + 60;
    return {
      ...base,
      id: `e${String(this.nextEvent++)}`,
      uid: f.uid,
      calendarId,
      summary: f.summary,
      free: false,
      day: dayOf(start),
      startMin,
      endMin: Math.min(endMin, 24 * 60),
      rev: 1,
    };
  }

  /**
   * Export As Calendar File, as the server: every event of `cal`, or those with a day
   * between `from` and `to` (a series whole); a subscription is refused; one `VCALENDAR`.
   */
  private exportFile(
    of: CalendarOf,
    cal: CalendarWire,
    record: Record<string, unknown> | null,
  ): Answer {
    if (!record || Array.isArray(record))
      return err(400, "invalid_body", "The request body could not be read.");
    const known = ["from", "to", "timeZone"];
    if (Object.keys(record).some((k) => !known.includes(k)))
      return err(400, "invalid_body", "The request body could not be read.");
    const { from, to, timeZone } = record;
    const given = [from, to, timeZone].filter((v) => v !== undefined).length;
    let window: { start: number; end: number } | null = null;
    if (given !== 0) {
      const day = /^\d{4}-\d{2}-\d{2}$/;
      if (typeof from !== "string" || !day.test(from))
        return fields("from", "invalid", "Give the first day as YYYY-MM-DD.");
      const toProblem =
        "Give the last day as YYYY-MM-DD, on or after the first and at most 10 years later.";
      if (typeof to !== "string" || !day.test(to) || to < from)
        return fields("to", "invalid", toProblem);
      if (Number(to.slice(0, 4)) - Number(from.slice(0, 4)) > 10)
        return fields("to", "invalid", toProblem);
      if (typeof timeZone !== "string" || timeZone.trim() === "")
        return fields("timeZone", "invalid", "Give an IANA time zone, such as Europe/Berlin.");
      const local = (d: string) => {
        const [y, m, dd] = d.split("-").map(Number);
        return new Date(y ?? 1970, (m ?? 1) - 1, dd ?? 1).getTime() / 1000;
      };
      window = { start: local(from), end: local(to) + 86_400 };
    }
    if (cal.subscription)
      return err(
        422,
        "mail_action_refused",
        "A subscribed calendar is not exported: the site it comes from publishes its own calendar file.",
      );
    if (this.exportTooLargeNext) {
      this.exportTooLargeNext = false;
      return err(
        413,
        "payload_too_large",
        "These events are more than WeMailIt exports at once (16 MB). Choose fewer dates and export again.",
      );
    }
    const at = (e: FakeEvent, minutes: number) => of.monday + e.day * 86_400 + minutes * 60;
    const stamp = (unix: number) =>
      new Date(unix * 1000)
        .toISOString()
        .replace(/[-:]/g, "")
        .replace(/\.\d{3}/, "");
    const text = (s: string) =>
      s
        .replace(/\\/g, "\\\\")
        .replace(/[;,]/g, (c) => `\\${c}`)
        .replace(/\r?\n/g, "\\n");
    const chosen = of.events.filter((e) => {
      if (e.calendarId !== cal.id || e.seriesOf) return false;
      if (!window) return true;
      const start = at(e, e.startMin);
      // A series: whole when it has begun by the last day (the fake keeps it simple).
      if (e.weekdays || e.rule) return start < window.end;
      const end = e.allDayDays ? start + e.allDayDays * 86_400 : at(e, e.endMin);
      return start < window.end && end > window.start;
    });
    const name =
      (cal.name.replace(/[\\/:*?"<>|]/g, "_").trim() || "calendar") +
      (window && typeof from === "string" && typeof to === "string" ? ` ${from} to ${to}` : "");
    if (chosen.length === 0) return ok({ fileName: `${name}.ics`, ics: "", count: 0, skipped: 0 });
    const lines = ["BEGIN:VCALENDAR", "VERSION:2.0", "PRODID:-//WeMailIt//WeMailIt Calendar//EN"];
    lines.push("CALSCALE:GREGORIAN", `X-WR-CALNAME:${text(cal.name)}`);
    for (const e of chosen) {
      lines.push(
        "BEGIN:VEVENT",
        `UID:${e.uid ?? `fake-${e.id}`}`,
        `DTSTAMP:${stamp(of.monday)}`,
        `DTSTART:${stamp(at(e, e.startMin))}`,
        `DTEND:${stamp(at(e, e.endMin))}`,
        `SUMMARY:${text(e.summary)}`,
      );
      if (e.location) lines.push(`LOCATION:${text(e.location)}`);
      for (const p of e.attendees ?? []) lines.push(`ATTENDEE:mailto:${p.address ?? ""}`);
      lines.push("END:VEVENT");
    }
    lines.push("END:VCALENDAR");
    return ok({
      fileName: `${name}.ics`,
      ics: `${lines.join("\r\n")}\r\n`,
      count: chosen.length,
      skipped: 0,
    });
  }

  private importView(of: CalendarOf, imp: FakeImport, calendarId: string) {
    const there = new Set(
      of.events.filter((e) => e.calendarId === calendarId && e.uid).map((e) => e.uid),
    );
    const events: ImportEventWire[] = imp.events.map((e) => ({
      uid: e.uid,
      summary: e.summary,
      location: e.location,
      start: e.start,
      end: e.end ?? e.start,
      allDay: e.allDay,
      startDate: e.startDate,
      repeats: e.repeats,
      people: e.people,
      state: there.has(e.uid) ? "already_there" : "new",
    }));
    return { token: imp.token, fileName: imp.fileName, calendarId, events, leftOut: 0 };
  }

  /**
   * Subscribed calendars and calendar files, as the server: the ids first (404), then the
   * body. Nothing is ever fetched: an address that passes the checks "answers" with
   * fictional holidays; a host with "unreachable" in it does not answer.
   */
  private subscribeRoute(
    of: CalendarOf,
    method: string,
    parts: string[],
    body: unknown,
    accountId: string | null,
  ): Answer | null {
    const notFound = err(404, "not_found", "Not found.");
    const badBody = err(400, "invalid_body", "The request body could not be read.");
    const record =
      body !== null && typeof body === "object" ? (body as Record<string, unknown>) : null;
    const now = this.clock();
    const refreshes = ["six_hours", "daily", "weekly"];
    const nameProblem = (name: unknown): Answer | null => {
      if (name === undefined || name === null) return null;
      if (typeof name !== "string") return badBody;
      if (Array.from(name).length > 80)
        return fields("name", "too_long", "Use at most 80 characters.");
      if (/[\p{Cc}]/u.test(name))
        return fields("name", "control_characters", "Use one line of text.");
      return null;
    };
    const refreshProblem = (refresh: unknown): Answer | null =>
      refresh === undefined || refresh === null || refreshes.includes(refresh as string)
        ? null
        : fields("refresh", "invalid", "Choose every 6 hours, every day or every week.");
    const subscription = (id: string | undefined) =>
      of.calendars.find((c) => c.id === id && c.subscription);
    const path = `${method} ${parts.join("/")}`;

    if (parts[0] === "accounts" && parts[3] === "subscriptions" && parts.length === 4) {
      if (method !== "POST") return null;
      if (accountId === null || parts[1] !== accountId) return notFound;
      if (!record || typeof record.address !== "string") return badBody;
      const address = record.address.trim();
      if (address === "") return fields("address", "required", "Enter the calendar's address.");
      if (address.length > 2048)
        return fields("address", "too_long", "Use at most 2,048 characters.");
      const bad = nameProblem(record.name) ?? refreshProblem(record.refresh);
      if (bad) return bad;
      const checked = feedAddress(address);
      const refused = (problem: FeedProblem) =>
        ok({ outcome: "refused", calendar: null, problem, message: FEED_REASONS[problem] });
      if ("problem" in checked) return refused(checked.problem);
      const host = checked.url.hostname;
      if (host.includes("unreachable")) return refused("unreachable");
      const mine = of.calendars.filter((c) => c.subscription).length;
      // Removed ones count until they are forgotten (30 days).
      const kept = of.removedSubs.filter((r) => r.removedAt > now - 30 * 86_400).length;
      if (mine + kept >= 20)
        return err(
          422,
          "mail_action_refused",
          "This account has 20 subscribed calendars, the most it can have. Remove one first.",
        );
      const asked = typeof record.name === "string" ? record.name.trim() : "";
      const cal: CalendarWire = {
        id: `s${String(this.nextSub++)}`,
        accountId,
        name: asked === "" ? "UK Holidays" : asked,
        colorIndex: 3,
        serverColor: null,
        readOnly: true,
        shown: true,
        events: 0,
        lastSyncedAt: now,
        subscription: {
          host,
          refresh: (record.refresh as SubscriptionRefresh | undefined) ?? "daily",
          fetchedAt: now,
          failingSince: null,
          problem: null,
          problemMessage: null,
          leftOut: 0,
        },
      };
      of.calendars.push(cal);
      of.events.push(...this.feedEvents(cal.id));
      this.recount(of);
      return ok({ outcome: "subscribed", calendar: { ...cal }, problem: null, message: null });
    }
    if (path === "GET calendars/subscriptions/removed")
      return ok({
        subscriptions: of.removedSubs
          .filter((r) => r.removedAt > now - 30 * 86_400)
          .map((r) => ({
            id: r.calendar.id,
            accountId: r.calendar.accountId,
            name: r.calendar.name,
            host: r.calendar.subscription?.host ?? "",
            events: r.events.length,
            removedAt: r.removedAt,
          }))
          .reverse(),
      });
    if (parts[0] === "calendars" && parts[2] === "subscription") {
      if (method === "POST" && parts[3] === "restore" && parts.length === 4) {
        const at = of.removedSubs.findIndex((r) => r.calendar.id === parts[1]);
        const r = of.removedSubs[at];
        if (!r) return notFound;
        of.removedSubs.splice(at, 1);
        of.calendars.push(r.calendar);
        of.events.push(...r.events);
        this.recount(of);
        return ok({ ...r.calendar });
      }
      const cal = subscription(parts[1]);
      if (!cal?.subscription) return notFound;
      if (method === "POST" && parts[3] === "refresh" && parts.length === 4) {
        const fails =
          this.feedFails ?? (cal.subscription.host.includes("unreachable") ? "unreachable" : null);
        if (fails) {
          cal.subscription = {
            ...cal.subscription,
            failingSince: cal.subscription.failingSince ?? now,
            problem: fails,
            problemMessage: FEED_REASONS[fails],
          };
          return ok({ calendar: { ...cal }, problem: fails, message: FEED_REASONS[fails] });
        }
        cal.subscription = {
          ...cal.subscription,
          fetchedAt: now,
          failingSince: null,
          problem: null,
          problemMessage: null,
        };
        cal.lastSyncedAt = now;
        return ok({ calendar: { ...cal }, problem: null, message: null });
      }
      if (parts.length !== 3) return null;
      if (method === "PUT") {
        if (!record) return badBody;
        const bad = nameProblem(record.name) ?? refreshProblem(record.refresh);
        if (bad) return bad;
        if (typeof record.name === "string") {
          if (record.name.trim() === "") return fields("name", "required", "Enter a name.");
          cal.name = record.name.trim();
        }
        if (typeof record.refresh === "string")
          cal.subscription = {
            ...cal.subscription,
            refresh: record.refresh as SubscriptionRefresh,
          };
        return ok({ ...cal });
      }
      if (method === "DELETE") {
        of.calendars = of.calendars.filter((c) => c !== cal);
        const kept = of.events.filter((e) => e.calendarId === cal.id);
        of.events = of.events.filter((e) => e.calendarId !== cal.id);
        of.removedSubs.push({ calendar: cal, events: kept, removedAt: now });
        this.recount(of);
        return { status: 204 };
      }
      return null;
    }
    if (
      method === "POST" &&
      parts[0] === "calendars" &&
      parts[2] === "export" &&
      parts.length === 3
    ) {
      const cal = of.calendars.find((c) => c.id === parts[1] && c.shown);
      if (!cal) return notFound;
      return this.exportFile(of, cal, record);
    }
    if (
      method === "POST" &&
      parts[0] === "calendars" &&
      parts[2] === "import" &&
      parts.length === 3
    ) {
      const cal = of.calendars.find((c) => c.id === parts[1]);
      if (!cal) return notFound;
      if (cal.readOnly)
        return err(
          422,
          "mail_action_refused",
          "The calendar you chose is read-only for this account, so nothing can be added to it. Choose another calendar.",
        );
      const text = record && typeof record.calendarFile === "string" ? record.calendarFile : null;
      if (text === null)
        return err(415, "unsupported_media_type", "Send the file as text/calendar.");
      if (new TextEncoder().encode(text).length > FILE_LIMITS.bytes)
        return err(413, "payload_too_large", "The file is larger than 5 MB.");
      const read = readFile(text);
      if ("problem" in read) return err(422, "mail_action_refused", FILE_REASONS[read.problem]);
      // At most two files per person (the oldest is dropped).
      const mine = [...this.imports.values()].filter((i) => i.owner === of.owner);
      if (mine.length >= 2 && mine[0]) this.imports.delete(mine[0].token);
      const imp: FakeImport = {
        owner: of.owner,
        token: `import${String(this.nextImport++).padStart(26, "0")}`,
        fileName: shownFileName(typeof record?.fileName === "string" ? record.fileName : ""),
        events: read.events,
        readAt: now,
      };
      this.imports.set(imp.token, imp);
      return ok(this.importView(of, imp, cal.id));
    }
    if (parts[0] === "calendars" && parts[1] === "imports" && parts.length >= 3) {
      const token = decodeURIComponent(parts[2] ?? "");
      const found = this.imports.get(token);
      const imp = found && found.owner === of.owner && found.readAt > now - 30 * 60 ? found : null;
      if (method === "DELETE" && parts.length === 3) {
        if (!imp) return notFound;
        this.imports.delete(token);
        return { status: 204 };
      }
      if (method !== "POST" || parts.length !== 4) return null;
      if (!record || typeof record.calendarId !== "string") return badBody;
      const cal = of.calendars.find((c) => c.id === record.calendarId);
      if (!cal) return notFound;
      if (parts[3] === "events") {
        const uids = record.uids;
        if (!Array.isArray(uids) || !uids.every((u) => typeof u === "string")) return badBody;
        if (uids.length === 0 || uids.length > 50)
          return fields("uids", "too_many", "Choose 1 to 50 events.");
        if (cal.readOnly)
          return err(
            422,
            "mail_action_refused",
            "The calendar you chose is read-only for this account, so nothing can be added to it. Choose another calendar.",
          );
        if (!imp) return notFound;
        if (this.failWrites !== null) return this.writeFailure();
        // As the engine: the batch stops at the first failure; the rest are not tried.
        let problem: string | null = null;
        let added = 0;
        const results = uids.map((uid) => {
          if (problem !== null) return { uid, result: "not_tried" };
          const f = imp.events.find((e) => e.uid === uid);
          if (!f) return { uid, result: "unreadable" };
          if (of.events.some((e) => e.calendarId === cal.id && e.uid === uid))
            return { uid, result: "already_there" };
          if (this.importFailsAfter !== null && added >= this.importFailsAfter) {
            problem = "The mail server did not answer. Try again in a moment.";
            return { uid, result: "failed" };
          }
          of.events.push(this.placed(of, cal.id, f));
          added += 1;
          return { uid, result: "added" };
        });
        this.recount(of);
        return ok({ results, problem });
      }
      if (parts[3] === "preview") {
        if (cal.readOnly)
          return err(
            422,
            "mail_action_refused",
            "The calendar you chose is read-only for this account, so nothing can be added to it. Choose another calendar.",
          );
        if (!imp) return notFound;
        return ok(this.importView(of, imp, cal.id));
      }
      return null;
    }
    return null;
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
    if (path === "GET calendars/transfers")
      return ok({
        transfers: this.openMoves.filter((m) => m.owner === of.owner).map((m) => ({ ...m.t })),
      });
    const resolving = /^POST calendars\/transfers\/([^/]+)$/.exec(path);
    if (resolving) {
      const at = this.openMoves.findIndex(
        (m) => m.owner === of.owner && m.t.id === decodeURIComponent(resolving[1] ?? ""),
      );
      const open = this.openMoves[at];
      if (!open) return notFound;
      const choice = record?.choice;
      if (choice !== "check" && choice !== "remove_original" && choice !== "keep_both")
        return fields("choice", "invalid", "Choose check, remove_original or keep_both.");
      // The copy of a split series goes once the original is there (whole or ended); when
      // the original is gone it stays under Recently Deleted to put back.
      const dropCopy = () => {
        const copy = open.t.deletedId;
        if (copy && open.t.originalEventId !== null)
          of.deleted = of.deleted.filter((d) => d.id !== copy);
      };
      if (choice === "check") return ok({ outcome: "open", transfer: { ...open.t } });
      if (choice === "keep_both") {
        dropCopy();
        this.openMoves.splice(at, 1);
        return ok({ outcome: "closed", transfer: null });
      }
      if (!open.t.canRemove) return ok({ outcome: "open", transfer: { ...open.t } });
      const original = open.t.originalEventId;
      const series = of.events.find((x) => x.id === original);
      if (typeof open.t.splitAt === "number") {
        // Finish The Split: the original ends before the day it was split at.
        if (series) this.endBefore(of, series, this.dayOfStart(of, open.t.splitAt));
        dropCopy();
      } else of.events = of.events.filter((x) => x.id !== original && x.seriesOf !== original);
      this.recount(of);
      this.openMoves.splice(at, 1);
      return ok({ outcome: "moved", transfer: null });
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
      if (record?.inviteAgain !== undefined && typeof record.inviteAgain !== "boolean")
        return badBody;
      // Meetings D6: your meeting with people is put back only with Put Back And Invite Again.
      if (
        record?.inviteAgain !== true &&
        ids.some((id) => {
          const d = of.deleted.find((x) => x.id === id);
          return d !== undefined && this.meetingFacts(of, d.event).people > 0;
        })
      )
        return fields(
          "inviteAgain",
          "invalid",
          "Putting back a meeting with people invites them again; confirm with Put Back And Invite Again.",
        );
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
      const raw = record?.fields as EventFieldsWire | undefined;
      if (!isFields(raw)) return badBody;
      const f = withAttendees(raw);
      if (cal.readOnly) return this.refusal("read_only_calendar");
      const problem = this.problems(f, null, null, of.owner);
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
      const next = withAttendees(change.fields);
      const base = withAttendees(change.base);
      const problem = this.problems(next, base, stored, of.owner);
      if (problem) return problem;
      if (!stored.fields || !sameFields(base, stored.fields))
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
        this.apply(of, own, next, false);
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
      this.apply(of, e, next, stored.scope === "series");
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
      const req = record as {
        occurrence?: unknown;
        series?: unknown;
        revision?: unknown;
        tell?: unknown;
      } | null;
      if (
        !req ||
        typeof req.series !== "boolean" ||
        typeof req.revision !== "string" ||
        (req.tell !== undefined && typeof req.tell !== "boolean") ||
        (req.occurrence !== undefined &&
          req.occurrence !== null &&
          typeof req.occurrence !== "number")
      )
        return badBody;
      const tell = req.tell !== false;
      if (req.revision === "" || req.revision.length > 1024)
        return fields("revision", "revision", "Open the event again, then save.");
      const why = this.notEditableOf(of, e);
      // Round three: an invitation and a cancelled event can be deleted (not changed).
      if (why && why !== "meeting" && why !== "cancelled") return this.refusal(why);
      const occ = typeof req.occurrence === "number" ? req.occurrence : null;
      const n = occ === null ? null : this.dayOfOccurrence(of, e, occ);
      const role = this.roleOf(of, e);
      const cancelled = e.status === "cancelled";
      if (
        why === "meeting" &&
        !cancelled &&
        (occ !== null || (!req.series && (e.rule !== undefined || e.seriesOf !== undefined)))
      )
        return err(
          422,
          "mail_action_refused",
          "An invitation is deleted as a whole: one day of someone else's series cannot be deleted here. Nothing was changed.",
        );
      if (occ !== null && n === null) return this.refusal("not_an_occurrence");
      const oneDay = !req.series && (n !== null || e.seriesOf !== undefined);
      if (role === "organizer" && !cancelled && oneDay && !tell)
        return fields(
          "tell",
          "required",
          "The attendees are told when one day of a meeting is deleted.",
        );
      if (this.changedElsewhere.delete(e.id)) e.rev = (e.rev ?? 1) + 1;
      if (req.revision !== `"${String(e.rev ?? 1)}"`)
        return ok({ outcome: "changed", deletedId: null, current: this.editorOf(of, e, n) });
      if (this.failWrites !== null) return this.writeFailure();
      // Who is told (a cancelled event: nobody).
      if (!cancelled && tell && role === "organizer")
        this.sent.push({
          kind: "cancellation",
          eventId: e.id,
          by: "server",
          to: this.attendeesOf(of, e),
        });
      if (!cancelled && tell && role === "attendee")
        this.sent.push({
          kind: "decline",
          eventId: e.id,
          answer: "declined",
          by: e.repliesBy ?? "server",
          to: [e.organizer?.address ?? ""],
        });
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
    if (method === "POST" && parts.length === 4 && parts[3] === "transfer")
      return e ? this.transfer(of, e, record) : notFound;
    if (method === "POST" && parts.length === 4 && parts[3] === "split")
      return e ? this.split(of, e, record) : notFound;
    if (method === "POST" && parts.length === 4 && parts[3] === "answer") {
      // Round three: answering an invitation in the calendar. The event first.
      if (!e) return notFound;
      const req = record;
      const known = ["answer", "revision", "sendReply", "answerAsSelf"];
      if (
        !req ||
        Object.keys(req).some((k) => !known.includes(k)) ||
        typeof req.answer !== "string" ||
        typeof req.revision !== "string" ||
        (req.sendReply !== undefined && typeof req.sendReply !== "boolean") ||
        (req.answerAsSelf !== undefined && typeof req.answerAsSelf !== "boolean")
      )
        return badBody;
      // Another answer than the three: 422 on `answer`, before anything else (as the server).
      if (!["accepted", "tentative", "declined"].includes(req.answer))
        return fields("answer", "invalid", "Answer accepted, tentative or declined.");
      const cal = of.calendars.find((c) => c.id === e.calendarId);
      if (this.roleOf(of, e) !== "attendee")
        return err(
          422,
          "mail_action_refused",
          "This event is not an invitation to you, so there is nothing to answer. Nothing was sent.",
        );
      if (e.status === "cancelled")
        return err(
          422,
          "mail_action_refused",
          "The organizer cancelled this event, so it cannot be answered. Nothing was sent.",
        );
      if (cal?.readOnly) return this.refusal("read_only_calendar");
      if (req.revision === "" || req.revision.length > 1024)
        return fields("revision", "revision", "Open the event again, then answer.");
      // Meetings D3: not named among the people, answering as your address is a choice.
      if (this.yourAnswer(of, e) === null && req.answerAsSelf !== true)
        return fields(
          "answerAsSelf",
          "invalid",
          "Your address is not among the people invited. Choose Answer As to answer as your own address.",
        );
      if (this.changedElsewhere.delete(e.id)) e.rev = (e.rev ?? 1) + 1;
      if (req.revision !== `"${String(e.rev ?? 1)}"`)
        return ok({
          outcome: "changed",
          reply: "not_sent",
          replyError: null,
          sent: false,
          eventId: null,
        });
      if (this.failWrites !== null) return this.writeFailure();
      const sendReply = req.sendReply !== false;
      this.setYourAnswer(of, e, req.answer as "accepted" | "tentative" | "declined");
      if (sendReply)
        this.sent.push({
          kind: "answer",
          eventId: e.id,
          answer: req.answer,
          by: e.repliesBy ?? "server",
          to: [e.organizer?.address ?? ""],
        });
      const by = e.repliesBy ?? "server";
      return ok({
        outcome: "saved",
        reply: !sendReply ? "not_sent" : by === "server" ? "by_server" : "sent",
        replyError: null,
        sent: sendReply,
        eventId: e.id,
      });
    }
    return null;
  }

  // ---------------------------------------------------------------------- round three

  /** Tests: whether the person's own mail server verified the sender of `messageId`. */
  setSenderVerified(owner: string, messageId: string, verified: boolean): void {
    const inv = this.of(owner).invitations.get(messageId);
    if (inv) inv.verified = verified;
  }

  /** Tests: makes the mail `messageId` about one day of its series (Meetings D2). */
  setAboutOneDay(owner: string, messageId: string, replyBy: "server" | "wemailit"): void {
    const inv = this.of(owner).invitations.get(messageId);
    if (inv) {
      inv.occurrence = true;
      inv.replyBy = replyBy;
    }
  }

  /** Tests: makes the one-day mail `messageId` about that day and every day after it. */
  setRange(owner: string, messageId: string): void {
    const inv = this.of(owner).invitations.get(messageId);
    if (inv) inv.range = true;
  }

  /** Tests: the list address a mail not addressed to you came through. */
  setVia(owner: string, messageId: string, via: string): void {
    const inv = this.of(owner).invitations.get(messageId);
    if (inv) inv.via = via;
  }

  /** Round three: the person's messages carry the fictional invitations. */
  seedInvitations(owner: string): void {
    const of = this.of(owner);
    if (of.invitations.size > 0) return;
    for (const inv of fakeInvitations(owner)) of.invitations.set(inv.messageId, inv);
  }

  /** The card of `inv` as it reads now (`inJunk`: the message is in the Junk folder). */
  private invitationView(of: CalendarOf, inv: FakeInvitation, inJunk: boolean) {
    const dayStart = addDays(of.monday, inv.day);
    const start = atMinute(dayStart, inv.startMin);
    const end = atMinute(dayStart, inv.endMin);
    const ev = inv.eventId ? of.events.find((x) => x.id === inv.eventId) : undefined;
    const cal = ev ? of.calendars.find((c) => c.id === ev.calendarId) : undefined;
    const kind =
      inv.method === "reply"
        ? "reply"
        : inv.method === "cancel"
          ? "cancel"
          : !ev
            ? "new"
            : inv.occurrence && inv.dayDone
              ? "current"
              : inv.version > (ev.inviteVersion ?? 1)
                ? "update"
                : "current";
    // Older than the copy: changed since; shown as `current`, nothing offered (as the engine).
    const outdated = inv.method === "request" && !!ev && inv.version < (ev.inviteVersion ?? 1);
    const senderVerified = inv.verified !== false;
    // An answer comes from the attendee who answered; the rest from the organizer.
    const expected = kind === "reply" ? (inv.reply?.address ?? "") : inv.organizer.address;
    const senderMatches = inv.sender.toLowerCase() === expected.toLowerCase();
    const readOnly = cal?.readOnly ?? false;
    const cancelled = ev?.status === "cancelled";
    let reason: string | null = null;
    const actions = { answer: false, update: false, remove: false, addOnly: false };
    if (inJunk)
      reason =
        "This message is in Junk. Answering would tell the sender that your address is read, so WeMailIt does not answer it here. Press Not Junk first if you trust it.";
    else if (!senderMatches)
      reason = `This invitation was sent by ${inv.sender}, not by the organizer (${inv.organizer.address}), so WeMailIt does not answer it or change your calendar.`;
    else if (inv.occurrence && inv.range)
      reason =
        "This is about this day and every day after it. WeMailIt changes one day only, so nothing is offered here; answer it in SOGo";
    else if (inv.ownCopy)
      reason =
        "This event is in your calendar as your own copy, added without answering. Nothing is sent for it";
    else if (inv.occurrence && kind !== "new") {
      // Meetings D2: one day of a series in your calendar.
      if (inv.dayDone && kind === "cancel")
        reason = "This day is no longer in your calendar, so there is nothing to remove";
      else if (readOnly) reason = "This calendar is read-only for this account.";
      else if (kind === "current")
        reason =
          "This is about one day of a series. Answering one day is not offered here yet; answer it in SOGo";
      else if (inv.replyBy !== "wemailit")
        reason =
          "Your calendar server updates this event itself; it shows the change after the next calendar sync";
      else if (kind === "cancel") actions.remove = true;
      else if (kind === "update") actions.update = true;
    } else if (outdated)
      reason =
        "This invitation is older than the event in your calendar: it was changed since. There is nothing to do here.";
    else if (kind === "new") {
      actions.answer = true;
      // Meetings D3: not addressed to you: Add To My Calendar Only first.
      actions.addOnly = inv.youAnswerAs !== null && inv.occurrence !== true;
    } else if (kind === "current") {
      if (readOnly) reason = "This calendar is read-only for this account.";
      else if (cancelled) reason = "The organizer cancelled this event.";
      else actions.answer = true;
    } else if (kind === "update") {
      if (readOnly) reason = "This calendar is read-only for this account.";
      else if (inv.replyBy !== "wemailit")
        reason = "Your calendar server updates this event itself. There is nothing to do here.";
      else actions.update = true;
    } else if (kind === "cancel") {
      if (!ev) reason = "This event is not in your calendar, so there is nothing to remove.";
      else if (readOnly) reason = "This calendar is read-only for this account.";
      else actions.remove = true;
    }
    const yourAnswer = kind === "reply" || !ev ? null : this.yourAnswer(of, ev);
    const evStart = ev ? this.timesOn(ev, addDays(of.monday, ev.day)) : null;
    const others = (ev?.attendees ?? []).filter((a) => !a.you);
    const reply =
      kind === "reply" && inv.reply
        ? {
            name: inv.reply.name,
            address: inv.reply.address,
            answer: inv.reply.answer,
            recorded: others.some(
              (a) =>
                a.address?.toLowerCase() === inv.reply?.address.toLowerCase() &&
                a.status === inv.reply?.answer,
            ),
            tally: {
              accepted: others.filter((a) => a.status === "accepted").length,
              tentative: others.filter((a) => a.status === "tentative").length,
              declined: others.filter((a) => a.status === "declined").length,
              waiting: others.filter(
                (a) => !a.status || a.status === "needs_action" || a.status === "delegated",
              ).length,
            },
          }
        : null;
    const conflicts = this.range(of, start, end)
      .filter((o) => o.eventId !== inv.eventId && !o.free && o.status !== "cancelled")
      .slice(0, 3)
      .map((o) => ({
        eventId: o.eventId,
        summary: o.summary,
        start: o.start,
        end: o.end,
        allDay: o.allDay,
        startDate: o.startDate ?? null,
        endDate: o.endDate ?? null,
      }));
    const accountId = of.calendars[0]?.accountId ?? "a1";
    return {
      messageId: inv.messageId,
      accountId,
      method: inv.method,
      kind,
      junk: inJunk,
      summary: inv.summary,
      location: inv.location,
      start,
      end,
      allDay: false,
      startDate: null,
      endDate: null,
      timeZone: inv.timeZone ?? null,
      repeats: false,
      occurrence: inv.occurrence ?? false,
      organizer: { name: inv.organizer.name, address: inv.organizer.address },
      senderAddress: inv.sender,
      senderMatches,
      senderVerified,
      outdated,
      timesKnown: true,
      attendeeCount: inv.attendeeCount,
      // As the engine: not once your copy names you (answered) or is your own copy.
      youAnswerAs: inv.ownCopy || (ev?.attendees ?? []).some((a) => a.you) ? null : inv.youAnswerAs,
      addressedToYou: inv.youAnswerAs === null,
      via: inv.youAnswerAs !== null && inv.method !== "reply" ? (inv.via ?? null) : null,
      yourAnswer,
      event: ev
        ? {
            eventId: ev.id,
            calendarId: ev.calendarId,
            calendarName: cal?.name ?? "",
            revision: `"${String(ev.rev ?? 1)}"`,
            cancelled,
            readOnly,
          }
        : null,
      changes:
        (kind === "update" || outdated) && ev && evStart
          ? {
              summary: ev.summary,
              location: ev.location,
              start: evStart.start,
              end: evStart.end,
              allDay: ev.allDayDays !== undefined,
              startDate: null,
              endDate: null,
              timeChanged: evStart.start !== start || evStart.end !== end,
            }
          : null,
      conflicts: kind === "reply" || kind === "cancel" ? [] : conflicts,
      reply,
      calendars:
        kind === "new"
          ? of.calendars
              // Only the mail's own account's shown, writable calendars.
              .filter((c) => !c.readOnly && c.shown && c.accountId === accountId)
              .map((c) => ({ id: c.id, name: c.name }))
          : [],
      replyBy: kind === "reply" || kind === "cancel" ? null : inv.replyBy,
      actions,
      reason: actions.answer || actions.update || actions.remove ? null : reason,
    };
  }

  /**
   * Round three: `/mail/messages/{id}/invitation[/action]` of `owner`. `exists`: the message
   * is the person's (checked after the throttle, before anything else); `inJunk`: it is in
   * the Junk folder now.
   */
  invitationRoute(
    method: string,
    action: string | null,
    messageId: string,
    exists: boolean,
    inJunk: boolean,
    body: unknown,
    owner: string,
  ): Answer {
    if (this.forbidden)
      return err(403, "forbidden", "Single sign-on sessions cannot open mail yet.");
    // 1. The throttle; 2. the message id.
    if (this.throttleNext > 0) {
      this.throttleNext -= 1;
      return err(429, "rate_limited", "Too many requests.", { retryAfterSeconds: 60 });
    }
    const notFound = err(404, "not_found", "Not found.");
    if (!exists) return notFound;
    const of = this.of(owner);
    const inv = of.invitations.get(messageId);
    if (method === "GET" && action === null)
      return ok({ invitation: inv ? this.invitationView(of, inv, inJunk) : null });
    if (
      method !== "POST" ||
      (action !== "answer" && action !== "update" && action !== "remove" && action !== "add")
    )
      return err(404, "not_found", "No such API endpoint");
    // 3. The body.
    const badBody = err(400, "invalid_body", "The request body could not be read.");
    const record =
      body !== null && typeof body === "object" && !Array.isArray(body)
        ? (body as Record<string, unknown>)
        : null;
    const known =
      action === "answer"
        ? ["answer", "sendReply", "comment", "calendarId", "revision", "answerAsSelf"]
        : action === "add"
          ? ["calendarId"]
          : ["revision", "confirmUnverified"];
    if (!record || Object.keys(record).some((k) => !known.includes(k))) return badBody;
    const optString = (v: unknown) => v === undefined || v === null || typeof v === "string";
    if (action === "answer") {
      if (
        typeof record.answer !== "string" ||
        (record.sendReply !== undefined && typeof record.sendReply !== "boolean") ||
        (record.comment !== undefined && typeof record.comment !== "string") ||
        !optString(record.calendarId) ||
        !optString(record.revision) ||
        (record.answerAsSelf !== undefined && typeof record.answerAsSelf !== "boolean")
      )
        return badBody;
      // Another answer than the three: 422 on `answer`, before the ids and refusals.
      if (!["accepted", "tentative", "declined"].includes(record.answer))
        return fields("answer", "invalid", "Answer accepted, tentative or declined.");
    } else if (action === "add") {
      if (typeof record.calendarId !== "string") return badBody;
    } else if (
      typeof record.revision !== "string" ||
      (record.confirmUnverified !== undefined && typeof record.confirmUnverified !== "boolean")
    )
      return badBody;
    // 4. Ids in the body.
    const calendarId = typeof record.calendarId === "string" ? record.calendarId : null;
    if (calendarId !== null && !of.calendars.some((c) => c.id === calendarId)) return notFound;
    // 5. Refusals.
    const refuse = (message: string) => err(422, "mail_action_refused", message);
    if (!inv) return refuse("This message carries no invitation WeMailIt can read.");
    const view = this.invitationView(of, inv, inJunk);
    if (view.junk) return refuse(view.reason ?? "This message is in Junk.");
    if (!view.senderMatches)
      return refuse(view.reason ?? "This invitation was not sent by its organizer.");
    const ev = inv.eventId ? of.events.find((x) => x.id === inv.eventId) : undefined;
    const fresh = () => this.invitationView(of, inv, inJunk);
    const quiet = { reply: "not_sent", replyError: null, added: false, sent: false };
    const changed = () =>
      ok({ outcome: "changed", ...quiet, eventId: null, deletedId: null, invitation: fresh() });
    // Update and Remove act on the mail: a sender not verified needs the person's say-so.
    const unconfirmed = () =>
      !view.senderVerified && record.confirmUnverified !== true
        ? fields(
            "confirmUnverified",
            "invalid",
            "The sender could not be verified. Confirm to go on.",
          )
        : null;
    if (action === "answer") {
      if (view.kind !== "new" && view.kind !== "current")
        return refuse(
          view.kind === "update"
            ? "Update your calendar first: the organizer changed this event. Nothing was sent."
            : "This message cannot be answered. Nothing was sent.",
        );
      if (!view.actions.answer)
        return refuse(view.reason ?? "This invitation cannot be answered here.");
      const answer = record.answer as "accepted" | "tentative" | "declined";
      // 6. Field problems.
      const sendReply = record.sendReply !== false;
      const comment = typeof record.comment === "string" ? record.comment : "";
      if (comment !== "" && (view.replyBy !== "wemailit" || !sendReply))
        return fields(
          "comment",
          "not_allowed",
          "A comment can only be added when WeMailIt sends your answer.",
        );
      if (Array.from(comment).length > 500)
        return fields("comment", "too_long", "Keep the comment to 500 characters.");
      if (hasControls(comment, true))
        return fields(
          "comment",
          "control_characters",
          "Remove the control characters (such as tabs) from the comment.",
        );
      // Meetings D3: not your address: answering as it is the person's deliberate choice.
      if (view.youAnswerAs !== null && record.answerAsSelf !== true)
        return fields(
          "answerAsSelf",
          "invalid",
          "Your address is not among the people invited. Choose Answer As to answer as your own address.",
        );
      const adds = view.kind === "new" && answer !== "declined";
      if (adds && calendarId === null)
        return fields("calendarId", "required", "Choose the calendar to add it to.");
      if (adds && !view.calendars.some((c) => c.id === calendarId))
        return fields("calendarId", "read_only", "Choose one of your calendars that can change.");
      // 7. The revision (`current` only).
      if (view.kind === "current" && ev) {
        if (this.changedElsewhere.delete(ev.id)) ev.rev = (ev.rev ?? 1) + 1;
        if (record.revision !== `"${String(ev.rev ?? 1)}"`) return changed();
      }
      // 8. The write.
      if (this.failWrites !== null) return this.writeFailure();
      const sent = () => {
        if (sendReply)
          this.sent.push({
            kind: "answer",
            eventId: inv.eventId,
            answer,
            by: view.replyBy ?? "server",
            to: [inv.organizer.address],
            ...(comment ? { comment } : {}),
          });
      };
      // A new one is answered by WeMailIt (there is no copy for the server to answer from).
      const reply = !sendReply
        ? "not_sent"
        : view.kind === "new" || view.replyBy !== "server"
          ? "sent"
          : "by_server";
      if (view.kind === "new" && !adds) {
        sent();
        // Declined with no answer sent: nothing added, nothing sent.
        return ok({
          outcome: sendReply ? "sent" : "not_added",
          reply,
          replyError: null,
          added: false,
          sent: sendReply,
          eventId: null,
          deletedId: null,
          invitation: fresh(),
        });
      }
      if (view.kind === "new") {
        const e: FakeEvent = {
          id: `e${String(this.nextEvent++)}`,
          calendarId: calendarId ?? "",
          summary: inv.summary,
          location: inv.location,
          description: "",
          status: "confirmed",
          free: false,
          day: inv.day,
          startMin: inv.startMin,
          endMin: inv.endMin,
          organizer: person(inv.organizer.address, inv.organizer.name, null),
          attendees: [person(of.owner, null, answer, true)],
          rev: 1,
          repliesBy: inv.replyBy,
          inviteVersion: inv.version,
        };
        of.events.push(e);
        inv.eventId = e.id;
        this.recount(of);
      } else if (ev) this.setYourAnswer(of, ev, answer);
      sent();
      return ok({
        outcome: "saved",
        reply,
        replyError: null,
        added: view.kind === "new",
        sent: sendReply,
        eventId: inv.eventId,
        deletedId: null,
        invitation: fresh(),
      });
    }
    if (action === "add") {
      // Add To My Calendar Only (Meetings D3): your own copy, without people; nothing sent.
      if (!view.actions.addOnly)
        return refuse(view.reason ?? "This invitation is addressed to you; answer it instead.");
      if (!view.calendars.some((c) => c.id === calendarId))
        return refuse(
          "Add it to one of your own calendars of the account the invitation came to. Nothing was changed.",
        );
      if (this.failWrites !== null) return this.writeFailure();
      const e: FakeEvent = {
        id: `e${String(this.nextEvent++)}`,
        calendarId: calendarId ?? "",
        summary: inv.summary,
        location: inv.location,
        description: "Added from an invitation without answering it.",
        status: "confirmed",
        free: false,
        day: inv.day,
        startMin: inv.startMin,
        endMin: inv.endMin,
        rev: 1,
      };
      // As the engine: the copy has its own UID (it names where it came from), so the mail
      // still reads as new; the copy is found as yours and nothing more is offered.
      of.events.push(e);
      inv.ownCopy = true;
      this.recount(of);
      return ok({
        outcome: "saved",
        ...quiet,
        added: true,
        eventId: e.id,
        deletedId: null,
        invitation: fresh(),
      });
    }
    if (action === "update") {
      if (view.kind !== "update" || !view.actions.update || !ev)
        return refuse(view.reason ?? "There is no newer version of this event to update to.");
      const confirm = unconfirmed();
      if (confirm) return confirm;
      if (this.changedElsewhere.delete(ev.id)) ev.rev = (ev.rev ?? 1) + 1;
      if (record.revision !== `"${String(ev.rev ?? 1)}"`) return changed();
      if (this.failWrites !== null) return this.writeFailure();
      if (inv.occurrence) {
        // Update This Day In My Calendar: that day only (the fake keeps no single days).
        inv.dayDone = true;
        ev.rev = (ev.rev ?? 1) + 1;
        return ok({
          outcome: "saved",
          ...quiet,
          eventId: ev.id,
          deletedId: null,
          invitation: fresh(),
        });
      }
      const timeChanged = view.changes?.timeChanged ?? false;
      ev.summary = inv.summary;
      ev.location = inv.location;
      ev.day = inv.day;
      ev.startMin = inv.startMin;
      ev.endMin = inv.endMin;
      ev.inviteVersion = inv.version;
      // A new time asks again: your earlier answer is reset.
      if (timeChanged) this.setYourAnswer(of, ev, "needs_action");
      else ev.rev = (ev.rev ?? 1) + 1;
      this.recount(of);
      return ok({
        outcome: "saved",
        ...quiet,
        eventId: ev.id,
        deletedId: null,
        invitation: fresh(),
      });
    }
    // Remove From Calendar (a cancellation): nobody is told.
    if (view.kind !== "cancel" || !view.actions.remove || !ev)
      return refuse(view.reason ?? "There is nothing to remove.");
    const confirm = unconfirmed();
    if (confirm) return confirm;
    if (this.changedElsewhere.delete(ev.id)) ev.rev = (ev.rev ?? 1) + 1;
    if (record.revision !== `"${String(ev.rev ?? 1)}"`) return changed();
    if (this.failWrites !== null) return this.writeFailure();
    if (inv.occurrence) {
      // Remove This Day From My Calendar (Meetings D2): that day is left out; nobody is told.
      // As the engine: the day is kept first, as your own copy without people, for 30 days
      // under Recently Deleted (no copy, no change); putting it back sends nothing.
      if (this.noDeletedCopy)
        return ok({
          outcome: "copy_not_kept",
          ...quiet,
          eventId: null,
          deletedId: null,
          invitation: fresh(),
        });
      const id = `d${String(this.nextDeleted++)}`;
      const day: FakeEvent = {
        id: `e${String(this.nextEvent++)}`,
        calendarId: ev.calendarId,
        summary: inv.summary,
        location: inv.location,
        description: ev.description,
        status: "confirmed",
        free: ev.free,
        day: inv.day,
        startMin: inv.startMin,
        endMin: inv.endMin,
        reminder: ev.reminder ?? null,
        rev: 1,
      };
      of.deleted.push({ id, event: day, deletedAt: this.clock() });
      inv.dayDone = true;
      if (ev.weekdays || ev.rule) ev.exceptions = [...(ev.exceptions ?? []), inv.day];
      ev.rev = (ev.rev ?? 1) + 1;
      this.recount(of);
      return ok({
        outcome: "saved",
        ...quiet,
        eventId: ev.id,
        deletedId: id,
        invitation: fresh(),
      });
    }
    if (this.noDeletedCopy)
      return ok({
        outcome: "copy_not_kept",
        ...quiet,
        eventId: null,
        deletedId: null,
        invitation: fresh(),
      });
    const id = `d${String(this.nextDeleted++)}`;
    of.deleted.push({ id, event: { ...ev }, deletedAt: this.clock() });
    of.events = of.events.filter((x) => x.id !== ev.id && x.seriesOf !== ev.id);
    this.recount(of);
    return ok({
      outcome: "deleted",
      ...quiet,
      eventId: null,
      deletedId: id,
      invitation: fresh(),
    });
  }

  /** Writes your answer into `e` (counts as a change of the event). */
  private setYourAnswer(
    of: CalendarOf,
    e: FakeEvent,
    answer: "accepted" | "tentative" | "declined" | "needs_action",
  ): void {
    const list = e.attendees ?? [];
    const me = list.find((a) => a.you);
    if (me) me.status = answer;
    else e.attendees = [...list, person(of.owner, null, answer, true)];
    e.rev = (e.rev ?? 1) + 1;
  }

  /**
   * POST calendars/events/{id}/transfer, as the server: the event first (404), then the body,
   * the other calendar (404 when not one of the person's shown calendars), the fields, then
   * the engine's refusals and outcomes (`calendar::transfer`).
   */
  private transfer(of: CalendarOf, e: FakeEvent, record: Record<string, unknown> | null): Answer {
    const known = ["calendarId", "mode", "revision"];
    if (
      !record ||
      Object.keys(record).some((k) => !known.includes(k)) ||
      typeof record.calendarId !== "string" ||
      typeof record.mode !== "string" ||
      !(
        record.revision === undefined ||
        record.revision === null ||
        typeof record.revision === "string"
      )
    )
      return err(400, "invalid_body", "The request body could not be read.");
    const to = of.calendars.find((c) => c.id === record.calendarId && c.shown);
    if (!to) return err(404, "not_found", "Not found.");
    const problems: { field: string; code: string; message: string }[] = [];
    if (to.id === e.calendarId)
      problems.push({
        field: "calendarId",
        code: "invalid",
        message: "The event is already in this calendar. Choose another one.",
      });
    if (record.mode !== "move" && record.mode !== "copy")
      problems.push({ field: "mode", code: "invalid", message: "Choose move or copy." });
    if (problems.length > 0)
      return err(422, "validation_failed", "Some values need attention.", { fields: problems });
    const revision = typeof record.revision === "string" ? record.revision : "";
    if (record.mode === "move" && (revision === "" || revision.length > 1024))
      return fields("revision", "revision", "Open the event again, then save.");
    const answer = (a: Partial<EventTransferWire> & { outcome: EventTransferWire["outcome"] }) =>
      ok({
        eventId: null,
        way: null,
        withoutPeople: false,
        transfer: null,
        current: null,
        ...a,
      });
    if (to.readOnly)
      return err(
        422,
        "mail_action_refused",
        "The calendar you chose is read-only for this account, so nothing can be added to it. Nothing was changed.",
      );
    const from = of.calendars.find((c) => c.id === e.calendarId);
    // The whole item: a series with its changed days.
    const whole = e.seriesOf ? (of.events.find((s) => s.id === e.seriesOf) ?? e) : e;
    const parts = [whole, ...of.events.filter((x) => x.seriesOf === whole.id)];
    const people = this.roleOf(of, whole) !== "none";
    /** Copies of `parts` in `to` with new ids (no people when `own`). */
    const copies = (own: boolean, note: string | null): FakeEvent => {
      const first: FakeEvent = { ...whole, id: `e${String(this.nextEvent++)}`, rev: 1 };
      first.calendarId = to.id;
      const kids = parts.slice(1).map((p) => ({
        ...p,
        id: `e${String(this.nextEvent++)}`,
        seriesOf: first.id,
        calendarId: to.id,
        rev: 1,
      }));
      for (const c of [first, ...kids]) {
        if (own) {
          delete c.organizer;
          delete c.attendees;
          delete c.repliesBy;
          delete c.inviteVersion;
        }
        if (note) c.description = c.description.trim() ? `${c.description}\n\n${note}` : note;
      }
      of.events.push(first, ...kids);
      return first;
    };
    if (record.mode === "copy") {
      if (this.failWrites !== null) return this.writeFailure();
      const note =
        people || from?.readOnly
          ? `Copied by WeMailIt from the calendar "${from?.name ?? ""}" of the account ${of.owner} on ${dateKey(this.clock())}. This copy does not follow later changes and has no people invited.`
          : null;
      const copy = copies(true, note);
      this.recount(of);
      return answer({ outcome: "copied", eventId: copy.id, withoutPeople: people });
    }
    if (from?.readOnly) return this.refusal("read_only_calendar");
    if (this.changedElsewhere.delete(e.id)) e.rev = (e.rev ?? 1) + 1;
    if (revision !== `"${String(e.rev ?? 1)}"`)
      return answer({ outcome: "changed", current: this.editorOf(of, e, null) });
    const same = from?.accountId === to.accountId;
    if (people && !same)
      return err(
        422,
        "mail_action_refused",
        "A meeting with people cannot move to another account: their answers would no longer reach you. Copy it there without people instead. Nothing was changed.",
      );
    if (people && this.refuseMoves)
      return err(
        422,
        "mail_action_refused",
        "Your calendar server did not move this meeting to the other calendar. WeMailIt does not copy and remove meetings with people, because the server would send them invitations and cancellations. Nothing was changed.",
      );
    if (this.failWrites !== null) return this.writeFailure();
    if (this.noDeletedCopy) return answer({ outcome: "copy_not_kept" });
    const way = same && !this.refuseMoves ? "server_move" : "copy_then_remove";
    if (this.halfDone) {
      // Copied; the original stays where it was (read again: both are there).
      const copy = copies(false, null);
      this.recount(of);
      const t: OpenTransferWire = {
        id: `t${String(this.nextMove++)}`,
        account: from?.accountId ?? "",
        fromCalendarId: whole.calendarId,
        toCalendarId: to.id,
        summary: whole.summary,
        why: this.halfDone,
        place: "both",
        originalEventId: whole.id,
        eventId: copy.id,
        canRemove: this.halfDone === "not_removed" || this.halfDone === "removal_unanswered",
        deletedId: null,
        startedAt: this.clock(),
      };
      this.openMoves.push({ owner: of.owner, t });
      return answer({ outcome: "half_done", transfer: { ...t } });
    }
    // The item leaves its calendar; nothing of it stays under Recently Deleted (the
    // engine's safety copy is dropped once the move is confirmed).
    of.events = of.events.filter((x) => x.id !== whole.id && x.seriesOf !== whole.id);
    const moved = copies(false, null);
    this.recount(of);
    return answer({ outcome: "moved", eventId: moved.id, way });
  }

  /** The day (after the Monday) of occurrence `at` (frame seconds, as `splitAt`). */
  private dayOfStart(of: CalendarOf, at: number): number {
    const d = new Date(fromFrame(at) * 1000);
    const day = new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime() / 1000;
    return Math.round((day - of.monday) / 86_400);
  }

  /** Ends the series `e` before day `n` (COUNT: the days before it; else UNTIL the day before). */
  private endBefore(of: CalendarOf, e: FakeEvent, n: number): void {
    const rule = e.rule ?? {
      frequency: "weekly" as const,
      interval: 1,
      byDay: (e.weekdays ?? []).map((x) => WEEKDAYS[x] ?? "MO"),
      byMonthDay: [],
      byMonth: [],
      bySetPos: [],
      count: null,
      untilDate: null,
    };
    if (rule.count) {
      let before = 0;
      for (let k = e.day; k < n; k++)
        if (this.planned(of, e, k, addDays(of.monday, k))) before += 1;
      e.rule = { ...rule, count: before };
    } else e.rule = { ...rule, count: null, untilDate: dateKey(addDays(of.monday, n - 1)) };
    // The days left out or changed from the split on are the new series' now.
    e.exceptions = (e.exceptions ?? []).filter((d) => d < n);
    e.changedDays = (e.changedDays ?? []).filter((d) => d < n);
    e.rev = (e.rev ?? 1) + 1;
  }

  /**
   * POST calendars/events/{id}/split, as the server: "This One And All After It". The event
   * first (404), then the body, the revision, the refusals (read-only, a meeting, not one of
   * the series' days), a stale revision, the first day (the whole series), `base`, the fields;
   * then the new series is written and the original ends before the day.
   */
  private split(of: CalendarOf, e: FakeEvent, record: Record<string, unknown> | null): Answer {
    const known = ["occurrence", "revision", "base", "fields"];
    if (
      !record ||
      Object.keys(record).some((k) => !known.includes(k)) ||
      typeof record.occurrence !== "number" ||
      typeof record.revision !== "string" ||
      !isFields(record.base) ||
      !isFields(record.fields)
    )
      return err(400, "invalid_body", "The request body could not be read.");
    if (record.revision === "" || record.revision.length > 1024)
      return fields("revision", "revision", "Open the event again, then save.");
    const answer = (a: Partial<SeriesSplitWire> & { outcome: SeriesSplitWire["outcome"] }) =>
      ok({ eventId: null, transfer: null, current: null, ...a });
    // The engine's order: not editable, a stale revision, a meeting, then the day.
    const why = this.notEditableOf(of, e);
    if (why) return this.refusal(why);
    if (this.changedElsewhere.delete(e.id)) {
      e.rev = (e.rev ?? 1) + 1;
      e.summary = `${e.summary} (Changed Elsewhere)`;
    }
    const stored = this.editorOf(of, e, null);
    if (record.revision !== stored.revision) return answer({ outcome: "changed", current: stored });
    if (this.roleOf(of, e) !== "none") return err(422, "mail_action_refused", `${SPLIT_MEETING}.`);
    // One open move or split per event, as the server.
    if (
      this.openMoves.some(
        (m) => m.owner === of.owner && (m.t.originalEventId === e.id || m.t.eventId === e.id),
      )
    )
      return err(422, "mail_action_refused", `${TRANSFER_OPEN}.`);
    const n = this.dayOfOccurrence(of, e, record.occurrence);
    if (n === null || e.seriesOf) return this.refusal("not_an_occurrence");
    const next = withAttendees(record.fields);
    const base = withAttendees(record.base);
    if (!stored.fields || !sameFields(base, stored.fields))
      return answer({ outcome: "changed", current: stored });
    // The series' first day: the whole series changes (as Save on the series).
    let first = e.day;
    while (first < n && !this.occursOn(of, e, first, addDays(of.monday, first))) first += 1;
    if (n === first) {
      const problem = this.problems(next, base, stored, of.owner);
      if (problem) return problem;
      if (this.failWrites !== null) return this.writeFailure();
      this.apply(of, e, next, true);
      e.rev = (e.rev ?? 1) + 1;
      this.recount(of);
      return answer({ outcome: "split", eventId: e.id });
    }
    const problem = this.problems(next, null, null, of.owner);
    if (problem) return problem;
    if (this.failWrites !== null) return this.writeFailure();
    if (this.noDeletedCopy) return answer({ outcome: "copy_not_kept" });
    // The new series first: the days from the split on, with the change.
    const fresh: FakeEvent = {
      ...e,
      id: `e${String(this.nextEvent++)}`,
      exceptions: (e.exceptions ?? []).filter((d) => d >= n),
      changedDays: (e.changedDays ?? []).filter((d) => d >= n),
      rev: 1,
    };
    if (e.rule?.count) {
      let before = 0;
      for (let k = e.day; k < n; k++)
        if (this.planned(of, e, k, addDays(of.monday, k))) before += 1;
      fresh.rule = { ...e.rule, count: Math.max(1, e.rule.count - before) };
    }
    this.apply(of, fresh, { ...next, repeat: this.splitRepeat(base, next, fresh) }, true);
    // The days left out or changed move with the new series' start (whole days here).
    const shift = fresh.day - n;
    fresh.exceptions = (fresh.exceptions ?? []).map((d) => d + shift);
    fresh.changedDays = (fresh.changedDays ?? []).map((d) => d + shift);
    for (const o of of.events)
      if (o.seriesOf === e.id && o.originalDay !== undefined && o.originalDay >= n) {
        o.seriesOf = fresh.id;
        o.originalDay += shift;
      }
    of.events.push(fresh);
    if (this.halfDone) {
      // The new series is there; a copy of the series as it was is under Recently Deleted
      // (as the engine: kept until the split is settled).
      const cal = of.calendars.find((c) => c.id === e.calendarId);
      const deletedId = `d${String(this.nextDeleted++)}`;
      of.deleted.push({ id: deletedId, event: { ...e }, deletedAt: this.clock() });
      // As the engine reads it again: gone elsewhere (only the new series), or the original
      // still with the days from the split on; Finish The Split only when the original is
      // unchanged and the new series the one sent.
      const gone = this.halfDone === "original_gone";
      if (gone) of.events = of.events.filter((x) => x.id !== e.id && x.seriesOf !== e.id);
      const t: OpenTransferWire = {
        id: `t${String(this.nextMove++)}`,
        account: cal?.accountId ?? "",
        fromCalendarId: e.calendarId,
        toCalendarId: e.calendarId,
        summary: e.summary,
        why: this.halfDone,
        place: gone ? "target_only" : "both",
        originalEventId: gone ? null : e.id,
        eventId: fresh.id,
        canRemove: this.halfDone === "removal_unanswered" || this.halfDone === "copy_unanswered",
        deletedId,
        startedAt: this.clock(),
        splitAt: record.occurrence,
      };
      this.openMoves.push({ owner: of.owner, t });
      this.recount(of);
      return answer({ outcome: "half_done", transfer: { ...t } });
    }
    this.endBefore(of, e, n);
    this.recount(of);
    return answer({ outcome: "split", eventId: fresh.id });
  }

  /**
   * The new series' repeat (as the engine's `split_fields`): unchanged, the series' own (its
   * COUNT is what is left); a changed rule keeps the new series' end unless that changed too.
   */
  private splitRepeat(base: EventFieldsWire, next: EventFieldsWire, fresh: FakeEvent) {
    const own = this.repeatOf(fresh);
    if (JSON.stringify(base.repeat) === JSON.stringify(next.repeat)) return own;
    const b = base.repeat;
    const r = next.repeat;
    if (r.kind !== "rule" || b.kind !== "rule" || own.kind !== "rule") return r;
    if ((r.count ?? null) !== (b.count ?? null) || (r.until ?? null) !== (b.until ?? null))
      return r;
    return { ...r, count: own.count ?? null, until: own.until ?? null };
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
      ...this.meetingFacts(of, d.event),
    };
  }

  /** Who putting `e` back invites again, and what it is to you (Meetings D6). */
  private meetingFacts(of: CalendarOf, e: FakeEvent) {
    const me = of.owner.toLowerCase();
    const isMe = (p: { address?: string | null; you?: boolean } | undefined) =>
      p !== undefined && (p.you === true || p.address?.toLowerCase() === me);
    const organizer = e.organizer;
    const mine = organizer !== undefined && isMe(organizer);
    const invited = organizer !== undefined && !mine;
    const others = (e.attendees ?? []).filter((a) => !isMe(a)).length;
    const answer = (e.attendees ?? []).find((a) => isMe(a))?.status ?? null;
    return {
      people: mine && e.status !== "cancelled" ? others : 0,
      invited,
      yourAnswer: invited ? answer : null,
      answersByWemailit: invited && e.repliesBy === "wemailit",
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
      role: this.roleOf(of, e),
      myAnswer: this.yourAnswer(of, e),
      declined: this.yourAnswer(of, e) === "declined",
      repliesBy: this.roleOf(of, e) === "attendee" ? (e.repliesBy ?? "server") : null,
      revision: `"${String(e.rev ?? 1)}"`,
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
    const declined = params.get("showDeclined");
    if (declined !== null && declined !== "true" && declined !== "false")
      return fields("showDeclined", "invalid", "Use true or false.");
    return ok({
      from,
      to,
      timeZone: zone,
      occurrences: this.range(of, from, to, declined === "true"),
      truncated: this.truncate,
    });
  }

  /**
   * POST calendars/search, as the server: the stored events of the shown calendars, two
   * years either way, matched by the mail search's rule (every word, the last one also as
   * the start of a word); each event once (a series at its next day, else its latest).
   */
  private search(of: CalendarOf, body: unknown): Answer {
    if (this.failSearch === 429)
      return err(429, "rate_limited", "Searching is busy. Wait a moment and try again.", {
        retryAfterSeconds: 1,
      });
    if (this.failSearch !== null)
      return err(this.failSearch, "internal", "Something went wrong on the server.");
    if (
      typeof body !== "object" ||
      body === null ||
      Object.keys(body).some((k) => !["q", "timeZone", "showDeclined"].includes(k))
    )
      return err(400, "invalid_body", "The request body could not be read.");
    const b = body as { q?: unknown; timeZone?: unknown; showDeclined?: unknown };
    const q = typeof b.q === "string" ? b.q : "";
    if (q.trim() === "") return fields("q", "required", "Enter something to search for.");
    const problem = searchProblem(q);
    if (problem !== null) return fields("q", "too_long", problem);
    const zone = typeof b.timeZone === "string" ? b.timeZone : "";
    if (zone === "" || zone.length > CALENDAR_LIMITS.zoneChars || !/^[A-Za-z0-9_+\-/]+$/.test(zone))
      return fields("timeZone", "invalid", "Use a time zone name such as Europe/Berlin.");
    const now = this.clock();
    const from = now - SEARCH_DAYS * 86_400;
    const to = now + SEARCH_DAYS * 86_400;
    const terms = parseSearch(q);
    const best = new Map<string, EventSearchHitWire>();
    const cap = this.searchCap;
    const looked = cap === null ? null : new Set(of.events.slice(0, cap).map((e) => e.id));
    if (terms.phrases.length > 0) {
      for (const o of this.range(of, from, to, b.showDeclined === true)) {
        const e = of.events.find((x) => x.id === o.eventId);
        if (!e || (looked !== null && !looked.has(e.id))) continue;
        const people = [e.organizer, ...(e.attendees ?? [])]
          .filter((p): p is EventPersonWire => p !== undefined)
          .map((p) => [p.name, p.address].filter((x) => typeof x === "string").join(" "));
        const texts = { title: e.summary, place: e.location, notes: e.description };
        if (!matches([texts.title, texts.place, texts.notes, ...people], terms)) continue;
        const hit = (t: string) => terms.phrases.some((p) => matches([t], { phrases: [p] }));
        const matched: EventSearchField[] = [];
        if (hit(texts.title)) matched.push("title");
        if (hit(texts.place)) matched.push("place");
        if (hit(texts.notes)) matched.push("notes");
        const person = people.find(hit);
        if (person !== undefined) matched.push("people");
        const excerpt = matched.includes("title")
          ? null
          : matched.includes("notes")
            ? notesExcerpt(texts.notes, hit)
            : (person ?? null);
        const rule = seriesRule(e);
        const found: EventSearchHitWire = {
          occurrence: o,
          upcoming: o.end > now,
          matched,
          excerpt,
          ...(rule ? { rule } : {}),
        };
        const key = e.seriesOf ?? e.id;
        const kept = best.get(key);
        if (!kept || betterHit(found, kept)) best.set(key, found);
      }
    }
    const all = [...best.values()].sort(searchOrder);
    const upcoming = all.filter((h) => h.upcoming);
    const past = all.filter((h) => !h.upcoming);
    return ok({
      from,
      to,
      now,
      timeZone: zone,
      results: [...upcoming.slice(0, 100), ...past.slice(0, 100)],
      truncated:
        upcoming.length > 100 ||
        past.length > 100 ||
        (looked !== null && of.events.length > looked.size),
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
      (parts[0] === "accounts" &&
        parts[2] === "calendars" &&
        (parts[3] === "sync" || parts[3] === "subscriptions"));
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
    if (path === "POST calendars/search") return this.search(of, body);
    const subscribed = this.subscribeRoute(of, method, parts, body, accountId);
    if (subscribed) return subscribed;
    if (method === "POST" && parts.length === 3 && parts[2] === "free-busy") {
      // The calendar must be the person's before the body is looked at.
      if (!of.calendars.some((c) => c.id === parts[1])) return notFound;
      return this.freeBusy.answer(parts[1] ?? "", body, owner, (from, to) =>
        this.range(of, from, to)
          // All-day events count as busy too, as SOGo reports them.
          .filter((o) => !o.free)
          .map((o) => ({ start: o.start, end: o.end, kind: "busy" as const })),
      );
    }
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
