// Calendar round three, after review: the invitation card says exactly what happened and
// who sent what. A stub client hands out cards with the newer fields (`senderVerified`,
// `outdated`, the answer's `reply` and `added`), which the fake does not have yet.

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import {
  ApiError,
  type InvitationActionWire,
  type InvitationAnswerRequestWire,
  type InvitationChangeRequestWire,
} from "../api/types.ts";
import {
  CalendarNavContext,
  InvitationClientContext,
  type InvitationClient,
} from "../calendar/calendarClient.ts";
import { InvitationCard, type InvitationView } from "./InvitationCard.tsx";
import { shownConflicts, tileDay } from "./invitationDays.ts";

const at = (y: number, mo: number, d: number, h = 0, mi = 0) =>
  Math.floor(new Date(y, mo - 1, d, h, mi).getTime() / 1000);

function invitation(over: Partial<InvitationView> = {}): InvitationView {
  return {
    messageId: "m1",
    accountId: "a1",
    method: "request",
    kind: "new",
    junk: false,
    summary: "Planning",
    location: "Room 1",
    start: at(2026, 12, 3, 10),
    end: at(2026, 12, 3, 11),
    allDay: false,
    startDate: null,
    endDate: null,
    timeZone: null,
    repeats: false,
    occurrence: false,
    organizer: { name: "Jo Miller", address: "jo@example.org" },
    senderAddress: "jo@example.org",
    senderMatches: true,
    attendeeCount: 2,
    youAnswerAs: null,
    addressedToYou: true,
    yourAnswer: "needs_action",
    event: null,
    changes: null,
    conflicts: [],
    reply: null,
    calendars: [{ id: "k1", name: "Personal" }],
    replyBy: "wemailit",
    actions: { answer: true, update: false, remove: false },
    reason: null,
    ...over,
  };
}

const copy = {
  eventId: "e1",
  calendarId: "k1",
  calendarName: "Personal",
  revision: "r1",
  cancelled: false,
  readOnly: false,
};

type Call = { route: string; request: unknown };

function stub(
  inv: InvitationView | (() => Promise<InvitationView | null>),
  result: Partial<InvitationActionWire> & Record<string, unknown> = {},
) {
  const calls: Call[] = [];
  const done = (route: string, request: unknown): Promise<InvitationActionWire> => {
    calls.push({ route, request });
    const answer: InvitationActionWire = { outcome: "saved", sent: false, ...result };
    return Promise.resolve(answer);
  };
  const client: InvitationClient = {
    messageInvitation: (id) => {
      calls.push({ route: "get", request: id });
      return typeof inv === "function" ? inv() : Promise.resolve(inv);
    },
    answerInvitation: (_id, r: InvitationAnswerRequestWire) => done("answer", r),
    updateInvitation: (_id, r: InvitationChangeRequestWire) => done("update", r),
    removeInvitation: (_id, r: InvitationChangeRequestWire) => done("remove", r),
  };
  return { client, calls };
}

function mount(
  client: InvitationClient,
  props: Partial<Parameters<typeof InvitationCard>[0]> = {},
) {
  return render(
    <InvitationClientContext value={client}>
      <CalendarNavContext value={{ openEvent: () => undefined }}>
        <InvitationCard messageId="m1" inJunk={false} {...props} />
      </CalendarNavContext>
    </InvitationClientContext>,
  );
}

const card = (name: string | RegExp) => screen.findByRole("region", { name });

describe("the invitation card: only for messages with one", () => {
  it("a message the server says has none is never asked about", async () => {
    const { client, calls } = stub(invitation());
    const view = mount(client, { hasInvitation: false });
    await new Promise((r) => setTimeout(r, 10));
    expect(calls).toEqual([]);
    expect(view.container.innerHTML).toBe("");
  });

  it("an older server (not known): a failure, 429 included, shows nothing", async () => {
    const { client, calls } = stub(() => Promise.reject(new ApiError("Too many requests", 429)));
    const view = mount(client);
    await waitFor(() => {
      expect(calls).toHaveLength(1);
    });
    await new Promise((r) => setTimeout(r, 10));
    expect(view.container.querySelector(".callout")).toBeNull();
  });

  it("a message known to carry one says when it cannot be shown", async () => {
    const { client } = stub(() => Promise.reject(new ApiError("Too many requests", 429)));
    mount(client, { hasInvitation: true });
    expect(await screen.findByText("The Invitation In This Message Cannot Be Shown.")).toBeTruthy();
  });
});

