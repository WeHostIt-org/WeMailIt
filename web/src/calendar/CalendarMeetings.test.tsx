// Calendar round three in the window: attendees in the editor, Your Answer in the details,
// delete with "Tell …", and Remove From Calendar of a cancelled event.

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeAll, beforeEach, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { mondayOf } from "../api/fakeCalendar.ts";
import type { OccurrenceWire } from "../api/types.ts";
import { calendarClient, type CalendarClient } from "./calendarClient.ts";
import { CalendarView } from "./CalendarView.tsx";
import { EventEditor } from "./CalendarWrite.tsx";

const ZONE = Intl.DateTimeFormat().resolvedOptions().timeZone;
const ME = FAKE_MAILBOX.email;

async function signedIn() {
  const fake = new FakeServer({ start: "signedOut" });
  fake.calendar.withInvitations = true;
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
  const drafts: ({ name: string } | null)[] = [];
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
    onDraft: (d) => {
      drafts.push(d);
    },
    ...over,
  };
  const view = render(<CalendarView {...props} />);
  return { view, drafts };
}

const openDetails = async (name: string) => {
  fireEvent.click(await screen.findByRole("button", { name: new RegExp(`^${name},`) }));
  return screen.findByRole("complementary", { name });
};
const toastSays = (re: RegExp) =>
  waitFor(() => {
    expect(document.querySelector(".cal-toast")?.textContent ?? "").toMatch(re);
  });

beforeAll(() => {
  Element.prototype.scrollIntoView = () => undefined;
});

beforeEach(() => {
  localStorage.clear();
});

