/**
 * Undo of the last mail change (design/mockups/mail-actions-more.html, views 2 and 5,
 * D1 to D8, D15 and D16): from what each folder's request reported, the requests that put
 * the messages back, and the sentences the note and the strip say.
 *
 * A move is undone by moving the messages back from where they went, by the ids the
 * server reported there (`movedTo`), through the same move route. Without those ids there
 * is no Undo (D3). Nothing is ever deleted: Undo of Delete moves the mail out of Trash.
 * A read or flag change is undone message by message from what each was before
 * (`wasSeen`, `wasFlagged`); a server that does not report it (an older one) gets the
 * conversations put back as the list showed them before.
 */

import type { ActionOutcome } from "./model.ts";

/** One folder's part of a change, as the window sent it and the source answered. */
export interface ChangedGroup {
  /** The folder the conversations were in. */
  folderId: string;
  conversationIds: string[];
  /** The source's answer; null when the folder's request was refused as a whole. */
  outcome: ActionOutcome | null;
}

/** A request that undoes part of a change. */
export type UndoRequest =
  | {
      kind: "move";
      /** The folder the messages are in now. */
      from: string;
      /** The folder they came from. */
      to: string;
      messageIds: string[];
      conversationIds: string[];
    }
  | {
      kind: "flags";
      folderId: string;
      /** Absent: the conversations' messages in the folder (an older server). */
      messageIds?: string[];
      conversationIds: string[];
      change: { seen?: boolean; flagged?: boolean };
    };

/** Read and flag state of a row before a change, as the list showed it. */
export interface RowState {
  unread: boolean;
  flagged: boolean;
}

/** What Undo does, and what it says. */
export interface UndoPlan {
  kind: "move" | "flags";
  requests: UndoRequest[];
  /** The conversations the change covered, in list order (chosen again after Undo). */
  conversationIds: string[];
  /** Messages it puts back. */
  messages: number;
  /** The Undo button's spoken name after "Undo: ", e.g. "Move 3 Conversations Back To Inbox". */
  label: string;
  /** Where moved mail goes back to ("Inbox", "Their Folders"); unused for flags. */
  backTo: string;
  /** Where moved mail is until then ("Archive"); unused for flags. */
  now: string;
  /** The folder `now` names, for Open; absent when the mail went to several. */
  nowFolderId?: string;
  /** Read and flag state the rows go back to at once (flags only). */
  rows?: ReadonlyMap<string, RowState>;
  /** What the change set (flags only): read state or flag. */
  field?: "seen" | "flagged";
}

/** "1 Conversation", "3 Conversations". */
export const conversationsWord = (n: number) =>
  `${String(n)} ${n === 1 ? "Conversation" : "Conversations"}`;

/** "1 message", "3 messages". */
const messagesWord = (n: number) => `${String(n)} ${n === 1 ? "message" : "messages"}`;

const done = (o: ActionOutcome | null) => (o ? (o.results?.filter((r) => r.done) ?? null) : null);

/** Names for folders: a single one, or a phrase for several. */
function oneOrSeveral(names: string[], several: string): string {
  const unique = [...new Set(names)];
  return unique.length === 1 ? (unique[0] ?? several) : several;
}

/**
 * Undo of a move: one request per folder the mail went to and came from. Null when
 * nothing moved, or when the source did not say where every moved message went (D3).
 * `targetOf` is the folder a group's mail went to; `nameOf` a folder's name.
 */
export function planMoveUndo(
  groups: readonly ChangedGroup[],
  targetOf: (folderId: string) => string | undefined,
  nameOf: (folderId: string) => string,
): UndoPlan | null {
  const requests: UndoRequest[] = [];
  const conversationIds: string[] = [];
  let messages = 0;
  for (const g of groups) {
    if (!g.outcome) continue;
    const moved = done(g.outcome);
    // A count without per-message results: where they went is not known.
    if (moved === null) {
      if (g.outcome.done > 0) return null;
      continue;
    }
    if (moved.length === 0) continue;
    if (moved.some((r) => r.movedTo === undefined)) return null;
    const target = targetOf(g.folderId);
    if (target === undefined) return null;
    requests.push({
      kind: "move",
      from: target,
      to: g.folderId,
      messageIds: moved.map((r) => r.movedTo ?? ""),
      conversationIds: g.conversationIds,
    });
    conversationIds.push(...g.conversationIds);
    messages += moved.length;
  }
  if (requests.length === 0) return null;
  const backTo = oneOrSeveral(
    requests.map((r) => (r.kind === "move" ? nameOf(r.to) : "")),
    "Their Folders",
  );
  const targets = [...new Set(requests.map((r) => (r.kind === "move" ? r.from : "")))];
  const now = oneOrSeveral(
    targets.map((id) => nameOf(id)),
    "the folders they were moved to",
  );
  return {
    kind: "move",
    requests,
    conversationIds,
    messages,
    label: `Move ${conversationsWord(conversationIds.length)} Back To ${backTo}`,
    backTo,
    now,
    ...(targets.length === 1 && targets[0] !== undefined ? { nowFolderId: targets[0] } : {}),
  };
}

/**
 * Undo of a read or flag change: per folder, the messages that changed, grouped by what
 * each was before. Messages that already were as the change made them are left alone.
 * Without per-message states (an older server) the folder's conversations go back to how
 * the list showed them (`before`). Null when nothing changed.
 */
