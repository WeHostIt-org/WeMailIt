import { describe, expect, it } from "vitest";

import type { CalendarSyncWire, EventRuleWire, OccurrenceWire } from "../api/types.ts";
import {
  addMonths,
  allDayLanes,
  calendarProblem,
  colorClass,
  dayKey,
  eventsOn,
  fromDayKey,
  hour12Of,
  layOut,
  movedFromText,
  ordinalNumber,
  otherZoneText,
  placeTimed,
  placeWord,
  rangeLabel,
  rangeOf,
  ruleText,
  stepAnchor,
  timeRangeText,
  unix,
  weekStartOf,
  withLinks,
} from "./calendarModel.ts";

const day = (y: number, m: number, d: number) => new Date(y, m - 1, d);
const at = (y: number, m: number, d: number, h: number, min = 0) =>
  unix(new Date(y, m - 1, d, h, min));

function occ(over: Partial<OccurrenceWire> & { key: string; start: number; end: number }) {
  return {
    eventId: over.key,
    calendarId: "k1",
    accountId: "a1",
    summary: over.key,
    location: "",
    allDay: false,
    status: "confirmed",
    free: false,
    repeats: false,
    changed: false,
    ruleUnsupported: false,
    readOnly: false,
    ...over,
  } satisfies OccurrenceWire;
}

const rule = (over: Partial<EventRuleWire>): EventRuleWire => ({
  frequency: "weekly",
  interval: 1,
  byDay: [],
  byMonthDay: [],
  byMonth: [],
  bySetPos: [],
  ...over,
});

describe("ranges", () => {
  // Wednesday 13 January 2027.
  const wed = day(2027, 1, 13);

  it("a week starts on the locale's first day; a work week is Monday to Friday", () => {
    expect(rangeOf("week", wed, 1).days.map(dayKey)).toEqual([
      "2027-01-11",
      "2027-01-12",
      "2027-01-13",
      "2027-01-14",
      "2027-01-15",
      "2027-01-16",
      "2027-01-17",
    ]);
    expect(dayKey(rangeOf("week", wed, 0).from)).toBe("2027-01-10");
    const work = rangeOf("workweek", wed, 0);
    expect(work.days.map((d) => d.getDay())).toEqual([1, 2, 3, 4, 5]);
    expect(dayKey(work.to)).toBe("2027-01-16");
  });

  it("a month covers whole weeks; the agenda two weeks from the day", () => {
    const month = rangeOf("month", wed, 1);
    expect(dayKey(month.from)).toBe("2026-12-28");
    expect(dayKey(month.to)).toBe("2027-02-01");
    expect(month.days).toHaveLength(35);
    const agenda = rangeOf("agenda", wed, 1);
    expect(agenda.days).toHaveLength(14);
    expect(dayKey(agenda.from)).toBe("2027-01-13");
    // Never more than the server answers at once (62 days).
    expect((unix(month.to) - unix(month.from)) / 86_400).toBeLessThanOrEqual(62);
  });

  it("steps by the view, and labels the range", () => {
    expect(dayKey(stepAnchor("week", wed, 1))).toBe("2027-01-20");
    expect(dayKey(stepAnchor("day", wed, -1))).toBe("2027-01-12");
    expect(dayKey(stepAnchor("agenda", wed, 1))).toBe("2027-01-27");
    expect(dayKey(addMonths(day(2027, 1, 31), 1))).toBe("2027-02-28");
    expect(rangeLabel("week", rangeOf("week", wed, 1), wed)).toBe("11 – 17 January 2027");
    expect(rangeLabel("month", rangeOf("month", wed, 1), wed)).toBe("January 2027");
    expect(rangeLabel("day", rangeOf("day", wed, 1), wed)).toBe("Wednesday, 13 January 2027");
    const turn = day(2026, 12, 30);
    expect(rangeLabel("week", rangeOf("week", turn, 1), turn)).toBe(
      "28 December 2026 – 3 January 2027",
    );
  });

  it("reads day keys strictly", () => {
    expect(dayKey(fromDayKey("2027-02-28") ?? new Date(0))).toBe("2027-02-28");
    expect(fromDayKey("2027-02-30")).toBeNull();
    expect(fromDayKey("tomorrow")).toBeNull();
  });

  it("week start and 12-hour times come from the locale", () => {
    const sunday = weekStartOf("en-US");
    const known = (() => {
      const l = new Intl.Locale("en-US") as Intl.Locale & {
        getWeekInfo?: unknown;
        weekInfo?: unknown;
      };
      return typeof l.getWeekInfo === "function" || l.weekInfo !== undefined;
    })();
    expect(sunday).toBe(known ? 0 : 1);
    expect(weekStartOf("de-DE")).toBe(1);
    expect(weekStartOf("not a locale")).toBe(1);
    expect(hour12Of("en-US")).toBe(true);
    expect(hour12Of("en-GB")).toBe(false);
  });
});

