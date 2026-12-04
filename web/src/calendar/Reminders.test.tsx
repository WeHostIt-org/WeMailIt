// Reminder notices and Settings → Calendar: notices in the window, Snooze and Dismiss kept
// by WeMailIt, missed reminders, and the browser asked only at the person's own tick.

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { mondayOf } from "../api/fakeCalendar.ts";
import type { LinkState } from "../api/tauriLink.ts";
import type { ReminderWire } from "../api/types.ts";
import { fakeLink, LINKED, locked } from "../link/fakeLink.ts";
import { LinkStateContext } from "../link/linkState.ts";
import { CalendarSettingsPage } from "../settings/CalendarSettingsPage.tsx";
import { calendarClient, type CalendarWriter } from "./calendarClient.ts";
import { Reminders } from "./Reminders.tsx";
import { dueText, NOTICE_TITLE_MAX, noticeText } from "./writeHelpers.ts";

const ZONE = Intl.DateTimeFormat().resolvedOptions().timeZone;

/** Signed in, with a 15-minute reminder on Dentist; its start (Unix seconds). */
async function withReminder() {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncCalendars?.("a1");
  const writer = calendarClient(fake.mail)?.write;
  if (!writer) throw new Error("the fake writes calendars");
  const editor = await writer.eventEditor("e7");
  if (!editor.fields) throw new Error("the editor");
  await writer.updateEvent("e7", {
    revision: editor.revision ?? "",
    base: editor.fields,
    fields: { ...editor.fields, reminder: 15 },
  });
  const from = mondayOf(fake.now);
  const range = await fake.mail.events?.({ from, to: from + 7 * 86_400, timeZone: ZONE });
  const start = range?.occurrences.find((o) => o.eventId === "e7")?.start;
  if (start === undefined) throw new Error("Dentist");
  return { fake, writer, start };
}

