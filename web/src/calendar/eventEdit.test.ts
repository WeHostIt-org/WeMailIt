// The editor's date and time arithmetic, in named zones (never the machine's own), with
// the clock changes of Europe/Berlin and America/New_York.

import { describe, expect, it } from "vitest";

import type { EventFieldsWire } from "../api/types.ts";
import {
  addDaysText,
  conflictRows,
  customText,
  dateWords,
  defaultStart,
  editProblems,
  instantOf,
  moveStart,
  newEventFields,
  occurrenceNumber,
  presetOf,
  presetRepeat,
  repeatFollowingStart,
  repeatPresets,
  sameFields,
  splitTyped,
  updatesSent,
  wallText,
  withAllDay,
  withoutControls,
  addAttendees,
  attendeeAddresses,
} from "./eventEdit.ts";

describe("calendar round three fixes: attendees and updates", () => {
  it("reads a pasted To line as addresses", () => {
    expect(
      attendeeAddresses('Dana Reyes <dana@example.com>, "Reyes, Sam" <sam@example.com>'),
    ).toEqual(["dana@example.com", "sam@example.com"]);
    expect(attendeeAddresses("a@example.com b@example.com;c@example.com")).toEqual([
      "a@example.com",
      "b@example.com",
      "c@example.com",
    ]);
    // A name without an address stays whole (and is marked as not an address).
    expect(attendeeAddresses("Dana Reyes")).toEqual(["Dana Reyes"]);
    expect(
      addAttendees(["dana@example.com"], "DANA@example.com, Me <me@example.com>", "me@example.com"),
    ).toEqual(["dana@example.com"]);
  });

  it("keeps the piece still being typed, a comma inside quotes or brackets included", () => {
    expect(splitTyped('"Reyes, Dana" <dana@ex')).toEqual({
      done: "",
      rest: '"Reyes, Dana" <dana@ex',
    });
    expect(splitTyped("a@example.com, b@exa")).toEqual({ done: "a@example.com", rest: "b@exa" });
    expect(splitTyped("a@example.com;")).toEqual({ done: "a@example.com", rest: "" });
  });

  it("sends updates only for changes the attendees see", () => {
    const base = fields({ attendees: ["a@example.com"] });
    expect(updatesSent(base, base)).toBe(false);
    expect(updatesSent(base, { ...base, reminder: null, free: true, description: "x" })).toBe(
      false,
    );
    expect(updatesSent(base, { ...base, location: "Room 9" })).toBe(true);
    expect(updatesSent(base, { ...base, startTime: "10:30", endTime: "11:30" })).toBe(true);
    expect(updatesSent(base, { ...base, attendees: ["A@example.com"] })).toBe(false);
    expect(updatesSent(base, { ...base, attendees: [] })).toBe(true);
    expect(updatesSent(base, { ...base, repeat: presetRepeat("day", base.startDate) })).toBe(true);
    // The editor's own say wins when it says nothing is sent.
    expect(updatesSent(base, { ...base, location: "Room 9" }, false)).toBe(false);
  });
});

const at = (y: number, mo: number, d: number, h: number, mi = 0) =>
  Date.UTC(y, mo - 1, d, h, mi) / 1000;
const BERLIN = "Europe/Berlin";
const NEW_YORK = "America/New_York";

const fields = (over: Partial<EventFieldsWire> = {}): EventFieldsWire => ({
  summary: "Planning",
  location: "",
  description: "",
  allDay: false,
  startDate: "2026-03-28",
  startTime: "10:00",
  endDate: "2026-03-28",
  endTime: "11:00",
  startZone: BERLIN,
  endZone: BERLIN,
  repeat: { kind: "none" },
  attendees: [],
  reminder: 15,
  free: false,
  ...over,
});

