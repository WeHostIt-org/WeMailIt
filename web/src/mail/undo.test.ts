import { describe, expect, it } from "vitest";

import { NO_OUTCOME, type ActionOutcome, type MessageResult } from "./model.ts";
import {
  flagTitle,
  movedTitle,
  movingTitle,
  noUndoText,
  partlyUndoLabel,
  planFlagUndo,
  planMoveUndo,
  undoingTitle,
  undoneTitle,
  undoPartlyText,
  undoRefused,
  type ChangedGroup,
  type RowState,
} from "./undo.ts";

const outcome = (results: MessageResult[], extra: Partial<ActionOutcome> = {}): ActionOutcome => ({
  ...NO_OUTCOME,
  done: results.filter((r) => r.done).length,
  failed: results.filter((r) => !r.done).length,
  results,
  ...extra,
});

const NAMES: Record<string, string> = {
  inbox: "Inbox",
  work: "Work",
  archive: "Archive",
  trash: "Trash",
  "acct2-trash": "Trash",
};
const nameOf = (id: string) => NAMES[id] ?? id;

describe("Undo of a move (D3, D8)", () => {
  it("moves each message back from where it went, by the id reported there", () => {
    const groups: ChangedGroup[] = [
      {
        folderId: "inbox",
        conversationIds: ["c1", "c2"],
        outcome: outcome([
          { messageId: "m1", done: true, movedTo: "t1" },
          { messageId: "m2", done: true, movedTo: "t2" },
        ]),
      },
    ];
    const plan = planMoveUndo(groups, () => "archive", nameOf);
    expect(plan).not.toBeNull();
    expect(plan?.requests).toEqual([
      {
        kind: "move",
        from: "archive",
        to: "inbox",
        messageIds: ["t1", "t2"],
        conversationIds: ["c1", "c2"],
      },
    ]);
    expect(plan?.label).toBe("Move 2 Conversations Back To Inbox");
    expect(plan?.now).toBe("Archive");
    expect(plan?.nowFolderId).toBe("archive");
    expect(plan?.messages).toBe(2);
    if (!plan) return;
    expect(undoingTitle(plan)).toBe("Moving 2 Conversations Back To Inbox…");
    expect(undoneTitle(plan)).toBe("2 Conversations Moved Back To Inbox.");
  });

  it("moves back from the folder the answer names, not the window's guess (M5)", () => {
    const plan = planMoveUndo(
      [
        {
          folderId: "inbox",
          conversationIds: ["c1"],
          outcome: outcome([{ messageId: "m1", done: true, movedTo: "t1" }], {
            targetFolderId: "new-archive",
          }),
        },
      ],
      // The window knows another Archive folder, or none.
      () => undefined,
      nameOf,
    );
    expect(plan?.requests).toEqual([
      {
        kind: "move",
        from: "new-archive",
        to: "inbox",
        messageIds: ["t1"],
        conversationIds: ["c1"],
      },
    ]);
    expect(plan?.nowFolderId).toBe("new-archive");
  });

  it("Undo of Delete takes the mail out of Trash: never a permanent delete", () => {
    const plan = planMoveUndo(
      [
        {
          folderId: "inbox",
          conversationIds: ["c1"],
          outcome: outcome([{ messageId: "m1", done: true, movedTo: "t1" }]),
        },
      ],
      () => "trash",
      nameOf,
    );
    expect(plan?.requests[0]).toMatchObject({ kind: "move", from: "trash", to: "inbox" });
    expect(plan?.label).toBe("Move 1 Conversation Back To Inbox");
    expect(JSON.stringify(plan)).not.toMatch(/delete/i);
  });

  it("only what moved goes back; copies left in both folders stay (D15)", () => {
    const plan = planMoveUndo(
      [
        {
          folderId: "inbox",
          conversationIds: ["c1"],
          outcome: {
            ...outcome([
              { messageId: "m1", done: true, movedTo: "t1" },
              { messageId: "m2", done: false },
            ]),
            failed: 0,
            copiedNotRemoved: 1,
          },
        },
      ],
      () => "work",
      nameOf,
    );
    expect(plan?.requests[0]).toMatchObject({ messageIds: ["t1"] });
    expect(plan?.messages).toBe(1);
    if (!plan) return;
    expect(partlyUndoLabel(plan)).toEqual({
      text: "Undo The 1 That Moved",
      label: "Undo The 1 That Moved: Move Them Back To Inbox",
    });
  });

  it("no Undo when the server did not say where a message went (D3)", () => {
    const plan = planMoveUndo(
      [
        {
          folderId: "inbox",
          conversationIds: ["c1"],
          outcome: outcome([
            { messageId: "m1", done: true, movedTo: "t1" },
            { messageId: "m2", done: true },
          ]),
        },
      ],
      () => "archive",
      nameOf,
    );
    expect(plan).toBeNull();
    // A count without per-message results (an older source): no Undo either.
    expect(
      planMoveUndo(
        [{ folderId: "inbox", conversationIds: ["c1"], outcome: { ...NO_OUTCOME, done: 2 } }],
        () => "archive",
        nameOf,
      ),
    ).toBeNull();
    expect(noUndoText("Archive")).toBe(
      "Undo is not possible: the mail server did not say where they went. Open Archive to move them back.",
    );
  });

  it("nothing to undo when every folder was refused", () => {
    expect(
      planMoveUndo(
        [{ folderId: "inbox", conversationIds: ["c1"], outcome: null }],
        () => "archive",
        nameOf,
      ),
    ).toBeNull();
  });

  it("several folders: one request per folder, back to their folders", () => {
    const plan = planMoveUndo(
      [
        {
          folderId: "inbox",
          conversationIds: ["c1"],
          outcome: outcome([{ messageId: "m1", done: true, movedTo: "t1" }]),
        },
        {
          folderId: "work",
          conversationIds: ["c2"],
          outcome: outcome([{ messageId: "m2", done: true, movedTo: "t2" }]),
        },
      ],
      (f) => (f === "inbox" ? "trash" : "acct2-trash"),
      nameOf,
    );
    expect(plan?.requests).toHaveLength(2);
    expect(plan?.backTo).toBe("Their Folders");
    expect(plan?.now).toBe("Trash");
    expect(plan?.nowFolderId).toBeUndefined();
    expect(plan?.label).toBe("Move 2 Conversations Back To Their Folders");
  });

  it("says what failed and where it is (D16)", () => {
    const plan = planMoveUndo(
      [
        {
          folderId: "inbox",
          conversationIds: ["c1", "c2", "c3"],
          outcome: outcome(
            [1, 2, 3, 4, 5].map((i) => ({
              messageId: `m${String(i)}`,
              done: true,
              movedTo: `t${String(i)}`,
            })),
          ),
        },
      ],
      () => "work",
      nameOf,
    );
    if (!plan) throw new Error("no plan");
    expect(undoPartlyText(plan, 2, "The mail server cannot be reached right now.")).toBe(
      "2 of 5 messages could not be moved back to Inbox: The mail server cannot be reached right now. They are still in Work. The list shows them as they are now.",
    );
    expect(undoRefused(plan, "The mail server cannot be reached right now.")).toEqual({
      title:
        "Cannot move these 3 conversations back to Inbox: The mail server cannot be reached right now.",
      text: "They are in Work.",
    });
  });
});

