// Calendar round two in the window: the editor, one occurrence or the series, delete with
// confirmation and Recently Deleted, "Changed Elsewhere", read-only events and the draft.

import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeAll, beforeEach, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { mondayOf } from "../api/fakeCalendar.ts";
import { calendarClient, type CalendarClient, type CalendarWriter } from "./calendarClient.ts";
import { CalendarView } from "./CalendarView.tsx";
import { wallText } from "./eventEdit.ts";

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
/** The toast (the same words are said in the live region too). */
const toastSays = (re: RegExp) =>
  waitFor(() => {
    expect(document.querySelector(".cal-toast")?.textContent ?? "").toMatch(re);
  });
const editorDialog = (name: RegExp | string) => screen.findByRole("dialog", { name });

beforeAll(() => {
  Element.prototype.scrollIntoView = () => undefined;
});

beforeEach(() => {
  localStorage.clear();
});

describe("Calendar round two: the editor", () => {
  it("edits an event and saves it onto the version it read", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const pane = await openDetails("Dentist");
    fireEvent.click(within(pane).getByRole("button", { name: "Edit" }));
    const dlg = await editorDialog("Edit Event");
    expect(within(dlg).getByLabelText("Title")).toHaveValue("Dentist");
    // The calendar of an existing event is shown, not changed.
    expect(within(dlg).queryByRole("combobox", { name: "Calendar" })).toBeNull();
    fireEvent.change(within(dlg).getByLabelText("Location"), {
      target: { value: "14 Example\u0007 Street" },
    });
    expect(within(dlg).getByLabelText("Location")).toHaveValue("14 Example Street");
    fireEvent.click(within(dlg).getByRole("button", { name: "Save" }));
    await toastSays(/^Saved “Dentist” on the mail server/);
    expect(screen.queryByRole("dialog", { name: "Edit Event" })).toBeNull();
    expect(fake.calendar.eventOf(ME, "e7")?.location).toBe("14 Example Street");
    const put = fake.exchanges.find((e) => e.method === "PUT" && e.path.endsWith("/events/e7"));
    expect(put?.byItself).toBe(false);
    expect(put?.request).toMatchObject({ revision: expect.any(String) as string });
  });

  it("checks before saving with the server's words", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const pane = await openDetails("Dentist");
    fireEvent.click(within(pane).getByRole("button", { name: "Edit" }));
    const dlg = await editorDialog("Edit Event");
    fireEvent.change(within(dlg).getByLabelText("Title"), { target: { value: " " } });
    fireEvent.click(within(dlg).getByRole("button", { name: "Save" }));
    expect(await within(dlg).findByText("Enter a title.")).toBeTruthy();
    expect(within(dlg).getByLabelText("Title")).toHaveAttribute("aria-invalid", "true");
    expect(fake.exchanges.some((e) => e.method === "PUT")).toBe(false);
  });

  it("Changed Elsewhere: the server's version beside the person's, nothing saved", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const pane = await openDetails("Dentist");
    fireEvent.click(within(pane).getByRole("button", { name: "Edit" }));
    const dlg = await editorDialog("Edit Event");
    fireEvent.change(within(dlg).getByLabelText("Location"), { target: { value: "Room 9" } });
    fake.calendar.changedElsewhere.add("e7");
    fireEvent.click(within(dlg).getByRole("button", { name: "Save" }));
    const conflict = await screen.findByRole("alertdialog", { name: /Was Changed Elsewhere$/ });
    const table = within(conflict).getByRole("table");
    expect(within(table).getByText("Dentist (Changed Elsewhere)")).toBeTruthy();
    expect(within(table).getByText("Room 9")).toBeTruthy();
    expect(fake.calendar.eventOf(ME, "e7")?.location).toBe("12 Example Street");
    // Save Mine Over It saves onto the version there now.
    fireEvent.click(within(conflict).getByRole("button", { name: "Save Mine Over It" }));
    await toastSays(/^Saved “Dentist” on the mail server/);
    expect(fake.calendar.eventOf(ME, "e7")?.location).toBe("Room 9");
  });

  it("a new event: New Event, the first writable calendar, the default reminder", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    await screen.findByRole("button", { name: /^Dentist,/ });
    fireEvent.click(screen.getByRole("button", { name: "New Event" }));
    const dlg = await editorDialog("New Event");
    const calendar = within(dlg).getByRole("combobox", { name: "Calendar" });
    // Read-only calendars are not offered.
    expect(within(calendar).queryByRole("option", { name: /Sam Lee/ })).toBeNull();
    expect(within(dlg).getByRole("combobox", { name: "Reminder" })).toHaveDisplayValue(
      "15 Minutes Before",
    );
    fireEvent.change(within(dlg).getByLabelText("Title"), { target: { value: "Team Lunch" } });
    fireEvent.click(within(dlg).getByRole("button", { name: "Save" }));
    await toastSays(/^Saved “Team Lunch” on the mail server/);
    const post = fake.exchanges.find(
      (e) => e.method === "POST" && /\/calendars\/k\d\/events$/.test(e.path),
    );
    expect(post?.request).toMatchObject({ fields: { summary: "Team Lunch", reminder: 15 } });
  });

  it("asks before throwing a changed draft away; Keep Editing keeps it", async () => {
    const { client, now } = await signedIn();
    const { drafts } = show(client, now);
    await screen.findByRole("button", { name: /^Dentist,/ });
    fireEvent.click(screen.getByRole("button", { name: "New Event" }));
    const dlg = await editorDialog("New Event");
    fireEvent.change(within(dlg).getByLabelText("Title"), { target: { value: "Half Done" } });
    await waitFor(() => {
      expect(drafts.at(-1)).toEqual({ name: "Half Done" });
    });
    fireEvent.click(within(dlg).getByRole("button", { name: "Cancel" }));
    const ask = await screen.findByRole("alertdialog", { name: /Discard Your Changes/ });
    fireEvent.click(within(ask).getByRole("button", { name: "Keep Editing" }));
    expect(within(dlg).getByLabelText("Title")).toHaveValue("Half Done");
    fireEvent.click(within(dlg).getByRole("button", { name: "Cancel" }));
    fireEvent.click(
      within(await screen.findByRole("alertdialog", { name: /Discard Your Changes/ })).getByRole(
        "button",
        { name: /^Discard/ },
      ),
    );
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "New Event" })).toBeNull();
    });
    expect(drafts.at(-1)).toBeNull();
  });

  it("an invitation cannot be edited (only answered or deleted); your meeting can", async () => {
    const { client, now } = await signedIn();
    show(client, now);
    let pane = await openDetails("Call With Supplier");
    await within(pane).findByText("Your Answer");
    const edit = within(pane).getByRole("button", { name: "Edit" });
    expect(edit).toBeDisabled();
    expect(edit).toHaveAccessibleDescription(
      "Only the organizer can change this event. You can change your answer.",
    );
    expect(within(pane).getByRole("button", { name: "Delete" })).toBeEnabled();
    pane = await openDetails("Budget Review");
    await within(pane).findByText("Accepted");
    expect(within(pane).getByRole("button", { name: "Edit" })).toBeEnabled();
    expect(within(pane).queryByText("Your Answer")).toBeNull();
  });

  it("offline: nothing can be changed", async () => {
    const { client, now } = await signedIn();
    show(client, now, { online: false });
    const pane = await openDetails("Dentist");
    expect(within(pane).getByRole("button", { name: "Edit" })).toBeDisabled();
    expect(within(pane).getByText("Changes need a connection.")).toBeTruthy();
  });
});

