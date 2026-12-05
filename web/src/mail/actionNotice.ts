/**
 * What the window says after a mail action (design/mockups/mail-actions.html, view 6
 * "Results"): nothing when everything worked; otherwise one sentence per kind of
 * outcome, counted in messages. Messages that were already gone from the mail server
 * are not counted or mentioned.
 */

import type { ActionOutcome } from "./model.ts";

/** The strip under the reading pane's toolbar: a sentence, or a lead with a list. */
export interface ActionNotice {
  text: string;
  /** One line per kind of outcome, when there are several. */
  items?: string[];
  /** After the list. */
  tail?: string;
  /**
   * A partly done change that can be undone (D15): the button's text ("Undo The 5 That
   * Moved") and its spoken name.
   */
  undo?: { text: string; label: string };
}

const plural = (n: number, one: string, many: string) => `${String(n)} ${n === 1 ? one : many}`;

/** Every message the outcome counts (`gone` ones are in none of its counts). */
export const counted = (o: ActionOutcome) =>
  o.done + o.failed + o.copiedNotRemoved + o.copiedMarkedDeleted + o.unknown;

/** Whether an action left messages that did not change, or may not have. */
export const incomplete = (o: ActionOutcome) => counted(o) > o.done;

/** Two outcomes added up (several folders in one action). */
export function addOutcomes(a: ActionOutcome, b: ActionOutcome): ActionOutcome {
  return {
    done: a.done + b.done,
    failed: a.failed + b.failed,
    copiedNotRemoved: a.copiedNotRemoved + b.copiedNotRemoved,
    copiedMarkedDeleted: a.copiedMarkedDeleted + b.copiedMarkedDeleted,
    unknown: a.unknown + b.unknown,
    ...(a.results || b.results ? { results: [...(a.results ?? []), ...(b.results ?? [])] } : {}),
  };
}

const SHOWN_AS_NOW = "The list shows them as they are now.";

/**
 * After a flag change (Mark Read or Unread, Flag) that did not change every message.
 * `what` completes "could not be …", for example "marked unread".
 */
export function flagNotice(outcome: ActionOutcome, what: string): ActionNotice | null {
  if (!incomplete(outcome)) return null;
  const of = plural(counted(outcome), "message", "messages");
  const failed = counted(outcome) - outcome.done - outcome.unknown;
  if (outcome.unknown === 0)
    return { text: `${String(failed)} of ${of} could not be ${what}. ${SHOWN_AS_NOW}` };
  const rest = failed > 0 ? ` ${String(failed)} could not be ${what} at all.` : "";
  return {
    text: `The connection to the mail server was lost while ${String(outcome.unknown)} of ${of} were being ${what}: they may still be here.${rest} The next sync shows where they are.`,
  };
}

/**
 * The folders a move left copies in, by kind of outcome: the copied-but-not-removed ones
 * and the still-marked-deleted ones can come from different folders (a search, All
 * Inboxes).
 */
export interface MoveSources {
  copied: readonly string[];
  marked: readonly string[];
}

/** "Inbox", "Inbox and Projects", "Inbox, Projects and Work". */
function nameList(names: readonly string[]): string {
  const unique = [...new Set(names)];
  if (unique.length === 0) return "this folder";
  if (unique.length === 1) return unique[0] ?? "";
  return `${unique.slice(0, -1).join(", ")} and ${unique[unique.length - 1] ?? ""}`;
}

/**
 * After a move (Archive, Delete, Junk, Not Junk, Move To) that did not move every
 * message. `to` is a folder name ("Projects"); `from` the folder the messages came from
 * ("Inbox"), or the folders per kind of outcome when they came from several.
 */
