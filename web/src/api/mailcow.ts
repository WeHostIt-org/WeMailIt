/**
 * Administration · Mail Server · Mailcow: what the page needs from the WeMailIt server
 * (`/admin/mailcow/*`, design/mockups/mailcow-control.html), and the public page where a
 * person sets a new mailbox password with a one-time link (`/mailbox-password/*`).
 *
 * The browser never talks to Mailcow: every call goes to WeMailIt, which holds the API key
 * (encrypted, never sent back). Nothing here can delete anything in Mailcow: there is no
 * such call. The one secret that comes back is a new app password, in the answer of
 * `createAppPassword`, shown once and kept only in component state.
 */

import type { OwnSharedMailboxes, SharedMailboxes } from "./sharedMailboxes.ts";
import { ApiError, type FieldProblem } from "./types.ts";

// ---------------------------------------------------------------- wire types

export type KeyAccess = "read_only" | "read_write";
export type KeyRefusal = "wrong_key" | "address_not_allowed";
export type MailboxState = "allowed" | "sign_in_blocked" | "turned_off";
export type SpecialTarget = "discard" | "learn_spam" | "learn_ham";
export type AppProtocol = "imap" | "smtp" | "dav" | "eas" | "pop3" | "sieve";
export type LogKind = "postfix" | "dovecot" | "spam_filter" | "api";
export type LogLevel = "info" | "warning" | "error";
export type KeySource = "new" | "saved" | "setup";

/** Wire: `ConnectionView`. Never the key itself. */
export interface MailcowConnection {
  address: string;
  keySavedAt: number;
  keyTestedAt: number;
  keyAccess: KeyAccess;
  changesAllowed: boolean;
  keyRefused: { at: number; reason: KeyRefusal } | null;
  lastContactAt: number | null;
  mailcowVersion: string | null;
  privateNetwork: boolean;
  /** Mailcow's own admin page, `https://<host>/admin`. */
  adminPage: string;
}

/** Wire: `MailcowStatus`. */
export interface MailcowStatus {
  connection: MailcowConnection | null;
  /** The Mail Server's Mailcow address from First Time Setup, when there is one. */
  suggestedAddress: string | null;
  /** First Time Setup saved an API key for that address. */
  setupKeyAvailable: boolean;
  /** Confirm It Is You was done for Mailcow changes in this session. */
  sessionConfirmed: boolean;
  /** This is the administrator recovery sign-in: nothing can be set up or changed. */
  recoverySession: boolean;
  /** Mailcow refused the key several times; WeMailIt waits this long. */
  pausedForSeconds: number | null;
}

/** Wire: `ConnectionInput`. The key is sent only when `keySource` is `new`. */
export interface ConnectionInput {
  address: string;
  keySource: KeySource;
  apiKey?: string;
  changesAllowed: boolean;
}

/** Wire: `TestResult`. */
export interface TestResult {
  address: string;
  keyAccess: KeyAccess;
  mailcowVersion: string | null;
  domains: number;
}

export type Attention =
  | { kind: "nearQuota"; address: string; percent: number; quotaBytes: number }
  | { kind: "queue"; count: number; oldest: number }
  | { kind: "quarantineUnread"; count: number; address: string }
  | { kind: "peopleWithoutMailbox"; names: string[]; count: number };

/** Wire: `Overview`. */
export interface MailcowOverview {
  mailcowVersion: string | null;
  domains: number;
  domainsOn: number;
  mailboxes: { total: number; signInBlocked: number; turnedOff: number };
  usedBytes: number;
  domainQuotaBytes: number;
  queue: number;
  queueOldest: number | null;
  quarantine: number;
  readAt: number;
  needsAttention: Attention[];
}

/** Wire: `Protocols`. null: this Mailcow does not report it. */
export interface Protocols {
  imap: boolean | null;
  pop3: boolean | null;
  smtp: boolean | null;
  sieve: boolean | null;
  sogo: boolean | null;
  eas: boolean | null;
  dav: boolean | null;
}

