/**
 * Reset WeMailIt Password (design/mockups/admin-password-reset.html): the wire shapes of
 * `/admin/people/{id}/password-link*`, the person's public page (`/set-password/*`) and
 * the notice at their next sign-in (`/account/password-link-notice*`), and the client the
 * screens use.
 *
 * The one secret that comes back is the link's token, in the answer of `make`: shown once
 * to the administrator and kept only in component state. The person's new password goes
 * only to `setPassword`.
 */

import { ApiError, type FieldProblem } from "./types.ts";

/** Wire: `PasswordLinkRefusal`. Why no link can be made for this person. */
export type PasswordLinkRefusal =
  | "yourself"
  | "no_password"
  | "blocked"
  /** An administrator, from the recovery sign-in (security review H1). */
  | "administrator_from_recovery"
  /** You are an administrator through a single sign-on group, they are not. */
  | "administrator_out_of_reach";

/** Wire: `OpenPasswordLink`. */
export interface OpenPasswordLink {
  createdAt: number;
  expiresAt: number;
  /** The administrator's name, or "server command". */
  madeBy: string;
  stoppedPassword: boolean;
}

/** Wire: `PasswordLinkStatus` (`GET /admin/people/{id}/password-link`). */
export interface PasswordLinkStatus {
  id: string;
  name: string;
  email: string;
  administrator: boolean;
  twoStepOn: boolean;
  refused: PasswordLinkRefusal | null;
  openLink: OpenPasswordLink | null;
  passwordStoppedAt: number | null;
  linkedDesktopApps: number;
  /** Null from the recovery sign-in: it reads only the number. */
  linkedDesktopAppNames: string[] | null;
  passkeys: number;
  mailcowConnected: boolean;
  recovery: boolean;
}

/** Wire: `PasswordLinkMade`. `linkToken` is shown once. */
export interface PasswordLinkMade {
  linkToken: string;
  expiresAt: number;
  passwordStopped: boolean;
  linkBase: string | null;
}

/** Wire: `PasswordLinkInfo` (`POST /set-password/check`). */
export interface PasswordLinkInfo {
  email: string;
  expiresAt: number;
}

/** Wire: `PasswordLinkNotice`. */
export interface PasswordLinkNotice {
  madeBy: string;
  madeAt: number;
  setAt: number;
  fromLabel: string | null;
  fromIp: string | null;
  passkeys: number;
}

/** Why a call did not work. `code` is the server's error code (or `network`). */
export interface PasswordLinkFailure {
  code: string;
  status: number;
  message: string;
  fields: FieldProblem[];
  retryAfterSeconds: number | null;
}

export type PasswordLinkResult<T> =
  | { kind: "ok"; value: T }
  /** A fresh Confirm It Is You is needed first (nothing was made). */
  | { kind: "confirmRequired" }
  | { kind: "failed"; failure: PasswordLinkFailure };

export interface PasswordLinksClient {
  /** GET /admin/people/{id}/password-link. */
  status(userId: string): Promise<PasswordLinkResult<PasswordLinkStatus>>;
  /** POST /admin/people/{id}/password-link (needs a fresh proof). */
  make(
    userId: string,
    stopCurrentPassword: boolean,
    reason: string | null,
  ): Promise<PasswordLinkResult<PasswordLinkMade>>;
  /** POST /admin/people/{id}/password-link/withdraw. */
  withdraw(userId: string): Promise<PasswordLinkResult<null>>;
  /** Public: whether a link still works, and for which account. */
  checkLink(token: string): Promise<PasswordLinkResult<PasswordLinkInfo>>;
  /** Public: sets the WeMailIt password with the link (used once; does not sign in). */
  setPassword(token: string, password: string): Promise<PasswordLinkResult<null>>;
  /** GET /account/password-link-notice: null when there is none to show. */
  notice(): Promise<PasswordLinkResult<PasswordLinkNotice | null>>;
  /** POST /account/password-link-notice/dismiss. */
  dismissNotice(): Promise<PasswordLinkResult<null>>;
}

