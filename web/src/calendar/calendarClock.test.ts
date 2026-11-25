// The two days a year the clocks change, in a zone of its own (Europe/Berlin), whatever
// zone the machine running the tests is in. The model works in the viewer's zone (local
// `Date`s), so the test sets the process's zone for this file and puts it back after.

import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";

import type { OccurrenceWire } from "../api/types.ts";
import {
  addDays,
  dayKey,
  inAllDayRow,
  placeTimed,
  rangeOf,
  startOfDay,
  timeText,
  unix,
} from "./calendarModel.ts";

beforeAll(() => {
  vi.stubEnv("TZ", "Europe/Berlin");
});

afterAll(() => {
  vi.unstubAllEnvs();
});

/** A Berlin wall-clock time in UTC: `offset` hours ahead of UTC (1 in winter, 2 in summer). */
const berlin = (y: number, m: number, d: number, h: number, min: number, offset: 1 | 2) =>
  Date.UTC(y, m - 1, d, h - offset, min) / 1000;

function occ(key: string, start: number, end: number): OccurrenceWire {
  return {
    key,
    eventId: key,
    calendarId: "k1",
    accountId: "a1",
    summary: key,
    location: "",
    start,
    end,
    allDay: false,
    status: "confirmed",
    free: false,
    repeats: false,
    changed: false,
    ruleUnsupported: false,
    readOnly: false,
  };
}

const placed = (occs: OccurrenceWire[], day: Date) =>
  (placeTimed(occs, [day])[0] ?? []).map((p) => [p.occ.key, p.startMin, p.endMin]);

describe("the clocks change (Europe/Berlin)", () => {
  it("runs in Berlin's zone", () => {
    // 1 hour ahead of UTC in winter, 2 in summer: the zone really is Berlin's here.
    expect(new Date(2026, 0, 15, 12).getTimezoneOffset()).toBe(-60);
    expect(new Date(2026, 6, 15, 12).getTimezoneOffset()).toBe(-120);
  });

  it("spring, 29 March 2026 (23 hours): events sit on their wall-clock rows", () => {
    const day = new Date(2026, 2, 29);
    expect((unix(addDays(day, 1)) - unix(day)) / 3600).toBe(23);
    const meeting = occ("meeting", berlin(2026, 3, 29, 10, 0, 2), berlin(2026, 3, 29, 11, 0, 2));
    const early = occ("early", berlin(2026, 3, 29, 1, 0, 1), berlin(2026, 3, 29, 1, 30, 1));
    // 02:30 does not exist that day: the server places it at 03:30 (the time moves on).
    const gap = occ("gap", berlin(2026, 3, 29, 3, 30, 2), berlin(2026, 3, 29, 4, 0, 2));
    const late = occ("late", berlin(2026, 3, 29, 23, 30, 2), berlin(2026, 3, 30, 0, 30, 2));
    expect(placed([meeting, early, gap, late], day)).toEqual([
      ["early", 60, 90],
      ["gap", 210, 240],
      ["meeting", 600, 660],
      ["late", 1410, 1440],
    ]);
    // The box's own time agrees with its row.
    expect(timeText(new Date(meeting.start * 1000), false)).toBe("10:00");
    // The next day, the part after midnight starts at the top.
    expect(placed([late], addDays(day, 1))).toEqual([["late", 0, 30]]);
  });

  it("autumn, 25 October 2026 (25 hours): the repeated hour and 23:30 stay inside the grid", () => {
    const day = new Date(2026, 9, 25);
    expect((unix(addDays(day, 1)) - unix(day)) / 3600).toBe(25);
    const meeting = occ("meeting", berlin(2026, 10, 25, 10, 0, 1), berlin(2026, 10, 25, 11, 0, 1));
    // 02:15 summer time, then 02:15 winter time an hour later: both on the 02:00 row.
    const first = occ("first", berlin(2026, 10, 25, 2, 15, 2), berlin(2026, 10, 25, 2, 45, 2));
    const second = occ("second", berlin(2026, 10, 25, 2, 15, 1), berlin(2026, 10, 25, 2, 45, 1));
    // From 02:45 summer time to 02:15 winter time: half an hour, though the clock went back.
    const across = occ("across", berlin(2026, 10, 25, 2, 45, 2), berlin(2026, 10, 25, 2, 15, 1));
    const late = occ("late", berlin(2026, 10, 25, 23, 30, 1), berlin(2026, 10, 26, 0, 0, 1));
    expect(placed([meeting, first, second, across, late], day)).toEqual([
      ["first", 135, 165],
      ["second", 135, 165],
      ["across", 165, 195],
      ["meeting", 600, 660],
      ["late", 1410, 1440],
    ]);
  });

  it("a whole day is wall clock to wall clock, and the next day is a calendar day", () => {
    // 00:00 to 00:00 over the short day is 23 hours, and still a whole day.
    const short = occ("short", berlin(2026, 3, 29, 0, 0, 1), berlin(2026, 3, 30, 0, 0, 2));
    expect(short.end - short.start).toBe(23 * 3600);
    expect(inAllDayRow(short)).toBe(true);
    // 24 real hours over the long day end at 23:00 the same day: not a whole day.
    const long = occ("long", berlin(2026, 10, 25, 0, 0, 2), berlin(2026, 10, 25, 23, 0, 1));
    expect(long.end - long.start).toBe(24 * 3600);
    expect(inAllDayRow(long)).toBe(false);
    // The weeks around both changes are seven local midnights.
    for (const d of [new Date(2026, 2, 26), new Date(2026, 9, 22)]) {
      const week = rangeOf("week", d, 1);
      expect(week.days.map((x) => [x.getHours(), x.getMinutes()])).toEqual(
        Array.from({ length: 7 }, () => [0, 0]),
      );
      expect(dayKey(week.to)).toBe(dayKey(addDays(startOfDay(week.from), 7)));
    }
  });
});