describe("Calendar round three: attendees in the editor", () => {
  it("Enter, a comma or Tab adds; duplicates and your own address are left out", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    await screen.findByRole("button", { name: /^Dentist,/ });
    fireEvent.click(screen.getByRole("button", { name: "New Event" }));
    const dlg = await screen.findByRole("dialog", { name: "New Event" });
    expect(within(dlg).getByRole("button", { name: "Save" })).toBeTruthy();
    const box = within(dlg).getByLabelText("Attendees");
    fireEvent.change(box, { target: { value: "lee.chen@example.test" } });
    fireEvent.keyDown(box, { key: "Enter" });
    fireEvent.change(box, { target: { value: "LEE.CHEN@example.test," } });
    fireEvent.change(box, { target: { value: "bo@example.test" } });
    fireEvent.keyDown(box, { key: "Tab" });
    fireEvent.change(box, { target: { value: `${ME};` } });
    const chips = within(dlg).getByRole("list", { name: "Invited" });
    expect(
      within(chips)
        .getAllByRole("listitem")
        .map((li) => li.textContent),
    ).toEqual(["lee.chen@example.test", "bo@example.test"]);
    // A meeting: the save button and the line say who sends the invitations.
    const save = within(dlg).getByRole("button", { name: "Save And Send Invitations" });
    expect(
      within(dlg).getByText(
        "Your calendar server sends the invitations to 2 people when you save (the calendar server does this, not WeMailIt).",
      ),
    ).toBeTruthy();
    expect(box).toHaveAccessibleDescription(/sends the invitations to 2 people/);
    fireEvent.change(within(dlg).getByLabelText("Title"), { target: { value: "Kick-Off" } });
    fireEvent.click(save);
    await toastSays(/^Saved “Kick-Off” on the mail server/);
    const post = fake.exchanges.find(
      (e) => e.method === "POST" && /\/calendars\/k\d\/events$/.test(e.path),
    );
    expect(post?.request).toMatchObject({
      fields: { attendees: ["lee.chen@example.test", "bo@example.test"] },
    });
  });

  it("pasting a To line (names, angle brackets, a quoted comma) makes valid chips", async () => {
    const { client, now } = await signedIn();
    show(client, now);
    await screen.findByRole("button", { name: /^Dentist,/ });
    fireEvent.click(screen.getByRole("button", { name: "New Event" }));
    const dlg = await screen.findByRole("dialog", { name: "New Event" });
    const box = within(dlg).getByLabelText("Attendees");
    fireEvent.change(box, {
      target: {
        value:
          'Dana Reyes <dana@example.com>, "Lee, Sam" <sam@example.com>; bo@example.test ana@example.test, Kim <kim@exa',
      },
    });
    const chips = within(dlg).getByRole("list", { name: "Invited" });
    expect(
      within(chips)
        .getAllByRole("listitem")
        .map((li) => li.textContent),
    ).toEqual(["dana@example.com", "sam@example.com", "bo@example.test", "ana@example.test"]);
    // The piece still being typed stays in the box.
    expect(box).toHaveValue("Kim <kim@exa");
    fireEvent.change(box, { target: { value: "Kim <kim@example.com>" } });
    fireEvent.keyDown(box, { key: "Enter" });
    expect(within(chips).getAllByRole("listitem")).toHaveLength(5);
    expect(within(dlg).queryByText(/Correct or remove/)).toBeNull();
    expect(within(dlg).getByRole("button", { name: "Save And Send Invitations" })).toBeEnabled();
  });

  it("an address that is not one is marked and blocks Save until it is removed", async () => {
    const { client, now } = await signedIn();
    show(client, now);
    await screen.findByRole("button", { name: /^Dentist,/ });
    fireEvent.click(screen.getByRole("button", { name: "New Event" }));
    const dlg = await screen.findByRole("dialog", { name: "New Event" });
    const box = within(dlg).getByLabelText("Attendees");
    fireEvent.change(box, { target: { value: "not-an-address" } });
    fireEvent.keyDown(box, { key: "Enter" });
    expect(
      within(dlg).getByText("Correct or remove not-an-address: it is not an email address."),
    ).toBeTruthy();
    expect(box).toHaveAttribute("aria-invalid", "true");
    expect(within(dlg).getByText("(not an email address)", { exact: false })).toBeTruthy();
    expect(within(dlg).getByRole("button", { name: "Save And Send Invitations" })).toBeDisabled();
    fireEvent.click(within(dlg).getByRole("button", { name: "Remove not-an-address" }));
    expect(within(dlg).getByRole("button", { name: "Save" })).toBeEnabled();
    expect(within(dlg).queryByText(/Correct or remove/)).toBeNull();
    // The focus goes back to the box.
    expect(document.activeElement).toBe(box);
  });

  it("an existing meeting saves and sends updates; the unsaved-changes guard sees attendees", async () => {
    const { client, now } = await signedIn();
    show(client, now);
    const pane = await openDetails("Budget Review");
    fireEvent.click(within(pane).getByRole("button", { name: "Edit" }));
    const dlg = await screen.findByRole("dialog", { name: "Edit Event" });
    // Nothing changed yet: nothing would be sent, and the button says so.
    expect(within(dlg).getByRole("button", { name: "Save" })).toBeTruthy();
    expect(within(dlg).queryByRole("button", { name: "Save And Send Updates" })).toBeNull();
    expect(within(dlg).getByText(/^Nothing is sent to the 3 people invited/)).toBeTruthy();
    // A reminder of your own sends nothing either.
    fireEvent.change(within(dlg).getByLabelText("Reminder"), { target: { value: "none" } });
    expect(within(dlg).getByRole("button", { name: "Save" })).toBeTruthy();
    // A new place does.
    const place = within(dlg).getByLabelText<HTMLInputElement>("Location");
    const was = place.value;
    fireEvent.change(place, { target: { value: "Room 9" } });
    expect(within(dlg).getByRole("button", { name: "Save And Send Updates" })).toBeTruthy();
    expect(within(dlg).getByText(/sends the updates to 3 people/)).toBeTruthy();
    fireEvent.change(place, { target: { value: was } });
    expect(within(dlg).getByRole("button", { name: "Save" })).toBeTruthy();
    fireEvent.click(within(dlg).getByRole("button", { name: "Remove finance@example.test" }));
    expect(within(dlg).getByRole("button", { name: "Save And Send Updates" })).toBeTruthy();
    fireEvent.click(within(dlg).getByRole("button", { name: "Cancel" }));
    expect(await screen.findByRole("alertdialog", { name: /Discard Your Changes/ })).toBeTruthy();
  });

  it("attendees the server locks are shown, not changed", async () => {
    const { client } = await signedIn();
    const writer = client.write;
    if (!writer) throw new Error("a writer");
    const editor = await writer.eventEditor("e5");
    render(
      <EventEditor
        writer={writer}
        calendars={[]}
        editor={{ ...editor, locked: [...editor.locked, "attendees"] }}
        zone={ZONE}
        phone={false}
        online
        onDraft={() => undefined}
        onClose={() => undefined}
        onSaved={() => undefined}
      />,
    );
    const dlg = await screen.findByRole("dialog", { name: "Edit Event" });
    expect(within(dlg).queryByRole("textbox", { name: "Attendees" })).toBeNull();
    const chips = within(dlg).getByRole("list", { name: "Invited" });
    expect(within(chips).getAllByRole("listitem")).toHaveLength(3);
    expect(within(dlg).queryByRole("button", { name: /^Remove / })).toBeNull();
    expect(within(dlg).getByText(/WeMailIt cannot change who is invited/)).toBeTruthy();
  });

  it("the phone editor has the same field", async () => {
    const { client, now } = await signedIn();
    show(client, now, { phone: true });
    fireEvent.click(await screen.findByRole("button", { name: "New Event" }));
    const sheet = await screen.findByRole("dialog", { name: "New Event" });
    const box = within(sheet).getByLabelText("Attendees");
    fireEvent.change(box, { target: { value: "ana.silva@example.test," } });
    expect(within(sheet).getByRole("button", { name: "Save And Send Invitations" })).toBeTruthy();
  });
});

