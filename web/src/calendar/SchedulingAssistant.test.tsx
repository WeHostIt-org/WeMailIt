// The Scheduling Assistant (calendar-next.html, view 4) against the fake server: busy times
// shown as busy, tentative or away only, outside people never asked, suggestions, Next Day,
// the band moved with the keyboard, the phone's list, and every way it can fail.

import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { mondayOf } from "../api/fakeCalendar.ts";
import type { FreeBusyRequestWire, FreeBusyWire } from "../api/types.ts";
import { calendarClient } from "./calendarClient.ts";
import { CalendarView } from "./CalendarView.tsx";
import { SchedulingAssistant, type SchedulingAssistantProps } from "./SchedulingAssistant.tsx";

const ME = FAKE_MAILBOX.email;
const ZONE = Intl.DateTimeFormat().resolvedOptions().timeZone;
const LEE = "lee@example.test";
const OUT = "out@elsewhere.test";
/** 7 June 2027, 00:00 UTC (a Monday); your own busy times are given, not the fake's events. */
const DAY = Date.UTC(2027, 5, 7) / 1000;
const at = (h: number, m = 0) => DAY + h * 3600 + m * 60;

async function setUp() {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  fake.calendar.syncedAt(ME, "a1", Math.floor(Date.now() / 1000) - 60);
  const client = calendarClient(fake.mail);
  const ask = client?.write?.freeBusy;
  if (!client || !ask) throw new Error("the fake has busy times");
  const list = await client.calendars();
  const calendarId = list.accounts[0]?.calendars[0]?.id ?? "";
  fake.calendar.freeBusy.setBusy(ME, []);
  return { fake, ask, calendarId };
}

function show(over: Partial<SchedulingAssistantProps> & Pick<SchedulingAssistantProps, "ask">) {
  const onMove = vi.fn<(start: number) => void>();
  const props: SchedulingAssistantProps = {
    calendarId: "c1",
    people: [LEE, OUT],
    start: at(9),
    end: at(10),
    zone: "UTC",
    phone: false,
    online: true,
    onMove,
    ...over,
  };
  const view = render(<SchedulingAssistant {...props} />);
  return { view, onMove, props };
}

beforeEach(() => {
  localStorage.clear();
});

