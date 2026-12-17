import { describe, expect, it } from "vitest";

import type { ActionReportWire } from "../api/types.ts";
import {
  addOutcomes,
  flagNotice,
  joinNotices,
  moveNotice,
  refusedNotice,
  tooManyNotice,
} from "./actionNotice.ts";
import { NO_OUTCOME, type ActionOutcome } from "./model.ts";
import { SampleMailSource } from "./sampleSource.ts";
import { outcomeOf } from "./serverSource.ts";

const outcome = (o: Partial<ActionOutcome>): ActionOutcome => ({ ...NO_OUTCOME, ...o });
const where = { to: "Projects", from: "Inbox" };

// The sentences of design/mockups/mail-actions.html, view 6 "Results".
describe("action notices", () => {
  it("says nothing when every message changed", () => {
    expect(moveNotice(outcome({ done: 7 }), where)).toBeNull();
    expect(flagNotice(outcome({ done: 3 }), "marked unread")).toBeNull();
  });

  it("words copied, marked-deleted and refused moves as the mockup does", () => {
    expect(moveNotice(outcome({ done: 5, copiedNotRemoved: 2 }), where)?.text).toBe(
      "2 of 7 messages were copied to Projects but could not be removed from Inbox, so they are in both folders now. The list shows them as they are now.",
    );
    expect(moveNotice(outcome({ done: 6, copiedMarkedDeleted: 1 }), where)?.text).toBe(
      "1 of 7 messages is now in both Inbox and Projects, and the one in Inbox is still marked deleted on the mail server, so another mail program could remove it from Inbox. The copy in Projects stays. The list shows them as they are now.",
    );
    expect(refusedNotice("move", 3, "The folder is read-only.", "Projects").text).toBe(
      "Cannot move these 3 conversations to Projects: The folder is read-only.",
    );
    expect(refusedNotice("change", 1, "No connection.").text).toBe(
      "Cannot change this conversation: No connection.",
    );
    expect(flagNotice(outcome({ done: 2, failed: 1 }), "marked unread")?.text).toBe(
      "1 of 3 messages could not be marked unread. The list shows them as they are now.",
    );
  });

  it("keeps today's sentences for failed and cut-off moves", () => {
    expect(
      moveNotice(outcome({ done: 1, failed: 1 }), { to: "Archive", from: "INBOX" })?.text,
    ).toBe("1 of 2 messages could not be moved to Archive. The list shows them as they are now.");
    expect(moveNotice(outcome({ done: 1, unknown: 1 }), { to: "Trash", from: "INBOX" })?.text).toBe(
      "The connection to the mail server was lost while 1 of 2 messages were being moved to Trash: they may still be here. The next sync shows where they are.",
    );
  });

  it("lists one line per kind when there are several", () => {
    expect(
      moveNotice(
        outcome({ done: 3, copiedNotRemoved: 2, copiedMarkedDeleted: 1, unknown: 1 }),
        where,
      ),
    ).toEqual({
      text: "Not all of the 7 messages were moved to Projects:",
      items: [
        "3 were moved.",
        "2 are in both folders: they were copied to Projects but could not be removed from Inbox.",
        "1 is in both folders and still marked deleted in Inbox. Another mail program could remove it from Inbox; the copy in Projects stays.",
        "1 may still be here: the connection to the mail server was lost while it was being moved. The next sync shows where it is.",
      ],
      tail: "The list shows them as they are now.",
    });
  });

  it("names the folders each kind of outcome left copies in", () => {
    // From one folder (per kind) the sentences are the mockup's, also when the lists of
    // the two kinds differ.
    expect(
      moveNotice(outcome({ done: 5, copiedNotRemoved: 2 }), {
        to: "Projects",
        from: { copied: ["Inbox"], marked: [] },
      })?.text,
    ).toBe(
      "2 of 7 messages were copied to Projects but could not be removed from Inbox, so they are in both folders now. The list shows them as they are now.",
    );
    expect(
      moveNotice(outcome({ done: 3, copiedNotRemoved: 2, copiedMarkedDeleted: 1 }), {
        to: "Archive",
        from: { copied: ["INBOX"], marked: ["Projects"] },
      })?.items,
    ).toEqual([
      "3 were moved.",
      "2 are in both folders: they were copied to Archive but could not be removed from INBOX.",
      "1 is in both folders and still marked deleted in Projects. Another mail program could remove it from Projects; the copy in Archive stays.",
    ]);
    // From several folders.
    expect(
      moveNotice(outcome({ done: 1, copiedNotRemoved: 3 }), {
        to: "Archive",
        from: { copied: ["INBOX", "Projects", "Work"], marked: [] },
      })?.text,
    ).toBe(
      "3 of 4 messages were copied to Archive but could not be removed from INBOX, Projects and Work, so each of them is in two folders now. The list shows them as they are now.",
    );
    expect(
      moveNotice(outcome({ copiedMarkedDeleted: 2 }), {
        to: "Archive",
        from: { copied: [], marked: ["INBOX", "Projects"] },
      })?.text,
    ).toBe(
      "2 of 2 messages are now in Archive and still in INBOX and Projects, where they are still marked deleted on the mail server, so another mail program could remove them from there. The copies in Archive stay. The list shows them as they are now.",
    );
    expect(
      moveNotice(outcome({ failed: 1, copiedNotRemoved: 2, copiedMarkedDeleted: 2 }), {
        to: "Archive",
        from: { copied: ["INBOX", "Projects"], marked: ["INBOX", "Work"] },
      })?.items,
    ).toEqual([
      "2 are each in two folders: they were copied to Archive but could not be removed from INBOX and Projects.",
      "2 are each in two folders and still marked deleted in INBOX and Work. Another mail program could remove them from there; the copies in Archive stay.",
      "1 could not be moved.",
    ]);
  });

  it("adds outcomes, joins a refusal with the rest, and words the limit", () => {
    expect(addOutcomes(outcome({ done: 1, unknown: 2 }), outcome({ done: 2, failed: 1 }))).toEqual(
      outcome({ done: 3, unknown: 2, failed: 1 }),
    );
    const joined = joinNotices(
      refusedNotice("move", 1, "No connection.", "Trash"),
      null,
      moveNotice(outcome({ done: 1, failed: 1 }), { to: "Trash", from: "Inbox" }),
    );
    expect(joined).toEqual({
      text: "Cannot move this conversation to Trash: No connection.",
      items: ["1 of 2 messages could not be moved to Trash. The list shows them as they are now."],
    });
    expect(joinNotices(null, null)).toBeNull();
    expect(tooManyNotice(1000, 1240).text).toBe(
      "Choose fewer conversations: one change can cover at most 1,000 messages, and these have 1,240.",
    );
  });
});

