import { describe, expect, it, vi } from "vitest";

import {
  createDesktopHost,
  createWindowCloseGuard,
  TauriMailClient,
  type Invoke,
} from "./tauri.ts";
import { ApiError, type SendRequestWire } from "./types.ts";

/** A command error as the desktop app sends it. */
function commandError(status: number, code: string, extra: Record<string, unknown> = {}) {
  return { status, code, message: "x", ...extra };
}

/** An `invoke` that answers each command from `answers` (a value, or a function). */
function fakeInvoke(answers: Record<string, unknown>) {
  const calls: { command: string; args: Record<string, unknown> }[] = [];
  const invoke = vi.fn<Invoke>((command, args) => {
    calls.push({ command, args });
    if (!(command in answers)) return Promise.reject(new Error(`unexpected ${command}`));
    const answer = answers[command];
    const value = typeof answer === "function" ? (answer as () => unknown)() : answer;
    // Tauri rejects with the command's error value, not an Error.
    // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
    return value instanceof Rejection ? Promise.reject(value.error) : Promise.resolve(value);
  });
  return { invoke, calls };
}

class Rejection {
  constructor(readonly error: unknown) {}
}
const reject = (error: unknown) => new Rejection(error);

describe("Export As Calendar File in the desktop app", () => {
  it("asks the app, which saves the file itself and works offline", async () => {
    const { invoke, calls } = fakeInvoke({
      mail_calendar_export: {
        saved: true,
        fileName: "Work.ics",
        count: 3,
        skipped: 1,
        folder: "Downloads",
      },
    });
    const mail = new TauriMailClient(invoke);
    expect(
      await mail.exportCalendar("7", { from: "2026-01-01", to: "2026-12-31", timeZone: "UTC" }),
    ).toEqual({
      kind: "saved",
      saved: true,
      fileName: "Work.ics",
      count: 3,
      skipped: 1,
      folder: "Downloads",
    });
    expect(calls).toEqual([
      {
        command: "mail_calendar_export",
        args: {
          calendarId: 7,
          request: { from: "2026-01-01", to: "2026-12-31", timeZone: "UTC" },
        },
      },
    ]);
    // Too large: the app's 413 reads as the server's.
    const large = fakeInvoke({
      mail_calendar_export: reject(commandError(413, "payload_too_large")),
    });
    await expect(new TauriMailClient(large.invoke).exportCalendar("7", {})).rejects.toMatchObject({
      status: 413,
    });
  });
});

const page = { items: [], total: 0, offset: 0, limit: 50 };
const report = { folderId: "3", done: 1, failed: 0, unknown: 0, results: [] };

describe("tags in the desktop app (D5)", () => {
  const list = {
    tags: [
      {
        id: "4",
        name: "Finance",
        color: "blue",
        keyword: "finance",
        conversationCount: 2,
        messageCount: 3,
      },
    ],
    recentlyRemoved: [],
    found: [
      { keyword: "Project_Board", name: "Project Board", conversationCount: 1, messageCount: 1 },
    ],
    maxTags: 20,
    maxNameLength: 40,
  };
  const change = { tagId: "4", added: 1, list };

  it("asks the app for the list kept on this computer, with integer ids", async () => {
    const { invoke, calls } = fakeInvoke({
      mail_tags: list,
      mail_tag_create: change,
      mail_tag_change: change,
      mail_tag_remove: change,
      mail_tag_restore: change,
      mail_tag_adopt: change,
      mail_tags_common: { added: 5, list },
      mail_tag_mail: report,
      mail_folder_tag_rules: {
        known: true,
        readOnly: false,
        anyNew: false,
        notAcceptedTagIds: ["4"],
      },
      mail_tag_places: { folders: [], conversationCount: 0, messageCount: 0, more: false },
    });
    const mail = new TauriMailClient(invoke);
    expect((await mail.tags()).tags[0]?.name).toBe("Finance");
    expect((await mail.createTag("Finance", "blue")).tagId).toBe("4");
    await mail.changeTag("4", { name: "Money" });
    await mail.removeTag("4");
    await mail.restoreTag("4");
    await mail.adoptTag("Project_Board");
    expect((await mail.addCommonTags()).added).toBe(5);
    await mail.tagMail("3", { conversationIds: ["21"], tagId: "4", add: true });
    expect((await mail.folderTagRules("3")).notAcceptedTagIds).toEqual(["4"]);
    expect((await mail.tagPlaces("4")).more).toBe(false);
    expect(calls).toEqual([
      { command: "mail_tags", args: {} },
      { command: "mail_tag_create", args: { request: { name: "Finance", color: "blue" } } },
      { command: "mail_tag_change", args: { tagId: 4, request: { name: "Money" } } },
      { command: "mail_tag_remove", args: { tagId: 4 } },
      { command: "mail_tag_restore", args: { tagId: 4 } },
      { command: "mail_tag_adopt", args: { request: { keyword: "Project_Board" } } },
      { command: "mail_tags_common", args: {} },
      {
        command: "mail_tag_mail",
        args: {
          folderId: 3,
          request: { messageIds: [], conversationIds: [21], tagId: 4, add: true },
        },
      },
      { command: "mail_folder_tag_rules", args: { folderId: 3 } },
      { command: "mail_tag_places", args: { tagId: 4 } },
    ]);
  });

  it("asks for a tag's own list with the page as top-level arguments", async () => {
    const { invoke, calls } = fakeInvoke({
      mail_tag_conversations: { ...page, offset: 50, limit: 25 },
    });
    const mail = new TauriMailClient(invoke);
    const own = await mail.tagConversations("4", { offset: 50, limit: 25 });
    expect(own).toMatchObject({ items: [], offset: 50, limit: 25 });
    expect(calls).toEqual([
      { command: "mail_tag_conversations", args: { tagId: 4, offset: 50, limit: 25 } },
    ]);
    // A tag the app does not know (removed long ago, or another's) is not found.
    const gone = fakeInvoke({ mail_tag_conversations: reject(commandError(404, "not_found")) });
    await expect(
      new TauriMailClient(gone.invoke).tagConversations("4", { offset: 0, limit: 50 }),
    ).rejects.toMatchObject({ status: 404 });
  });

  it("answers ids that are no whole numbers as not found, without asking the app", async () => {
    const { invoke, calls } = fakeInvoke({});
    const mail = new TauriMailClient(invoke);
    await expect(mail.removeTag("tag-unknown")).rejects.toMatchObject({ status: 404 });
    await expect(
      mail.tagMail("3", { messageIds: ["x"], tagId: "4", add: true }),
    ).rejects.toMatchObject({ status: 404 });
    await expect(mail.tagPlaces("0")).rejects.toMatchObject({ status: 404 });
    expect(calls).toEqual([]);
  });

  it("reads the desktop's Read-Only Folder state and refusal like the server's", async () => {
    const { invoke } = fakeInvoke({
      mail_folder_tag_rules: {
        known: true,
        readOnly: true,
        anyNew: true,
        notAcceptedTagIds: [],
      },
      mail_tag_mail: reject(commandError(422, "folder_read_only")),
    });
    const mail = new TauriMailClient(invoke);
    expect((await mail.folderTagRules("3")).readOnly).toBe(true);
    await expect(
      mail.tagMail("3", { conversationIds: ["21"], tagId: "4", add: true }),
    ).rejects.toMatchObject({
      status: 422,
      code: "folder_read_only",
      message: "This folder is read-only, so tags cannot be changed here.",
    });
  });

  it("shows the app's refusal of a name like the server's", async () => {
    const { invoke } = fakeInvoke({
      mail_tag_create: reject(
        commandError(422, "validation_failed", {
          fields: [
            {
              field: "name",
              code: "taken",
              message: "You already have a tag called Finance (upper and lower case do not count).",
            },
          ],
        }),
      ),
    });
    await expect(new TauriMailClient(invoke).createTag("finance")).rejects.toMatchObject({
      name: "FieldsError",
      status: 422,
      fields: [{ field: "name", code: "taken" }],
    });
  });
});
const sendRequest: SendRequestWire = {
  idempotencyKey: "press-1",
  to: [{ address: "bea@example.net" }],
  cc: [],
  bcc: [],
  subject: "Hi",
  text: "Hello",
  attachments: [],
  link: { kind: "reply", messageId: "11" },
};

