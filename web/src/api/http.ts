/**
 * The setup and sign-in clients over HTTP: JSON under `/api/v1`, a cookie session, and a
 * CSRF token on every state-changing request.
 *
 * This is the only module that knows endpoint paths, request and response shapes and
 * status codes. When the server's API changes, adapt the mapping here; the rest of the
 * UI only sees the interfaces in `types.ts`.
 *
 * Nothing here logs, caches or stores request bodies: they can hold passwords, the client
 * secret, the Mailcow API key or the Setup Code.
 */

import {
  ApiError,
  type ApiClients,
  type AuthClient,
  type CompleteSetupRequest,
  type CompleteSetupResult,
  type DetectedEndpoint,
  type DetectResult,
  type LoginKind,
  type LoginResult,
  type MethodAvailability,
  type SessionUser,
  type SetupClient,
  type SetupSessionResult,
  type SetupStatus,
  type SignInMethods,
  type SsoTestRequest,
  type SsoTestResult,
} from "./types.ts";

export const API_BASE = "/api/v1";

/** Request header carrying the CSRF token; also read from responses. */
const CSRF_HEADER = "X-CSRF-Token";
/** Double-submit cookie, used when no response has carried a token yet. */
const CSRF_COOKIE = "wemailit_csrf";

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

function errorCode(body: unknown): string | undefined {
  if (!isObject(body)) return undefined;
  const error = body.error;
  if (isObject(error)) return str(error.code);
  return str(body.code);
}

function errorMessage(body: unknown): string | undefined {
  if (!isObject(body)) return undefined;
  const error = body.error;
  if (isObject(error)) return str(error.message);
  return str(body.message);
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
  /** Leaves the page (single sign-on). */
  navigate?: (url: string) => void;
  /** Cookie string to read the CSRF cookie from. */
  readCookies?: () => string;
}

/** One connection to the server: sends requests and remembers the CSRF token. */
class Transport {
  private csrfToken: string | null = null;
  private readonly fetchImpl: typeof fetch;
  private readonly readCookies: () => string;

  constructor(fetchImpl: typeof fetch, readCookies: () => string) {
    this.fetchImpl = fetchImpl;
    this.readCookies = readCookies;
  }

  private csrf(): string | null {
    if (this.csrfToken) return this.csrfToken;
    for (const part of this.readCookies().split(";")) {
      const [name, ...rest] = part.trim().split("=");
      if (name === CSRF_COOKIE) return decodeURIComponent(rest.join("="));
    }
    return null;
  }

  async request(method: "GET" | "POST", path: string, body?: unknown): Promise<Reply> {
    const headers: Record<string, string> = { Accept: "application/json" };
    if (body !== undefined) headers["Content-Type"] = "application/json";
    if (method !== "GET") {
      const token = this.csrf();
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
    const fromHeader = res.headers.get(CSRF_HEADER);
    const fromBody = isObject(parsed) ? str(parsed.csrfToken) : undefined;
    if (fromBody ?? fromHeader) this.csrfToken = fromBody ?? fromHeader;
    return { status: res.status, headers: res.headers, body: parsed };
  }
}

const ok = (status: number) => status >= 200 && status < 300;

// ---------------------------------------------------------------- parsing

function parseEndpoint(value: unknown): DetectedEndpoint | null {
  if (!isObject(value)) return null;
  const service = value.service;
  const security = value.security;
  const address = str(value.address);
  if (
    (service === "imap" || service === "smtp" || service === "sieve" || service === "dav") &&
    (security === "tls" || security === "starttls" || security === "https") &&
    address
  ) {
    return { service, security, address };
  }
  return null;
}

function parseUser(value: unknown): SessionUser | null {
  if (!isObject(value)) return null;
  const email = str(value.email);
  if (!email) return null;
  return { email, name: str(value.name) ?? email, administrator: value.administrator === true };
}

function parseMethod(value: unknown): MethodAvailability {
  if (!isObject(value) || value.enabled !== true) return "off";
  return value.available === false ? "notAvailable" : "on";
}

export function parseSignInMethods(body: unknown): SignInMethods {
  if (!isObject(body)) throw new ApiError("Unexpected sign-in methods from the server", 200);
  const mailbox = body.mailbox;
  const domains = isObject(mailbox) && Array.isArray(mailbox.domains) ? mailbox.domains : [];
  const sso = isObject(body.sso) && Array.isArray(body.sso.providers) ? body.sso.providers : [];
  return {
    local: parseMethod(body.local),
    mailbox: parseMethod(mailbox),
    mailboxDomains: domains.filter((d): d is string => typeof d === "string"),
    sso: sso.flatMap((p: unknown) => {
      if (!isObject(p)) return [];
      const id = str(p.id);
      const name = str(p.name);
      return id && name ? [{ id, name, available: p.available !== false }] : [];
    }),
  };
}

// ---------------------------------------------------------------- clients

class HttpSetupClient implements SetupClient {
  private readonly http: Transport;
  private readonly origin: string;