export interface PasswordLinkReply {
  status: number;
  headers: Headers;
  body: unknown;
}

/** Sends one request to `/api/v1` (`http.ts`'s transport). */
export type PasswordLinkSend = (
  method: "GET" | "POST",
  path: string,
  csrf: "session" | "none",
  body?: unknown,
) => Promise<PasswordLinkReply>;

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function failureOf(reply: PasswordLinkReply): PasswordLinkFailure {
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

/** The WeMailIt server could not be reached. */
export const NETWORK_FAILURE: PasswordLinkFailure = {
  code: "network",
  status: 0,
  message: "The WeMailIt server could not be reached.",
  fields: [],
  retryAfterSeconds: null,
};

/** The answer's object (its shape is the server's contract, checked by contract.test.ts). */
function shape(body: unknown, what: string): Record<string, unknown> {
  if (!isObject(body)) throw new ApiError(`Unexpected answer for ${what}`, 200);
  return body;
}

const enc = encodeURIComponent;

/** The HTTP client: the only place that knows these URLs and status codes. */
export class HttpPasswordLinksClient implements PasswordLinksClient {
  private readonly send: PasswordLinkSend;

  constructor(send: PasswordLinkSend) {
    this.send = send;
  }

  private async call<T>(
    method: "GET" | "POST",
    path: string,
    body: unknown,
    ok: number,
    check: (body: unknown) => T,
    csrf: "session" | "none" = method === "GET" ? "none" : "session",
  ): Promise<PasswordLinkResult<T>> {
    let reply: PasswordLinkReply;
    try {
      reply = await this.send(method, path, csrf, body);
    } catch (err: unknown) {
      if (err instanceof ApiError && err.status === 0)
        return { kind: "failed", failure: NETWORK_FAILURE };
      throw err;
    }
    if (reply.status === ok) return { kind: "ok", value: check(reply.body) };
    const failure = failureOf(reply);
    if (reply.status === 403 && failure.code === "confirm_required")
      return { kind: "confirmRequired" };
    return { kind: "failed", failure };
  }

  status(userId: string) {
    return this.call(
      "GET",
      `/admin/people/${enc(userId)}/password-link`,
      undefined,
      200,
      (b) => shape(b, "the password link state") as unknown as PasswordLinkStatus,
    );
  }

  make(userId: string, stopCurrentPassword: boolean, reason: string | null) {
    const body: { stopCurrentPassword: boolean; reason?: string } = { stopCurrentPassword };
    if (reason !== null) body.reason = reason;
    return this.call(
      "POST",
      `/admin/people/${enc(userId)}/password-link`,
      body,
      200,
      (b) => shape(b, "the password link") as unknown as PasswordLinkMade,
    );
  }

  withdraw(userId: string) {
    return this.call(
      "POST",
      `/admin/people/${enc(userId)}/password-link/withdraw`,
      undefined,
      204,
      () => null,
    );
  }

  checkLink(token: string) {
    return this.call(
      "POST",
      "/set-password/check",
      { token },
      200,
      (b) => shape(b, "the link") as unknown as PasswordLinkInfo,
      "none",
    );
  }

  setPassword(token: string, password: string) {
    return this.call("POST", "/set-password/set", { token, password }, 204, () => null, "none");
  }

  notice() {
    return this.call("GET", "/account/password-link-notice", undefined, 200, (b) => {
      const body = shape(b, "the notice");
      return isObject(body.notice) ? (body.notice as unknown as PasswordLinkNotice) : null;
    });
  }

  dismissNotice() {
    return this.call("POST", "/account/password-link-notice/dismiss", undefined, 204, () => null);
  }
}

/** The link to give the person: the token stays after `#` (never sent to a server). */
export function passwordLinkUrl(made: PasswordLinkMade, origin: string): string {
  const base = (made.linkBase ?? origin).replace(/\/+$/, "");
  return `${base}/set-password#${made.linkToken}`;
}
