/**
 * In-memory setup and sign-in server, for tests and for UI development without a
 * WeMailIt server (see "Running the UI Without a Server" in docs/development.md).
 *
 * Every value here is fictional test data. It never talks to the network and is not
 * part of a production build: `main.tsx` only imports it in Vite dev mode.
 */

import {
  ApiError,
  type ApiClients,
  type AuthClient,
  type CompleteSetupRequest,
  type CompleteSetupResult,
  type DetectResult,
  type LoginKind,
  type LoginResult,
  type SessionUser,
  type SetupClient,
  type SetupSessionResult,
  type SetupStatus,
  type SignInMethods,
  type SsoTestRequest,
  type SsoTestResult,
} from "./types.ts";

/** Test values of the fake server (not real accounts). */
export const FAKE_SETUP_CODE = "ABCD-EFGH-JKLM";
export const FAKE_ADMIN = {
  name: "Test Administrator",
  email: "admin@example.test",
  password: "fake-admin-password",
} as const;
export const FAKE_MAILBOX = {
  name: "Test Person",
  email: "person@example.test",
  password: "fake-mailbox-password",
} as const;

export type FakeStart = "setupRequired" | "signedOut" | "signedIn" | "unreachable";

export interface FakeOptions {
  start?: FakeStart;
  /** Delay of every call, so busy states are visible in development. */
  latencyMs?: number;
  detect?: "detected" | "notFound" | "notAvailable";
  ssoTest?: "ok" | "failed" | "notAvailable";
  complete?: "ok" | "sessionExpired" | "rejected";
  methods?: SignInMethods;
}

const DEFAULT_METHODS: SignInMethods = {
  local: "on",
  mailbox: "on",
  mailboxDomains: ["example.test"],
  sso: [{ id: "example-sso", name: "Example SSO", available: true }],
};

const MAX_ATTEMPTS = 5;

function normaliseCode(code: string): string {
  return code.replace(/[\s-]/g, "").toUpperCase();
}

export class FakeServer implements ApiClients {
  readonly setup: SetupClient;
  readonly auth: AuthClient;

  /** What the UI sent, for tests. Secrets included: this never leaves the test. */
  readonly calls = {
    sessions: [] as string[],
    detect: [] as string[],
    ssoTests: [] as SsoTestRequest[],
    complete: [] as CompleteSetupRequest[],
    logins: [] as { kind: LoginKind; email: string }[],
    logouts: 0,
    ssoStarted: [] as string[],
  };

  unreachable: boolean;
  setupRequired: boolean;
  session: SessionUser | null;
  methods: SignInMethods;
  private setupSession = false;
  private codeAttempts = 0;
  private loginFailures = 0;
  private readonly accounts: { kind: LoginKind; name: string; email: string; password: string }[] =
    [
      { kind: "local", ...FAKE_ADMIN },
      { kind: "mailbox", ...FAKE_MAILBOX },
    ];

  constructor(private readonly options: FakeOptions = {}) {
    const start = options.start ?? "signedOut";
    this.unreachable = start === "unreachable";
    this.setupRequired = start === "setupRequired";
    this.session =
      start === "signedIn"
        ? { name: FAKE_ADMIN.name, email: FAKE_ADMIN.email, administrator: true }
        : null;
    this.methods = options.methods ?? DEFAULT_METHODS;
    this.setup = this.makeSetupClient();
    this.auth = this.makeAuthClient();
  }

  private async wait(): Promise<void> {
    const ms = this.options.latencyMs ?? 0;
    if (ms > 0)
      await new Promise((resolve) => {
        setTimeout(resolve, ms);
      });
    if (this.unreachable) throw new ApiError("Cannot reach the server", 0);
  }

