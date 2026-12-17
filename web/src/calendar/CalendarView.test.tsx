import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { mondayOf } from "../api/fakeCalendar.ts";
import type { EventRangeRequest, EventRangeWire, ReadOptions } from "../api/types.ts";
import type { CalendarStatusInfo } from "../shell/StatusBar.tsx";
import { calendarClient, type CalendarClient } from "./calendarClient.ts";
import {
  addDays,
  dayTitle,
  longDate,
  otherZoneText,
  rangeLabel,
  rangeOf,
  timeText,
} from "./calendarModel.ts";
import { CalendarView, PHONE_VIEW_KEY, VIEW_KEY } from "./CalendarView.tsx";

const ZONE = Intl.DateTimeFormat().resolvedOptions().timeZone;

async function signedIn(setUp?: (fake: FakeServer) => void) {
  const fake = new FakeServer({ start: "signedOut" });
  setUp?.(fake);
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  const client = calendarClient(fake.mail);
  if (!client) throw new Error("the fake has calendars");
  // The fake's events are around the week of its clock; "now" is that week's Wednesday.
  const monday = new Date(mondayOf(fake.now) * 1000);
  const now = new Date(monday.getFullYear(), monday.getMonth(), monday.getDate() + 2, 10, 20);
  return { fake, client, monday, now };
}

/** Calendars found and synced a minute ago (no sync starts by itself on opening). */
const synced = (fake: FakeServer) => {
  fake.calendar.syncedAt(FAKE_MAILBOX.email, "a1", Math.floor(Date.now() / 1000) - 60);
};

type Props = Parameters<typeof CalendarView>[0];

function show(client: CalendarClient, now: Date, over: Partial<Props> = {}) {
  const statuses: (CalendarStatusInfo | null)[] = [];
  const props: Props = {
    client,
    phone: false,
    online: true,
    now: () => now,
    weekStart: 1,
    hour12: false,
    zone: ZONE,
    pollMs: 5,
    onStatus: (s) => {
      statuses.push(s);
    },
    ...over,
  };
  const view = render(<CalendarView {...props} />);
  const again = (more: Partial<Props>) => {
    view.rerender(<CalendarView {...props} {...more} />);
  };
  return { view, again, statuses };
}

const syncs = (fake: FakeServer) =>
  fake.exchanges.filter((e) => e.method === "POST" && e.path.endsWith("/calendars/sync"));
const ev = (name: string) => screen.getByRole("button", { name: new RegExp(`^${name},`) });
const evs = (name: string) => screen.queryAllByRole("button", { name: new RegExp(`^${name},`) });
const pressed = (name: string) =>
  within(screen.getByRole("group", { name: "View" })).getByRole("button", { name });
const rangeHeading = () => screen.getByRole("heading", { level: 2, name: /\d{4}$/ });

beforeAll(() => {
  Element.prototype.scrollIntoView = () => undefined;
});

beforeEach(() => {
  localStorage.clear();
});