describe("Undo of a read or flag change (D5)", () => {
  const before = new Map<string, RowState>([
    ["c1", { unread: true, flagged: false }],
    ["c2", { unread: false, flagged: true }],
  ]);

  it("puts each message back as it was, so a half-read conversation is half read again", () => {
    const plan = planFlagUndo(
      [
        {
          folderId: "inbox",
          conversationIds: ["c1"],
          outcome: outcome([
            { messageId: "m1", done: true, wasSeen: true, wasFlagged: false },
            { messageId: "m2", done: true, wasSeen: false, wasFlagged: false },
          ]),
        },
      ],
      { seen: true },
      before,
    );
    // m1 was read already: left alone. m2 goes back to unread.
    expect(plan?.requests).toEqual([
      {
        kind: "flags",
        folderId: "inbox",
        messageIds: ["m2"],
        conversationIds: ["c1"],
        change: { seen: false },
      },
    ]);
    expect(plan?.label).toBe("Put 1 Conversation Back As They Were");
    expect(plan?.field).toBe("seen");
    expect(plan?.rows?.get("c1")).toEqual({ unread: true, flagged: false });
  });

  it("restores flags the same way, grouped by what each was", () => {
    const plan = planFlagUndo(
      [
        {
          folderId: "inbox",
          conversationIds: ["c1", "c2"],
          outcome: outcome([
            { messageId: "m1", done: true, wasSeen: true, wasFlagged: true },
            { messageId: "m2", done: true, wasSeen: true, wasFlagged: false },
            { messageId: "m3", done: true, wasSeen: true, wasFlagged: false },
          ]),
        },
      ],
      { flagged: false },
      before,
    );
    expect(plan?.requests).toEqual([
      {
        kind: "flags",
        folderId: "inbox",
        messageIds: ["m1"],
        conversationIds: ["c1", "c2"],
        change: { flagged: true },
      },
    ]);
  });

  it("a message whose earlier state is unknown is left alone; an older server gets no Undo", () => {
    // m1's earlier state was not reported (no flags from the mail server): Undo must not
    // take away a flag it did not set, so only m2 goes back.
    const plan = planFlagUndo(
      [
        {
          folderId: "inbox",
          conversationIds: ["c1"],
          outcome: outcome([
            { messageId: "m1", done: true },
            { messageId: "m2", done: true, wasSeen: true, wasFlagged: false },
          ]),
        },
      ],
      { flagged: true },
      before,
    );
    expect(plan?.requests).toEqual([
      {
        kind: "flags",
        folderId: "inbox",
        messageIds: ["m2"],
        conversationIds: ["c1"],
        change: { flagged: false },
      },
    ]);
    expect(plan?.messages).toBe(1);
    // Nothing reported at all (an older server): nothing is guessed, so no Undo.
    expect(
      planFlagUndo(
        [
          {
            folderId: "inbox",
            conversationIds: ["c1", "c2"],
            outcome: outcome([
              { messageId: "m1", done: true },
              { messageId: "m2", done: true },
            ]),
          },
        ],
        { seen: true },
        before,
      ),
    ).toBeNull();
  });

  it("no Put Back offer when every message already was as the change made it (L3)", () => {
    const groups: ChangedGroup[] = [
      {
        folderId: "inbox",
        conversationIds: ["c2"],
        outcome: outcome([{ messageId: "m3", done: true, wasSeen: true, wasFlagged: true }]),
      },
      {
        folderId: "work",
        conversationIds: ["c1"],
        outcome: outcome([{ messageId: "m1", done: true, wasSeen: false, wasFlagged: false }]),
      },
    ];
    expect(planFlagUndo(groups.slice(0, 1), { seen: true }, before)).toBeNull();
    // Only the folder with something to put back is in the plan, counted in messages.
    const plan = planFlagUndo(groups, { seen: true }, before);
    expect(plan?.conversationIds).toEqual(["c1"]);
    expect(plan?.messages).toBe(1);
    expect(plan?.label).toBe("Put 1 Conversation Back As They Were");
    expect([...(plan?.rows?.keys() ?? [])]).toEqual(["c1"]);
  });

  it("nothing to undo when the change was refused", () => {
    expect(
      planFlagUndo(
        [{ folderId: "inbox", conversationIds: ["c1"], outcome: null }],
        { seen: true },
        before,
      ),
    ).toBeNull();
  });

  it("says what changed in the window's words", () => {
    expect(flagTitle(3, { seen: false })).toBe("3 Conversations Marked Unread.");
    expect(flagTitle(1, { seen: true })).toBe("1 Conversation Marked Read.");
    expect(flagTitle(2, { flagged: true })).toBe("2 Conversations Flagged.");
    expect(flagTitle(2, { flagged: false })).toBe("2 Conversations Flag Removed.");
    expect(movedTitle(3, "Archive")).toBe("3 Conversations Moved To Archive.");
    expect(movingTitle(3, "Projects / Harbor Migration")).toBe(
      "Moving 3 Conversations To Projects / Harbor Migration…",
    );
  });
});
