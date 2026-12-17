// Moving events (design/mockups/calendar-next.html, view 7): dragging and resizing with
// the pointer, the keyboard (M), the repeating-event and meeting questions, Undo, the
// failures, and moving or copying to another calendar.

import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { mondayOf } from "../api/fakeCalendar.ts";
import { calendarClient, type CalendarClient } from "./calendarClient.ts";
import { CalendarView } from "./CalendarView.tsx";
import {
  dragChange,
  keyChange,
  lengthText,
  NO_CHANGE,
  retimedFields,
  seriesDayProblem,
  tipText,
  whereText,
} from "./eventDrag.ts";

const ZONE = Intl.DateTimeFormat().resolvedOptions().timeZone;
const ME = FAKE_MAILBOX.email;

async function signedIn() {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  fake.calendar.syncedAt(ME, "a1", Math.floor(Date.now() / 1000) - 60);
  const client = calendarClient(fake.mail);
  if (!client) throw new Error("the fake has calendars");
  const monday = new Date(mondayOf(fake.now) * 1000);
  const now = new Date(monday.getFullYear(), monday.getMonth(), monday.getDate() + 2, 10, 20);
  return { fake, client, now };
}

type Props = Parameters<typeof CalendarView>[0];

function show(client: CalendarClient, now: Date, over: Partial<Props> = {}) {
  const props: Props = {
    client,
    phone: false,
    online: true,
    now: () => now,
    weekStart: 1,
    hour12: false,
    zone: ZONE,
    pollMs: 5,
    onStatus: () => undefined,
    ...over,
  };
  return render(<CalendarView {...props} />);
}

const eventButton = (name: string) =>
  screen.findByRole("button", { name: new RegExp(`^${name},`) });
const toastSays = (re: RegExp) =>
  waitFor(() => {
    expect(document.querySelector(".cal-toast")?.textContent ?? "").toMatch(re);
  });
const toastButton = (name: string) =>
  within(document.querySelector<HTMLElement>(".cal-toast") ?? document.body).getByRole("button", {
    name,
  });
const puts = (fake: FakeServer, id: string) =>
  fake.exchanges.filter((e) => e.method === "PUT" && e.path.endsWith(`/events/${id}`));
const transfers = (fake: FakeServer) =>
  fake.exchanges.filter((e) => e.method === "POST" && e.path.endsWith("/transfer"));
/** The choices sent for open moves (Remove The Original, Check Again, Keep Both). */
const choices = (fake: FakeServer) =>
  fake.exchanges
    .filter((e) => e.method === "POST" && e.path.includes("/calendars/transfers/"))
    .map((e) => (e.request as { choice?: string } | undefined)?.choice);

// jsdom lays nothing out: each day column of the week is 100 px wide and 1440 px high
// (a pixel a minute), side by side from x = 0; a calendar of the list can stand in.
let dropOn: HTMLElement | null = null;
function layOut() {
  const cols = [...document.querySelectorAll<HTMLElement>('[data-drop-kind="time"]')];
  cols.forEach((c, i) => {
    c.getBoundingClientRect = () =>
      ({
        top: 0,
        height: 1440,
        left: i * 100,
        width: 100,
        right: i * 100 + 100,
        bottom: 1440,
      }) as DOMRect;
  });
  document.elementFromPoint = (x: number) => dropOn ?? cols[Math.floor(x / 100)] ?? null;
}
const at = (day: number, minute: number) => ({ clientX: day * 100 + 50, clientY: minute });

/** A drag: once the event lifts, it is drawn again where it would land (a new element),
 * so the rest of the drag goes to the page, as it does in a browser. */
function drag(el: HTMLElement, from: { clientX: number; clientY: number }, to: typeof from) {
  layOut();
  fireEvent.pointerDown(el, { pointerType: "mouse", button: 0, pointerId: 1, ...from });
  fireEvent.pointerMove(el, { pointerType: "mouse", pointerId: 1, ...to });
  fireEvent.pointerMove(document, { pointerType: "mouse", pointerId: 1, ...to });
  fireEvent.pointerUp(document, { pointerType: "mouse", pointerId: 1, ...to });
}

beforeAll(() => {
  Element.prototype.scrollIntoView = () => undefined;
});

beforeEach(() => {
  localStorage.clear();
  dropOn = null;
});

afterEach(() => {
  // @ts-expect-error -- jsdom has none; the tests' own is removed again.
  delete document.elementFromPoint;
});