describe("TauriMailClient", () => {
  it("changes contacts with integer ids, the bodies under request", async () => {
    const fields = {
      given: "Nina",
      family: "",
      additional: "",
      nickname: "",
      company: "",
      title: "",
      emails: [],
      phones: [],
      addresses: [],
      birthday: null,
      website: "",
      note: "",
    };
    const { invoke, calls } = fakeInvoke({
      mail_contact_create: { outcome: "gone" },
      mail_contact_update: { outcome: "gone" },
      mail_contacts_delete: { results: [{ id: "5", outcome: "deleted", deletedId: "9" }] },
      mail_contact_copy: { outcome: "gone" },
      mail_contacts_deleted: { items: [] },
      mail_contacts_restore: { results: [{ id: "9", outcome: "restored", contactId: "5" }] },
      mail_contacts_export: { saved: true, count: 2, skipped: 1 },
    });
    const mail = new TauriMailClient(invoke);
    expect(await mail.createContact("3", fields)).toEqual({ outcome: "gone" });
    expect(await mail.updateContact("5", '"e1"', fields, fields)).toEqual({ outcome: "gone" });
    expect(await mail.deleteContacts(["5"])).toEqual([
      { id: "5", outcome: "deleted", deletedId: "9" },
    ]);
    await mail.copyContact("6", "3");
    expect(await mail.deletedContacts()).toEqual([]);
    expect(await mail.restoreContacts(["9"])).toEqual([
      { id: "9", outcome: "restored", contactId: "5" },
    ]);
    expect(await mail.exportContacts({ bookId: "3" })).toEqual({
      kind: "saved",
      saved: true,
      count: 2,
      skipped: 1,
    });
    expect(calls).toEqual([
      { command: "mail_contact_create", args: { bookId: 3, request: { fields } } },
      {
        command: "mail_contact_update",
        args: { contactId: 5, request: { revision: '"e1"', base: fields, fields } },
      },
      { command: "mail_contacts_delete", args: { request: { ids: [5] } } },
      { command: "mail_contact_copy", args: { contactId: 6, request: { bookId: 3 } } },
      { command: "mail_contacts_deleted", args: {} },
      { command: "mail_contacts_restore", args: { request: { ids: [9] } } },
      { command: "mail_contacts_export", args: { request: { bookId: 3 } } },
    ]);
    // Read-only books are refused with the server's text.
    const refused = fakeInvoke({
      mail_contact_create: reject(commandError(422, "mail_action_refused")),
    });
    await expect(
      new TauriMailClient(refused.invoke).createContact("4", fields),
    ).rejects.toMatchObject({ status: 422, code: "mail_action_refused" });
  });

  it("contacts round four: list commands with integer ids, members under request", async () => {
    const { invoke, calls } = fakeInvoke({
      mail_list_create: { outcome: "gone" },
      mail_list_update: { outcome: "gone" },
      mail_list_undo: { outcome: "gone" },
      mail_list_copy: { outcome: "gone" },
      mail_contact_lists: { lists: [] },
    });
    const mail = new TauriMailClient(invoke);
    expect(
      await mail.createList("3", "Crew", [{ contactId: "5" }, { address: "a@example.test" }]),
    ).toEqual({ outcome: "gone" });
    await mail.updateList("7", { revision: '"e1"', add: [{ address: "b@x.test", name: "B" }] });
    await mail.updateList("7", { remove: ["c:ada-1"] });
    await mail.undoListChange("12");
    await mail.copyList("7", "3");
    expect(await mail.contactLists("5")).toEqual([]);
    expect(calls).toEqual([
      {
        command: "mail_list_create",
        args: {
          bookId: 3,
          request: { name: "Crew", members: [{ contactId: 5 }, { address: "a@example.test" }] },
        },
      },
      {
        command: "mail_list_update",
        args: {
          listId: 7,
          request: { revision: '"e1"', add: [{ address: "b@x.test", name: "B" }] },
        },
      },
      { command: "mail_list_update", args: { listId: 7, request: { remove: ["c:ada-1"] } } },
      { command: "mail_list_undo", args: { changeId: 12 } },
      { command: "mail_list_copy", args: { listId: 7, request: { bookId: 3 } } },
      { command: "mail_contact_lists", args: { contactId: 5 } },
    ]);
    // A list id that is not a number never reaches the app.
    await expect(mail.updateList("x", {})).rejects.toMatchObject({ status: 404 });
  });

  it("contacts round five: merge commands with integer ids, bodies under request", async () => {
    const run = {
      outcome: "merged",
      mergeId: "4",
      contact: null,
      steps: [{ kind: "copies", name: "", state: "done", reason: null }],
      finished: true,
      unknownAdded: 0,
      changed: [],
    };
    const { invoke, calls } = fakeInvoke({
      mail_contact_duplicates: {
        groups: [],
        hidden: 0,
        compared: 0,
        notCompared: 0,
        books: 1,
        syncedAt: null,
      },
      mail_hide_duplicates: { changed: 1 },
      mail_merge_contacts: run,
      mail_merge_finish: run,
      mail_merge_undo: { parts: [{ kind: "save", name: "Ben", state: "restored" }] },
    });
    const mail = new TauriMailClient(invoke);
    expect(await mail.contactDuplicates("2", true)).toMatchObject({ groups: [], books: 1 });
    expect(await mail.hideDuplicates(["5", "6"], true)).toBe(1);
    const merged = await mail.mergeContacts({
      keepId: "5",
      otherIds: ["6"],
      revisions: [
        { contactId: "5", revision: '"e1"' },
        { contactId: "6", revision: '"e2"' },
      ],
      choices: { noteId: "6", nameId: null, bothNotes: false },
    });
    expect(merged).toMatchObject({ outcome: "merged", mergeId: "4", finished: true });
    await mail.finishMerge("4");
    expect(await mail.undoMerge("4")).toEqual([{ kind: "save", name: "Ben", state: "restored" }]);
    expect(calls).toEqual([
      { command: "mail_contact_duplicates", args: { accountId: 2, hidden: true } },
      { command: "mail_hide_duplicates", args: { request: { contactIds: [5, 6], hide: true } } },
      {
        command: "mail_merge_contacts",
        args: {
          request: {
            keepId: 5,
            otherIds: [6],
            revisions: [
              { contactId: 5, revision: '"e1"' },
              { contactId: 6, revision: '"e2"' },
            ],
            choices: { noteId: 6 },
            copyOnly: false,
          },
        },
      },
      { command: "mail_merge_finish", args: { mergeId: 4 } },
      { command: "mail_merge_undo", args: { mergeId: 4 } },
    ]);
    // An id that is not a number never reaches the app.
    await expect(mail.mergePreview(["5", "x"])).rejects.toMatchObject({ status: 404 });
  });

  it("calendar round three: answers and invitations with integer ids, bodies under request", async () => {
    const invitation = {
      messageId: "20",
      accountId: "1",
      method: "request",
      kind: "new",
      junk: false,
      summary: "Review",
      location: "",
      start: 0,
      end: 3600,
      allDay: false,
      repeats: false,
      occurrence: false,
      organizer: { name: "Jo", address: "jo@example.org" },
      senderAddress: "jo@example.org",
      senderMatches: true,
      attendeeCount: 2,
      addressedToYou: true,
      conflicts: [],
      calendars: [{ id: "3", name: "Work" }],
      replyBy: "wemailit",
      actions: { answer: true, update: false, remove: false },
      reason: null,
    };
    const action = { outcome: "saved", sent: true, eventId: "9", deletedId: null, invitation };
    const { invoke, calls } = fakeInvoke({
      mail_calendar_event_answer: {
        outcome: "saved",
        reply: "by_server",
        sent: true,
        eventId: "12",
      },
      mail_calendar_event_delete: { outcome: "deleted", deletedId: "4" },
      mail_message_invitation: { invitation },
      mail_message_invitation_answer: action,
      mail_message_invitation_update: action,
      mail_message_invitation_remove: { ...action, outcome: "deleted", sent: false },
      mail_message_invitation_add: { ...action, sent: false, added: true },
    });
    const mail = new TauriMailClient(invoke);
    expect(
      await mail.answerEvent("12", { answer: "tentative", revision: '"e"', sendReply: false }),
    ).toEqual({
      outcome: "saved",
      reply: "by_server",
      replyError: null,
      sent: true,
      eventId: "12",
    });
    // Answer As in the calendar (review M1): carried only when chosen.
    await mail.answerEvent("12", {
      answer: "accepted",
      revision: '"e"',
      sendReply: true,
      answerAsSelf: true,
    });
    await mail.deleteEvent("12", { series: true, revision: '"e"', tell: false });
    expect(await mail.messageInvitation("20")).toMatchObject({
      kind: "new",
      replyBy: "wemailit",
      // Missing from the answer: verified, not outdated.
      senderVerified: true,
      outdated: false,
    });
    await mail.messageInvitation("20", "Europe/Berlin");
    expect(
      await mail.answerInvitation("20", {
        answer: "accepted",
        sendReply: true,
        comment: "Yes",
        calendarId: "3",
        revision: null,
      }),
    ).toMatchObject({ outcome: "saved", eventId: "9" });
    await mail.updateInvitation("20", { revision: '"e"', confirmUnverified: true });
    expect(await mail.removeInvitation("20", { revision: '"e"' })).toMatchObject({
      outcome: "deleted",
      sent: false,
    });
    // Meetings D3: Answer As is sent only when chosen; Add To My Calendar Only.
    await mail.answerInvitation("20", {
      answer: "declined",
      sendReply: true,
      comment: "",
      calendarId: null,
      revision: null,
      answerAsSelf: true,
    });
    expect(await mail.addInvitation("20", { calendarId: "3" })).toMatchObject({
      outcome: "saved",
      added: true,
      sent: false,
    });
    expect(calls).toEqual([
      {
        command: "mail_calendar_event_answer",
        args: { eventId: 12, request: { answer: "tentative", revision: '"e"', sendReply: false } },
      },
      {
        command: "mail_calendar_event_answer",
        args: {
          eventId: 12,
          request: { answer: "accepted", revision: '"e"', sendReply: true, answerAsSelf: true },
        },
      },
      {
        command: "mail_calendar_event_delete",
        args: {
          eventId: 12,
          request: { occurrence: null, series: true, revision: '"e"', tell: false },
        },
      },
      { command: "mail_message_invitation", args: { messageId: 20 } },
      { command: "mail_message_invitation", args: { messageId: 20, timeZone: "Europe/Berlin" } },
      {
        command: "mail_message_invitation_answer",
        args: {
          messageId: 20,
          request: {
            answer: "accepted",
            sendReply: true,
            comment: "Yes",
            calendarId: 3,
            revision: null,
          },
        },
      },
      {
        command: "mail_message_invitation_update",
        args: { messageId: 20, request: { revision: '"e"', confirmUnverified: true } },
      },
      {
        command: "mail_message_invitation_remove",
        args: { messageId: 20, request: { revision: '"e"' } },
      },
      {
        command: "mail_message_invitation_answer",
        args: {
          messageId: 20,
          request: {
            answer: "declined",
            sendReply: true,
            comment: "",
            calendarId: null,
            revision: null,
            answerAsSelf: true,
          },
        },
      },
      {
        command: "mail_message_invitation_add",
        args: { messageId: 20, request: { calendarId: 3 } },
      },
    ]);
    // A message id that is not one is a 404 without a call.
    await expect(mail.messageInvitation("not-a-number")).rejects.toMatchObject({ status: 404 });
    expect(calls).toHaveLength(10);
  });
  it("asks for busy times with an integer calendar id, keeping only when and how busy", async () => {
    const { invoke, calls } = fakeInvoke({
      mail_calendar_free_busy: {
        outcome: "answered",
        from: 0,
        to: 86_400,
        people: [
          {
            address: "ada@example.org",
            you: true,
            state: "known",
            // Anything more a server might send is dropped.
            busy: [{ start: 3600, end: 7200, kind: "busy", summary: "Secret" }],
            truncated: false,
            title: "Secret",
          },
        ],
      },
    });
    const mail = new TauriMailClient(invoke);
    const found = await mail.freeBusy("3", { people: ["lee@example.org"], from: 0, to: 86_400 });
    expect(found).toEqual({
      outcome: "answered",
      from: 0,
      to: 86_400,
      people: [
        {
          address: "ada@example.org",
          you: true,
          state: "known",
          busy: [{ start: 3600, end: 7200, kind: "busy" }],
          truncated: false,
        },
      ],
    });
    expect(calls).toEqual([
      {
        command: "mail_calendar_free_busy",
        args: { calendarId: 3, request: { people: ["lee@example.org"], from: 0, to: 86_400 } },
      },
    ]);
    // A calendar id that is not one is a 404 without a call.
    await expect(mail.freeBusy("x", { people: [], from: 0, to: 1 })).rejects.toMatchObject({
      status: 404,
    });
    expect(calls).toHaveLength(1);
  });
  it("moves and copies events with integer ids, the revision only when given", async () => {
    const { invoke, calls } = fakeInvoke({
      mail_calendar_event_transfer: {
        outcome: "moved",
        eventId: "13",
        way: "server_move",
        withoutPeople: false,
      },
    });
    const mail = new TauriMailClient(invoke);
    expect(
      await mail.transferEvent("12", { calendarId: "5", mode: "move", revision: '"e"' }),
    ).toMatchObject({ outcome: "moved", eventId: "13", way: "server_move" });
    await mail.transferEvent("12", { calendarId: "5", mode: "copy" });
    expect(calls).toEqual([
      {
        command: "mail_calendar_event_transfer",
        args: { eventId: 12, request: { calendarId: 5, mode: "move", revision: '"e"' } },
      },
      {
        command: "mail_calendar_event_transfer",
        args: { eventId: 12, request: { calendarId: 5, mode: "copy" } },
      },
    ]);
    await expect(mail.transferEvent("12", { calendarId: "x", mode: "copy" })).rejects.toMatchObject(
      { status: 404 },
    );
    expect(calls).toHaveLength(2);
  });
  it("splits a series with an integer id, the fields as they are", async () => {
    const { invoke, calls } = fakeInvoke({
      mail_calendar_event_split: { outcome: "split", eventId: "14" },
    });
    const mail = new TauriMailClient(invoke);
    const fields = {
      summary: "Stand-up",
      location: "",
      description: "",
      allDay: false,
      startDate: "2026-12-07",
      startTime: "10:00",
      endDate: "2026-12-07",
      endTime: "10:15",
      startZone: null,
      endZone: null,
      repeat: { kind: "none" as const },
      reminder: null,
      free: false,
      attendees: [],
    };
    expect(
      await mail.splitSeries("12", {
        occurrence: 1_800_000_000,
        revision: '"e"',
        base: fields,
        fields,
      }),
    ).toMatchObject({ outcome: "split", eventId: "14" });
    expect(calls).toEqual([
      {
        command: "mail_calendar_event_split",
        args: {
          eventId: 12,
          request: { occurrence: 1_800_000_000, revision: '"e"', base: fields, fields },
        },
      },
    ]);
    await expect(
      mail.splitSeries("x", { occurrence: 1, revision: '"e"', base: fields, fields }),
    ).rejects.toMatchObject({ status: 404 });
    expect(calls).toHaveLength(1);
  });
  it("lists and resolves open moves with integer ids", async () => {
    const open = {
      id: "7",
      account: "1",
      fromCalendarId: "4",
      toCalendarId: "5",
      summary: "Stand-up",
      why: "removal_unanswered",
      place: "both",
      originalEventId: "12",
      eventId: "13",
      canRemove: true,
      deletedId: null,
      startedAt: 1_700_000_000,
    };
    const { invoke, calls } = fakeInvoke({
      mail_calendar_transfers: { transfers: [open] },
      mail_calendar_transfer_resolve: { outcome: "open", transfer: open },
    });
    const mail = new TauriMailClient(invoke);
    expect(await mail.openTransfers()).toMatchObject([{ id: "7", place: "both", canRemove: true }]);
    expect(await mail.resolveTransfer("7", "check")).toMatchObject({ outcome: "open" });
    expect(calls).toEqual([
      { command: "mail_calendar_transfers", args: {} },
      {
        command: "mail_calendar_transfer_resolve",
        args: { transferId: 7, request: { choice: "check" } },
      },
    ]);
  });
  it("calls one command per method, with integer ids", async () => {
    const { invoke, calls } = fakeInvoke({
      mail_accounts: [{ id: "1", email: "ada@example.com", displayName: "Ada" }],
      mail_folders: [],
      mail_conversations: page,
      mail_conversation: { id: "9", accountId: "1", messages: [] },
      mail_search: page,
      mail_body: {
        messageId: "11",
        text: "Hi",
        hasHtml: true,
        html: { status: "ready", remoteImagesBlocked: 1, imagesRemoved: 0 },
        attachments: [],
      },
      mail_limits: {
        maxMessageBytes: 1,
        maxAttachmentBytes: 1,
        maxAttachments: 1,
        maxRecipients: 1,
        maxRequestBytes: 1,
        maxActionMessages: 1,
      },
      mail_sync_account: { status: "completed", newMessages: 2, failedFolders: 0, partial: false },
      mail_set_flags: report,
      mail_move: report,
      mail_send: {
        messageId: "m@x",
        accepted: ["bea@example.net"],
        rejected: [],
        sentCopy: { status: "saved", folderId: "4", messageId: null },
        replayed: false,
      },
      mail_sent_copy: { status: "saved", folderId: "4", messageId: "30", draftRemoval: null },
    });
    const mail = new TauriMailClient(invoke);

    expect(await mail.accounts()).toHaveLength(1);
    await mail.folders("1");
    await mail.conversations("3", { offset: 0, limit: 100 });
    await mail.conversation("9");
    await mail.search({ q: "invoice", offset: 0, limit: 100, folderId: "3" });
    const body = await mail.body("11");
    expect(body.html?.status).toBe("ready");
    expect(mail.htmlUrl("11")).toBeNull();
    expect((await mail.limits()).maxRecipients).toBe(1);
    expect(await mail.syncAccount("1")).toEqual({
      kind: "completed",
      newMessages: 2,
      failedFolders: 0,
      partial: false,
    });
    expect((await mail.setFlags("3", { messageIds: ["11"], seen: true })).done).toBe(1);
    await mail.moveMessages("3", { conversationIds: ["9"], targetFolderId: "5" });
    const sent = await mail.send("1", sendRequest);
    expect(sent.kind).toBe("sent");
    expect(await mail.sentCopy("1", "press-1")).toEqual({
      status: "saved",
      folderId: "4",
      messageId: "30",
      draftRemoval: null,
    });

    expect(calls).toEqual([
      { command: "mail_accounts", args: {} },
      { command: "mail_folders", args: { accountId: 1 } },
      { command: "mail_conversations", args: { folderId: 3, offset: 0, limit: 100 } },
      { command: "mail_conversation", args: { conversationId: 9 } },
      {
        command: "mail_search",
        args: { request: { q: "invoice", offset: 0, limit: 100, folderId: 3 } },
      },
      { command: "mail_body", args: { messageId: 11 } },
      { command: "mail_limits", args: {} },
      { command: "mail_sync_account", args: { accountId: 1 } },
      {
        command: "mail_set_flags",
        args: {
          folderId: 3,
          request: { messageIds: [11], conversationIds: undefined, seen: true },
        },
      },
      {
        command: "mail_move",
        args: {
          folderId: 3,
          request: { messageIds: undefined, conversationIds: [9], targetFolderId: 5 },
        },
      },
      {
        command: "mail_send",
        args: {
          accountId: 1,
          request: { ...sendRequest, link: { kind: "reply", messageId: 11 } },
        },
      },
      { command: "mail_sent_copy", args: { accountId: 1, idempotencyKey: "press-1" } },
    ]);
  });

  it("answers an unreadable id itself, as the server does: not found", async () => {
    const { invoke } = fakeInvoke({});
    const mail = new TauriMailClient(invoke);
    for (const bad of ["0", "-1", "abc", "1e3", "99999999999999999999"]) {
      await expect(mail.folders(bad)).rejects.toMatchObject({ status: 404 });
    }
    await expect(mail.setFlags("3", { messageIds: ["x"], seen: true })).rejects.toMatchObject({
      status: 404,
    });
    expect(invoke).not.toHaveBeenCalled();
  });

  it("maps command errors to the same texts as the server's", async () => {
    const { invoke } = fakeInvoke({
      mail_folders: reject(commandError(404, "not_found")),
      mail_conversation: reject(commandError(502, "mail_server_unavailable")),
      mail_body: reject(commandError(422, "mail_authentication_failed")),
      mail_search: reject(
        commandError(422, "validation_failed", {
          fields: [{ field: "q", code: "too_long", message: "x" }],
        }),
      ),
      mail_set_flags: reject(commandError(429, "mail_busy", { retryAfterSeconds: 5 })),
      mail_move: reject(
        commandError(422, "validation_failed", {
          fields: [
            { field: "target", code: "required", message: "Give either target or targetFolderId." },
          ],
        }),
      ),
      mail_sync_account: reject(commandError(429, "rate_limited", { retryAfterSeconds: 42 })),
      mail_sent_copy: reject(commandError(404, "not_found")),
      mail_limits: reject("Tauri refused the command"),
    });
    const mail = new TauriMailClient(invoke);
    await expect(mail.folders("1")).rejects.toEqual(
      new ApiError(
        "This item is no longer available. Sync to bring the list up to date.",
        404,
        "not_found",
      ),
    );
    await expect(mail.conversation("9")).rejects.toMatchObject({
      message: "The mail server cannot be reached right now. Try again later.",
      code: "mail_server_unavailable",
    });
    // The desktop's own text: there is no sign-in to repeat.
    await expect(mail.body("11")).rejects.toMatchObject({
      message:
        "The mail server no longer accepts the password saved on this computer for this account.",
    });
    await expect(mail.search({ q: "x", offset: 0, limit: 50 })).rejects.toMatchObject({
      message: "Use at most 200 characters and 10 words.",
      status: 422,
    });
    await expect(mail.setFlags("3", { messageIds: ["1"], seen: true })).rejects.toMatchObject({
      message: "Other changes are still running. Wait a moment and try again.",
      code: "mail_busy",
    });
    await expect(mail.moveMessages("3", { messageIds: ["1"] })).rejects.toMatchObject({
      message: "Give either target or targetFolderId.",
    });
    expect(await mail.syncAccount("1")).toEqual({ kind: "throttled", retryAfterSeconds: 42 });
    expect(await mail.sentCopy("1", "gone")).toBeNull();
    await expect(mail.limits()).rejects.toMatchObject({ status: 500 });
    await expect(mail.attachment()).rejects.toMatchObject({ code: "not_available_yet" });
  });

  it("gives the mail frame's address on the app's scheme, from plain ids only", () => {
    const convert = (path: string, protocol: string) =>
      `http://${protocol}.localhost/${encodeURIComponent(path)}`;
    const mail = new TauriMailClient(fakeInvoke({}).invoke, convert);
    expect(mail.htmlUrl("11")).toBe("http://wemailit-mail.localhost/11");
    for (const bad of ["0", "-1", "01", "1.5", "a", "11/../x", "11?x", "99999999999999999"])
      expect(mail.htmlUrl(bad)).toBeNull();
    // Elsewhere Tauri's own form is used as it is.
    const other = new TauriMailClient(fakeInvoke({}).invoke, (p, s) => `${s}://localhost/${p}`);
    expect(other.htmlUrl("7")).toBe("wemailit-mail://localhost/7");
    // Outside the app (no `convertFileSrc`): no frame, the text is shown.
    expect(new TauriMailClient(fakeInvoke({}).invoke).htmlUrl("11")).toBeNull();
    // With the pictures Load Images fetched: `{id}-images`, from plain ids only.
    expect(mail.htmlUrl("11", true)).toBe("http://wemailit-mail.localhost/11-images");
    expect(other.htmlUrl("7", true)).toBe("wemailit-mail://localhost/7-images");
    for (const bad of ["0", "a", "11-images", "11/x"]) expect(mail.htmlUrl(bad, true)).toBeNull();
  });

  it("loads images with the message id only, and reads the engine's refusals", async () => {
    let answer: unknown = {
      total: 2,
      loaded: 1,
      failed: 1,
      leftOut: 0,
      reasons: ["timed_out"],
      asked: true,
    };
    const { invoke, calls } = fakeInvoke({ mail_load_images: () => answer });
    const mail = new TauriMailClient(invoke);
    expect(await mail.loadImages("11")).toEqual({
      total: 2,
      loaded: 1,
      failed: 1,
      leftOut: 0,
      reasons: ["timed_out"],
      asked: true,
    });
    expect(calls).toEqual([{ command: "mail_load_images", args: { messageId: 11 } }]);
    answer = new Rejection(commandError(429, "mail_busy"));
    await expect(mail.loadImages("11")).rejects.toMatchObject({
      status: 429,
      code: "mail_busy",
      message: "Images were not loaded: WeMailIt is busy.",
    });
    answer = new Rejection(commandError(409, "conflict"));
    await expect(mail.loadImages("11")).rejects.toMatchObject({ status: 409, code: "conflict" });
    // An id that is not a plain number never reaches the app.
    await expect(mail.loadImages("x")).rejects.toMatchObject({ status: 404 });
    expect(calls).toHaveLength(3);
  });

  it("applies a rule to mail already here with an integer account id", async () => {
    const answer = {
      outcome: "applied",
      folderId: "3",
      folderName: "INBOX",
      total: 10,
      scanned: 10,
      matched: 2,
      changed: 2,
      failed: 0,
      remaining: 0,
      partlyChanged: 0,
      cap: 1000,
      notApplied: ["forward_to"],
      header: null,
      missingFolder: null,
    };
    const { invoke, calls } = fakeInvoke({
      mail_apply_filter: () =>
        calls.length > 1
          ? new Rejection({
              status: 422,
              code: "validation_failed",
              message: "x",
              fields: [{ field: "rule.name", code: "invalid", message: "Enter a name." }],
            })
          : answer,
    });
    const mail = new TauriMailClient(invoke);
    const rule = {
      id: "r1",
      name: "R",
      enabled: true,
      match: "all" as const,
      conditions: [{ field: "from" as const, op: "is" as const, value: "a@example.test" }],
      actions: [{ action: "flag" as const }],
      stop: false,
    };
    expect(await mail.applyFilter("1", { mode: "apply", rule })).toEqual(answer);
    expect(calls[0]).toEqual({
      command: "mail_apply_filter",
      args: { accountId: 1, request: { mode: "apply", rule } },
    });
    await expect(mail.applyFilter("1", { mode: "count", rule })).rejects.toMatchObject({
      status: 422,
      fields: [{ field: "rule.name" }],
    });
    await expect(mail.applyFilter("x", { mode: "count", rule })).rejects.toMatchObject({
      status: 404,
    });
    expect(calls).toHaveLength(2);
  });

  it("reads and saves filters with an integer account id, mapping errors like the server's", async () => {
    const view = {
      accountId: "1",
      host: "mail.example.com",
      port: 4190,
      customServer: false,
      code: [],
      status: "ready",
      version: "abc",
      editable: true,
      rules: [],
      madeElsewhere: null,
      scripts: [],
      attachments: true,
      maxRedirects: null,
      forwardLimit: null,
      limits: {
        maxRules: 500,
        maxNameChars: 100,
        maxValueBytes: 1000,
        maxHeaderNameBytes: 100,
        maxFolderBytes: 1000,
        maxAddressBytes: 254,
      },
    };
    const answers: Record<string, unknown> = {
      mail_filters: view,
      mail_save_filters: {
        outcome: "saved",
        filters: view,
        warnings: false,
        missingExtensions: [],
        overQuota: false,
        scriptName: null,
      },
    };
    const { invoke, calls } = fakeInvoke(answers);
    const mail = new TauriMailClient(invoke);
    expect(await mail.filters("1")).toEqual(view);
    const request = { version: "abc", rules: [] };
    expect(await mail.saveFilters("1", request)).toMatchObject({ outcome: "saved", filters: view });
    expect(calls).toEqual([
      { command: "mail_filters", args: { accountId: 1 } },
      { command: "mail_save_filters", args: { accountId: 1, request } },
    ]);
    answers.mail_save_filters = reject(
      commandError(422, "validation_failed", {
        fields: [{ field: "rules[0].name", code: "empty_name", message: "Give it a name." }],
      }),
    );
    await expect(mail.saveFilters("1", request)).rejects.toMatchObject({
      status: 422,
      fields: [{ field: "rules[0].name", code: "empty_name" }],
    });
    answers.mail_filters = reject({
      status: 504,
      code: "filter_service_failed",
      message: "The filter service did not answer in time.",
    });
    await expect(mail.filters("1")).rejects.toMatchObject({
      status: 504,
      message: "The filter service did not answer in time.",
    });
    answers.mail_filters = reject(commandError(422, "mail_authentication_failed"));
    await expect(mail.filters("1")).rejects.toThrow(
      "The mail server no longer accepts the password saved on this computer for this account.",
    );
    answers.mail_filters = reject(commandError(429, "mail_busy"));
    await expect(mail.filters("1")).rejects.toMatchObject({ status: 429, code: "mail_busy" });
    answers.mail_filters = { status: "odd" };
    await expect(mail.filters("1")).rejects.toBeInstanceOf(ApiError);
    await expect(mail.filters("x")).rejects.toMatchObject({ status: 404 });
    expect(calls).toHaveLength(7);
  });

  it("saves attachments through the app with the two ids only, and reads its errors", async () => {
    const answers: Record<string, unknown> = { mail_save_attachment: { status: "saved" } };
    const { invoke, calls } = fakeInvoke(answers);
    const mail = new TauriMailClient(invoke);
    expect(await mail.saveAttachment("11", 0)).toBe("saved");
    expect(calls).toEqual([{ command: "mail_save_attachment", args: { messageId: 11, index: 0 } }]);
    answers.mail_save_attachment = { status: "cancelled" };
    expect(await mail.saveAttachment("11", 2)).toBe("cancelled");
    // Unreadable ids never reach the app.
    await expect(mail.saveAttachment("x", 0)).rejects.toMatchObject({ status: 404 });
    await expect(mail.saveAttachment("11", -1)).rejects.toMatchObject({ status: 404 });
    expect(calls).toHaveLength(2);
    const cases: [unknown, string][] = [
      [
        commandError(413, "message_too_large"),
        "This attachment is larger than WeMailIt downloads.",
      ],
      [
        commandError(429, "mail_busy"),
        "Other attachments are still being saved. Wait for them to finish and try again.",
      ],
      [
        { status: 500, code: "internal", message: "The attachment could not be saved there." },
        "The attachment could not be saved there.",
      ],
      [commandError(404, "not_found"), "This item is no longer available."],
      [commandError(429, "rate_limited"), "Too many requests."],
      [{ status: 200, unexpected: true }, "The desktop app did not answer."],
    ];
    for (const [error, text] of cases) {
      answers.mail_save_attachment = reject(error);
      await expect(mail.saveAttachment("11", 0)).rejects.toThrow(text);
    }
    answers.mail_save_attachment = { status: "lost" };
    await expect(mail.saveAttachment("11", 0)).rejects.toBeInstanceOf(ApiError);
  });

  it("reads send outcomes like the server's, and an unknown failure is ambiguous", async () => {
    const answers: Record<string, unknown> = {};
    const { invoke } = fakeInvoke(answers);
    const mail = new TauriMailClient(invoke);
    const cases: [unknown, unknown][] = [
      [
        commandError(429, "mail_busy", { retryAfterSeconds: 5 }),
        { kind: "busy", retryAfterSeconds: 5 },
      ],
      [
        commandError(429, "rate_limited", { retryAfterSeconds: 60 }),
        { kind: "throttled", retryAfterSeconds: 60 },
      ],
      [commandError(502, "send_outcome_unknown"), { kind: "unknown" }],
      [commandError(413, "message_too_large"), { kind: "tooLarge" }],
      [commandError(422, "send_sign_in_rejected"), { kind: "signInRejected" }],
      [
        commandError(422, "recipients_refused", {
          fields: [{ field: "to[0]", code: "550", message: "No such user" }],
        }),
        { kind: "refused", recipients: [{ field: "to[0]", code: "550", reason: "No such user" }] },
      ],
      [
        commandError(422, "mail_authentication_failed"),
        {
          kind: "failed",
          message:
            "The mail server no longer accepts the password saved on this computer for this account. Nothing was sent.",
        },
      ],
      [commandError(400, "invalid_body"), { kind: "invalid", fields: [] }],
      // Not a command's error: the send may have started.
      ["the app is closing", { kind: "ambiguous" }],
    ];
    for (const [error, expected] of cases) {
      answers.mail_send = reject(error);
      expect(await mail.send("1", sendRequest)).toEqual(expected);
    }
    // An unreadable link is sent as id 0: the engine answers "link not found".
    answers.mail_send = reject(commandError(422, "validation_failed"));
    await mail.send("1", { ...sendRequest, link: { kind: "forward", messageId: "nope" } });
    expect(invoke.mock.lastCall?.[1]).toMatchObject({
      request: { link: { kind: "forward", messageId: 0 } },
    });
  });

  // ------------------------------------------------- drafts saved on the server
  const saved = {
    draftId: "0123456789abcdef0123456789abcdef",
    revision: 2,
    folderId: "6",
    messageId: "41",
    savedAt: 1_700_000_000_000,
    note: null,
    oldCopy: "replaced",
    attachments: [],
  };
  const saveRequest = {
    draftId: saved.draftId,
    savedCopyId: "40",
    keptAttachments: [0],
    to: [{ address: "bea@example.net" }],
    cc: [],
    bcc: [],
    subject: "Plans",
    text: "Draft text",
    attachments: [],
    link: { kind: "reply" as const, messageId: "11" },
    // Passed on as it is (the desktop's `SaveDraftRequest.manual`).
    manual: true,
  };

  it("drafts: one command each, integer ids, the bodies under request", async () => {
    const folder = { accountId: "1", folder: null, chosen: false };
    const { invoke, calls } = fakeInvoke({
      mail_drafts_folder: folder,
      mail_set_drafts_folder: { ...folder, chosen: true },
      mail_save_draft: saved,
      mail_open_draft: {
        messageId: "41",
        accountId: "1",
        draftId: saved.draftId,
        revision: 2,
        to: [],
        cc: [],
        bcc: [],
        subject: "Plans",
        text: "Draft text",
        attachments: [],
        link: null,
        editable: true,
      },
      mail_send: {
        messageId: "m@x",
        accepted: ["bea@example.net"],
        rejected: [],
        sentCopy: { status: "saved", folderId: "4", messageId: null, draftRemoval: "removing" },
        replayed: false,
      },
    });
    const mail = new TauriMailClient(invoke);
    expect(await mail.draftsFolder("1")).toEqual(folder);
    await mail.setDraftsFolder("1", { action: "create" });
    await mail.setDraftsFolder("1", { action: "choose", folderId: "6" });
    expect(await mail.saveDraft("1", saveRequest)).toMatchObject({
      kind: "saved",
      saved: { draftId: saved.draftId, messageId: "41", oldCopy: "replaced" },
    });
    expect((await mail.openDraft("41")).subject).toBe("Plans");
    expect(
      await mail.send("1", {
        ...sendRequest,
        draft: { messageId: "41", draftId: saved.draftId, keptAttachments: [0, 2] },
      }),
    ).toMatchObject({ kind: "sent", sentCopy: { draftRemoval: "removing" } });

    expect(calls).toEqual([
      { command: "mail_drafts_folder", args: { accountId: 1 } },
      { command: "mail_set_drafts_folder", args: { accountId: 1, request: { action: "create" } } },
      {
        command: "mail_set_drafts_folder",
        args: { accountId: 1, request: { action: "choose", folderId: 6 } },
      },
      {
        command: "mail_save_draft",
        args: {
          accountId: 1,
          request: { ...saveRequest, savedCopyId: 40, link: { kind: "reply", messageId: 11 } },
        },
      },
      { command: "mail_open_draft", args: { messageId: 41 } },
      {
        command: "mail_send",
        args: {
          accountId: 1,
          request: {
            ...sendRequest,
            link: { kind: "reply", messageId: 11 },
            draft: { messageId: 41, draftId: saved.draftId, keptAttachments: [0, 2] },
          },
        },
      },
    ]);
  });

  it("drafts round two: choosing a copy and Save To Sent, integer ids, bodies under request", async () => {
    const chosen = {
      outcome: "done",
      keptId: "41",
      draftsFolderId: "4",
      trashFolderId: "6",
      trashed: [{ messageId: "40", trashMessageId: "70" }],
      otherCopyId: null,
    };
    const toSent = {
      sentFolderId: "5",
      sentMessageId: "80",
      alreadySaved: false,
      draft: "removed",
      replayed: false,
    };
    const answers: Record<string, unknown> = {
      mail_choose_draft_copy: chosen,
      mail_save_draft_to_sent: toSent,
    };
    const { invoke, calls } = fakeInvoke(answers);
    const mail = new TauriMailClient(invoke);
    expect(
      await mail.chooseDraftCopy("41", {
        draftId: saved.draftId,
        otherCopyId: "40",
        keep: "mine",
      }),
    ).toEqual(chosen);
    expect(
      await mail.chooseDraftCopy("41", { draftId: "x", otherCopyId: "?", keep: "other" }),
    ).toMatchObject({ outcome: "done" });
    expect(await mail.saveDraftToSent("41", "sts-1")).toEqual({ kind: "saved", saved: toSent });
    expect(calls).toEqual([
      {
        command: "mail_choose_draft_copy",
        args: { messageId: 41, request: { draftId: saved.draftId, otherCopyId: 40, keep: "mine" } },
      },
      {
        command: "mail_choose_draft_copy",
        args: { messageId: 41, request: { draftId: "x", otherCopyId: 0, keep: "other" } },
      },
      {
        command: "mail_save_draft_to_sent",
        args: { messageId: 41, request: { idempotencyKey: "sts-1" } },
      },
    ]);
    // Failures: the draft stays, each told apart.
    const cases: [unknown, unknown][] = [
      [commandError(507, "mailbox_full"), { kind: "mailboxFull" }],
      [commandError(429, "mail_busy"), { kind: "busy", throttled: false }],
      [commandError(429, "rate_limited"), { kind: "busy", throttled: true }],
      [commandError(422, "mail_action_refused"), { kind: "failed", status: 422 }],
      ["the app is closing", { kind: "network" }],
    ];
    for (const [error, expected] of cases) {
      answers.mail_save_draft_to_sent = reject(error);
      expect(await mail.saveDraftToSent("41", "sts-1")).toMatchObject(expected as object);
    }
    answers.mail_choose_draft_copy = reject(commandError(404, "not_found"));
    await expect(
      mail.chooseDraftCopy("41", { draftId: "x", otherCopyId: "40", keep: "mine" }),
    ).rejects.toThrow(/Both copies were kept/);
    // Busy and too many are told apart; a Drafts folder gone answers as a save's.
    const choiceCases: [unknown, RegExp][] = [
      [commandError(429, "mail_busy"), /being saved/],
      [commandError(429, "rate_limited"), /Too many/],
      [commandError(409, "drafts_folder_missing"), /no longer has a Drafts folder/],
    ];
    for (const [error, text] of choiceCases) {
      answers.mail_choose_draft_copy = reject(error);
      await expect(
        mail.chooseDraftCopy("41", { draftId: "x", otherCopyId: "40", keep: "mine" }),
      ).rejects.toThrow(text);
    }
  });

  it("drafts: an unreadable id is sent as 0 (the engine's not found), or answered 404", async () => {
    const answers: Record<string, unknown> = {
      mail_save_draft: reject(commandError(422, "validation_failed")),
      mail_set_drafts_folder: reject(commandError(422, "validation_failed")),
      mail_send: reject(commandError(422, "validation_failed")),
    };
    const { invoke, calls } = fakeInvoke(answers);
    const mail = new TauriMailClient(invoke);
    await mail.saveDraft("1", {
      ...saveRequest,
      savedCopyId: "nope",
      link: { kind: "forward", messageId: "x1" },
    });
    expect(calls.at(-1)?.args).toMatchObject({
      request: { savedCopyId: 0, link: { kind: "forward", messageId: 0 } },
    });
    await expect(
      mail.setDraftsFolder("1", { action: "choose", folderId: "../6" }),
    ).rejects.toBeDefined();
    expect(calls.at(-1)?.args).toMatchObject({ request: { action: "choose", folderId: 0 } });
    await mail.send("1", {
      ...sendRequest,
      draft: { messageId: "-3", draftId: null, keptAttachments: [] },
    });
    expect(calls.at(-1)?.args).toMatchObject({
      request: { draft: { messageId: 0, draftId: null } },
    });
    // Account and message ids that are not ids: 404 without a call.
    const before = calls.length;
    await expect(mail.openDraft("abc")).rejects.toMatchObject({ status: 404 });
    await expect(mail.draftsFolder("0")).rejects.toMatchObject({ status: 404 });
    expect(calls).toHaveLength(before);
  });

  it("drafts: reads save outcomes like the server's; a lost answer is kept to try again", async () => {
    const answers: Record<string, unknown> = {};
    const { invoke } = fakeInvoke(answers);
    const mail = new TauriMailClient(invoke);
    const cases: [unknown, unknown][] = [
      [commandError(409, "drafts_folder_missing"), { kind: "folderMissing" }],
      [commandError(507, "mailbox_full"), { kind: "mailboxFull" }],
      [commandError(413, "message_too_large"), { kind: "tooLarge" }],
      [
        commandError(429, "mail_busy", { retryAfterSeconds: 5 }),
        { kind: "busy", retryAfterSeconds: 5, throttled: false },
      ],
      [
        commandError(429, "rate_limited", { retryAfterSeconds: 60 }),
        { kind: "busy", retryAfterSeconds: 60, throttled: true },
      ],
      [
        commandError(422, "validation_failed", {
          fields: [{ field: "savedCopyId", code: "not_found", message: "x" }],
        }),
        { kind: "invalid", fields: [{ field: "savedCopyId", code: "not_found", message: "x" }] },
      ],
      ["the app is closing", { kind: "network" }],
    ];
    for (const [error, expected] of cases) {
      answers.mail_save_draft = reject(error);
      expect(await mail.saveDraft("1", saveRequest)).toEqual(expected);
    }
    answers.mail_open_draft = reject(commandError(404, "not_found"));
    await expect(mail.openDraft("41")).rejects.toThrow(/no longer in Drafts/);
  });
});

