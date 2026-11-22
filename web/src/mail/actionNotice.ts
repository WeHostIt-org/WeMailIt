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
 * After a move (Archive, Delete, Junk, Not Junk, Move To) that did not move every
 * message. `to` and `from` are folder names ("Projects", "Inbox").
 */
export function moveNotice(
  outcome: ActionOutcome,
  { to, from }: { to: string; from: string },
): ActionNotice | null {
  if (!incomplete(outcome)) return null;
  const total = counted(outcome);
  const of = plural(total, "message", "messages");
  const { failed, copiedNotRemoved: copied, copiedMarkedDeleted: marked, unknown } = outcome;
  const kinds = [copied, marked, unknown, failed].filter((n) => n > 0).length;

  if (kinds === 1) {
    if (failed > 0)
      return { text: `${String(failed)} of ${of} could not be moved to ${to}. ${SHOWN_AS_NOW}` };
    if (unknown > 0)
      return {
        text: `The connection to the mail server was lost while ${String(unknown)} of ${of} were being moved to ${to}: they may still be here. The next sync shows where they are.`,
      };
    if (copied > 0)
      return {
        text:
          copied === 1
            ? `1 of ${of} was copied to ${to} but could not be removed from ${from}, so it is in both folders now. ${SHOWN_AS_NOW}`
            : `${String(copied)} of ${of} were copied to ${to} but could not be removed from ${from}, so they are in both folders now. ${SHOWN_AS_NOW}`,
      };
    return {
      text:
        marked === 1
          ? `1 of ${of} is now in both ${from} and ${to}, and the one in ${from} is still marked deleted on the mail server, so another mail program could remove it from ${from}. The copy in ${to} stays. ${SHOWN_AS_NOW}`
          : `${String(marked)} of ${of} are now in both ${from} and ${to}, and the ones in ${from} are still marked deleted on the mail server, so another mail program could remove them from ${from}. The copies in ${to} stay. ${SHOWN_AS_NOW}`,
    };
  }

  // Several kinds: one line each, in a fixed order.
  const items: string[] = [];
  const one = (n: number) => n === 1;
  if (outcome.done > 0)
    items.push(`${String(outcome.done)} ${one(outcome.done) ? "was" : "were"} moved.`);
  if (copied > 0)
    items.push(
      one(copied)
        ? `1 is in both folders: it was copied to ${to} but could not be removed from ${from}.`
        : `${String(copied)} are in both folders: they were copied to ${to} but could not be removed from ${from}.`,
    );
  if (marked > 0)
    items.push(
      one(marked)
        ? `1 is in both folders and still marked deleted in ${from}. Another mail program could remove it from ${from}; the copy in ${to} stays.`
        : `${String(marked)} are in both folders and still marked deleted in ${from}. Another mail program could remove them from ${from}; the copies in ${to} stay.`,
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
