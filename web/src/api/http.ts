/**
 * The setup, sign-in and mail clients over HTTP, following the server's contract in
 * `api/openapi.json`: JSON under `/api/v1`, `HttpOnly` cookie sessions, and the
 * `X-CSRF-Token` header on every POST with a session or setup session.
 *
 * This is the only module that knows endpoint paths, status codes and error bodies. When
 * the server's API changes, adapt the mapping here (and the fake); the rest of the UI only
 * sees the interfaces in `types.ts`. `contract.test.ts` checks the requests and the fake's
 * answers against `api/openapi.json`.
 *
 * CSRF tokens: the server returns one in the body of `POST /setup/session` (setup
 * session) and of every response that signs someone in or reads the session (`csrfToken`).
 * They are kept in this object's memory only, never in storage, cookies or URLs. After a
 * page reload `GET /auth/session` (which the app calls at start) returns the token again.
 *
 * Nothing here logs, caches or stores request bodies: they can hold passwords, the client
 * secret, the Mailcow API key or the Setup Code. Mail is fetched with `cache: "no-store"`
 * like every request and kept only in component state; message bodies are plain text.
 */

import {
  ApiError,
  type ApiClients,
  type AuthClient,
  type CheckResult,
  type CompleteSetupResult,
  type FieldProblem,
  type LoginKind,
  type LoginResult,
  type ConversationPageWire,
  type ConversationWire,
  type MailAccountWire,
  type MailClient,
  type MailFolderWire,
  type MailLimits,
  type MessageBodyWire,
  type MethodAvailability,
  type SendRequestWire,
  type SendResult,
  type SentCopyStatus,
  type SentCopyWire,
  type SyncResult,
  type SessionUser,
  type SetupClient,
  type SetupCompleteRequest,
  type SetupSessionResult,
  type SetupStatus,
  type SignInMethods,
  type SsoTestRequest,
} from "./types.ts";

export const API_BASE = "/api/v1";

const CSRF_HEADER = "X-CSRF-Token";

/** Which CSRF token a request needs: the setup session's, the session's, or none. */
type Csrf = "setup" | "session" | "none";

interface Reply {
  status: number;
  headers: Headers;
  body: unknown;
}

type Json = Record<string, unknown>;

