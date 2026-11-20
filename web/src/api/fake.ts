/**
 * In-memory WeMailIt server, for tests and for UI development without a server (see
 * "Running the UI Without a Server" in docs/development.md).
 *
 * It answers HTTP like the real `wemailit-server` does: the same paths, status codes,
 * JSON bodies (`api/openapi.json`), error bodies (`ApiError` with `code`, `fields` and
 * `retryAfterSeconds`), cookie sessions, and the `X-CSRF-Token` check on POSTs with a
 * session or setup session. The UI talks to it through the real HTTP client
 * (`createHttpClients` with this object's `fetch`), so every UI test also exercises
 * `http.ts`. `contract.test.ts` validates the recorded traffic against `api/openapi.json`.
 *
 * Every value here is fictional test data. It never talks to the network and is not part
 * of a production build: `main.tsx` only imports it in Vite dev mode.
 */

import { charCount } from "../setup/web/model.ts";
import { slugify } from "../setup/web/presets.ts";
import { createHttpClients } from "./http.ts";
import type {
  ApiClients,
  AuthClient,
  FieldProblem,
  MailClient,
  MailLimits,
  SetupClient,
  SetupCompleteRequest,
  SsoTestRequest,
} from "./types.ts";

/** Test values of the fake server (not real accounts). */
export const FAKE_SETUP_CODE = "ABCD-EFGH-JKLM";
export const FAKE_ADMIN = {
  name: "Test Administrator",
  email: "admin@example.test",
  password: "fake-admin-password",
} as const;
export const FAKE_USER = {
  name: "Test Person",
  email: "person@example.test",
  password: "fake-person-password",
} as const;

/** A mailbox the fake "mail server" accepts for Mailbox Login. */
export const FAKE_MAILBOX = {
  name: "Mailbox Person",
  email: "mailbox@example.test",
  password: "fake-mailbox-password",
} as const;

export type FakeStart = "setupRequired" | "signedOut" | "signedIn" | "unreachable";

/** See `FakeServer.nextSends`. */
export type FakeSendTrouble =
  | "lost"
  | "busy"
  | "throttled"
  | "unavailable"
  | "signInRejected"
  | "tooLarge"
  | "proxyError"
  | "noStoredPassword";

const MIB = 1024 * 1024;

/** The real server's default draft limits (wemailit-core `EngineLimits`). */
export const FAKE_LIMITS: MailLimits = {
  maxMessageBytes: 25 * MIB,
  maxAttachmentBytes: 20 * MIB,
  maxAttachments: 50,
  maxRecipients: 100,
  maxRequestBytes: 51 * MIB,
};

/**
 * Recipient addresses with special effects in the fake "mail server", for tests and for
 * trying the composer in development: an address starting with `refuse` is refused
 * (`550`); `unknown@example.test` makes the connection drop after the message was handed
 * over (`502 send_outcome_unknown`).
 */
export const FAKE_REFUSED_PREFIX = "refuse";
export const FAKE_UNKNOWN_OUTCOME = "unknown@example.test";

/** The sign-in settings the fake starts with when it is already set up. */
export interface FakeSignIn {
  local: boolean;
  mailbox: boolean;
  mailboxDomains: string[];
  sso: { slug: string; buttonName: string }[];
}

export interface FakeOptions {
  start?: FakeStart;
  /** Delay of every request, so busy states are visible in development. */
  latencyMs?: number;
  signIn?: FakeSignIn;
  /** Answer `POST /setup/complete` with these field errors (422) instead of saving. */
  rejectComplete?: FieldProblem[];
  /** Forget the setup session before `POST /setup/complete`, as if it expired. */
  expireSetupSession?: boolean;
  /**
   * false: Mailbox Login is on but this server cannot do it (no IMAP server is set), so it
   * reports `available: false`. Defaults to true.
   */
  mailboxAvailable?: boolean;
}

const DEFAULT_SIGN_IN: FakeSignIn = {
  local: true,
  mailbox: true,
  mailboxDomains: ["example.test"],
  sso: [{ slug: "example-sso", buttonName: "Example SSO" }],
};

/** The real server's numbers (src/throttle.rs). */
const MAX_CODE_FAILURES = 5;
const SETUP_ATTEMPTS_PER_WINDOW = 10;
/** Seconds without code checks after a replacement (src/api/setup.rs). */
const CODE_REPLACED_PAUSE = 60;
const LOGIN = { free: 5, base: 30 };
const RECOVERY = { free: 3, base: 60 };
const STANDARD_LIFETIME = 7 * 24 * 3600;
const RECOVERY_LIFETIME = 3600;

interface Account {
  id: string;
  name: string;
  email: string;
  password: string;
  role: "administrator" | "user";
}

interface Session {
  email: string;
  kind: "standard" | "recovery";
}

/** One request and its answer, as seen on the wire. */
export interface Exchange {
  method: string;
  /** Path below /api/v1. */
  path: string;
  request: unknown;
  status: number;
  response: unknown;
}

type Answer = { status: number; body?: unknown; headers?: Record<string, string> };

const err = (
  status: number,
  code: string,
  message: string,
  extra: { fields?: FieldProblem[]; retryAfterSeconds?: number } = {},
): Answer => ({
  status,
  body: { code, message, ...extra },
  ...(extra.retryAfterSeconds === undefined
    ? {}
    : { headers: { "Retry-After": String(extra.retryAfterSeconds) } }),
});