describe("moving events: the arithmetic", () => {
  it("snaps to quarters (Alt: five minutes), resizes no shorter than 15 minutes", () => {
    const o = { start: 0, end: 30 * 60, allDay: false };
    const day = new Date(2026, 11, 1);
    // Start 01:00 local is not needed: only the differences count.
    expect(
      dragChange(o, { day, minute: 600 }, { day, minute: 607 }, false, false).minutes % 15,
    ).toBe(0);
    expect(dragChange(o, { day, minute: 600 }, { day, minute: 607 }, true, false).minutes % 5).toBe(
      0,
    );
    const shorter = dragChange(o, { day, minute: 600 }, { day, minute: 400 }, false, true);
    expect(30 + shorter.length).toBe(15);
    const next = new Date(2026, 11, 2);
    expect(dragChange(o, { day, minute: 600 }, { day: next, minute: null }, false, false)).toEqual({
      days: 1,
      minutes: 0,
      length: 0,
    });
  });

  it("keys: arrows move, Shift with Up or Down changes the length, all-day by days", () => {
    const timed = { start: 0, end: 3600, allDay: false };
    expect(keyChange(NO_CHANGE, timed, "ArrowDown", false, false)).toEqual({
      days: 0,
      minutes: 15,
      length: 0,
    });
    expect(keyChange(NO_CHANGE, timed, "ArrowDown", true, false)).toEqual({
      days: 0,
      minutes: 0,
      length: 15,
    });
    expect(keyChange(NO_CHANGE, timed, "ArrowRight", false, false)).toEqual({
      days: 1,
      minutes: 0,
      length: 0,
    });
    expect(keyChange(NO_CHANGE, timed, "x", false, false)).toBeNull();
    const allDay = { start: 0, end: 86_400, allDay: true };
    expect(keyChange(NO_CHANGE, allDay, "ArrowDown", false, false)).toBeNull();
    expect(keyChange(NO_CHANGE, allDay, "ArrowDown", true, false)).toEqual({
      days: 0,
      minutes: 0,
      length: 1,
    });
    // Never shorter than one day.
    expect(keyChange(NO_CHANGE, allDay, "ArrowUp", true, false)).toEqual({
      days: 0,
      minutes: 0,
      length: 0,
    });
  });

  it("the editor's fields: times in the event's zone, all-day dates, nonsense refused", () => {
    const f = {
      summary: "X",
      location: "",
      description: "",
      allDay: false,
      startDate: "2026-12-01",
      startTime: "10:00",
      endDate: "2026-12-01",
      endTime: "11:00",
      startZone: "Europe/Berlin",
      endZone: "Europe/Berlin",
      repeat: { kind: "none" },
      attendees: [],
      reminder: null,
      free: false,
    } as unknown as Parameters<typeof retimedFields>[0];
    expect(retimedFields(f, { days: 1, minutes: 30, length: 15 })).toMatchObject({
      startDate: "2026-12-02",
      startTime: "10:30",
      endDate: "2026-12-02",
      endTime: "11:45",
    });
    expect(retimedFields(f, { days: 0, minutes: 0, length: -60 })).toBeNull();
    expect(
      retimedFields(
        { ...f, allDay: true, endDate: "2026-12-02" },
        { days: 2, minutes: 0, length: 1 },
      ),
    ).toMatchObject({ startDate: "2026-12-03", endDate: "2026-12-05" });
  });

  const series = (
    startDate: string,
    repeat: Record<string, unknown>,
    over: Record<string, unknown> = {},
  ) =>
    ({
      summary: "S",
      location: "",
      description: "",
      allDay: false,
      startDate,
      startTime: "09:00",
      endDate: startDate,
      endTime: "10:00",
      startZone: "Europe/Berlin",
      endZone: "Europe/Berlin",
      repeat: { kind: "rule", interval: 1, ...repeat },
      attendees: [],
      reminder: null,
      free: false,
      ...over,
    }) as unknown as Parameters<typeof seriesDayProblem>[0];

  it("the whole series moves to another day only where every day of it follows (H2)", () => {
    const day = { days: 1, minutes: 0, length: 0 };
    const later = { days: 0, minutes: 90, length: 0 };
    // 2026-11-30 is a Monday.
    const mwf = series("2026-11-30", { frequency: "weekly", byDay: ["MO", "WE", "FR"] });
    expect(seriesDayProblem(mwf, day)).toMatch(/repeats on more than one day/);
    // Later the same day: always offered.
    expect(seriesDayProblem(mwf, later)).toBeNull();
    const weekdays = series("2026-11-30", {
      frequency: "weekly",
      byDay: ["MO", "TU", "WE", "TH", "FR"],
    });
    expect(seriesDayProblem(weekdays, day)).not.toBeNull();
    const daily = series("2026-11-30", { frequency: "daily", byDay: ["MO", "TU", "WE"] });
    expect(seriesDayProblem(daily, day)).not.toBeNull();
    expect(seriesDayProblem(series("2026-11-30", { frequency: "daily" }), day)).toBeNull();
    // Every week on its own weekday: it follows the start.
    const weekly = series("2026-11-30", { frequency: "weekly", byDay: ["MO"] });
    expect(seriesDayProblem(weekly, day)).toBeNull();
    // Across a change of the clocks (Berlin, 29 March 2026): still the same days.
    const spring = series("2026-03-28", { frequency: "weekly", byDay: ["SA"] });
    expect(seriesDayProblem(spring, day)).toBeNull();
    expect(retimedFields(spring, day)).toMatchObject({
      startDate: "2026-03-29",
      startTime: "09:00",
      repeat: { byDay: ["SU"] },
    });
    // A late evening moved past midnight is a change of day too.
    const evening = series("2026-11-30", { frequency: "weekly", byDay: ["MO", "TH"] });
    expect(seriesDayProblem(evening, { days: 0, minutes: 15 * 60 + 30, length: 0 })).not.toBeNull();
    // All-day: the same rules by date.
    const allDay = series(
      "2026-11-30",
      { frequency: "weekly", byDay: ["MO", "WE"] },
      { allDay: true, endDate: "2026-12-01", startTime: "", endTime: "" },
    );
    expect(seriesDayProblem(allDay, day)).not.toBeNull();
    const allDayWeekly = series(
      "2026-11-30",
      { frequency: "weekly", byDay: ["MO"] },
      { allDay: true, endDate: "2026-12-01", startTime: "", endTime: "" },
    );
    expect(seriesDayProblem(allDayWeekly, day)).toBeNull();
    // Monthly: on its day up to the 28th; never a weekday's place in the month.
    expect(
      seriesDayProblem(series("2026-11-15", { frequency: "monthly", byMonthDay: [15] }), day),
    ).toBeNull();
    expect(
      seriesDayProblem(series("2026-11-28", { frequency: "monthly", byMonthDay: [28] }), day),
    ).toMatch(/Not every month has this day/);
    expect(
      seriesDayProblem(series("2026-11-11", { frequency: "monthly", byDay: ["2WE"] }), day),
    ).not.toBeNull();
    // A rule made elsewhere, kept as it is.
    expect(seriesDayProblem(series("2026-11-30", {}, { repeat: { kind: "kept" } }), day)).toMatch(
      /does not know every day/,
    );
  });

  it("the tip while resizing says the end and the length; a resize past midnight", () => {
    const start = new Date(2026, 10, 30, 11, 0).getTime() / 1000;
    const o = {
      key: "x@1",
      start,
      end: start + 105 * 60,
      allDay: false,
    } as unknown as Parameters<typeof tipText>[0];
    expect(tipText(o, false, true)).toBe("Ends 12:45 · 1 h 45 min");
    expect(lengthText(45)).toBe("45 min");
    expect(lengthText(120)).toBe("2 h");
    // Grabbed at 12:45 in Monday's column, let go at 01:00 in Tuesday's.
    const late = { start, end: start + 105 * 60, allDay: false };
    const change = dragChange(
      late,
      { day: new Date(2026, 10, 30), minute: 765 },
      { day: new Date(2026, 11, 1), minute: 60 },
      false,
      true,
    );
    // The end at 01:00 the next day: 14 hours after the start, 735 minutes longer (L3).
    expect(change).toEqual({ days: 0, minutes: 0, length: 14 * 60 - 105 });
    // The date is said with the day: a move of a week reads differently.
    expect(whereText(o, false)).toMatch(/^Monday 30 \S+ 11:00$/);
  });
});