function isObject(value: unknown): value is Json {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function str(value: unknown): string | undefined {
  return typeof value === "string" ? value : undefined;
}

/** `code` of the server's `ApiError` body. */
export function errorCode(body: unknown): string | undefined {
  return isObject(body) ? str(body.code) : undefined;
}

function errorMessage(body: unknown): string {
  return (isObject(body) ? str(body.message) : undefined) ?? "";
}

function errorFields(body: unknown): FieldProblem[] {
  if (!isObject(body) || !Array.isArray(body.fields)) return [];
  return body.fields.flatMap((f: unknown) => {
    if (!isObject(f)) return [];
    const field = str(f.field);
    const code = str(f.code);
    const message = str(f.message);
    return field !== undefined && code !== undefined && message !== undefined
      ? [{ field, code, message }]
      : [];
  });
}

/** Seconds to wait from a 429: `retryAfterSeconds` in the body, else `Retry-After`. */
function retryAfter(reply: Reply): number {
  const fromBody = isObject(reply.body) ? reply.body.retryAfterSeconds : undefined;
  const fromHeader = Number(reply.headers.get("Retry-After") ?? Number.NaN);
  const seconds =
    typeof fromBody === "number" ? fromBody : Number.isFinite(fromHeader) ? fromHeader : 60;
  return Math.max(1, Math.ceil(seconds));
}

function unexpected(reply: Reply, what: string): ApiError {
  return new ApiError(
    `${what} failed with HTTP ${String(reply.status)}`,
    reply.status,
    errorCode(reply.body),
  );
}

export interface HttpOptions {
  fetch?: typeof fetch;
  /** Origin used for redirect URLs shown to administrators. */
  origin?: string;
}

/** One connection to the server: sends requests and remembers the CSRF tokens. */
class Transport {
  private readonly tokens: Record<Exclude<Csrf, "none">, string | null> = {
    setup: null,
    session: null,
  };
  private readonly fetchImpl: typeof fetch;

  constructor(fetchImpl: typeof fetch) {
    this.fetchImpl = fetchImpl;
  }

  /** Remembers the `csrfToken` of a successful response for `kind`. */
  remember(kind: Exclude<Csrf, "none">, body: unknown): void {
    const token = isObject(body) ? str(body.csrfToken) : undefined;
    if (token) this.tokens[kind] = token;
  }

  forget(kind: Exclude<Csrf, "none">): void {
    this.tokens[kind] = null;
  }

  async request(method: "GET" | "POST", path: string, csrf: Csrf, body?: unknown): Promise<Reply> {
    const headers: Record<string, string> = { Accept: "application/json" };
    if (body !== undefined) headers["Content-Type"] = "application/json";
    if (csrf !== "none") {
      const token = this.tokens[csrf];
      if (token) headers[CSRF_HEADER] = token;
    }
    let res: Response;
    try {
      res = await this.fetchImpl(`${API_BASE}${path}`, {
        method,
        headers,
        credentials: "same-origin",
        cache: "no-store",
        ...(body === undefined ? {} : { body: JSON.stringify(body) }),
      });
    } catch {
      throw new ApiError("Cannot reach the server", 0);
    }
    let parsed: unknown = null;
    if (res.headers.get("Content-Type")?.includes("json")) {
      try {
        parsed = await res.json();
      } catch {
        parsed = null;
      }
    }
    return { status: res.status, headers: res.headers, body: parsed };
  }
}

// ---------------------------------------------------------------- parsing

/** `SessionResponse` → the signed-in person. */
export function parseSession(body: unknown): SessionUser | null {
  if (!isObject(body) || !isObject(body.user) || !isObject(body.session)) return null;
  const { user, session } = body;
  const email = str(user.email);
  if (!email) return null;
  return {
    email,
    name: str(user.name) ?? email,
    administrator: user.role === "administrator",
    recovery: session.kind === "recovery",
  };
}

function availability(value: unknown): MethodAvailability {
  if (!isObject(value) || value.enabled !== true) return "off";
  return value.available === true ? "on" : "notAvailable";
}

/** `AuthMethodsResponse` → what the sign-in page offers. */
export function parseSignInMethods(body: unknown): SignInMethods {
  if (!isObject(body)) throw new ApiError("Unexpected sign-in methods from the server", 200);
  const mailbox = body.mailboxLogin;
  const domains =
    isObject(mailbox) && Array.isArray(mailbox.allowedDomains) ? mailbox.allowedDomains : [];
  const sso = body.singleSignOn;
  const providers =
    isObject(sso) && sso.enabled === true && Array.isArray(sso.providers) ? sso.providers : [];
  return {
    local: availability(body.localAccounts),
    mailbox: availability(mailbox),
    mailboxDomains: domains.filter((d): d is string => typeof d === "string"),
    sso: providers.flatMap((p: unknown) => {
      if (!isObject(p)) return [];
      const id = str(p.slug);
      const name = str(p.buttonName);
      return id && name ? [{ id, name, available: p.available === true }] : [];
    }),
  };
}

// ---------------------------------------------------------------- clients

/** 501 → not available yet; 422 → the server's message for the field. */
function checkResult(reply: Reply, what: string): CheckResult {
  if (reply.status === 501) return { kind: "notAvailable", message: errorMessage(reply.body) };
  if (reply.status === 422) {
    const field = errorFields(reply.body)[0];
    return { kind: "invalid", message: field?.message ?? errorMessage(reply.body) };
  }
  throw unexpected(reply, what);
}

class HttpSetupClient implements SetupClient {
  private readonly http: Transport;
  private readonly origin: string;

  constructor(http: Transport, origin: string) {
    this.http = http;
    this.origin = origin;
  }

  /** GET /setup/status → 200 `SetupStatus`. Anything else throws. */
  async getStatus(): Promise<SetupStatus> {
    const reply = await this.http.request("GET", "/setup/status", "none");
    if (
      reply.status === 200 &&
      isObject(reply.body) &&
      typeof reply.body.setupRequired === "boolean"
    )
      return { setupRequired: reply.body.setupRequired };
    throw unexpected(reply, "Setup status");
  }

  /**
   * POST /setup/session { setupCode } → 200 `SetupSessionResponse` (cookie + csrfToken);
   * 401 `invalid_setup_code` / `setup_code_replaced`; 409 `setup_completed`; 429.
   */
  async startSession(setupCode: string): Promise<SetupSessionResult> {
    const reply = await this.http.request("POST", "/setup/session", "none", { setupCode });
    if (reply.status === 200) {
      this.http.remember("setup", reply.body);
      return { kind: "ok" };
    }
    const code = errorCode(reply.body);
    if (reply.status === 401 && code === "setup_code_replaced") return { kind: "replaced" };
    if (reply.status === 401) return { kind: "invalid" };
    if (reply.status === 409) return { kind: "alreadyComplete" };
    if (reply.status === 429) return { kind: "throttled", retryAfterSeconds: retryAfter(reply) };
    throw unexpected(reply, "Checking the Setup Code");
  }

  /** POST /setup/mail-server/detect { host } → 501 `not_available_yet` or 422 (`host`). */
  async detectMailServer(host: string): Promise<CheckResult> {
    const reply = await this.http.request("POST", "/setup/mail-server/detect", "setup", { host });
    return checkResult(reply, "Detecting the mail server");
  }

  /** POST /setup/sso/test { type, issuer? } → 501 `not_available_yet` or 422 (`issuer`). */
  async testSso(request: SsoTestRequest): Promise<CheckResult> {
    const reply = await this.http.request("POST", "/setup/sso/test", "setup", request);
    return checkResult(reply, "Testing the provider");
  }

  /**
   * POST /setup/complete `SetupCompleteRequest` → 200 `SessionResponse` (signed in);
   * 401 `setup_session_required` / 403 `csrf_rejected` (enter the code again);
   * 409 `setup_completed`; 422 `validation_failed` with `fields`; 400 `invalid_body`.
   */
  async complete(request: SetupCompleteRequest): Promise<CompleteSetupResult> {
    const reply = await this.http.request("POST", "/setup/complete", "setup", request);
    if (reply.status === 200) {
      const user = parseSession(reply.body);
      if (!user) throw unexpected(reply, "Saving the setup");
      this.http.forget("setup");
      this.http.remember("session", reply.body);
      return { kind: "ok", user };
    }
    if (reply.status === 401 || reply.status === 403) {
      this.http.forget("setup");
      return { kind: "sessionExpired" };
    }
    if (reply.status === 409) return { kind: "alreadyComplete" };
    if (reply.status === 400 || reply.status === 422)
      return {
        kind: "invalid",
        message: errorMessage(reply.body),
        fields: errorFields(reply.body),
      };
    throw unexpected(reply, "Saving the setup");
  }

  /** The redirect path the server reports for a provider (`redirectPath`) on this origin. */
  ssoRedirectUrl(slug: string): string {
    return `${this.origin}/auth/oidc/${slug}/callback`;
  }
}

class HttpAuthClient implements AuthClient {
  private readonly http: Transport;

  constructor(http: Transport) {
    this.http = http;
  }

  /** GET /auth/methods → 200 `AuthMethodsResponse`. */
  async getMethods(): Promise<SignInMethods> {
    const reply = await this.http.request("GET", "/auth/methods", "none");
    if (reply.status !== 200) throw unexpected(reply, "Loading sign-in methods");
    return parseSignInMethods(reply.body);
  }

  /** GET /auth/session → 200 `SessionResponse` (also refreshes the CSRF token), 401 signed out. */
  async getSession(): Promise<SessionUser | null> {
    const reply = await this.http.request("GET", "/auth/session", "none");
    if (reply.status === 401) {
      this.http.forget("session");
      return null;
    }
    const user = reply.status === 200 ? parseSession(reply.body) : null;
    if (!user) throw unexpected(reply, "Checking the session");
    this.http.remember("session", reply.body);
    return user;
  }

  /**
   * POST /auth/login or /auth/recovery { email, password } → 200 `SessionResponse`;
   * 401 `invalid_credentials`; 403 `method_disabled`; 429 with `retryAfterSeconds`.
   */
  private async signIn(
    path: string,
    body: { email: string; password: string; method?: "mailbox_login" },
  ): Promise<LoginResult> {
    const reply = await this.http.request("POST", path, "none", body);
    if (reply.status === 200) {
      const user = parseSession(reply.body);
      if (!user) throw unexpected(reply, "Signing in");
      this.http.remember("session", reply.body);
      return { kind: "ok", user };
    }
    if (reply.status === 401) return { kind: "invalid" };
    if (reply.status === 429) return { kind: "throttled", retryAfterSeconds: retryAfter(reply) };
    if (reply.status === 403 && errorCode(reply.body) === "method_disabled")
      return { kind: "notAvailable" };
    throw unexpected(reply, "Signing in");
  }

  /**
   * Both kinds sign in through POST /auth/login. A mailbox sign-in says so with
   * `method: "mailbox_login"`: the server checks the password with the mail server and
   * never falls back to the WeMailIt password (nor the other way round). Every failure
   * of a mailbox sign-in is the same 401.
   */
  login(kind: LoginKind, email: string, password: string): Promise<LoginResult> {
    return kind === "mailbox"
      ? this.signIn("/auth/login", { email, password, method: "mailbox_login" })
      : this.signIn("/auth/login", { email, password });
  }

  recover(email: string, password: string): Promise<LoginResult> {
    return this.signIn("/auth/recovery", { email, password });
  }

  /** POST /auth/logout → 204 (401: already signed out, also fine). */
  async logout(): Promise<void> {
    const reply = await this.http.request("POST", "/auth/logout", "session");
    if (reply.status === 204 || reply.status === 401) {
      this.http.forget("session");
      return;
    }
    throw unexpected(reply, "Signing out");
  }
}

/**
 * A failed mail request as an `ApiError` with a message that can be shown as it is. The
 * server's own texts are not shown: they are fixed, but the client keeps its wording in
 * one place.
 */
function mailFailure(reply: Reply, what: string): ApiError {
  const code = errorCode(reply.body);
  const text = ((): string => {
    switch (reply.status) {
      case 401:
        return "Your session has ended. Sign in again.";
      case 403:
        return "The recovery sign-in cannot open mail. Sign out and sign in normally to read your mail.";
      case 404:
        return "This item is no longer available. Sync to bring the list up to date.";
      case 413:
        return "This message is too large to show.";
      case 422:
        return code === "mail_authentication_failed"
          ? "The mail server no longer accepts the saved password. Sign out and sign in with your Mail Account again."
          : `${what} failed: the server refused the request.`;
      case 429:
        return "Too many requests. Wait a moment and try again.";
      case 502:
        return "The mail server cannot be reached right now. Try again later.";
      case 504:
        return "The mail server did not answer in time. Try again later.";
      default:
        return `${what} failed with HTTP ${String(reply.status)}.`;
    }
  })();
  return new ApiError(text, reply.status, code);
}

/** `body` when it is an array of objects (their fields are the contract's), else null. */
function objects(body: unknown): Json[] | null {
  return Array.isArray(body) && body.every(isObject) ? body : null;
}

const SENT_COPY_STATUSES: readonly SentCopyStatus[] = [
  "saved",
  "no_sent_folder",
  "failed",
  "pending",
  "unknown",
];

function sentCopyOf(body: unknown): SentCopyWire | null {
  if (!isObject(body)) return null;
  const status = SENT_COPY_STATUSES.find((s) => s === body.status);
  if (!status) return null;
  return { status, folderId: str(body.folderId) ?? null, messageId: str(body.messageId) ?? null };
}

/** The answer to a send request, by status and error code (see `send`). */
function sendResult(reply: Reply): SendResult {
  const code = errorCode(reply.body);
  const body = isObject(reply.body) ? reply.body : null;
  if (reply.status === 200 && body) {
    const sentCopy = sentCopyOf(body.sentCopy);
    const accepted = Array.isArray(body.accepted)
      ? body.accepted.filter((a): a is string => typeof a === "string")
      : [];
    const rejected = (objects(body.rejected) ?? []).flatMap((r) => {
      const address = str(r.address);
      return address !== undefined && typeof r.code === "number"
        ? [{ address, code: r.code, reason: str(r.reason) ?? "" }]
        : [];
    });
    return {
      kind: "sent",
      messageId: str(body.messageId) ?? "",
      accepted,
      rejected,
      sentCopy: sentCopy ?? { status: "unknown", folderId: null, messageId: null },
      replayed: body.replayed === true,
    };
  }
  switch (reply.status) {
    case 400:
      return { kind: "invalid", fields: errorFields(reply.body) };
    case 401:
      return {
        kind: "failed",
        message: "Your session has ended. Sign in again. Nothing was sent.",
      };
    case 403:
      return {
        kind: "failed",
        message: "The server refused the request. Reload the page and try again. Nothing was sent.",
      };
    case 404:
      return {
        kind: "failed",
        message: "This account is no longer available. Nothing was sent.",
      };
    case 413:
      if (code === "payload_too_large" || code === "message_too_large") return { kind: "tooLarge" };
      return { kind: "ambiguous" };
    case 422:
      if (code === "recipients_refused")
        return {
          kind: "refused",
          recipients: errorFields(reply.body).map((f) => ({
            field: f.field,
            code: f.code,
            reason: f.message,
          })),
        };
      if (code === "send_sign_in_rejected") return { kind: "signInRejected" };
      if (code === "mail_authentication_failed")
        return {
          kind: "failed",
          message:
            "No password is saved for this mailbox: the mail server refused it, or the administrator changed the mail server. Nothing was sent.",
        };
      return { kind: "invalid", fields: errorFields(reply.body) };
    case 429:
      return code === "mail_busy"
        ? { kind: "busy", retryAfterSeconds: retryAfter(reply) }
        : code === "rate_limited"
          ? { kind: "throttled", retryAfterSeconds: retryAfter(reply) }
          : { kind: "ambiguous" };
    case 502:
      if (code === "send_outcome_unknown") return { kind: "unknown" };
      if (code === "mail_server_unavailable")
        return { kind: "unavailable", message: mailFailure(reply, "Sending").message };
      return { kind: "ambiguous" };
    case 504:
      if (code === "mail_server_timeout")
        return { kind: "unavailable", message: mailFailure(reply, "Sending").message };
      return { kind: "ambiguous" };
    default:
      // 408, other 5xx and proxy pages: the request may have been carried out.
      if (reply.status === 408 || reply.status >= 500) return { kind: "ambiguous" };
      return {
        kind: "failed",
        message: `Sending failed with HTTP ${String(reply.status)}. Nothing was sent.`,
      };
  }
}

class HttpMailClient implements MailClient {
  private readonly http: Transport;

  constructor(http: Transport) {
    this.http = http;
  }

  private async get(path: string, what: string): Promise<unknown> {
    const reply = await this.http.request("GET", path, "none");
    if (reply.status !== 200 || reply.body === null) throw mailFailure(reply, what);
    return reply.body;
  }

  /** GET /mail/accounts → 200 `MailAccountView[]`. */
  async accounts(): Promise<MailAccountWire[]> {
    const list = objects(await this.get("/mail/accounts", "Loading accounts")) as
      MailAccountWire[] | null;
    if (!list) throw new ApiError("Unexpected accounts from the server", 200);
    return list;
  }

  /** GET /mail/accounts/{id}/folders → 200 `MailFolderView[]`; 404 not yours or gone. */
  async folders(accountId: string): Promise<MailFolderWire[]> {
    const body = await this.get(
      `/mail/accounts/${encodeURIComponent(accountId)}/folders`,
      "Loading folders",
    );
    const list = objects(body) as MailFolderWire[] | null;
    if (!list) throw new ApiError("Unexpected folders from the server", 200);
    return list;
  }

  /** GET /mail/folders/{id}/conversations?offset&limit → 200 `ConversationPageView`. */
  async conversations(
    folderId: string,
    page: { offset: number; limit: number },
  ): Promise<ConversationPageWire> {
    const query = `offset=${String(page.offset)}&limit=${String(page.limit)}`;
    const body = await this.get(
      `/mail/folders/${encodeURIComponent(folderId)}/conversations?${query}`,
      "Loading conversations",
    );
    if (!isObject(body) || objects(body.items) === null)
      throw new ApiError("Unexpected conversations from the server", 200);
    return body as unknown as ConversationPageWire;
  }

  /** GET /mail/conversations/{id} → 200 `ConversationView`. */
  async conversation(conversationId: string): Promise<ConversationWire> {
    const body = await this.get(
      `/mail/conversations/${encodeURIComponent(conversationId)}`,
      "Loading the conversation",
    );
    if (!isObject(body) || objects(body.messages) === null)
      throw new ApiError("Unexpected conversation from the server", 200);
    return body as unknown as ConversationWire;
  }

  /** GET /mail/messages/{id}/body → 200 `MessageBodyView` (text only, never HTML). */
  async body(messageId: string): Promise<MessageBodyWire> {
    const body = await this.get(
      `/mail/messages/${encodeURIComponent(messageId)}/body`,
      "Loading the message",
    );
    if (!isObject(body) || typeof body.hasHtml !== "boolean")
      throw new ApiError("Unexpected message from the server", 200);
    return body as unknown as MessageBodyWire;
  }

  /** GET /mail/limits → 200 `MailLimitsView`. */
  async limits(): Promise<MailLimits> {
    const body = await this.get("/mail/limits", "Loading the message limits");
    const keys = [
      "maxMessageBytes",
      "maxAttachmentBytes",
      "maxAttachments",
      "maxRecipients",
      "maxRequestBytes",
    ] as const;
    if (!isObject(body) || !keys.every((k) => typeof body[k] === "number"))
      throw new ApiError("Unexpected limits from the server", 200);
    return body as unknown as MailLimits;
  }

  /**
   * POST /mail/accounts/{id}/send `SendMessageRequest` → 200 `SendResultView`.
   * 502 `send_outcome_unknown` may have been sent; every other error means nothing was
   * sent. An answer that may not come from the server at all (no connection, a proxy's
   * error page, 408, a 5xx without a WeMailIt error code) is `ambiguous`: the caller may
   * retry with the same idempotency key, which never sends twice.
   */
  async send(accountId: string, request: SendRequestWire): Promise<SendResult> {
    let reply: Reply;
    try {
      reply = await this.http.request(
        "POST",
        `/mail/accounts/${encodeURIComponent(accountId)}/send`,
        "session",
        request,
      );
    } catch {
      return { kind: "ambiguous" };
    }
    return sendResult(reply);
  }

  /** GET /mail/accounts/{id}/sent-copies/{key} → 200 `SentCopyView`; 404 unknown. */
  async sentCopy(accountId: string, idempotencyKey: string): Promise<SentCopyWire | null> {
    const reply = await this.http.request(
      "GET",
      `/mail/accounts/${encodeURIComponent(accountId)}/sent-copies/${encodeURIComponent(idempotencyKey)}`,
      "none",
    );
    if (reply.status === 404) return null;
    const copy = reply.status === 200 ? sentCopyOf(reply.body) : null;
    if (!copy) throw mailFailure(reply, "Checking the Sent copy");
    return copy;
  }

  /**
   * POST /mail/accounts/{id}/sync → 200 `SyncResultView` (completed) or 202 (still
   * running); 409 `sync_in_progress`; 429; 422/502/504 the mail server's answer.
   */
  async syncAccount(accountId: string): Promise<SyncResult> {
    const reply = await this.http.request(
      "POST",
      `/mail/accounts/${encodeURIComponent(accountId)}/sync`,
      "session",
    );
    const body = isObject(reply.body) ? reply.body : {};
    if (reply.status === 202 || (reply.status === 200 && body.status === "running"))
      return { kind: "running" };
    if (reply.status === 200)
      return {
        kind: "completed",
        newMessages: typeof body.newMessages === "number" ? body.newMessages : 0,
        failedFolders: typeof body.failedFolders === "number" ? body.failedFolders : 0,
        partial: body.partial === true,
      };
    if (reply.status === 409 && errorCode(reply.body) === "sync_in_progress")
      return { kind: "busy" };
    if (reply.status === 429) return { kind: "throttled", retryAfterSeconds: retryAfter(reply) };
    if ([422, 502, 504].includes(reply.status))
      return { kind: "failed", message: mailFailure(reply, "Syncing").message };
    throw mailFailure(reply, "Syncing");
  }
}

export function createHttpClients(options: HttpOptions = {}): ApiClients {
  const transport = new Transport(options.fetch ?? ((input, init) => fetch(input, init)));
  return {
    setup: new HttpSetupClient(transport, options.origin ?? window.location.origin),
    auth: new HttpAuthClient(transport),
    mail: new HttpMailClient(transport),
  };
}