describe("Calendar round two: repeating events and delete", () => {
  it("asks This Event Only or All Events; This Event Only locks the repeat", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const pane = await openDetails("Swimming");
    fireEvent.click(within(pane).getByRole("button", { name: "Edit" }));
    const ask = await screen.findByRole("alertdialog", { name: "Change A Repeating Event" });
    expect(within(ask).getByRole("radio", { name: /This Event Only/ })).toBeChecked();
    fireEvent.click(within(ask).getByRole("button", { name: "Continue" }));
    const dlg = await editorDialog("Edit This Event Only");
    expect(within(dlg).getByRole("combobox", { name: "Repeat" })).toBeDisabled();
    fireEvent.change(within(dlg).getByLabelText("Location"), { target: { value: "Lake" } });
    fireEvent.click(within(dlg).getByRole("button", { name: "Save" }));
    await toastSays(/^Saved “Swimming”/);
    // A changed day of its own; the series is as it was.
    expect(fake.calendar.eventOf(ME, "e11")?.location).toBe("Example Pool");
    const put = fake.exchanges.find((e) => e.method === "PUT" && e.path.endsWith("/events/e11"));
    expect(put?.request).toMatchObject({ occurrence: expect.any(Number) as number });
  });

  it("This One And All After It: the editor from this day; Save splits the series", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const pane = await openDetails("Swimming");
    fireEvent.click(within(pane).getByRole("button", { name: "Edit" }));
    const ask = await screen.findByRole("alertdialog", { name: "Change A Repeating Event" });
    const order = within(ask)
      .getAllByRole("radio")
      .map(
        (r) =>
          /^(This Event Only|This One And All After It|All Events)/.exec(
            r.closest("label")?.textContent ?? "",
          )?.[1],
      );
    expect(order).toEqual(["This Event Only", "This One And All After It", "All Events"]);
    fireEvent.click(within(ask).getByRole("radio", { name: /^This One And All After It/ }));
    fireEvent.click(within(ask).getByRole("button", { name: "Continue" }));
    const dlg = await editorDialog("Edit This One And All After It");
    // It starts on this day, not on the series' first.
    const start = within(dlg).getByLabelText<HTMLInputElement>("Starts").value;
    expect(start).not.toBe((await fake.mail.eventEditor?.("e11"))?.fields?.startDate);
    fireEvent.change(within(dlg).getByLabelText("Location"), { target: { value: "Lake" } });
    fireEvent.click(within(dlg).getByRole("button", { name: "Save" }));
    await toastSays(/^Saved “Swimming”/);
    const split = fake.exchanges.find((e) => e.method === "POST" && e.path.endsWith("/split"));
    expect(split?.request).toMatchObject({
      occurrence: expect.any(Number) as number,
      base: { location: "Example Pool" },
      fields: { location: "Lake", startDate: start },
    });
    // The series before this day is as it was, and ends before it.
    expect(fake.calendar.eventOf(ME, "e11")?.location).toBe("Example Pool");
    expect(fake.calendar.eventOf(ME, "e11")?.rule?.untilDate).toBeTruthy();
  });

  it("deletes after a clear yes, keeps a copy, and puts it back from Recently Deleted", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const pane = await openDetails("Dentist");
    fireEvent.click(within(pane).getByRole("button", { name: "Delete" }));
    const ask = await screen.findByRole("alertdialog", { name: "Delete Dentist?" });
    // Cancel is the safe default.
    await waitFor(() => {
      expect(document.activeElement).toBe(within(ask).getByRole("button", { name: "Cancel" }));
    });
    expect(fake.exchanges.some((e) => e.path.endsWith("/delete"))).toBe(false);
    fireEvent.click(within(ask).getByRole("button", { name: "Delete Event" }));
    await toastSays(/^Deleted “Dentist”\. WeMailIt keeps a copy/);
    expect(fake.calendar.eventOf(ME, "e7")).toBeUndefined();
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: /^Dentist,/ })).toBeNull();
    });
    fireEvent.click(screen.getByRole("button", { name: "Recently Deleted" }));
    const bin = await screen.findByRole("dialog", { name: "Recently Deleted Events" });
    fireEvent.click(await within(bin).findByRole("checkbox", { name: /Dentist/ }));
    fireEvent.click(within(bin).getByRole("button", { name: "Put Back" }));
    await toastSays(/^Put back 1 event\./);
    expect(fake.calendar.eventOf(ME, "e7")).toBeDefined();
  });

  it("Put Back of a meeting asks first: yours invites its people again (Meetings D6)", async () => {
    const { fake, client, now } = await signedIn();
    for (const id of ["e5", "e6"]) {
      const e = await fake.mail.event?.(id);
      await fake.mail.deleteEvent?.(id, { series: true, revision: e?.revision ?? "", tell: false });
    }
    show(client, now);
    await screen.findByRole("button", { name: /^Dentist,/ });
    fireEvent.click(screen.getByRole("button", { name: "Recently Deleted Events" }));
    let bin = await screen.findByRole("dialog", { name: "Recently Deleted Events" });
    const restores = () => fake.exchanges.filter((e) => e.path.endsWith("/deleted/restore"));
    // Your meeting: the question names the people invited again.
    fireEvent.click(await within(bin).findByRole("checkbox", { name: /Budget Review/ }));
    fireEvent.click(within(bin).getByRole("button", { name: "Put Back" }));
    let ask = await screen.findByRole("dialog", { name: "Put Back “Budget Review”?" });
    expect(ask).toHaveTextContent(/sends the invitation again to the \d+ (person|people) it had/);
    expect(ask).toHaveTextContent(/Their earlier answers are not kept/);
    fireEvent.click(within(ask).getByRole("button", { name: "Keep In Recently Deleted" }));
    bin = await screen.findByRole("dialog", { name: "Recently Deleted Events" });
    expect(restores()).toEqual([]);
    // Several at once ask once; Put Back And Invite Again says so in the request.
    fireEvent.click(within(bin).getByRole("checkbox", { name: /Call With Supplier/ }));
    fireEvent.click(within(bin).getByRole("button", { name: "Put Back 2 Events" }));
    ask = await screen.findByRole("dialog", { name: "Put Back 2 Events?" });
    expect(ask).toHaveTextContent(/1 of them is a meeting you organize: Budget Review/);
    // Your calendar server answers for that invitation: no "nothing is sent" promise.
    expect(ask).toHaveTextContent(/1 is a meeting you were invited to/);
    expect(ask).not.toHaveTextContent(/nothing is sent/);
    fireEvent.click(within(ask).getByRole("button", { name: "Put Back And Invite Again" }));
    await toastSays(/^Put back 2 events\./);
    expect(restores()[0]?.request).toMatchObject({ inviteAgain: true });
    expect(fake.calendar.eventOf(ME, "e5")).toBeDefined();
  });

  it("Put Back of a meeting you were invited to keeps your answer", async () => {
    const { fake, client, now } = await signedIn();
    const e = await fake.mail.event?.("e6");
    await fake.mail.deleteEvent?.("e6", { series: true, revision: e?.revision ?? "", tell: false });
    show(client, now);
    await screen.findByRole("button", { name: /^Dentist,/ });
    fireEvent.click(screen.getByRole("button", { name: "Recently Deleted Events" }));
    const bin = await screen.findByRole("dialog", { name: "Recently Deleted Events" });
    fireEvent.click(await within(bin).findByRole("checkbox", { name: /Call With Supplier/ }));
    fireEvent.click(within(bin).getByRole("button", { name: "Put Back" }));
    const ask = await screen.findByRole("dialog", { name: "Put Back “Call With Supplier”?" });
    expect(ask).toHaveTextContent(/comes back with your earlier answer \(Tentative\)/);
    fireEvent.click(within(ask).getByRole("button", { name: "Put Back" }));
    await toastSays(/^Put back 1 event\./);
    const restore = fake.exchanges.find((x) => x.path.endsWith("/deleted/restore"));
    expect(restore?.request).toEqual({ ids: [expect.any(String) as string] });
  });

  it("no copy kept means nothing deleted", async () => {
    const { fake, client, now } = await signedIn();
    fake.calendar.noDeletedCopy = true;
    show(client, now);
    const pane = await openDetails("Dentist");
    fireEvent.click(within(pane).getByRole("button", { name: "Delete" }));
    fireEvent.click(
      within(await screen.findByRole("alertdialog", { name: "Delete Dentist?" })).getByRole(
        "button",
        { name: "Delete Event" },
      ),
    );
    expect(await screen.findByRole("heading", { name: "Nothing Was Deleted" })).toBeTruthy();
    expect(fake.calendar.eventOf(ME, "e7")).toBeDefined();
  });

  it("deleting one day of a series leaves the rest", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    const pane = await openDetails("Swimming");
    fireEvent.click(within(pane).getByRole("button", { name: "Delete" }));
    const ask = await screen.findByRole("alertdialog", { name: "Delete A Repeating Event" });
    fireEvent.click(within(ask).getByRole("button", { name: "Delete" }));
    await toastSays(/^Deleted “Swimming” on .* from its series\./);
    expect(fake.calendar.eventOf(ME, "e11")).toBeDefined();
    const del = fake.exchanges.find((e) => e.path.endsWith("/events/e11/delete"));
    expect(del?.request).toMatchObject({ series: false, occurrence: expect.any(Number) as number });
  });
});

