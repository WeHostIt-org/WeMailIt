/**
 * Words and small rules for Reset WeMailIt Password (design/mockups/admin-password-reset.html).
 */

import type { PasswordLinkFailure } from "../api/passwordLinks.ts";
import { minutes } from "./mailcow/text.ts";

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
