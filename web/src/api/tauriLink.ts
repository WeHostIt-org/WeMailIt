/**
 * The desktop app's WeMailIt server commands (`apps/desktop/src-tauri/src/commands/link.rs`):
 * Settings → WeMailIt Server and the lock screens.
 *
 * Nothing secret reaches the page: the device token and the poll token stay in the app
 * (the token in the system's credential store). The page sees the server address, the
 * code to type in the browser (shown on screen anyway), dates and the lock reason.
 *
 * The link commands answer also while the app is locked: they are the way out of a lock.
 * Every other command answers `403 forbidden` while it is locked.
 *
 * Errors are the server's error body with the status it would have used, as for the
 * account commands (`AccountError`). A WeMailIt server that answered `503` (busy for a
 * moment) is `503 server_busy` with `retryAfterSeconds`, not `502 server_unreachable`.
 */

import { toError } from "./tauriAccounts.ts";

/** Calls one command; resolves with its result, rejects with its error. */
export type LinkInvoke = (command: string, args: Record<string, unknown>) => Promise<unknown>;

/** The link command names, in the order of `LINK_COMMANDS` in `commands/link.rs`. */
export const LINK_COMMAND_NAMES = [
  "link_state",
  "link_check_address",
  "link_start",
  "link_wait",
  "link_open_browser",
  "link_cancel",
  "link_sign_in_again",
  "link_check_now",
  "link_open_account_page",
] as const;

/**
 * The person's own pages on the server that Open In Your Browser opens: the whole allow-list.
 * The app builds the address from its saved link and the page's fixed path; the page never
 * passes an address.
 */
export const ACCOUNT_PAGES = ["mailAccounts", "signInMethods"] as const;
export type AccountPage = (typeof ACCOUNT_PAGES)[number];

/** Wire: `link_open_account_page`. */
export interface AccountPageResult {
  page: AccountPage;
  /** The server's public address and the page's fixed path, for opening it by hand. */
  address: string;
  /** The system handed it to a browser (not that the page loaded). */
  opened: boolean;
}

export type LinkCommand = (typeof LINK_COMMAND_NAMES)[number];

/**
 * Why the app is locked. `offline`: too long without the server; `unknown_to_server`: the
 * server no longer knows the app (Link Again); `check_needed`: the app could not confirm its
 * link on this computer and stays locked until it reaches the server.
 */
export type LockReason =
  | "administrator"
  | "person_blocked"
  | "sign_in_required"
  | "offline"
  | "unknown_to_server"
  | "check_needed";

/** Wire: `link_state`'s `lock`. */
export interface LinkLock {
  reason: LockReason;
  administratorContact: string | null;
  /**
   * An administrator's or blocked person's lock whose link on this computer is lost: it
   * stays; only the administrator can help, or the app is set up again.
   */
  linkLost: boolean;
}

export interface LinkPerson {
  name: string;
  email: string;
}

/** A request waiting for the browser: the code to show. */
export interface PendingLink {
  kind: "link" | "sign_in";
  server: string;
  /** Typed by the person on the page the browser opened (`XXX-XXX`). */
  code: string;
  browserAddress: string;
  /** Unix seconds (the server's clock). */
  expiresAt: number;
}

/** Wire: `link_state`. */
export interface LinkState {
  state: "standalone" | "linked" | "locked";
  server: string | null;
  person: LinkPerson | null;
  /** Unix seconds. */
  linkedAt: number | null;
  /** Unix seconds (the server's clock). */
  lastCheckIn: number | null;
  /** The last check-in did not reach the server. */
  unreachable: boolean;
  /**
   * The last check-in reached the server, which answered `503 server_busy`: it is there but
   * busy for a moment ("The Server Is Busy", never "Cannot Reach"). Never with `unreachable`.
   */
  busy: boolean;
  /** While linked, from the warning time on. */
  offline: { secondsLeft: number; lockAt: number; limitSeconds: number } | null;
  lock: LinkLock | null;
  /** The last unlink by a server, shown while standalone. */
  unlinked: { server: string; at: number } | null;
  pending: PendingLink | null;
}

export type WaitOutcome = "linked" | "denied" | "expired" | "cancelled";