export const PROTOCOL_KEYS: readonly (keyof Protocols)[] = [
  "imap",
  "pop3",
  "smtp",
  "sieve",
  "sogo",
  "eas",
  "dav",
];

/** Wire: `ProtocolsInput`: only the settings to change. */
export type ProtocolChanges = Partial<Record<keyof Protocols, boolean>>;

/** Wire: `MailboxView`. */
export interface MailcowMailbox {
  address: string;
  name: string;
  domain: string;
  state: MailboxState;
  quotaBytes: number;
  usedBytes: number;
  messages: number;
  lastSignIn: { service: string; at: number }[];
  protocols: Protocols;
  /** The WeMailIt person with this address; `administrator`: from the recovery sign-in, Reset Password and Withdraw Link refuse their mailbox. */
  person: { id: string; name: string; administrator: boolean } | null;
  /** An open password link, until when. */
  resetLinkExpiresAt: number | null;
  /** Sign-in is blocked by WeMailIt for a password link (not by an administrator): a new link keeps the block and allows sign-in when used. */
  blockedForLink: boolean;
  /** "Your Access" (Link To Me). */
  linkToMe: LinkToMe;
}

/**
 * How a mailbox stands to you: `own` (your address, not linked), `own_linked` (linked with
 * its password), `linking`, `linked` (with Link To Me) or `stopped` (its app password no
 * longer works).
 */
export type LinkToMeState = "none" | "own" | "own_linked" | "linking" | "linked" | "stopped";

/** Wire: `LinkToMeView`. */
export interface LinkToMe {
  state: LinkToMeState;
  linkedAt: number | null;
  /** Whose mailbox it is; null: a shared one. Linking a person's needs `allowed`. */
  personName: string | null;
  /** Other administrators who linked it. */
  others: { name: string; linkedAt: number }[];
}

/** Wire: `UnlinkFromMeResponse`. */
export interface Unlinked {
  appPassword: "turned_off" | "still_on";
}

/** Wire: `DomainChoice`. */
export interface DomainChoice {
  name: string;
  defaultMailboxBytes: number;
  freeBytes: number | null;
}

/** Wire: `MailboxList`. */
export interface MailboxList {
  mailboxes: MailcowMailbox[];
  /** Mailboxes Mailcow listed that WeMailIt cannot show; managed in Mailcow. */
  skipped: number;
  domains: DomainChoice[];
  domainCount: number;
  readAt: number;
}

/** Wire: `AliasView`. */
export interface MailcowAlias {
  id: number;
  address: string;
  goto: string[];
  special: SpecialTarget | null;
  active: boolean;
}

/** Wire: `AliasList`. */
export interface AliasList {
  aliases: MailcowAlias[];
  aliasDomains: number;
  readAt: number;
}

/** Wire: `DomainView`. */
export interface MailcowDomain {
  name: string;
  active: boolean;
  mailboxes: number;
  maxMailboxes: number;
  aliases: number;
  maxAliases: number;
  usedBytes: number;
  givenBytes: number;
  maxBytes: number;
  dkim: string | null;
  /** Reading the DKIM key failed or ran out of time. */
  dkimFailed: boolean;
}

/** Wire: `DomainList`. */
export interface DomainList {
  domains: MailcowDomain[];
  aliasDomains: { aliasDomain: string; targetDomain: string; active: boolean }[];
  /** Some DKIM keys could not be read. */
  incomplete: boolean;
  readAt: number;
}

/** Wire: `AppPasswordView`: never the password. */
export interface MailcowAppPassword {
  id: number;
  name: string;
  protocols: AppProtocol[];
  created: string;
  active: boolean;
}

/** Wire: `AppPasswordList`. */
export interface AppPasswordList {
  mailbox: string;
  appPasswords: MailcowAppPassword[];
}