describe("Calendar window: first use and sync", () => {
  it("asks first: nothing looks for calendars until Find Calendars, which syncs every account", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    expect(await screen.findByRole("heading", { name: "Find Your Calendars" })).toBeTruthy();
    await act(() => new Promise((r) => setTimeout(r, 30)));
    expect(syncs(fake)).toHaveLength(0);
    // Opening read the calendars as stored, not on the person's behalf by itself.
    expect(
      fake.exchanges.find((e) => e.method === "GET" && /\/mail\/calendars$/.test(e.path))?.byItself,
    ).toBe(false);
    fireEvent.click(screen.getByRole("button", { name: "Find Calendars" }));
    expect(await screen.findByRole("button", { name: /^Budget Review,/ })).toBeTruthy();
    expect(syncs(fake)).toHaveLength(1);
    // Shared (read-only) calendars start hidden; their events are not shown.
    const sam = screen.getByRole("checkbox", { name: "Sam Lee, Read Only" });
    expect(sam).not.toBeChecked();
    expect(screen.getByRole("checkbox", { name: "Personal Calendar" })).toBeChecked();
    expect(evs("Customer Visit")).toHaveLength(0);
  });

  it("shows the search for calendars while it runs, then the first sync's placeholders", async () => {
    const { fake, client, now } = await signedIn((f) => {
      f.calendar.holdRunning = true;
      f.calendar.runningPolls = 1000;
    });
    show(client, now, { pollMs: 10 });
    fireEvent.click(await screen.findByRole("button", { name: "Find Calendars" }));
    expect(await screen.findByRole("heading", { name: "Looking For Calendars…" })).toBeTruthy();
    expect(screen.getByText("Finding the calendar service")).toBeTruthy();
    // The calendars are found; their events still come.
    fake.calendar.holdRunning = false;
    expect(await screen.findByText(/Getting Events \(First Sync\)/)).toBeTruthy();
    expect(document.querySelectorAll(".ev.skel").length).toBeGreaterThan(0);
  });

  it("does not sync on opening when the last sync is recent; Sync is the manual way", async () => {
    const { fake, client, now } = await signedIn(synced);
    const { statuses } = show(client, now);
    expect(await screen.findByRole("button", { name: /^Budget Review,/ })).toBeTruthy();
    await act(() => new Promise((r) => setTimeout(r, 30)));
    expect(syncs(fake)).toHaveLength(0);
    const last = statuses.at(-1);
    expect(last?.text).toMatch(/^Calendars Synced By WeMailIt Server \(CalDAV\) · \d\d:\d\d$/);
    expect(last).toMatchObject({ calendars: 5, hidden: 1, zone: ZONE });
    fireEvent.click(screen.getByRole("button", { name: /^Sync Calendars/ }));
    await waitFor(() => {
      expect(syncs(fake)).toHaveLength(1);
    });
  });

  it("syncs on opening once the last try is older than 15 minutes", async () => {
    const { fake, client, now } = await signedIn((f) => {
      f.calendar.syncedAt(FAKE_MAILBOX.email, "a1", Math.floor(Date.now() / 1000) - 3600);
    });
    show(client, now);
    await waitFor(() => {
      expect(syncs(fake)).toHaveLength(1);
    });
  });

  it("stops following a sync that takes too long, and says so", async () => {
    const { fake, client, now } = await signedIn(synced);
    show(client, now, { giveUpMs: 20 });
    await screen.findByRole("button", { name: /^Budget Review,/ });
    fake.calendar.holdRunning = true;
    fireEvent.click(screen.getByRole("button", { name: /^Sync Calendars/ }));
    expect((await screen.findByRole("alert")).textContent).toMatch(/taking a long time/);
  });
});