  constructor(http: Transport, origin: string) {
    this.http = http;
    this.origin = origin;
  }

  /** GET /setup/status → 200 { setupRequired: boolean }. Anything else throws. */
  async getStatus(): Promise<SetupStatus> {
    const reply = await this.http.request("GET", "/setup/status");
    if (
      reply.status === 200 &&
      isObject(reply.body) &&
      typeof reply.body.setupRequired === "boolean"
    )
      return { setupRequired: reply.body.setupRequired };
    throw unexpected(reply, "Setup status");
  }

  /** POST /setup/session { setupCode } → 2xx, 401/403 wrong code, 429, 409 already set up. */
  async startSession(setupCode: string): Promise<SetupSessionResult> {
    const reply = await this.http.request("POST", "/setup/session", { setupCode });
    if (ok(reply.status)) return { kind: "ok" };
    if (reply.status === 429 || errorCode(reply.body) === "too_many_attempts")
      return { kind: "tooManyAttempts" };
    if (reply.status === 401 || reply.status === 403) return { kind: "invalid" };
    if (reply.status === 409) return { kind: "alreadyComplete" };
    throw unexpected(reply, "Checking the Setup Code");
  }

  /**
   * POST /setup/mail-server/detect { host } →
   * { status: "detected", source, endpoints: [{ service, address, security }] }
   * | { status: "not_found", message } | { status: "not_available" }; 404/501 also mean
   * "not available yet".
   */
  async detectMailServer(host: string): Promise<DetectResult> {
    const reply = await this.http.request("POST", "/setup/mail-server/detect", { host });
    if (reply.status === 404 || reply.status === 501) return { kind: "notAvailable" };
    if (ok(reply.status) && isObject(reply.body)) {
      const body = reply.body;
      if (body.status === "not_available") return { kind: "notAvailable" };
      if (body.status === "not_found")
        return { kind: "notFound", message: str(body.message) ?? "" };
      if (body.status === "detected" && Array.isArray(body.endpoints)) {
        const endpoints = body.endpoints
          .map(parseEndpoint)
          .filter((e): e is DetectedEndpoint => e !== null);
        return { kind: "detected", source: str(body.source) ?? "", endpoints };
      }
    }
    if (reply.status === 422) return { kind: "notFound", message: errorMessage(reply.body) ?? "" };
    throw unexpected(reply, "Detecting the mail server");
  }

  /**
   * POST /setup/sso/test { preset, issuer, clientId } →
   * { status: "ok", host, signingKeys, pkce } | { status: "failed", message }
   * | { status: "not_available" }; 404/501 also mean "not available yet".
   */
  async testSso(request: SsoTestRequest): Promise<SsoTestResult> {
    const reply = await this.http.request("POST", "/setup/sso/test", request);
    if (reply.status === 404 || reply.status === 501) return { kind: "notAvailable" };
    if (ok(reply.status) && isObject(reply.body)) {
      const body = reply.body;
      if (body.status === "not_available") return { kind: "notAvailable" };
      if (body.status === "ok") {
        return {
          kind: "ok",
          host: str(body.host) ?? "",
          signingKeys: typeof body.signingKeys === "number" ? body.signingKeys : 0,
          pkce: body.pkce === true,
        };
      }
      if (body.status === "failed") return { kind: "failed", message: str(body.message) ?? "" };
    }
    if (reply.status === 422) return { kind: "failed", message: errorMessage(reply.body) ?? "" };
    throw unexpected(reply, "Testing the provider");
  }

