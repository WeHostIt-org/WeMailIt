/**
 * The account form shared by Add Account (Settings → Accounts) and the Add Mail Account
 * step of the desktop First Time Setup: its state, its checks, the request it sends and
 * how a command's error is shown on it.
 *
 * The passwords are in the draft only until the call that uses them settles; callers then
 * clear them (`withoutPassword`).
 */

import { AccountError, type AddAccountRequest, type Endpoint } from "../api/tauriAccounts.ts";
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
  };
}

export function withoutPassword(d: AccountDraft): AccountDraft {
  return { ...d, password: "", smtpPassword: "" };
}

/** Detect Settings. */
export type DetectState =
  | { kind: "idle" }
  | { kind: "busy"; email: string }
  | { kind: "found"; host: string }
  | { kind: "notFound"; domain: string }
  | { kind: "failed"; message: string };

/** What is wrong, and where it is shown. */
export interface FormProblems {
  name?: string | undefined;
  email?: string | undefined;
  password?: string | undefined;
  /** Under the Outgoing Password field. */
  smtpPassword?: string | undefined;
  imapHost?: string | undefined;
  smtpHost?: string | undefined;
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
  if (d.manual) {
    if (!normaliseHost(d.imapHost)) p.imapHost = "Enter the IMAP host name.";
    if (!normaliseHost(d.smtpHost)) p.smtpHost = "Enter the SMTP host name.";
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
  return d.manual ? d.imapHost.trim() : mailcowHost(d.email);
}

/** `account_add`: the manual settings when they are open, else the Mailcow layout. */
export function addRequest(d: AccountDraft): AddAccountRequest {
  return {
    displayName: d.name.trim(),
    email: d.email.trim(),
    password: d.password,
    smtpPassword: d.outgoing && d.smtpPassword ? d.smtpPassword : null,
    ...(d.manual ? { servers: { imap: imapEndpoint(d), smtp: smtpEndpoint(d) } } : {}),
  };
}

/** The settings a found Mailcow server uses, put into the manual fields. */
export function withDetected(d: AccountDraft, host: string): AccountDraft {
  return {
    ...d,
    imapHost: d.imapHost || host,
    smtpHost: d.smtpHost || host,
    imapSecurity: "993-tls",
    smtpSecurity: "587-starttls",
  };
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
  const used = d.manual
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
    else if (f.field === "imap.host" || f.field === "smtp.host") {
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