describe("the invitation card: who sent it", () => {
  it("a forged answer names the person answering, not the organizer", async () => {
    const { client } = stub(
      invitation({
        kind: "reply",
        method: "reply",
        senderAddress: "mallory@example.net",
        senderMatches: false,
        organizer: { name: null, address: "me@example.test" },
        event: copy,
        actions: { answer: false, update: false, remove: false },
        reply: {
          name: "Lee Chen",
          address: "lee@example.test",
          answer: "accepted",
          recorded: false,
          tally: { accepted: 1, tentative: 0, declined: 0, waiting: 1 },
        },
      }),
    );
    mount(client, { hasInvitation: true });
    const inv = await card("Lee Chen Accepted");
    const flag = within(inv).getByRole("alert");
    expect(flag).toHaveTextContent(
      "Sent by mallory@example.net, not by lee@example.test, who the answer is from. It may not be their answer.",
    );
    expect(flag).not.toHaveTextContent(/organizer/);
    expect(within(inv).getByText("lee@example.test")).toBeTruthy();
  });

  it("an unverified sender: Update My Calendar asks first, then says so to the server", async () => {
    const { client, calls } = stub(
      invitation({
        kind: "update",
        senderVerified: false,
        event: copy,
        yourAnswer: "accepted",
        actions: { answer: false, update: true, remove: false },
        changes: {
          summary: "Planning",
          location: "Room 0",
          start: at(2026, 12, 3, 10),
          end: at(2026, 12, 3, 11),
          allDay: false,
          timeChanged: false,
        },
      }),
      { outcome: "saved" },
    );
    mount(client, { hasInvitation: true });
    const inv = await card("Planning");
    expect(
      within(inv).getByText(/WeMailIt cannot confirm that this mail really comes from/),
    ).toBeTruthy();
    fireEvent.click(within(inv).getByRole("button", { name: "Update My Calendar" }));
    const ask = within(inv).getByRole("group", { name: /^Change Planning In Personal\?/ });
    expect(document.activeElement).toBe(within(ask).getByRole("button", { name: "Update Anyway" }));
    expect(calls.filter((c) => c.route === "update")).toEqual([]);
    fireEvent.keyDown(ask, { key: "Escape" });
    await waitFor(() => {
      expect(document.activeElement).toBe(
        within(inv).getByRole("button", { name: "Update My Calendar" }),
      );
    });
    fireEvent.click(within(inv).getByRole("button", { name: "Update My Calendar" }));
    fireEvent.click(within(inv).getByRole("button", { name: "Update Anyway" }));
    await waitFor(() => {
      expect(calls.find((c) => c.route === "update")?.request).toEqual({
        revision: "r1",
        confirmUnverified: true,
      });
    });
  });

  it("an unverified cancellation: Remove says so and carries the confirmation", async () => {
    const { client, calls } = stub(
      invitation({
        kind: "cancel",
        method: "cancel",
        senderVerified: false,
        event: copy,
        actions: { answer: false, update: false, remove: true },
      }),
      { outcome: "deleted" },
    );
    mount(client, { hasInvitation: true });
    const inv = await card("Planning");
    fireEvent.click(within(inv).getByRole("button", { name: "Remove From Calendar" }));
    const ask = within(inv).getByRole("group", { name: /^Remove Planning From Personal\?/ });
    expect(ask).toHaveTextContent(/cannot confirm that jo@example\.org sent this cancellation/);
    fireEvent.click(within(ask).getByRole("button", { name: "Remove Anyway" }));
    expect(await within(inv).findByText(/Nobody was told\./)).toBeTruthy();
    expect(calls.find((c) => c.route === "remove")?.request).toEqual({
      revision: "r1",
      confirmUnverified: true,
    });
  });

  it("a verified update is one press, with no confirmation field", async () => {
    const { client, calls } = stub(
      invitation({
        kind: "update",
        senderVerified: true,
        event: copy,
        actions: { answer: false, update: true, remove: false },
      }),
    );
    mount(client, { hasInvitation: true });
    const inv = await card("Planning");
    fireEvent.click(within(inv).getByRole("button", { name: "Update My Calendar" }));
    await waitFor(() => {
      expect(calls.find((c) => c.route === "update")?.request).toEqual({ revision: "r1" });
    });
  });
});

