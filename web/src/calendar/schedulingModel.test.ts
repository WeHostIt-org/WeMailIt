import { describe, expect, it } from "vitest";

import type { PersonBusyWire } from "../api/types.ts";
import {
  clashes,
  dayRange,
  gridWindow,
  placeIn,
  rowSummary,
  stateDuring,
  suggestTimes,
  type SchedulingRow,
} from "./schedulingModel.ts";

const DAY = "2026-12-07";
/** 7 December 2026, 00:00 UTC. */
const MIDNIGHT = Date.UTC(2026, 11, 7) / 1000;
const at = (h: number, m = 0) => MIDNIGHT + h * 3600 + m * 60;

function row(
  address: string,
  busy: PersonBusyWire["busy"],
  role: SchedulingRow["role"] = "required",
  state: PersonBusyWire["state"] = "known",
): SchedulingRow {
  return {
    person: { address, you: role === "organiser", state, busy, truncated: false },
    role,
  };
}

describe("the Scheduling Assistant's arithmetic", () => {
  it("asks about the whole day and shows 8:00 to 19:00", () => {
    expect(dayRange(DAY, "UTC")).toEqual({ from: MIDNIGHT, to: MIDNIGHT + 86_400 });
    expect(gridWindow(DAY, "UTC")).toEqual({ start: at(8), end: at(19) });
    expect(dayRange("not a day", "UTC")).toBeNull();
  });

  it("suggests the half hours free for everyone required, nearest first", () => {
    const rows = [
      row("ada@example.test", [{ start: at(8), end: at(10), kind: "busy" }], "organiser"),
      row("lee@example.test", [{ start: at(10), end: at(11), kind: "tentative" }]),
      // Optional people and people not known do not count.
      row("opt@example.test", [{ start: at(11), end: at(19), kind: "busy" }], "optional"),
      row("nk@example.test", [], "required", "not_known"),
    ];
    expect(suggestTimes(rows, DAY, "UTC", 3600, at(9))).toEqual([at(11), at(11, 30), at(12)]);
    // Near the end of the day, the latest ones.
    expect(suggestTimes(rows, DAY, "UTC", 3600, at(18))).toEqual([at(17), at(17, 30), at(18)]);
    // Nothing fits: a meeting longer than the window, or a day busy throughout.
    expect(suggestTimes(rows, DAY, "UTC", 12 * 3600, at(9))).toEqual([]);
    const full = [row("lee@example.test", [{ start: at(0), end: at(24), kind: "away" }])];
    expect(suggestTimes(full, DAY, "UTC", 1800, at(9))).toEqual([]);
  });

  it("names who the meeting clashes with, and how", () => {
    const rows = [
      row("ada@example.test", [], "organiser"),
      row("lee@example.test", [{ start: at(10), end: at(11), kind: "tentative" }]),
      row("kim@example.test", [{ start: at(11), end: at(12), kind: "busy" }]),
      row("out@other.test", [], "required", "outside"),
    ];
    expect(clashes(rows, at(10, 30), at(11, 30))).toEqual([
      { address: "lee@example.test", kind: "tentative" },
      { address: "kim@example.test", kind: "busy" },
    ]);
    // Touching is not clashing.
    expect(clashes(rows, at(12), at(13))).toEqual([]);
  });

  it("says how busy someone is at the chosen time (the phone's list)", () => {
    const p = row("lee@example.test", [
      { start: at(9), end: at(10), kind: "tentative" },
      { start: at(9, 30), end: at(11), kind: "busy" },
      { start: at(14), end: at(15), kind: "away" },
    ]).person;
    expect(stateDuring(p, at(9), at(9, 15))).toBe("tentative");
    expect(stateDuring(p, at(9), at(10))).toBe("busy");
    expect(stateDuring(p, at(14), at(14, 30))).toBe("away");
    expect(stateDuring(p, at(12), at(13))).toBe("free");
    expect(stateDuring(row("o@x.test", [], "required", "outside").person, at(9), at(10))).toBe(
      "outside",
    );
    expect(stateDuring(row("n@x.test", [], "required", "not_known").person, at(9), at(10))).toBe(
      "not_known",
    );
  });

  it("gives each row words for a screen reader", () => {
    expect(rowSummary(row("a@x.test", []), DAY, "UTC")).toBe("Free from 08:00 to 19:00.");
    expect(
      rowSummary(
        row("a@x.test", [
          { start: at(9), end: at(10), kind: "busy" },
          { start: at(13), end: at(14, 30), kind: "away" },
          // Outside the grid's hours: not read out.
          { start: at(21), end: at(22), kind: "busy" },
        ]),
        DAY,
        "UTC",
      ),
    ).toBe("Busy 09:00 to 10:00, Away 13:00 to 14:30.");
    expect(rowSummary(row("o@x.test", [], "required", "outside"), DAY, "UTC")).toBe(
      "Not known: outside your mail server.",
    );
    expect(rowSummary(row("n@x.test", [], "required", "not_known"), DAY, "UTC")).toBe("Not known.");
  });

  it("places a time in the window, clipped", () => {
    const window = { start: at(8), end: at(19) };
    expect(placeIn(window, at(8), at(19))).toEqual({ left: 0, width: 100 });
    expect(placeIn(window, at(7), at(8, 33))).toEqual({ left: 0, width: (33 / 660) * 100 });
    expect(placeIn(window, at(20), at(21))).toBeNull();
  });
});