describe("Calendar round two: phone", () => {
  it("the editor is a full-screen sheet with Close and Save", async () => {
    const { client, now } = await signedIn();
    show(client, now, { phone: true });
    fireEvent.click(await screen.findByRole("button", { name: "New Event" }));
    const sheet = await screen.findByRole("dialog", { name: "New Event" });
    expect(sheet).toHaveClass("ev-page");
    expect(within(sheet).getByRole("button", { name: "Close" })).toBeTruthy();
    expect(within(sheet).getByRole("button", { name: "Save" })).toBeTruthy();
    fireEvent.click(within(sheet).getByRole("button", { name: "Close" }));
    await act(() => Promise.resolve());
    expect(screen.queryByRole("dialog", { name: "New Event" })).toBeNull();
  });
});

/** `client` with some of its writer's answers changed. */
function withWriter(client: CalendarClient, over: Partial<CalendarWriter>): CalendarClient {
  const write = client.write;
  if (!write) throw new Error("the fake writes calendars");
  return { ...client, write: { ...write, ...over } };
}

describe("Calendar round two: review fixes", () => {
  it("Changed Elsewhere on This Event Only never turns the editor into the series", async () => {
    const { fake, client, now } = await signedIn();
    const write = client.write;
    if (!write) throw new Error("writer");
    const tries: unknown[] = [];
    // The server answers with the series' editor (the day was changed on its own there).
    const wrapped = withWriter(client, {
      updateEvent: async (id, request) => {
        tries.push({ id, request });
        return {
          outcome: "changed",
          eventId: null,
          kept: false,
          current: await write.eventEditor("e11"),
        };
      },
    });
    show(wrapped, now);
    const pane = await openDetails("Swimming");
    fireEvent.click(within(pane).getByRole("button", { name: "Edit" }));
    fireEvent.click(
      within(
        await screen.findByRole("alertdialog", { name: "Change A Repeating Event" }),
      ).getByRole("button", { name: "Continue" }),
    );
    const dlg = await editorDialog("Edit This Event Only");
    fireEvent.change(within(dlg).getByLabelText("Location"), { target: { value: "Lake" } });
    fireEvent.click(within(dlg).getByRole("button", { name: "Save" }));
    const conflict = await screen.findByRole("alertdialog", { name: /Was Changed Elsewhere$/ });
    expect(within(conflict).getByText(/also changed on its own elsewhere/)).toBeTruthy();
    expect(within(conflict).queryByRole("button", { name: "Save Mine Over It" })).toBeNull();
    expect(within(conflict).queryByRole("button", { name: "Use The Server's Version" })).toBeNull();
    fireEvent.click(within(conflict).getByRole("button", { name: "Close The Editor" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: /^Edit/ })).toBeNull();
    });
    expect(tries).toHaveLength(1);
    expect(fake.calendar.eventOf(ME, "e11")?.location).toBe("Example Pool");
  });

  it("Use The Server's Version keeps This Event Only when the server has that day's own event", async () => {
    const { client, now } = await signedIn();
    const write = client.write;
    if (!write) throw new Error("writer");
    const wrapped = withWriter(client, {
      updateEvent: async (id, request) => {
        const day = await write.eventEditor(id, request.occurrence ?? undefined);
        if (!day.fields) throw new Error("fields");
        return {
          outcome: "changed",
          eventId: null,
          kept: false,
          current: {
            ...day,
            eventId: "e99",
            occurrence: null,
            seriesEventId: "e11",
            fields: { ...day.fields, location: "Changed There" },
          },
        };
      },
    });
    show(wrapped, now);
    const pane = await openDetails("Swimming");
    fireEvent.click(within(pane).getByRole("button", { name: "Edit" }));
    fireEvent.click(
      within(
        await screen.findByRole("alertdialog", { name: "Change A Repeating Event" }),
      ).getByRole("button", { name: "Continue" }),
    );
    const dlg = await editorDialog("Edit This Event Only");
    fireEvent.change(within(dlg).getByLabelText("Location"), { target: { value: "Lake" } });
    fireEvent.click(within(dlg).getByRole("button", { name: "Save" }));
    const conflict = await screen.findByRole("alertdialog", { name: /Was Changed Elsewhere$/ });
    fireEvent.click(within(conflict).getByRole("button", { name: "Use The Server's Version" }));
    const again = await editorDialog("Edit This Event Only");
    expect(within(again).getByLabelText("Location")).toHaveValue("Changed There");
    expect(within(again).getByRole("combobox", { name: "Repeat" })).toBeDisabled();
  });

  it("the repeat follows a new start date; the saved rule uses the day shown", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    await screen.findByRole("button", { name: /^Dentist,/ });
    fireEvent.click(screen.getByRole("button", { name: "New Event" }));
    const dlg = await editorDialog("New Event");
    fireEvent.change(within(dlg).getByLabelText("Title"), { target: { value: "Rent" } });
    const repeat = within(dlg).getByRole("combobox", { name: "Repeat" });
    fireEvent.change(repeat, { target: { value: "month" } });
    // The first day of the next month (never the day it starts on now).
    const first = new Date(now.getFullYear(), now.getMonth() + 1, 1);
    const key = `${String(first.getFullYear())}-${String(first.getMonth() + 1).padStart(2, "0")}-01`;
    fireEvent.change(within(dlg).getByLabelText("Starts"), { target: { value: key } });
    expect(repeat).toHaveDisplayValue("Every Month On The 1st");
    fireEvent.click(within(dlg).getByRole("button", { name: "Save" }));
    await toastSays(/^Saved “Rent” on the mail server/);
    const post = fake.exchanges.find(
      (e) => e.method === "POST" && /\/calendars\/k\d\/events$/.test(e.path),
    );
    expect(post?.request).toMatchObject({
      fields: { startDate: key, repeat: { frequency: "monthly", byMonthDay: [1] } },
    });
  });

  it("a changed day without its series is deleted as an event of its own", async () => {
    const { fake, client, now } = await signedIn();
    const write = client.write;
    if (!write) throw new Error("writer");
    // Dentist as an invitation to one day of someone's series: a changed day, alone.
    const lone: CalendarClient = {
      ...withWriter(client, {
        eventEditor: async (id, occurrence) => {
          const e = await write.eventEditor(id, occurrence);
          return id === "e7"
            ? { ...e, scope: "occurrence", occurrence: null, seriesEventId: null }
            : e;
        },
      }),
      events: async (...args) => {
        const r = await client.events(...args);
        return {
          ...r,
          occurrences: r.occurrences.map((o) => (o.eventId === "e7" ? { ...o, changed: true } : o)),
        };
      },
    };
    show(lone, now);
    const pane = await openDetails("Dentist");
    fireEvent.click(within(pane).getByRole("button", { name: "Edit" }));
    const dlg = await editorDialog("Edit Event");
    expect(screen.queryByRole("alertdialog", { name: "Change A Repeating Event" })).toBeNull();
    expect(within(dlg).queryByText(/Only this day of the series changes/)).toBeNull();
    fireEvent.click(within(dlg).getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Edit Event" })).toBeNull();
    });
    fireEvent.click(within(pane).getByRole("button", { name: "Delete" }));
    const ask = await screen.findByRole("alertdialog", { name: "Delete Dentist?" });
    expect(screen.queryByRole("alertdialog", { name: "Delete A Repeating Event" })).toBeNull();
    fireEvent.click(within(ask).getByRole("button", { name: "Delete Event" }));
    await toastSays(/^Deleted “Dentist”\. WeMailIt keeps a copy/);
    const del = fake.exchanges.find((e) => e.path.endsWith("/events/e7/delete"));
    expect(del?.request).toMatchObject({ series: true, occurrence: null });
  });

  it("deleting one day says which calendar, and that the day's own changes go too", async () => {
    const { client, now } = await signedIn();
    show(client, now);
    const pane = await openDetails("Swimming");
    fireEvent.click(within(pane).getByRole("button", { name: "Delete" }));
    const ask = await screen.findByRole("alertdialog", { name: "Delete A Repeating Event" });
    expect(ask.textContent).toMatch(/Swimming in .+ repeats\. It is deleted on the mail server/);
  });

  it("shows the days and times in Settings → Calendar → Time Zone, and shades the work hours", async () => {
    const { client, now } = await signedIn();
    const write = client.write;
    if (!write) throw new Error("writer");
    const other = ["Pacific/Auckland", "America/Los_Angeles", "Asia/Tokyo"].find((z) => z !== ZONE);
    if (!other) throw new Error("a zone");
    const settings = await write.calendarSettings();
    await write.setCalendarSettings({
      ...settings,
      timeZone: other,
      openIn: "agenda",
      workStart: "09:30",
      workEnd: "17:00",
      workDays: ["MO", "TU", "WE", "TH", "FR", "SA"],
    });
    const from = mondayOf(Math.floor(now.getTime() / 1000));
    const range = await client.events({ from, to: from + 14 * 86_400, timeZone: other });
    const dentist = range.occurrences.find((o) => o.eventId === "e7");
    if (!dentist) throw new Error("Dentist");
    const expected = wallText(dentist.start, other).time;
    show(client, now);
    expect(
      await screen.findByRole("button", { name: new RegExp(`^Dentist, .*${expected}`) }),
    ).toBeTruthy();
    // The week's grid: the work hours set, Saturday a work day.
    fireEvent.click(screen.getByRole("button", { name: "Week" }));
    await waitFor(() => {
      expect(document.querySelector(".tg")).not.toBeNull();
    });
    const grid = document.querySelector<HTMLElement>(".tg");
    expect(grid?.style.getPropertyValue("--work-start")).toBe("9.5");
    expect(grid?.style.getPropertyValue("--work-end")).toBe("17");
    expect(document.querySelectorAll(".tg-day.weekend")).toHaveLength(1);
  });
});