export interface DesktopLinkClient {
  state(): Promise<LinkState>;
  /** The address exactly as it will be used (`https://host`), or an error on `serverAddress`. */
  checkAddress(serverAddress: string): Promise<string>;
  /** Asks the server and opens its page in the browser. */
  start(serverAddress: string): Promise<PendingLink>;
  /** Resolves when the browser step ended. */
  wait(): Promise<{ outcome: WaitOutcome; state: LinkState }>;
  openBrowser(): Promise<void>;
  cancel(): Promise<LinkState>;
  signInAgain(): Promise<PendingLink>;
  /** Try Again: checks in now. */
  checkNow(): Promise<LinkState>;
  /** Open In Your Browser: one of the person's pages on the linked server. */
  openAccountPage(page: AccountPage): Promise<AccountPageResult>;
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

const str = (v: unknown): string | null => (typeof v === "string" ? v : null);
const num = (v: unknown): number | null => (typeof v === "number" && Number.isFinite(v) ? v : null);

class Malformed extends Error {}

const REASONS: readonly LockReason[] = [
  "administrator",
  "person_blocked",
  "sign_in_required",
  "offline",
  "unknown_to_server",
  "check_needed",
];

export function parsePending(value: unknown): PendingLink {
  if (
    !isObject(value) ||
    (value.kind !== "link" && value.kind !== "sign_in") ||
    typeof value.server !== "string" ||
    typeof value.code !== "string" ||
    typeof value.browserAddress !== "string" ||
    num(value.expiresAt) === null
  )
    throw new Malformed();
  return {
    kind: value.kind,
    server: value.server,
    code: value.code,
    browserAddress: value.browserAddress,
    expiresAt: value.expiresAt as number,
  };
}

export function parseLinkState(value: unknown): LinkState {
  if (!isObject(value)) throw new Malformed();
  const state = value.state;
  if (state !== "standalone" && state !== "linked" && state !== "locked") throw new Malformed();
  const person =
    isObject(value.person) &&
    typeof value.person.name === "string" &&
    typeof value.person.email === "string"
      ? { name: value.person.name, email: value.person.email }
      : null;
  const o = value.offline;
  const offline =
    isObject(o) &&
    num(o.secondsLeft) !== null &&
    num(o.lockAt) !== null &&
    num(o.limitSeconds) !== null
      ? {
          secondsLeft: o.secondsLeft as number,
          lockAt: o.lockAt as number,
          limitSeconds: o.limitSeconds as number,
        }
      : null;
  const l = value.lock;
  let lock: LinkState["lock"] = null;
  if (isObject(l)) {
    const reason = REASONS.find((r) => r === l.reason) ?? "administrator";
    lock = {
      reason,
      administratorContact: str(l.administratorContact),
      linkLost: l.linkLost === true,
    };
  }
  // Locked without a reason is still locked.
  if (state === "locked" && !lock)
    lock = { reason: "administrator", administratorContact: null, linkLost: false };
  const u = value.unlinked;
  const unlinked =
    isObject(u) && typeof u.server === "string" && num(u.at) !== null
      ? { server: u.server, at: u.at as number }
      : null;
  return {
    state,
    server: str(value.server),
    person,
    linkedAt: num(value.linkedAt),
    lastCheckIn: num(value.lastCheckIn),
    unreachable: value.unreachable === true,
    // Busy only when the app says so and not also unreachable (an older app sends neither).
    busy: value.busy === true && value.unreachable !== true,
    offline,
    lock,
    unlinked,
    pending: value.pending == null ? null : parsePending(value.pending),
  };
}

const OUTCOMES: readonly WaitOutcome[] = ["linked", "denied", "expired", "cancelled"];

export class TauriLinkClient implements DesktopLinkClient {
  constructor(private readonly invoke: LinkInvoke) {}

  private async call<T>(
    command: LinkCommand,
    args: Record<string, unknown>,
    parse: (v: unknown) => T,
  ): Promise<T> {
    let answer: unknown;
    try {
      answer = await this.invoke(command, args);
    } catch (err) {
      throw toError(err);
    }
    try {
      return parse(answer);
    } catch {
      throw toError(null);
    }
  }

  state(): Promise<LinkState> {
    return this.call("link_state", {}, parseLinkState);
  }

  checkAddress(serverAddress: string): Promise<string> {
    return this.call("link_check_address", { serverAddress }, (v) => {
      if (!isObject(v) || typeof v.serverAddress !== "string") throw new Malformed();
      return v.serverAddress;
    });
  }

  start(serverAddress: string): Promise<PendingLink> {
    return this.call("link_start", { serverAddress }, parsePending);
  }

  wait(): Promise<{ outcome: WaitOutcome; state: LinkState }> {
    return this.call("link_wait", {}, (v) => {
      if (!isObject(v)) throw new Malformed();
      const outcome = OUTCOMES.find((o) => o === v.outcome);
      if (!outcome) throw new Malformed();
      return { outcome, state: parseLinkState(v.state) };
    });
  }

  openBrowser(): Promise<void> {
    return this.call("link_open_browser", {}, () => undefined);
  }

  cancel(): Promise<LinkState> {
    return this.call("link_cancel", {}, parseLinkState);
  }

  signInAgain(): Promise<PendingLink> {
    return this.call("link_sign_in_again", {}, parsePending);
  }

  checkNow(): Promise<LinkState> {
    return this.call("link_check_now", {}, parseLinkState);
  }

  openAccountPage(page: AccountPage): Promise<AccountPageResult> {
    return this.call("link_open_account_page", { page }, parseAccountPageResult);
  }
}

export function parseAccountPageResult(value: unknown): AccountPageResult {
  if (!isObject(value) || typeof value.address !== "string" || typeof value.opened !== "boolean")
    throw new Malformed();
  const page = ACCOUNT_PAGES.find((p) => p === value.page);
  if (!page) throw new Malformed();
  return { page, address: value.address, opened: value.opened };
}