describe("Calendar window: problem states", () => {
  it("none found: what was tried, and Try Again", async () => {
    const { fake, client, now } = await signedIn((f) => {
      f.calendar.nextOutcomes.push("none_found");
    });
    show(client, now);
    fireEvent.click(await screen.findByRole("button", { name: "Find Calendars" }));
    expect(await screen.findByRole("heading", { name: "No Calendars Found" })).toBeTruthy();
    expect(screen.getByText("What Was Tried")).toBeTruthy();
    expect(screen.getByText("https://mail.example.test/.well-known/caldav")).toBeTruthy();
    expect(screen.getByText("None found.")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(await screen.findByRole("button", { name: /^Budget Review,/ })).toBeTruthy();
    expect(syncs(fake)).toHaveLength(2);
  });

  it("sign-in refused: worded as for contacts, and the pane says it", async () => {
    const { client, now } = await signedIn((f) => {
      f.calendar.nextOutcomes.push("sign_in_refused");
    });
    show(client, now);
    fireEvent.click(await screen.findByRole("button", { name: "Find Calendars" }));
    expect(
      await screen.findByRole("heading", {
        name: "The Mail Server Refused The Sign-In For Calendars",
      }),
    ).toBeTruthy();
    expect(screen.getByText(/tick DAV for it/)).toBeTruthy();
    expect(screen.getByText("Not syncing: sign-in refused.")).toBeTruthy();
    // Never "nothing found".
    expect(screen.queryByText(/No Calendars Found|Nothing/)).toBeNull();
  });

  it("a recovery or single sign-on session: Calendars Need Your Mail Account", async () => {
    const { client, now } = await signedIn((f) => {
      f.calendar.forbidden = true;
    });
    const { statuses } = show(client, now);
    expect(
      await screen.findByRole("heading", { name: "Calendars Need Your Mail Account" }),
    ).toBeTruthy();
    expect(screen.getByText(/Sign in with your mail account \(Mailbox Login\)/)).toBeTruthy();
    // The status bar hears it from an effect, which React runs after the heading is
    // drawn, in a task of its own when the render was slow: wait for it, do not read
    // it in the same breath (a loaded run saw the earlier "" here).
    await waitFor(() => {
      expect(statuses.at(-1)?.text).toBe("Calendars Need Your Mail Account");
    });
  });

  it("unreachable: the last copy stays, with when it was synced and Try Again", async () => {
    const { fake, client, now } = await signedIn(synced);
    show(client, now);
    await screen.findByRole("button", { name: /^Budget Review,/ });
    fake.calendar.nextOutcomes.push("unavailable");
    fireEvent.click(screen.getByRole("button", { name: /^Sync Calendars/ }));
    expect(
      await screen.findByText(
        /^The Calendar Service Cannot Be Reached\. Showing Your Calendars As Synced At \d\d:\d\d\.$/,
      ),
    ).toBeTruthy();
    expect(ev("Budget Review")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Try Again" })).toBeTruthy();
  });

  it("one calendar failing: the others are up to date, and the pane marks the one", async () => {
    const { fake, client, now } = await signedIn(synced);
    show(client, now);
    await screen.findByRole("button", { name: /^Budget Review,/ });
    fake.calendar.nextOutcomes.push("unavailable");
    fake.calendar.nextFailedCalendars.push("k2");
    fireEvent.click(screen.getByRole("button", { name: /^Sync Calendars/ }));
    expect(await screen.findByText("Some Calendars Could Not Be Synced.")).toBeTruthy();
    expect(
      screen.getByText(/Team Projects of mailbox@example\.test could not be brought/),
    ).toBeTruthy();
    // Not the whole service.
    expect(screen.queryByText(/The Calendar Service Cannot Be Reached/)).toBeNull();
    expect(
      screen.getByRole("checkbox", { name: "Team Projects, Not Synced Last Time" }),
    ).toBeChecked();
    expect(screen.getByRole("checkbox", { name: "Personal Calendar" })).toBeChecked();
    expect(ev("Budget Review")).toBeTruthy();
  });

  it("offline: the last copy with its time, and no sync", async () => {
    const { fake, client, now } = await signedIn(synced);
    const { statuses } = show(client, now, { online: false });
    expect(
      await screen.findByText(/^Offline\. Showing Your Calendars As Synced At \d\d:\d\d\.$/),
    ).toBeTruthy();
    expect(await screen.findByRole("button", { name: /^Budget Review,/ })).toBeTruthy();
    // Told through an effect after the drawing (see the single sign-on case above).
    await waitFor(() => {
      expect(statuses.at(-1)?.text).toMatch(/^Offline · Calendars Synced \d\d:\d\d$/);
    });
    expect(screen.getByRole("button", { name: /^Sync Calendars/ })).toBeDisabled();
    expect(syncs(fake)).toHaveLength(0);
  });

  it("events that fail to load are an error with Try Again, never an empty calendar", async () => {
    const { fake, client, now } = await signedIn((f) => {
      synced(f);
      f.calendar.failEvents = 500;
    });
    show(client, now);
    expect(await screen.findByRole("heading", { name: "Cannot Load The Events" })).toBeTruthy();
    expect(screen.queryByText(/Nothing/)).toBeNull();
    fake.calendar.failEvents = null;
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(await screen.findByRole("button", { name: /^Budget Review,/ })).toBeTruthy();
  });
});

describe("Calendar window: views", () => {
  it("opens on Week: days, all-day row, overlaps side by side, the looks and the time line", async () => {
    const { client, now } = await signedIn(synced);
    show(client, now);
    await screen.findByRole("button", { name: /^Budget Review,/ });
    expect(pressed("Week")).toHaveAttribute("aria-pressed", "true");
    expect(rangeHeading().textContent).toBe(rangeLabel("week", rangeOf("week", now, 1), now));
    // Three overlapping events share Wednesday's width; lunch has it all.
    const widths = ["Budget Review", "Dentist", "Call With Supplier", "Lunch With Alex"].map(
      (n) => [ev(n).style.left, ev(n).style.width],
    );
    expect(widths).toEqual([
      ["0%", "33.33%"],
      ["33.33%", "33.33%"],
      ["66.67%", "33.33%"],
      ["0%", "100%"],
    ]);
    // Tentative striped, cancelled struck, repeating marked, changed occurrence marked.
    expect(ev("Call With Supplier").className).toContain("tent");
    expect(ev("Design Review").className).toContain("cancel");
    expect(ev("Design Review").getAttribute("aria-label")).toContain("Cancelled");
    const standUps = evs("Daily Stand-Up");
    // Monday to Thursday: Friday's was removed, Thursday's changed on its own.
    expect(standUps).toHaveLength(4);
    expect(standUps.filter((b) => b.getAttribute("aria-label")?.includes("Changed"))).toHaveLength(
      1,
    );
    expect(ev("Office Closed").getAttribute("aria-label")).toContain("Read Only");
    // All-day events in the all-day row, over the days they span.
    const allDay = screen.getByRole("group", { name: "All-Day Events" });
    expect(within(allDay).getByRole("button", { name: /^Example Summit,/ }).style.gridColumn).toBe(
      "1 / 3",
    );
    // The current time on today's column only.
    expect(document.querySelectorAll(".now-line")).toHaveLength(1);
    expect(
      screen.getByRole("group", { name: longDate(now) }).querySelector(".now-line"),
    ).toBeTruthy();
  });

  it("Day, Work Week, Month with N More, and Agenda", async () => {
    const { client, now } = await signedIn(synced);
    show(client, now);
    await screen.findByRole("button", { name: /^Budget Review,/ });
    fireEvent.click(pressed("Work Week"));
    expect(screen.getAllByRole("group", { name: /, \d+ \w+ \d{4}/ })).toHaveLength(5);
    expect(evs("Farmers Market")).toHaveLength(0);
    fireEvent.click(pressed("Day"));
    expect(rangeHeading().textContent).toBe(longDate(now));
    expect(await screen.findAllByRole("button", { name: /^Lunch With Alex,/ })).toHaveLength(1);
    expect(evs("Design Review")).toHaveLength(0);
    fireEvent.click(pressed("Month"));
    const grid = await screen.findByRole("grid", {
      name: rangeLabel("month", rangeOf("month", now, 1), now),
    });
    // Wednesday has five events: two and "3 More", which opens the day.
    const more = within(grid).getByRole("button", {
      name: `3 More On ${longDate(now)}: Open The Day`,
    });
    fireEvent.click(more);
    expect(pressed("Day")).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(pressed("Agenda"));
    expect(await screen.findByRole("heading", { name: /^Today/ })).toBeTruthy();
    expect(localStorage.getItem(VIEW_KEY)).toBe("agenda");
  });

  it("an empty Agenda says so, and does not count hidden calendars", async () => {
    const { client, now } = await signedIn(synced);
    show(client, now);
    await screen.findByRole("button", { name: /^Budget Review,/ });
    for (const name of ["Personal Calendar", "Team Projects", "Family"]) {
      fireEvent.click(screen.getByRole("checkbox", { name }));
      await waitFor(() => {
        expect(screen.getByRole("checkbox", { name })).not.toBeChecked();
      });
    }
    fireEvent.click(pressed("Agenda"));
    fireEvent.click(screen.getByRole("button", { name: "Next Two Weeks" }));
    expect(await screen.findByRole("heading", { name: /^Nothing From / })).toBeTruthy();
    expect(screen.getByText(/Hidden calendars are not counted\./)).toBeTruthy();
  });

  it("show and hide: the events of the calendar come and go", async () => {
    const { fake, client, now } = await signedIn(synced);
    show(client, now);
    await screen.findByRole("button", { name: /^Budget Review,/ });
    fireEvent.click(screen.getByRole("checkbox", { name: "Sam Lee, Read Only" }));
    expect(await screen.findByRole("button", { name: /^Customer Visit,/ })).toBeTruthy();
    fireEvent.click(screen.getByRole("checkbox", { name: "Personal Calendar" }));
    await waitFor(() => {
      expect(evs("Budget Review")).toHaveLength(0);
    });
    expect(
      fake.exchanges
        .filter((e) => e.method === "POST" && e.path.endsWith("/shown"))
        .map((e) => e.request),
    ).toEqual([{ shown: true }, { shown: false }]);
  });

  it("drops answers to ranges it no longer shows", async () => {
    const { client, now } = await signedIn(synced);
    const held: { range: EventRangeRequest; go: () => Promise<void> }[] = [];
    const slow: CalendarClient = {
      ...client,
      events: (range: EventRangeRequest, options?: ReadOptions) =>
        new Promise<EventRangeWire>((resolve, reject) => {
          held.push({ range, go: () => client.events(range, options).then(resolve, reject) });
        }),
    };
    show(slow, now);
    const weeks = () => held.filter((h) => h.range.to - h.range.from <= 7 * 86_400 + 3600);
    await waitFor(() => {
      expect(weeks()).toHaveLength(1);
    });
    fireEvent.click(await screen.findByRole("button", { name: "Next Week" }));
    await waitFor(() => {
      expect(weeks()).toHaveLength(2);
    });
    // The next week answers first, then the earlier week's late answer.
    await act(async () => {
      await weeks()[1]?.go();
    });
    expect(await screen.findAllByRole("button", { name: /^Daily Stand-Up,/ })).toHaveLength(5);
    await act(async () => {
      await weeks()[0]?.go();
    });
    expect(evs("Budget Review")).toHaveLength(0);
    expect(rangeHeading().textContent).toBe(
      rangeLabel("week", rangeOf("week", addDays(now, 7), 1), addDays(now, 7)),
    );
  });

  it("remembers the view and the day when opened again", async () => {
    const { client, now } = await signedIn(synced);
    const first = show(client, now);
    await screen.findByRole("button", { name: /^Budget Review,/ });
    fireEvent.click(screen.getByRole("button", { name: "Next Week" }));
    fireEvent.click(pressed("Month"));
    first.view.unmount();
    show(client, now);
    const later = addDays(now, 7);
    expect(
      await screen.findByRole("grid", {
        name: rangeLabel("month", rangeOf("month", later, 1), later),
      }),
    ).toBeTruthy();
    expect(pressed("Month")).toHaveAttribute("aria-pressed", "true");
    expect(rangeHeading().textContent).toBe(
      rangeLabel("month", rangeOf("month", addDays(now, 7), 1), addDays(now, 7)),
    );
  });
});

describe("Calendar window: details", () => {
  it("shows the event as text: when, where, whose, who, the description and its safe links", async () => {
    const { client, now } = await signedIn(synced);
    show(client, now);
    fireEvent.click(await screen.findByRole("button", { name: /^Budget Review,/ }));
    const pane = await screen.findByRole("complementary", { name: "Budget Review" });
    await waitFor(() => {
      expect(document.activeElement).toBe(
        within(pane).getByRole("heading", { name: "Budget Review" }),
      );
    });
    expect(await within(pane).findByText("Accepted")).toBeTruthy();
    expect(within(pane).getByText(/10:00–11:00/)).toBeTruthy();
    expect(within(pane).getByText("Room 2")).toBeTruthy();
    expect(within(pane).getByText("Personal Calendar")).toBeTruthy();
    expect(within(pane).getByText("You (mailbox@example.test)")).toBeTruthy();
    expect(within(pane).getByText("Organizer")).toBeTruthy();
    expect(within(pane).getByText("Tentative")).toBeTruthy();
    expect(within(pane).getByText("No Answer")).toBeTruthy();
    // HTML from other programs stays text; only the https address is a link.
    const desc = pane.querySelector(".det-desc");
    expect(desc?.textContent).toContain("<b>Please bring the third-quarter sheet.</b>");
    expect(desc?.querySelector("b")).toBeNull();
    const links = within(pane).getAllByRole("link");
    expect(links).toHaveLength(1);
    expect(links[0]).toHaveAttribute("href", "https://example.test/budget-agenda");
    expect(links[0]).toHaveAttribute("target", "_blank");
    expect(links[0]).toHaveAttribute("rel", "noopener noreferrer nofollow");
    // Round two: Edit and Delete; answering an invitation is not here yet.
    expect(within(pane).getByRole("button", { name: "Edit" })).toBeTruthy();
    expect(within(pane).getByRole("button", { name: "Delete" })).toBeTruthy();
    expect(within(pane).queryByRole("button", { name: /Accept|Decline|Tentative/ })).toBeNull();
    // Escape closes and gives focus back to the event.
    fireEvent.keyDown(document.activeElement ?? pane, { key: "Escape" });
    expect(screen.queryByRole("complementary")).toBeNull();
    await waitFor(() => {
      expect(document.activeElement).toBe(ev("Budget Review"));
    });
  });

  it("repeat rule, a changed day, cancelled and read-only callouts", async () => {
    const { client, monday, now } = await signedIn(synced);
    show(client, now);
    await screen.findByRole("button", { name: /^Budget Review,/ });
    fireEvent.click(evs("Daily Stand-Up")[0] as HTMLElement);
    let pane = await screen.findByRole("complementary");
    expect(await within(pane).findByText(/Every Weekday; 1 day left out/)).toBeTruthy();
    const changed = evs("Daily Stand-Up").find((b) =>
      b.getAttribute("aria-label")?.includes("Changed"),
    );
    fireEvent.click(changed as HTMLElement);
    pane = await screen.findByRole("complementary");
    // Moved from: the day and the time (Thursday's stand-up was at 09:00).
    const moved = `this day was moved from ${dayTitle(addDays(monday, 3), now)}, 09:00`;
    expect(await within(pane).findByText(new RegExp(moved))).toBeTruthy();
    expect(within(pane).getByText("Changed Occurrence")).toBeTruthy();
    fireEvent.click(ev("Design Review"));
    pane = await screen.findByRole("complementary", { name: "Design Review" });
    expect(await within(pane).findByText("Cancelled By The Organizer")).toBeTruthy();
    // Round three: Remove From Calendar is offered (it asks first).
    expect(within(pane).getByRole("button", { name: "Remove From Calendar" })).toBeTruthy();
    fireEvent.click(ev("Office Closed"));
    pane = await screen.findByRole("complementary", { name: "Office Closed" });
    expect(within(pane).getByText(/You can look at its events but not change them/)).toBeTruthy();
    fireEvent.click(within(pane).getByRole("button", { name: "Close Details" }));
    expect(screen.queryByRole("complementary")).toBeNull();
  });

  it("an event made in another zone shows its own times too", async () => {
    const { client, now } = await signedIn(synced);
    show(client, now);
    const tokyo = await screen.findByRole("button", { name: /^Call With The Tokyo Office,/ });
    fireEvent.click(tokyo);
    const pane = await screen.findByRole("complementary");
    const range = await client.events({
      from: Math.floor(addDays(now, -7).getTime() / 1000),
      to: Math.floor(addDays(now, 7).getTime() / 1000),
      timeZone: ZONE,
    });
    const o = range.occurrences.find((x) => x.summary === "Call With The Tokyo Office");
    if (!o) throw new Error("the Tokyo call");
    const other = otherZoneText(o, ZONE, false);
    const here = `${timeText(new Date(o.start * 1000), false)}–${timeText(new Date(o.end * 1000), false)}`;
    expect(within(pane).getByText(new RegExp(here)).textContent).toContain(
      other ? `(${other})` : here,
    );
    if (other) expect(other).toMatch(/Asia\/Tokyo$/);
  });
});

describe("Calendar window: after a sync", () => {
  it("the open details are read again after a sync, and show the event as it is now", async () => {
    const { fake, client, now } = await signedIn(synced);
    show(client, now);
    fireEvent.click(await screen.findByRole("button", { name: /^Budget Review,/ }));
    let pane = await screen.findByRole("complementary", { name: "Budget Review" });
    expect(await within(pane).findByText("Room 2")).toBeTruthy();
    // Changed on the server: same id, new title and room.
    fake.calendar.changeEvent(FAKE_MAILBOX.email, "e5", {
      summary: "Budget Review (Moved)",
      location: "Room 9",
    });
    fireEvent.click(screen.getByRole("button", { name: /^Sync Calendars/ }));
    pane = await screen.findByRole("complementary", { name: "Budget Review (Moved)" });
    expect(await within(pane).findByText("Room 9")).toBeTruthy();
    // Still the chosen event in the grid.
    expect(ev("Budget Review \\(Moved\\)")).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByText(/No Longer In The Calendar/)).toBeNull();
  });

  it("closes the details with a plain note only when the event is really gone", async () => {
    const { fake, client, now } = await signedIn(synced);
    show(client, now);
    fireEvent.click(await screen.findByRole("button", { name: /^Budget Review,/ }));
    const pane = await screen.findByRole("complementary", { name: "Budget Review" });
    expect(await within(pane).findByText("Room 2")).toBeTruthy();
    fake.calendar.changeEvent(FAKE_MAILBOX.email, "e5", null);
    fireEvent.click(screen.getByRole("button", { name: /^Sync Calendars/ }));
    expect(
      await screen.findByText("The Event You Had Open Is No Longer In The Calendar."),
    ).toBeTruthy();
    expect(screen.queryByRole("complementary")).toBeNull();
    expect(evs("Budget Review")).toHaveLength(0);
    fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByText(/No Longer In The Calendar/)).toBeNull();
  });

  it("ticking a hidden calendar follows the sync it starts, then shows its events", async () => {
    const { fake, client, now } = await signedIn((f) => {
      synced(f);
      f.calendar.runningPolls = 2;
    });
    show(client, now);
    await screen.findByRole("button", { name: /^Budget Review,/ });
    const before = fake.exchanges.length;
    fireEvent.click(screen.getByRole("checkbox", { name: "Sam Lee, Read Only" }));
    // The sync runs: the chip says so.
    expect(await screen.findByRole("button", { name: "Syncing Calendars" })).toBeTruthy();
    expect(await screen.findByRole("button", { name: /^Customer Visit,/ })).toBeTruthy();
    await waitFor(() => {
      expect(screen.getByRole("button", { name: /^Sync Calendars \(/ })).toBeTruthy();
    });
    const after = fake.exchanges.slice(before);
    const shownAt = after.findIndex((e) => e.method === "POST" && e.path.endsWith("/shown"));
    const statusAfter = after.findIndex(
      (e, i) => i > shownAt && e.method === "GET" && e.path.endsWith("/calendars/sync"),
    );
    expect(shownAt).toBeGreaterThanOrEqual(0);
    expect(statusAfter).toBeGreaterThan(shownAt);
    // Ticking does not start a second sync from the window.
    expect(after.filter((e) => e.method === "POST" && e.path.endsWith("/calendars/sync"))).toEqual(
      [],
    );
  });

  it("unticking takes the calendar's events away at once, and closes its open event quietly", async () => {
    const { client, now } = await signedIn(synced);
    let hold = false;
    const held: CalendarClient = {
      ...client,
      events: (range, options) =>
        hold ? new Promise<EventRangeWire>(() => undefined) : client.events(range, options),
    };
    show(held, now);
    fireEvent.click(await screen.findByRole("button", { name: /^Budget Review,/ }));
    await screen.findByRole("complementary", { name: "Budget Review" });
    hold = true;
    fireEvent.click(screen.getByRole("checkbox", { name: "Personal Calendar" }));
    await waitFor(() => {
      expect(screen.getByRole("checkbox", { name: "Personal Calendar" })).not.toBeChecked();
    });
    // The days were not read again yet (held), and the events are already gone.
    expect(evs("Budget Review")).toHaveLength(0);
    expect(evs("Dentist")).toHaveLength(0);
    expect(ev("Lunch With Alex")).toBeTruthy();
    expect(screen.queryByRole("complementary")).toBeNull();
    expect(screen.queryByText(/No Longer In The Calendar/)).toBeNull();
  });

  it("an event of a hidden calendar is a 404 in the fake, as on the server", async () => {
    const { client } = await signedIn(synced);
    await expect(client.event("e12")).rejects.toMatchObject({ status: 404 });
    await client.setCalendarShown("k4", true);
    await expect(client.event("e12")).resolves.toMatchObject({ summary: "Customer Visit" });
  });

  it("says Some Events Are Left Out in every view when the answer was cut", async () => {
    const { client, now } = await signedIn((f) => {
      synced(f);
      f.calendar.truncate = true;
    });
    const { again } = show(client, now);
    await screen.findByRole("button", { name: /^Budget Review,/ });
    for (const v of ["Day", "Work Week", "Week", "Month", "Agenda"]) {
      fireEvent.click(pressed(v));
      expect(await screen.findByText("Some Events Are Left Out.")).toBeTruthy();
    }
    again({ phone: true });
    expect(await screen.findByText("Some Events Are Left Out.")).toBeTruthy();
  });
});

describe("Calendar window: following a sync gently", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  const tick = async (ms: number) => {
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ms);
    });
  };

  it("asks less and less often, one question at a time, and stops while hidden", async () => {
    const { fake, client, now } = await signedIn((f) => {
      synced(f);
      f.calendar.holdRunning = true;
    });
    // Each status question takes a while to answer; track how many are open at once.
    let open = 0;
    let most = 0;
    const asked: number[] = [];
    const slow: CalendarClient = {
      ...client,
      calendarSyncStatus: async (id, options) => {
        open += 1;
        most = Math.max(most, open);
        asked.push(Date.now());
        await new Promise((r) => setTimeout(r, 300));
        try {
          return await client.calendarSyncStatus(id, options);
        } finally {
          open -= 1;
        }
      },
    };
    vi.useFakeTimers({
      toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval", "Date"],
    });
    const { again } = show(slow, now, { pollMs: undefined as unknown as number });
    await tick(100);
    fireEvent.click(screen.getByRole("button", { name: /^Sync Calendars/ }));
    await tick(100);
    // Ticking a calendar meanwhile does not start a second follower.
    fireEvent.click(screen.getByRole("checkbox", { name: "Sam Lee, Read Only" }));
    await tick(60_000);
    const minute = fake.exchanges.filter((e) => e.path.includes("/calendars"));
    // Far inside the 300 a minute: about eight sync questions and no reloads (nothing new).
    expect(asked.length).toBeGreaterThanOrEqual(5);
    expect(asked.length).toBeLessThanOrEqual(10);
    expect(minute.length).toBeLessThan(30);
    expect(most).toBe(1);
    // The waits grow (2 s, 3 s, 4.5 s… up to 10 s).
    const gaps = asked.slice(1).map((t, i) => t - (asked[i] ?? 0));
    for (let i = 1; i < gaps.length; i++)
      expect(gaps[i] ?? 0).toBeGreaterThanOrEqual(gaps[i - 1] ?? 0);
    expect(Math.max(...gaps)).toBeLessThanOrEqual(10_000 + 300);
    // Hidden: nothing more is asked.
    again({ visible: false });
    await tick(15_000);
    const whileHidden = asked.length;
    await tick(60_000);
    expect(asked.length).toBe(whileHidden);
  });
});

