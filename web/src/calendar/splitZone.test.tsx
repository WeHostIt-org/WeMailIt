// A split's Half Done west of UTC (America/New_York), whatever zone the machine running the
// tests is in (review M3): the day it was split at is the series' own day, never the UTC
// midnight of an all-day series read in the viewer's zone.

import { cleanup, render, screen } from "@testing-library/react";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";

import { frameOf } from "../api/fakeCalendar.ts";
import type { OpenTransferWire } from "../api/types.ts";
import { HalfDoneDialog } from "./EventMove.tsx";

beforeAll(() => {
  vi.stubEnv("TZ", "America/New_York");
  // The day is worded without its year only in that same year, so "today" is fixed.
  vi.useFakeTimers({ toFake: ["Date"], now: Date.UTC(2026, 11, 1, 12) });
});

afterEach(() => {
  cleanup();
});

afterAll(() => {
  vi.useRealTimers();
  vi.unstubAllEnvs();
});

/** An all-day series ("Bins", every Tuesday) split at Tuesday 15 December 2026. */
const half = (over: Partial<OpenTransferWire>): OpenTransferWire => ({
  id: "t1",
  account: "a1",
  fromCalendarId: "c1",
  toCalendarId: "c1",
  summary: "Bins",
  why: "removal_unanswered",
  place: "both",
  originalEventId: "e1",
  eventId: "e2",
  canRemove: true,
  deletedId: "d1",
  startedAt: Date.UTC(2026, 11, 1) / 1000,
  // DTSTART;VALUE=DATE:20261215 — UTC midnight, which is 14 December at 19:00 here.
  splitAt: Date.UTC(2026, 11, 15) / 1000,
  ...over,
});

const show = (t: OpenTransferWire) =>
  render(
    <HalfDoneDialog
      transfer={t}
      from="Home"
      to="Home"
      busy={false}
      onKeep={() => undefined}
      onCheck={() => undefined}
      onRemove={() => undefined}
      onClose={() => undefined}
    />,
  );

describe("a split's Half Done west of UTC (America/New_York)", () => {
  it("runs in New York's zone", () => {
    expect(new Date(2026, 11, 15, 12).getTimezoneOffset()).toBe(300);
    expect(new Date(Date.UTC(2026, 11, 15)).getDate()).toBe(14);
  });

  it("names the day the series was split at", () => {
    show(half({}));
    const dialog = screen.getByRole("alertdialog", { name: "The Split Is Not Finished" });
    expect(dialog.textContent).toMatch(/new series from [^.]*15 December on/);
    expect(dialog.textContent).not.toMatch(/14 December/);
  });

  it("says a gone original is not a split, and the copy stays to put back", () => {
    show(
      half({ why: "original_gone", place: "target_only", originalEventId: null, canRemove: false }),
    );
    const dialog = screen.getByRole("alertdialog", { name: "The Original Series Is Gone" });
    expect(dialog.textContent).toMatch(/15 December/);
    expect(dialog.textContent).toMatch(/so this is not a split/);
    expect(dialog.textContent).toMatch(/Leave It As It Is keeps it there, to put back/);
    expect(screen.queryByRole("button", { name: "Finish The Split" })).toBeNull();
  });

  it("the fake words an occurrence in frame seconds, as the server", () => {
    // Local midnight of 15 December here is 05:00 UTC; its frame is UTC midnight.
    expect(frameOf(new Date(2026, 11, 15).getTime() / 1000)).toBe(Date.UTC(2026, 11, 15) / 1000);
    expect(frameOf(new Date(2026, 11, 15, 23, 30).getTime() / 1000)).toBe(
      Date.UTC(2026, 11, 15, 23, 30) / 1000,
    );
  });
});
