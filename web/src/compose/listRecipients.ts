/**
 * Round three: the members of a list (or several chosen contacts and lists) added to a
 * message. One rule everywhere (a list picked in To, Cc or Bcc, New Message To List, New
 * Message To All): an address already on the message (in any field) is not added again,
 * the sender's own address is not added from a list, and nothing is added past the
 * message's recipient limit. The announcement counts what was really added and says
 * what was left out and why.
 */

import { ApiError, type RecipientsWire } from "../api/types.ts";
import { type Recipient, sameAddress } from "./addresses.ts";

/** What adding members did. */
export interface Merged {
  /** The field's recipients afterwards. */
  next: Recipient[];
  added: number;
  /** Already on the message (this field or another one). */
  present: number;
  /** The person's own address. */
  mine: number;
  /** Past the message's recipient limit. */
  overLimit: number;
}

/** What adding did, without the recipients. */
export type MergeCounts = Omit<Merged, "next">;

export interface MergeRules {
  /** Already in another field of the message. */
  present: (address: string) => boolean;
  /** One of the person's own addresses. */
  mine: (address: string) => boolean;
  /** How many more recipients the message may have (Infinity: not known). */
  room: number;
}

/** Adds `more` after `current` by the rules above; `current` itself is never changed. */
export function mergeMembers(current: Recipient[], more: Recipient[], rules: MergeRules): Merged {
  const next = [...current];
  const out = { added: 0, present: 0, mine: 0, overLimit: 0 };
  let left = rules.room;
  for (const r of more) {
    if (rules.mine(r.address)) out.mine += 1;
    else if (
      rules.present(r.address) ||
      next.some((x) => !x.bad && sameAddress(x.address, r.address))
    )
      out.present += 1;
    else if (left <= 0) out.overLimit += 1;
    else {
      next.push(r);
      left -= 1;
      out.added += 1;
    }
  }
  return { next, ...out };
}

/** The server's recipients as the composer's. */
export const recipientsOf = (r: RecipientsWire): Recipient[] =>
  r.recipients.map((x) => (x.name ? { name: x.name, address: x.address } : { address: x.address }));

const count = (n: number, one: string, many: string) => `${String(n)} ${n === 1 ? one : many}`;

/** "a", "a and b", "a, b and c". */
function listed(parts: string[]): string {
  if (parts.length <= 1) return parts.join("");
  return `${parts.slice(0, -1).join(", ")} and ${parts[parts.length - 1] ?? ""}`;
}

/** What the merge left out (`present`, `mine`, `overLimit`) and what the server did. */
export interface LeftOut {
  present: number;
  mine: number;
  overLimit: number;
  withoutAddress: number;
  notFound: number;
  /** Members that are lists themselves: never opened. */
  nested: number;
  /** Members past the 1,000 read per list: not read. */
  more: number;
  /** The request stopped early: the contacts and lists chosen after that point were not used. */
  truncated: boolean;
}

/** The reasons something was left out, in a sentence's words ("2 already on the message"). */
export function leftOutParts(l: LeftOut): string[] {
  return [
    l.present > 0 ? `${String(l.present)} already on the message` : "",
    l.mine === 1 ? "your own address" : l.mine > 1 ? `${String(l.mine)} of your own addresses` : "",
    l.overLimit > 0 ? `${String(l.overLimit)} over the recipient limit` : "",
    l.withoutAddress > 0 ? `${String(l.withoutAddress)} without an email address` : "",
    l.notFound > 0 ? `${String(l.notFound)} not found` : "",
    l.nested > 0
      ? count(
          l.nested,
          "list inside a list that cannot be opened here",
          "lists inside a list that cannot be opened here",
        )
      : "",
    l.more > 0 ? `${String(l.more)} not read (past the first 1,000 members of a list)` : "",
  ].filter(Boolean);
}

/** Said when the request stopped early (`truncated`). */
export const STOPPED_EARLY =
  "WeMailIt stopped early at its limit for one request (1,000 addresses, or 5,000 list members looked at), so the contacts and lists chosen after that point were not used";

/** The words for a failed members lookup; a busy server's timeout is said plainly. */
export function lookupFailure(e: unknown): string {
  if (e instanceof ApiError && (e.status === 504 || e.code === "mail_server_timeout"))
    return "Looking up the members took too long because the server is busy. Try again in a moment.";
  return e instanceof Error ? e.message : String(e);
}

/**
 * "Design Team added as 3 recipients; 1 already on the message and 1 without an email
 * address left out." (design/mockups/contacts.html, view 3, with the further reasons).
 */
export function addedText(what: string, added: number, l: LeftOut): string {
  const parts = leftOutParts(l);
  const head =
    added > 0
      ? `${what} added as ${count(added, "recipient", "recipients")}`
      : `No recipients added from ${what}`;
  return `${head}${parts.length > 0 ? `; ${listed(parts)} left out` : ""}${
    l.truncated ? `. ${STOPPED_EARLY}` : ""
  }.`;
}

/** Something was left out (the announcement is worth showing, not only reading out). */
export const anyLeftOut = (l: LeftOut) => leftOutParts(l).length > 0 || l.truncated;