describe("Calendar window: keys", () => {
  it("T, Alt+arrows and 1–5 inside the calendar; arrows move between events", async () => {
    const { client, now } = await signedIn(synced);
    show(client, now);
    const budget = await screen.findByRole("button", { name: /^Budget Review,/ });
    const label = rangeHeading().textContent;
    fireEvent.keyDown(budget, { key: "ArrowRight", altKey: true });
    expect(rangeHeading().textContent).not.toBe(label);
    fireEvent.keyDown(rangeHeading(), { key: "t" });
    expect(rangeHeading().textContent).toBe(label);
    fireEvent.keyDown(rangeHeading(), { key: "4" });
    expect(pressed("Month")).toHaveAttribute("aria-pressed", "true");
    fireEvent.keyDown(rangeHeading(), { key: "3" });
    expect(pressed("Week")).toHaveAttribute("aria-pressed", "true");
    // Not while typing in a field (the show/hide boxes).
    fireEvent.keyDown(screen.getByRole("checkbox", { name: "Family" }), { key: "1" });
    expect(pressed("Week")).toHaveAttribute("aria-pressed", "true");
    // One Tab stop; Down to the next event of the day, Right to the next day.
    const b = await screen.findByRole("button", { name: /^Budget Review,/ });
    b.focus();
    fireEvent.focus(b);
    fireEvent.keyDown(b, { key: "ArrowDown" });
    await waitFor(() => {
      expect(document.activeElement?.getAttribute("aria-label")).toMatch(/^Dentist,/);
    });
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "ArrowRight" });
    await waitFor(() => {
      expect(document.activeElement?.getAttribute("aria-label")).toMatch(/^Design Review,/);
    });
    expect(document.activeElement).toHaveAttribute("tabindex", "0");
    expect(ev("Budget Review")).toHaveAttribute("tabindex", "-1");
  });
});