describe("wall-clock times in a zone", () => {
  it("reads and makes instants on both sides of a clock change", () => {
    expect(instantOf("2026-01-15", "09:00", BERLIN)).toBe(at(2026, 1, 15, 8));
    expect(instantOf("2026-07-15", "09:00", BERLIN)).toBe(at(2026, 7, 15, 7));
    expect(instantOf("2026-07-15", "09:00", NEW_YORK)).toBe(at(2026, 7, 15, 13));
    expect(wallText(at(2026, 7, 15, 7), BERLIN)).toEqual({ date: "2026-07-15", time: "09:00" });
    expect(wallText(at(2026, 1, 1, 3), NEW_YORK)).toEqual({ date: "2025-12-31", time: "22:00" });
  });

  it("a skipped time does not exist; a repeated one is its first", () => {
    // Berlin: 29 March 2026 02:00 → 03:00; 25 October 03:00 → 02:00.
    expect(instantOf("2026-03-29", "02:30", BERLIN)).toBeNull();
    expect(instantOf("2026-03-29", "03:00", BERLIN)).toBe(at(2026, 3, 29, 1));
    expect(instantOf("2026-10-25", "02:30", BERLIN)).toBe(at(2026, 10, 25, 0, 30));
    expect(wallText(at(2026, 10, 25, 1, 30), BERLIN)).toEqual({
      date: "2026-10-25",
      time: "02:30",
    });
    // New York: 8 March 2026 02:00 → 03:00; 1 November 02:00 → 01:00.
    expect(instantOf("2026-03-08", "02:30", NEW_YORK)).toBeNull();
    expect(instantOf("2026-11-01", "01:30", NEW_YORK)).toBe(at(2026, 11, 1, 5, 30));
  });

  it("refuses text that is not a date or a time", () => {
    expect(instantOf("2026-02-30", "09:00", BERLIN)).toBeNull();
    expect(instantOf("2026-02-10", "24:00", BERLIN)).toBeNull();
    expect(instantOf("tomorrow", "09:00", BERLIN)).toBeNull();
  });

  it("adds days by the calendar and names them", () => {
    expect(addDaysText("2026-03-28", 1)).toBe("2026-03-29");
    expect(addDaysText("2026-12-31", 1)).toBe("2027-01-01");
    expect(addDaysText("2028-03-01", -1)).toBe("2028-02-29");
    expect(dateWords("2026-11-25")).toBe("Wednesday 25 November");
    expect(dateWords("2027-01-04", 2026)).toBe("Monday 4 January 2027");
  });
});

describe("new events", () => {
  it("start at the next whole hour today, else at 09:00", () => {
    const now = at(2026, 7, 15, 8, 20); // 10:20 in Berlin
    expect(wallText(defaultStart("2026-07-15", now, BERLIN), BERLIN).time).toBe("11:00");
    expect(wallText(defaultStart("2026-07-16", now, BERLIN), BERLIN)).toEqual({
      date: "2026-07-16",
      time: "09:00",
    });
  });

  it("last an hour, with the default reminder, in the zone given", () => {
    const f = newEventFields(at(2026, 7, 15, 9), NEW_YORK, null);
    expect(f).toMatchObject({
      startDate: "2026-07-15",
      startTime: "05:00",
      endTime: "06:00",
      startZone: NEW_YORK,
      endZone: NEW_YORK,
      reminder: 15,
      repeat: { kind: "none" },
    });
    const day = newEventFields(
      at(2026, 7, 15, 9),
      BERLIN,
      {
        timedReminder: 30,
        allDayReminder: "day_before",
      },
      true,
    );
    expect(day).toMatchObject({
      allDay: true,
      startTime: "",
      endDate: "2026-07-15",
      reminder: 900,
    });
  });

  it("moving the start keeps the length by the clock, across a clock change", () => {
    // Three hours on Saturday; moved to the Sunday the clocks go forward.
    const f = fields({ startTime: "01:00", endTime: "04:00" });
    const moved = moveStart(f, "2026-03-29", "01:00");
    expect(moved).toMatchObject({ endDate: "2026-03-29", endTime: "05:00" });
    // Over midnight.
    expect(moveStart(fields(), "2026-03-28", "23:30")).toMatchObject({
      endDate: "2026-03-29",
      endTime: "00:30",
    });
    // All-day: the number of days is kept.
    const days = fields({ allDay: true, startTime: "", endTime: "", endDate: "2026-03-30" });
    expect(moveStart(days, "2026-04-10", "")).toMatchObject({
      startDate: "2026-04-10",
      endDate: "2026-04-12",
    });
  });

  it("All Day on and off keeps the dates", () => {
    const on = withAllDay(fields(), true, BERLIN);
    expect(on).toMatchObject({ allDay: true, startTime: "", endTime: "", startDate: "2026-03-28" });
    const off = withAllDay(on, false, BERLIN);
    expect(off).toMatchObject({ allDay: false, startTime: "09:00", endTime: "10:00" });
  });
});

