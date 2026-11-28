// Repeat rules worded west of UTC (America/New_York), whatever zone the machine running
// the tests is in: an all-day series is worded from its own date, never from the UTC
// midnight the server's instant is.

import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";

import type { EventRuleWire } from "../api/types.ts";
import { dayKey, movedFromText, ruleDayOf, ruleText } from "./calendarModel.ts";

beforeAll(() => {
  vi.stubEnv("TZ", "America/New_York");
});

afterAll(() => {
  vi.unstubAllEnvs();
});

const rule = (over: Partial<EventRuleWire>): EventRuleWire => ({
  frequency: "yearly",
  interval: 1,
  byDay: [],
  byMonthDay: [],
  byMonth: [],
  bySetPos: [],
  ...over,
});

describe("repeat rules west of UTC (America/New_York)", () => {
  it("runs in New York's zone", () => {
    expect(new Date(2026, 0, 15, 12).getTimezoneOffset()).toBe(300);
  });

  it("words an all-day series from its own date", () => {
    // DTSTART;VALUE=DATE:20260115 — at UTC midnight, which is 14 January at 19:00 here.
    const birthday = { allDay: true, startDate: "2026-01-15", start: Date.UTC(2026, 0, 15) / 1000 };
    expect(new Date(birthday.start * 1000).getDate()).toBe(14);
    expect(dayKey(ruleDayOf(birthday))).toBe("2026-01-15");
    expect(ruleText(rule({}), ruleDayOf(birthday))).toBe("Every Year On 15 January");
    // A Monday all-day series without BYDAY.
    const monday = { allDay: true, startDate: "2026-01-12", start: Date.UTC(2026, 0, 12) / 1000 };
    expect(ruleText(rule({ frequency: "weekly" }), ruleDayOf(monday))).toBe("Every Week On Monday");
    expect(ruleText(rule({ frequency: "monthly" }), ruleDayOf(monday))).toBe(
      "Every Month On The 12th",
    );
  });

  it("words a timed series from its start in the viewer's zone", () => {
    // 15 January 2026 at 20:00 here is 16 January 01:00 UTC.
    const at = Date.UTC(2026, 0, 16, 1) / 1000;
    expect(ruleText(rule({}), ruleDayOf({ allDay: false, start: at }))).toBe(
      "Every Year On 15 January",
    );
    // A wall-clock local start, when the wire gives one, is used as it is.
    expect(dayKey(ruleDayOf({ allDay: false, start: at, startLocal: "2026-01-17T09:00:00" }))).toBe(
      "2026-01-17",
    );
  });

  it("a moved all-day occurrence names its own date", () => {
    const now = new Date(2026, 0, 1);
    expect(
      movedFromText({ allDay: true, originalStart: Date.UTC(2026, 0, 15) / 1000 }, now, false),
    ).toBe("Thursday, 15 January");
  });
});