describe("outcomeOf", () => {
  const report = (r: Partial<ActionReportWire>): ActionReportWire => ({
    folderId: "f1",
    done: 0,
    failed: 0,
    unknown: 0,
    results: [],
    ...r,
  });

  it("counts the engine's per-message outcomes, and leaves gone messages out", () => {
    const results = (
      [
        "done",
        "done",
        "gone",
        "failed",
        "copied_not_removed",
        "copied_marked_deleted",
        "unknown",
      ] as const
    ).map((o, i) => ({ messageId: `m${String(i)}`, outcome: o }));
    const counted = outcomeOf(report({ done: 2, failed: 3, unknown: 1, results }));
    expect(counted).toMatchObject({
      done: 2,
      failed: 1,
      copiedNotRemoved: 1,
      copiedMarkedDeleted: 1,
      unknown: 1,
    });
    // Per message too, for Undo: only `done` ones count as changed.
    expect(counted.results?.map((r) => r.done)).toEqual([
      true,
      true,
      false,
      false,
      false,
      false,
      false,
    ]);
  });

  it("keeps where each message went and what it was before, for Undo", () => {
    const counted = outcomeOf(
      report({
        done: 2,
        results: [
          { messageId: "m1", outcome: "done", movedToMessageId: "t1" },
          { messageId: "m2", outcome: "done", wasSeen: false, wasFlagged: true },
          // An older server: the fields are null or left out.
          { messageId: "m3", outcome: "done", movedToMessageId: null, wasSeen: null },
        ],
      }),
    );
    expect(counted.results).toEqual([
      { messageId: "m1", done: true, movedTo: "t1" },
      { messageId: "m2", done: true, wasSeen: false, wasFlagged: true },
      { messageId: "m3", done: true },
    ]);
  });

  it("falls back to the totals without per-message results", () => {
    expect(outcomeOf(report({ done: 4, failed: 1 }))).toEqual(outcome({ done: 4, failed: 1 }));
  });
});

describe("sample data moves", () => {
  it("moves to Junk, back to the Inbox and to a folder by its id", async () => {
    const source = new SampleMailSource();
    const ids = { conversationIds: ["invoice"] };
    expect(
      await source.moveConversations({ folderId: "work-inbox", ...ids }, "junk"),
    ).toMatchObject({ done: expect.any(Number) as number, failed: 0 });
    await source.moveConversations({ folderId: "work-junk", ...ids }, "inbox");
    await source.moveConversations(
      { folderId: "work-inbox", ...ids },
      { folderId: "work-projects" },
    );
    const list = await source.listConversations({
      view: { kind: "folder", folderId: "work-projects" },
      filter: "all",
      sort: "newest",
    });
    expect(list.map((c) => c.id)).toEqual(["invoice"]);
  });

  it("refuses another account's folder, the same folder and a missing role", async () => {
    const source = new SampleMailSource();
    await expect(
      source.moveConversations(
        { folderId: "work-inbox", conversationIds: ["invoice"] },
        { folderId: "personal-club" },
      ),
    ).rejects.toThrow("Messages can only be moved to a folder of their own account.");
    await expect(
      source.moveConversations(
        { folderId: "work-inbox", conversationIds: ["invoice"] },
        { folderId: "work-inbox" },
      ),
    ).rejects.toThrow("These messages are already in this folder.");
    await expect(
      source.moveConversations(
        { folderId: "personal-inbox", conversationIds: ["lunch"] },
        "archive",
      ),
    ).rejects.toThrow("This account has no Archive folder.");
  });
});
