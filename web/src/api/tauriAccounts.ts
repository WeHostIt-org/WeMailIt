/**
 * The desktop app's account commands (`apps/desktop/src-tauri/src/commands/accounts.rs`):
 * the Accounts screens and First Time Setup add, change the password of and remove the
 * mail accounts on this computer.
 *
 * Passwords go into the arguments of `add` and `changePassword` only (`updateServers`
 * uses the saved ones). They are never
 * kept here, never returned and never part of an error; callers clear them from their
 * own state as soon as the call settles.
 *
 * Errors are the server's error body with the status it would have used, as for the mail
 * commands. A rejection that is not a command's error (Tauri refused the call, the app is
 * closing) becomes a 500 `internal` error.
 */

import { parseMailSettingsLookup } from "./lookup.ts";
import { ApiError, type FieldProblem, type MailSettingsLookup } from "./types.ts";

/** Calls one command; resolves with its result, rejects with its error. */
export type AccountInvoke = (command: string, args: Record<string, unknown>) => Promise<unknown>;

export type Security = "tls" | "starttls";

/** The server's `Endpoint`. */
export interface Endpoint {
  host: string;
  port: number;
  security: Security;
}

/** What the last sync or check of an account found (kept across restarts). */
export type AccountStatus = "connected" | "password_needed" | "cannot_connect";

export interface DesktopAccount {
  id: string;
  email: string;
  displayName: string;
  /** One host with IMAP 993 TLS and SMTP 587 STARTTLS, or anything else. */
  kind: "mailcow" | "imap";
  imap: Endpoint;
  smtp: Endpoint;
  /** Latest successful sync (Unix seconds), or null. */
  lastSyncedAt: number | null;
  /** Null until the account is first synced or checked. */
  state: { status: AccountStatus; at: number } | null;
  /**
   * Server Settings → Filters (ManageSieve): the account's own filter server; null: the
   * IMAP host on port 4190.
   */
  filterServer?: FilterServer | null | undefined;
}

/** A filter server (ManageSieve, always STARTTLS). */
export interface FilterServer {
  host: string;
  port: number;
}

/** `account_detect`: the Mailcow layout of the address's domain, and whether it answered. */
export interface DetectedSettings {
  found: boolean;
  imap: Endpoint;
  smtp: Endpoint;
}

export interface AddAccountRequest {
  displayName: string;
  email: string;
  password: string;
  /**
   * A separate password for sending (the Outgoing Password field); null or absent: the
   * mailbox password is used for sending too.
   */
  smtpPassword?: string | null | undefined;
  /** Both or neither: without them the Mailcow layout of the address's domain is used. */
  servers?: { imap: Endpoint; smtp: Endpoint } | undefined;
  /** A login name other than the email address (Login Name); absent or null: the address. */
  username?: string | null | undefined;
  /**
   * Server hosts that came from a lookup (Use These Settings) and are still in use, even
   * after other edits (sec N1), and the ones Use A Server On A Private Network named and
   * freed (sec N5, per host). The desktop app refuses a private address for every other
   * host in `hosts`, checked at each connection of the add.
   */
  lookedUp?: { hosts: string[]; privateHosts: string[] } | undefined;
}

/** A command's error, with the fields it names. */
export class AccountError extends ApiError {
  readonly fields: readonly FieldProblem[];

  constructor(
    message: string,
    status: number,
    code: string,
    fields: readonly FieldProblem[] = [],
    retryAfterSeconds?: number,
  ) {
    super(message, status, code, retryAfterSeconds);
    this.name = "AccountError";
    this.fields = fields;
  }

  /** The problem with `field`, if the command named one. */
  field(field: string): FieldProblem | undefined {
    return this.fields.find((f) => f.field === field);
  }
}

export interface DesktopAccountsClient {
  list(): Promise<DesktopAccount[]>;
  detect(email: string): Promise<DetectedSettings>;
  /**
   * `account_lookup`: the settings the address's domain publishes, as a suggestion (nothing
   * is signed in to). Stopped by `cancelAdd` (`409 conflict`). Absent: only `detect` is used.
   */
  lookup?(email: string): Promise<MailSettingsLookup>;
  add(request: AddAccountRequest): Promise<DesktopAccount>;
  /** Stops the running check of `add`, while it can still be stopped. */
  cancelAdd(): Promise<void>;
  /** `smtpPassword` null: the new password is used for sending too. */
  changePassword(
    accountId: string,
    password: string,
    smtpPassword: string | null,
  ): Promise<DesktopAccount>;
  remove(accountId: string): Promise<void>;
  /**
   * Server Settings: checks the new servers with the saved passwords, then saves them.
   * `mailRemoved`: the IMAP host changed, so the downloaded mail was removed.
   */
  updateServers(
    accountId: string,
    imap: Endpoint,
    smtp: Endpoint,
  ): Promise<{ account: DesktopAccount; mailRemoved: boolean }>;
  /**
   * Server Settings → Filters (ManageSieve): the account's own filter server, or null for
   * the default (the IMAP host on 4190). A new host is confirmed in the app's own dialog
   * first (declined: `409 conflict`); nothing is contacted.
   */
  setFilterServer?(accountId: string, server: FilterServer | null): Promise<DesktopAccount>;
}

const NO_ANSWER = "The desktop app did not answer.";

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function fieldProblems(value: unknown): FieldProblem[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap((f: unknown) =>
    isObject(f) &&
    typeof f.field === "string" &&
    typeof f.code === "string" &&
    typeof f.message === "string"
      ? [{ field: f.field, code: f.code, message: f.message }]
      : [],
  );
}

