/**
 * Small text helpers shared by the Single Sign-On page, its provider form and its dialogs.
 */

import { formatDay, NETWORK_ERROR } from "../twostep/text.ts";

export const DAY = 86_400;

export function failureMessage(err: unknown): string {
  return err instanceof Error && err.message ? err.message : NETWORK_ERROR;
}

/** "Lee Chen", "Lee Chen and Jamie Ross", "Lee Chen, Jamie Ross and Alex Moreno". */
export function names(list: string[]): string {
  if (list.length < 2) return list.join("");
  return `${list.slice(0, -1).join(", ")} and ${list[list.length - 1] ?? ""}`;
}

export function nameList(people: { name: string }[]): string {
  return names(people.map((p) => p.name));
}

export function capitalise(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** "1 link", "6 links". */
export function count(n: number, one: string, many: string): string {
  return `${String(n)} ${n === 1 ? one : many}`;
}

export function sameDay(a: number, bMs: number): boolean {
  return new Date(a * 1000).toDateString() === new Date(bMs).toDateString();
}

/** "today" or "on 18 November 2026". */
export function onDay(unix: number, nowMs: number): string {
  return sameDay(unix, nowMs) ? "today" : `on ${formatDay(unix)}`;
}

/** Whole days left until `unix`, at least 1. */
export function daysLeft(unix: number, nowMs: number): number {
  return Math.max(1, Math.ceil((unix - nowMs / 1000) / DAY));
}

/**
 * "the re-link for Riley Brooks and the invitation for Sam Patel", or "" when nothing is
 * cancelled.
 */
export function cancelledPhrase(relinks: string[], invitations: string[]): string {
  const parts: string[] = [];
  if (relinks.length > 0)
    parts.push(`${relinks.length === 1 ? "the re-link" : "the re-links"} for ${names(relinks)}`);
  if (invitations.length > 0)
    parts.push(
      `${invitations.length === 1 ? "the invitation" : "the invitations"} for ${names(invitations)}`,
    );
  return parts.join(" and ");
}

/** "1 re-link and 2 invitations". */
export function cancelledCount(relinks: number, invitations: number): string {
  const parts: string[] = [];
  if (relinks > 0) parts.push(count(relinks, "re-link", "re-links"));
  if (invitations > 0) parts.push(count(invitations, "invitation", "invitations"));
  return parts.join(" and ");
}
