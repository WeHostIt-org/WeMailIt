/**
 * The account form shared by Add Account (Settings â†’ Accounts) and the Add Mail Account
 * step of the desktop First Time Setup: its state, its checks, the request it sends and
 * how a command's error is shown on it.
 *
 * The passwords are in the draft only until the call that uses them settles; callers then
 * clear them (`withoutPassword`).
 */

import type { LookupConfirm } from "../api/lookup.ts";
import { AccountError, type AddAccountRequest, type Endpoint } from "../api/tauriAccounts.ts";
import type { FoundMailSettings, MailSettingsLookup } from "../api/types.ts";
import {
  isEmail,
  normaliseHost,
  SECURITY_OPTIONS,
  type ImapSecurity,
  type SmtpSecurity,
} from "../setup/web/model.ts";
import { CONNECT_CODES, serverProblem, type ServerProblemText } from "./text.ts";

export interface AccountDraft {
  name: string;
  email: string;
  password: string;
  /**
   * The Outgoing Password field is shown: the outgoing server refused the mailbox password
   * while the incoming server took it.
   */
  outgoing: boolean;
  /** A separate password for sending; empty: the mailbox password is used. */
  smtpPassword: string;
  manual: boolean;
  imapHost: string;
  imapSecurity: ImapSecurity;
  smtpHost: string;
  smtpSecurity: SmtpSecurity;
  /** Login Name (Server Settings); empty: the email address. */
  username: string;
  /**
   * The server settings in use came from a lookup (Use These Settings was pressed) and are
   * unchanged, or null. While set, the server settings are sent even with Server Settings
   * closed, and the desktop app is told which hosts were looked up (sec L2).
   */
  lookedUp: LookedUpServers | null;
  /**
   * Which server hosts came from a lookup (Use These Settings), kept per host (sec N1): an
   * edit drops only the host field it changed, so a looked-up host that stays is still held
   * to public addresses at Add Account, even after the Login Name or a port changed.
   */
  lookedUpHosts: LookedUpHosts | null;
  /**
   * The values a lookup or Detect Settings put into the server settings, or null. A new
   * address or a new Detect Settings clears the fields that still hold them (sec L1): one
   * address's servers are never used for another.
   */
  filled: Partial<FilledServers> | null;
}

/** Server settings used from a lookup, unchanged. */
export interface LookedUpServers {
  /** The host that published them (D12). */
  from: string;
}

/** The looked-up IMAP and SMTP hosts still in the fields, and the private-network tick. */
export interface LookedUpHosts {
  /** The looked-up IMAP host, or null once the IMAP host field was changed. */
  imap: string | null;
  /** The looked-up SMTP host, or null once the SMTP host field was changed. */
  smtp: string | null;
  /**
   * The hosts Use A Server On A Private Network named and that tick freed (sec N5): only
   * the hosts shown as on a private network, and only when it was ticked.
   */
  privateHosts: string[];
}

/** `marks` after `patch`: a host field that changed loses its looked-up mark (sec N1). */
export function keptLookedUpHosts(
  d: AccountDraft,
  patch: Partial<AccountDraft>,
): LookedUpHosts | null {
  const marks = d.lookedUpHosts;
  if (marks === null) return null;
  const imap = patch.imapHost !== undefined && patch.imapHost !== d.imapHost ? null : marks.imap;
  const smtp = patch.smtpHost !== undefined && patch.smtpHost !== d.smtpHost ? null : marks.smtp;
  if (imap === null && smtp === null) return null;
  return { imap, smtp, privateHosts: marks.privateHosts };
}