describe("Calendar window: Month keys", () => {
  it("one day in the Tab order at a time: its number, its events and N More; arrows move days", async () => {
    const { client, now } = await signedIn(synced);
    show(client, now);
    await screen.findByRole("button", { name: /^Budget Review,/ });
    fireEvent.click(pressed("Month"));
    const grid = await screen.findByRole("grid", {
      name: rangeLabel("month", rangeOf("month", now, 1), now),
    });
    const tabbable = () =>
      [...grid.querySelectorAll<HTMLElement>("button")].filter((b) => b.tabIndex === 0);
    // Today (Wednesday): the day, two events and "3 More"; nothing of the other days.
    const day = within(grid).getByRole("button", { name: new RegExp(`^${longDate(now)}`) });
    expect(tabbable()).toHaveLength(4);
    expect(tabbable()[0]).toBe(day);
    const chips = tabbable().slice(1, 3);
    for (const c of chips) expect(c.className).toContain("mchip");
    expect(tabbable()[3]?.getAttribute("aria-label")).toBe(
      `3 More On ${longDate(now)}: Open The Day`,
    );
    const tue = within(grid).getByRole("button", {
      name: new RegExp(`^${longDate(addDays(now, -1))}`),
    });
    expect(tue).toHaveAttribute("tabindex", "-1");
    // An arrow on an event moves to the next day's number.
    const first = chips[0] as HTMLElement;
    first.focus();
    fireEvent.keyDown(first, { key: "ArrowRight" });
    const thu = within(grid).getByRole("button", {
      name: new RegExp(`^${longDate(addDays(now, 1))}`),
    });
    await waitFor(() => {
      expect(document.activeElement).toBe(thu);
    });
    expect(thu).toHaveAttribute("tabindex", "0");
    expect(day).toHaveAttribute("tabindex", "-1");
    expect(
      within(grid)
        .getAllByRole("button")
        .filter((b) => b.tabIndex === 0)[0],
    ).toBe(thu);
    // Enter on an event opens it (a button), and every event keeps its name.
    const chip = tabbable().find((b) => b.className.includes("mchip"));
    expect(chip?.getAttribute("aria-label")).toMatch(/, /);
    fireEvent.click(chip as HTMLElement);
    expect(await screen.findByRole("complementary")).toBeTruthy();
  });
});