describe("repeat choices", () => {
  it("has the mockup's labels for the start day", () => {
    expect(repeatPresets("2026-11-25").map((p) => p.label)).toEqual([
      "Does Not Repeat",
      "Every Day",
      "Every Weekday (Monday To Friday)",
      "Every Week On Wednesday",
      "Every Month On The 25th",
      "Every Month On The Fourth Wednesday",
      "Every Year On 25 November",
      "Custom…",
    ]);
  });

  it("turns a preset into a rule and back", () => {
    for (const id of ["none", "day", "weekday", "week", "month", "monthwd", "year"] as const)
      expect(presetOf(presetRepeat(id, "2026-11-25"), "2026-11-25")).toBe(id);
    expect(presetRepeat("monthwd", "2026-11-25")).toMatchObject({ byDay: ["4WE"] });
    expect(presetOf({ ...presetRepeat("week", "2026-11-25"), interval: 2 }, "2026-11-25")).toBe(
      "custom",
    );
    expect(presetOf({ kind: "kept" }, "2026-11-25")).toBe("kept");
  });
});

describe("checks before saving (the server's codes)", () => {
  const codes = (f: EventFieldsWire) => editProblems(f).map((p) => `${p.field}:${p.code}`);

  it("finds a missing title, a skipped time and an end before the start", () => {
    expect(codes(fields())).toEqual([]);
    expect(codes(fields({ summary: "  " }))).toEqual(["summary:required"]);
    expect(
      codes(fields({ startDate: "2026-03-29", startTime: "02:30", endDate: "2026-03-29" })),
    ).toEqual(["startTime:skipped_time"]);
    expect(codes(fields({ endTime: "10:00" }))).toEqual(["endTime:end_before_start"]);
    expect(codes(fields({ endTime: "9:5" }))).toEqual(["endTime:time"]);
    // An end in another zone is compared as an instant: 10:00 in Berlin on 28 March is
    // 05:00 in New York (already on summer time there, not yet in Berlin).
    expect(codes(fields({ endZone: NEW_YORK, endTime: "05:30" }))).toEqual([]);
    expect(codes(fields({ endZone: NEW_YORK, endTime: "04:30" }))).toEqual([
      "endTime:end_before_start",
    ]);
  });

  it("an all-day event may end on the day it starts, not before", () => {
    const day = { allDay: true, startTime: "", endTime: "" };
    expect(codes(fields(day))).toEqual([]);
    expect(codes(fields({ ...day, endDate: "2026-03-27" }))).toEqual(["endTime:end_before_start"]);
  });

  it("checks the repeat", () => {
    const rule = presetRepeat("week", "2026-03-28");
    expect(codes(fields({ repeat: { ...rule, byDay: [] } }))).toEqual(["repeat:repeat"]);
    expect(codes(fields({ repeat: { ...rule, interval: 100 } }))).toEqual(["repeat:repeat"]);
    expect(codes(fields({ repeat: { ...rule, until: "2026-03-01" } }))).toEqual(["repeat:repeat"]);
    expect(codes(fields({ repeat: { ...rule, until: "2026-05-01", count: 3 } }))).toEqual([
      "repeat:repeat",
    ]);
    expect(codes(fields({ repeat: { ...rule, count: 1000 } }))).toEqual(["repeat:repeat"]);
  });
});

describe("typed and pasted text", () => {
  it("drops control and direction characters; line breaks only in notes", () => {
    expect(withoutControls("Bad\u0007Bell‮", false)).toBe("BadBell");
    expect(withoutControls("a\tb\nc", false)).toBe("a b c");
    expect(withoutControls("one\r\ntwo\rthree", true)).toBe("one\ntwo\nthree");
    expect(withoutControls("⁦x⁩\u0085", true)).toBe("x");
  });
});

