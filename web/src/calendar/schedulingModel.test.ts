import { describe, expect, it } from "vitest";

import type { PersonBusyWire } from "../api/types.ts";
import { instantOf, wallText } from "./eventEdit.ts";
import {
  clampStart,
  clashes,
  clashWords,
  dayRange,
  floorQuarter,
  gridWindow,
  isCounted,
  placeIn,
  roundQuarter,
  rowSummary,
  shiftDays,
  stateDuring,
  stepQuarter,
  subtract,
  suggestionWords,
  suggestTimes,
  withoutMeeting,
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
      // You are never a clash.
      row("ada@example.test", [{ start: at(10), end: at(12), kind: "busy" }], "organiser"),
      row("lee@example.test", [{ start: at(10), end: at(11), kind: "tentative" }]),
      row("kim@example.test", [{ start: at(11), end: at(12), kind: "busy" }]),
      row("out@other.test", [], "required", "outside"),
    ];
    const found = clashes(rows, at(10, 30), at(11, 30));
    expect(found).toEqual([
      { address: "lee@example.test", kind: "tentative", until: at(11) },
      { address: "kim@example.test", kind: "busy", until: at(12) },
    ]);
    expect(clashWords(found, at(10, 30), "UTC")).toBe(
      "10:30 clashes with lee@example.test (tentative until 11:00) and kim@example.test (busy until 12:00).",
    );
    expect(clashWords(found.slice(1), at(14), "UTC")).toBe(
      "14:00 clashes with kim@example.test (busy until 12:00).",
    );
    // Touching is not clashing.
    expect(clashes(rows, at(12), at(13))).toEqual([]);
    expect(clashWords([], at(12), "UTC")).toBe("");
  });

  it("takes the meeting's own stored time out of every known row", () => {
    const rows = [
      row("ada@example.test", [{ start: at(9), end: at(10), kind: "busy" }], "organiser"),
      row("lee@example.test", [
        { start: at(8), end: at(12), kind: "busy" },
        { start: at(14), end: at(15), kind: "away" },
      ]),
      row("nk@example.test", [], "required", "not_known"),
    ];
    const out = withoutMeeting(rows, { start: at(9), end: at(10) });
    expect(out[0]?.person.busy).toEqual([]);
    expect(out[1]?.person.busy).toEqual([
      { start: at(8), end: at(9), kind: "busy" },
      { start: at(10), end: at(12), kind: "busy" },
      { start: at(14), end: at(15), kind: "away" },
    ]);
    expect(out[2]).toEqual(rows[2]);
    expect(withoutMeeting(rows, null)).toEqual(rows);
    expect(subtract([{ start: at(9), end: at(10), kind: "busy" }], at(8), at(11))).toEqual([]);
  });

  it("does not count a row cut off by a limit, and never reads it as free", () => {
    const cut: SchedulingRow = {
      person: { address: "cut@x.test", you: false, state: "known", busy: [], truncated: true },
      role: "required",
    };
    expect(isCounted(cut)).toBe(false);
    expect(rowSummary(cut, DAY, "UTC")).toBe("Not all known.");
    // Its (missing) busy times do not make a time free for everyone.
    const rows = [cut, row("lee@example.test", [{ start: at(8), end: at(19), kind: "busy" }])];
    expect(suggestTimes(rows, DAY, "UTC", 3600, at(9))).toEqual([]);
  });

  it("moves by quarter hours on the viewer's clock and keeps the meeting in the window", () => {
    expect(floorQuarter(at(9, 10), "UTC")).toBe(at(9));
    expect(roundQuarter(at(9, 10), "UTC")).toBe(at(9, 15));
    expect(stepQuarter(at(9, 10), 1, "UTC")).toBe(at(9, 15));
    expect(stepQuarter(at(9, 10), -1, "UTC")).toBe(at(9));
    expect(stepQuarter(at(9), -1, "UTC")).toBe(at(8, 45));
    // A zone 5:45 ahead of UTC: quarter hours of its own clock.
    expect(wallText(stepQuarter(at(9, 10), 1, "Asia/Kathmandu"), "Asia/Kathmandu").time).toBe(
      "15:00",
    );
    const window = { start: at(8), end: at(19) };
    expect(clampStart(at(7), window, 3600)).toBe(at(8));
    expect(clampStart(at(20), window, 3600)).toBe(at(18));
    expect(clampStart(at(12), window, 3600)).toBe(at(12));
    expect(clampStart(at(12), window, 12 * 3600)).toBe(at(8));
  });

  it("words a suggestion with its weekday", () => {
    expect(suggestionWords(at(14, 30), 3600, "UTC")).toBe("Mon 14:30 – 15:30");
  });

  it("handles the days the clocks change", () => {
    // 28 March 2027: Europe/London skips 01:00 to 02:00 (a 23-hour day).
    const spring = dayRange("2027-03-28", "Europe/London");
    expect(spring && spring.to - spring.from).toBe(23 * 3600);
    // 31 October 2027: 01:00 to 02:00 happens twice (a 25-hour day).
    const autumn = dayRange("2027-10-31", "Europe/London");
    expect(autumn && autumn.to - autumn.from).toBe(25 * 3600);
    // The grid's 8:00 to 19:00 is 11 hours on both.
    const w = gridWindow("2027-03-28", "Europe/London");
    expect(w && w.end - w.start).toBe(11 * 3600);
    expect(w && wallText(w.start, "Europe/London").time).toBe("08:00");
    // Suggestions are on the clock's half hours that day too.
    const free = suggestTimes([], "2027-03-28", "Europe/London", 3600, w?.start ?? 0);
    expect(free.map((t) => wallText(t, "Europe/London").time)).toEqual(["08:00", "08:30", "09:00"]);
    // Next Day from 01:30 the day before lands after the gap, never nowhere.
    const before = instantOf("2027-03-27", "01:30", "Europe/London") ?? 0;
    const next = shiftDays(before, 1, "Europe/London");
    expect(next === null ? null : wallText(next, "Europe/London")).toEqual({
      date: "2027-03-28",
      time: "02:00",
    });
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
