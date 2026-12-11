// Send Later and Snooze (design/mockups/send-later-snooze.html): the store's routes and
// commands, and the fake answering as the server does (crates/wemailit-server/src/api/later.rs).

import { beforeEach, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "./fake.ts";
import { laterCommand, laterRoute, type LaterStore, quickTimes } from "./later.ts";
import { FieldsError, type SaveDraftRequestWire } from "./types.ts";

let fake: FakeServer;
let store: LaterStore;

beforeEach(async () => {
  fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  const s = fake.mail.laterStore;
  if (!s) throw new Error("no laterStore");
  store = s;
});

const draft: SaveDraftRequestWire = {
  keptAttachments: [],
  from: null,
  to: [{ name: "Bea", address: "bea@example.net" }],
  cc: [],
  bcc: [],
  subject: "Plans",
  text: "Later text",
  html: null,
  attachments: [],
  link: null,
};

describe("the Send Later and Snooze wire", () => {
  it("names the server's routes and the desktop's commands", () => {
    expect(laterRoute({ op: "sendNow", id: "7" })).toEqual({
      method: "POST",
      path: "/mail/scheduled/7/send-now",
    });
    expect(
      laterRoute({ op: "setSnoozedFolder", accountId: "a1", create: true, folderId: null }),
    ).toMatchObject({ method: "PUT", body: { create: true } });
    // Desktop ids are numbers; anything else is 0 (an unknown id, answered 404).
    expect(laterCommand({ op: "wake", id: "12" })).toEqual({
      name: "mail_snooze_wake",
      args: { snoozeId: 12 },
    });
    expect(laterCommand({ op: "keep", id: "x1" }).args).toEqual({ scheduledId: 0 });
  });

  it("offers Monday Morning and the next mornings", () => {
    const labels = quickTimes(new Date(2026, 11, 10, 20, 0)).map((q) => q.label);
    expect(labels).toEqual(["Tomorrow Morning", "Tomorrow Afternoon", "Monday Morning"]);
  });
});

describe("Send Later in the fake", () => {
  it("schedules a draft, lists it, and sends it once at its time", async () => {
    const at = fake.now + 3600;
    const { item, saved } = await store.schedule("a1", draft, at);
    expect(item).toMatchObject({ state: "waiting", sendAt: at, subject: "Plans" });
    expect(saved.folderId).toBe("f6");
    expect((await store.scheduled()).items.map((i) => i.id)).toEqual([item.id]);
    fake.now += 3601;
    fake.runScheduled();
    expect((await store.scheduled()).items).toEqual([]);
    // Sent: gone from the list, and nothing more can be done with it.
    await expect(store.sendNow(item.id)).rejects.toMatchObject({ status: 404 });
  });

  it("refuses a time too soon, with the field", async () => {
    const e = await store.schedule("a1", draft, fake.now + 30).catch((x: unknown) => x);
    expect(e).toBeInstanceOf(FieldsError);
    expect((e as FieldsError).fields[0]?.field).toBe("sendAt");
  });

  it("pauses, keeps as a draft, and is hidden when switched off", async () => {
    const { item } = await store.schedule("a1", draft, fake.now + 3600);
    expect((await store.pause(item.id)).state).toBe("paused");
    expect((await store.keepAsDraft(item.id)).state).toBe("kept");
    fake.sendWhileAway = false;
    const list = await store.scheduled();
    expect(list.pausedByAdministrator).toBe(true);
    expect(await store.isOffered()).toBe(false);
    await expect(store.schedule("a1", draft, fake.now + 3600)).rejects.toMatchObject({
      status: 403,
    });
  });
});

describe("Snooze in the fake", () => {
  it("asks for a Snoozed folder, moves the mail there, and brings it back unread", async () => {
    const page = await fake.mail.conversations("f1", { offset: 0, limit: 5 });
    const conv = page.items[0];
    if (!conv) throw new Error("no conversation");
    const before = page.items.length;
    await expect(
      store.snooze("f1", { messageIds: [], conversationIds: [conv.id] }, fake.now + 600),
    ).rejects.toMatchObject({ status: 422 });
    expect((await store.snoozedFolder("a1")).folderId).toBeNull();
    const folder = await store.createSnoozedFolder("a1");
    expect(folder.folderId).not.toBeNull();
    const r = await store.snooze(
      "f1",
      { messageIds: [], conversationIds: [conv.id] },
      fake.now + 600,
    );
    expect(r.snoozed).toHaveLength(1);
    expect((await fake.mail.conversations("f1", { offset: 0, limit: 5 })).items).toHaveLength(
      before - 1,
    );
    const woken = await store.wake(r.snoozed[0]?.id ?? "");
    expect(woken.item).toMatchObject({
      state: "woken",
      wokeBecause: "by_hand",
      backInFolderId: "f1",
    });
    const back = await fake.mail.conversations("f1", { offset: 0, limit: 5 });
    expect(back.items).toHaveLength(before);
    expect(back.items.some((c) => c.subject === conv.subject && c.unreadCount > 0)).toBe(true);
  });
});