describe("conflicts and occurrences", () => {
  it("lists what differs between the server's version and the person's", () => {
    const rows = conflictRows(fields(), fields({ location: "Room 2", reminder: null }));
    expect(rows.filter((r) => r.differs).map((r) => r.label)).toEqual(["Location", "Reminder"]);
    expect(rows.find((r) => r.label === "Reminder")).toMatchObject({
      server: "15 Minutes Before",
      mine: "No Reminder",
    });
    expect(sameFields(fields(), { ...fields(), repeat: { kind: "none" } })).toBe(true);
    expect(sameFields(fields(), fields({ free: true }))).toBe(false);
  });

  it("reads the occurrence number from a key", () => {
    expect(occurrenceNumber({ key: "e11@1795000000" })).toBe(1795000000);
    expect(occurrenceNumber({ key: "e7" })).toBeNull();
    expect(occurrenceNumber({ key: "e7@x" })).toBeNull();
  });
});

describe("calendar round two fixes", () => {
  it("a repeat that follows the start follows it to the new date", () => {
    // 2026-11-26 is a Thursday, the fourth of the month; 2026-12-01 a Tuesday, the first.
    const monthly = fields({ startDate: "2026-11-26", endDate: "2026-11-26" });
    const set = (id: Parameters<typeof presetRepeat>[0]) => ({
      ...monthly,
      repeat: presetRepeat(id, monthly.startDate),
    });
    const move = (f: EventFieldsWire) =>
      repeatFollowingStart(f, moveStart(f, "2026-12-01", f.startTime));
    expect(move(set("month")).repeat).toMatchObject({ frequency: "monthly", byMonthDay: [1] });
    expect(move(set("week")).repeat).toMatchObject({ frequency: "weekly", byDay: ["TU"] });
    expect(move(set("monthwd")).repeat).toMatchObject({ byDay: ["1TU"], byMonthDay: [] });
    expect(presetOf(move(set("month")).repeat, "2026-12-01")).toBe("month");
    // Monday to Friday, several days and daily rules stay as they are.
    expect(move(set("weekday")).repeat).toEqual(set("weekday").repeat);
    const two = { ...monthly, repeat: { ...set("week").repeat, byDay: ["MO", "TH"] } };
    expect(move(two).repeat).toMatchObject({ byDay: ["MO", "TH"] });
    // A rule with an end follows too, and keeps its end.
    const ending = { ...monthly, repeat: { ...set("month").repeat, count: 5 } };
    expect(move(ending).repeat).toMatchObject({ byMonthDay: [1], count: 5 });
  });

  it("Custom says the day the rule really uses", () => {
    const rule = presetRepeat("month", "2026-11-26");
    expect(customText(rule, "2026-12-01")).toBe("Every Month On The 26th");
    expect(customText({ ...rule, byMonthDay: [] }, "2026-12-01")).toBe("Every Month On The 1st");
    expect(customText(presetRepeat("monthwd", "2026-11-26"), "2026-11-26")).toBe(
      "Every Month On The Fourth Thursday",
    );
    expect(customText(presetRepeat("year", "2026-11-26"), "2026-11-26")).toBe(
      "Every Year On 26 November",
    );
    expect(
      customText({ ...presetRepeat("week", "2026-11-26"), interval: 2, count: 3 }, "2026-11-26"),
    ).toBe("Every 2 Weeks On Thursday, 3 Times");
    expect(customText({ ...presetRepeat("week", "2026-11-26"), byDay: [] }, "2026-11-26")).toBe(
      "Every Week (Choose At Least One Day)",
    );
  });

  it("checks only what changed from the stored event, as the server does", () => {
    // Made elsewhere with no length and no title: a new reminder can still be saved.
    const stored = fields({ summary: "", endTime: "10:00" });
    expect(editProblems(stored)).not.toEqual([]);
    expect(editProblems({ ...stored, reminder: 30 }, stored)).toEqual([]);
    // Changing the times checks them.
    expect(editProblems({ ...stored, startTime: "10:30", endTime: "10:30" }, stored)).toEqual([
      expect.objectContaining({ field: "endTime", code: "end_before_start" }),
    ]);
    // A title cleared now is still refused.
    expect(editProblems({ ...fields(), summary: " " }, fields())).toEqual([
      expect.objectContaining({ field: "summary", code: "required" }),
    ]);
  });
});