export function planFlagUndo(
  groups: readonly ChangedGroup[],
  change: { seen?: boolean; flagged?: boolean },
  before: ReadonlyMap<string, RowState>,
): UndoPlan | null {
  const key = change.seen !== undefined ? "seen" : change.flagged !== undefined ? "flagged" : null;
  if (key === null) return null;
  const set = key === "seen" ? change.seen : change.flagged;
  const requests: UndoRequest[] = [];
  const conversationIds: string[] = [];
  let messages = 0;
  for (const g of groups) {
    if (!g.outcome || g.outcome.done === 0) continue;
    const changed = done(g.outcome);
    const was = (r: { wasSeen?: boolean; wasFlagged?: boolean }) =>
      key === "seen" ? r.wasSeen : r.wasFlagged;
    if (changed !== null && changed.length > 0 && changed.every((r) => was(r) !== undefined)) {
      // Each message back to its own earlier state (D5).
      const back = changed.filter((r) => was(r) !== set);
      for (const value of [true, false]) {
        const ids = back.filter((r) => was(r) === value).map((r) => r.messageId);
        if (ids.length > 0)
          requests.push({
            kind: "flags",
            folderId: g.folderId,
            messageIds: ids,
            conversationIds: g.conversationIds,
            change: { [key]: value },
          });
      }
      messages += back.length;
    } else {
      // An older server: each conversation as the list showed it.
      for (const value of [true, false]) {
        const ids = g.conversationIds.filter((id) => {
          const row = before.get(id);
          if (!row) return false;
          const old = key === "seen" ? !row.unread : row.flagged;
          return old === value && old !== set;
        });
        if (ids.length > 0)
          requests.push({
            kind: "flags",
            folderId: g.folderId,
            conversationIds: ids,
            change: { [key]: value },
          });
      }
      messages += g.outcome.done;
    }
    conversationIds.push(...g.conversationIds);
  }
  if (conversationIds.length === 0) return null;
  const rows = new Map<string, RowState>();
  for (const id of conversationIds) {
    const row = before.get(id);
    if (row) rows.set(id, row);
  }
  return {
    kind: "flags",
    requests,
    conversationIds,
    messages,
    label: `Put ${conversationsWord(conversationIds.length)} Back As They Were`,
    backTo: "",
    now: "",
    rows,
    field: key,
  };
}

/** The note's first line after a move: "3 Conversations Moved To Archive." */
export const movedTitle = (n: number, to: string) => `${conversationsWord(n)} Moved To ${to}.`;

/** The note's first line after a read or flag change: "3 Conversations Marked Unread." */
export function flagTitle(n: number, change: { seen?: boolean; flagged?: boolean }): string {
  const words =
    change.seen === true
      ? "Marked Read"
      : change.seen === false
        ? "Marked Unread"
        : change.flagged === true
          ? "Flagged"
          : "Flag Removed";
  return `${conversationsWord(n)} ${words}.`;
}

/** While a move is under way: "Moving 3 Conversations To Archive…" */
export const movingTitle = (n: number, to: string) => `Moving ${conversationsWord(n)} To ${to}…`;

/** A move the server did not say where it went (D3). */
export const noUndoText = (to: string) =>
  `Undo is not possible: the mail server did not say where they went. Open ${to} to move them back.`;

/** Under Junk's note. */
export const JUNK_TEXT =
  "The mail server’s spam filter is told they are junk, where it allows that.";

/** While an Undo is under way. */
export function undoingTitle(plan: UndoPlan): string {
  return plan.kind === "move"
    ? `Moving ${conversationsWord(plan.conversationIds.length)} Back To ${plan.backTo}…`
    : `Putting ${conversationsWord(plan.conversationIds.length)} Back As They Were…`;
}

/** After an Undo that worked (shown for 4 seconds, without Undo). */
export function undoneTitle(plan: UndoPlan): string {
  return plan.kind === "move"
    ? `${conversationsWord(plan.conversationIds.length)} Moved Back To ${plan.backTo}.`
    : `${conversationsWord(plan.conversationIds.length)} Put Back As They Were.`;
}

/** An Undo refused as a whole: what the note says, and where the mail is. */
export function undoRefused(plan: UndoPlan, reason: string): { title: string; text: string } {
  const n = plan.conversationIds.length;
  const these = n === 1 ? "this conversation" : `these ${String(n)} conversations`;
  return plan.kind === "move"
    ? {
        title: `Cannot move ${these} back to ${plan.backTo}: ${reason}`,
        text: `They are in ${plan.now}.`,
      }
    : { title: `Cannot undo: ${reason}`, text: "The list shows them as they are now." };
}

/** An Undo that put back only some (D16): the strip's sentence. Nothing more is offered. */
export function undoPartlyText(plan: UndoPlan, notBack: number, reason: string): string {
  const of = `${String(notBack)} of ${messagesWord(plan.messages)}`;
  const why = reason ? `: ${reason}` : ".";
  return plan.kind === "move"
    ? `${of} could not be moved back to ${plan.backTo}${why} They are still in ${plan.now}. The list shows them as they are now.`
    : `${of} could not be put back as they were${why} The list shows them as they are now.`;
}

/** The strip's Undo after a partly done change (D15): "Undo The 5 That Moved". */
export function partlyUndoLabel(plan: UndoPlan): { text: string; label: string } {
  const verb = plan.kind === "move" ? "Moved" : "Changed";
  const text = `Undo The ${String(plan.messages)} That ${verb}`;
  return {
    text,
    label: plan.kind === "move" ? `${text}: Move Them Back To ${plan.backTo}` : text,
  };
}