describe("address books' personal book", () => {
  it("keeps the server's personal book, at most one per account, false when not said", async () => {
    const sync = {
      state: "idle",
      contacts: 0,
      startedAt: null,
      finding: false,
      booksDone: 0,
      booksTotal: 0,
      finishedAt: null,
      outcome: null,
      complete: false,
      tried: [],
      reason: null,
      limit: null,
      errorCode: null,
      errorMessage: null,
      running: false,
      background: false,
      lastSyncedAt: null,
    };
    const book = (id: string, personal?: boolean) => ({
      id,
      accountId: "1",
      name: `Book ${id}`,
      readOnly: false,
      ...(personal === undefined ? {} : { personal }),
      contacts: 0,
      lastSyncedAt: null,
    });
    const { invoke } = fakeInvoke({
      mail_address_books: {
        accounts: [
          { accountId: "1", books: [book("4", false), book("5", true), book("6", true)], sync },
          { accountId: "2", books: [book("7")], sync },
        ],
      },
    });
    const view = await new TauriMailClient(invoke).addressBooks();
    expect(view.accounts.map((a) => a.books.map((b) => [b.id, b.personal]))).toEqual([
      [
        ["4", false],
        ["5", true],
        ["6", false],
      ],
      [["7", false]],
    ]);
  });
});