export function moveNotice(
  outcome: ActionOutcome,
  { to, from }: { to: string; from: string | MoveSources },
): ActionNotice | null {
  if (!incomplete(outcome)) return null;
  const total = counted(outcome);
  const of = plural(total, "message", "messages");
  const { failed, copiedNotRemoved: copied, copiedMarkedDeleted: marked, unknown } = outcome;
  const kinds = [copied, marked, unknown, failed].filter((n) => n > 0).length;
  const sources: MoveSources = typeof from === "string" ? { copied: [from], marked: [from] } : from;
  const copiedFrom = nameList(sources.copied);
  const markedFrom = nameList(sources.marked);
  // Copies left in two folders or more (one message is always in one folder).
  const severalCopied = new Set(sources.copied).size > 1;
  const severalMarked = new Set(sources.marked).size > 1;

  if (kinds === 1) {
    if (failed > 0)
      return { text: `${String(failed)} of ${of} could not be moved to ${to}. ${SHOWN_AS_NOW}` };
    if (unknown > 0)
      return {
        text: `The connection to the mail server was lost while ${String(unknown)} of ${of} were being moved to ${to}: they may still be here. The next sync shows where they are.`,
      };
    if (copied > 0)
      return {
        text: severalCopied
          ? `${String(copied)} of ${of} were copied to ${to} but could not be removed from ${copiedFrom}, so each of them is in two folders now. ${SHOWN_AS_NOW}`
          : copied === 1
            ? `1 of ${of} was copied to ${to} but could not be removed from ${copiedFrom}, so it is in both folders now. ${SHOWN_AS_NOW}`
            : `${String(copied)} of ${of} were copied to ${to} but could not be removed from ${copiedFrom}, so they are in both folders now. ${SHOWN_AS_NOW}`,
      };
    return {
      text: severalMarked
        ? `${String(marked)} of ${of} are now in ${to} and still in ${markedFrom}, where they are still marked deleted on the mail server, so another mail program could remove them from there. The copies in ${to} stay. ${SHOWN_AS_NOW}`
        : marked === 1
          ? `1 of ${of} is now in both ${markedFrom} and ${to}, and the one in ${markedFrom} is still marked deleted on the mail server, so another mail program could remove it from ${markedFrom}. The copy in ${to} stays. ${SHOWN_AS_NOW}`
          : `${String(marked)} of ${of} are now in both ${markedFrom} and ${to}, and the ones in ${markedFrom} are still marked deleted on the mail server, so another mail program could remove them from ${markedFrom}. The copies in ${to} stay. ${SHOWN_AS_NOW}`,
    };
  }

  // Several kinds: one line each, in a fixed order.
  const items: string[] = [];
  const one = (n: number) => n === 1;
  if (outcome.done > 0)
    items.push(`${String(outcome.done)} ${one(outcome.done) ? "was" : "were"} moved.`);
  if (copied > 0)
    items.push(
      severalCopied
        ? `${String(copied)} are each in two folders: they were copied to ${to} but could not be removed from ${copiedFrom}.`
        : one(copied)
          ? `1 is in both folders: it was copied to ${to} but could not be removed from ${copiedFrom}.`
          : `${String(copied)} are in both folders: they were copied to ${to} but could not be removed from ${copiedFrom}.`,
    );
  if (marked > 0)
    items.push(
      severalMarked
        ? `${String(marked)} are each in two folders and still marked deleted in ${markedFrom}. Another mail program could remove them from there; the copies in ${to} stay.`
        : one(marked)
          ? `1 is in both folders and still marked deleted in ${markedFrom}. Another mail program could remove it from ${markedFrom}; the copy in ${to} stays.`
          : `${String(marked)} are in both folders and still marked deleted in ${markedFrom}. Another mail program could remove them from ${markedFrom}; the copies in ${to} stay.`,
    );
  if (unknown > 0)
    items.push(
      one(unknown)
        ? "1 may still be here: the connection to the mail server was lost while it was being moved. The next sync shows where it is."
        : `${String(unknown)} may still be here: the connection to the mail server was lost while they were being moved. The next sync shows where they are.`,
    );
  if (failed > 0) items.push(`${String(failed)} could not be moved.`);
  return {
    text: `Not all of the ${String(total)} messages were moved to ${to}:`,
    items,
    tail: SHOWN_AS_NOW,
  };
}

/** "this conversation" or "these 3 conversations". */
export const theseConversations = (n: number) =>
  n === 1 ? "this conversation" : `these ${String(n)} conversations`;

/** A whole action the mail server refused or that could not be sent. */
export function refusedNotice(
  verb: "move" | "change",
  conversations: number,
  reason: string,
  to?: string,
): ActionNotice {
  const where = verb === "move" && to !== undefined ? ` to ${to}` : "";
  const word = verb === "move" ? "Cannot move" : "Cannot change";
  return { text: `${word} ${theseConversations(conversations)}${where}: ${reason}` };
}

/** A tag change refused as a whole: "Cannot add Finance to these 3 conversations: …" */
export function tagRefusedNotice(
  name: string,
  add: boolean,
  conversations: number,
  reason: string,
): ActionNotice {
  const verb = add ? `Cannot add ${name} to` : `Cannot take ${name} off`;
  return { text: `${verb} ${theseConversations(conversations)}: ${reason}` };
}

/** Joins a refusal of some folders with the outcome of the others. */
export function joinNotices(...notices: (ActionNotice | null)[]): ActionNotice | null {
  const shown = notices.filter((n): n is ActionNotice => n !== null);
  const [first, ...rest] = shown;
  if (!first) return null;
  if (rest.length === 0) return first;
  // The refusal comes first as the lead; each further notice becomes a line of its own.
  const items = [
    ...(first.items ?? []),
    ...rest.flatMap((n) => [n.text, ...(n.items ?? []), ...(n.tail ? [n.tail] : [])]),
  ];
  return { text: first.text, items, ...(first.tail ? { tail: first.tail } : {}) };
}

const NUMBER = new Intl.NumberFormat("en-US");

/** More messages chosen than one change may cover: nothing is sent. */
export function tooManyNotice(limit: number, messages: number): ActionNotice {
  return {
    text: `Choose fewer conversations: one change can cover at most ${NUMBER.format(limit)} messages, and these have ${NUMBER.format(messages)}.`,
  };
}