describe("moving events: the pointer", () => {
  it("drags an event to another day and time, saves on drop, Undo puts it back", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const dentist = await eventButton("Dentist");
    // Dentist: Wednesday 10:15 – 10:45 → Thursday 14:00.
    drag(dentist, at(2, 615), at(3, 840));
    await toastSays(/^“Dentist” moved to Thursday \d+ \S+ 14:00\./);
    expect(puts(fake, "e7")).toHaveLength(1);
    expect(puts(fake, "e7")[0]?.request).toMatchObject({
      revision: expect.any(String) as string,
      fields: { startTime: "14:00", endTime: "14:30" },
    });
    // The click a browser sends after the drag does not open the details.
    fireEvent.click(await eventButton("Dentist"));
    expect(screen.queryByRole("complementary", { name: "Dentist" })).toBeNull();
    fireEvent.click(toastButton("Undo"));
    await toastSays(/^“Dentist” is back on Wednesday \d+ \S+ 10:15\./);
    expect(puts(fake, "e7")).toHaveLength(2);
    expect(puts(fake, "e7")[1]?.request).toMatchObject({
      fields: { startTime: "10:15", endTime: "10:45" },
    });
  });

  it("a press that moves less than the threshold is a click: it opens, nothing moves", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const dentist = await eventButton("Dentist");
    layOut();
    fireEvent.pointerDown(dentist, {
      pointerType: "mouse",
      button: 0,
      pointerId: 1,
      ...at(2, 615),
    });
    fireEvent.pointerMove(dentist, {
      pointerType: "mouse",
      pointerId: 1,
      clientX: 252,
      clientY: 618,
    });
    fireEvent.pointerUp(dentist, {
      pointerType: "mouse",
      pointerId: 1,
      clientX: 252,
      clientY: 618,
    });
    fireEvent.click(dentist);
    expect(await screen.findByRole("complementary", { name: "Dentist" })).toBeTruthy();
    expect(puts(fake, "e7")).toHaveLength(0);
  });

  it("resizes by the bottom edge: the end moves, the start stays", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const dentist = await eventButton("Dentist");
    const grip = dentist.querySelector<HTMLElement>(".ev-grip");
    expect(grip).not.toBeNull();
    if (!grip) return;
    drag(grip, at(2, 645), at(2, 705));
    await toastSays(/^“Dentist” moved to Wednesday \d+ \S+ 10:15\./);
    expect(puts(fake, "e7")[0]?.request).toMatchObject({
      fields: { startTime: "10:15", endTime: "11:45" },
    });
  });

  it("a read-only event does not lift: it says why and offers a copy", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const closed = await eventButton("Office Closed");
    layOut();
    fireEvent.pointerDown(closed, { pointerType: "mouse", button: 0, pointerId: 1, ...at(4, 0) });
    fireEvent.pointerMove(closed, { pointerType: "mouse", pointerId: 1, ...at(3, 0) });
    fireEvent.pointerUp(closed, { pointerType: "mouse", pointerId: 1, ...at(3, 0) });
    await toastSays(
      /^“Office Closed” is in a calendar shared with you read only, so it cannot be moved\./,
    );
    expect(fake.exchanges.some((e) => e.method === "PUT")).toBe(false);
    fireEvent.click(toastButton("Copy To My Calendar"));
    const picker = await screen.findByRole("dialog", { name: "Copy To My Calendar" });
    expect(within(picker).getByRole("radio", { name: /Company Holidays/ })).toBeDisabled();
    fireEvent.click(within(picker).getByRole("radio", { name: /Family/ }));
    fireEvent.click(within(picker).getByRole("button", { name: "Copy" }));
    await toastSays(/^“Office Closed” copied to Family\./);
    expect(transfers(fake)[0]?.request).toEqual({ calendarId: "k5", mode: "copy" });
  });

  it("a failed save: the event goes back, the note says so, Try Again saves it", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    fake.calendar.failWrites = 502;
    drag(await eventButton("Dentist"), at(2, 615), at(2, 675));
    await toastSays(/^“Dentist” could not be moved: .* It is back on Wednesday \d+ \S+ 10:15\./);
    fake.calendar.failWrites = null;
    fireEvent.click(toastButton("Try Again"));
    await toastSays(/^“Dentist” moved to Wednesday \d+ \S+ 11:15\./);
  });

  it("Changed Elsewhere: nothing saved; Move It Anyway moves the version there now", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    fake.calendar.changedElsewhere.add("e7");
    drag(await eventButton("Dentist"), at(2, 615), at(2, 675));
    const conflict = await screen.findByRole("alertdialog", { name: /Was Changed Elsewhere$/ });
    expect(within(conflict).getByRole("button", { name: "Cancel The Move" })).toBeTruthy();
    fireEvent.click(within(conflict).getByRole("button", { name: "Move It Anyway" }));
    await toastSays(/^“Dentist” moved to Wednesday \d+ \S+ 11:15\./);
    // Only the time change is made again, over the version there now (review M7).
    expect(puts(fake, "e7").at(-1)?.request).toMatchObject({
      fields: { startTime: "11:15", summary: "Dentist (Changed Elsewhere)" },
      base: { summary: "Dentist (Changed Elsewhere)" },
    });
  });

  it("let go outside the days and the calendars: nothing moves (L2)", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    drag(await eventButton("Dentist"), at(2, 615), at(9, 700));
    await waitFor(() => {
      expect(screen.getByText(/let go outside the calendar, so it did not move\./)).toBeTruthy();
    });
    expect(fake.exchanges.some((e) => e.method === "PUT")).toBe(false);
  });

  it("a press let go elsewhere before it lifted never blocks the next drag (L1)", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const dentist = await eventButton("Dentist");
    layOut();
    fireEvent.pointerDown(dentist, {
      pointerType: "mouse",
      button: 0,
      pointerId: 1,
      ...at(2, 615),
    });
    // Let go outside the event (the element never hears it).
    fireEvent.pointerUp(document, { pointerType: "mouse", pointerId: 1, ...at(5, 100) });
    await act(async () => {
      await new Promise((r) => setTimeout(r, 0));
    });
    drag(await eventButton("Dentist"), at(2, 615), at(2, 675));
    await toastSays(/^“Dentist” moved to Wednesday \d+ \S+ 11:15\./);
    expect(puts(fake, "e7")).toHaveLength(1);
  });

  it("dropped on a calendar of the list: moved there; Ctrl copies", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const dentist = await eventButton("Dentist");
    dropOn = document.querySelector<HTMLElement>('[data-cal-drop="k5"]');
    drag(dentist, at(2, 615), at(2, 700));
    await toastSays(/^“Dentist” moved to Family\./);
    expect(transfers(fake)[0]?.request).toMatchObject({ calendarId: "k5", mode: "move" });
    expect(puts(fake, "e7")).toHaveLength(0);
  });
});