describe("Calendar window: phone", () => {
  it("Agenda first, then Day with the week strip and Month with the picker; details full screen", async () => {
    const { client, now } = await signedIn(synced);
    show(client, now, { phone: true });
    const chips = await screen.findByRole("group", { name: "Calendar View" });
    expect(within(chips).getByRole("button", { name: "Agenda" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(await screen.findByRole("heading", { name: /^Today/ })).toBeTruthy();
    // New Event is the round button on a phone.
    expect(screen.getByRole("button", { name: "New Event" })).toHaveClass("fab");
    fireEvent.click(within(chips).getByRole("button", { name: "Day" }));
    expect(localStorage.getItem(PHONE_VIEW_KEY)).toBe("day");
    const strip = screen.getByRole("group", { name: "Days Of The Week" });
    expect(within(strip).getByRole("button", { name: longDate(now) })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    fireEvent.click(screen.getByRole("button", { name: "Next Day" }));
    expect(within(strip).getByRole("button", { name: longDate(addDays(now, 1)) })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(await screen.findByRole("button", { name: /^Design Review,/ })).toBeTruthy();
    fireEvent.click(within(chips).getByRole("button", { name: "Month" }));
    const month = await screen.findByRole("grid", { name: /^Month, / });
    fireEvent.click(within(month).getByRole("button", { name: new RegExp(`^${longDate(now)}`) }));
    const lunch = await screen.findByRole("button", { name: /^Lunch With Alex,/ });
    fireEvent.click(lunch);
    const pane = await screen.findByRole("complementary", { name: "Lunch With Alex" });
    expect(screen.queryByRole("group", { name: "Calendar View" })).toBeNull();
    fireEvent.click(within(pane).getByRole("button", { name: "Back" }));
    expect(screen.queryByRole("complementary")).toBeNull();
    expect(screen.getByRole("group", { name: "Calendar View" })).toBeTruthy();
  });
});
