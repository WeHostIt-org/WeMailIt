import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useState } from "react";
import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { mondayOf } from "../api/fakeCalendar.ts";
import type { CalendarWire, EventSearchHitWire } from "../api/types.ts";
import { renderApp } from "../test/renderApp.tsx";
import { calendarClient, type CalendarClient } from "./calendarClient.ts";
import { CalendarView } from "./CalendarView.tsx";
import { hiddenText, resultWhen, whereText, type EventSearchControl } from "./eventSearchModel.ts";

const ZONE = Intl.DateTimeFormat().resolvedOptions().timeZone;

async function signedIn() {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  fake.calendar.syncedAt(FAKE_MAILBOX.email, "a1", Math.floor(Date.now() / 1000) - 60);
  const client = calendarClient(fake.mail);
  if (!client) throw new Error("the fake has calendars");
  // The fake's clock is a Friday; the view shows that week.
  const monday = new Date(mondayOf(fake.now) * 1000);
  const now = new Date(monday.getFullYear(), monday.getMonth(), monday.getDate() + 2, 10, 20);
  return { fake, client, now };
}

type Props = Parameters<typeof CalendarView>[0];

interface Spies {
  closed: () => void;
  toBox: () => void;
  opened: () => void;
}

/** The Calendar window with a search box held as the shell holds it. */
function Harness({
  props,
  initial,
  spies,
}: {
  props: Props;
  initial: { text: string; query: string; open: boolean };
  spies: Spies;
}) {
  const [text, setText] = useState(initial.text);
  const [query, setQuery] = useState(initial.query);
  const [open, setOpen] = useState(initial.open);
  const [focus, setFocus] = useState(0);
  const control: EventSearchControl = {
    text,
    query,
    open,
    focusResults: focus,
    onChange: (v) => {
      setText(v);
      setQuery(v.trim());
    },
    onSubmit: () => {
      setQuery(text.trim());
    },
    onClose: () => {
      setText("");
      setQuery("");
      setOpen(false);
      spies.closed();
    },
    onOpen: () => {
      setOpen(true);
      spies.opened();
    },
    onDown: () => {
      setFocus((n) => n + 1);
    },
    onFocusBox: spies.toBox,
  };
  return (
    <>
      <button type="button" onClick={control.onDown}>
        Down In The Box
      </button>
      <CalendarView {...props} eventSearch={control} />
    </>
  );
}

function show(
  client: CalendarClient,
  now: Date,
  query: string,
  over: Partial<Props> = {},
  open = query !== "",
  text = query,
) {
  const spies = { closed: vi.fn(), toBox: vi.fn(), opened: vi.fn() };
  const props: Props = {
    client,
    phone: false,
    online: true,
    now: () => now,
    weekStart: 1,
    hour12: false,
    zone: ZONE,
    pollMs: 5,
    ...over,
  };
  render(<Harness props={props} initial={{ text, query, open }} spies={spies} />);
  return spies;
}

/** The calendars are read (the panel moves from the first-load screen to the week). */
const loaded = () => screen.findByRole("checkbox", { name: "Personal Calendar" });

/** The results, once there (after the calendars are read). */
async function results(count?: number) {
  await loaded();
  await waitFor(() => {
    if (count === undefined) expect(options().length).toBeGreaterThan(0);
    else expect(options()).toHaveLength(count);
  });
}

const panel = () => screen.getByRole("region", { name: /^Events Matching|^Search Events/ });
const options = () => within(panel()).queryAllByRole("option");
const titles = () => options().map((o) => o.querySelector(".t")?.textContent ?? "");

beforeAll(() => {
  Element.prototype.scrollIntoView = () => undefined;
});

beforeEach(() => {
  localStorage.clear();
});