describe("createWindowCloseGuard", () => {
  /** Fake channels: each remembers its handler, as Tauri's `Channel.onmessage`. */
  function channels() {
    const made: { id: number; send: () => void }[] = [];
    const open = (onMessage: () => void) => {
      const channel = { id: made.length + 1, send: onMessage };
      made.push(channel);
      return Promise.resolve(channel);
    };
    return { made, open };
  }

  it("guards with a channel, tells only the latest handler, and closes on Discard", async () => {
    const { invoke, calls } = fakeInvoke({ window_close_guard: null, window_close: null });
    const { made, open } = channels();
    const guard = createWindowCloseGuard(invoke, open);
    const first = vi.fn();
    const second = vi.fn();
    await guard.guard(first);
    await guard.guard(second);
    expect(calls).toEqual([
      { command: "window_close_guard", args: { guarded: true, onCloseRequested: made[0] } },
      { command: "window_close_guard", args: { guarded: true, onCloseRequested: made[1] } },
    ]);
    // The app tells the page through the channel: only the latest handler runs.
    made[0]?.send();
    made[1]?.send();
    expect(first).not.toHaveBeenCalled();
    expect(second).toHaveBeenCalledTimes(1);
    // No draft any more: the window closes as usual.
    await guard.guard(null);
    expect(calls[2]).toEqual({
      command: "window_close_guard",
      args: { guarded: false, onCloseRequested: made[2] },
    });
    made[1]?.send();
    expect(second).toHaveBeenCalledTimes(1);
    // Discard Changes: `window_close`, and an older handler is not called again.
    await guard.guard(first);
    await guard.close();
    expect(calls.at(-1)).toEqual({ command: "window_close", args: {} });
    made[3]?.send();
    expect(first).not.toHaveBeenCalled();
  });

  it("sends the calls in order and never throws when the app does not answer", async () => {
    const order: string[] = [];
    let release: () => void = () => undefined;
    const slow = new Promise<void>((resolve) => {
      release = resolve;
    });
    const invoke = vi.fn<Invoke>(async (command, args) => {
      order.push(`${command}:${String(args.guarded)}`);
      if (order.length === 1) await slow;
      if (command === "window_close") throw new Error("no ipc");
      return null;
    });
    const guard = createWindowCloseGuard(invoke, channels().open);
    const on = guard.guard(() => undefined);
    const off = guard.guard(null);
    const close = guard.close();
    release();
    await expect(Promise.all([on, off, close])).resolves.toBeDefined();
    expect(order).toEqual([
      "window_close_guard:true",
      "window_close_guard:false",
      "window_close:undefined",
    ]);
  });
});

