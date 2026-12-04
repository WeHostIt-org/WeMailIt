import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeAll, beforeEach, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { mondayOf } from "../api/fakeCalendar.ts";
import type { CalendarWire } from "../api/types.ts";
import { failingText, readCalendarFile } from "./feedWords.ts";
import { calendarClient, type CalendarClient } from "./calendarClient.ts";
import { CalendarView } from "./CalendarView.tsx";

const ZONE = Intl.DateTimeFormat().resolvedOptions().timeZone;

async function signedIn() {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  fake.calendar.syncedAt(FAKE_MAILBOX.email, "a1", Math.floor(Date.now() / 1000) - 60);
  const client = calendarClient(fake.mail);
  if (!client) throw new Error("the fake has calendars");
  const monday = new Date(mondayOf(fake.now) * 1000);
  const now = new Date(monday.getFullYear(), monday.getMonth(), monday.getDate() + 2, 10, 20);
  return { fake, client, now };
}

function show(client: CalendarClient, now: Date, phone = false) {
  render(
    <CalendarView
      client={client}
      phone={phone}
      online
      now={() => now}
      weekStart={1}
      hour12={false}
      zone={ZONE}
      pollMs={5}
    />,
  );
}

const loaded = () => screen.findByRole("checkbox", { name: "Personal Calendar" });

/** The toast saying `text` (also said in the live region). */
const toast = (text: string | RegExp) => screen.findByText(text, { selector: ".cal-toast > span" });

/** A calendar file of two events, the second a meeting with people. */
const FILE = [
  "BEGIN:VCALENDAR",
  "VERSION:2.0",
  "BEGIN:VEVENT",
  "UID:keynote-1",
  "DTSTART:20270309T090000Z",
  "DTEND:20270309T103000Z",
  "SUMMARY:Opening Keynote",
  "LOCATION:Hall A",
  "END:VEVENT",
  "BEGIN:VEVENT",
  "UID:dinner-1",
  "DTSTART:20270309T190000Z",
  "SUMMARY:Speakers' Dinner",
  "ORGANIZER:mailto:host@example.org",
  "ATTENDEE:mailto:one@example.org",
  "ATTENDEE:mailto:two@example.org",
  "END:VEVENT",
  "END:VCALENDAR",
  "",
].join("\r\n");

const fileInput = () => {
  const input = document.querySelector<HTMLInputElement>('input[type="file"]');
  if (!input) throw new Error("no file input");
  return input;
};

const choose = (file: File) => {
  fireEvent.change(fileInput(), { target: { files: [file] } });
};

beforeAll(() => {
  Element.prototype.scrollIntoView = () => undefined;
});

beforeEach(() => {
  localStorage.clear();
});

describe("Subscribed calendars: the words", () => {
  const cal = (sub: Partial<NonNullable<CalendarWire["subscription"]>>): CalendarWire => ({
    id: "s1",
    accountId: "a1",
    name: "UK Holidays",
    colorIndex: 1,
    serverColor: null,
    readOnly: true,
    shown: true,
    events: 3,
    subscription: { host: "holidays.example.org", refresh: "daily", leftOut: 0, ...sub },
  });
  const now = new Date(2026, 11, 3, 10, 0);
  const at = (d: Date) => Math.floor(d.getTime() / 1000);

  it("says since when, why, and which events are still shown", () => {
    const text = failingText(
      cal({
        failingSince: at(new Date(2026, 11, 2, 8, 0)),
        fetchedAt: at(new Date(2026, 10, 29, 8, 0)),
        problemMessage: "The site did not answer.",
      }),
      now,
    );
    expect(text).toBe(
      `“UK Holidays” could not be refreshed since yesterday (the site did not answer). The events from ${new Date(2026, 10, 29).toLocaleDateString(undefined, { day: "numeric", month: "short" })} are still shown.`,
    );
  });

  it("says nothing for a calendar that refreshes", () => {
    expect(failingText(cal({ failingSince: null }), now)).toBeNull();
    expect(failingText({ ...cal({}), subscription: null }, now)).toBeNull();
  });

  it("refuses files that are not calendar files or larger than 5 MB before reading them", async () => {
    expect(await readCalendarFile(new File(["x"], "notes.txt", { type: "text/plain" }))).toEqual({
      problem: "“notes.txt” is not a calendar file (.ics).",
    });
    const big = new File(["x"], "big.ics", { type: "text/calendar" });
    Object.defineProperty(big, "size", { value: 5 * 1024 * 1024 + 1 });
    expect(await readCalendarFile(big)).toEqual({
      problem: "“big.ics” is larger than 5 MB, so it cannot be imported.",
    });
    expect(await readCalendarFile(new File([FILE], "conf.ics"))).toEqual({
      name: "conf.ics",
      text: FILE,
    });
  });
});