/** The looked-up hosts still used by `d`, and those the private-network tick freed. */
export function lookedUpRequest(
  d: AccountDraft,
): { hosts: string[]; privateHosts: string[] } | null {
  const marks = d.lookedUpHosts;
  if (marks === null) return null;
  const same = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase();
  const hosts: string[] = [];
  if (marks.imap !== null && same(marks.imap, d.imapHost)) hosts.push(marks.imap);
  if (
    marks.smtp !== null &&
    same(marks.smtp, d.smtpHost) &&
    !hosts.some((h) => same(h, marks.smtp ?? ""))
  )
    hosts.push(marks.smtp);
  if (hosts.length === 0) return null;
  const privateHosts = marks.privateHosts.filter((p) => hosts.some((h) => same(h, p)));
  return { hosts, privateHosts };
}

/** The server settings fields a lookup or detection fills in. */
export type FilledServers = Pick<
  AccountDraft,
  "imapHost" | "imapSecurity" | "smtpHost" | "smtpSecurity" | "username"
>;

const SERVER_FIELDS = ["imapHost", "imapSecurity", "smtpHost", "smtpSecurity", "username"] as const;

/** Whether `patch` changes any server setting of `d`. */
export function changesServers(d: AccountDraft, patch: Partial<AccountDraft>): boolean {
  return SERVER_FIELDS.some((k) => patch[k] !== undefined && patch[k] !== d[k]);
}

/**
 * `d` without what an earlier lookup or detection filled in: each field still holding
 * the filled value goes back to empty (or the Mailcow layout's ports); anything the person
 * typed stays. The looked-up mark goes too.
 */
export function withoutFilled(d: AccountDraft): AccountDraft {
  const f = d.filled;
  if (f === null)
    return d.lookedUp === null && d.lookedUpHosts === null
      ? d
      : { ...d, lookedUp: null, lookedUpHosts: null };
  const empty = emptyDraft();
  const out: AccountDraft = { ...d, lookedUp: null, lookedUpHosts: null, filled: null };
  if (d.imapHost === f.imapHost) out.imapHost = empty.imapHost;
  if (d.imapSecurity === f.imapSecurity) out.imapSecurity = empty.imapSecurity;
  if (d.smtpHost === f.smtpHost) out.smtpHost = empty.smtpHost;
  if (d.smtpSecurity === f.smtpSecurity) out.smtpSecurity = empty.smtpSecurity;
  if (f.username !== undefined && d.username === f.username) out.username = empty.username;
  return out;
}

function filledFrom(d: AccountDraft): FilledServers {
  return {
    imapHost: d.imapHost,
    imapSecurity: d.imapSecurity,
    smtpHost: d.smtpHost,
    smtpSecurity: d.smtpSecurity,
    username: d.username,
  };
}

/** The Mailcow layout: IMAP 993 with TLS, SMTP 587 with STARTTLS. */
export function emptyDraft(): AccountDraft {
  return {
    name: "",
    email: "",
    password: "",
    outgoing: false,
    smtpPassword: "",
    manual: false,
    imapHost: "",
    imapSecurity: "993-tls",
    smtpHost: "",
    smtpSecurity: "587-starttls",
    username: "",
    lookedUp: null,
    lookedUpHosts: null,
    filled: null,
  };
}

/** The server settings fields are what is sent (typed, or used from a lookup). */
export function sendsServers(d: AccountDraft): boolean {
  return d.manual || d.lookedUp !== null;
}

export function withoutPassword(d: AccountDraft): AccountDraft {
  return { ...d, password: "", smtpPassword: "" };
}

/**
 * Detect Settings: the published settings first (`lookup`), then the Mailcow layout
 * (`layout`) when the domain publishes none (D1).
 */
