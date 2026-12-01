/**
 * Words and numbers of Administration · Mailcow (design/mockups/mailcow-control.html).
 */

import type {
  AppProtocol,
  ChangeEntry,
  MailboxState,
  MailcowConnection,
  MailcowFailure,
  MailcowStatus,
  Protocols,
} from "../../api/mailcow.ts";
import { capitalise } from "../ssoText.ts";
import { formatWhen } from "../../twostep/text.ts";

export const GB = 1024 ** 3;
export const MIB = 1024 ** 2;

/** "2.1 GB", "640 MB" (one decimal, like the mockup). */
export function bytes(n: number): string {
  if (n >= GB / 10) return `${String(Math.round((n / GB) * 10) / 10)} GB`;
  return `${String(Math.max(0, Math.round(n / MIB)))} MB`;
}

export function percent(used: number, quota: number): number {
  return quota > 0 ? Math.round((used / quota) * 100) : 0;
}

/** "14,213". */
export function thousands(n: number): string {
  return n.toLocaleString("en-GB");
}

/** "Today, 11:42" style, capitalised. */
export function when(at: number, nowMs: number): string {
  return capitalise(formatWhen(at, nowMs));
}

/** "2 minutes ago", "1 hour ago", else `when`. */
export function ago(at: number, nowMs: number): string {
  const s = Math.max(0, Math.floor(nowMs / 1000) - at);
  if (s < 60) return "just now";
  if (s < 3600) {
    const m = Math.floor(s / 60);
    return `${String(m)} ${m === 1 ? "minute" : "minutes"} ago`;
  }
  if (s < 6 * 3600) {
    const h = Math.floor(s / 3600);
    return `${String(h)} ${h === 1 ? "hour" : "hours"} ago`;
  }
  return formatWhen(at, nowMs);
}

const TIME = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit" });

/** "08:51" today, else "yesterday, 17:40" or "3 March 2026". */
export function clock(at: number, nowMs: number): string {
  const d = new Date(at * 1000);
  return d.toDateString() === new Date(nowMs).toDateString()
    ? TIME.format(d)
    : formatWhen(at, nowMs);
}

/** "12 minutes", "1 minute" for a pause. */
export function minutes(seconds: number): string {
  const m = Math.max(1, Math.ceil(seconds / 60));
  return `${String(m)} ${m === 1 ? "minute" : "minutes"}`;
}

/** What the saved connection allows: changes, view only, or a read-only key. */
export type Mode = "rw" | "off" | "ro";

export function modeOf(c: MailcowConnection): Mode {
  if (c.keyAccess === "read_only") return "ro";
  return c.changesAllowed ? "rw" : "off";
}

/** Why change buttons are greyed out, or "" when changes are possible. */
export function blockedWhy(status: MailcowStatus, down: boolean): string {
  const c = status.connection;
  if (status.recoverySession)
    return "This is the recovery sign-in: nothing in Mailcow can be changed from it. Sign in normally to make changes.";
  if (!c) return "";
  if (c.keyRefused)
    return "Mailcow refused the saved API key. Test it again or replace it under Connection.";
  const m = modeOf(c);
  if (m === "off")
    return "Changes are switched off. Turn on Let WeMailIt Change Things In Mailcow under Connection.";
  if (m === "ro")
    return "The saved API key is read-only. Replace it with a read-write key under Connection.";
  if (down) return "Mailcow is not answering. Try again when it is.";
  return "";
}

export const STATE_TAG: Record<MailboxState, { text: string; kind: string } | null> = {
  allowed: null,
  sign_in_blocked: { text: "Sign-In Blocked", kind: "tag-warn" },
  turned_off: { text: "Turned Off", kind: "tag-bad" },
};

/** The mailbox protocols in the mockup's order and words. */
export const PROTOCOLS: { key: keyof Protocols; label: string }[] = [
  { key: "imap", label: "IMAP" },
  { key: "pop3", label: "POP3" },
  { key: "smtp", label: "SMTP (Sending)" },
  { key: "sieve", label: "Sieve (Filters)" },
  { key: "sogo", label: "SOGo (Webmail)" },
  { key: "eas", label: "ActiveSync" },
  { key: "dav", label: "CalDAV And CardDAV" },
];

/** App password protocols, as Create App Password lists them. */
export const APP_PROTOCOLS: { key: AppProtocol; label: string; short: string }[] = [
  { key: "imap", label: "IMAP (Reading Mail)", short: "IMAP" },
  { key: "smtp", label: "SMTP (Sending)", short: "SMTP" },
  { key: "dav", label: "CalDAV And CardDAV", short: "CalDAV And CardDAV" },
  { key: "eas", label: "ActiveSync", short: "ActiveSync" },
  { key: "pop3", label: "POP3", short: "POP3" },
  { key: "sieve", label: "Sieve (Filters)", short: "Sieve" },
];

export function protocolList(list: AppProtocol[]): string {
  const names = APP_PROTOCOLS.filter((p) => list.includes(p.key)).map((p) => p.short);
  return names.length === 0 ? "None" : names.join(", ");
}