describe("Subscribe To A Calendar", () => {
  it("refuses a private address, then subscribes to a public one, read only with a link mark", async () => {
    const { client, now } = await signedIn();
    show(client, now);
    await loaded();
    fireEvent.click(screen.getByRole("button", { name: "Add Calendar" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Subscribe To A Calendar…" }));
    const dialog = screen.getByRole("dialog", { name: "Subscribe To A Calendar" });
    expect(within(dialog).getByText(/Addresses starting with webcal:\/\//)).toBeTruthy();
    const address = within(dialog).getByLabelText("Calendar Address");
    fireEvent.change(address, { target: { value: "http://192.168.1.20/cal.ics" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Subscribe" }));
    // http is refused first; a private https address says why.
    await within(dialog).findByText("Only https addresses on the internet can be used.");
    fireEvent.change(address, { target: { value: "https://192.168.1.20/cal.ics" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Subscribe" }));
    await within(dialog).findByText(
      "Only https addresses on the internet can be used. This one is on a private network.",
    );
    expect(address.getAttribute("aria-invalid")).toBe("true");
    // Said at once, and the focus is back on the address it is about.
    expect(within(dialog).getByRole("alert").textContent).toMatch(/private network/);
    await waitFor(() => {
      expect(document.activeElement).toBe(address);
    });
    expect(
      within(dialog).getByRole<HTMLButtonElement>("button", { name: "Subscribe" }).disabled,
    ).toBe(true);
    // A site that does not answer may answer later: Subscribe stays on to try again.
    fireEvent.change(address, { target: { value: "https://unreachable.example.org/cal.ics" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Subscribe" }));
    await within(dialog).findByText("The site did not answer.");
    expect(address.getAttribute("aria-invalid")).toBeNull();
    expect(
      within(dialog).getByRole<HTMLButtonElement>("button", { name: "Subscribe" }).disabled,
    ).toBe(false);
    // Nothing was kept.
    expect((await client.calendars()).accounts[0]?.calendars.some((c) => c.subscription)).toBe(
      false,
    );

    fireEvent.change(address, { target: { value: "webcal://holidays.example.org/uk.ics" } });
    fireEvent.change(within(dialog).getByLabelText(/^Name/), { target: { value: "UK Holidays" } });
    fireEvent.change(within(dialog).getByLabelText("Refresh"), { target: { value: "weekly" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Subscribe" }));
    await toast("Subscribed to “UK Holidays”. It is read only.");
    expect(screen.queryByRole("dialog", { name: "Subscribe To A Calendar" })).toBeNull();
    const row = await screen.findByRole("checkbox", { name: "UK Holidays, Subscribed, Read Only" });
    expect(
      row.closest("li")?.querySelector('[title^="Subscribed: holidays.example.org"]'),
    ).toBeTruthy();
    const sub = (await client.calendars()).accounts[0]?.calendars.find((c) => c.subscription);
    expect(sub?.subscription?.refresh).toBe("weekly");
  });

  it("removes a subscription to Recently Deleted, where Put Back brings it back", async () => {
    const { client, now } = await signedIn();
    const feeds = client.feeds;
    if (!feeds) throw new Error("the fake subscribes");
    await feeds.subscribeCalendar("a1", { address: "https://holidays.example.org/uk.ics" });
    show(client, now);
    await screen.findByRole("checkbox", { name: "UK Holidays, Subscribed, Read Only" });
    fireEvent.click(screen.getByRole("button", { name: "More For UK Holidays" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Remove Subscription…" }));
    const ask = screen.getByRole("alertdialog", { name: "Remove “UK Holidays”?" });
    expect(within(ask).getByText(/Nothing on the mail server changes/)).toBeTruthy();
    fireEvent.click(within(ask).getByRole("button", { name: "Remove" }));
    await toast("Removed “UK Holidays”. WeMailIt keeps it for 30 days under Recently Deleted.");
    await waitFor(() => {
      expect(screen.queryByRole("checkbox", { name: /^UK Holidays/ })).toBeNull();
    });
    fireEvent.click(screen.getByRole("button", { name: "Recently Deleted Events" }));
    const removed = await screen.findByRole("region", { name: "Removed Subscriptions" });
    expect(within(removed).getByRole("listitem").textContent).toMatch(
      /^UK Holidaysholidays\.example\.org · 3 events · Removed /,
    );
    fireEvent.click(within(removed).getByRole("button", { name: "Put Back" }));
    await toast("Put back “UK Holidays” with its events.");
    await screen.findByRole("checkbox", { name: "UK Holidays, Subscribed, Read Only" });
  });

  it("says once that a subscription cannot be refreshed, with Try Now", async () => {
    const { fake, client, now } = await signedIn();
    const feeds = client.feeds;
    if (!feeds) throw new Error("the fake subscribes");
    const got = await feeds.subscribeCalendar("a1", {
      address: "https://holidays.example.org/uk.ics",
    });
    fake.calendar.feedFails = "unreachable";
    await feeds.refreshSubscription(got.calendar?.id ?? "");
    show(client, now);
    await toast(
      /^“UK Holidays” could not be refreshed today \(the site did not answer\)\. The events from .+ are still shown\.$/,
    );
    fake.calendar.feedFails = null;
    fireEvent.click(screen.getByRole("button", { name: "Try Now" }));
    await toast("Refreshed “UK Holidays”.");
    await waitFor(() => {
      expect(
        screen.queryByText(/could not be refreshed/, { selector: ".cal-toast > span" }),
      ).toBeNull();
    });
  });
});

describe("Import A Calendar File", () => {
  it("previews, imports the new events without people, then skips them the second time", async () => {
    const { client, now } = await signedIn();
    show(client, now);
    await loaded();
    fireEvent.click(screen.getByRole("button", { name: "More For Personal Calendar" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Import From File…" }));
    choose(new File([FILE], "conference-2027.ics", { type: "text/calendar" }));
    const dialog = await screen.findByRole("dialog", { name: "Import “conference-2027.ics”" });
    await within(dialog).findByText("2 events found. Choose which to add, and to which calendar.");
    expect(within(dialog).getByText("2 New")).toBeTruthy();
    expect(within(dialog).getByText(/3 people \(imported without people\)/)).toBeTruthy();
    // Start and end of the keynote (90 minutes); the dinner has no end.
    expect(within(dialog).getByText(/Hall A/).textContent).toMatch(/\d{2}:\d{2} – \d{2}:\d{2}/);
    expect(within(dialog).getByText(/3 people/).textContent).not.toMatch(/ – /);
    expect(
      within(dialog).getByText(/Meetings are imported as your own events without people/),
    ).toBeTruthy();
    expect(within(dialog).getByLabelText<HTMLSelectElement>("Add To").value).toBe("k1");
    // Only calendars of yours that can be changed are offered.
    const options = within(dialog)
      .getAllByRole("option")
      .map((o) => o.textContent);
    expect(options.some((o) => o.startsWith("Company Holidays"))).toBe(false);
    fireEvent.click(within(dialog).getByRole("button", { name: "Import 2 Events" }));
    await toast("Imported 2 events into “Personal Calendar”.");

    // The same file again: both are already there.
    fireEvent.click(screen.getByRole("button", { name: "More For Personal Calendar" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Import From File…" }));
    choose(new File([FILE], "conference-2027.ics", { type: "text/calendar" }));
    const again = await screen.findByRole("dialog", { name: "Import “conference-2027.ics”" });
    await within(again).findByText("0 New");
    expect(within(again).getByText(/2 Already In/)).toBeTruthy();
    expect(
      within(again).getByRole<HTMLButtonElement>("button", { name: "Import 0 Events" }).disabled,
    ).toBe(true);
    // Another calendar: they are new there.
    fireEvent.change(within(again).getByLabelText("Add To"), { target: { value: "k5" } });
    await within(again).findByText("2 New");
    fireEvent.click(within(again).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog", { name: /^Import/ })).toBeNull();
  });

  it("imports only the events ticked, and a dropped file too", async () => {
    const { client, now } = await signedIn();
    show(client, now);
    const personal = await loaded();
    fireEvent.drop(personal, {
      dataTransfer: {
        files: [new File([FILE], "dropped.ics", { type: "text/calendar" })],
        types: ["Files"],
      },
    });
    const dialog = await screen.findByRole("dialog", { name: "Import “dropped.ics”" });
    const dinner = await within(dialog).findByRole("checkbox", { name: /Speakers' Dinner/ });
    fireEvent.click(dinner);
    fireEvent.click(within(dialog).getByRole("button", { name: "Import 1 Event" }));
    await toast("Imported 1 event into “Personal Calendar”.");
  });

  it("stops where the mail server failed, says so, and tries the rest again", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    await loaded();
    fireEvent.click(screen.getByRole("button", { name: "More For Personal Calendar" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Import From File…" }));
    choose(new File([FILE], "conference-2027.ics", { type: "text/calendar" }));
    const dialog = await screen.findByRole("dialog", { name: "Import “conference-2027.ics”" });
    await within(dialog).findByText("2 New");
    fake.calendar.importFailsAfter = 1;
    fireEvent.click(within(dialog).getByRole("button", { name: "Import 2 Events" }));
    const said = await within(dialog).findByRole("alert");
    expect(said.textContent).toBe(
      "1 event was added to Personal Calendar. The import stopped there: The mail server did not answer. Try again in a moment. 1 event was not added; Import tries it again.",
    );
    // Still open, with what is left chosen.
    await within(dialog).findByText("1 New");
    fake.calendar.importFailsAfter = null;
    fireEvent.click(within(dialog).getByRole("button", { name: "Import 1 Event" }));
    await toast("Imported 1 event into “Personal Calendar”.");
  });

  it("says why a file is not imported", async () => {
    const { client, now } = await signedIn();
    show(client, now);
    await loaded();
    fireEvent.click(screen.getByRole("button", { name: "Add Calendar" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Import From File…" }));
    choose(new File(["hello"], "notes.txt", { type: "text/plain" }));
    await screen.findByText("“notes.txt” is not a calendar file (.ics).");
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    fireEvent.click(screen.getByRole("button", { name: "Add Calendar" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Import From File…" }));
    choose(new File(["BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n"], "empty.ics"));
    const dialog = await screen.findByRole("dialog", { name: "Import “empty.ics”" });
    await within(dialog).findByText("The calendar has no events.");
    expect(
      within(dialog).getByRole<HTMLButtonElement>("button", { name: "Import 0 Events" }).disabled,
    ).toBe(true);
  });

  it("is a full-screen form on a phone", async () => {
    const { client, now } = await signedIn();
    show(client, now, true);
    // On a phone the pane is in the drawer; the file still opens the form.
    await waitFor(() => {
      expect(document.querySelector('input[type="file"]')).toBeTruthy();
    });
    choose(new File([FILE], "conference-2027.ics", { type: "text/calendar" }));
    const sheet = await screen.findByRole("dialog", { name: "Import “conference-2027.ics”" });
    expect(sheet.classList.contains("sheet--full")).toBe(true);
  });
});