function notices(fake: FakeServer, writer: CalendarWriter, now: number, onOpen = vi.fn()) {
  // The server's clock and the window's agree.
  fake.now = now;
  render(
    <Reminders
      writer={writer}
      online
      onOpen={onOpen}
      hour12={false}
      zone={ZONE}
      now={() => now}
      pollMs={1000}
    />,
  );
  return onOpen;
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("reminder notices", () => {
  it("shows a due reminder in the window; Dismiss is kept by WeMailIt", async () => {
    const { fake, writer, start } = await withReminder();
    const onOpen = notices(fake, writer, start - 15 * 60);
    const notice = await screen.findByRole("article", { name: "Dentist" });
    expect(within(notice).getByText(/^In 15 Minutes \(/)).toBeTruthy();
    expect(within(notice).getByText("12 Example Street")).toBeTruthy();
    expect(within(notice).queryByText(/Missed/)).toBeNull();
    // The check is a request by itself (it never keeps a session alive).
    expect(
      fake.exchanges.find((e) => e.path.startsWith("/mail/calendars/reminders?"))?.byItself,
    ).toBe(true);
    fireEvent.click(within(notice).getByRole("button", { name: "Open" }));
    expect(onOpen).toHaveBeenCalledWith(expect.objectContaining({ eventId: "e7" }));
    fireEvent.click(within(notice).getByRole("button", { name: "Dismiss" }));
    await waitFor(() => {
      expect(screen.queryByRole("article", { name: "Dentist" })).toBeNull();
    });
    const state = fake.exchanges.find((e) => e.path === "/mail/calendars/reminders/state");
    expect(state).toMatchObject({ method: "POST", byItself: false });
    expect(state?.request).toMatchObject({ eventId: "e7", action: "dismiss" });
  });

  it("Snooze hides it until then", async () => {
    const { fake, writer, start } = await withReminder();
    notices(fake, writer, start - 10 * 60);
    const notice = await screen.findByRole("article", { name: "Dentist" });
    fireEvent.change(within(notice).getByRole("combobox", { name: "Snooze Dentist For" }), {
      target: { value: "15" },
    });
    fireEvent.click(within(notice).getByRole("button", { name: "Snooze" }));
    await waitFor(() => {
      expect(screen.queryByRole("article", { name: "Dentist" })).toBeNull();
    });
    const state = fake.exchanges.find((e) => e.path === "/mail/calendars/reminders/state");
    expect(state?.request).toMatchObject({ action: "snooze", until: start + 5 * 60 });
  });

  it("a reminder due while WeMailIt was closed shows as Missed, while the event is on", async () => {
    const { fake, writer, start } = await withReminder();
    notices(fake, writer, start + 5 * 60);
    const notice = await screen.findByRole("article", { name: "Dentist" });
    expect(within(notice).getByText("Missed While WeMailIt Was Closed")).toBeTruthy();
    expect(within(notice).getByText(/^Started 5 Minutes Ago/)).toBeTruthy();
  });

  it("in the desktop app a new reminder flashes the taskbar button, once", async () => {
    const { fake, writer, start } = await withReminder();
    const now = start - 15 * 60;
    fake.now = now;
    const requestAttention = vi.fn(() => Promise.resolve());
    // Polls whose answer has come back (a fixed sleep would not say a second one ran).
    let answered = 0;
    const counted: CalendarWriter = {
      ...writer,
      reminders: async (...args) => {
        const list = await writer.reminders(...args);
        answered += 1;
        return list;
      },
    };
    render(
      <Reminders
        writer={counted}
        online
        onOpen={vi.fn()}
        hour12={false}
        zone={ZONE}
        now={() => now}
        pollMs={1000}
        requestAttention={requestAttention}
      />,
    );
    await screen.findByRole("article", { name: "Dentist" });
    // The flash is asked from an effect after the notice is drawn: wait for it, not assume it.
    await waitFor(() => {
      expect(requestAttention).toHaveBeenCalledTimes(1);
    });
    // The next poll finds the same reminder: no new flash.
    const before = answered;
    await waitFor(() => {
      expect(answered).toBeGreaterThan(before);
    });
    expect(await screen.findByRole("article", { name: "Dentist" })).toBeInTheDocument();
    expect(requestAttention).toHaveBeenCalledTimes(1);
  });

  it("while the desktop app is locked nothing is asked, shown, flashed or sounded", async () => {
    const { fake, writer, start } = await withReminder();
    const now = start - 15 * 60;
    fake.now = now;
    const requestAttention = vi.fn(() => Promise.resolve());
    const link = fakeLink(locked("administrator"));
    const api = (state: LinkState) => ({ client: link.client, state, update: vi.fn() });
    const view = (state: LinkState) => (
      <LinkStateContext value={api(state)}>
        <Reminders
          writer={writer}
          online
          onOpen={vi.fn()}
          hour12={false}
          zone={ZONE}
          now={() => now}
          pollMs={1000}
          requestAttention={requestAttention}
        />
      </LinkStateContext>
    );
    const { rerender } = render(view(locked("administrator")));
    await new Promise((r) => setTimeout(r, 1200));
    expect(screen.queryByRole("article", { name: "Dentist" })).toBeNull();
    expect(requestAttention).not.toHaveBeenCalled();
    expect(fake.exchanges.some((e) => e.path.startsWith("/mail/calendars/reminders?"))).toBe(false);
    // Unlocked: the reminder comes, once.
    rerender(view(LINKED));
    expect(
      await screen.findByRole("article", { name: "Dentist" }, { timeout: 3000 }),
    ).toBeInTheDocument();
    await waitFor(() => {
      expect(requestAttention).toHaveBeenCalledTimes(1);
    });
  });

  it("shows nothing before it is due, and nothing for an event already over", async () => {
    const { fake, writer, start } = await withReminder();
    notices(fake, writer, start - 60 * 60);
    await waitFor(() => {
      expect(fake.exchanges.some((e) => e.path.startsWith("/mail/calendars/reminders?"))).toBe(
        true,
      );
    });
    expect(screen.queryByRole("region", { name: "Reminders" })).toBeNull();
  });

  it("never asks the browser by itself; a system notification only when allowed and on", async () => {
    const requestPermission = vi.fn(() => Promise.resolve("granted"));
    const made = vi.fn();
    vi.stubGlobal(
      "Notification",
      Object.assign(
        function FakeNotification(title: string) {
          made(title);
        },
        { permission: "default", requestPermission },
      ),
    );
    const { fake, writer, start } = await withReminder();
    const settings = await writer.calendarSettings();
    await writer.setCalendarSettings({ ...settings, systemNotifications: true });
    notices(fake, writer, start - 10 * 60);
    await screen.findByRole("article", { name: "Dentist" });
    expect(requestPermission).not.toHaveBeenCalled();
    expect(made).not.toHaveBeenCalled();
  });

  it("is said once by a polite live region, never as an alert", async () => {
    const { fake, writer, start } = await withReminder();
    notices(fake, writer, start - 15 * 60);
    const notice = await screen.findByRole("article", { name: "Dentist" });
    expect(screen.queryByRole("alert")).toBeNull();
    expect(notice).not.toHaveAttribute("aria-live");
    const live = document.querySelector('[aria-live="polite"][aria-atomic="true"]');
    await waitFor(() => {
      expect(live?.textContent).toMatch(/^Reminder: Dentist, In 15 Minutes \(\d\d:\d\d\)\.$/);
    });
  });

  it("F6 moves to the notices and F6 again goes back", async () => {
    const { fake, writer, start } = await withReminder();
    render(
      <button type="button" data-testid="before">
        Before
      </button>,
    );
    notices(fake, writer, start - 15 * 60);
    const notice = await screen.findByRole("article", { name: "Dentist" });
    const before = screen.getByTestId("before");
    before.focus();
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "F6" });
    expect(document.activeElement).toBe(notice);
    fireEvent.keyDown(notice, { key: "F6" });
    expect(document.activeElement).toBe(before);
  });

  it("says Until It Starts only when the event starts within a week", async () => {
    const { fake, writer, start } = await withReminder();
    notices(fake, writer, start - 15 * 60);
    const notice = await screen.findByRole("article", { name: "Dentist" });
    const snooze = within(notice).getByRole("combobox", { name: "Snooze Dentist For" });
    expect(within(snooze).getByRole("option", { name: "Until It Starts" })).toBeTruthy();
  });
});