describe("Calendar round two: phone sheet", () => {
  it("keeps Tab inside the sheet and the calendar behind it inert", async () => {
    const { client, now } = await signedIn();
    show(client, now, { phone: true });
    fireEvent.click(await screen.findByRole("button", { name: "New Event" }));
    const sheet = await screen.findByRole("dialog", { name: "New Event" });
    expect(document.querySelector(".calendar .cal-main")).toHaveAttribute("inert");
    const close = within(sheet).getByRole("button", { name: "Close" });
    const focusable = sheet.querySelectorAll<HTMLElement>(
      "button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled)",
    );
    const last = focusable[focusable.length - 1];
    last?.focus();
    fireEvent.keyDown(last ?? sheet, { key: "Tab" });
    expect(document.activeElement).toBe(close);
    fireEvent.keyDown(close, { key: "Tab", shiftKey: true });
    expect(document.activeElement).toBe(last);
    fireEvent.click(close);
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "New Event" })).toBeNull();
    });
    expect(document.querySelector(".calendar .cal-main")).not.toHaveAttribute("inert");
  });
});

describe("the fake answers as the engine does", () => {
  it("a stale revision is Changed before the fields are checked; a different base is Changed", async () => {
    const { client } = await signedIn();
    const write = client.write;
    if (!write) throw new Error("writer");
    const editor = await write.eventEditor("e7");
    const fields = editor.fields;
    if (!fields || !editor.revision) throw new Error("fields");
    const stale = await write.updateEvent("e7", {
      revision: '"999"',
      base: fields,
      fields: { ...fields, summary: " " },
    });
    expect(stale.outcome).toBe("changed");
    const otherBase = await write.updateEvent("e7", {
      revision: editor.revision,
      base: { ...fields, location: "Somewhere Else" },
      fields: { ...fields, location: "Room 9" },
    });
    expect(otherBase).toMatchObject({ outcome: "changed", current: { fields } });
    // A title left as it was is not checked again (only what changed is).
    const fine = await write.updateEvent("e7", {
      revision: editor.revision,
      base: fields,
      fields: { ...fields, reminder: 30 },
    });
    expect(fine.outcome).toBe("saved");
  });
});
