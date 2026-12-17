// Calendar round three: the invitation card in the reader, every case of the mockup and
// a look-alike sender. Opening a message only reads; the routes run on a button press.

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import {
  CalendarNavContext,
  InvitationClientContext,
  invitationClient,
} from "../calendar/calendarClient.ts";
import { InvitationCard } from "./InvitationCard.tsx";

const ZONE = Intl.DateTimeFormat().resolvedOptions().timeZone;
const ME = FAKE_MAILBOX.email;

async function setUp(messageId: string, inJunk = false, prepare?: (fake: FakeServer) => void) {
  const fake = new FakeServer({ start: "signedOut" });
  fake.calendar.withInvitations = true;
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  await fake.mail.syncCalendars?.("a1");
  prepare?.(fake);
  const client = invitationClient(fake.mail);
  const opened: string[] = [];
  const view = render(
    <InvitationClientContext value={client}>
      <CalendarNavContext
        value={{
          openEvent: (eventId) => {
            opened.push(eventId);
          },
        }}
      >
        <InvitationCard messageId={messageId} inJunk={inJunk} />
      </CalendarNavContext>
    </InvitationClientContext>,
  );
  const writes = () => fake.exchanges.filter((e) => e.path.includes("/invitation/"));
  return { fake, view, opened, writes };
}

const card = (name: string | RegExp) => screen.findByRole("region", { name });

/** Answer As… and the account's own address (Meetings D3). */
function chooseAnswerAs(inv: HTMLElement) {
  const as = within(inv).getByRole("button", { name: "Answer As…" });
  expect(as).toHaveAttribute("aria-expanded", "false");
  fireEvent.click(as);
  expect(as).toHaveAttribute("aria-expanded", "true");
  const menu = within(inv).getByRole("menu", { name: "Answer As" });
  // Only the account's address: WeMailIt knows no aliases (D4).
  const items = within(menu).getAllByRole("menuitem");
  expect(items).toHaveLength(1);
  expect(items[0]).toHaveTextContent(ME);
  fireEvent.click(items[0] as HTMLElement);
}

