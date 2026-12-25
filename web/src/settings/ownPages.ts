/**
 * Your own settings pages (design/mockups/people-and-devices.html, views 1 and 2) and
 * the address a single sign-on provider sends the browser back to after a self-link.
 */

export type OwnSettingsPage = "security" | "mail-accounts" | "sign-in-methods";

/** The title of each page, for the settings bar. */
export const OWN_PAGE_TITLES: Record<OwnSettingsPage, string> = {
  security: "Account Security",
  "mail-accounts": "Mail Accounts",
  "sign-in-methods": "Sign-In Methods",
};

/** How the provider's sign-in ended, read from the address the server sent back to. */
export interface SsoReturn {
  outcome: "linked" | "link_failed";
  why:
    | "mismatch"
    | "unverified"
    | "taken"
    | "administrator"
    | "removed"
    | "not_added"
    | "no_access"
    | "failed";
}

const KNOWN_WHY: readonly SsoReturn["why"][] = [
  "mismatch",
  "unverified",
  "no_access",
  "taken",
  "administrator",
  "removed",
  "not_added",
];

export const SIGN_IN_METHODS_PATH = "/settings/sign-in-methods";

/** `?sso=linked` / `?sso=link_failed&why=…` of `/settings/sign-in-methods`, or null. */
export function ssoReturnOf(search: string): SsoReturn | null {
  const q = new URLSearchParams(search);
  const sso = q.get("sso");
  if (sso === "linked") return { outcome: "linked", why: "failed" };
  if (sso !== "link_failed") return null;
  const why = KNOWN_WHY.find((w) => w === q.get("why"));
  return { outcome: "link_failed", why: why ?? "failed" };
}