describe("Searching events: the panel", () => {
  it("lists upcoming then past, a series once, with the found words marked and where", async () => {
    const { client, now } = await signedIn();
    show(client, now, "call");
    await results(3);
    expect(screen.getByRole("heading", { name: "Events Matching “call”" })).toBeTruthy();
    // The stand-up repeats (and one day of it changed): it shows once, at its next time.
    expect(titles()).toEqual([
      "Daily Stand-Up",
      "Call With Supplier",
      "Call With The Tokyo Office",
    ]);
    const upcoming = within(panel()).getByRole("group", { name: "Upcoming" });
    expect(within(upcoming).getAllByRole("option")).toHaveLength(1);
    const past = within(panel()).getByRole("group", { name: "Past" });
    expect(within(past).getAllByRole("option")).toHaveLength(2);
    // The found word is marked (its own background and weight) and the place says where.
    const standUp = options()[0];
    if (!standUp) throw new Error("a result");
    expect(standUp.querySelector("mark")?.textContent).toBe("Call");
    expect(standUp).toHaveTextContent("Found in the place.");
    expect(standUp).toHaveTextContent("Repeats");
    expect(options()[1]?.querySelector(".t mark")?.textContent).toBe("Call");
    expect(options()[1]).toHaveTextContent("Found in the title.");
    // The footer: what is searched, and the hidden calendar that is not.
    expect(panel()).toHaveTextContent(
      "Searches titles, places, notes and people in the calendars you show. 1 hidden calendar (Sam Lee) is not searched.",
    );
    expect(within(panel()).getByRole("button", { name: "Search It Too" })).toBeTruthy();
    expect(screen.getByText("3 events found.")).toBeTruthy();
  });

  it("finds people and shows them, and says when nothing matches in the range", async () => {
    const { client, now } = await signedIn();
    show(client, now, "priya");
    await results();
    expect(titles()).toContain("Budget Review");
    const budget = options().find((o) => o.textContent.includes("Budget Review"));
    expect(budget).toHaveTextContent(/people: “Priya Shah/);
    expect(budget?.querySelector(".m mark")?.textContent).toBe("Priya");
    expect(budget).toHaveTextContent("Found in the people.");
  });

  it("shows None Found with the range and the number of calendars searched", async () => {
    const { client, now } = await signedIn();
    show(client, now, "nothing-like-it");
    await loaded();
    expect(
      await screen.findByRole("heading", { name: "No Events Match “nothing-like-it”" }),
    ).toBeTruthy();
    expect(panel()).toHaveTextContent(
      "Searched titles, places, notes and people in 4 calendars, from 2 years back to 2 years ahead.",
    );
  });

  it("Search It Too shows the hidden calendar and searches again", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now, "customer");
    await loaded();
    expect(await screen.findByRole("heading", { name: "No Events Match “customer”" })).toBeTruthy();
    fireEvent.click(within(panel()).getByRole("button", { name: "Search It Too" }));
    await waitFor(() => {
      expect(titles()).toEqual(["Customer Visit"]);
    });
    expect(fake.exchanges.some((e) => e.method === "POST" && e.path.endsWith("/k4/shown"))).toBe(
      true,
    );
    expect(within(panel()).queryByRole("button", { name: "Search It Too" })).toBeNull();
  });

  it("choosing a result opens it on its day; the results stay until closed", async () => {
    const { client, now } = await signedIn();
    const spies = show(client, now, "call");
    await results(3);
    const supplier = options()[1];
    if (!supplier) throw new Error("a result");
    fireEvent.click(supplier);
    await waitFor(() => {
      expect(document.querySelector(".calendar.with-det")).not.toBeNull();
    });
    expect(supplier).toHaveAttribute("aria-selected", "true");
    expect(panel()).toBeTruthy();
    fireEvent.click(within(panel()).getByRole("button", { name: "Close Search" }));
    expect(spies.closed).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("region", { name: /^Events Matching/ })).toBeNull();
  });

  it("works with the keyboard: Down from the box, the arrows, Enter opens, Escape closes", async () => {
    const { client, now } = await signedIn();
    const spies = show(client, now, "call");
    await results(3);
    fireEvent.click(screen.getByRole("button", { name: "Down In The Box" }));
    await waitFor(() => {
      expect(options()[0]).toHaveFocus();
    });
    fireEvent.keyDown(options()[0] as HTMLElement, { key: "ArrowDown" });
    expect(options()[1]).toHaveFocus();
    fireEvent.keyDown(options()[1] as HTMLElement, { key: "End" });
    expect(options()[2]).toHaveFocus();
    fireEvent.keyDown(options()[2] as HTMLElement, { key: "Home" });
    expect(options()[0]).toHaveFocus();
    fireEvent.keyDown(options()[0] as HTMLElement, { key: "ArrowUp" });
    expect(spies.toBox).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(options()[1] as HTMLElement, { key: "Enter" });
    await waitFor(() => {
      expect(document.querySelector(".calendar.with-det")).not.toBeNull();
    });
    // Escape in the results closes the search, not the event opened from it.
    fireEvent.keyDown(options()[1] as HTMLElement, { key: "Escape" });
    expect(spies.closed).toHaveBeenCalledTimes(1);
    expect(document.querySelector(".calendar.with-det")).not.toBeNull();
  });

  it("shows the skeleton while typing, before the search runs", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now, "", {}, true, "ca");
    expect(await screen.findByRole("status", { name: "Searching" })).toBeTruthy();
    expect(document.querySelectorAll(".sr-skel")).toHaveLength(3);
    expect(fake.exchanges.some((e) => e.path.endsWith("calendars/search"))).toBe(false);
  });

  it("shows a failed search with Try Again", async () => {
    const { fake, client, now } = await signedIn();
    fake.calendar.failSearch = 500;
    show(client, now, "call");
    await loaded();
    expect(await screen.findByRole("heading", { name: "Could Not Search Events" })).toBeTruthy();
    const again = await screen.findByRole("button", { name: "Try Again" });
    fake.calendar.failSearch = null;
    fireEvent.click(again);
    await waitFor(() => {
      expect(titles()).toHaveLength(3);
    });
  });

  it("asks for a connection on the web when offline, and sends nothing", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now, "call", { online: false });
    expect(await screen.findByRole("heading", { name: "Search Needs A Connection" })).toBeTruthy();
    await act(() => new Promise((r) => setTimeout(r, 20)));
    expect(fake.exchanges.some((e) => e.path.endsWith("calendars/search"))).toBe(false);
  });

  it("fills the screen on a phone, from the Search button", async () => {
    const { client, now } = await signedIn();
    const spies = show(client, now, "", { phone: true }, false);
    fireEvent.click(await screen.findByRole("button", { name: "Search Events" }));
    expect(spies.opened).toHaveBeenCalledTimes(1);
    const box = await screen.findByRole("searchbox", { name: "Search Events" });
    expect(box).toHaveFocus();
    expect(document.querySelector(".calendar--phone > .cal-main")).toHaveAttribute("hidden");
    fireEvent.change(box, { target: { value: "call" } });
    await waitFor(() => {
      expect(titles()).toHaveLength(3);
    });
    // On a phone the time is in the second line.
    expect(options()[1]?.querySelector(".w")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    expect(spies.closed).toHaveBeenCalledTimes(1);
  });
});