describe("moving events: the keyboard", () => {
  it("M, the arrows and Shift change it; Enter saves once; Escape cancels", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    let dentist = await eventButton("Dentist");
    dentist.focus();
    fireEvent.keyDown(dentist, { key: "m" });
    await waitFor(() => {
      expect(
        screen.getByText(/^Moving “Dentist”: Wednesday \d+ \S+ 10:15\. Arrows move it/),
      ).toBeTruthy();
    });
    fireEvent.keyDown(document.activeElement ?? dentist, { key: "Escape" });
    expect(fake.exchanges.some((e) => e.method === "PUT")).toBe(false);
    // Again: an hour later, 15 minutes longer, Enter twice saves once.
    dentist = await eventButton("Dentist");
    dentist.focus();
    fireEvent.keyDown(dentist, { key: "M" });
    for (let i = 0; i < 4; i++)
      fireEvent.keyDown(document.activeElement ?? dentist, { key: "ArrowDown" });
    fireEvent.keyDown(document.activeElement ?? dentist, { key: "ArrowDown", shiftKey: true });
    await waitFor(() => {
      expect(screen.getByText(/^Moving “Dentist”: Wednesday \d+ \S+ 11:15\./)).toBeTruthy();
    });
    const moving = document.activeElement as HTMLElement;
    fireEvent.keyDown(moving, { key: "Enter" });
    fireEvent.keyDown(moving, { key: "Enter" });
    await toastSays(/^“Dentist” moved to Wednesday \d+ \S+ 11:15\./);
    expect(puts(fake, "e7")).toHaveLength(1);
    expect(puts(fake, "e7")[0]?.request).toMatchObject({
      fields: { startTime: "11:15", endTime: "12:00" },
    });
  });

  it("a keyboard move always has a way out: Escape anywhere, the focus leaving (M6)", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const startMove = async () => {
      const dentist = await eventButton("Dentist");
      dentist.focus();
      fireEvent.keyDown(dentist, { key: "m" });
      await waitFor(() => {
        expect(screen.getByText(/^Moving “Dentist”/)).toBeTruthy();
      });
    };
    await startMove();
    // Escape from outside the event.
    fireEvent.keyDown(document.body, { key: "Escape" });
    await waitFor(() => {
      expect(screen.getByText(/^The move of “Dentist” was cancelled\.$/)).toBeTruthy();
    });
    // The focus goes elsewhere: cancelled, and said.
    await startMove();
    const swim = await eventButton("Swimming");
    act(() => {
      swim.focus();
    });
    await waitFor(() => {
      expect(screen.getByText(/cancelled: the focus left the event\./)).toBeTruthy();
    });
    // Dragging still works afterwards.
    drag(await eventButton("Dentist"), at(2, 615), at(2, 675));
    await toastSays(/^“Dentist” moved to Wednesday \d+ \S+ 11:15\./);
    expect(fake.exchanges.filter((e) => e.method === "PUT")).toHaveLength(1);
  });

  it("arrows past the days shown: the view follows the event", async () => {
    const { client, now } = await signedIn();
    show(client, now);
    const dentist = await eventButton("Dentist");
    dentist.focus();
    fireEvent.keyDown(dentist, { key: "m" });
    // Wednesday → next Monday.
    for (let i = 0; i < 5; i++)
      fireEvent.keyDown(document.activeElement ?? dentist, { key: "ArrowRight" });
    await waitFor(() => {
      expect(screen.getByText(/^Moving “Dentist”: Monday \d+ \S+ 10:15\./)).toBeTruthy();
    });
    await waitFor(() => {
      expect((document.activeElement as HTMLElement | null)?.dataset.key ?? "").toMatch(/^e7@/);
    });
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    await waitFor(() => {
      expect(screen.getByText(/was cancelled\.$/)).toBeTruthy();
    });
  });

  it("offline: nothing moves, and it says so", async () => {
    const { client, now } = await signedIn();
    show(client, now, { online: false });
    const dentist = await eventButton("Dentist");
    fireEvent.keyDown(dentist, { key: "m" });
    await toastSays(/^You are offline\. Events can be moved again when the connection is back\./);
  });

  it("an invitation is the organizer's to move", async () => {
    const { client, now } = await signedIn();
    show(client, now);
    fireEvent.keyDown(await eventButton("Call With Supplier"), { key: "m" });
    await toastSays(/only the organizer can move it/);
  });
});