/** Wire: `QuarantineView`: who, what and why; never the message. */
export interface QuarantineItem {
  id: number;
  sender: string;
  recipient: string;
  subject: string;
  score: number | null;
  action: string;
  virus: boolean;
  created: number;
  /** null: not read (only the newest are). */
  reasons: { name: string; score: number }[] | null;
  /** Reading the reasons failed or ran out of time (Try Again may get them). */
  reasonsFailed: boolean;
}

/** Wire: `QuarantineList`. */
export interface QuarantineList {
  items: QuarantineItem[];
  /** Some items' reasons could not be read. */
  incomplete: boolean;
  readAt: number;
}

/** Wire: `QueueView`. */
export interface QueueItem {
  queueId: string;
  queueName: string;
  arrival: number;
  size: number;
  sender: string;
  recipients: { address: string; reason: string }[];
}

/** Wire: `QueueList`. */
export interface QueueList {
  items: QueueItem[];
  readAt: number;
}

/** Wire: `LogView`. */
export interface LogView {
  kind: LogKind;
  lines: { time: number; level: LogLevel; text: string }[];
  readAt: number;
}

/** Wire: `AuditEntry` (a `mailcow.*` one). */
export interface ChangeEntry {
  id: number;
  at: number;
  actor: string;
  action: string;
  clientIp: string | null;
  details: Record<string, unknown>;
}

/** Wire: `AddMailboxInput`. */
export interface AddMailboxInput {
  localPart: string;
  domain: string;
  name: string;
  quotaMib: number;
  addPerson: boolean;
}

/** Wire: `MailboxAdded`. `linkToken` is shown once (Copy Link). */
export interface MailboxAdded {
  address: string;
  linkToken: string;
  linkExpiresAt: number;
  /** The server's public address to build the link on (null: none configured). */
  linkBase: string | null;
  personAdded: boolean;
  personNotAdded: string | null;
}

/** Wire: `PasswordLinkCreated`. `linkToken` is shown once. */
export interface PasswordLinkCreated {
  linkToken: string;
  expiresAt: number;
  /** Sign-in is blocked until the link is used; using it allows sign-in again. */
  blockedSignIn: boolean;
  /** An administrator blocked sign-in: it stays blocked after the password is set. */
  staysBlocked: boolean;
  /** The server's public address to build the link on (null: none configured). */
  linkBase: string | null;
}

/** Wire: `AppPasswordCreated`. `password` is shown once and never again. */
export interface AppPasswordCreated {
  mailbox: string;
  name: string;
  protocols: AppProtocol[];
  password: string;
}

/** Wire: `ChangeDone`. `already`: Mailcow was already that way; nothing was sent. */
export interface ChangeDone {
  result: "done" | "already";
  /** Open Reset Password links that stopped working with this change (Block Sign-In, Turn Off, Withdraw Link). */
  linksWithdrawn: number;
}

/** Wire: `LinkInfo`. */
export interface LinkInfo {
  mailbox: string;
  expiresAt: number;
}

// ---------------------------------------------------------------- results

/** Why a call did not work. `code` is the server's error code (or `network`). */
export interface MailcowFailure {
  code: string;
  status: number;
  message: string;
  fields: FieldProblem[];
  retryAfterSeconds: number | null;
}

export type MailcowResult<T> =
  | { kind: "ok"; value: T }
  /** A change needs Confirm It Is You first (nothing was sent to Mailcow). */
  | { kind: "confirmRequired" }
  | { kind: "failed"; failure: MailcowFailure };

/** The change may or may not have been made: read before trying again. */
export function outcomeUnknown(f: MailcowFailure): boolean {
  return f.code === "mailcow_outcome_unknown" || f.code === "network";
}

// ---------------------------------------------------------------- client