describe("Searching events: the words", () => {
  const cal = (name: string): CalendarWire => ({
    id: name,
    accountId: "a1",
    name,
    colorIndex: 1,
    serverColor: null,
    readOnly: false,
    shown: false,
    events: 0,
    lastSyncedAt: null,
  });

  it("names hidden calendars and where a result matched", () => {
    expect(hiddenText([])).toBe("");
    expect(hiddenText([cal("Family")])).toBe("1 hidden calendar (Family) is not searched.");
    expect(hiddenText(["A", "B", "C", "D", "E"].map(cal))).toBe(
      "5 hidden calendars (A, B, C and 2 more) are not searched.",
    );
    expect(whereText(["title"])).toBe("title");
    expect(whereText(["title", "place"])).toBe("title and place");
    expect(whereText(["title", "notes", "people"])).toBe("title, notes and people");
  });

  it("says when a result is: its day and time, the year only when not this one", () => {
    const now = new Date(2026, 11, 1, 9, 0);
    const at = (d: Date, allDay = false): EventSearchHitWire => ({
      upcoming: true,
      matched: ["title"],
      excerpt: null,
      occurrence: {
        key: "k",
        eventId: "e",
        calendarId: "c",
        accountId: "a",
        summary: "x",
        location: "",
        start: Math.floor(d.getTime() / 1000),
        end: Math.floor(d.getTime() / 1000) + (allDay ? 86_400 : 3600),
        allDay,
        startDate: allDay ? "2026-12-03" : null,
        endDate: allDay ? "2026-12-04" : null,
        status: "confirmed",
        free: false,
        repeats: false,
        changed: false,
        ruleUnsupported: false,
        readOnly: false,
      },
    });
    expect(resultWhen(at(new Date(2026, 11, 1, 10, 0)), null, false, now)).toBe("Tue 1 Dec, 10:00");
    expect(resultWhen(at(new Date(2025, 9, 2, 9, 0)), null, false, now)).toBe(
      "Thu 2 Oct 2025, 09:00",
    );
    expect(resultWhen(at(new Date(2026, 11, 3), true), null, false, now)).toBe("Thu 3 Dec");
  });
});

describe("Searching events: the shell", () => {
  it("in Calendar the box searches events; Ctrl+E and / go to it", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await renderApp({ source: "server", clients: fake });
    await screen.findByRole("searchbox", { name: "Search All Mail" });
    fireEvent.click(await screen.findByRole("button", { name: "Calendar" }));
    const box = await screen.findByRole("searchbox", { name: "Search Events" });
    expect(box).toHaveAttribute("placeholder", "Search Events");
    fireEvent.keyDown(window, { key: "e", ctrlKey: true });
    expect(box).toHaveFocus();
    box.blur();
    fireEvent.keyDown(document.body, { key: "/" });
    expect(box).toHaveFocus();
    // Typing opens the results; Escape closes them and empties the box.
    fireEvent.change(box, { target: { value: "call" } });
    fireEvent.keyDown(box, { key: "Enter" });
    expect(await screen.findByRole("region", { name: "Events Matching “call”" })).toBeTruthy();
    fireEvent.keyDown(box, { key: "Escape" });
    expect(screen.queryByRole("region", { name: /^Events Matching/ })).toBeNull();
    expect(box).toHaveValue("");
    // In Mail, / is not taken.
    fireEvent.keyDown(window, { key: "1", ctrlKey: true });
    const mailBox = await screen.findByRole("searchbox", { name: "Search All Mail" });
    mailBox.blur();
    fireEvent.keyDown(document.body, { key: "/" });
    expect(mailBox).not.toHaveFocus();
  });
});
