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

function propsOf(
  over: Partial<SchedulingAssistantProps> & Pick<SchedulingAssistantProps, "ask">,
  onMove: (start: number) => void,
): SchedulingAssistantProps {
  return {
    calendarId: "c1",
    people: [LEE, OUT],
    start: at(9),
    end: at(10),
    stored: null,
    zone: "UTC",
    phone: false,
    online: true,
    locked: false,
    onMove,
    ...over,
  };
}

function show(over: Partial<SchedulingAssistantProps> & Pick<SchedulingAssistantProps, "ask">) {
  const onMove = vi.fn<(start: number) => void>();
  const props = propsOf(over, onMove);
  const view = render(<SchedulingAssistant {...props} />);
  return { view, onMove, props };
}

/** A question answered only when the test says so. */
function heldAsk() {
  const pending: { request: FreeBusyRequestWire; answer: (found: FreeBusyWire) => void }[] = [];
  const ask = (_c: string, request: FreeBusyRequestWire) =>
    new Promise<FreeBusyWire>((resolve) => {
      pending.push({ request, answer: resolve });
    });
  return { ask, pending };
}

const known = (address: string, you: boolean, busy: FreeBusyWire["people"][number]["busy"]) => ({
  address,
  you,
  state: "known" as const,
  busy,
  truncated: false,
});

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
    const grid = await screen.findByRole("group", { name: "Busy Times, Monday 7 June" });
    expect(await within(grid).findByText(LEE)).toBeTruthy();
    // Your own row says "You".
    expect(within(grid).getByText("You")).toBeTruthy();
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
    // The meeting clashes for Lee, in the mockup's words.
    expect(screen.getByRole("status").textContent).toBe(
      `09:00 clashes with ${LEE} (busy until 10:30).`,
    );
    // Free for everyone required, nearest first: 10:30 is the first free half hour.
    const free = screen.getByRole("region", { name: "Free For Everyone Required" });
    fireEvent.click(within(free).getByRole("button", { name: "Mon 10:30 – 11:30" }));
    expect(onMove).toHaveBeenLastCalledWith(at(10, 30));
    fireEvent.click(within(free).getByRole("button", { name: "Next Day" }));
    expect(onMove).toHaveBeenLastCalledWith(at(9) + 86_400);
  });

  it("takes the meeting's own stored time out, so it never clashes with itself", async () => {
    const { fake, ask, calendarId } = await setUp();
    // The server answers from the calendars as saved: the meeting (9:00 to 10:00) is busy
    // for you and for Lee, who accepted it.
    fake.calendar.freeBusy.setBusy(ME, [{ start: at(9), end: at(10), kind: "busy" }]);
    fake.calendar.freeBusy.setBusy(LEE, [
      { start: at(8, 30), end: at(10), kind: "busy" },
      { start: at(12), end: at(13), kind: "busy" },
    ]);
    show({ ask, calendarId, people: [LEE], stored: { start: at(9), end: at(10) } });
    const free = await screen.findByRole("region", { name: "Free For Everyone Required" });
    // No clash at its own time, and its own time is offered (9:00 is free once it is out).
    await waitFor(() => {
      expect(within(free).getByRole("button", { name: "Mon 09:00 – 10:00" })).toBeTruthy();
    });
    expect(screen.getByRole("status").textContent).toBe("");
    const grid = screen.getByRole("group", { name: "Busy Times, Monday 7 June" });
    expect(within(grid).getByText("Free from 08:00 to 19:00.")).toBeTruthy();
    expect(within(grid).getByText("Busy 08:30 to 09:00, Busy 12:00 to 13:00.")).toBeTruthy();
  });

  it("never lists you as a clash", async () => {
    const { fake, ask, calendarId } = await setUp();
    fake.calendar.freeBusy.setBusy(ME, [{ start: at(9), end: at(10), kind: "busy" }]);
    show({ ask, calendarId, people: [LEE] });
    await screen.findByRole("region", { name: "Free For Everyone Required" });
    await waitFor(() => {
      expect(screen.queryByText("Loading…")).toBeNull();
    });
    expect(screen.getByRole("status").textContent).toBe("");
  });

  it("moves the meeting by quarter hours, hours and to either end with the keyboard", async () => {
    const { ask, calendarId } = await setUp();
    const { onMove } = show({ ask, calendarId, people: [] });
    const band = await screen.findByRole("slider", { name: "Meeting Time" });
    expect(band).toHaveAttribute("aria-valuetext", "09:00 to 10:00");
    expect(band.getAttribute("aria-describedby")).toBeTruthy();
    fireEvent.keyDown(band, { key: "ArrowRight" });
    expect(onMove).toHaveBeenLastCalledWith(at(9, 15));
    fireEvent.keyDown(band, { key: "ArrowLeft" });
    expect(onMove).toHaveBeenLastCalledWith(at(8, 45));
    fireEvent.keyDown(band, { key: "PageUp" });
    expect(onMove).toHaveBeenLastCalledWith(at(10));
    fireEvent.keyDown(band, { key: "PageDown" });
    expect(onMove).toHaveBeenLastCalledWith(at(8));
    fireEvent.keyDown(band, { key: "End" });
    expect(onMove).toHaveBeenLastCalledWith(at(18));
    fireEvent.keyDown(band, { key: "Home" });
    expect(onMove).toHaveBeenLastCalledWith(at(8));
  });

  it("snaps moves to the quarter hour", async () => {
    const { ask, calendarId } = await setUp();
    const { onMove } = show({ ask, calendarId, people: [], start: at(9, 10), end: at(10, 10) });
    const band = await screen.findByRole("slider", { name: "Meeting Time" });
    fireEvent.keyDown(band, { key: "ArrowRight" });
    expect(onMove).toHaveBeenLastCalledWith(at(9, 15));
    fireEvent.keyDown(band, { key: "ArrowLeft" });
    expect(onMove).toHaveBeenLastCalledWith(at(9));
  });

  it("moves a meeting partly or wholly outside 08:00 to 19:00 into the day", async () => {
    const { ask, calendarId } = await setUp();
    const early = show({ ask, calendarId, people: [], start: at(7, 30), end: at(8, 30) });
    let band = await screen.findByRole("slider", { name: "Meeting Time" });
    expect(band).toHaveAttribute("aria-valuenow", String(at(8)));
    fireEvent.keyDown(band, { key: "ArrowRight" });
    expect(early.onMove).toHaveBeenLastCalledWith(at(8));
    early.view.unmount();
    // Wholly outside (20:00): the slider is still there, pinned at the end of the day.
    const late = show({ ask, calendarId, people: [], start: at(20), end: at(21) });
    band = await screen.findByRole("slider", { name: "Meeting Time" });
    expect(band).toHaveAttribute("aria-valuenow", String(at(18)));
    expect(band).toHaveAttribute("aria-valuetext", "20:00 to 21:00");
    fireEvent.keyDown(band, { key: "ArrowLeft" });
    expect(late.onMove).toHaveBeenLastCalledWith(at(18));
  });

  it("never moves an event whose time is locked", async () => {
    const { fake, ask, calendarId } = await setUp();
    fake.calendar.freeBusy.setBusy(LEE, [{ start: at(9), end: at(10), kind: "busy" }]);
    const { onMove } = show({ ask, calendarId, people: [LEE], locked: true });
    const band = await screen.findByRole("slider", { name: "Meeting Time" });
    expect(band).toHaveAttribute("aria-readonly", "true");
    expect(screen.getByText("WeMailIt cannot change the time of this event here.")).toBeTruthy();
    fireEvent.keyDown(band, { key: "ArrowRight" });
    fireEvent.keyDown(band, { key: "Home" });
    await waitFor(() => {
      expect(screen.getByRole("status").textContent).toMatch(/clashes with/);
    });
    expect(onMove).not.toHaveBeenCalled();
    expect(screen.queryByRole("region", { name: "Free For Everyone Required" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Next Day" })).toBeNull();
  });

  it("shows a mistyped address as its own row and asks only about the others", async () => {
    const { fake, ask, calendarId } = await setUp();
    show({ ask, calendarId, people: [LEE, "sam@example"] });
    const grid = await screen.findByRole("group", { name: "Busy Times, Monday 7 June" });
    expect(await within(grid).findByText(LEE)).toBeTruthy();
    expect(within(grid).getByText("sam@example")).toBeTruthy();
    expect(within(grid).getByText("Not an email address.")).toBeTruthy();
    expect(fake.calendar.freeBusy.asked[0]?.people).toEqual([LEE]);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("asks about the first 30 people only, and says so", async () => {
    const { fake, ask, calendarId } = await setUp();
    const many = Array.from({ length: 32 }, (_, i) => `p${String(i)}@example.test`);
    show({ ask, calendarId, people: many });
    expect(
      await screen.findByText(/Busy times are shown for the first 30 people only; 2 more are/),
    ).toBeTruthy();
    await waitFor(() => {
      expect(fake.calendar.freeBusy.asked.length).toBe(1);
    });
    expect(fake.calendar.freeBusy.asked[0]?.people).toEqual(many.slice(0, 30));
  });

  it("says when the mail server does not share busy times, with no grid", async () => {
    const { fake, ask, calendarId } = await setUp();
    fake.calendar.freeBusy.outcome = "not_offered";
    show({ ask, calendarId });
    expect(await screen.findByText("Busy Times Are Not Available")).toBeTruthy();
    expect(screen.queryByRole("region", { name: "Free For Everyone Required" })).toBeNull();
    // The mockup's "Not Offered" state: the callout only.
    expect(screen.queryByRole("group", { name: /^Busy Times/ })).toBeNull();
    expect(screen.queryByRole("list", { name: "Key" })).toBeNull();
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

  it("shows an error it can try again, keeps the focus, and waits for the connection", async () => {
    const { fake, ask, calendarId } = await setUp();
    fake.calendar.freeBusy.fail = 500;
    const first = show({ ask, calendarId });
    expect(await screen.findByRole("alert")).toBeTruthy();
    fake.calendar.freeBusy.fail = null;
    const again = screen.getByRole("button", { name: "Try Again" });
    again.focus();
    fireEvent.click(again);
    // The button goes with its callout: the focus moves to the date above the grid.
    expect(document.activeElement?.classList.contains("sa-date")).toBe(true);
    await waitFor(() => {
      expect(screen.queryByRole("alert")).toBeNull();
    });
    first.view.unmount();
    const asked = fake.calendar.freeBusy.asked.length;
    show({ ask, calendarId, online: false });
    expect(screen.getByText(/You are offline/)).toBeTruthy();
    expect(fake.calendar.freeBusy.asked.length).toBe(asked);
  });

  it("says when too many questions were asked", async () => {
    const { fake, ask, calendarId } = await setUp();
    fake.calendar.freeBusy.fail = 429;
    show({ ask, calendarId });
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toMatch(/Try Again/);
    expect(screen.queryByRole("region", { name: "Free For Everyone Required" })).toBeNull();
  });

  it("shows Loading… until the answer comes", async () => {
    const { ask, pending } = heldAsk();
    show({ ask, people: [] });
    expect(screen.getAllByText("Loading…").length).toBeGreaterThan(0);
    await waitFor(() => {
      expect(pending.length).toBe(1);
    });
    await act(async () => {
      const q = pending[0];
      q?.answer({ outcome: "answered", from: q.request.from, to: q.request.to, people: [] });
      await Promise.resolve();
    });
    expect(screen.queryByText("Loading…")).toBeNull();
  });

  it("never shows an older answer for newer people", async () => {
    const { ask, pending } = heldAsk();
    const onMove = vi.fn<(start: number) => void>();
    const view = render(<SchedulingAssistant {...propsOf({ ask, people: [LEE] }, onMove)} />);
    await waitFor(() => {
      expect(pending.length).toBe(1);
    });
    const sam = "sam@example.test";
    view.rerender(<SchedulingAssistant {...propsOf({ ask, people: [sam] }, onMove)} />);
    await waitFor(() => {
      expect(pending.length).toBe(2);
    });
    // The first answer comes late: it is not shown.
    await act(async () => {
      pending[0]?.answer({
        outcome: "answered",
        from: DAY,
        to: DAY + 86_400,
        people: [known(ME, true, []), known(LEE, false, [])],
      });
      await Promise.resolve();
    });
    expect(screen.queryByText(LEE)).toBeNull();
    expect(screen.getAllByText("Loading…").length).toBeGreaterThan(0);
    await act(async () => {
      pending[1]?.answer({
        outcome: "answered",
        from: DAY,
        to: DAY + 86_400,
        people: [known(ME, true, []), known(sam, false, [])],
      });
      await Promise.resolve();
    });
    expect(screen.getByText(sam)).toBeTruthy();
    expect(screen.queryByText(LEE)).toBeNull();
  });

  it("keeps the focus on Next Day while the next day loads", async () => {
    const { ask, pending } = heldAsk();
    const onMove = vi.fn<(start: number) => void>();
    const view = render(<SchedulingAssistant {...propsOf({ ask, people: [] }, onMove)} />);
    await waitFor(() => {
      expect(pending.length).toBe(1);
    });
    await act(async () => {
      pending[0]?.answer({
        outcome: "answered",
        from: DAY,
        to: DAY + 86_400,
        people: [known(ME, true, [])],
      });
      await Promise.resolve();
    });
    const next = screen.getByRole("button", { name: "Next Day" });
    next.focus();
    fireEvent.click(next);
    expect(onMove).toHaveBeenLastCalledWith(at(9) + 86_400);
    view.rerender(
      <SchedulingAssistant
        {...propsOf({ ask, people: [], start: at(9) + 86_400, end: at(10) + 86_400 }, onMove)}
      />,
    );
    expect(screen.getAllByText("Loading…").length).toBeGreaterThan(0);
    expect(document.activeElement).toBe(next);
    expect(next.isConnected).toBe(true);
  });

  it("is the editor's second view, and a move changes the editor's times", async () => {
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
    expect(within(dlg).getByLabelText<HTMLInputElement>("Start Time").value).toBe("10:15");
    const page = within(dlg).getByRole("group", { name: "Editor Page" });
    fireEvent.click(within(page).getByRole("button", { name: "Scheduling Assistant" }));
    expect(within(dlg).queryByLabelText("Title")).toBeNull();
    const band = await within(dlg).findByRole("slider", { name: "Meeting Time" });
    await waitFor(() => {
      expect(fake.calendar.freeBusy.asked.length).toBeGreaterThan(0);
    });
    fireEvent.keyDown(band, { key: "ArrowRight" });
    fireEvent.click(within(page).getByRole("button", { name: "Details" }));
    // A quarter of an hour later, the length kept.
    expect(within(dlg).getByLabelText<HTMLInputElement>("Start Time").value).toBe("10:30");
    expect(within(dlg).getByLabelText<HTMLInputElement>("End Time").value).toBe("11:00");
  });

  it("shows problems found on Save on the Details page", async () => {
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
    fireEvent.change(within(dlg).getByLabelText("Title"), { target: { value: "" } });
    const page = within(dlg).getByRole("group", { name: "Editor Page" });
    fireEvent.click(within(page).getByRole("button", { name: "Scheduling Assistant" }));
    expect(within(dlg).queryByLabelText("Title")).toBeNull();
    fireEvent.click(within(dlg).getByRole("button", { name: "Save" }));
    // Back on Details, with the focus on the field to correct.
    const title = await within(dlg).findByLabelText("Title");
    expect(title).toHaveAttribute("aria-invalid", "true");
    await waitFor(() => {
      expect(document.activeElement).toBe(title);
    });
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
    expect(items[0]?.textContent).toMatch(/You.*Organiser.*Free/);
    expect(items[1]?.textContent).toMatch(/Required.*Tentative/);
    expect(items[2]?.textContent).toMatch(/outside your mail server/);
  });
});