describe("moving events: the questions", () => {
  it("a repeating event asks; Only This One is chosen first and moves that day only", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const swim = await eventButton("Swimming");
    swim.focus();
    fireEvent.keyDown(swim, { key: "m" });
    fireEvent.keyDown(document.activeElement ?? swim, { key: "ArrowDown" });
    fireEvent.keyDown(document.activeElement ?? swim, { key: "Enter" });
    const ask = await screen.findByRole("alertdialog", { name: "Move A Repeating Event" });
    expect(within(ask).getByRole("radio", { name: /^Only This One/ })).toBeChecked();
    fireEvent.click(within(ask).getByRole("button", { name: "Move" }));
    await toastSays(/^“Swimming” moved to Friday \d+ \S+ 17:45\./);
    expect(puts(fake, "e11")[0]?.request).toMatchObject({
      occurrence: expect.any(Number) as number,
      fields: { startTime: "17:45" },
    });
  });

  it("All Events In The Series moves the series", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const swim = await eventButton("Swimming");
    swim.focus();
    fireEvent.keyDown(swim, { key: "m" });
    fireEvent.keyDown(document.activeElement ?? swim, { key: "ArrowUp" });
    fireEvent.keyDown(document.activeElement ?? swim, { key: "Enter" });
    const ask = await screen.findByRole("alertdialog", { name: "Move A Repeating Event" });
    fireEvent.click(within(ask).getByRole("radio", { name: /^All Events In The Series/ }));
    fireEvent.click(within(ask).getByRole("button", { name: "Move" }));
    await toastSays(/^“Swimming” moved to Friday \d+ \S+ 17:15\./);
    expect(puts(fake, "e11")[0]?.request).toMatchObject({
      occurrence: null,
      fields: { startTime: "17:15" },
    });
  });

  const moveSwimming = async (key: string) => {
    const swim = await eventButton("Swimming");
    swim.focus();
    fireEvent.keyDown(swim, { key: "m" });
    fireEvent.keyDown(document.activeElement ?? swim, { key });
    fireEvent.keyDown(document.activeElement ?? swim, { key: "Enter" });
    return screen.findByRole("alertdialog", { name: "Move A Repeating Event" });
  };
  const splits = (fake: FakeServer) =>
    fake.exchanges.filter((e) => e.method === "POST" && e.path.endsWith("/split"));

  it("the three choices in order; This One And All After It splits the series there", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const ask = await moveSwimming("ArrowDown");
    const radios = within(ask)
      .getAllByRole("radio")
      .map((r) => r.closest("label")?.textContent ?? "");
    expect(
      radios.map((t) => /^(Only This One|This One And All After It|All Events)/.exec(t)?.[1]),
    ).toEqual(["Only This One", "This One And All After It", "All Events"]);
    fireEvent.click(within(ask).getByRole("radio", { name: /^This One And All After It/ }));
    fireEvent.click(within(ask).getByRole("button", { name: "Move" }));
    await toastSays(/^“Swimming” moved to Friday \d+ \S+ 17:45, and the days after it with it\./);
    expect(splits(fake)[0]?.request).toMatchObject({
      occurrence: expect.any(Number) as number,
      base: { startTime: "17:30" },
      fields: { startTime: "17:45", repeat: { kind: "rule", frequency: "weekly" } },
    });
    // Nothing is changed with a PUT of the series or the day.
    expect(puts(fake, "e11")).toHaveLength(0);
    // The original now ends before that day; the new series starts on it.
    const series = await fake.mail.eventEditor?.("e11");
    expect(series?.fields?.repeat).toMatchObject({
      kind: "rule",
      until: expect.any(String) as string,
    });
  });

  it("a split that stops half way: Finish The Split ends the original", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    fake.calendar.halfDone = "removal_unanswered";
    const ask = await moveSwimming("ArrowDown");
    fireEvent.click(within(ask).getByRole("radio", { name: /^This One And All After It/ }));
    fireEvent.click(within(ask).getByRole("button", { name: "Move" }));
    const half = await screen.findByRole("alertdialog", { name: "The Split Is Not Finished" });
    expect(half.textContent).toMatch(/has a new series from .+ on, and the original series/);
    fake.calendar.halfDone = null;
    fireEvent.click(within(half).getByRole("button", { name: "Finish The Split" }));
    await toastSays(/^“Swimming” is split now/);
    expect(choices(fake)).toEqual(["remove_original"]);
  });

  it("a split whose original is gone is not called a split", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    fake.calendar.halfDone = "original_gone";
    const ask = await moveSwimming("ArrowDown");
    fireEvent.click(within(ask).getByRole("radio", { name: /^This One And All After It/ }));
    fireEvent.click(within(ask).getByRole("button", { name: "Move" }));
    const half = await screen.findByRole("alertdialog", { name: "The Original Series Is Gone" });
    expect(half.textContent).toMatch(/so this is not a split/);
    expect(half.textContent).toMatch(/Leave It As It Is keeps it there, to put back/);
    expect(within(half).queryByRole("button", { name: "Finish The Split" })).toBeNull();
    fake.calendar.halfDone = null;
    fireEvent.click(within(half).getByRole("button", { name: "Leave It As It Is" }));
    await waitFor(() => {
      expect(screen.queryByRole("alertdialog")).toBeNull();
    });
    expect(choices(fake)).toEqual(["keep_both"]);
  });

  it("split at the series' first day: the whole series changes", async () => {
    const fakeFirst = await signedIn();
    const s = await fakeFirst.fake.mail.eventEditor?.("e11");
    const first = await fakeFirst.fake.mail.splitSeries?.("e11", {
      // Frame seconds: the wall-clock start written as if it were UTC.
      occurrence: Math.floor(
        new Date(`${s?.fields?.startDate ?? ""}T${s?.fields?.startTime ?? ""}Z`).getTime() / 1000,
      ),
      revision: s?.revision ?? "",
      base: s?.fields ?? ({} as never),
      fields: { ...(s?.fields ?? ({} as never)), summary: "Swimming Lessons" },
    });
    expect(first?.outcome).toBe("split");
    expect(first?.eventId).toBe("e11");
    expect((await fakeFirst.fake.mail.eventEditor?.("e11"))?.fields?.summary).toBe(
      "Swimming Lessons",
    );
  });

  it("a meeting you organize: nothing is sent without the choice", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const keys = async () => {
      const budget = await eventButton("Budget Review");
      budget.focus();
      fireEvent.keyDown(budget, { key: "m" });
      fireEvent.keyDown(document.activeElement ?? budget, { key: "ArrowDown" });
      fireEvent.keyDown(document.activeElement ?? budget, { key: "Enter" });
      return screen.findByRole("alertdialog", { name: "Send The New Time To 3 People?" });
    };
    let ask = await keys();
    expect(within(ask).getByText(/Lee Chen|lee\.chen@example\.test/)).toBeTruthy();
    fireEvent.click(within(ask).getByRole("button", { name: "Cancel The Move" }));
    await waitFor(() => {
      expect(screen.queryByRole("alertdialog")).toBeNull();
    });
    expect(puts(fake, "e5")).toHaveLength(0);
    // Edit The Event First: the editor with the new time, nothing saved yet.
    ask = await keys();
    fireEvent.click(within(ask).getByRole("button", { name: "Edit The Event First" }));
    const editor = await screen.findByRole("dialog", { name: "Edit Event" });
    expect(within(editor).getByDisplayValue("10:15")).toBeTruthy();
    expect(puts(fake, "e5")).toHaveLength(0);
    fireEvent.click(within(editor).getByRole("button", { name: "Cancel" }));
    const discard = await screen.findByRole("alertdialog", { name: /Discard Your Changes/ });
    fireEvent.click(within(discard).getByRole("button", { name: /^Discard/ }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Edit Event" })).toBeNull();
    });
    // Move And Send.
    ask = await keys();
    fireEvent.click(within(ask).getByRole("button", { name: "Move And Send" }));
    await toastSays(
      /^“Budget Review” moved to Wednesday \d+ \S+ 10:15\. The people invited are told\./,
    );
    expect(puts(fake, "e5")).toHaveLength(1);
    // Undo asks again (the old time would go out too).
    fireEvent.click(toastButton("Undo"));
    expect(
      await screen.findByRole("alertdialog", { name: "Send The Old Time To 3 People?" }),
    ).toBeTruthy();
    expect(puts(fake, "e5")).toHaveLength(1);
  });
});

