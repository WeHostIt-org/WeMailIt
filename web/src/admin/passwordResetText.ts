/**
 * Words and small rules for Reset WeMailIt Password (design/mockups/admin-password-reset.html).
 */

import type { PasswordLinkFailure, PasswordLinkStatus } from "../api/passwordLinks.ts";
import { minutes } from "./mailcow/text.ts";
import { firstName } from "./peopleText.ts";

/** Why no link can be made for this person (`status.refused` is set). */
export function refusalText(status: PasswordLinkStatus): string {
  switch (status.refused) {
    case "yourself":
      return "You cannot make a password link for yourself. Change your own password in Account Security.";
    case "no_password":
      return `${status.name} has no WeMailIt password: they sign in with their mailbox password or single sign-on.`;
    case "blocked":
      return `${status.name} is blocked. Unblock ${firstName(status.name)} first.`;
    case "administrator_from_recovery":
      return `${status.name} is an administrator. Not from the recovery sign-in: sign in normally, or use the server command make-password-link.`;
    case "administrator_out_of_reach":
      return `You are an administrator through a single sign-on group, and ${status.name} is an administrator who is not, so you cannot do this for them.`;
    case null:
      return "";
  }
}

/** Who the action is for. */
export interface ResetTarget {
  id: string;
  name: string;
}

export const NOT_REACHED_NOTHING_MADE =
  "The WeMailIt server could not be reached. Nothing was made and nothing changed. Try again.";

/** What Confirm It Is You says it is for. */
export function resetAction(name: string): string {
  return `reset ${name}'s WeMailIt password`;
}

/** What went wrong when making the link, and whether trying again can help. */
export function makeFailure(
  f: PasswordLinkFailure,
  name: string,
): { message: string; retry: boolean; field: "reason" | null } {
  if (f.code === "network") return { message: NOT_REACHED_NOTHING_MADE, retry: true, field: null };
  const reason = f.fields.find((p) => p.field === "reason");
  if (reason) return { message: reason.message, retry: true, field: "reason" };
  if (f.status === 429)
    return {
      message: `${f.message}${f.retryAfterSeconds ? ` Try again in ${minutes(f.retryAfterSeconds)}.` : ""}`,
      retry: false,
      field: null,
    };
  if (f.status === 409)
    return {
      message: `${f.message} Close this and look at the panel again.`,
      retry: false,
      field: null,
    };
  if (f.status === 404)
    return {
      message: `${name} no longer exists. Nothing was made. Reload the page.`,
      retry: false,
      field: null,
    };
  return { message: f.message, retry: false, field: null };
}