/** Mailcow's "2026-09-02 10:00:00" as "2 September 2026". */
export function madeOn(created: string): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})/.exec(created);
  if (!m) return created;
  const d = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  return new Intl.DateTimeFormat("en-GB", {
    day: "numeric",
    month: "long",
    year: "numeric",
  }).format(d);
}

/** The first name, for "Ravi chooses the password". */
export function firstName(name: string): string {
  return name.trim().split(/\s+/)[0] ?? name;
}

/** The address a person opens to choose a mailbox password (the token stays after `#`). */
export function passwordLink(token: string): string {
  return `${window.location.origin}/mailbox-password#${token}`;
}

/** A sentence for a failed change or read. */
export function failureText(f: MailcowFailure): string {
  switch (f.code) {
    case "network":
      return "The WeMailIt server could not be reached. Check your connection and try again.";
    case "mailcow_paused":
      return `${f.message} Try again in ${minutes(f.retryAfterSeconds ?? 60)}.`;
    default:
      return f.message;
  }
}

/** Changes: what an audit entry did, in words. */
export function changeWhat(e: ChangeEntry): string {
  const d = e.details;
  const target = typeof d.target === "string" ? d.target : "";
  const detail = typeof d.detail === "string" ? d.detail : "";
  switch (e.action) {
    case "mailcow.connection.saved":
      return `Saved the Mailcow connection for ${target}${detail ? ` (${detail})` : ""}`;
    case "mailcow.connection.tested":
      return `Tested the connection to ${target}`;
    case "mailcow.connection.removed":
      return `Removed the Mailcow connection for ${target}`;
    case "mailcow.changes.allowed":
      return 'Turned on "Let WeMailIt Change Things In Mailcow"';
    case "mailcow.changes.turned_off":
      return 'Turned off "Let WeMailIt Change Things In Mailcow"';
    case "mailcow.confirmed":
      return "Confirmed it is them for Mailcow changes";
    case "mailcow.mailbox.added":
      return `Added mailbox ${target}`;
    case "mailcow.mailbox.sign_in_blocked":
      return `Blocked sign-in for ${target}`;
    case "mailcow.mailbox.sign_in_allowed":
      return `Allowed sign-in for ${target}`;
    case "mailcow.mailbox.turned_off":
      return `Turned off mailbox ${target}`;
    case "mailcow.mailbox.changed":
      return `Changed ${target}${detail ? ` (${detail})` : ""}`;
    case "mailcow.mailbox.protocols":
      return `Changed access by protocol for ${target}`;
    case "mailcow.mailbox.password_link":
      return `Made a password reset link for ${target}`;
    case "mailcow.mailbox.password_set":
      return `A new password was set for ${target} with a reset link`;
    case "mailcow.alias.added":
      return `Added alias ${target}`;
    case "mailcow.alias.changed":
      return `Changed where ${target} goes`;
    case "mailcow.alias.turned_on":
      return `Turned on alias ${target}`;
    case "mailcow.alias.turned_off":
      return `Turned off alias ${target}`;
    case "mailcow.app_password.created":
      return `Made an app password for ${target}${detail ? ` (${detail})` : ""}`;
    case "mailcow.app_password.turned_on":
      return `Turned on an app password of ${target}`;
    case "mailcow.app_password.turned_off":
      return `Turned off an app password of ${target}`;
    case "mailcow.quarantine.released":
      return `Released a quarantined message${target ? ` for ${target}` : ""}`;
    case "mailcow.queue.retried":
      return target
        ? `Asked Mailcow to retry message ${target}`
        : "Asked Mailcow to retry the mail queue";
    default:
      return `${e.action}${target ? ` · ${target}` : ""}`;
  }
}

/** Changes: the result tag of an audit entry. */
export function changeResult(e: ChangeEntry): { text: string; kind: string; note: string } {
  const result = typeof e.details.result === "string" ? e.details.result : "done";
  const reason = typeof e.details.reason === "string" ? e.details.reason : "";
  const notes: string[] = [];
  if (e.action === "mailcow.app_password.created") notes.push("password not recorded");
  if (e.action === "mailcow.connection.saved") notes.push("key not recorded");
  switch (result) {
    case "done":
      return { text: "Done", kind: "tag-on", note: notes.join(" · ") };
    case "already":
      return { text: "Already So", kind: "tag-on", note: "nothing was sent" };
    case "refused":
      return { text: "Refused", kind: "tag-bad", note: reason.replace(/_/g, " ") };
    case "unknown":
      return {
        text: "Unknown",
        kind: "tag-warn",
        note: "Mailcow did not answer; read the item before trying again",
      };
    case "unreachable":
      return { text: "Not Reached", kind: "tag-warn", note: reason.replace(/_/g, " ") };
    default:
      return { text: capitalise(result), kind: "tag-warn", note: reason.replace(/_/g, " ") };
  }
}