describe("Calendar round three: your answer in the details", () => {
  it("shows the answer as pressed buttons and who sends it; Accept saves and sends", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const pane = await openDetails("Call With Supplier");
    const group = await within(pane).findByRole("group", { name: "Your Answer" });
    expect(within(group).getByRole("button", { name: "Tentative" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(within(group).getByRole("button", { name: "Accept" })).toHaveAttribute(
      "aria-pressed",
      "false",
    );
    expect(within(pane).getByText(/Your calendar server sends your answer to/)).toBeTruthy();
    // Nothing is sent by opening it.
    expect(fake.calendar.sent).toEqual([]);
    fireEvent.click(within(group).getByRole("button", { name: "Accept" }));
    await toastSays(
      /^You accepted “Call With Supplier”\. Your calendar server sends your answer to Jo Miller \(the mail server does this, not WeMailIt\)\./,
    );
    expect(fake.calendar.sent).toMatchObject([{ kind: "answer", answer: "accepted" }]);
    await waitFor(() => {
      expect(within(pane).getByRole("button", { name: "Accept" })).toHaveAttribute(
        "aria-pressed",
        "true",
      );
    });
    const post = fake.exchanges.find((e) => e.path.endsWith("/events/e6/answer"));
    expect(post?.request).toEqual({
      answer: "accepted",
      revision: expect.any(String) as string,
      sendReply: true,
    });
  });

  it("an invitation cannot be edited, with the engine's reason; Decline closes the details", async () => {
    const { client, now } = await signedIn();
    show(client, now);
    const pane = await openDetails("Call With Supplier");
    await within(pane).findByRole("group", { name: "Your Answer" });
    expect(within(pane).getByRole("button", { name: "Edit" })).toBeDisabled();
    expect(
      within(pane).getByText(
        "Only the organizer can change this event. You can change your answer.",
      ),
    ).toBeTruthy();
    fireEvent.click(within(pane).getByRole("button", { name: "Decline" }));
    await toastSays(/^You declined “Call With Supplier”/);
    await waitFor(() => {
      expect(screen.queryByRole("complementary")).toBeNull();
    });
  });

  it("not named among the people: Answer As… first, then the answer as your address", async () => {
    // Review M1 (security): the calendar's Your Answer asks as the card does.
    const { fake, client, now } = await signedIn();
    fake.calendar.leaveYouOut(ME, "e6");
    show(client, now);
    const pane = await openDetails("Call With Supplier");
    const as = await within(pane).findByRole("button", { name: "Answer As…" });
    expect(within(pane).queryByRole("button", { name: "Accept" })).toBeNull();
    expect(within(pane).queryByText(/You Answer As/)).toBeNull();
    fireEvent.click(as);
    const menu = within(pane).getByRole("menu", { name: "Answer As" });
    // A click outside closes it without choosing.
    fireEvent.pointerDown(document.body);
    expect(within(pane).queryByRole("menu")).toBeNull();
    fireEvent.click(as);
    expect(menu).toBeTruthy();
    const item = within(pane).getByRole("menuitem");
    expect(item).toHaveTextContent(ME);
    fireEvent.click(item);
    expect(within(pane).getByText(/You Answer As/)).toHaveTextContent(ME);
    const accept = within(pane).getByRole("button", { name: "Accept" });
    await waitFor(() => {
      expect(document.activeElement).toBe(accept);
    });
    fireEvent.click(accept);
    await toastSays(/^You accepted “Call With Supplier”/);
    const post = fake.exchanges.find((e) => e.path.endsWith("/events/e6/answer"));
    expect(post?.request).toMatchObject({ answer: "accepted", answerAsSelf: true });
  });

  it("an answer as your address is refused unless chosen (the fake mirrors the engine)", async () => {
    const { fake } = await signedIn();
    fake.calendar.leaveYouOut(ME, "e6");
    const ev = fake.calendar.eventOf(ME, "e6");
    if (!ev) throw new Error("the fake has e6");
    const answer = (body: unknown) =>
      fake.calendar.route("POST", ["calendars", "events", "e6", "answer"], "", body, ME, "a1");
    const refused = answer({ answer: "accepted", revision: `"${String(ev.rev ?? 1)}"` });
    expect(refused?.status).toBe(422);
    expect(JSON.stringify(refused?.body)).toContain("answerAsSelf");
    expect(fake.calendar.sent).toEqual([]);
  });

  it("offline the buttons are off and say why", async () => {
    const { client, now } = await signedIn();
    show(client, now, { online: false });
    const pane = await openDetails("Call With Supplier");
    const group = await within(pane).findByRole("group", { name: "Your Answer" });
    expect(within(group).getByRole("button", { name: "Accept" })).toBeDisabled();
    expect(within(pane).getByText("Answering needs a connection.")).toBeTruthy();
  });

  it("the phone shows the answer as a bar at the bottom of the details", async () => {
    const { client, now } = await signedIn();
    show(client, now, { phone: true });
    const pane = await openDetails("Call With Supplier");
    const group = await within(pane).findByRole("group", { name: "Your Answer" });
    expect(group.closest(".det-answer--bar")).not.toBeNull();
    expect(pane.lastElementChild?.contains(group)).toBe(true);
  });
});

/**
 * The fake hides declined meetings and does not know `showDeclined` yet: this client
 * gives back, while it is asked for, every occurrence seen before that is now left out,
 * marked `declined`, as the server is to do. Call With Supplier repeats here (`series`).
 */
function withDeclined(client: CalendarClient, series = false) {
  const asked: boolean[] = [];
  const seen = new Map<string, OccurrenceWire>();
  const wrapped: CalendarClient = {
    ...client,
    events: async (range, options) => {
      const on = (range as { showDeclined?: unknown }).showDeclined === true;
      asked.push(on);
      const data = await client.events(range, options);
      const list = data.occurrences.map((o) =>
        series && o.eventId === "e6" ? { ...o, repeats: true } : o,
      );
      for (const o of list) seen.set(o.key, o);
      if (!on) return { ...data, occurrences: list };
      const have = new Set(list.map((o) => o.key));
      const back = [...seen.values()]
        .filter((o) => !have.has(o.key) && o.start < range.to && o.end > range.from)
        .map((o) => ({ ...o, declined: true }));
      return { ...data, occurrences: [...list, ...back] };
    },
  };
  return { wrapped, asked };
}

describe("Calendar round three: declined meetings", () => {
  it("Undo on the decline notice answers as before", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const pane = await openDetails("Call With Supplier");
    await within(pane).findByRole("group", { name: "Your Answer" });
    fireEvent.click(within(pane).getByRole("button", { name: "Decline" }));
    await toastSays(/^You declined “Call With Supplier”; it is no longer shown\./);
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    await toastSays(/^You answered Tentative to “Call With Supplier”\./);
    const answers = fake.exchanges
      .filter((e) => e.path.endsWith("/events/e6/answer"))
      .map((e) => (e.request as { answer: string }).answer);
    expect(answers).toEqual(["declined", "tentative"]);
    expect(await screen.findByRole("button", { name: /^Call With Supplier,/ })).toBeTruthy();
  });

  it("Show Declined Meetings brings a declined one back, struck through, to answer again", async () => {
    const { fake, client, now } = await signedIn();
    const { wrapped, asked } = withDeclined(client);
    show(wrapped, now);
    const pane = await openDetails("Call With Supplier");
    await within(pane).findByRole("group", { name: "Your Answer" });
    fireEvent.click(within(pane).getByRole("button", { name: "Decline" }));
    await toastSays(/^You declined “Call With Supplier”/);
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: /^Call With Supplier,/ })).toBeNull();
    });
    const box = screen.getByRole("checkbox", { name: "Show Declined Meetings" });
    expect(box).not.toBeChecked();
    fireEvent.click(box);
    const ev = await screen.findByRole("button", { name: /^Call With Supplier,.*Declined/ });
    expect(ev).toHaveClass("cancel");
    expect(asked.at(-1)).toBe(true);
    // Remembered on this device.
    expect(localStorage.getItem("wemailit.calendar.showDeclined")).toBe("on");
    fireEvent.click(ev);
    const again = await screen.findByRole("complementary", { name: "Call With Supplier" });
    const group = await within(again).findByRole("group", { name: "Your Answer" });
    fireEvent.click(within(group).getByRole("button", { name: "Accept" }));
    await toastSays(/^You accepted “Call With Supplier”/);
    expect(fake.calendar.sent.at(-1)).toMatchObject({ kind: "answer", answer: "accepted" });
  });

  it("an answer in the details of a series says it is for every day", async () => {
    const { client, now } = await signedIn();
    const { wrapped } = withDeclined(client, true);
    show(wrapped, now);
    const pane = await openDetails("Call With Supplier");
    await within(pane).findByRole("group", { name: "Your Answer" });
    expect(within(pane).getByText(/Your answer is for every day of the series\./)).toBeTruthy();
  });
});