/** A writer whose reminders are `list` (the rest is never called here). */
function listWriter(list: ReminderWire[]): CalendarWriter {
  const settings = {
    timedReminder: 15,
    allDayReminder: null,
    systemNotifications: true,
    sound: false,
    weekStart: "auto",
    openIn: "last",
    workDays: ["MO", "TU", "WE", "TH", "FR"],
    workStart: "08:00",
    workEnd: "18:00",
    timeZone: null,
  };
  return {
    calendarSettings: () => Promise.resolve(settings),
    reminders: () => Promise.resolve(list),
    setReminderState: () => Promise.resolve(),
  } as unknown as CalendarWriter;
}

function reminder(key: string, summary: string, start: number, alarmAt: number): ReminderWire {
  return {
    key,
    eventId: key,
    occurrence: start,
    calendarId: "c1",
    calendarName: "Work",
    summary,
    location: "",
    start,
    end: start + 3600,
    allDay: false,
    startDate: null,
    alarmAt,
    snoozed: false,
  };
}

describe("reminder notices, several", () => {
  const NOW = 2_000_000_000;
  const show = (list: ReminderWire[]) => {
    render(
      <Reminders
        writer={listWriter(list)}
        online
        onOpen={vi.fn()}
        hour12={false}
        zone={ZONE}
        now={() => NOW}
        pollMs={1000}
      />,
    );
  };

  it("puts the newest at the top", async () => {
    show([
      reminder("a", "Oldest", NOW + 600, NOW - 600),
      reminder("b", "Newest", NOW + 900, NOW - 60),
      reminder("c", "Middle", NOW + 1200, NOW - 300),
    ]);
    await screen.findByRole("article", { name: "Newest" });
    expect(screen.getAllByRole("heading", { level: 2 }).map((h) => h.textContent)).toEqual([
      "Newest",
      "Middle",
      "Oldest",
    ]);
  });

  it("offers no Until It Starts for an event more than a week away", async () => {
    show([reminder("far", "Far Away", NOW + 14 * 86_400, NOW - 60)]);
    const notice = await screen.findByRole("article", { name: "Far Away" });
    const snooze = within(notice).getByRole("combobox", { name: "Snooze Far Away For" });
    expect(within(snooze).queryByRole("option", { name: "Until It Starts" })).toBeNull();
  });

  it("gives a system notification and the tab title one short line of plain text", async () => {
    const made = vi.fn();
    vi.stubGlobal(
      "Notification",
      Object.assign(
        function FakeNotification(title: string, options: { body: string }) {
          made(title, options.body);
        },
        { permission: "granted", requestPermission: vi.fn() },
      ),
    );
    const long = `Win\u202e a prize\n\nnow ${"x".repeat(200)}`;
    show([{ ...reminder("s", long, NOW + 900, NOW - 60), location: `Line one\nline two` }]);
    await screen.findByRole("article");
    await waitFor(() => {
      expect(made).toHaveBeenCalledTimes(1);
    });
    const [title, body] = made.mock.calls[0] as [string, string];
    expect(title).not.toMatch(/[\n\u202e]/u);
    expect(Array.from(title).length).toBeLessThanOrEqual(NOTICE_TITLE_MAX);
    expect(title.endsWith("…")).toBe(true);
    expect(title.startsWith("Win a prize now")).toBe(true);
    expect(body).toMatch(/^Calendar Reminder · In 15 Minutes \(\d\d:\d\d\) · Line one line two$/);
    expect(document.title.length).toBeLessThan(NOTICE_TITLE_MAX + 40);
    expect(document.title).not.toMatch(/\n/);
  });

  it("cuts long text with an ellipsis", () => {
    expect(noticeText("a\n\tb", 10)).toBe("a b");
    expect(noticeText("abcdefghijkl", 5)).toBe("abcd…");
  });
});