export interface MailcowClient {
  status(): Promise<MailcowResult<MailcowStatus>>;
  /** Reads version, domains and what the key may do; saves nothing. */
  test(input: ConnectionInput): Promise<MailcowResult<TestResult>>;
  /** Tests again, then saves (a new key or switching changes on needs a fresh proof). */
  saveConnection(input: ConnectionInput): Promise<MailcowResult<MailcowStatus>>;
  setChangesAllowed(allowed: boolean): Promise<MailcowResult<MailcowStatus>>;
  removeConnection(): Promise<MailcowResult<MailcowStatus>>;

  overview(): Promise<MailcowResult<MailcowOverview>>;
  mailboxes(): Promise<MailcowResult<MailboxList>>;
  aliases(): Promise<MailcowResult<AliasList>>;
  domains(): Promise<MailcowResult<DomainList>>;
  appPasswords(mailbox: string): Promise<MailcowResult<AppPasswordList>>;
  quarantine(): Promise<MailcowResult<QuarantineList>>;
  queue(): Promise<MailcowResult<QueueList>>;
  log(kind: LogKind): Promise<MailcowResult<LogView>>;
  changes(): Promise<MailcowResult<ChangeEntry[]>>;

  addMailbox(input: AddMailboxInput): Promise<MailcowResult<MailboxAdded>>;
  setMailboxState(address: string, state: MailboxState): Promise<MailcowResult<ChangeDone>>;
  editMailbox(
    address: string,
    change: { name?: string; quotaMib?: number },
  ): Promise<MailcowResult<ChangeDone>>;
  /** Sends only the settings in `changes` (those the administrator changed). */
  setProtocols(address: string, changes: ProtocolChanges): Promise<MailcowResult<ChangeDone>>;
  passwordLink(address: string, blockSignIn: boolean): Promise<MailcowResult<PasswordLinkCreated>>;
  /** Stops the mailbox's open Reset Password link at once; no change switch needed. */
  withdrawPasswordLink(address: string): Promise<MailcowResult<ChangeDone>>;
  addAlias(
    address: string,
    goto: string[],
    special: SpecialTarget | null,
  ): Promise<MailcowResult<ChangeDone>>;
  editAlias(
    id: number,
    goto: string[],
    special: SpecialTarget | null,
  ): Promise<MailcowResult<ChangeDone>>;
  setAliasState(id: number, active: boolean): Promise<MailcowResult<ChangeDone>>;
  createAppPassword(
    mailbox: string,
    name: string,
    protocols: AppProtocol[],
  ): Promise<MailcowResult<AppPasswordCreated>>;
  setAppPasswordState(
    mailbox: string,
    id: number,
    active: boolean,
  ): Promise<MailcowResult<ChangeDone>>;
  /** Link To Me: needs its own Confirm It Is You every time. `running`: not finished yet. */
  linkToMe(
    address: string,
    allowed: boolean,
  ): Promise<MailcowResult<{ result: "linked" | "running" }>>;
  /** Unlink a mailbox linked with Link To Me; works with changes off too. */
  unlinkFromMe(address: string): Promise<MailcowResult<Unlinked>>;

  /** Administration → Shared Mailboxes; every change needs a fresh Confirm It Is You. */
  sharedMailboxes(): Promise<MailcowResult<SharedMailboxes>>;
  /** `people`: ids of who may open it. */
  shareMailbox(address: string, people: string[]): Promise<MailcowResult<SharedMailboxes>>;
  changeSharedPeople(
    address: string,
    add: string[],
    remove: string[],
  ): Promise<MailcowResult<SharedMailboxes>>;
  stopSharing(address: string): Promise<MailcowResult<SharedMailboxes>>;
  /** Settings → Mail Accounts: the shared mailboxes you were given and added. */
  ownSharedMailboxes(): Promise<MailcowResult<OwnSharedMailboxes>>;
  /** Adds one, or connects it again. `running`: not finished yet. */
  addSharedMailbox(address: string): Promise<MailcowResult<{ result: "linked" | "running" }>>;
  unlinkSharedMailbox(address: string): Promise<MailcowResult<null>>;
  releaseQuarantine(id: number): Promise<MailcowResult<ChangeDone>>;
  /** One message (`queueId`), or every waiting message (null). */
  retryQueue(queueId: string | null): Promise<MailcowResult<ChangeDone>>;

