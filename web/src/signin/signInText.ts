import type { LoginKind } from "../api/types.ts";

/**
 * Which account type an address most likely is: a mail account when Mailbox Login
 * allows its domain (or allows every domain), otherwise a WeMailIt account.
 */
export function kindForEmail(domain: string, mailboxDomains: readonly string[]): LoginKind {
  return mailboxDomains.length === 0 || mailboxDomains.includes(domain) ? "mailbox" : "local";
}

/** The hint under the email field (from the mockup's sign-in preview). */
export function kindHint(kind: LoginKind, domain: string, guessed: boolean): string {
  let text =
    kind === "mailbox"
      ? domain
        ? `Mail account at ${domain}: use your mailbox password.`
        : "Use the same password as your mailbox."
      : "Use your WeMailIt password.";
  if (guessed)
    text += ` Not right? Choose ${kind === "mailbox" ? "WeMailIt Account" : "Mail Account"} above.`;
  return text;
}

/** "30 seconds", "2 minutes". */
export function formatWait(seconds: number): string {
  if (seconds < 60) return `${String(seconds)} ${seconds === 1 ? "second" : "seconds"}`;
  const minutes = Math.ceil(seconds / 60);
  return `${String(minutes)} ${minutes === 1 ? "minute" : "minutes"}`;
}

export function throttleMessage(seconds: number): string {
  return `Too many sign-in attempts. Wait ${formatWait(seconds)}, then try again.`;
}
