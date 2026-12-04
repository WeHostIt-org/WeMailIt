// Calendar round three: the fake answers in the engine's check order (throttle, path ids,
// body, ids in the body, refusals, field problems, revision, write), so a web test sees
// the same error a real server gives for the same request.

import { beforeEach, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "./fake.ts";

const OWNER = FAKE_MAILBOX.email;

let fake: FakeServer;

beforeEach(async () => {
  fake = new FakeServer({ start: "signedOut" });
  fake.calendar.withInvitations = true;
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  await fake.mail.syncCalendars?.("a1");
});

const code = (a: { body?: unknown }) => (a.body as { code?: string } | undefined)?.code;
const fieldOf = (a: { body?: unknown }) =>
  (a.body as { fields?: { field: string }[] } | undefined)?.fields?.[0]?.field;

/** POST /mail/messages/{id}/invitation/answer straight to the fake. */
const answerInvitation = (
  messageId: string,
  body: unknown,
  { exists = true, junk = false }: { exists?: boolean; junk?: boolean } = {},
) => fake.calendar.invitationRoute("POST", "answer", messageId, exists, junk, body, OWNER);

const good = {
  answer: "accepted",
  sendReply: true,
  comment: "",
  calendarId: "k1",
  revision: null,
};

describe("the fake's check order: invitation answers", () => {
  it("1. the throttle comes before everything, even a missing message", () => {
    fake.calendar.throttleNext = 1;
    const a = answerInvitation("m99", { bad: true }, { exists: false });
    expect(a.status).toBe(429);
    expect(code(a)).toBe("rate_limited");
  });

  it("2. a missing (or another person's) message is a 404 before the body is read", () => {
    const a = answerInvitation("m99", "not json at all", { exists: false });
    expect(a.status).toBe(404);
  });

  it("3. the body is read before the calendar id in it is looked up", () => {
    const a = answerInvitation("m20", { ...good, calendarId: "not-mine", extra: 1 });
    expect(a.status).toBe(400);
  });

  it("4. a calendar id that is not yours is a 404 before any refusal", () => {
    // In Junk (a refusal) with a foreign calendar: the 404 comes first.
    const a = answerInvitation("m25", { ...good, calendarId: "not-mine" }, { junk: true });
    expect(a.status).toBe(404);
  });

  it("5. refusals (junk, a look-alike sender) come before field problems", () => {
    const long = "x".repeat(600);
    const junk = answerInvitation("m25", { ...good, comment: long }, { junk: true });
    expect(junk.status).toBe(422);
    expect(code(junk)).toBe("mail_action_refused");
    const lookAlike = answerInvitation("m26", { ...good, comment: long });
    expect(code(lookAlike)).toBe("mail_action_refused");
    expect(fake.calendar.sent).toEqual([]);
  });

  it("6. field problems come before the revision", () => {
    // From a colleague: the server sends the answer, so a comment is not allowed; the
    // stale revision is not looked at.
    const a = answerInvitation("m21", {
      ...good,
      comment: "Hi",
      calendarId: null,
      revision: "old",
    });
    expect(a.status).toBe(422);
    expect(code(a)).toBe("validation_failed");
    expect(fieldOf(a)).toBe("comment");
    // Not your address: Answer As is asked for first (Meetings D3), as the engine.
    expect(fieldOf(answerInvitation("m20", { ...good, calendarId: null }))).toBe("answerAsSelf");
    // From outside, Accept without a calendar: the calendar is asked for.
    const b = answerInvitation("m20", { ...good, calendarId: null, answerAsSelf: true });
    expect(fieldOf(b)).toBe("calendarId");
  });

  it("7. a stale revision is `changed`: nothing written, nothing sent", () => {
    const a = answerInvitation("m21", { ...good, calendarId: null, revision: '"99"' });
    expect(a.status).toBe(200);
    expect(a.body).toMatchObject({ outcome: "changed", sent: false });
    expect(fake.calendar.sent).toEqual([]);
  });

  it("8. then the write, and the answer goes out", () => {
    const view = fake.calendar.invitationRoute("GET", null, "m21", true, false, undefined, OWNER);
    const revision = (view.body as { invitation: { event: { revision: string } } }).invitation.event
      .revision;
    const a = answerInvitation("m21", { ...good, calendarId: null, revision });
    expect(a.body).toMatchObject({ outcome: "saved", sent: true, eventId: "e6" });
    expect(fake.calendar.sent).toHaveLength(1);
  });

  it("reading never writes or sends, and a message without an invitation reads as null", () => {
    for (const id of ["m20", "m21", "m22", "m23", "m24", "m25", "m26"])
      fake.calendar.invitationRoute("GET", null, id, true, id === "m25", undefined, OWNER);
    const none = fake.calendar.invitationRoute("GET", null, "m1", true, false, undefined, OWNER);
    expect(none.body).toEqual({ invitation: null });
    expect(fake.calendar.sent).toEqual([]);
    expect(fake.calendar.eventOf(OWNER, "e10")).toBeDefined();
  });
});

describe("the fake's check order: answering in the calendar", () => {
  const answer = (eventId: string, body: unknown) =>
    fake.calendar.route(
      "POST",
      ["calendars", "events", eventId, "answer"],
      "",
      body,
      OWNER,
      "a1",
    ) ?? { status: 0 };

  it("throttle, then the event id, then the body", () => {
    fake.calendar.throttleNext = 1;
    expect(answer("not-mine", "x").status).toBe(429);
    expect(answer("not-mine", "x").status).toBe(404);
    expect(answer("e6", { answer: "accepted" }).status).toBe(400);
  });

  it("an unknown answer is a field problem first; refusals before the revision", () => {
    // Not one of the three answers: 422 on `answer`, before any refusal (as the server).
    const maybe = answer("e5", { answer: "maybe", revision: "", sendReply: true });
    expect(maybe.status).toBe(422);
    expect(code(maybe)).toBe("validation_failed");
    expect(fieldOf(maybe)).toBe("answer");
    // Your own meeting: nothing to answer, whatever the revision.
    const own = answer("e5", { answer: "accepted", revision: "", sendReply: true });
    expect(code(own)).toBe("mail_action_refused");
    expect(fieldOf(answer("e6", { answer: "accepted", revision: "", sendReply: true }))).toBe(
      "revision",
    );
    expect(answer("e6", { answer: "accepted", revision: '"99"', sendReply: true }).body).toEqual({
      outcome: "changed",
      reply: "not_sent",
      replyError: null,
      sent: false,
      eventId: null,
    });
    expect(fake.calendar.sent).toEqual([]);
  });

  it("says who tells the organizer", () => {
    const rev = `"${String(fake.calendar.eventOf(OWNER, "e6")?.rev ?? 1)}"`;
    const a = answer("e6", { answer: "tentative", revision: rev, sendReply: true });
    expect(a.body).toMatchObject({ outcome: "saved", reply: "by_server", sent: true });
  });
});

describe("the fake: what the card and the answers say", () => {
  const view = (id: string) =>
    (
      fake.calendar.invitationRoute("GET", null, id, true, false, undefined, OWNER).body as {
        invitation: Record<string, unknown> & { event: { revision: string } | null };
      }
    ).invitation;

  it("an unknown answer is 422 on `answer` before ids and refusals", () => {
    const a = answerInvitation("m26", { ...good, answer: "delegated", calendarId: "not-mine" });
    expect(a.status).toBe(422);
    expect(fieldOf(a)).toBe("answer");
  });

  it("declining a new invitation without a reply adds and sends nothing", () => {
    const a = answerInvitation("m20", {
      ...good,
      answer: "declined",
      sendReply: false,
      calendarId: null,
      answerAsSelf: true,
    });
    expect(a.body).toMatchObject({ outcome: "not_added", reply: "not_sent", added: false });
    expect(fake.calendar.sent).toEqual([]);
    const b = answerInvitation("m20", {
      ...good,
      answer: "declined",
      calendarId: null,
      answerAsSelf: true,
    });
    expect(b.body).toMatchObject({ outcome: "sent", reply: "sent", added: false, sent: true });
  });

  it("accepting a new invitation adds it and WeMailIt sends the answer", () => {
    const a = answerInvitation("m20", { ...good, answerAsSelf: true });
    expect(a.body).toMatchObject({ outcome: "saved", reply: "sent", added: true });
    // Your copy names you now: no more Answer As.
    expect(view("m20").youAnswerAs).toBeNull();
  });

  it("Add To My Calendar Only: only for an invitation not for you; nothing sent (D3)", () => {
    const add = (id: string, body: unknown) =>
      fake.calendar.invitationRoute("POST", "add", id, true, false, body, OWNER);
    expect(view("m20")).toMatchObject({
      addressedToYou: false,
      youAnswerAs: OWNER,
      actions: { answer: true, addOnly: true },
    });
    expect(add("m20", { calendarId: "k1", extra: 1 }).status).toBe(400);
    expect(add("m20", { calendarId: "not-mine" }).status).toBe(404);
    // Addressed to you (from a colleague): answer it instead.
    expect(code(add("m21", { calendarId: "k1" }))).toBe("mail_action_refused");
    const a = add("m20", { calendarId: "k1" });
    expect(a.body).toMatchObject({ outcome: "saved", added: true, sent: false, reply: "not_sent" });
    expect(fake.calendar.sent).toEqual([]);
    const after = view("m20");
    // The copy has its own UID: the mail still reads as new, and nothing more is offered.
    expect(after.kind).toBe("new");
    expect(after.youAnswerAs).toBeNull();
    expect(after.actions).toMatchObject({ answer: false, addOnly: false });
    // Not twice.
    expect(code(add("m20", { calendarId: "k1" }))).toBe("mail_action_refused");
  });

  it("one day of a series: Update and Remove only for copies WeMailIt answers for (D2)", () => {
    fake.calendar.setAboutOneDay(OWNER, "m23", "server");
    expect(view("m23")).toMatchObject({
      occurrence: true,
      actions: { remove: false },
    });
    fake.calendar.setAboutOneDay(OWNER, "m23", "wemailit");
    const card = view("m23");
    expect(card.actions).toMatchObject({ answer: false, remove: true, update: false });
    const remove = fake.calendar.invitationRoute(
      "POST",
      "remove",
      "m23",
      true,
      false,
      { revision: card.event?.revision ?? "" },
      OWNER,
    );
    expect(remove.body).toMatchObject({ outcome: "saved", sent: false });
    // The day is kept 30 days under Recently Deleted, as your own copy without people.
    const deletedId = (remove.body as { deletedId: string | null }).deletedId;
    expect(deletedId).toMatch(/^d/);
    expect(fake.calendar.eventOf(OWNER, "e10")).toBeDefined();
    expect(view("m23")).toMatchObject({
      actions: { remove: false },
      reason: "This day is no longer in your calendar, so there is nothing to remove",
    });
    // Putting it back needs no Invite Again and sends nothing.
    const back = fake.calendar.route(
      "POST",
      ["calendars", "deleted", "restore"],
      "",
      { ids: [deletedId] },
      OWNER,
      "a1",
    );
    expect(back?.body).toMatchObject({ results: [{ id: deletedId, outcome: "restored" }] });
    expect(fake.calendar.sent).toEqual([]);
  });

  it("a day and every day after it offers nothing, with a plain reason (D2)", () => {
    fake.calendar.setAboutOneDay(OWNER, "m23", "wemailit");
    fake.calendar.setRange(OWNER, "m23");
    expect(view("m23")).toMatchObject({
      actions: { answer: false, update: false, remove: false },
      reason: expect.stringContaining("every day after it") as unknown,
    });
  });

  it("names the list address of a mail not addressed to you", () => {
    fake.calendar.setVia(OWNER, "m20", "team@example.com");
    expect(view("m20").via).toBe("team@example.com");
    // Addressed to you: no list address.
    fake.calendar.setVia(OWNER, "m21", "team@example.com");
    expect(view("m21").via).toBeNull();
  });

  it("putting back your meeting with people needs Invite Again (D6)", () => {
    const route = (method: string, parts: string[], body?: unknown) =>
      fake.calendar.route(method, parts, "", body, OWNER, "a1") ?? { status: 0, body: undefined };
    const rev = `"${String(fake.calendar.eventOf(OWNER, "e5")?.rev ?? 1)}"`;
    route("POST", ["calendars", "events", "e5", "delete"], {
      series: true,
      revision: rev,
      tell: false,
    });
    const items = (
      route("GET", ["calendars", "deleted"]).body as {
        items: { id: string; people: number; invited: boolean }[];
      }
    ).items;
    const d = items[0];
    expect(d).toMatchObject({ invited: false });
    expect(d?.people).toBeGreaterThan(0);
    const ids = [d?.id ?? ""];
    expect(
      route("POST", ["calendars", "deleted", "restore"], { ids, inviteAgain: "yes" }).status,
    ).toBe(400);
    const asked = route("POST", ["calendars", "deleted", "restore"], { ids });
    expect(asked.status).toBe(422);
    expect(fieldOf(asked)).toBe("inviteAgain");
    expect(fake.calendar.eventOf(OWNER, "e5")).toBeUndefined();
    const back = route("POST", ["calendars", "deleted", "restore"], { ids, inviteAgain: true });
    expect(back.status).toBe(200);
  });

  it("the card says whether the sender was verified; Update and Remove then need a say-so", () => {
    expect(view("m22")).toMatchObject({ senderVerified: true, outdated: false, timesKnown: true });
    fake.calendar.setSenderVerified(OWNER, "m23", false);
    const card = view("m23");
    expect(card.senderVerified).toBe(false);
    const remove = (body: unknown) =>
      fake.calendar.invitationRoute("POST", "remove", "m23", true, false, body, OWNER);
    const revision = card.event?.revision ?? "";
    const refused = remove({ revision });
    expect(refused.status).toBe(422);
    expect(fieldOf(refused)).toBe("confirmUnverified");
    expect(fake.calendar.eventOf(OWNER, "e10")).toBeDefined();
    expect(remove({ revision, confirmUnverified: true }).body).toMatchObject({
      outcome: "deleted",
      reply: "not_sent",
    });
  });

  it("Add To lists only the mail's account's own writable calendars", async () => {
    const card = view("m20") as unknown as { calendars: { id: string }[]; accountId: string };
    const all = await fake.mail.calendars?.();
    const writable = (all?.accounts ?? [])
      .filter((a) => a.accountId === card.accountId)
      .flatMap((a) => a.calendars)
      .filter((c) => !c.readOnly && c.shown)
      .map((c) => c.id);
    expect(card.calendars.length).toBeGreaterThan(0);
    expect(card.calendars.every((c) => writable.includes(c.id))).toBe(true);
  });
});

describe("the fake: declined meetings and the editor", () => {
  const events = (query: string) =>
    fake.calendar.route("GET", ["calendars", "events"], query, undefined, OWNER, "a1") ?? {
      status: 0,
      body: undefined,
    };

  it("declined meetings are in the range only when asked for, marked declined", () => {
    const rev = `"${String(fake.calendar.eventOf(OWNER, "e6")?.rev ?? 1)}"`;
    fake.calendar.route(
      "POST",
      ["calendars", "events", "e6", "answer"],
      "",
      { answer: "declined", revision: rev, sendReply: false },
      OWNER,
      "a1",
    );
    const details = fake.calendar.route(
      "GET",
      ["calendars", "events", "e6"],
      "",
      undefined,
      OWNER,
      "a1",
    );
    const at = (details?.body as { start: number; declined?: boolean }).start;
    expect((details?.body as { declined?: boolean }).declined).toBe(true);
    const from = at - 7 * 86_400;
    const base = `from=${String(from)}&to=${String(from + 14 * 86_400)}&timeZone=UTC`;
    const has = (q: string) =>
      (
        events(q).body as { occurrences: { eventId: string; declined?: boolean }[] }
      ).occurrences.filter((o) => o.eventId === "e6");
    expect(has(base)).toEqual([]);
    const shown = has(`${base}&showDeclined=true`);
    expect(shown.length).toBeGreaterThan(0);
    expect(shown.every((o) => o.declined === true)).toBe(true);
    expect(fieldOf(events(`${base}&showDeclined=maybe`))).toBe("showDeclined");
  });

  it("the editor says whether saving can send anything", () => {
    const editor = fake.calendar.route(
      "GET",
      ["calendars", "events", "e5", "editor"],
      "",
      undefined,
      OWNER,
      "a1",
    );
    expect((editor?.body as { sendsUpdates?: boolean }).sendsUpdates).toBe(true);
  });
});

describe("the fake: delete tells", () => {
  const del = (eventId: string, body: unknown) =>
    fake.calendar.route(
      "POST",
      ["calendars", "events", eventId, "delete"],
      "",
      body,
      OWNER,
      "a1",
    ) ?? { status: 0 };

  it("your meeting tells the attendees unless unticked; a cancelled event tells nobody", () => {
    const rev = (id: string) => `"${String(fake.calendar.eventOf(OWNER, id)?.rev ?? 1)}"`;
    expect(del("e5", { series: true, revision: rev("e5"), tell: false }).body).toMatchObject({
      outcome: "deleted",
    });
    expect(fake.calendar.sent).toEqual([]);
    expect(del("e10", { series: true, revision: rev("e10"), tell: true }).body).toMatchObject({
      outcome: "deleted",
    });
    expect(fake.calendar.sent).toEqual([]);
    expect(del("e6", { series: true, revision: rev("e6"), tell: true }).body).toMatchObject({
      outcome: "deleted",
    });
    expect(fake.calendar.sent).toMatchObject([{ kind: "decline", eventId: "e6" }]);
  });

  it("`tell` that is not true or false is a bad body", () => {
    expect(del("e5", { series: true, revision: '"1"', tell: "yes" }).status).toBe(400);
  });
});