const ok = (body: unknown): Answer => ({ status: 200, body });

const normaliseCode = (code: string) => code.replace(/[\s-]/g, "").toUpperCase();
/** Twelve characters from the setup code alphabet (src/setup_code.rs). */
const isWellFormedCode = (code: string) => /^[A-HJ-NP-Z2-9]{12}$/.test(normaliseCode(code));
const normaliseEmail = (email: string) => email.trim().toLowerCase();
const isEmail = (email: string) => /^[^@\s]+@[^@\s]+\.[^@\s.]+$/.test(email.trim());
const isHost = (host: string) => /^(?!-)[a-z0-9-]+(\.[a-z0-9-]+)*$/i.test(host.trim());
const isHttps = (url: string) => /^https:\/\/[^/\s?#]+/i.test(url.trim());

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

class Lockout {
  private readonly failures = new Map<string, { count: number; until: number }>();
  constructor(private readonly policy: { free: number; base: number }) {}

  retryAfter(key: string, now: number): number | null {
    const entry = this.failures.get(key);
    return entry && entry.until > now ? entry.until - now : null;
  }
  fail(key: string, now: number): void {
    const entry = this.failures.get(key) ?? { count: 0, until: 0 };
    entry.count += 1;
    if (entry.count >= this.policy.free)
      entry.until = now + this.policy.base * 2 ** (entry.count - this.policy.free);
    this.failures.set(key, entry);
  }
  succeed(key: string): void {
    this.failures.delete(key);
  }
}

export class FakeServer implements ApiClients {
  readonly setup: SetupClient;
  readonly auth: AuthClient;
  readonly mail: MailClient;

  /** Every request and answer, for tests (secrets included: this never leaves the test). */
  readonly exchanges: Exchange[] = [];

  unreachable: boolean;
  setupRequired: boolean;
  signIn: FakeSignIn;
  /** Fake clock in seconds; tests may move it forward. */
  now = 1_800_000_000;

  private readonly options: FakeOptions;
  private readonly accounts: Account[];
  private readonly sessions = new Map<string, Session>();
  private readonly setupSessions = new Set<string>();
  /** The browser's cookie jar for this origin. */
  private readonly jar: { session: string | null; setup: string | null } = {
    session: null,
    setup: null,
  };
  /**
   * What the next send requests meet, one entry per request (tests and development):
   * `lost` sends the message but loses the answer (a network failure for the browser),
   * `busy` is `429 mail_busy`, `throttled` `429 rate_limited`, `unavailable` `502`,
   * `signInRejected` `422 send_sign_in_rejected`, `tooLarge` the mail server's `413`,
   * `proxyError` a `502` page without a WeMailIt body (nothing sent), `noStoredPassword`
   * `422 mail_authentication_failed` (no mailbox password stored for the account, for
   * example after the administrator changed the mail server).
   */
  readonly nextSends: FakeSendTrouble[] = [];
  /** What happens to Sent copies; `pending` turns into `saved` after `pendingPolls` asks. */
  sentCopyMode: "saved" | "pending" | "no_sent_folder" | "failed" = "saved";
  pendingPolls = 2;
  /** The draft limits (`GET /mail/limits`). */
  limits: MailLimits = { ...FAKE_LIMITS };
  /** Messages the fake "mail server" transmitted, for tests (`never sent twice`). */
  readonly transmitted: {
    from: string;
    recipients: string[];
    subject: string;
    text: string;
    html: string | null;
  }[] = [];
  private loseResponse = false;
  private codeFailures = 0;
  private codePausedUntil = 0;
  private setupAttempts = 0;
  private readonly loginLockout = new Lockout(LOGIN);
  private readonly recoveryLockout = new Lockout(RECOVERY);
  private nextToken = 1;

  constructor(options: FakeOptions = {}) {
    this.options = options;
    const start = options.start ?? "signedOut";
    this.unreachable = start === "unreachable";
    this.setupRequired = start === "setupRequired";
    this.signIn = options.signIn ?? DEFAULT_SIGN_IN;
    this.accounts = this.setupRequired
      ? []
      : [
          { id: "u1", role: "administrator", ...FAKE_ADMIN },
          { id: "u2", role: "user", ...FAKE_USER },
        ];
    if (start === "signedIn") this.jar.session = this.newSession(FAKE_ADMIN.email, "standard");
    const clients = createHttpClients({
      fetch: this.fetch,
      origin: "https://webmail.example.test",
    });
    this.setup = clients.setup;
    this.auth = clients.auth;
    this.mail = clients.mail;
  }

  /** Who the browser is signed in as, or null. */
  get session(): Session | null {
    return this.jar.session ? (this.sessions.get(this.jar.session) ?? null) : null;
  }

  /** Request bodies sent to `path`, for tests. */
  sent(path: string): unknown[] {
    return this.exchanges.filter((e) => e.path === path).map((e) => e.request);
  }

  /** Whether the last request's answer is to be lost on the way back. */
  private responseLost(): boolean {
    return this.loseResponse;
  }

  /** A `fetch` that answers like `wemailit-server` under /api/v1. */
  readonly fetch = async (input: RequestInfo | URL, init: RequestInit = {}): Promise<Response> => {
    const ms = this.options.latencyMs ?? 0;
    if (ms > 0)
      await new Promise((resolve) => {
        setTimeout(resolve, ms);
      });
    if (this.unreachable) throw new TypeError("Failed to fetch");
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    const path = url.replace(/^.*?\/api\/v1/, "");
    const method = (init.method ?? "GET").toUpperCase();
    const headers = new Headers(init.headers);
    let request: unknown = undefined;
    let answer: Answer;
    if (typeof init.body === "string") {
      try {
        request = JSON.parse(init.body);
      } catch {
        request = init.body;
      }
    }
    this.loseResponse = false;
    if (init.body !== undefined && headers.get("Content-Type") !== "application/json") {
      answer = err(415, "unsupported_media_type", "Send the body as application/json.");
    } else {
      answer = this.handle(method, path, headers.get("X-CSRF-Token"), request);
    }
    this.exchanges.push({ method, path, request, status: answer.status, response: answer.body });
    // The request was carried out, but the answer never reaches the browser.
    if (this.responseLost()) throw new TypeError("Failed to fetch");
    return new Response(answer.body === undefined ? null : JSON.stringify(answer.body), {
      status: answer.status,
      headers: {
        ...(answer.body === undefined ? {} : { "Content-Type": "application/json" }),
        ...answer.headers,
      },
    });
  };

  // ------------------------------------------------------------ routing

  private handle(method: string, path: string, csrf: string | null, body: unknown): Answer {
    const route = `${method} ${path}`;
    switch (route) {
      case "GET /setup/status":
        return ok({ setupRequired: this.setupRequired });
      case "POST /setup/session":
        return this.startSetup(body);
      case "GET /setup/session":
        return this.withSetup(csrf, false, (token) =>
          ok({ csrfToken: this.csrfFor("setup", token), expiresAt: this.now + 3600 }),
        );
      case "POST /setup/mail-server/detect":
        return this.withSetup(csrf, true, () => this.detect(body));
      case "POST /setup/sso/test":
        return this.withSetup(csrf, true, () => this.testSso(body));
      case "POST /setup/complete":
        if (this.options.expireSetupSession) this.setupSessions.clear();
        return this.withSetup(csrf, true, () => this.complete(body));
      case "GET /auth/methods":
        return ok(this.methods());
      case "POST /auth/login":
        return this.signInWith(body, "standard");
      case "POST /auth/recovery":
        return this.signInWith(body, "recovery");
      case "GET /auth/session":
        return this.withSession(csrf, false, (token, s) => ok(this.sessionBody(token, s)));
      case "POST /auth/logout":
        return this.withSession(csrf, true, (token) => {
          this.sessions.delete(token);
          this.jar.session = null;
          return { status: 204 };
        });
      default:
        if (path.startsWith("/mail/"))
          return this.withSession(csrf, method !== "GET", (_token, session) =>
            this.mailRoute(method, path, session, body),
          );
        return err(404, "not_found", "No such API endpoint");
    }
  }

  private token(): string {
    const token = `token-${String(this.nextToken)}`;
    this.nextToken += 1;
    return token;
  }

  private csrfFor(purpose: "setup" | "session", token: string): string {
    return `csrf-${purpose}-${token}`;
  }

  private withSetup(csrf: string | null, unsafe: boolean, then: (token: string) => Answer): Answer {
    if (!this.setupRequired) return err(409, "setup_completed", "This server is already set up.");
    const token = this.jar.setup;
    if (!token || !this.setupSessions.has(token)) {
      this.jar.setup = null;
      return err(401, "setup_session_required", "Enter the setup code to continue.");
    }
    if (unsafe && csrf !== this.csrfFor("setup", token)) return this.csrfRejected();
    return then(token);
  }

  private withSession(
    csrf: string | null,
    unsafe: boolean,
    then: (token: string, session: Session) => Answer,
  ): Answer {
    const token = this.jar.session;
    const session = token ? this.sessions.get(token) : undefined;
    if (!token || !session) {
      this.jar.session = null;
      return err(401, "unauthenticated", "Sign in to continue.");
    }
    if (unsafe && csrf !== this.csrfFor("session", token)) return this.csrfRejected();
    return then(token, session);
  }

  private csrfRejected(): Answer {
    return err(
      403,
      "csrf_rejected",
      "The request was refused because it did not come from this site. Reload the page and try again.",
    );
  }

  // ------------------------------------------------------------ setup

  private startSetup(body: unknown): Answer {
    if (!isObject(body) || typeof body.setupCode !== "string")
      return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
    // Once set up, attempts are refused without being counted.
    if (!this.setupRequired) return err(409, "setup_completed", "This server is already set up.");
    this.setupAttempts += 1;
    if (this.setupAttempts > SETUP_ATTEMPTS_PER_WINDOW)
      return err(429, "rate_limited", "Too many attempts. Wait and try again.", {
        retryAfterSeconds: 900,
      });
    if (this.codePausedUntil > this.now)
      return err(429, "rate_limited", "Too many attempts. Wait and try again.", {
        retryAfterSeconds: this.codePausedUntil - this.now,
      });
    // Input that cannot be a code is refused without counting towards replacement.
    if (!isWellFormedCode(body.setupCode))
      return err(401, "invalid_setup_code", "That setup code is not correct.");
    if (normaliseCode(body.setupCode) !== normaliseCode(FAKE_SETUP_CODE)) {
      this.codeFailures += 1;
      if (this.codeFailures >= MAX_CODE_FAILURES) {
        // The real server prints a new code; the fake keeps the same one. Open setup
        // sessions end and codes are not checked for a minute.
        this.codeFailures = 0;
        this.setupSessions.clear();
        this.codePausedUntil = this.now + CODE_REPLACED_PAUSE;
        return err(
          401,
          "setup_code_replaced",
          "Too many wrong setup codes. A new setup code has been printed in the server log.",
        );
      }
      return err(401, "invalid_setup_code", "That setup code is not correct.");
    }
    this.codeFailures = 0;
    const token = this.token();
    this.setupSessions.add(token);
    this.jar.setup = token;
    return ok({ csrfToken: this.csrfFor("setup", token), expiresAt: this.now + 3600 });
  }

  private detect(body: unknown): Answer {
    const host = isObject(body) && typeof body.host === "string" ? body.host : "";
    if (!isHost(host))
      return err(422, "validation_failed", "Some values need attention.", {
        fields: [
          {
            field: "host",
            code: "invalid",
            message: "Enter a host name such as mail.example.com, without https:// or a path.",
          },
        ],
      });
    return err(
      501,
      "not_available_yet",
      "Detecting mail server settings is not available yet in this version of WeMailIt. Your settings can still be saved.",
    );
  }

  private testSso(body: unknown): Answer {
    const request = body as Partial<SsoTestRequest>;
    if (request.type !== "google" && !isHttps(request.issuer ?? ""))
      return err(422, "validation_failed", "Some values need attention.", {
        fields: [
          {
            field: "issuer",
            code: "invalid",
            message: "Enter the issuer's full https:// address.",
          },
        ],
      });
    return err(
      501,
      "not_available_yet",
      "Testing the identity provider connection is not available yet in this version of WeMailIt. Your settings can still be saved.",
    );
  }

  /** A subset of the server's validation, with the same field paths and codes. */
  private validate(request: SetupCompleteRequest): FieldProblem[] {
    const problems: FieldProblem[] = [];
    const add = (field: string, code: string, message: string) => {
      problems.push({ field, code, message });
    };
    const { administrator: admin, mailServer, signInMethods: methods } = request;
    if (!admin.name.trim()) add("administrator.name", "required", "Enter a value.");
    if (!isEmail(admin.email))
      add("administrator.email", "invalid", "Enter a valid email address.");
    const length = charCount(admin.password);
    if (length < 12) add("administrator.password", "policy", "Use at least 12 characters.");
    else if (length > 256) add("administrator.password", "policy", "Use at most 256 characters.");
    else if (admin.password.trim().toLowerCase() === admin.email.trim().toLowerCase())
      add("administrator.password", "policy", "The password cannot be your email address.");
    if (mailServer?.kind === "mailcow" && !isHost(mailServer.host))
      add("mailServer.host", "invalid", "Enter a host name.");
    const { localAccounts, mailboxLogin, singleSignOn } = methods;
    if (mailboxLogin.enabled && mailboxLogin.server === "mail_server" && !mailServer)
      add(
        "signInMethods.mailboxLogin.server",
        "mail_server_required",
        "Mailbox Login needs a mail server. Set one on the Mail Server step, or choose a different server.",
      );
    if (mailboxLogin.server === "custom" && !mailboxLogin.customImap)
      add(
        "signInMethods.mailboxLogin.customImap",
        "required",
        "Enter the IMAP server Mailbox Login should use.",
      );
    if (singleSignOn.enabled && singleSignOn.providers.length === 0)
      add(
        "signInMethods.singleSignOn.providers",
        "required",
        "Add at least one provider, or turn Single Sign-On off.",
      );
    singleSignOn.providers.forEach((p, i) => {
      const pf = `signInMethods.singleSignOn.providers[${String(i)}]`;
      if (!p.buttonName.trim()) add(`${pf}.buttonName`, "required", "Enter a value.");
      if (p.type !== "google" && !isHttps(p.issuer ?? ""))
        add(`${pf}.issuer`, "invalid", "Enter a full https:// address.");
      if (!p.clientId.trim()) add(`${pf}.clientId`, "required", "Enter the client id.");
      if (!p.clientSecret.trim())
        add(`${pf}.clientSecret`, "required", "Paste the client secret from your provider.");
      if (!p.scopes.includes("openid"))
        add(`${pf}.scopes`, "openid_required", "The scopes must include openid.");
    });
    if (!localAccounts.enabled && !mailboxLogin.enabled && !singleSignOn.enabled)
      add("signInMethods", "no_method_enabled", "At least one sign-in method must stay on.");
    return problems;
  }

  private complete(body: unknown): Answer {
    const request = body as SetupCompleteRequest;
    const problems = this.options.rejectComplete ?? this.validate(request);
    if (problems.length > 0)
      return err(422, "validation_failed", "Some values need attention.", { fields: problems });
    const { administrator: admin, signInMethods: methods } = request;
    this.setupRequired = false;
    this.setupSessions.clear();
    this.jar.setup = null;
    this.accounts.push({
      id: "u-admin",
      role: "administrator",
      name: admin.name.trim(),
      email: normaliseEmail(admin.email),
      password: admin.password,
    });
    this.signIn = {
      local: methods.localAccounts.enabled,
      mailbox: methods.mailboxLogin.enabled,
      mailboxDomains: methods.mailboxLogin.allowedDomains,
      sso: methods.singleSignOn.providers.map((p) => ({
        slug: slugify(p.buttonName),
        buttonName: p.buttonName.trim(),
      })),
    };
    if (!methods.singleSignOn.enabled) this.signIn.sso = [];
    const token = this.newSession(admin.email, "standard");
    this.jar.session = token;
    const session = this.sessions.get(token);
    return session ? ok(this.sessionBody(token, session)) : err(500, "internal", "Lost session.");
  }

  // ------------------------------------------------------------ sign-in

  private methods(): unknown {
    const s = this.signIn;
    const set = !this.setupRequired;
    return {
      setupRequired: this.setupRequired,
      localAccounts: {
        enabled: set && s.local,
        available: set && s.local,
        selfRegistration: { enabled: false, available: false },
      },
      // Single sign-on is stored but not implemented yet.
      mailboxLogin: {
        enabled: set && s.mailbox,
        available: set && s.mailbox && this.options.mailboxAvailable !== false,
        allowedDomains: set && s.mailbox ? s.mailboxDomains : [],
      },
      singleSignOn: {
        enabled: set && s.sso.length > 0,
        providers: set
          ? s.sso.map((p) => ({
              slug: p.slug,
              buttonName: p.buttonName,
              type: "generic",
              available: false,
            }))
          : [],
      },
    };
  }

  private newSession(email: string, kind: Session["kind"]): string {
    const token = this.token();
    this.sessions.set(token, { email: normaliseEmail(email), kind });
    return token;
  }

  private sessionBody(token: string, session: Session): unknown {
    const account = this.accounts.find((a) => a.email === session.email);
    const lifetime = session.kind === "recovery" ? RECOVERY_LIFETIME : STANDARD_LIFETIME;
    return {
      user: {
        id: account?.id ?? "u0",
        name: account?.name ?? session.email,
        email: session.email,
        role: account?.role ?? "user",
        twoStepSetupRequired: false,
      },
      session: {
        kind: session.kind,
        expiresAt: this.now + lifetime,
        idleExpiresAt: this.now + (session.kind === "recovery" ? 900 : 12 * 3600),
      },
      csrfToken: this.csrfFor("session", token),
    };
  }

  private signInWith(body: unknown, kind: Session["kind"]): Answer {
    if (!isObject(body) || typeof body.email !== "string" || typeof body.password !== "string")
      return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
    if (this.setupRequired)
      return err(409, "setup_required", "This server has not been set up yet.");
    if (kind === "standard" && body.method === "mailbox_login")
      return this.mailboxSignIn(body.email, body.password);
    if (kind === "standard" && !this.signIn.local)
      return err(
        403,
        "method_disabled",
        "Signing in with a WeMailIt password is turned off on this server.",
      );
    const email = normaliseEmail(body.email);
    const lockout = kind === "recovery" ? this.recoveryLockout : this.loginLockout;
    const wait = lockout.retryAfter(email, this.now);
    if (wait !== null)
      return err(429, "rate_limited", "Too many attempts. Wait and try again.", {
        retryAfterSeconds: wait,
      });
    const account = this.accounts.find(
      (a) =>
        a.email === email &&
        a.password === body.password &&
        (kind === "standard" || a.role === "administrator"),
    );
    if (!account) {
      lockout.fail(email, this.now);
      return err(401, "invalid_credentials", "The email address or password is incorrect.");
    }
    lockout.succeed(email);
    return this.openSession(email, kind);
  }

  private openSession(email: string, kind: Session["kind"]): Answer {
    if (this.jar.session) this.sessions.delete(this.jar.session);
    const token = this.newSession(email, kind);
    this.jar.session = token;
    const session = this.sessions.get(token);
    return session ? ok(this.sessionBody(token, session)) : err(500, "internal", "Lost session.");
  }

  /**
   * Mailbox Login like the server's: refused when off; throttled before the "mail server"
   * is asked; every other failure (wrong domain, wrong password, administrator) is the same
   * 401. On success the person is created (never an administrator) and the mailbox added.
   */
  private mailboxSignIn(rawEmail: string, password: string): Answer {
    if (!this.signIn.mailbox)
      return err(403, "method_disabled", "Mailbox Login is turned off on this server.");
    const email = normaliseEmail(rawEmail);
    const wait = this.loginLockout.retryAfter(email, this.now);
    if (wait !== null)
      return err(429, "rate_limited", "Too many attempts. Wait and try again.", {
        retryAfterSeconds: wait,
      });
    const domain = email.split("@")[1] ?? "";
    const domainOk =
      this.signIn.mailboxDomains.length === 0 || this.signIn.mailboxDomains.includes(domain);
    const existing = this.accounts.find((a) => a.email === email);
    if (
      this.options.mailboxAvailable === false ||
      !domainOk ||
      email !== FAKE_MAILBOX.email ||
      password !== FAKE_MAILBOX.password ||
      existing?.role === "administrator"
    ) {
      this.loginLockout.fail(email, this.now);
      return err(401, "invalid_credentials", "The email address or password is incorrect.");
    }
    this.loginLockout.succeed(email);
    if (!existing)
      this.accounts.push({
        id: `u${String(this.accounts.length + 1)}`,
        role: "user",
        name: FAKE_MAILBOX.name,
        email,
        password: "",
      });
    if (!this.mailboxes.has(email)) this.mailboxes.set(email, fakeMailbox(email));
    return this.openSession(email, "standard");
  }

  // ------------------------------------------------------------ mail

  /** Mail stored per person (by email), like the server's per-owner engine data. */
  private readonly mailboxes = new Map<string, FakeMailbox>();

  /** The signed-in person's mail routes; another person's id is the same 404 as none. */
  /**
   * `POST /mail/accounts/{id}/send` like the server's: the same validation order, field
   * paths and codes (a subset of the checks), idempotency by key (a repeat replays the
   * first answer and never transmits again), and the special recipients above.
   */
  private sendMessage(box: FakeMailbox, body: unknown): Answer {
    if (!isObject(body) || typeof body.idempotencyKey !== "string" || typeof body.text !== "string")
      return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
    if (JSON.stringify(body).length > this.limits.maxRequestBytes)
      return err(413, "payload_too_large", "The request body is too large.");
    const key = body.idempotencyKey;
    const earlier = box.sends.get(key);
    if (earlier) {
      if (earlier.kind === "unknown") return sendOutcomeUnknown();
      return ok({ ...earlier.result, sentCopy: earlier.copy, replayed: true });
    }
    const trouble = this.nextSends.shift();
    if (trouble === "busy")
      return err(429, "mail_busy", "Another message is being sent. Wait a moment.", {
        retryAfterSeconds: 5,
      });
    if (trouble === "throttled")
      return err(429, "rate_limited", "Too many messages in a short time.", {
        retryAfterSeconds: 120,
      });
    if (trouble === "proxyError") return { status: 502 };
    if (trouble === "noStoredPassword")
      return err(422, "mail_authentication_failed", "No mailbox password is stored.");
    const problems: FieldProblem[] = [];
    const add = (field: string, code: string, message: string) => {
      problems.push({ field, code, message });
    };
    if (!/^[A-Za-z0-9._:-]{1,128}$/.test(key))
      add("idempotencyKey", "invalid", "Use 1 to 128 letters, digits, '.', '_', ':' or '-'.");
    const from = isObject(body.from) ? body.from : null;
    if (from && normaliseEmail(String(from.address)) !== box.account.email)
      add("from.address", "not_allowed", "You can only send from this account's own address.");
    const lists = { to: body.to, cc: body.cc, bcc: body.bcc };
    const recipients: { field: string; address: string }[] = [];
    for (const [name, list] of Object.entries(lists)) {
      if (list === undefined) continue;
      if (!Array.isArray(list)) return err(400, "invalid_body", "The request body is not valid.");
      list.forEach((r: unknown, i) => {
        const address = isObject(r) && typeof r.address === "string" ? r.address : "";
        if (!/^[^@\s"(),:;<>[\]\\]+@[A-Za-z0-9.-]+$/.test(address))
          add(`${name}[${String(i)}].address`, "invalid", "Enter a complete email address.");
        recipients.push({ field: `${name}[${String(i)}]`, address: address.toLowerCase() });
      });
    }
    if (recipients.length === 0) add("to", "required", "Add at least one recipient.");
    if (recipients.length > this.limits.maxRecipients)
      add("recipients", "too_many", "Too many recipients.");
    const subject = typeof body.subject === "string" ? body.subject : "";
    // eslint-disable-next-line no-control-regex
    if (/[\u0000-\u001f\u007f]/.test(subject))
      add("subject", "invalid", "The subject cannot contain line breaks or control characters.");
    const attachments = Array.isArray(body.attachments) ? body.attachments : [];
    if (attachments.length > this.limits.maxAttachments)
      add("attachments", "too_many", "Too many attachments.");
    let size = new TextEncoder().encode(
      subject + body.text + (typeof body.html === "string" ? body.html : ""),
    ).length;
    let tooLarge = false;
    for (const [i, a] of (attachments as unknown[]).entries()) {
      const b64 = isObject(a) && typeof a.contentBase64 === "string" ? a.contentBase64 : "";
      if (!/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(b64)) {
        add(`attachments[${String(i)}].contentBase64`, "invalid", "This is not valid base64.");
        continue;
      }
      const bytes = (b64.length / 4) * 3 - (b64.endsWith("==") ? 2 : b64.endsWith("=") ? 1 : 0);
      if (bytes > this.limits.maxAttachmentBytes) tooLarge = true;
      size += bytes;
      const type = isObject(a) && typeof a.contentType === "string" ? a.contentType : "";
      if (!/^[A-Za-z0-9!#$&^_.+-]+\/[A-Za-z0-9!#$&^_.+-]+$/.test(type))
        add(
          `attachments[${String(i)}].contentType`,
          "invalid",
          "Use a MIME type such as application/pdf.",
        );
    }
    const link = isObject(body.link) ? body.link : null;
    if (
      link &&
      !box.conversations.some((c) => c.messages.some((m) => m.meta.id === link.messageId))
    )
      add(
        "link.messageId",
        "not_found",
        "The message you are replying to or forwarding was not found.",
      );
    if (problems.length > 0)
      return err(422, "validation_failed", "Some values need attention.", { fields: problems });
    if (tooLarge || size > this.limits.maxMessageBytes)
      return err(413, "message_too_large", "The message is too large.");
    if (trouble === "signInRejected")
      return err(422, "send_sign_in_rejected", "The mail server did not accept the sign-in.");
    if (trouble === "unavailable")
      return err(502, "mail_server_unavailable", "The mail server cannot be reached.");
    if (trouble === "tooLarge")
      return err(413, "message_too_large", "The mail server refused the message's size.");
    const refused = recipients.filter((r) => r.address.startsWith(FAKE_REFUSED_PREFIX));
    if (refused.length === recipients.length)
      return err(422, "recipients_refused", "The mail server refused every recipient.", {
        fields: refused.map((r) => ({ field: r.field, code: "550", message: "No such user here" })),
      });
    const accepted = recipients.filter((r) => !r.address.startsWith(FAKE_REFUSED_PREFIX));
    this.transmitted.push({
      from: box.account.email,
      recipients: accepted.map((r) => r.address),
      subject,
      text: body.text,
      html: typeof body.html === "string" ? body.html : null,
    });
    if (accepted.some((r) => r.address === FAKE_UNKNOWN_OUTCOME)) {
      box.sends.set(key, { kind: "unknown" });
      return sendOutcomeUnknown();
    }
    const messageId = `fake-${String(this.transmitted.length)}@example.test`;
    const stored = `m-sent-${String(this.transmitted.length)}`;
    const copy =
      this.sentCopyMode === "saved"
        ? { status: "saved", folderId: "f2", messageId: stored }
        : this.sentCopyMode === "pending"
          ? { status: "pending", folderId: null, messageId: stored }
          : { status: this.sentCopyMode, folderId: null, messageId: null };
    if (this.sentCopyMode === "saved" || this.sentCopyMode === "pending")
      this.storeSentCopy(
        box,
        stored,
        subject,
        body.text,
        accepted.map((r) => r.address),
      );
    const result = {
      messageId,
      accepted: accepted.map((r) => r.address),
      rejected: refused.map((r) => ({
        address: r.address,
        code: 550,
        reason: "No such user here",
      })),
    };
    box.sends.set(key, { kind: "sent", result, copy, polls: 0 });
    if (trouble === "lost") this.loseResponse = true;
    return ok({ ...result, sentCopy: copy, replayed: false });
  }

  /** Puts the sent message into the Sent folder as its own conversation. */
  private storeSentCopy(
    box: FakeMailbox,
    id: string,
    subject: string,
    text: string,
    to: string[],
  ): void {
    const me = { name: box.account.displayName, address: box.account.email };
    const recipients = to.map((address) => ({ name: null, address }));
    const snippet = text.slice(0, 80);
    box.conversations.unshift({
      folderId: "f2",
      summary: {
        id: `c-${id}`,
        subject,
        participants: [me, ...recipients],
        messageCount: 1,
        unreadCount: 0,
        flagged: false,
        hasAttachments: false,
        latestDate: this.now,
        snippet,
      },
      messages: [
        {
          meta: {
            id,
            folderId: "f2",
            date: this.now,
            subject,
            from: [me],
            to: recipients,
            cc: [],
            flags: { seen: true, answered: false, flagged: false, draft: false },
            hasAttachments: false,
            snippet,
            size: text.length,
          },
          body: { messageId: id, text, hasHtml: false, attachments: [] },
        },
      ],
    });
    const sent = box.folders.find((f) => f.id === "f2");
    if (sent) sent.totalCount += 1;
  }

  private mailRoute(method: string, fullPath: string, session: Session, body: unknown): Answer {
    if (session.kind === "recovery")
      return err(
        403,
        "forbidden",
        "The recovery sign-in cannot open mail. Sign in normally to read your mail.",
      );
    const box = this.mailboxes.get(session.email);
    const notFound = err(404, "not_found", "Not found.");
    const [path = "", query = ""] = fullPath.split("?");
    const parts = path.split("/").slice(2); // ["accounts", "a1", "folders"]
    const route = `${method} ${parts[0] ?? ""}/${parts.length > 1 ? "{id}" : ""}${parts.length > 2 ? `/${parts[2] ?? ""}` : ""}`;
    const id = parts[1] ?? "";
    if (route === "GET accounts/") return ok(box ? [box.account] : []);
    if (route === "GET limits/") return ok(this.limits);
    if (!box) return notFound;
    if (
      method === "GET" &&
      parts.length === 4 &&
      parts[0] === "accounts" &&
      parts[2] === "sent-copies"
    ) {
      const record =
        id === box.account.id ? box.sends.get(decodeURIComponent(parts[3] ?? "")) : undefined;
      if (!record || record.kind !== "sent") return notFound;
      if (record.copy.status === "pending") {
        record.polls += 1;
        if (record.polls >= this.pendingPolls)
          record.copy = { status: "saved", folderId: "f2", messageId: record.copy.messageId };
      }
      return ok(record.copy);
    }
    if (route === "POST accounts/{id}/send")
      return id === box.account.id ? this.sendMessage(box, body) : notFound;
    const folder = box.folders.find((f) => f.id === id);
    switch (route) {
      case "GET accounts/{id}/folders":
        return id === box.account.id ? ok(box.folders) : notFound;
      case "POST accounts/{id}/sync": {
        if (id !== box.account.id) return notFound;
        const fresh = box.synced ? 0 : box.conversations.reduce((n, c) => n + c.messages.length, 0);
        box.synced = true;
        for (const f of box.folders) {
          const messages = box.conversations
            .filter((c) => c.folderId === f.id)
            .flatMap((c) => c.messages);
          f.totalCount = messages.length;
          f.unreadCount = messages.filter((m) => !(m.meta.flags as { seen: boolean }).seen).length;
          f.lastSyncedAt = this.now;
        }
        return ok({ status: "completed", newMessages: fresh, failedFolders: 0, partial: false });
      }
      case "GET folders/{id}/conversations": {
        if (!folder) return notFound;
        const params = new URLSearchParams(query);
        const offset = Number(params.get("offset") ?? "0");
        const limit = Number(params.get("limit") ?? "50");
        if (!Number.isInteger(offset) || offset < 0 || !Number.isInteger(limit) || limit < 1)
          return err(422, "validation_failed", "Some values need attention.", {
            fields: [
              { field: "limit", code: "invalid", message: "Use a whole number (limit: 1 to 500)." },
            ],
          });
        const all = box.synced ? box.conversations.filter((c) => c.folderId === folder.id) : [];
        return ok({
          items: all.slice(offset, offset + limit).map((c) => c.summary),
          total: all.length,
          offset,
          limit,
        });
      }
      case "GET conversations/{id}": {
        const conv = box.synced ? box.conversations.find((c) => c.summary.id === id) : undefined;
        if (!conv) return notFound;
        return ok({
          id: conv.summary.id,
          accountId: box.account.id,
          messages: conv.messages.map((m) => m.meta),
        });
      }
      case "GET messages/{id}/body": {
        const message = box.synced
          ? box.conversations.flatMap((c) => c.messages).find((m) => m.meta.id === id)
          : undefined;
        return message ? ok(message.body) : notFound;
      }
      default:
        return err(404, "not_found", "No such API endpoint");
    }
  }
}

interface FakeMailbox {
  account: { id: string; email: string; displayName: string };
  folders: {
    id: string;
    accountId: string;
    name: string;
    delimiter: string;
    role: string | null;
    selectable: boolean;
    totalCount: number;
    unreadCount: number;
    lastSyncedAt: number | null;
  }[];
  conversations: {
    folderId: string;
    summary: Record<string, unknown> & { id: string };
    messages: { meta: Record<string, unknown> & { id: string }; body: unknown }[];
  }[];
  /** Nothing is listed until the first sync, as on the server. */
  synced: boolean;
  /** Sends by idempotency key (the engine keeps them per account). */
  sends: Map<
    string,
    | { kind: "unknown" }
    | {
        kind: "sent";
        result: { messageId: string; accepted: string[]; rejected: unknown[] };
        copy: { status: string; folderId: string | null; messageId: string | null };
        polls: number;
      }
  >;
}

function sendOutcomeUnknown(): Answer {
  return err(
    502,
    "send_outcome_unknown",
    "The connection to the mail server broke after the message was handed over, so it may have been sent.",
  );
}

/** Fictional mail for `FAKE_MAILBOX`. Bodies are text; one message is HTML only. */
function fakeMailbox(email: string): FakeMailbox {
  const sender = { name: "Test Sender", address: "sender@example.test" };
  const me = { name: FAKE_MAILBOX.name, address: email };
  const flags = (seen: boolean, flagged = false) => ({
    seen,
    answered: false,
    flagged,
    draft: false,
  });
  const at = 1_799_990_000;
  const folder = (id: string, name: string, role: string | null) => ({
    id,
    accountId: "a1",
    name,
    delimiter: "/",
    role,
    selectable: true,
    totalCount: 0,
    unreadCount: 0,
    lastSyncedAt: null,
  });
  return {
    account: { id: "a1", email, displayName: FAKE_MAILBOX.name },
    folders: [folder("f1", "INBOX", "inbox"), folder("f2", "Sent", "sent")],
    synced: false,
    sends: new Map(),
    conversations: [
      {
        folderId: "f1",
        summary: {
          id: "c1",
          subject: "Welcome to the Test Mailbox",
          participants: [sender, me],
          messageCount: 2,
          unreadCount: 1,
          flagged: false,
          hasAttachments: false,
          latestDate: at + 600,
          snippet: "A formatted follow-up.",
        },
        messages: [
          {
            meta: {
              id: "m1",
              folderId: "f1",
              date: at,
              subject: "Welcome to the Test Mailbox",
              from: [sender],
              to: [me],
              cc: [],
              flags: flags(true),
              hasAttachments: false,
              snippet: "Hello, this is fictional test mail.",
              size: 512,
            },
            body: {
              messageId: "m1",
              text: "Hello, this is fictional test mail.\n\n- It is plain text\n- <b>Tags stay text</b>",
              hasHtml: false,
              attachments: [],
            },
          },
          {
            meta: {
              id: "m2",
              folderId: "f1",
              date: at + 600,
              subject: "Re: Welcome to the Test Mailbox",
              from: [sender],
              to: [me],
              cc: [],
              flags: flags(false),
              hasAttachments: false,
              snippet: "A formatted follow-up.",
              size: 900,
            },
            body: { messageId: "m2", text: null, hasHtml: true, attachments: [] },
          },
        ],
      },
      {
        folderId: "f1",
        summary: {
          id: "c2",
          subject: "Quarterly Numbers",
          participants: [sender, me],
          messageCount: 1,
          unreadCount: 0,
          flagged: true,
          hasAttachments: true,
          latestDate: at - 86_400,
          snippet: "The numbers are attached.",
        },
        messages: [
          {
            meta: {
              id: "m3",
              folderId: "f1",
              date: at - 86_400,
              subject: "Quarterly Numbers",
              from: [sender],
              to: [me],
              cc: [],
              flags: flags(true, true),
              hasAttachments: true,
              snippet: "The numbers are attached.",
              size: 20_480,
            },
            body: {
              messageId: "m3",
              text: "The numbers are attached.",
              hasHtml: true,
              attachments: [
                { filename: "numbers.csv", contentType: "text/csv", size: 18_000, inline: false },
              ],
            },
          },
        ],
      },
    ],
  };
}