describe("createDesktopHost", () => {
  it("reads the start-up status, and an engine that does not answer is an error", async () => {
    const ok = fakeInvoke({ startup_status: { status: "ok", dataDir: "D:/data" } });
    expect(await createDesktopHost(ok.invoke).startupStatus()).toEqual({
      status: "ok",
      dataDir: "D:/data",
    });
    const failed = fakeInvoke({
      startup_status: {
        status: "error",
        kind: "already_running",
        message: "Already open.",
        dataDir: null,
      },
    });
    expect(await createDesktopHost(failed.invoke).startupStatus()).toMatchObject({
      status: "error",
      message: "Already open.",
    });
    const silent = fakeInvoke({ startup_status: reject(new Error("no ipc")) });
    expect(await createDesktopHost(silent.invoke).startupStatus()).toMatchObject({
      status: "error",
    });
    const odd = fakeInvoke({ startup_status: 42 });
    expect((await createDesktopHost(odd.invoke).startupStatus()).status).toBe("error");
  });

  it("asks for attention with no arguments, and never throws", async () => {
    const ok = fakeInvoke({ window_request_attention: null });
    await createDesktopHost(ok.invoke).requestAttention?.();
    expect(ok.calls).toEqual([{ command: "window_request_attention", args: {} }]);
    const silent = fakeInvoke({ window_request_attention: reject(new Error("no ipc")) });
    await expect(createDesktopHost(silent.invoke).requestAttention?.()).resolves.toBeUndefined();
  });
});