  /** Public: whether a password link still works, and for which mailbox. */
  checkLink(token: string): Promise<MailcowResult<LinkInfo>>;
  /** Public: sets the mailbox password with the link (used once). */
  setPassword(token: string, password: string): Promise<MailcowResult<null>>;
}

export interface MailcowReply {
  status: number;
  headers: Headers;
  body: unknown;
}

/** Sends one request to `/api/v1` (`http.ts`'s transport). */
export type MailcowSend = (
  method: "GET" | "POST" | "PUT",
  path: string,
  csrf: "session" | "none",
  body?: unknown,
) => Promise<MailcowReply>;

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function failureOf(reply: MailcowReply): MailcowFailure {
  const body = isObject(reply.body) ? reply.body : {};
  const fields = Array.isArray(body.fields)
    ? body.fields.flatMap((f: unknown) =>
        isObject(f) &&
        typeof f.field === "string" &&
        typeof f.code === "string" &&
        typeof f.message === "string"
          ? [{ field: f.field, code: f.code, message: f.message }]
          : [],
      )
    : [];
  const retry = body.retryAfterSeconds;
  return {
    code: typeof body.code === "string" ? body.code : "unexpected",
    status: reply.status,
    message:
      typeof body.message === "string" && body.message !== ""
        ? body.message
        : `The server answered with HTTP ${String(reply.status)}.`,
    fields,
    retryAfterSeconds: typeof retry === "number" ? retry : null,
  };
}

const NETWORK: MailcowFailure = {
  code: "network",
  status: 0,
  message: "The WeMailIt server did not answer. Check the connection and try again.",
  fields: [],
  retryAfterSeconds: null,
};

const enc = encodeURIComponent;

/** The HTTP client: the only place that knows these URLs and status codes. */
export class HttpMailcowClient implements MailcowClient {
  private readonly send: MailcowSend;

  constructor(send: MailcowSend) {
    this.send = send;
  }

  private async call<T>(
    method: "GET" | "POST" | "PUT",
    path: string,
    body: unknown,
    ok: number,
    check: (body: unknown) => T,
    csrf: "session" | "none" = method === "GET" ? "none" : "session",
  ): Promise<MailcowResult<T>> {
    let reply: MailcowReply;
    try {
      reply = await this.send(method, path, csrf, body);
    } catch (err: unknown) {
      if (err instanceof ApiError && err.status === 0) return { kind: "failed", failure: NETWORK };
      throw err;
    }
    if (reply.status === ok) return { kind: "ok", value: check(reply.body) };
    const failure = failureOf(reply);
    if (reply.status === 403 && failure.code === "confirm_required")
      return { kind: "confirmRequired" };
    return { kind: "failed", failure };
  }

  private get<T>(path: string, what: string): Promise<MailcowResult<T>> {
    return this.call("GET", path, undefined, 200, (b) => shape<T>(b, what));
  }

  private change(path: string, body: unknown, method: "POST" | "PUT" = "POST") {
    return this.call(method, path, body, 200, (b) => shape<ChangeDone>(b, "the change"));
  }

  status() {
    return this.get<MailcowStatus>("/admin/mailcow", "the Mailcow status");
  }
  test(input: ConnectionInput) {
    return this.call("POST", "/admin/mailcow/test", wire(input), 200, (b) =>
      shape<TestResult>(b, "the test"),
    );
  }
  saveConnection(input: ConnectionInput) {
    return this.call("PUT", "/admin/mailcow/connection", wire(input), 200, (b) =>
      shape<MailcowStatus>(b, "the Mailcow status"),
    );
  }
  setChangesAllowed(allowed: boolean) {
    return this.call("PUT", "/admin/mailcow/changes-allowed", { allowed }, 200, (b) =>
      shape<MailcowStatus>(b, "the Mailcow status"),
    );
  }
  removeConnection() {
    return this.call("POST", "/admin/mailcow/connection/remove", undefined, 200, (b) =>
      shape<MailcowStatus>(b, "the Mailcow status"),
    );
  }