describe("layout", () => {
  it("puts overlapping events side by side, and the rest full width", () => {
    const m = (h: number, min = 0) => h * 60 + min;
    const lay = layOut([
      { id: "budget", startMin: m(10), endMin: m(11) },
      { id: "dentist", startMin: m(10, 15), endMin: m(10, 45) },
      { id: "supplier", startMin: m(10, 30), endMin: m(11, 30) },
      { id: "lunch", startMin: m(12, 30), endMin: m(13, 30) },
    ]);
    expect(lay.get("budget")).toEqual({ col: 0, cols: 3 });
    expect(lay.get("dentist")).toEqual({ col: 1, cols: 3 });
    expect(lay.get("supplier")).toEqual({ col: 2, cols: 3 });
    expect(lay.get("lunch")).toEqual({ col: 0, cols: 1 });
  });

  it("reuses a column that has become free, within a chain of overlaps", () => {
    const lay = layOut([
      { id: "a", startMin: 540, endMin: 600 },
      { id: "b", startMin: 570, endMin: 630 },
      { id: "c", startMin: 600, endMin: 660 },
    ]);
    expect(lay.get("a")).toEqual({ col: 0, cols: 2 });
    expect(lay.get("b")).toEqual({ col: 1, cols: 2 });
    expect(lay.get("c")).toEqual({ col: 0, cols: 2 });
  });

  it("counts very short events as tall as they are drawn", () => {
    const lay = layOut([
      { id: "a", startMin: 540, endMin: 545 },
      { id: "b", startMin: 550, endMin: 555 },
    ]);
    expect(lay.get("b")).toEqual({ col: 1, cols: 2 });
  });

  it("places a timed event over midnight on both days, and long ones in the all-day row", () => {
    const days = [day(2027, 1, 11), day(2027, 1, 12), day(2027, 1, 13)];
    const late = occ({ key: "late", start: at(2027, 1, 11, 22), end: at(2027, 1, 12, 2) });
    const long = occ({ key: "long", start: at(2027, 1, 11, 9), end: at(2027, 1, 12, 10) });
    const placed = placeTimed([late, long], days);
    expect(placed[0]?.map((p) => [p.occ.key, p.startMin, p.endMin])).toEqual([
      ["late", 22 * 60, 24 * 60],
    ]);
    expect(placed[1]?.map((p) => [p.occ.key, p.startMin, p.endMin])).toEqual([["late", 0, 120]]);
    const summit = occ({
      key: "summit",
      start: at(2027, 1, 11, 0),
      end: at(2027, 1, 13, 0),
      allDay: true,
      startDate: "2027-01-11",
      endDate: "2027-01-13",
    });
    const { lanes, count } = allDayLanes([summit, long], days);
    expect(count).toBe(2);
    expect(lanes.map((l) => [l.occ.key, l.first, l.last, l.lane])).toEqual([
      ["long", 0, 1, 0],
      ["summit", 0, 1, 1],
    ]);
    // All-day events by their dates; the end date is not a day of the event.
    expect(eventsOn([summit], day(2027, 1, 13))).toEqual([]);
    expect(eventsOn([summit, late], day(2027, 1, 11)).map((o) => o.key)).toEqual([
      "summit",
      "late",
    ]);
  });
});