  /** POST /setup/complete <CompleteSetupRequest> → 2xx, 401/403 session gone, 400/422 refused. */
  async complete(request: CompleteSetupRequest): Promise<CompleteSetupResult> {
    const reply = await this.http.request("POST", "/setup/complete", request);
    if (ok(reply.status)) return { kind: "ok" };
    if (reply.status === 401 || reply.status === 403) return { kind: "sessionExpired" };
    if (reply.status === 400 || reply.status === 422)
      return { kind: "rejected", message: errorMessage(reply.body) ?? "" };
    throw unexpected(reply, "Saving the setup");
  }

  ssoRedirectUrl(slug: string): string {
    return `${this.origin}/auth/oidc/${slug}/callback`;
  }
}

class HttpAuthClient implements AuthClient {
  private readonly http: Transport;
  private readonly navigate: (url: string) => void;

  constructor(http: Transport, navigate: (url: string) => void) {
    this.http = http;
    this.navigate = navigate;
  }

  /**
   * GET /auth/methods → { local: { enabled, available }, mailbox: { enabled, available,
   * domains }, sso: { providers: [{ id, name, available }] } }. `available` defaults to
   * true.
   */
  async getMethods(): Promise<SignInMethods> {
    const reply = await this.http.request("GET", "/auth/methods");
    if (reply.status !== 200) throw unexpected(reply, "Loading sign-in methods");
    return parseSignInMethods(reply.body);
  }

  /** GET /auth/session → 200 { user: { name, email, administrator } }, 401 signed out. */
  async getSession(): Promise<SessionUser | null> {
    const reply = await this.http.request("GET", "/auth/session");
    if (reply.status === 401) return null;
    if (reply.status === 200 && isObject(reply.body)) {
      const user = parseUser(reply.body.user);
      if (user) return user;
      if (reply.body.user === null) return null;
    }
    throw unexpected(reply, "Checking the session");
  }

  /**
   * POST /auth/login { method, email, password } → 200 { user }, 401 wrong, 429 throttled
   * (Retry-After header or { retryAfterSeconds }), 501 method not available yet.
   */
  async login(kind: LoginKind, email: string, password: string): Promise<LoginResult> {
    const reply = await this.http.request("POST", "/auth/login", { method: kind, email, password });
    if (reply.status === 200 && isObject(reply.body)) {
      const user = parseUser(reply.body.user);
      if (user) return { kind: "ok", user };
    }
    if (reply.status === 401 || reply.status === 403) return { kind: "invalid" };
    if (reply.status === 429) {
      const header = Number(reply.headers.get("Retry-After"));
      const body = isObject(reply.body) ? reply.body.retryAfterSeconds : undefined;
      const seconds = typeof body === "number" ? body : Number.isFinite(header) ? header : 60;
      return { kind: "throttled", retryAfterSeconds: Math.max(1, Math.ceil(seconds)) };
    }
    if (reply.status === 501) return { kind: "notAvailable" };
    throw unexpected(reply, "Signing in");
  }

  /** POST /auth/logout → 2xx (401: already signed out, also fine). */
  async logout(): Promise<void> {
    const reply = await this.http.request("POST", "/auth/logout");
    if (ok(reply.status) || reply.status === 401) return;
    throw unexpected(reply, "Signing out");
  }

  /** GET /auth/oidc/<id>/start as a full page navigation; the server redirects onwards. */
  beginSso(providerId: string): void {
    this.navigate(`${API_BASE}/auth/oidc/${encodeURIComponent(providerId)}/start`);
  }
}

export function createHttpClients(options: HttpOptions = {}): ApiClients {
  const transport = new Transport(
    options.fetch ?? ((input, init) => fetch(input, init)),
    options.readCookies ?? (() => document.cookie),
  );
  return {
    setup: new HttpSetupClient(transport, options.origin ?? window.location.origin),
    auth: new HttpAuthClient(
      transport,
      options.navigate ??
        ((url) => {
          window.location.assign(url);
        }),
    ),
  };
}