  overview() {
    return this.get<MailcowOverview>("/admin/mailcow/overview", "the overview");
  }
  mailboxes() {
    return this.get<MailboxList>("/admin/mailcow/mailboxes", "the mailboxes");
  }
  aliases() {
    return this.get<AliasList>("/admin/mailcow/aliases", "the aliases");
  }
  domains() {
    return this.get<DomainList>("/admin/mailcow/domains", "the domains");
  }
  appPasswords(mailbox: string) {
    return this.get<AppPasswordList>(
      `/admin/mailcow/mailboxes/${enc(mailbox)}/app-passwords`,
      "the app passwords",
    );
  }
  quarantine() {
    return this.get<QuarantineList>("/admin/mailcow/quarantine", "the quarantine");
  }
  queue() {
    return this.get<QueueList>("/admin/mailcow/queue", "the mail queue");
  }
  log(kind: LogKind) {
    return this.get<LogView>(`/admin/mailcow/logs/${enc(kind)}`, "the log");
  }
  async changes(): Promise<MailcowResult<ChangeEntry[]>> {
    const r = await this.get<{ entries: ChangeEntry[] }>("/admin/mailcow/changes", "the changes");
    return r.kind === "ok" ? { kind: "ok", value: r.value.entries } : r;
  }

  addMailbox(input: AddMailboxInput) {
    const body: AddMailboxInput = {
      localPart: input.localPart,
      domain: input.domain,
      name: input.name,
      quotaMib: input.quotaMib,
      addPerson: input.addPerson,
    };
    return this.call("POST", "/admin/mailcow/mailboxes", body, 200, (b) =>
      shape<MailboxAdded>(b, "the new mailbox"),
    );
  }
  setMailboxState(address: string, state: MailboxState) {
    return this.change(`/admin/mailcow/mailboxes/${enc(address)}/state`, { state });
  }
  editMailbox(address: string, change: { name?: string; quotaMib?: number }) {
    const body: Record<string, unknown> = {};
    if (change.name !== undefined) body.name = change.name;
    if (change.quotaMib !== undefined) body.quotaMib = change.quotaMib;
    return this.change(`/admin/mailcow/mailboxes/${enc(address)}`, body, "PUT");
  }
  setProtocols(address: string, changes: ProtocolChanges) {
    // Only what the administrator changed: a setting left alone is never written back.
    const body: ProtocolChanges = {};
    for (const k of PROTOCOL_KEYS) {
      const v = changes[k];
      if (typeof v === "boolean") body[k] = v;
    }
    return this.change(`/admin/mailcow/mailboxes/${enc(address)}/protocols`, body, "PUT");
  }
  passwordLink(address: string, blockSignIn: boolean) {
    return this.call(
      "POST",
      `/admin/mailcow/mailboxes/${enc(address)}/password-link`,
      { blockSignIn },
      200,
      (b) => shape<PasswordLinkCreated>(b, "the link"),
    );
  }
  withdrawPasswordLink(address: string) {
    return this.change(
      `/admin/mailcow/mailboxes/${enc(address)}/password-link/withdraw`,
      undefined,
    );
  }
  addAlias(address: string, goto: string[], special: SpecialTarget | null) {
    return this.change("/admin/mailcow/aliases", { address, goto, special });
  }
  editAlias(id: number, goto: string[], special: SpecialTarget | null) {
    return this.change(`/admin/mailcow/aliases/${String(id)}`, { goto, special }, "PUT");
  }
  setAliasState(id: number, active: boolean) {
    return this.change(`/admin/mailcow/aliases/${String(id)}/state`, { active });
  }
  createAppPassword(mailbox: string, name: string, protocols: AppProtocol[]) {
    return this.call(
      "POST",
      `/admin/mailcow/mailboxes/${enc(mailbox)}/app-passwords`,
      { name, protocols },
      200,
      (b) => shape<AppPasswordCreated>(b, "the app password"),
    );
  }
  setAppPasswordState(mailbox: string, id: number, active: boolean) {
    return this.change(
      `/admin/mailcow/mailboxes/${enc(mailbox)}/app-passwords/${String(id)}/state`,
      { active },
    );
  }
  linkToMe(address: string, allowed: boolean) {
    return this.call(
      "POST",
      `/admin/mailcow/mailboxes/${enc(address)}/link-to-me`,
      { allowed },
      200,
      (b) => shape<{ result: "linked" | "running" }>(b, "the link"),
    );
  }
  unlinkFromMe(address: string) {
    return this.call(
      "POST",
      `/admin/mailcow/mailboxes/${enc(address)}/unlink-from-me`,
      undefined,
      200,
      (b) => shape<Unlinked>(b, "the unlink"),
    );
  }
  sharedMailboxes() {
    return this.get<SharedMailboxes>("/admin/shared-mailboxes", "the shared mailboxes");
  }
  private shared(path: string, body: unknown) {
    return this.call("POST", `/admin/shared-mailboxes${path}`, body, 200, (b) =>
      shape<SharedMailboxes>(b, "the shared mailboxes"),
    );
  }
  shareMailbox(address: string, people: string[]) {
    return this.shared("", { address, people });
  }
  changeSharedPeople(address: string, add: string[], remove: string[]) {
    return this.shared(`/${enc(address)}/people`, { add, remove });
  }
  stopSharing(address: string) {
    return this.shared(`/${enc(address)}/stop`, undefined);
  }
  ownSharedMailboxes() {
    return this.get<OwnSharedMailboxes>("/account/shared-mailboxes", "your shared mailboxes");
  }
  addSharedMailbox(address: string) {
    return this.call("POST", `/account/shared-mailboxes/${enc(address)}/add`, undefined, 200, (b) =>
      shape<{ result: "linked" | "running" }>(b, "the mailbox"),
    );
  }
  unlinkSharedMailbox(address: string) {
    return this.call(
      "POST",
      `/account/shared-mailboxes/${enc(address)}/unlink`,
      undefined,
      204,
      () => null,
    );
  }
  releaseQuarantine(id: number) {
    return this.change(`/admin/mailcow/quarantine/${String(id)}/release`, undefined);
  }
  retryQueue(queueId: string | null) {
    return this.change("/admin/mailcow/queue/retry", queueId === null ? {} : { queueId });
  }

  checkLink(token: string) {
    return this.call(
      "POST",
      "/mailbox-password/check",
      { token },
      200,
      (b) => shape<LinkInfo>(b, "the link"),
      "none",
    );
  }
  setPassword(token: string, password: string) {
    return this.call("POST", "/mailbox-password/set", { token, password }, 204, () => null, "none");
  }
}

/** The request body for the connection routes: the key only when a new one is sent. */
function wire(input: ConnectionInput): ConnectionInput {
  const body: ConnectionInput = {
    address: input.address,
    keySource: input.keySource,
    changesAllowed: input.changesAllowed,
  };
  if (input.keySource === "new" && input.apiKey !== undefined) body.apiKey = input.apiKey;
  return body;
}

/** An object answer, else an error (the contract test checks the fields). */
// The caller names the answer type; the contract test checks it against the server.
// eslint-disable-next-line @typescript-eslint/no-unnecessary-type-parameters
function shape<T>(body: unknown, what: string): T {
  if (!isObject(body)) throw new ApiError(`Unexpected answer for ${what}`, 200);
  return body as T;
}