export type DetectState =
  | { kind: "idle" }
  | { kind: "busy"; email: string; domain: string; step: "lookup" | "layout" }
  /**
   * The domain published settings: shown in full, used only once confirmed (`used`).
   */
  | {
      kind: "lookedUp";
      lookup: MailSettingsLookup & { found: FoundMailSettings };
      confirm: LookupConfirm;
      used: boolean;
    }
  /** Nothing published (`lookup`, when asked), and the Mailcow layout answered. */
  | { kind: "found"; host: string; lookup: MailSettingsLookup | null }
  /** Neither published settings nor the Mailcow layout. */
  | { kind: "notFound"; domain: string; lookup: MailSettingsLookup | null }
  /** Published settings WeMailIt does not use (unencrypted only, redirected away, private). */
  | { kind: "notUsable"; lookup: MailSettingsLookup }
  /**
   * D5: after Use These Settings the person changed a server setting. The found box (its
   * ticks and its "published by") is gone; `from` is where the settings were found.
   */
  | { kind: "changed"; from: string }
  | { kind: "failed"; title: string; message: string };

/** What is wrong, and where it is shown. */
export interface FormProblems {
  name?: string | undefined;
  email?: string | undefined;
  password?: string | undefined;
  /** Under the Outgoing Password field. */
  smtpPassword?: string | undefined;
  imapHost?: string | undefined;
  smtpHost?: string | undefined;
  /** Login Name. */
  username?: string | undefined;
  /** Detect Settings found settings that were not confirmed (Use These Settings). */
  lookup?: string | undefined;
  /** A connection problem, under the incoming or the outgoing server. */
  server?: { where: "imap" | "smtp"; text: ServerProblemText } | undefined;
  /** The mail server asked to wait. */
  wait?: string | undefined;
  /** Anything else, next to the buttons. */
  general?: string | undefined;
}

export const EMAIL_MESSAGE = "Enter a full email address, such as name@example.com.";
export const PASSWORD_MESSAGE = "Enter your mailbox password or an app password.";

/** The checks done before anything is sent. */
export function validateDraft(d: AccountDraft): FormProblems {
  const p: FormProblems = {};
  if (!d.name.trim()) p.name = "Enter your name.";
  if (!isEmail(d.email)) p.email = EMAIL_MESSAGE;
  if (!d.password) p.password = PASSWORD_MESSAGE;
  if (sendsServers(d)) {
    if (!normaliseHost(d.imapHost)) p.imapHost = "Enter the IMAP host name.";
    if (!normaliseHost(d.smtpHost)) p.smtpHost = "Enter the SMTP host name.";
    // The Login Name is only sent with the server settings, so only checked then.
    const login = d.username.trim();
    if (login.length > 256 || /[^\x21-\x7e]/.test(login))
      p.username = "Use at most 256 letters, digits or symbols, without spaces.";
  }
  return p;
}

export function hasProblems(p: FormProblems): boolean {
  return Object.values(p).some((v) => v !== undefined);
}

function option<T extends { value: string }>(list: readonly T[], value: string): T | undefined {
  return list.find((o) => o.value === value);
}

export function imapEndpoint(d: AccountDraft): Endpoint {
  const o = option(SECURITY_OPTIONS.imap, d.imapSecurity) ?? SECURITY_OPTIONS.imap[0];
  return { host: d.imapHost.trim(), port: o.port, security: o.security };
}

export function smtpEndpoint(d: AccountDraft): Endpoint {
  const o = option(SECURITY_OPTIONS.smtp, d.smtpSecurity) ?? SECURITY_OPTIONS.smtp[1];
  return { host: d.smtpHost.trim(), port: o.port, security: o.security };
}

/** "mail.<domain>" for the address typed. */
export function mailcowHost(email: string): string {
  const domain = email.trim().toLowerCase().split("@")[1] ?? "";
  return `mail.${domain}`;
}

/** The server the check signs in to first. */
export function incomingHost(d: AccountDraft): string {
  return sendsServers(d) ? d.imapHost.trim() : mailcowHost(d.email);
}

/**
 * `account_add`: the server settings when they are open or were used from a lookup, else
 * the Mailcow layout. The Login Name only with server settings.
 */