describe("Calendar round three: delete tells", () => {
  it("your meeting: Tell The 3 Attendees It Is Cancelled, ticked; unticked tells nobody", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const pane = await openDetails("Budget Review");
    await within(pane).findByText("Accepted");
    fireEvent.click(within(pane).getByRole("button", { name: "Delete" }));
    const dlg = await screen.findByRole("alertdialog", { name: "Delete Budget Review?" });
    const tell = within(dlg).getByRole("checkbox", {
      name: "Tell The 3 Attendees It Is Cancelled",
    });
    expect(tell).toBeChecked();
    expect(tell).toHaveAccessibleDescription(/sends them a cancellation/);
    fireEvent.click(tell);
    expect(tell).toHaveAccessibleDescription(/Nobody is told/);
    fireEvent.click(within(dlg).getByRole("button", { name: "Delete Event" }));
    await toastSays(/^Deleted “Budget Review”/);
    const del = fake.exchanges.find((e) => e.path.endsWith("/events/e5/delete"));
    expect(del?.request).toMatchObject({ series: true, tell: false });
    expect(fake.calendar.sent).toEqual([]);
  });

  it("Delete An Invitation: Tell The Organizer I Decline, ticked, sends a decline", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const pane = await openDetails("Call With Supplier");
    await within(pane).findByRole("group", { name: "Your Answer" });
    fireEvent.click(within(pane).getByRole("button", { name: "Delete" }));
    const dlg = await screen.findByRole("alertdialog", { name: "Delete An Invitation" });
    expect(within(dlg).getByText(/You were invited by/)).toBeTruthy();
    const tell = within(dlg).getByRole("checkbox", { name: "Tell The Organizer I Decline" });
    expect(tell).toBeChecked();
    fireEvent.click(tell);
    expect(tell).toHaveAccessibleDescription(
      "Unticked, the organizer still counts you as tentative.",
    );
    fireEvent.click(tell);
    fireEvent.click(within(dlg).getByRole("button", { name: "Delete Event" }));
    await toastSays(/A decline is sent to the organizer\./);
    expect(fake.calendar.sent).toMatchObject([{ kind: "decline", eventId: "e6" }]);
  });

  it("Escape closes the delete question and nothing is deleted", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const pane = await openDetails("Budget Review");
    await within(pane).findByText("Accepted");
    fireEvent.click(within(pane).getByRole("button", { name: "Delete" }));
    const dlg = await screen.findByRole("alertdialog", { name: "Delete Budget Review?" });
    fireEvent.keyDown(dlg, { key: "Escape" });
    await waitFor(() => {
      expect(screen.queryByRole("alertdialog")).toBeNull();
    });
    expect(fake.calendar.eventOf(ME, "e5")).toBeDefined();
  });
});