describe("words", () => {
  it("writes repeat rules as the mockup's choices", () => {
    const fri = day(2027, 1, 15);
    expect(ruleText(rule({ byDay: ["MO", "TU", "WE", "TH", "FR"] }), fri)).toBe("Every Weekday");
    expect(ruleText(rule({ byDay: ["FR"] }), fri)).toBe("Every Week On Friday");
    expect(ruleText(rule({ interval: 2, byDay: ["WE", "MO"] }), fri)).toBe(
      "Every 2 Weeks On Monday And Wednesday",
    );
    expect(ruleText(rule({ frequency: "daily", count: 10 }), fri)).toBe("Every Day, 10 Times");
    expect(ruleText(rule({ frequency: "monthly", byDay: ["2WE"] }), fri)).toBe(
      "Every Month On The Second Wednesday",
    );
    expect(ruleText(rule({ frequency: "monthly", byDay: ["-1FR"] }), fri)).toBe(
      "Every Month On The Last Friday",
    );
    expect(ruleText(rule({ frequency: "monthly" }), fri)).toBe("Every Month On The 15th");
    expect(ruleText(rule({ frequency: "yearly", untilDate: "2030-06-30" }), fri)).toBe(
      "Every Year On 15 January, Until 30 June 2030",
    );
  });

  it("words yearly rules by weekday, days from the month's end, and other rule shapes", () => {
    const thu = day(2026, 11, 26);
    // Thanksgiving: FREQ=YEARLY;BYMONTH=11;BYDAY=4TH.
    expect(ruleText(rule({ frequency: "yearly", byMonth: [11], byDay: ["4TH"] }), thu)).toBe(
      "Every Year On The Fourth Thursday Of November",
    );
    expect(ruleText(rule({ frequency: "yearly", byMonth: [5], byDay: ["-1MO"] }), thu)).toBe(
      "Every Year On The Last Monday Of May",
    );
    expect(
      ruleText(rule({ frequency: "yearly", byMonth: [3], byDay: ["SU"], bySetPos: [-1] }), thu),
    ).toBe("Every Year On The Last Sunday Of March");
    expect(ruleText(rule({ frequency: "yearly", byDay: ["20MO"] }), thu)).toBe(
      "Every Year On The 20th Monday Of The Year",
    );
    expect(ruleText(rule({ frequency: "yearly", byMonth: [2], byMonthDay: [-1] }), thu)).toBe(
      "Every Year On The Last Day Of February",
    );
    expect(ruleText(rule({ frequency: "yearly", byMonth: [1, 7], byMonthDay: [15] }), thu)).toBe(
      "Every Year On 15 January And 15 July",
    );
    expect(ruleText(rule({ frequency: "yearly", interval: 2 }), thu)).toBe(
      "Every 2 Years On 26 November",
    );
    // Days from the month's end, and weekdays from it.
    expect(ruleText(rule({ frequency: "monthly", byMonthDay: [-1] }), thu)).toBe(
      "Every Month On The Last Day",
    );
    expect(ruleText(rule({ frequency: "monthly", byMonthDay: [-2] }), thu)).toBe(
      "Every Month On The Second-To-Last Day",
    );
    expect(ruleText(rule({ frequency: "monthly", byMonthDay: [1, -3] }), thu)).toBe(
      "Every Month On The 1st And Third-To-Last Day",
    );
    expect(ruleText(rule({ frequency: "monthly", byDay: ["-2FR"] }), thu)).toBe(
      "Every Month On The Second-To-Last Friday",
    );
    expect(ruleText(rule({ frequency: "monthly", byDay: ["1MO", "3MO"] }), thu)).toBe(
      "Every Month On The First Monday And Third Monday",
    );
    expect(ruleText(rule({ frequency: "monthly", byMonthDay: [21, 22, 23, 11] }), thu)).toBe(
      "Every Month On The 21st, 22nd, 23rd And 11th",
    );
  });

  it("writes ordinals: 1st, 2nd, 3rd, 11th, 21st; places in words, -1 as Last", () => {
    expect([1, 2, 3, 4, 11, 12, 13, 21, 22, 23, 31, 101, 111, 112].map(ordinalNumber)).toEqual([
      "1st",
      "2nd",
      "3rd",
      "4th",
      "11th",
      "12th",
      "13th",
      "21st",
      "22nd",
      "23rd",
      "31st",
      "101st",
      "111th",
      "112th",
    ]);
    expect([1, 2, 5, 6, -1, -2, -3, -7].map(placeWord)).toEqual([
      "First",
      "Second",
      "Fifth",
      "6th",
      "Last",
      "Second-To-Last",
      "Third-To-Last",
      "7th-To-Last",
    ]);
  });

  it("says where a changed occurrence was: the day and the time", () => {
    const now = day(2026, 11, 24);
    expect(movedFromText({ allDay: false, originalStart: at(2026, 11, 26, 9) }, now, false)).toBe(
      "Thursday, 26 November, 09:00",
    );
    expect(movedFromText({ allDay: false, originalStart: at(2027, 1, 5, 9) }, now, true)).toBe(
      "Tuesday, 5 January 2027, 9:00 AM",
    );
    // A wall-clock text (a floating event) is shown as it is, in no zone.
    expect(
      movedFromText({ allDay: false, originalStart: 0 }, now, false, "2026-11-27T14:30:00"),
    ).toBe("Friday, 27 November, 14:30");
    expect(movedFromText({ allDay: false, originalStart: null }, now, false)).toBeNull();
  });

  it("shows an event's own zone only where its clock differs", () => {
    const start = Date.UTC(2027, 0, 12, 6, 0) / 1000;
    const o = { start, end: start + 3600, allDay: false, timeZone: "Asia/Tokyo" };
    expect(otherZoneText(o, "Europe/London", false)).toBe("15:00–16:00 Asia/Tokyo");
    expect(otherZoneText(o, "Europe/London", true)).toBe("3:00 PM–4:00 PM Asia/Tokyo");
    expect(otherZoneText(o, "Asia/Tokyo", false)).toBeNull();
    expect(otherZoneText({ ...o, timeZone: null }, "Europe/London", false)).toBeNull();
    expect(otherZoneText({ ...o, allDay: true }, "Europe/London", false)).toBeNull();
  });

  it("times within one day and over midnight", () => {
    expect(timeRangeText(at(2027, 1, 12, 9, 30), at(2027, 1, 12, 10), false)).toBe("09:30–10:00");
    expect(timeRangeText(at(2027, 1, 12, 9, 30), at(2027, 1, 12, 10), true)).toBe(
      "9:30 AM–10:00 AM",
    );
    expect(timeRangeText(at(2027, 1, 15, 22), at(2027, 1, 16, 2), false)).toBe(
      "Fri 15 Jan, 22:00 – Sat 16 Jan, 02:00",
    );
  });

  it("makes links only of http and https addresses, without the sentence's punctuation", () => {
    expect(
      withLinks("Agenda: https://example.test/a?b=1. Not: javascript:alert(1) or ftp://x.test"),
    ).toEqual([
      { text: "Agenda: " },
      { text: "https://example.test/a?b=1", href: "https://example.test/a?b=1" },
      { text: ". Not: javascript:alert(1) or ftp://x.test" },
    ]);
    // An address with a user name and password is not a link.
    expect(withLinks("http://user:pw@example.test/")).toEqual([
      { text: "http://user:pw@example.test/" },
    ]);
  });

  it("keeps the colour index to the six theme colours", () => {
    expect(colorClass(1)).toBe("c1");
    expect(colorClass(6)).toBe("c6");
    expect(colorClass(0)).toMatch(/^c[1-6]$/);
    expect(colorClass(99)).toMatch(/^c[1-6]$/);
    expect(colorClass(null)).toBe("c1");
  });

  it("words a finished sync that did not bring the calendars up to date", () => {
    const sync = (outcome: NonNullable<CalendarSyncWire["outcome"]>): CalendarSyncWire => ({
      state: "finished",
      running: false,
      background: false,
      events: 0,
      finding: false,
      calendarsDone: 0,
      calendarsTotal: 0,
      outcome,
      complete: false,
      tried: [],
      reason: "no_answer",
      failedCalendars: [],
    });
    expect(calendarProblem(sync("synced"), "a@example.test")).toBeNull();
    expect(calendarProblem(sync("sign_in_refused"), "a@example.test")).toMatchObject({
      title: "The Mail Server Refused The Sign-In For Calendars",
      tone: "bad",
    });
    expect(calendarProblem(sync("unavailable"), "a@example.test")?.text).toContain(
      "did not answer in time",
    );
    expect(calendarProblem(sync("none_found"), "a@example.test")?.title).toBe("No Calendars Found");
    // Some calendars failed alone: named, and the others are said to be up to date.
    const names = (id: string) => ({ k1: "Team", k2: "Holidays" })[id] ?? "";
    const some = { ...sync("too_large_to_keep"), failedCalendars: ["k1", "k2"] };
    expect(calendarProblem(some, "a@example.test", names)).toEqual({
      title: "Some Calendars Could Not Be Synced",
      text: "Team and Holidays of a@example.test could not be brought up to date: they are larger than WeMailIt keeps. The other calendars are up to date, and the events already here stay as they are.",
      tone: "warn",
    });
    const one = { ...sync("unavailable"), failedCalendars: ["k2"] };
    expect(calendarProblem(one, "a@example.test", names)?.text).toContain(
      "Holidays of a@example.test could not be brought up to date: the calendar service did not answer in time for it.",
    );
  });
});