describe("moving events: another calendar", () => {
  it("Move To Calendar…: its own and read-only calendars cannot be chosen; Undo moves it back", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    fireEvent.click(await eventButton("Dentist"));
    const pane = await screen.findByRole("complementary", { name: "Dentist" });
    fireEvent.click(within(pane).getByRole("button", { name: "Move To Calendar…" }));
    const picker = await screen.findByRole("dialog", { name: "Move To Calendar" });
    expect(within(picker).getByRole("radio", { name: /^Personal Calendar/ })).toBeDisabled();
    expect(within(picker).getByText("(Its Calendar Now)", { exact: false })).toBeTruthy();
    expect(within(picker).getByRole("radio", { name: /^Company Holidays/ })).toBeDisabled();
    // Company Holidays and Sam Lee are shared read only.
    expect(within(picker).getAllByText("(Read Only)", { exact: false })).toHaveLength(2);
    fireEvent.click(within(picker).getByRole("radio", { name: /^Family/ }));
    fireEvent.click(within(picker).getByRole("button", { name: "Move" }));
    await toastSays(/^“Dentist” moved to Family\./);
    expect(transfers(fake)[0]?.request).toMatchObject({
      calendarId: "k5",
      mode: "move",
      revision: expect.any(String) as string,
    });
    fireEvent.click(toastButton("Undo"));
    await toastSays(/^“Dentist” moved to Personal Calendar\./);
    expect(transfers(fake)[1]?.request).toMatchObject({ calendarId: "k1", mode: "move" });
  });

  const moveToFamily = async () => {
    fireEvent.click(await eventButton("Dentist"));
    const pane = await screen.findByRole("complementary", { name: "Dentist" });
    fireEvent.click(within(pane).getByRole("button", { name: "Move To Calendar…" }));
    const picker = await screen.findByRole("dialog", { name: "Move To Calendar" });
    fireEvent.click(within(picker).getByRole("radio", { name: /^Family/ }));
    fireEvent.click(within(picker).getByRole("button", { name: "Move" }));
  };

  it("a move that stops half way says only what is known; Keep Both keeps them", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    fake.calendar.halfDone = "original_changed";
    await moveToFamily();
    const half = await screen.findByRole("alertdialog", {
      name: "In Family And Still In Personal Calendar",
    });
    expect(half.textContent).toMatch(/“?Dentist”? is in both Family and Personal Calendar\./);
    expect(within(half).getByText(/changed on the mail server after it was read/)).toBeTruthy();
    // The original changed: it is never offered for removal (review M5).
    expect(within(half).queryByRole("button", { name: "Remove The Original" })).toBeNull();
    fireEvent.click(within(half).getByRole("button", { name: "Keep Both" }));
    await waitFor(() => {
      expect(screen.queryByRole("alertdialog")).toBeNull();
    });
    expect(fake.exchanges.some((e) => e.method === "DELETE")).toBe(false);
    expect(choices(fake)).toEqual(["keep_both"]);
  });

  it("half done with the copy checked: Remove The Original finishes the move", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    fake.calendar.halfDone = "not_removed";
    await moveToFamily();
    const half = await screen.findByRole("alertdialog", {
      name: "In Family And Still In Personal Calendar",
    });
    fireEvent.click(within(half).getByRole("button", { name: "Remove The Original" }));
    await toastSays(/^“Dentist” is in Family now; the move is finished\./);
    expect(choices(fake)).toEqual(["remove_original"]);
  });

  it("a move left open is shown again when the Calendar opens", async () => {
    const { fake, client, now } = await signedIn();
    fake.calendar.halfDone = "interrupted";
    const e7 = await fake.mail.eventEditor?.("e7");
    await fake.mail.transferEvent?.("e7", {
      calendarId: "k5",
      mode: "move",
      revision: e7?.revision ?? "",
    });
    fake.calendar.halfDone = null;
    show(client, now);
    const half = await screen.findByRole("alertdialog", {
      name: "In Family And Still In Personal Calendar",
    });
    expect(
      within(half).getByText(/WeMailIt was closed while the event was being moved\./),
    ).toBeTruthy();
    // Later: the move stays open for next time.
    fireEvent.click(within(half).getByRole("button", { name: "Later" }));
    expect(await fake.mail.openTransfers?.()).toHaveLength(1);
  });

  it("a move without an answer does not say the event is still where it was", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    fireEvent.click(await eventButton("Dentist"));
    const pane = await screen.findByRole("complementary", { name: "Dentist" });
    fireEvent.click(within(pane).getByRole("button", { name: "Move To Calendar…" }));
    const picker = await screen.findByRole("dialog", { name: "Move To Calendar" });
    fireEvent.click(within(picker).getByRole("radio", { name: /^Family/ }));
    fake.calendar.failWrites = 502;
    await act(async () => {
      fireEvent.click(within(picker).getByRole("button", { name: "Move" }));
      await Promise.resolve();
    });
    // A 502 is no answer: whether anything changed is not known (review M1).
    const notice = await screen.findByRole("dialog", { name: "The Mail Server Did Not Answer" });
    expect(within(notice).getByText(/cannot tell whether anything changed/)).toBeTruthy();
    expect(within(notice).queryByText(/It is still in/)).toBeNull();
  });
});
