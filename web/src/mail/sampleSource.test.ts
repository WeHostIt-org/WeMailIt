import { describe, expect, it } from "vitest";

import { SampleMailSource } from "./sampleSource.ts";

const source = new SampleMailSource();

describe("SampleMailSource", () => {
  it("identifies itself as sample data", async () => {
    expect(source.kind).toBe("sample");
    const overview = await source.getOverview();
    expect(overview.status.state).toBe("sample");
  });

  it("lists the unified inbox newest first, across both accounts", async () => {
    const list = await source.listConversations({
      view: { kind: "unified-inbox" },
      filter: "all",
      sort: "newest",
    });
    expect(list).toHaveLength(14);
    expect(list[0]?.subject).toBe("Re: Mailcow Cutover Weekend — Final Checklist");
    expect(new Set(list.map((c) => c.accountId))).toEqual(new Set(["work", "personal"]));
    const times = list.map((c) => c.lastDate.getTime());
    expect(times).toEqual([...times].sort((a, b) => b - a));
  });

  it("derives folder counts from the conversations it lists", async () => {
    const overview = await source.getOverview();
    for (const folder of overview.folders) {
      const list = await source.listConversations({
        view: { kind: "folder", folderId: folder.id },
        filter: "unread",
        sort: "newest",
      });
      const unreadMessages = (await Promise.all(list.map((c) => source.getMessages(c.id))))
        .flat()
        .filter((m) => m.unread).length;
      expect(unreadMessages, folder.id).toBe(folder.unreadCount);
    }
  });

  it("filters and sorts", async () => {
    const view = { kind: "unified-inbox" } as const;
    const unread = await source.listConversations({ view, filter: "unread", sort: "newest" });
    expect(unread.every((c) => c.unread)).toBe(true);
    const files = await source.listConversations({ view, filter: "attachments", sort: "newest" });
    expect(files.every((c) => c.hasAttachments)).toBe(true);
    const oldest = await source.listConversations({ view, filter: "all", sort: "oldest" });
    expect(oldest[0]?.subject).toBe("Welcome to the Infrastructure Team");
  });

  it("returns a thread's messages oldest first with derived summary fields", async () => {
    const messages = await source.getMessages("cutover");
    expect(messages.map((m) => m.from.name)).toEqual([
      "Tomas Lindqvist",
      "Hiro Tanaka",
      "Tomas Lindqvist",
    ]);
    expect(messages[2]?.attachments).toHaveLength(3);
  });

  it("finds contacts, upcoming events and recent conversations", async () => {
    const address = "tomas.lindqvist@example.com";
    expect((await source.getContact(address.toUpperCase()))?.name).toBe("Tomas Lindqvist");
    expect(await source.getContact("nobody@example.com")).toBeNull();
    const agenda = await source.getAgenda(address);
    expect(agenda.map((e) => e.title)).toEqual([
      "Sprint Planning",
      "Cutover Dry Run",
      "Mailcow Cutover Window",
    ]);
    const recent = await source.getRecentConversations(address, {
      excludeId: "cutover",
      limit: 3,
    });
    expect(recent.map((c) => c.subject)).toEqual([
      "Backup Retention Policy",
      "Re: SOGo Calendar Sharing",
      "Rack Inventory Update",
    ]);
  });

  it("does not list quarantined messages (they live on the server)", async () => {
    const list = await source.listConversations({
      view: { kind: "quarantine", accountId: "work" },
      filter: "all",
      sort: "newest",
    });
    expect(list).toEqual([]);
  });
});