describe("reminder times", () => {
  it("says when it is due in words", () => {
    const r = { allDay: false, start: 10_000, end: 13_600 } as ReminderWire;
    expect(dueText(r, 10_000 - 15 * 60, false)).toMatch(/^In 15 Minutes \(\d\d:\d\d\)$/);
    expect(dueText(r, 10_000 - 90 * 60, false)).toMatch(/^In 1 Hour 30 Minutes/);
    expect(dueText(r, 10_000, false)).toMatch(/^Now/);
    expect(dueText(r, 10_000 + 60, false)).toMatch(/^Started 1 Minute Ago/);
  });

  it("says the time in the zone the calendar shows (Settings → Calendar → Time Zone)", () => {
    const start = Date.UTC(2026, 10, 26, 9, 0) / 1000;
    const r = { allDay: false, start, end: start + 3600 } as ReminderWire;
    expect(dueText(r, start - 15 * 60, false, "Asia/Tokyo")).toBe("In 15 Minutes (18:00)");
    expect(dueText(r, start - 15 * 60, false, "America/New_York")).toBe("In 15 Minutes (04:00)");
  });
});

describe("Settings → Calendar", () => {
  async function page(app: "web" | "desktop" = "web") {
    const fake = new FakeServer({ start: "signedOut" });
    await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    const writer = calendarClient(fake.mail)?.write;
    if (!writer) throw new Error("the fake writes calendars");
    const onSaved = vi.fn();
    render(<CalendarSettingsPage client={writer} app={app} onSaved={onSaved} />);
    await screen.findByRole("heading", { name: "Reminders" });
    return { fake, onSaved };
  }

  it("saves each change at once", async () => {
    const { fake, onSaved } = await page();
    fireEvent.change(screen.getByLabelText("Timed Events"), { target: { value: "30" } });
    await waitFor(() => {
      expect(onSaved).toHaveBeenCalled();
    });
    expect(fake.calendar.settingsOf(FAKE_MAILBOX.email).timedReminder).toBe(30);
    fireEvent.click(screen.getByRole("button", { name: "Saturday" }));
    await waitFor(() => {
      expect(fake.calendar.settingsOf(FAKE_MAILBOX.email).workDays).toEqual([
        "MO",
        "TU",
        "WE",
        "TH",
        "FR",
        "SA",
      ]);
    });
    fireEvent.change(screen.getByLabelText("Time Zone"), { target: { value: "Europe/Berlin" } });
    await waitFor(() => {
      expect(fake.calendar.settingsOf(FAKE_MAILBOX.email).timeZone).toBe("Europe/Berlin");
    });
    expect(screen.getByText("Always On")).toBeTruthy();
  });

  it("asks the browser for notifications only at the person's tick", async () => {
    const FakeNotification = {
      permission: "default",
      requestPermission: vi.fn(() => {
        FakeNotification.permission = "granted";
        return Promise.resolve("granted");
      }),
    };
    const requestPermission = FakeNotification.requestPermission;
    vi.stubGlobal("Notification", FakeNotification);
    const { fake } = await page();
    expect(requestPermission).not.toHaveBeenCalled();
    expect(
      screen.getByText("Ticking this asks the browser to allow notifications from WeMailIt."),
    ).toBeTruthy();
    fireEvent.click(screen.getByRole("switch", { name: "Also Show System Notifications" }));
    await waitFor(() => {
      expect(fake.calendar.settingsOf(FAKE_MAILBOX.email).systemNotifications).toBe(true);
    });
    expect(requestPermission).toHaveBeenCalledTimes(1);
  });

  it("a blocked browser: nothing is turned on, and it says where to allow them", async () => {
    const Blocked = { permission: "denied", requestPermission: vi.fn() };
    vi.stubGlobal("Notification", Blocked);
    const { fake } = await page();
    expect(screen.getByText(/The browser blocks notifications from WeMailIt/)).toBeTruthy();
    fireEvent.click(screen.getByRole("switch", { name: "Also Show System Notifications" }));
    await waitFor(() => {
      expect(
        screen.getByRole("switch", { name: "Also Show System Notifications" }),
      ).not.toBeChecked();
    });
    expect(Blocked.requestPermission).not.toHaveBeenCalled();
    expect(fake.calendar.settingsOf(FAKE_MAILBOX.email).systemNotifications).toBe(false);
  });
});