describe("the invitation card: outdated and in Junk", () => {
  it("an invitation older than your copy says so and offers no answer", async () => {
    const { client } = stub(
      invitation({ kind: "current", outdated: true, event: copy, yourAnswer: "needs_action" }),
    );
    mount(client, { hasInvitation: true });
    const inv = await card("Planning");
    expect(within(inv).getByText("Outdated Invitation")).toBeTruthy();
    expect(within(inv).getByText(/This invitation was changed later/)).toBeTruthy();
    expect(within(inv).queryByRole("button", { name: "Accept" })).toBeNull();
    expect(within(inv).getByRole("button", { name: "Open In Calendar" })).toBeTruthy();
  });

  it("In Junk: the card has Not Junk", async () => {
    let moved = 0;
    const { client } = stub(
      invitation({ junk: true, actions: { answer: false, update: false, remove: false } }),
    );
    mount(client, {
      hasInvitation: true,
      inJunk: true,
      onNotJunk: () => {
        moved += 1;
      },
    });
    const inv = await card("Planning");
    expect(within(inv).queryByRole("button", { name: "Accept" })).toBeNull();
    fireEvent.click(within(inv).getByRole("button", { name: "Not Junk" }));
    expect(moved).toBe(1);
  });
});

describe("the invitation card: what an answer did", () => {
  it("a failed send is not 'no answer was sent'", async () => {
    const { client } = stub(invitation(), {
      outcome: "saved",
      sent: false,
      reply: "failed",
      added: true,
    });
    mount(client, { hasInvitation: true });
    const inv = await card("Planning");
    fireEvent.click(within(inv).getByRole("button", { name: "Accept" }));
    const said = await within(inv).findByText(/failed: they have not been told/);
    expect(said).toHaveTextContent(
      "Added to Personal. Sending your answer to Jo Miller failed: they have not been told.",
    );
    expect(said).not.toHaveTextContent(/No answer was sent/);
  });

  it("declining a new one without a reply: nothing added, nothing sent", async () => {
    const { client, calls } = stub(invitation(), {
      outcome: "saved",
      sent: false,
      reply: "not_sent",
      added: false,
    });
    mount(client, { hasInvitation: true });
    const inv = await card("Planning");
    fireEvent.click(within(inv).getByRole("checkbox", { name: /^Send A Reply To/ }));
    fireEvent.click(within(inv).getByRole("button", { name: "Decline" }));
    expect(await within(inv).findByText("Nothing was added and nothing was sent.")).toBeTruthy();
    expect(within(inv).queryByText(/Declined in/)).toBeNull();
    expect(calls.find((c) => c.route === "answer")?.request).toMatchObject({
      answer: "declined",
      sendReply: false,
      calendarId: null,
    });
  });

  it("an answer the calendar server sends is worded as such", async () => {
    const { client } = stub(invitation({ kind: "current", event: copy, replyBy: "server" }), {
      outcome: "saved",
      sent: true,
      reply: "by_server",
    });
    mount(client, { hasInvitation: true });
    const inv = await card("Planning");
    fireEvent.click(within(inv).getByRole("button", { name: "Tentative" }));
    expect(
      await within(inv).findByText(
        "Saved in Personal. Your calendar server sends your answer to Jo Miller (the mail server does this, not WeMailIt).",
      ),
    ).toBeTruthy();
  });
});

describe("the invitation card: all-day invitations in any zone", () => {
  it("the tile shows the invitation's own date, not UTC midnight in this zone", () => {
    // `start` is UTC midnight of 3 December: west of UTC that is still 2 December.
    const start = Date.UTC(2026, 11, 3) / 1000;
    const d = tileDay({ start, allDay: true, startDate: "2026-12-03" });
    expect([d.getFullYear(), d.getMonth(), d.getDate()]).toEqual([2026, 11, 3]);
    const timed = tileDay({ start: at(2026, 12, 3, 23, 30), allDay: false, startDate: null });
    expect(timed.getDate()).toBe(3);
  });

  it("conflicts are only those on the viewer's own day", () => {
    const inv = invitation({
      allDay: true,
      startDate: "2026-12-03",
      endDate: "2026-12-03",
      conflicts: [
        {
          eventId: "x1",
          summary: "Late",
          start: at(2026, 12, 2, 23),
          end: at(2026, 12, 2, 23, 30),
          allDay: false,
        },
        {
          eventId: "x2",
          summary: "Morning",
          start: at(2026, 12, 3, 9),
          end: at(2026, 12, 3, 10),
          allDay: false,
        },
        {
          eventId: "x3",
          summary: "Holiday",
          start: Date.UTC(2026, 11, 3) / 1000,
          end: Date.UTC(2026, 11, 4) / 1000,
          allDay: true,
        },
        {
          eventId: "x4",
          summary: "Next",
          start: at(2026, 12, 4, 0, 30),
          end: at(2026, 12, 4, 1),
          allDay: false,
        },
      ],
    });
    expect(shownConflicts(inv).map((c) => c.eventId)).toEqual(["x2", "x3"]);
  });
});
