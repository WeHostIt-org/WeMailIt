/**
 * Wording and small helpers shared by the two-step verification screens (from
 * design/mockups/two-step-verification.html). Nothing here keeps a secret.
 */

import type { PendingSignIn, SecondStep, SessionMethod } from "../api/types.ts";
import { formatWait } from "../signin/signInText.ts";

/** Digits only, at most 6: what the code field keeps of what is typed or pasted. */
export function codeDigits(value: string): string {
  return value.replace(/\D/g, "").slice(0, 6);
}

/**
 * A recovery code as the server lists them, `XXXXX-XXXXX`: any case, dashes and spaces
 * are accepted while typing ("Capitals, dashes and spaces do not matter").
 */
export function normaliseRecoveryCode(value: string): string {
  const clean = value.replace(/[\s-]/g, "").toUpperCase();
  return clean.length === 10 ? `${clean.slice(0, 5)}-${clean.slice(5)}` : clean;
}

/** The setup key in groups of four, as the mockup shows it. */
export function keyGroups(key: string): string[] {
  return key.match(/.{1,4}/g) ?? [];
}

export const CODE_ERRORS = {
  empty: "Enter the 6-digit code from your authenticator app.",
  short: "The code has 6 digits.",
  wrong:
    "That code is not right. Enter the code your app shows now. If it keeps failing, check that the time on your phone is set automatically.",
  used: "That code was already used. Wait for the next code in your app, then enter it.",
} as const;

export function lockedMessage(seconds: number): string {
  return `Too many wrong codes. Wait ${formatWait(seconds)}, then try again.`;
}

export const LOCK_HELP =
  "The wait starts at 30 seconds and doubles after each further wrong code, up to 15 minutes. Recovery codes wait too.";

export const RECOVERY_ERRORS = {
  empty: "Enter one of your recovery codes.",
  wrong: "That recovery code is not right, or it was already used. Check it and try again.",
} as const;

export const NETWORK_ERROR = "Cannot reach the server. Check your connection and try again.";

/** The line under the account in the sign-in card: how the password step was done. */
export function firstFactorLine(pending: PendingSignIn): string {
  if (pending.kind === "recovery" || pending.method === "recovery")
    return "Recovery Sign-In · Password Accepted";
  switch (pending.method) {
    case "mailbox_login":
      return "Mail Account · Mailbox Password Accepted";
    case "single_sign_on":
      return "Signed In With Single Sign-On";
    default:
      return "WeMailIt Account · Password Accepted";
  }
}

/** "WeMailIt password + code" for the list of sessions. */
export function sessionMethodLabel(method: SessionMethod, secondStep: SecondStep): string {
  // A passkey sign-in is recorded under its root (D7): both steps at once.
  if (secondStep === "passkey") return "Signed in with a passkey";
  const first =
    method === "mailbox_login"
      ? "Mailbox password"
      : method === "single_sign_on"
        ? "Single sign-on"
        : method === "recovery"
          ? "Recovery sign-in"
          : "WeMailIt password";
  const second =
    secondStep === "code"
      ? " + code"
      : secondStep === "recovery_code"
        ? " + recovery code"
        : secondStep === "trusted_browser"
          ? " + trusted browser"
          : secondStep === "security_key"
            ? " + security key"
            : "";
  return first + second;
}

const DAY = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "long", year: "numeric" });
const TIME = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit" });

/** "3 March 2026". */
export function formatDay(unixSeconds: number): string {
  return DAY.format(new Date(unixSeconds * 1000));
}

/** "today, 08:12", "yesterday, 17:40" or "3 March 2026". */
export function formatWhen(unixSeconds: number, nowMs = Date.now()): string {
  const date = new Date(unixSeconds * 1000);
  const today = new Date(nowMs);
  const sameDay = (a: Date, b: Date) =>
    a.getFullYear() === b.getFullYear() &&
    a.getMonth() === b.getMonth() &&
    a.getDate() === b.getDate();
  if (sameDay(date, today)) return `today, ${TIME.format(date)}`;
  const yesterday = new Date(today);
  yesterday.setDate(today.getDate() - 1);
  if (sameDay(date, yesterday)) return `yesterday, ${TIME.format(date)}`;
  return formatDay(unixSeconds);
}

/** "2 hours ago", "3 days ago", "Active now". */
export function formatAgo(unixSeconds: number, nowMs = Date.now()): string {
  const seconds = Math.max(0, Math.round(nowMs / 1000 - unixSeconds));
  if (seconds < 120) return "just now";
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${String(minutes)} minutes ago`;
  const hours = Math.round(minutes / 60);
  if (hours < 24) return `${String(hours)} ${hours === 1 ? "hour" : "hours"} ago`;
  const days = Math.round(hours / 24);
  return `${String(days)} ${days === 1 ? "day" : "days"} ago`;
}

/** The text file the Download button saves. Built in the browser; never sent anywhere. */
export function recoveryCodesFile(codes: readonly string[], account: string, host: string): string {
  return [
    "WeMailIt recovery codes",
    `Account: ${account}`,
    `Server: ${host}`,
    "",
    "Each code signs you in once instead of a code from your authenticator app.",
    "Keep them somewhere safe. Making new codes makes these stop working.",
    "",
    ...codes.map((c, i) => `${String(i + 1).padStart(2, " ")}. ${c}`),
    "",
  ].join("\n");
}

export const RECOVERY_CODES_FILENAME = "wemailit-recovery-codes.txt";

/** The local check before a code is sent: empty or too short. */
export function codeFormError(code: string): string | null {
  if (!code) return CODE_ERRORS.empty;
  if (code.length < 6) return CODE_ERRORS.short;
  return null;
}