describe("the invitation card", () => {
  it("From Outside: details, Your Day, Add To, reply and comment; Accept adds and sends", async () => {
    const { fake, opened, writes } = await setUp("m20");
    const inv = await card("Supplier Quarterly Review");
    expect(within(inv).getByText("Invitation")).toBeTruthy();
    expect(within(inv).getByText("Video Call")).toBeTruthy();
    expect(within(inv).getByText("Jo Miller")).toBeTruthy();
    expect(
      within(inv).getByText("jo.miller@example.org", { selector: ".sub bdi" }).closest("dd"),
    ).toHaveTextContent("Jo Miller");
    // Sent to a team address: your own address is not among the people invited (D3).
    const invited = within(inv).getByText(
      (_, el) => el?.tagName === "DD" && /^4 people, not you \(/.test(el.textContent),
    );
    expect(invited).toHaveTextContent(ME);
    expect(within(inv).getByText(/Conflicts with/)).toHaveTextContent(/Lunch With Alex/);
    if (ZONE !== "America/New_York")
      expect(within(inv).getByText(/America\/New_York, the organizer's time/)).toBeTruthy();
    expect(within(inv).getByText(/Your address is not among the people invited/)).toBeTruthy();
    expect(within(inv).queryByRole("button", { name: "Accept" })).toBeNull();
    // Answering is the deliberate Answer As choice of your own address.
    chooseAnswerAs(inv);
    expect(within(inv).getByText(/Not in your calendar yet/)).toBeTruthy();
    expect(within(inv).getByRole("combobox", { name: "Add To" })).toBeTruthy();
    const reply = within(inv).getByRole("checkbox", {
      name: "Send A Reply To jo.miller@example.org",
    });
    expect(reply).toBeChecked();
    expect(inv.querySelector(".inv-as")).toHaveTextContent(`You Answer As ${ME}`);
    // Nothing was sent or added by opening it.
    expect(writes()).toEqual([]);
    expect(fake.calendar.sent).toEqual([]);
    // Unticked, there is nobody to write a comment to.
    fireEvent.click(reply);
    expect(within(inv).queryByRole("button", { name: "Add A Comment" })).toBeNull();
    fireEvent.click(reply);
    fireEvent.click(within(inv).getByRole("button", { name: "Add A Comment" }));
    fireEvent.change(within(inv).getByLabelText("Comment For The Organizer"), {
      target: { value: "See you there." },
    });
    fireEvent.click(within(inv).getByRole("button", { name: "Accept" }));
    expect(await within(inv).findByText("You Accepted")).toBeTruthy();
    expect(within(inv).getByText(/WeMailIt sent your answer to Jo Miller\./)).toBeTruthy();
    expect(writes()[0]?.request).toMatchObject({
      answer: "accepted",
      sendReply: true,
      comment: "See you there.",
      calendarId: "k1",
      answerAsSelf: true,
    });
    expect(fake.calendar.sent).toMatchObject([{ kind: "answer", comment: "See you there." }]);
    fireEvent.click(within(inv).getByRole("button", { name: "Open In Calendar" }));
    expect(opened).toHaveLength(1);
    // Change Answer brings the buttons back, the answer pressed.
    fireEvent.click(within(inv).getByRole("button", { name: "Change Answer" }));
    expect(within(inv).getByRole("button", { name: "Accept" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
  });

  it("From Outside: Decline adds nothing and only sends", async () => {
    const { fake } = await setUp("m20");
    const inv = await card("Supplier Quarterly Review");
    chooseAnswerAs(inv);
    fireEvent.click(within(inv).getByRole("button", { name: "Decline" }));
    expect(await within(inv).findByText("You Declined")).toBeTruthy();
    // Nothing is claimed to be in the calendar: a decline of a new one adds nothing.
    expect(
      within(inv).getByText(
        /^Nothing was added to your calendar\. WeMailIt sent your answer to Jo Miller\.$/,
      ),
    ).toBeTruthy();
    expect(fake.calendar.sent).toMatchObject([{ kind: "answer", answer: "declined" }]);
    expect(within(inv).queryByRole("button", { name: "Open In Calendar" })).toBeNull();
  });

  it("From A Colleague: already in your calendar; the server sends, so no comment", async () => {
    const { fake } = await setUp("m21");
    const inv = await card("Call With Supplier");
    expect(within(inv).getByText(/In your calendar \(/)).toBeTruthy();
    expect(within(inv).getByText("You Answered Tentative")).toBeTruthy();
    fireEvent.click(within(inv).getByRole("button", { name: "Change Answer" }));
    expect(within(inv).queryByRole("button", { name: "Add A Comment" })).toBeNull();
    expect(within(inv).queryByRole("combobox", { name: "Add To" })).toBeNull();
    fireEvent.click(within(inv).getByRole("checkbox", { name: /^Send A Reply To/ }));
    fireEvent.click(within(inv).getByRole("button", { name: "Accept" }));
    expect(await within(inv).findByText("You Accepted")).toBeTruthy();
    expect(
      within(inv).getByText(/^Saved in .+\. No answer was sent: Send A Reply was unticked\.$/),
    ).toBeTruthy();
    expect(fake.calendar.sent).toEqual([]);
  });

  it("Updated: old and new shown; Update My Calendar sends nothing, then asks again", async () => {
    const { fake } = await setUp("m22");
    const inv = await card("Product Demo");
    expect(within(inv).getByText("Updated Invitation")).toBeTruthy();
    expect(within(inv).getByText("Room 4").closest(".old")).not.toBeNull();
    expect(within(inv).getByText("Room 5")).toBeTruthy();
    expect(within(inv).getAllByText("Was:", { exact: false }).length).toBeGreaterThan(0);
    expect(within(inv).getByText(/still has the old version/)).toBeTruthy();
    expect(within(inv).queryByRole("button", { name: "Accept" })).toBeNull();
    expect(within(inv).getByText(/Nothing is sent\./)).toBeTruthy();
    fireEvent.click(within(inv).getByRole("button", { name: "Update My Calendar" }));
    expect(await within(inv).findByText(/Your calendar now has the new version/)).toBeTruthy();
    expect(within(inv).getByText(/please answer again/)).toBeTruthy();
    expect(within(inv).getByRole("button", { name: "Accept" })).toBeTruthy();
    expect(fake.calendar.sent).toEqual([]);
    expect(fake.calendar.eventOf(ME, "e15")?.location).toBe("Room 5");
  });

  it("Cancelled: Remove From Calendar asks first; nobody is told", async () => {
    const { fake, writes } = await setUp("m23");
    const inv = await card("Design Review");
    expect(within(inv).getByRole("heading", { name: "Design Review" })).toHaveClass("struck");
    fireEvent.click(within(inv).getByRole("button", { name: "Remove From Calendar" }));
    const ask = within(inv).getByRole("group", { name: /^Remove Design Review From/ });
    expect(within(ask).getByText(/Nobody is told/)).toBeTruthy();
    expect(document.activeElement).toBe(within(ask).getByRole("button", { name: "Remove" }));
    fireEvent.keyDown(ask, { key: "Escape" });
    expect(within(inv).queryByRole("group", { name: /^Remove Design Review/ })).toBeNull();
    await waitFor(() => {
      expect(document.activeElement).toBe(
        within(inv).getByRole("button", { name: "Remove From Calendar" }),
      );
    });
    expect(writes()).toEqual([]);
    fireEvent.click(within(inv).getByRole("button", { name: "Remove From Calendar" }));
    fireEvent.click(within(inv).getByRole("button", { name: "Remove" }));
    expect(await within(inv).findByText(/Nobody was told\./)).toBeTruthy();
    expect(fake.calendar.eventOf(ME, "e10")).toBeUndefined();
    expect(fake.calendar.sent).toEqual([]);
  });

  it("An Answer To Yours: who answered what, and the tally", async () => {
    const { opened } = await setUp("m24");
    const inv = await card("Lee Chen Accepted");
    expect(within(inv).getByText("Answer To Your Invitation")).toBeTruthy();
    expect(within(inv).getByText("1 Accepted")).toBeTruthy();
    expect(within(inv).getByText("1 Tentative")).toBeTruthy();
    expect(within(inv).getByText("0 Declined")).toBeTruthy();
    expect(within(inv).getByText("1 No Answer")).toBeTruthy();
    expect(within(inv).getByText(/Your calendar is up to date/)).toBeTruthy();
    expect(within(inv).queryByRole("button", { name: "Accept" })).toBeNull();
    fireEvent.click(within(inv).getByRole("button", { name: "Open In Calendar" }));
    expect(opened).toEqual(["e5"]);
  });

  it("In Junk: details only, no answer buttons, and the Not Junk hint", async () => {
    const { writes } = await setUp("m25", true);
    const inv = await card("Free Webinar On Growth");
    expect(within(inv).getByText("Online")).toBeTruthy();
    expect(within(inv).getByText(/Press Not Junk first/)).toBeTruthy();
    expect(within(inv).queryByRole("button")).toBeNull();
    expect(writes()).toEqual([]);
  });

  it("a look-alike sender is flagged and cannot be answered", async () => {
    const { writes } = await setUp("m26");
    const inv = await card("Contract Signing");
    const flag = within(inv).getByRole("alert");
    expect(flag).toHaveTextContent(
      "Sent by ana.silva@examp1e.test, not by the organizer (ana.silva@example.test).",
    );
    expect(within(inv).queryByRole("button")).toBeNull();
    expect(writes()).toEqual([]);
  });

  it("Not Your Address: Add To My Calendar Only leads, adds without people and sends nothing", async () => {
    const { fake, writes } = await setUp("m20");
    const inv = await card("Supplier Quarterly Review");
    expect(within(inv).getByText(/Adding it to your calendar tells nobody/)).toBeTruthy();
    const add = within(inv).getByRole("button", { name: "Add To My Calendar Only" });
    expect(add).toHaveClass("btn-primary");
    expect(within(inv).getByRole("combobox", { name: "Add To" })).toBeTruthy();
    // Escape closes the Answer As menu without choosing anything.
    fireEvent.click(within(inv).getByRole("button", { name: "Answer As…" }));
    fireEvent.keyDown(within(inv).getByRole("menu"), { key: "Escape" });
    expect(within(inv).queryByRole("menu")).toBeNull();
    expect(within(inv).queryByRole("button", { name: "Accept" })).toBeNull();
    fireEvent.click(add);
    const added = await within(inv).findByText(/as your own event\. Nothing was sent/);
    // The focus moves to the note, not lost with the removed button (review L9).
    await waitFor(() => {
      expect(document.activeElement).toBe(added.closest(".inv-note"));
    });
    expect(writes().map((w) => w.path)).toEqual(["/mail/messages/m20/invitation/add"]);
    expect(writes()[0]?.request).toEqual({ calendarId: "k1" });
    expect(fake.calendar.sent).toEqual([]);
    // Now your own copy: no answer buttons, nothing more to send.
    expect(within(inv).queryByRole("button", { name: "Accept" })).toBeNull();
    expect(within(inv).queryByRole("button", { name: "Answer As…" })).toBeNull();
  });

  it("One Day Changed: Update This Day In My Calendar sends nothing", async () => {
    const { fake } = await setUp("m22", false, (f) => {
      f.calendar.setAboutOneDay(ME, "m22", "wemailit");
    });
    const inv = await card("Product Demo");
    expect(within(inv).getByText("One Day Changed")).toBeTruthy();
    expect(within(inv).getByText(/changed one day of this series/)).toBeTruthy();
    expect(within(inv).queryByRole("button", { name: "Accept" })).toBeNull();
    fireEvent.click(within(inv).getByRole("button", { name: "Update This Day In My Calendar" }));
    expect(await within(inv).findByText(/This day now has the organizer's version/)).toBeTruthy();
    expect(fake.calendar.sent).toEqual([]);
    // Answering one day waits (D1): no answer buttons after it either.
    expect(within(inv).queryByRole("button", { name: "Accept" })).toBeNull();
  });

  it("One Day Cancelled: Remove This Day asks first, keeps the day 30 days, tells nobody", async () => {
    const { fake, writes } = await setUp("m23", false, (f) => {
      f.calendar.setAboutOneDay(ME, "m23", "wemailit");
    });
    const inv = await card("Design Review");
    expect(within(inv).getByText("One Day Cancelled")).toBeTruthy();
    fireEvent.click(within(inv).getByRole("button", { name: "Remove This Day From My Calendar…" }));
    const ask = within(inv).getByRole("group", { name: /^Remove This Day Of Design Review/ });
    expect(ask).toHaveTextContent(/the other days stay/);
    expect(ask).toHaveTextContent(/keeps that day for 30 days under Recently Deleted/);
    expect(writes()).toEqual([]);
    fireEvent.click(within(ask).getByRole("button", { name: "Remove This Day" }));
    const done = await within(inv).findByText(/This day was left out of the series/);
    // Review M1: the day is kept, and the note says so.
    expect(done).toHaveTextContent(/keeps that day for 30 days under Recently Deleted\./);
    // The note takes the focus after the action (review L9).
    await waitFor(() => {
      expect(document.activeElement).toBe(done.closest(".inv-note"));
    });
    // The event stays: only that day is left out.
    expect(fake.calendar.eventOf(ME, "e10")).toBeDefined();
    expect(fake.calendar.sent).toEqual([]);
  });

  it("One Day Changed at a new time: the answer to the series still stands (review M2)", async () => {
    const { fake } = await setUp("m22", false, (f) => {
      f.calendar.setAboutOneDay(ME, "m22", "wemailit");
    });
    const inv = await card("Product Demo");
    fireEvent.click(within(inv).getByRole("button", { name: "Update This Day In My Calendar" }));
    const done = await within(inv).findByText(/This day now has the organizer's version/);
    expect(done).not.toHaveTextContent(/answer again/);
    expect(fake.calendar.sent).toEqual([]);
  });

  it("a day and every day after it offers nothing, with the reason", async () => {
    await setUp("m23", false, (f) => {
      f.calendar.setAboutOneDay(ME, "m23", "wemailit");
      f.calendar.setRange(ME, "m23");
    });
    const inv = await card("Design Review");
    expect(within(inv).getByText(/this day and every day after it/)).toBeTruthy();
    expect(within(inv).queryByRole("button", { name: /Remove/ })).toBeNull();
  });

  it("Not Your Address: names the list address it came through", async () => {
    await setUp("m20", false, (f) => {
      f.calendar.setVia(ME, "m20", "suppliers@example.org");
    });
    const inv = await card("Supplier Quarterly Review");
    const invited = within(inv).getByText(
      (_, el) => el?.tagName === "DD" && /, not you/.test(el.textContent),
    );
    expect(invited).toHaveTextContent("suppliers@example.org");
    // Recheck N3: never inside WeMailIt's own sentence.
    const note = within(inv).getByText(/this reached you through a list or another address/);
    expect(note.textContent).not.toContain("suppliers@example.org");
  });

  it("You Answer As shows only after the choice; the first answer takes the focus", async () => {
    await setUp("m20");
    const inv = await card("Supplier Quarterly Review");
    expect(inv.querySelector(".inv-as")).toBeNull();
    chooseAnswerAs(inv);
    expect(inv.querySelector(".inv-as")).toHaveTextContent(`You Answer As ${ME}`);
    await waitFor(() => {
      expect(document.activeElement).toBe(within(inv).getByRole("button", { name: "Accept" }));
    });
  });

  it("the Answer As menu closes on a click outside it", async () => {
    await setUp("m20");
    const inv = await card("Supplier Quarterly Review");
    fireEvent.click(within(inv).getByRole("button", { name: "Answer As…" }));
    expect(within(inv).getByRole("menu")).toBeTruthy();
    fireEvent.pointerDown(document.body);
    expect(within(inv).queryByRole("menu")).toBeNull();
    expect(within(inv).queryByRole("button", { name: "Accept" })).toBeNull();
  });

  it("Add To My Calendar Only from a sender not confirmed: the warning shows", async () => {
    await setUp("m20", false, (f) => {
      f.calendar.setSenderVerified(ME, "m20", false);
    });
    const inv = await card("Supplier Quarterly Review");
    expect(within(inv).getByRole("button", { name: "Add To My Calendar Only" })).toBeTruthy();
    expect(
      within(inv).getByText(/WeMailIt cannot confirm that this mail really comes/),
    ).toBeTruthy();
  });

  it("a day of a series the calendar server schedules offers nothing", async () => {
    await setUp("m23", false, (f) => {
      f.calendar.setAboutOneDay(ME, "m23", "server");
    });
    const inv = await card("Design Review");
    expect(within(inv).getByText(/updates this event itself/)).toBeTruthy();
    expect(within(inv).queryByRole("button", { name: /Remove/ })).toBeNull();
  });

  it("a message without an invitation shows no card, and text is never a link", async () => {
    const { fake, view } = await setUp("m1");
    await waitFor(() => {
      expect(fake.exchanges.some((e) => e.path.endsWith("/messages/m1/invitation"))).toBe(true);
    });
    expect(screen.queryByRole("region")).toBeNull();
    view.unmount();
    const other = await setUp("m20");
    await card("Supplier Quarterly Review");
    expect(other.view.container.querySelector("a")).toBeNull();
  });
});