describe("Calendar round three: a cancelled event", () => {
  it("Remove From Calendar asks first, Keep It keeps it, Remove tells nobody", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const pane = await openDetails("Design Review");
    expect(await within(pane).findByText("Cancelled By The Organizer")).toBeTruthy();
    // No Delete for a cancelled event: Remove From Calendar instead.
    expect(within(pane).queryByRole("button", { name: "Delete" })).toBeNull();
    fireEvent.click(within(pane).getByRole("button", { name: "Remove From Calendar" }));
    let ask = within(pane).getByRole("group", { name: /^Remove Design Review From/ });
    expect(document.activeElement).toBe(within(ask).getByRole("button", { name: "Remove" }));
    expect(within(ask).getByText(/nobody is told/)).toBeTruthy();
    fireEvent.click(within(ask).getByRole("button", { name: "Keep It" }));
    expect(within(pane).queryByRole("group", { name: /^Remove Design Review/ })).toBeNull();
    expect(fake.calendar.eventOf(ME, "e10")).toBeDefined();
    fireEvent.click(within(pane).getByRole("button", { name: "Remove From Calendar" }));
    ask = within(pane).getByRole("group", { name: /^Remove Design Review From/ });
    fireEvent.click(within(ask).getByRole("button", { name: "Remove" }));
    await toastSays(/^Deleted “Design Review”.*Nobody was told\./);
    expect(fake.calendar.eventOf(ME, "e10")).toBeUndefined();
    expect(fake.calendar.sent).toEqual([]);
    const del = fake.exchanges.find((e) => e.path.endsWith("/events/e10/delete"));
    expect(del?.request).toMatchObject({ series: true, tell: false });
  });
});
