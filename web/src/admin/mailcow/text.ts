/**
 * Words and numbers of Administration · Mailcow (design/mockups/mailcow-control.html).
 */

import type {
  AppProtocol,
  ChangeEntry,
  MailboxState,
  MailcowConnection,
  MailcowFailure,
  MailcowMailbox,
  MailcowStatus,
  Protocols,
} from "../../api/mailcow.ts";
import { capitalise, names } from "../ssoText.ts";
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

/**
 * Why change buttons are greyed out, or "" when changes are possible. With `recover`, for
 * Reset Password: an administrator can always recover another person's account, so the
 * recovery sign-in does not grey it out (owner's decision, 2026-12-05).
 */
export function blockedWhy(status: MailcowStatus, down: boolean, recover = false): string {
  const c = status.connection;
  if (status.recoverySession && !recover)
    return "Not from the recovery sign-in. Sign in normally to make this change.";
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

/**
 * The address a person opens to choose a mailbox password (the token stays after `#`):
 * on the server's configured public address when it has one, so a link made from an
 * administrator's own browser address (a LAN name, a tunnel) still works for the owner.
 */
export function passwordLink(token: string, linkBase: string | null): string {
  const base = (linkBase ?? window.location.origin).replace(/\/+$/, "");
  return `${base}/mailbox-password#${token}`;
}

/** "No Limit" for Mailcow's quota 0, else the size. */
export function quota(n: number): string {
  return n <= 0 ? "No Limit" : bytes(n);
}

const WITHDRAWN_WHY: Record<string, string> = {
  withdrawn: "Withdraw Link",
  sign_in_blocked: "sign-in was blocked",
  turned_off: "the mailbox was turned off",
  replaced: "a newer link replaced it",
  connection_removed: "the Mailcow connection was removed",
  address_changed: "the Mailcow address changed",
};

/** Why Link To Me links ended without Unlink. */
const UNLINKED_WHY: Record<string, string> = {
  blocked: "This administrator was blocked",
  not_administrator: "No longer an administrator, or blocked",
};

const DISCONNECTED_WHY: Record<string, string> = {
  blocked: "This person was blocked",
  sign_in_ended: "Their single sign-on ended",
};

/** "quarantine:11" and "queue:all" as words. */
function targetWords(target: string): string {
  if (target === "queue:all") return "";
  const q = /^queue:(.+)$/.exec(target);
  if (q) return q[1] ?? "";
  const m = /^quarantine:(.+)$/.exec(target);
  if (m) return `message ${m[1] ?? ""}`;
  return target;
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

/** Whose mail an entry is about. */
function personOf(e: ChangeEntry): string {
  return typeof e.details.person === "string" ? e.details.person : e.actor;
}

/** " with Lee Chen and Jamie Ross", or "" when nobody is named. */
function listed(value: unknown, before: string): string {
  const people = Array.isArray(value) ? value.filter((v) => typeof v === "string") : [];
  return people.length > 0 ? `${before}${names(people)}` : "";
}

/** Changes: what an audit entry did, in words. */
export function changeWhat(e: ChangeEntry): string {
  const d = e.details;
  const target = typeof d.target === "string" ? targetWords(d.target) : "";
  const name = typeof d.name === "string" ? d.name : "";
  switch (e.action) {
    case "mailcow.connection.saved":
      return `Saved the Mailcow connection for ${target}${d.keyReplaced === true ? " with a new key" : ""}`;
    case "mailcow.connection.tested":
      return `Tested the connection to ${target}`;
    case "mailcow.connection.removed":
      return `Removed the Mailcow connection for ${target}`;
    case "mailcow.changes.allowed":
      return 'Turned on "Let WeMailIt Change Things In Mailcow"';
    case "mailcow.changes.turned_off":
      return 'Turned off "Let WeMailIt Change Things In Mailcow"';
    case "mailcow.key.read_only":
      return `Mailcow refused a change with the saved key for ${target}, so WeMailIt marked the key read-only and turned changes off`;
    case "mailcow.confirmed":
      return "Confirmed it is them for Mailcow changes";
    case "mailcow.mailbox.added":
      return d.foundOnTryAgain === true
        ? `Found mailbox ${target} already added on Try Again`
        : `Added mailbox ${target}`;
    case "mailcow.mailbox.sign_in_blocked":
      return d.for === "password_link"
        ? `Blocked sign-in for ${target} until the reset link is used`
        : `Blocked sign-in for ${target}`;
    case "mailcow.mailbox.sign_in_allowed":
      return `Allowed sign-in for ${target}`;
    case "mailcow.mailbox.turned_off":
      return `Turned off mailbox ${target}`;
    case "mailcow.mailbox.changed": {
      const parts: string[] = [];
      if (d.name === true) parts.push("name");
      if (typeof d.quotaMib === "number")
        parts.push(`quota ${d.quotaMib === 0 ? "No Limit" : bytes(d.quotaMib * MIB)}`);
      return `Changed ${target}${parts.length > 0 ? ` (${parts.join(", ")})` : ""}`;
    }
    case "mailcow.mailbox.protocols":
      return `Changed access by protocol for ${target}`;
    case "mailcow.mailbox.password_link":
      if (d.staysBlocked === true)
        return `Made a password reset link for ${target} (sign-in stays blocked)`;
      return d.blockedSignIn === true
        ? `Made a password reset link for ${target} (sign-in blocked until it is used)`
        : `Made a password reset link for ${target}`;
    case "mailcow.mailbox.password_link_withdrawn": {
      const n = typeof d.count === "number" ? d.count : 1;
      const why = typeof d.why === "string" ? WITHDRAWN_WHY[d.why] : undefined;
      const links = n === 1 ? "a password reset link" : `${String(n)} password reset links`;
      return `Withdrew ${links} for ${target}${why ? ` (${why})` : ""}`;
    }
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
    case "mailcow.mailbox.linked_to_me":
    case "mailcow.mailbox.unlinked_from_me": {
      const box = typeof d.person === "string" ? `${target} (${d.person})` : target;
      const who = typeof d.administrator === "string" ? d.administrator : e.actor;
      if (e.action === "mailcow.mailbox.unlinked_from_me") return `Unlinked ${box} from ${who}`;
      return d.result === "done" ? `Linked ${box} to ${who}` : `Tried to link ${box} to ${who}`;
    }
    case "mailcow.shared_mailbox.shared":
      return `Shared ${target}${listed(d.added, " with ")}`;
    case "mailcow.shared_mailbox.people_changed":
      return `Changed who can open ${target}${listed(d.added, ": added ")}${listed(d.removed, Array.isArray(d.added) && d.added.length > 0 ? ", took off " : ": took off ")}`;
    case "mailcow.shared_mailbox.stopped":
      return `Stopped sharing ${target}`;
    case "mailcow.shared_mailbox.added":
      return d.result === "done"
        ? `Added shared mailbox ${target} for ${personOf(e)}`
        : `Tried to add shared mailbox ${target} for ${personOf(e)}`;
    case "mailcow.shared_mailbox.unlinked":
      return `Unlinked shared mailbox ${target} from ${personOf(e)}`;
    case "mailcow.mailbox.connected":
    case "mailcow.mailbox.disconnected": {
      const person = typeof d.person === "string" ? d.person : "a person";
      if (e.action === "mailcow.mailbox.disconnected")
        return `Disconnected ${target} from ${person}`;
      return d.result === "done"
        ? `Connected ${target} to ${person}`
        : `Did not connect ${target} to ${person}`;
    }
    case "mailcow.mailbox_access.set":
      return d.to === "automatic"
        ? `Set ${target} to connect mailboxes automatically`
        : d.to === "ask"
          ? `Set ${target} to ask an administrator before connecting mailboxes`
          : `Turned off connecting mailboxes for ${target}`;
    case "mailcow.app_password.created":
      return `Made an app password for ${target}${name ? ` (${name})` : ""}`;
    case "mailcow.app_password.turned_on":
      return `Turned on an app password of ${target}${name ? ` (${name})` : ""}`;
    case "mailcow.app_password.turned_off":
      return `Turned off an app password of ${target}${name ? ` (${name})` : ""}`;
    case "mailcow.quarantine.released":
      return `Released quarantined ${target || "message"}`;
    case "mailcow.queue.retried":
      return target
        ? `Asked Mailcow to retry message ${target}`
        : "Asked Mailcow to retry the mail queue";
    default:
      return `${e.action}${target ? ` · ${target}` : ""}`;
  }
}

/** Changes: the result tag of an audit entry, and a note for under the change. */
export function changeResult(e: ChangeEntry): { text: string; kind: string; note: string } {
  const result = typeof e.details.result === "string" ? e.details.result : "done";
  const reason = typeof e.details.reason === "string" ? e.details.reason : "";
  const notes: string[] = [];
  if (e.action === "mailcow.app_password.created") notes.push("Password value not recorded");
  if (e.action === "mailcow.connection.saved") notes.push("Key value not recorded");
  if (e.action === "mailcow.mailbox.linked_to_me") {
    if (result === "done") notes.push("App password made; value not recorded");
    if (e.details.allowed === true) notes.push("Ticked: allowed to open this mailbox");
  }
  if (e.action === "mailcow.mailbox.connected" && result === "done") {
    if (e.details.by === "automatic") {
      const verified = e.details.addressVerified === true ? "" : "; address not marked as verified";
      notes.push(`Automatically, at single sign-on${verified}`);
    }
    notes.push("App password made; value not recorded");
  }
  if (
    e.action === "mailcow.mailbox.unlinked_from_me" ||
    e.action === "mailcow.mailbox.disconnected"
  ) {
    const words = e.action === "mailcow.mailbox.disconnected" ? DISCONNECTED_WHY : UNLINKED_WHY;
    const why = typeof e.details.why === "string" ? words[e.details.why] : undefined;
    if (why) notes.push(why);
    notes.push(
      e.details.appPassword === "turned_off"
        ? "App password turned off in Mailcow"
        : "Nobody has the app password; turning it off in Mailcow is listed separately",
    );
  }
  switch (result) {
    case "done":
      return { text: "Done", kind: "tag-on", note: notes.join(" · ") };
    case "already":
      return { text: "Already So", kind: "tag-on", note: "Nothing was sent" };
    case "refused":
      return { text: "Refused", kind: "tag-bad", note: words(reason) };
    case "unknown":
      return {
        text: "Unknown",
        kind: "tag-warn",
        note: "Mailcow did not answer; read the item before trying again",
      };
    case "unreachable":
      return { text: "Not Reached", kind: "tag-warn", note: words(reason) };
    case "failed":
      return {
        text: "Failed",
        kind: "tag-bad",
        note:
          reason === "not_accepted"
            ? `The mail server did not accept the app password; ${e.details.appPassword === "turned_off" ? "it was turned off again" : "it is still on in Mailcow, but nobody has it"}`
            : reason
              ? words(reason)
              : "WeMailIt could not finish it",
      };
    default:
      return { text: capitalise(result), kind: "tag-warn", note: words(reason) };
  }
}

/** "Alias already exists" from "alias_already_exists". */
function words(reason: string): string {
  return capitalise(reason.replace(/_/g, " "));
}

/** "today at 10:42", "yesterday at 17:40" or "on 18 December 2026". */
export function linkedWhen(at: number, nowMs: number): string {
  const text = formatWhen(at, nowMs);
  return text.includes(", ") ? text.replace(", ", " at ") : `on ${text}`;
}

/** The mailbox is in the administrator's Mail through Link To Me (also when it stopped). */
export function isLinkedToMe(box: MailcowMailbox): boolean {
  return box.linkToMe.state === "linked" || box.linkToMe.state === "stopped";
}