export function addRequest(d: AccountDraft): AddAccountRequest {
  const servers = sendsServers(d);
  const username = d.username.trim();
  const lookedUp = servers ? lookedUpRequest(d) : null;
  return {
    displayName: d.name.trim(),
    email: d.email.trim(),
    password: d.password,
    smtpPassword: d.outgoing && d.smtpPassword ? d.smtpPassword : null,
    ...(servers ? { servers: { imap: imapEndpoint(d), smtp: smtpEndpoint(d) } } : {}),
    ...(servers && username ? { username } : {}),
    // The desktop app refuses a private address for these hosts unless the tick named them
    // (sec L2, N1, N5): sent for every looked-up host still in use, also after other edits.
    ...(lookedUp !== null ? { lookedUp } : {}),
  };
}

/** The settings a found Mailcow server uses, put into the manual fields. */
export function withDetected(d: AccountDraft, host: string): AccountDraft {
  const out: AccountDraft = {
    ...d,
    imapHost: d.imapHost || host,
    smtpHost: d.smtpHost || host,
    imapSecurity: "993-tls",
    smtpSecurity: "587-starttls",
  };
  // The Login Name is left as it is: detection does not fill it in.
  const { imapHost, imapSecurity, smtpHost, smtpSecurity } = out;
  return { ...out, filled: { imapHost, imapSecurity, smtpHost, smtpSecurity } };
}

/** Settings used from a lookup (Use These Settings), put into the server settings. */
export function withLookedUp(
  d: AccountDraft,
  servers: FilledServers,
  lookedUp: LookedUpServers,
  privateHosts: string[],
): AccountDraft {
  const lookedUpHosts: LookedUpHosts = {
    imap: servers.imapHost,
    smtp: servers.smtpHost,
    privateHosts,
  };
  const out: AccountDraft = { ...d, ...servers, lookedUp, lookedUpHosts };
  return { ...out, filled: filledFrom(out) };
}

/**
 * A failed `account_add` on the form. `stopped`: Cancel stopped the check. `manual`: the
 * server settings must be opened to show the problem. `outgoing`: the Outgoing Password
 * field must be shown.
 */
export function problemsFromError(
  err: unknown,
  d: AccountDraft,
): { problems: FormProblems; stopped: boolean; manual: boolean; outgoing: boolean } {
  if (!(err instanceof AccountError))
    return {
      problems: { general: "The desktop app did not answer." },
      stopped: false,
      manual: false,
      outgoing: false,
    };
  if (err.status === 409 && err.code === "conflict")
    return { problems: {}, stopped: true, manual: false, outgoing: false };
  const p: FormProblems = {};
  let manual = false;
  let outgoing = false;
  // The settings that were used, to name the server in the message.
  const used = sendsServers(d)
    ? { imap: imapEndpoint(d), smtp: smtpEndpoint(d) }
    : {
        imap: { host: mailcowHost(d.email), port: 993, security: "tls" as const },
        smtp: { host: mailcowHost(d.email), port: 587, security: "starttls" as const },
      };
  for (const f of err.fields) {
    if (f.field === "displayName") p.name = f.message;
    else if (f.field === "email") p.email = f.message;
    else if (f.field === "password") p.password = f.message;
    else if (f.field === "smtpPassword") {
      outgoing = true;
      p.smtpPassword = f.message;
    } else if (f.field === "form") p.wait = f.message;
    else if (f.field === "username") {
      manual = true;
      p.username = f.message;
    } else if (f.field === "imap.host" || f.field === "smtp.host") {
      const where = f.field === "imap.host" ? "imap" : "smtp";
      manual = true;
      if (CONNECT_CODES.has(f.code))
        p.server = { where, text: serverProblem(f.code, used[where], f.message) };
      else if (where === "imap") p.imapHost = f.message;
      else p.smtpHost = f.message;
    } else if (f.field.startsWith("imap")) {
      manual = true;
      p.imapHost = f.message;
    } else if (f.field.startsWith("smtp")) {
      manual = true;
      p.smtpHost = f.message;
    }
  }
  if (!hasProblems(p)) p.general = err.message;
  return { problems: p, stopped: false, manual, outgoing };
}