describe("signatures and templates in the desktop app (D25)", () => {
  const list = {
    signatures: [],
    defaults: [{ accountId: "1", newMessages: null, replies: null }],
    dashLine: true,
    maxSignatures: 50,
    maxNameLength: 60,
    maxCharacters: 10000,
    maxPictures: 3,
    maxPictureBytes: 524288,
  };
  const templates = {
    templates: [],
    fileBytes: 0,
    maxTemplates: 200,
    maxNameLength: 80,
    maxCharacters: 50000,
    maxFiles: 5,
    maxBytes: 10485760,
    maxStorageBytes: 104857600,
  };

  it("asks the app for what is kept on this computer, with integer ids", async () => {
    const { invoke, calls } = fakeInvoke({
      mail_signatures: list,
      mail_signature_remove: reject(commandError(404, "not_found")),
      mail_signature_settings: { dashLine: false },
      mail_templates: templates,
      mail_template_file: { contentType: "application/pdf", contentBase64: "JVBERg==" },
    });
    const store = new TauriMailClient(invoke).signatureStore;
    if (!store) throw new Error("the desktop client keeps signatures");
    expect(store.keptOn).toBe("computer");
    expect((await store.list()).dashLine).toBe(true);
    await expect(store.remove("9")).rejects.toMatchObject({ status: 404 });
    await store.setDashLine(false);
    expect((await store.templates()).maxFiles).toBe(5);
    expect((await store.templateFile("3", "8")).contentType).toBe("application/pdf");
    expect(calls).toEqual([
      { command: "mail_signatures", args: {} },
      { command: "mail_signature_remove", args: { signatureId: 9 } },
      { command: "mail_signature_settings", args: { request: { dashLine: false } } },
      { command: "mail_templates", args: {} },
      { command: "mail_template_file", args: { templateId: 3, fileId: 8 } },
    ]);
  });
});
