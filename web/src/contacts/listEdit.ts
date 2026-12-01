// The pure parts of changing a list (design/mockups/contact-lists-and-merge.html, B1–B7):
// the limits, a typed address, and the words of the notes. Kept apart so they are tested
// without a screen.

import type { ContactWire, ListMemberRequestWire, ListMemberWire } from "../api/types.ts";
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

/** "5 Members · 4 with an email address". */
export function countLine(members: { address: string | null }[], more: number): string {
  const total = members.length + more;
  const withAddress = members.filter((m) => m.address !== null).length;
  return `${plural(total, "Member", "Members")} · ${String(withAddress)} with an email address`;
}

/** The note after people were added to lists: "3 contacts added to Team." */
export function addedToText(added: number, lists: string[]): string {
  const who = plural(added, "contact", "contacts");
  if (lists.length === 1) return `${who} added to ${lists[0] ?? "the list"}.`;
  return `${who} added to ${plural(lists.length, "list", "lists")}.`;
}

/** What the server's problem with a part of the change says, in the editor's words. */
export function listProblemText(field: string, message: string): string {
  if (field === "name") return `Name: ${message}`;
  const m = /^add\.(\d+)/.exec(field);
  if (m) return `Member ${String(Number(m[1]) + 1)} to add: ${message}`;
  if (field.startsWith("remove")) return `A member to remove: ${message}`;
  return message;
}
