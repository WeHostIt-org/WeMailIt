// The pure parts of changing a list (design/mockups/contact-lists-and-merge.html, B1–B7):
// the limits, a typed address, and the words of the notes. Kept apart so they are tested
// without a screen.

import type {
  ContactListWire,
  ContactWire,
  ListMemberRequestWire,
  ListMemberWire,
} from "../api/types.ts";
import { plural } from "./contactsModel.ts";

/** A list holds at most this many members (the server's limit, B5). */
export const LIST_MAX_MEMBERS = 1000;
/** At most this many members are added by one save (the server's limit, B5). */
export const LIST_MAX_ADD = 500;
/** Undo after a list change is offered this long (B7). The server keeps it two minutes. */
export const LIST_UNDO_MS = 10_000;

/** A member added in the editor and not saved yet. */
export interface AddedMember {
  /** The editor's own key for it (`n:1`, `n:2`…). */
  id: string;
  request: ListMemberRequestWire;
  name: string;
  address: string | null;
  contactId: string | null;
  /** Saved as a new contact by Add As A New Contact (it stays even if the list is not saved). */
  savedContact?: boolean;
}

/** A typed address, alone or as `Name <address>`; null when it is not one. */
export function typedAddress(text: string): { name: string; address: string } | null {
  const t = text.trim();
  const angled = /^(.*)<([^<>\s]+)>$/.exec(t);
  const name = angled ? (angled[1] ?? "").trim().replace(/^"(.*)"$/, "$1") : "";
  const address = angled ? (angled[2] ?? "") : t;
  // The mail server checks it again; this only decides whether to offer it.
  if (!/^[^\s@<>",;]+@[^\s@<>",;]+\.[^\s@<>",;.]+$/.test(address)) return null;
  return { name, address };
}

/** The members shown: those of the list not taken out, then those added. */
export function shownMembers(
  list: ContactWire | null,
  removed: ReadonlySet<string>,
): ListMemberWire[] {
  return (list?.list?.members ?? []).filter((m) => !m.key || !removed.has(m.key));
}

/** How many members the list has after the change (members past 1,000 count too). */
export function membersAfter(
  list: ContactWire | null,
  removed: ReadonlySet<string>,
  added: number,
): number {
  return shownMembers(list, removed).length + (list?.list?.more ?? 0) + added;
}

/** Why the change cannot be saved because of the limits, or null. */
export function limitProblem(total: number, added: number): string | null {
  if (total > LIST_MAX_MEMBERS)
    return `A list holds at most 1,000 members. Remove ${plural(total - LIST_MAX_MEMBERS, "member", "members")} to save it.`;
  if (added > LIST_MAX_ADD)
    return `At most 500 members can be added in one save. Remove ${plural(added - LIST_MAX_ADD, "member", "members")}, save, then add the rest.`;
  return null;
}

/** What changed between the list as opened and `newer`, in a sentence (or ""). */
export function changedText(
  list: ContactWire | null,
  newer: ContactWire | null | undefined,
): string {
  if (!list || !newer) return "";
  const parts: string[] = [];
  if (newer.summary.name !== list.summary.name)
    parts.push(`its name is now “${newer.summary.name || "No Name"}”`);
  const before = list.summary.members;
  const after = newer.summary.members;
  if (after !== before)
    parts.push(
      `it now has ${plural(after, "member", "members")} (${String(before)} when you opened it)`,
    );
  if (parts.length === 0) return "";
  return `On the server, ${parts.join(", and ")}.`;
}

/**
 * What Copy List To My Contacts left out (it copies the members with an address, as plain
 * addresses): "3 members were left out (no email address, lists themselves)." or "".
 */
export function copyLeftOutText(list: ContactListWire | null | undefined): string {
  if (!list) return "";
  const noAddress = list.members.filter((m) => m.address === null).length;
  const leftOut = noAddress + list.notFound + list.nested + list.more;
  if (leftOut === 0) return "";
  const why = [
    noAddress > 0 ? "no email address" : "",
    list.notFound > 0 ? "not found in the address book" : "",
    list.nested > 0 ? "lists themselves" : "",
    list.more > 0 ? "past the first 1,000" : "",
  ]
    .filter(Boolean)
    .join(", ");
  return `${plural(leftOut, "member was", "members were")} left out (${why}).`;
}

/** A typed name as a new contact's given and family name: the last word is the family name. */
export function splitName(name: string): { given: string; family: string } {
  const words = name.trim().split(/\s+/).filter(Boolean);
  if (words.length < 2) return { given: words[0] ?? "", family: "" };
  return { given: words.slice(0, -1).join(" "), family: words[words.length - 1] ?? "" };
}

/** Whether a list is past what WeMailIt changes member by member (it can only be renamed). */
export function renameOnly(list: ContactWire | null): boolean {
  if (!list?.list) return false;
  return (
    Math.max(list.list.members.length + list.list.more, list.summary.members) > LIST_MAX_MEMBERS
  );
}

/** "5 Members · 4 with an email address". */
export function countLine(members: { address: string | null }[], more: number): string {
  const total = members.length + more;
  const withAddress = members.filter((m) => m.address !== null).length;
  return `${plural(total, "Member", "Members")} · ${String(withAddress)} with an email address`;
}

/** What one list of Add To List ended with. */
export interface ListAddResult {
  name: string;
  /** People put in the list by this change. */
  added: number;
  /** People asked for who were in the list already (the server skips them). */
  skipped: number;
}

/**
 * The note after Add To List: "2 contacts added to Team. 1 was in it already." Several
 * lists: "Added to 2 lists: 3 new members, 1 already in." Then "Removed from Book Club."
 */
export function listChangesText(results: ListAddResult[], removedFrom: string[]): string {
  const parts: string[] = [];
  const added = results.reduce((n, r) => n + r.added, 0);
  const skipped = results.reduce((n, r) => n + r.skipped, 0);
  const first = results[0];
  if (results.length === 1 && first) {
    parts.push(
      added > 0
        ? `${plural(added, "contact", "contacts")} added to ${first.name}.`
        : `No one was added to ${first.name}.`,
    );
    if (skipped > 0) parts.push(`${plural(skipped, "was", "were")} in it already.`);
  } else if (results.length > 1) {
    parts.push(
      `Added to ${plural(results.length, "list", "lists")}: ${plural(added, "new member", "new members")}${skipped > 0 ? `, ${String(skipped)} already in` : ""}.`,
    );
  }
  if (removedFrom.length > 0) parts.push(`Removed from ${removedFrom.join(", ")}.`);
  return parts.join(" ");
}

/** What the server's problem with a part of the change says, in the editor's words. */
export function listProblemText(field: string, message: string): string {
  if (field === "name") return `Name: ${message}`;
  const m = /^add\.(\d+)/.exec(field);
  if (m) return `Member ${String(Number(m[1]) + 1)} to add: ${message}`;
  if (field.startsWith("remove")) return `A member to remove: ${message}`;
  return message;
}