  private makeSetupClient(): SetupClient {
    return {
      getStatus: async (): Promise<SetupStatus> => {
        await this.wait();
        return { setupRequired: this.setupRequired };
      },
      startSession: async (setupCode: string): Promise<SetupSessionResult> => {
        await this.wait();
        this.calls.sessions.push(setupCode);
        if (!this.setupRequired) return { kind: "alreadyComplete" };
        if (this.codeAttempts >= MAX_ATTEMPTS) return { kind: "tooManyAttempts" };
        if (normaliseCode(setupCode) !== normaliseCode(FAKE_SETUP_CODE)) {
          this.codeAttempts += 1;
          return this.codeAttempts >= MAX_ATTEMPTS
            ? { kind: "tooManyAttempts" }
            : { kind: "invalid" };
        }
        this.setupSession = true;
        return { kind: "ok" };
      },
      detectMailServer: async (host: string): Promise<DetectResult> => {
        await this.wait();
        this.calls.detect.push(host);
        const mode = this.options.detect ?? "notAvailable";
        if (mode === "notAvailable") return { kind: "notAvailable" };
        if (mode === "notFound")
          return { kind: "notFound", message: `No Mailcow autodiscover answer from ${host}.` };
        const domain = host.replace(/^[^.]+\./, "");
        return {
          kind: "detected",
          source: `Mailcow autodiscover on autoconfig.${domain}`,
          endpoints: [
            { service: "imap", address: `${host}:993`, security: "tls" },
            { service: "smtp", address: `${host}:465`, security: "tls" },
            { service: "sieve", address: `${host}:4190`, security: "starttls" },
            { service: "dav", address: `https://${host}/SOGo/dav/`, security: "https" },
          ],
        };
      },
      testSso: async (request: SsoTestRequest): Promise<SsoTestResult> => {
        await this.wait();
        this.calls.ssoTests.push(request);
        const mode = this.options.ssoTest ?? "notAvailable";
        if (mode === "notAvailable") return { kind: "notAvailable" };
        if (mode === "failed")
          return { kind: "failed", message: "No discovery document at that address." };
        const host =
          request.preset === "google"
            ? "accounts.google.com"
            : (request.issuer.replace(/^https?:\/\//, "").split("/")[0] ?? "");
        return { kind: "ok", host, signingKeys: 2, pkce: true };
      },
      complete: async (request: CompleteSetupRequest): Promise<CompleteSetupResult> => {
        await this.wait();
        this.calls.complete.push(request);
        const mode = this.options.complete ?? "ok";
        if (mode === "sessionExpired" || !this.setupSession) return { kind: "sessionExpired" };
        if (mode === "rejected")
          return { kind: "rejected", message: "The administrator email address is not valid." };
        this.setupRequired = false;
        this.setupSession = false;
        const { administrator, signIn } = request;
        this.accounts.push({
          kind: "local",
          name: administrator.name,
          email: administrator.email,
          password: administrator.password,
        });
        this.methods = {
          local: signIn.local ? "on" : "off",
          mailbox: signIn.mailbox ? "on" : "off",
          mailboxDomains: signIn.mailbox?.domains ?? [],
          sso: (signIn.sso?.providers ?? []).map((p) => ({
            id: p.slug,
            name: p.name,
            available: true,
          })),
        };
        return { kind: "ok" };
      },
      ssoRedirectUrl: (slug: string) => `https://webmail.example.test/auth/oidc/${slug}/callback`,
    };
  }

  private makeAuthClient(): AuthClient {
    return {
      getMethods: async () => {
        await this.wait();
        return this.methods;
      },
      getSession: async () => {
        await this.wait();
        return this.session;
      },
      login: async (kind: LoginKind, email: string, password: string): Promise<LoginResult> => {
        await this.wait();
        this.calls.logins.push({ kind, email });
        if (this.methods[kind] === "notAvailable") return { kind: "notAvailable" };
        if (this.loginFailures >= MAX_ATTEMPTS) return { kind: "throttled", retryAfterSeconds: 30 };
        const account = this.accounts.find(
          (a) =>
            a.kind === kind &&
            a.email.toLowerCase() === email.trim().toLowerCase() &&
            a.password === password,
        );
        if (!account) {
          this.loginFailures += 1;
          return this.loginFailures >= MAX_ATTEMPTS
            ? { kind: "throttled", retryAfterSeconds: 30 }
            : { kind: "invalid" };
        }
        this.loginFailures = 0;
        this.session = {
          name: account.name,
          email: account.email,
          administrator: account.kind === "local",
        };
        return { kind: "ok", user: this.session };
      },
      logout: async () => {
        await this.wait();
        this.calls.logouts += 1;
        this.session = null;
      },
      beginSso: (providerId: string) => {
        this.calls.ssoStarted.push(providerId);
      },
    };
  }
}