/** A rejection as an `AccountError` (also used by the link commands, `tauriLink.ts`). */
export function toError(err: unknown): AccountError {
  if (
    isObject(err) &&
    typeof err.status === "number" &&
    Number.isInteger(err.status) &&
    err.status >= 400 &&
    err.status <= 599 &&
    typeof err.code === "string"
  ) {
    return new AccountError(
      typeof err.message === "string" ? err.message : NO_ANSWER,
      err.status,
      err.code,
      fieldProblems(err.fields),
      typeof err.retryAfterSeconds === "number" ? err.retryAfterSeconds : undefined,
    );
  }
  return new AccountError(NO_ANSWER, 500, "internal");
}

const malformed = () => new AccountError(NO_ANSWER, 500, "internal");

function endpoint(value: unknown): Endpoint {
  if (
    isObject(value) &&
    typeof value.host === "string" &&
    typeof value.port === "number" &&
    (value.security === "tls" || value.security === "starttls")
  )
    return { host: value.host, port: value.port, security: value.security };
  throw malformed();
}

const STATUSES: readonly AccountStatus[] = ["connected", "password_needed", "cannot_connect"];

function account(value: unknown): DesktopAccount {
  if (
    !isObject(value) ||
    typeof value.id !== "string" ||
    typeof value.email !== "string" ||
    typeof value.displayName !== "string"
  )
    throw malformed();
  const state = value.state;
  return {
    id: value.id,
    email: value.email,
    displayName: value.displayName,
    kind: value.kind === "mailcow" ? "mailcow" : "imap",
    imap: endpoint(value.imap),
    smtp: endpoint(value.smtp),
    lastSyncedAt: typeof value.lastSyncedAt === "number" ? value.lastSyncedAt : null,
    state:
      isObject(state) &&
      STATUSES.includes(state.status as AccountStatus) &&
      typeof state.at === "number"
        ? { status: state.status as AccountStatus, at: state.at }
        : null,
    filterServer: filterServerOf(value.filterServer),
  };
}

function filterServerOf(value: unknown): FilterServer | null {
  if (
    isObject(value) &&
    typeof value.host === "string" &&
    typeof value.port === "number" &&
    Number.isInteger(value.port)
  )
    return { host: value.host, port: value.port };
  return null;
}

/** A server id (a string) as a command argument: a positive whole number. */
function accountId(value: string): number {
  const n = /^[1-9][0-9]{0,15}$/.test(value) ? Number(value) : NaN;
  if (!Number.isSafeInteger(n)) throw new AccountError("Not found.", 404, "not_found");
  return n;
}

const tauriInvoke: AccountInvoke = async (command, args) => {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke(command, args);
};

/** The account commands through Tauri's `invoke`. */
export class TauriAccountsClient implements DesktopAccountsClient {
  constructor(private readonly invoke: AccountInvoke = tauriInvoke) {}

  private async call(command: string, args: Record<string, unknown>): Promise<unknown> {
    try {
      return await this.invoke(command, args);
    } catch (err) {
      throw toError(err);
    }
  }

  async list(): Promise<DesktopAccount[]> {
    const value = await this.call("account_list", {});
    if (!Array.isArray(value)) throw malformed();
    return value.map(account);
  }

  async detect(email: string): Promise<DetectedSettings> {
    const value = await this.call("account_detect", { email });
    if (!isObject(value) || typeof value.found !== "boolean") throw malformed();
    return { found: value.found, imap: endpoint(value.imap), smtp: endpoint(value.smtp) };
  }

  async lookup(email: string): Promise<MailSettingsLookup> {
    const lookup = parseMailSettingsLookup(await this.call("account_lookup", { email }));
    if (!lookup) throw malformed();
    return lookup;
  }

  async add(request: AddAccountRequest): Promise<DesktopAccount> {
    return account(
      await this.call("account_add", {
        displayName: request.displayName,
        email: request.email,
        password: request.password,
        smtpPassword: request.smtpPassword ?? null,
        ...(request.servers ? { imap: request.servers.imap, smtp: request.servers.smtp } : {}),
        ...(request.username ? { username: request.username } : {}),
        ...(request.servers && request.lookedUp ? { lookedUp: request.lookedUp } : {}),
      }),
    );
  }

  async cancelAdd(): Promise<void> {
    await this.call("account_add_cancel", {});
  }

  async changePassword(
    id: string,
    password: string,
    smtpPassword: string | null,
  ): Promise<DesktopAccount> {
    return account(
      await this.call("account_change_password", {
        accountId: accountId(id),
        password,
        smtpPassword,
      }),
    );
  }

  async remove(id: string): Promise<void> {
    await this.call("account_remove", { accountId: accountId(id) });
  }

  async updateServers(
    id: string,
    imap: Endpoint,
    smtp: Endpoint,
  ): Promise<{ account: DesktopAccount; mailRemoved: boolean }> {
    const value = await this.call("account_update_servers", {
      accountId: accountId(id),
      imap: { host: imap.host, port: imap.port, security: imap.security },
      smtp: { host: smtp.host, port: smtp.port, security: smtp.security },
    });
    if (!isObject(value) || typeof value.mailRemoved !== "boolean") throw malformed();
    return { account: account(value.account), mailRemoved: value.mailRemoved };
  }

  async setFilterServer(id: string, server: FilterServer | null): Promise<DesktopAccount> {
    return account(
      await this.call("account_set_filter_server", {
        accountId: accountId(id),
        server: server ? { host: server.host, port: server.port } : null,
      }),
    );
  }
}