describe("the Scheduling Assistant", () => {
  it("shows busy times only, and never asks about people outside your mail server", async () => {
    const { fake, ask, calendarId } = await setUp();
    fake.calendar.freeBusy.setBusy(LEE, [
      { start: at(9, 30), end: at(10, 30), kind: "busy" },
      { start: at(13), end: at(14), kind: "tentative" },
      { start: at(16), end: at(19), kind: "away" },
    ]);
    const { onMove } = show({ ask, calendarId });
    const grid = await screen.findByRole("group", { name: /^Busy times on/ });
    expect(await within(grid).findByText(LEE)).toBeTruthy();
    // Each row has words for a screen reader.
    expect(
      within(grid).getByText("Busy 09:30 to 10:30, Tentative 13:00 to 14:00, Away 16:00 to 19:00."),
    ).toBeTruthy();
    expect(within(grid).getAllByText("Not known: outside your mail server").length).toBe(1);
    expect(within(grid).getByText("Organiser")).toBeTruthy();
    // One question for the day (WeMailIt's server leaves the outside address out of what it
    // asks the mail server: crates/wemailit-server/tests/calendar_freebusy.rs).
    expect(fake.calendar.freeBusy.asked).toEqual([
      { calendarId, people: [LEE, OUT], from: DAY, to: DAY + 86_400 },
    ]);
    // The meeting clashes for Lee.
    expect(screen.getByRole("status").textContent).toMatch(`This time clashes for ${LEE} (Busy)`);
    // Free for everyone required, nearest first: 10:30 is the first free half hour.
    const free = screen.getByRole("region", { name: "Free For Everyone Required" });
    fireEvent.click(within(free).getByRole("button", { name: "10:30 to 11:30" }));
    expect(onMove).toHaveBeenLastCalledWith(at(10, 30));
    fireEvent.click(within(free).getByRole("button", { name: "Next Day" }));
    expect(onMove).toHaveBeenLastCalledWith(at(9) + 86_400);
  });

  it("moves the meeting a quarter of an hour with the arrow keys", async () => {
    const { ask, calendarId } = await setUp();
    const { onMove } = show({ ask, calendarId, people: [] });
    const band = await screen.findByRole("slider", { name: "Meeting Time" });
    expect(band).toHaveAttribute("aria-valuetext", "09:00 to 10:00");
    fireEvent.keyDown(band, { key: "ArrowRight" });
    expect(onMove).toHaveBeenLastCalledWith(at(9, 15));
    fireEvent.keyDown(band, { key: "ArrowLeft" });
    expect(onMove).toHaveBeenLastCalledWith(at(8, 45));
  });

  it("says when the mail server does not share busy times", async () => {
    const { fake, ask, calendarId } = await setUp();
    fake.calendar.freeBusy.outcome = "not_offered";
    show({ ask, calendarId });
    expect(await screen.findByText("Busy Times Are Not Available")).toBeTruthy();
    expect(screen.queryByRole("region", { name: "Free For Everyone Required" })).toBeNull();
  });

  it("says when the mail server refused the saved password or did not answer", async () => {
    const { fake, ask, calendarId } = await setUp();
    fake.calendar.freeBusy.outcome = "sign_in_refused";
    const first = show({ ask, calendarId });
    expect(await screen.findByText(/refused the saved password/)).toBeTruthy();
    first.view.unmount();
    fake.calendar.freeBusy.outcome = "unavailable";
    show({ ask, calendarId });
    expect(await screen.findByText("Busy Times Are Not Available Right Now")).toBeTruthy();
    fake.calendar.freeBusy.outcome = null;
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(await screen.findByRole("region", { name: "Free For Everyone Required" })).toBeTruthy();
  });

  it("shows an error it can try again, and waits for the connection", async () => {
    const { fake, ask, calendarId } = await setUp();
    fake.calendar.freeBusy.fail = 500;
    const first = show({ ask, calendarId });
    expect(await screen.findByRole("alert")).toBeTruthy();
    fake.calendar.freeBusy.fail = null;
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    await waitFor(() => {
      expect(screen.queryByRole("alert")).toBeNull();
    });
    first.view.unmount();
    const asked = fake.calendar.freeBusy.asked.length;
    show({ ask, calendarId, online: false });
    expect(screen.getByText(/You are offline/)).toBeTruthy();
    expect(fake.calendar.freeBusy.asked.length).toBe(asked);
  });

  it("shows Loading… until the answer comes", async () => {
    let answer: ((found: FreeBusyWire) => void) | undefined;
    const ask = (_c: string, r: FreeBusyRequestWire) =>
      new Promise<FreeBusyWire>((resolve) => {
        answer = (found) => {
          resolve({ ...found, from: r.from, to: r.to });
        };
      });
    show({ ask, people: [] });
    expect(screen.getByText("Loading…")).toBeTruthy();
    await act(async () => {
      answer?.({ outcome: "answered", from: 0, to: 0, people: [] });
      await Promise.resolve();
    });
    expect(screen.queryByText("Loading…")).toBeNull();
  });

  it("is the editor's second view, and a suggestion changes the editor's times", async () => {
    const { fake } = await setUp();
    const client = calendarClient(fake.mail);
    if (!client) throw new Error("the fake has calendars");
    const monday = new Date(mondayOf(fake.now) * 1000);
    const now = new Date(monday.getFullYear(), monday.getMonth(), monday.getDate() + 2, 10, 20);
    Element.prototype.scrollIntoView = () => undefined;
    render(
      <CalendarView
        client={client}
        phone={false}
        online
        now={() => now}
        weekStart={1}
        hour12={false}
        zone={ZONE}
        pollMs={5}
        onStatus={() => undefined}
        onDraft={() => undefined}
      />,
    );
    fireEvent.click(await screen.findByRole("button", { name: /^Dentist,/ }));
    const pane = await screen.findByRole("complementary", { name: "Dentist" });
    fireEvent.click(within(pane).getByRole("button", { name: "Edit" }));
    const dlg = await screen.findByRole("dialog", { name: "Edit Event" });
    const before = within(dlg).getByLabelText<HTMLInputElement>("Start Time").value;
    fireEvent.click(within(dlg).getByRole("button", { name: "Scheduling Assistant" }));
    expect(within(dlg).queryByLabelText("Title")).toBeNull();
    const band = await within(dlg).findByRole("slider", { name: "Meeting Time" });
    fireEvent.keyDown(band, { key: "ArrowRight" });
    fireEvent.click(within(dlg).getByRole("button", { name: "Details" }));
    const after = within(dlg).getByLabelText<HTMLInputElement>("Start Time").value;
    expect(after).not.toBe(before);
    expect(fake.calendar.freeBusy.asked.length).toBeGreaterThan(0);
  });

  it("on a phone, lists who is free at the chosen time", async () => {
    const { fake, ask, calendarId } = await setUp();
    fake.calendar.freeBusy.setBusy(LEE, [{ start: at(9), end: at(10), kind: "tentative" }]);
    show({ ask, calendarId, phone: true });
    const list = await screen.findByRole("list", { name: "Who Is Free At This Time" });
    await waitFor(() => {
      expect(within(list).getAllByRole("listitem").length).toBe(3);
    });
    const items = within(list).getAllByRole("listitem");
    expect(items[0]?.textContent).toMatch(/Organiser.*Free/);
    expect(items[1]?.textContent).toMatch(/Required.*Tentative/);
    expect(items[2]?.textContent).toMatch(/outside your mail server/);
  });
});
