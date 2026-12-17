// Drafts saved on the server, round one: the fake answers as the server does
// (crates/wemailit-server/src/api/drafts.rs), field problems first, then the missing
// Drafts folder, then the saved copy, so the web client meets the server's answers.

import { beforeEach, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "./fake.ts";
import type { MailClient, SaveDraftRequestWire, SaveDraftResult } from "./types.ts";

const OWNER = FAKE_MAILBOX.email;

let fake: FakeServer;
let mail: MailClient;

async function start(options: { noDraftsFolder?: boolean } = {}) {
  fake = new FakeServer({ start: "signedOut" });
  fake.noDraftsFolder = options.noDraftsFolder ?? false;
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  mail = fake.mail;
}

beforeEach(async () => {
  await start();
});

const request = (change: Partial<SaveDraftRequestWire> = {}): SaveDraftRequestWire => ({
  keptAttachments: [],
  from: null,
  to: [{ name: "Bea", address: "bea@example.net" }],
  cc: [],
  bcc: [],
  subject: "Plans",
  text: "Draft text",
  html: null,
  attachments: [],
  link: null,
  ...change,
});

const save = (change: Partial<SaveDraftRequestWire> = {}, account = "a1") => {
  if (!mail.saveDraft) throw new Error("no saveDraft");
  return mail.saveDraft(account, request(change));
};

function savedOf(result: SaveDraftResult) {
  if (result.kind !== "saved") throw new Error(`not saved: ${result.kind}`);
  return result.saved;
}

const fieldsOf = (result: SaveDraftResult) =>
  result.kind === "invalid" ? result.fields.map((f) => `${f.field}:${f.code}`) : result.kind;

describe("saving a draft in the fake", () => {
  it("stores a new draft in Drafts, then replaces it", async () => {
    const first = savedOf(await save());
    expect(first).toMatchObject({ folderId: "f6", oldCopy: "none", revision: 1 });
    expect(first.draftId).toMatch(/^[0-9a-f]{32}$/);
    const second = savedOf(
      await save({ draftId: first.draftId, savedCopyId: first.messageId, text: "Changed" }),
    );
    // The fake has no IMAP REPLACE: the old copy is removed after the new one is stored.
    expect(second.oldCopy).toBe("removed");
    expect(second.draftId).toBe(first.draftId);
    const stored = [...fake.savedDrafts(OWNER).values()];
    expect(stored.map((d) => d.text)).toEqual(["Changed"]);
  });

  it("refuses a line break in an address or a name (header injection)", async () => {
    expect(
      fieldsOf(await save({ to: [{ address: "bea@example.net\r\nBcc: spy@x.org" }] })),
    ).toEqual(["to[0].address:invalid"]);
    expect(
      fieldsOf(await save({ cc: [{ name: "Bea\nBcc: spy@x.org", address: "bea@example.net" }] })),
    ).toEqual(["cc[0].name:invalid"]);
    expect(fake.savedDrafts(OWNER).size).toBe(0);
  });

  it("stores a script in the HTML as data, and the opened draft keeps it out of the page", async () => {
    const saved = savedOf(await save({ html: '<p>Hi</p><script>alert("x")</script>', text: "Hi" }));
    if (!mail.openDraft) throw new Error("no openDraft");
    const opened = await mail.openDraft(saved.messageId);
    // The server never runs it; the composer reads it only through its allow-list.
    expect(opened.html).toContain("<p>Hi</p>");
    expect(opened.editable).toBe(true);
  });

  it("checks the saved copy and its files", async () => {
    // A saved copy that is not found is no predecessor: saved all the same, nothing
    // removed, with a note; with files kept from it, refused by place.
    expect(savedOf(await save({ savedCopyId: "m-nope" }))).toMatchObject({
      note: "removed_elsewhere",
      oldCopy: "none",
    });
    expect(fieldsOf(await save({ savedCopyId: "m-nope", keptAttachments: [0] }))).toEqual([
      "savedCopyId:not_found",
      "keptAttachments[0]:kept_file_missing",
    ]);
    // Files to keep need a saved copy, once each.
    expect(fieldsOf(await save({ keptAttachments: [0] }))).toEqual(["keptAttachments:not_allowed"]);
    const first = savedOf(
      await save({
        attachments: [{ filename: "a.txt", contentType: "text/plain", contentBase64: "YWJj" }],
      }),
    );
    expect(first.attachments).toHaveLength(1);
    expect(fieldsOf(await save({ savedCopyId: first.messageId, keptAttachments: [0, 0] }))).toEqual(
      ["keptAttachments[1]:duplicate"],
    );
    expect(fieldsOf(await save({ savedCopyId: first.messageId, keptAttachments: [0, 5] }))).toEqual(
      ["keptAttachments[1]:kept_file_missing"],
    );
  });

  it("removes only the copy a save continues: two tabs never lose the newest text", async () => {
    const one = savedOf(await save({ text: "one" }));
    const fromA = savedOf(
      await save({ draftId: one.draftId, savedCopyId: one.messageId, text: "two from a" }),
    );
    expect(fromA.oldCopy).toBe("removed");
    // The other tab saves from the same copy, now gone: A's copy stays.
    const fromB = savedOf(
      await save({ draftId: one.draftId, savedCopyId: one.messageId, text: "two from b" }),
    );
    expect(fromB).toMatchObject({
      note: "newer_copy_elsewhere",
      otherCopyId: fromA.messageId,
      oldCopy: "none",
    });
    expect(fromB.draftId).not.toBe(one.draftId);
    const texts = [...fake.savedDrafts(OWNER).values()].map((d) => d.text).sort();
    expect(texts).toEqual(["two from a", "two from b"]);
  });

  it("paces a large draft's automatic saves with the real wait, never a manual one", async () => {
    // Six files of about 1 MB: over 5 MB in all (kept in small parts for the fake's checks).
    const part = "A".repeat(1_400_000);
    const big = {
      attachments: Array.from({ length: 6 }, (_, i) => ({
        filename: `part${String(i)}.bin`,
        contentType: "application/octet-stream",
        contentBase64: part,
      })),
    };
    fake.limits = {
      ...fake.limits,
      maxAttachmentBytes: 20_000_000,
      maxMessageBytes: 30_000_000,
      maxRequestBytes: 40_000_000,
    };
    const first = savedOf(await save(big));
    const again = await save({ ...big, draftId: first.draftId, savedCopyId: first.messageId });
    expect(again).toMatchObject({ kind: "busy", throttled: false });
    expect(again.kind === "busy" ? again.retryAfterSeconds : 0).toBeGreaterThan(100);
    // A new large draft is paced by its account.
    expect((await save(big)).kind).toBe("busy");
    expect(
      (await save({ ...big, draftId: first.draftId, savedCopyId: first.messageId, manual: true }))
        .kind,
    ).toBe("saved");
    expect(fake.draftManualSaves.at(-1)).toBe(true);
  });

  it("offers a plain folder for drafts and refuses every other special use", async () => {
    fake = new FakeServer({ start: "signedOut" });
    fake.plainFolder = true;
    await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await fake.mail.syncAccount("a1");
    mail = fake.mail;
    if (!mail.setDraftsFolder) throw new Error("no drafts folder");
    const folders = await mail.folders("a1");
    for (const role of ["inbox", "sent", "archive", "trash", "junk"]) {
      const id = folders.find((f) => f.role === role)?.id ?? "";
      await expect(
        mail.setDraftsFolder("a1", { action: "choose", folderId: id }),
      ).rejects.toBeDefined();
    }
    const notes = folders.find((f) => f.name === "Notes");
    expect(notes?.role ?? null).toBeNull();
    const chosen = await mail.setDraftsFolder("a1", {
      action: "choose",
      folderId: notes?.id ?? "",
    });
    expect(chosen).toMatchObject({ chosen: true, folder: { name: "Notes" } });
    expect(savedOf(await save()).folderId).toBe(notes?.id);
  });

  it("asks for a Drafts folder before saving, and creates one only when asked", async () => {
    await start({ noDraftsFolder: true });
    expect((await save()).kind).toBe("folderMissing");
    if (!mail.draftsFolder || !mail.setDraftsFolder) throw new Error("no drafts folder");
    expect((await mail.draftsFolder("a1")).folder).toBeNull();
    // Trash cannot be the Drafts folder.
    const folders = await mail.folders("a1");
    const trash = folders.find((f) => f.role === "trash");
    await expect(
      mail.setDraftsFolder("a1", { action: "choose", folderId: trash?.id ?? "" }),
    ).rejects.toBeDefined();
    const made = await mail.setDraftsFolder("a1", { action: "create" });
    expect(made.folder?.name).toBe("Drafts");
    expect((await save()).kind).toBe("saved");
  });

  it("says a copy changed elsewhere is kept, and saves this one as another", async () => {
    const first = savedOf(await save());
    fake.changeDraftElsewhere(OWNER, first.messageId);
    const second = savedOf(await save({ draftId: first.draftId, savedCopyId: first.messageId }));
    expect(second).toMatchObject({ note: "newer_copy_elsewhere", oldCopy: "kept" });
    expect(second.draftId).not.toBe(first.draftId);
    expect(fake.savedDrafts(OWNER).size).toBe(2);
  });

  it("answers the knobs: full, busy, throttled, a lost connection", async () => {
    fake.nextDraftSaves.push("full", "busy", "throttled", "network");
    expect((await save()).kind).toBe("mailboxFull");
    expect(await save()).toMatchObject({ kind: "busy", throttled: false });
    expect(await save()).toMatchObject({ kind: "busy", throttled: true });
    expect((await save()).kind).toBe("network");
    expect((await save()).kind).toBe("saved");
  });

  it("answers another person's account and message as not found", async () => {
    expect(await save({}, "a999")).toMatchObject({ kind: "failed", status: 404 });
    if (!mail.openDraft) throw new Error("no openDraft");
    await expect(mail.openDraft("m-draft-999")).rejects.toMatchObject({ status: 404 });
    // A message that is not in Drafts is not a draft to open.
    await expect(mail.openDraft("m1")).rejects.toMatchObject({ status: 404 });
  });
});

describe("sending a saved draft in the fake", () => {
  const sendBody = (messageId: string, draftId: string | null, keptAttachments: number[] = []) => ({
    idempotencyKey: `press-${messageId}-${String(keptAttachments.length)}`,
    to: [{ address: "bea@example.net" }],
    cc: [],
    bcc: [],
    subject: "Plans",
    text: "Final",
    attachments: [],
    link: null,
    draft: { messageId, draftId, keptAttachments },
  });

  it("removes the draft from Drafts once the Sent copy is saved", async () => {
    const saved = savedOf(await save());
    const result = await mail.send("a1", sendBody(saved.messageId, saved.draftId));
    expect(result).toMatchObject({ kind: "sent", sentCopy: { draftRemoval: "removed" } });
    expect(fake.savedDrafts(OWNER).size).toBe(0);
  });

  it("keeps the draft when the Sent copy failed, and tags it in the Drafts list", async () => {
    const kept = savedOf(await save());
    fake.sentCopyMode = "failed";
    expect(await mail.send("a1", sendBody(kept.messageId, kept.draftId))).toMatchObject({
      kind: "sent",
      sentCopy: { status: "failed", draftRemoval: "kept_here" },
    });
    fake.sentCopyMode = "saved";
    fake.draftRemovalTrouble = true;
    const later = savedOf(await save({ text: "Another" }));
    expect(await mail.send("a1", sendBody(later.messageId, later.draftId))).toMatchObject({
      sentCopy: { draftRemoval: "removing" },
    });
    const rows = (await mail.conversations("f6", { offset: 0, limit: 50 })).items;
    const tag = (id: string) => rows.find((r) => r.draft?.messageId === id)?.draft?.sent;
    expect(tag(kept.messageId)).toBe("kept_here");
    expect(tag(later.messageId)).toBe("removing");
  });

  it("refuses kept files the saved draft no longer has, by place", async () => {
    const saved = savedOf(
      await save({
        attachments: [{ filename: "a.txt", contentType: "text/plain", contentBase64: "YWJj" }],
      }),
    );
    const result = await mail.send("a1", sendBody(saved.messageId, saved.draftId, [0, 3]));
    expect(
      result.kind === "invalid" ? result.fields.map((f) => `${f.field}:${f.code}`) : result.kind,
    ).toEqual(["draft.keptAttachments[1]:kept_file_missing"]);
    expect(fake.transmitted).toHaveLength(0);
  });

  it("refuses a draft that is gone and kept files listed twice", async () => {
    const result = await mail.send("a1", sendBody("m-draft-404", null));
    expect(result).toMatchObject({ kind: "invalid" });
    expect(result.kind === "invalid" ? result.fields[0]?.field : null).toBe("draft.messageId");
    const saved = savedOf(
      await save({
        attachments: [{ filename: "a.txt", contentType: "text/plain", contentBase64: "YWJj" }],
      }),
    );
    const twice = await mail.send("a1", sendBody(saved.messageId, saved.draftId, [0, 0]));
    expect(twice.kind === "invalid" ? twice.fields[0]?.field : twice.kind).toBe(
      "draft.keptAttachments[1]",
    );
    // Nothing went out, and the draft is still there.
    expect(fake.transmitted).toHaveLength(0);
    expect(fake.savedDrafts(OWNER).size).toBe(1);
  });

  it("names the draft by its copy and its draft id, as the engine", async () => {
    const saved = savedOf(await save({ text: "one" }));
    const other = savedOf(await save({ text: "another" }));
    for (const wrong of [other.draftId, null]) {
      const result = await mail.send("a1", sendBody(saved.messageId, wrong));
      expect(
        result.kind === "invalid" ? result.fields.map((f) => `${f.field}:${f.code}`) : result.kind,
      ).toEqual(["draft.messageId:not_found"]);
    }
    // Leaving the id out is a malformed request.
    const full = sendBody(saved.messageId, saved.draftId).draft;
    const noId = { messageId: full.messageId, keptAttachments: full.keptAttachments };
    const missing = await fake.mail.send("a1", {
      ...sendBody(saved.messageId, saved.draftId),
      draft: noId as never,
    });
    expect(missing.kind).not.toBe("sent");
    expect(fake.transmitted).toHaveLength(0);
    expect(fake.savedDrafts(OWNER).size).toBe(2);
    expect(await mail.send("a1", sendBody(saved.messageId, saved.draftId))).toMatchObject({
      kind: "sent",
      sentCopy: { draftRemoval: "removed" },
    });
    expect([...fake.savedDrafts(OWNER).values()].map((d) => d.text)).toEqual(["another"]);
  });
});

describe("the fake keeps step with the engine", () => {
  it("treats a saved copy of another draft id as gone: nothing removed, files refused", async () => {
    const mine = savedOf(await save({ text: "mine" }));
    const theirs = savedOf(
      await save({
        text: "theirs",
        attachments: [{ filename: "a.txt", contentType: "text/plain", contentBase64: "YWJj" }],
      }),
    );
    const next = savedOf(
      await save({ draftId: mine.draftId, savedCopyId: theirs.messageId, text: "mine, again" }),
    );
    expect(next).toMatchObject({ note: "newer_copy_elsewhere", oldCopy: "none" });
    expect(fake.savedDrafts(OWNER).size).toBe(3);
    expect(
      fieldsOf(
        await save({ draftId: next.draftId, savedCopyId: theirs.messageId, keptAttachments: [0] }),
      ),
    ).toEqual(["savedCopyId:not_found", "keptAttachments[0]:kept_file_missing"]);
  });

  it("keeps a copy rewritten in place, under the same draft id", async () => {
    const first = savedOf(await save({ text: "one" }));
    fake.rewriteDraftElsewhere(OWNER, first.messageId);
    const second = savedOf(
      await save({ draftId: first.draftId, savedCopyId: first.messageId, text: "two" }),
    );
    expect(second).toMatchObject({
      note: "newer_copy_elsewhere",
      otherCopyId: null,
      oldCopy: "kept",
      draftId: first.draftId,
    });
    expect(fake.savedDrafts(OWNER).size).toBe(2);
  });

  it("answers an old copy still being removed, or kept, and lists it no more", async () => {
    const first = savedOf(await save({ text: "one" }));
    fake.draftOldCopy = "pending";
    const second = savedOf(
      await save({ draftId: first.draftId, savedCopyId: first.messageId, text: "two" }),
    );
    expect(second).toMatchObject({ oldCopy: "pending", note: null, draftId: first.draftId });
    fake.draftOldCopy = "kept";
    const third = savedOf(
      await save({ draftId: first.draftId, savedCopyId: second.messageId, text: "three" }),
    );
    expect(third).toMatchObject({ oldCopy: "kept", note: null });
    const listed = (await mail.conversations("f6", { offset: 0, limit: 50 })).items.map(
      (r) => r.draft?.messageId,
    );
    expect(listed).toContain(third.messageId);
    expect(listed).not.toContain(first.messageId);
    expect(listed).not.toContain(second.messageId);
  });

  it("paces manual saves of a large draft to one every 10 seconds", async () => {
    const part = "A".repeat(1_400_000);
    const big = {
      attachments: Array.from({ length: 6 }, (_, i) => ({
        filename: `part${String(i)}.bin`,
        contentType: "application/octet-stream",
        contentBase64: part,
      })),
    };
    fake.limits = {
      ...fake.limits,
      maxAttachmentBytes: 20_000_000,
      maxMessageBytes: 30_000_000,
      maxRequestBytes: 40_000_000,
    };
    const first = savedOf(await save({ ...big, manual: true }));
    const again = await save({
      ...big,
      draftId: first.draftId,
      savedCopyId: first.messageId,
      manual: true,
    });
    expect(again).toMatchObject({ kind: "busy", throttled: false });
    const wait = again.kind === "busy" ? again.retryAfterSeconds : 0;
    expect(wait).toBeGreaterThan(0);
    expect(wait).toBeLessThanOrEqual(10);
    // A small draft saved by hand is never held back.
    expect(
      (await save({ draftId: first.draftId, savedCopyId: first.messageId, manual: true })).kind,
    ).toBe("saved");
  });
});

describe("round two in the fake: the server's order of checks", () => {
  it("looks the copy up before the body of a choice or a Save To Sent", async () => {
    if (!mail.chooseDraftCopy || !mail.saveDraftToSent) throw new Error("no round two");
    const first = savedOf(await save());
    const bad = { draftId: first.draftId, otherCopyId: "m-other", keep: "neither" as "mine" };
    // An unknown copy is not found whatever the body; a known one is told about its body.
    await expect(mail.chooseDraftCopy("m-missing", bad)).rejects.toMatchObject({ status: 404 });
    await expect(mail.chooseDraftCopy(first.messageId, bad)).rejects.toMatchObject({
      status: 400,
    });
    expect(await mail.saveDraftToSent("m-missing", "bad key")).toMatchObject({ status: 404 });
    expect(await mail.saveDraftToSent(first.messageId, "bad key")).toMatchObject({
      status: 422,
    });
  });

  it("a choice in an account with no Drafts folder answers 409 drafts_folder_missing", async () => {
    await start({ noDraftsFolder: true });
    if (!mail.chooseDraftCopy) throw new Error("no round two");
    // One of the person's own messages (the lookup runs first), in an account with no Drafts.
    const inbox = (await mail.folders("a1")).find((f) => f.role === "inbox");
    if (!inbox) throw new Error("no inbox");
    const [summary] = (await mail.conversations(inbox.id, { offset: 0, limit: 1 })).items;
    if (!summary) throw new Error("no conversation");
    const [message] = (await mail.conversation(summary.id)).messages;
    if (!message) throw new Error("no message");
    await expect(
      mail.chooseDraftCopy(message.id, {
        draftId: "0".repeat(32),
        otherCopyId: "m-other",
        keep: "mine",
      }),
    ).rejects.toMatchObject({ status: 409, code: "drafts_folder_missing" });
    expect(fake.trashedDrafts(OWNER).size).toBe(0);
  });
});
