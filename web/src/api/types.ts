/**
 * What the UI needs from the WeMailIt server for First Time Setup and sign-in.
 *
 * Components depend on these interfaces only. `http.ts` implements them over `/api/v1`
 * (the only module that knows URLs, JSON shapes and the CSRF header); `fake.ts` is an
 * in-memory implementation for tests and for UI development without a server.
 *
 * Secrets (passwords, the client secret, the Mailcow API key, the Setup Code) are
 * passed through these calls and never kept anywhere else than in component state.
 */

/** A request the server could not answer, or answered with an unexpected status. */
export class ApiError extends Error {
  /** HTTP status, or 0 when the server could not be reached at all. */
  readonly status: number;
  /** Machine-readable code from the server's error body, when there is one. */
  readonly code: string | undefined;

  constructor(message: string, status: number, code?: string) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
  }
}

// ---------------------------------------------------------------- setup

export interface SetupStatus {
  /** True until an administrator has finished First Time Setup. */
  setupRequired: boolean;
}

export type SetupSessionResult =
  | { kind: "ok" }
  /** The code is wrong. */
  | { kind: "invalid" }
  /** Too many wrong codes; the server has printed a new one. */
  | { kind: "tooManyAttempts" }
  /** Setup was finished by someone else in the meantime. */
  | { kind: "alreadyComplete" };

export type TransportSecurity = "tls" | "starttls";

export interface DetectedEndpoint {
  service: "imap" | "smtp" | "sieve" | "dav";
  /** host:port for IMAP, SMTP and Sieve; a URL for CalDAV/CardDAV. */
  address: string;
  security: "tls" | "starttls" | "https";
}

export type DetectResult =
  | { kind: "detected"; source: string; endpoints: DetectedEndpoint[] }
  | { kind: "notFound"; message: string }
  /** The server cannot detect settings yet. */
  | { kind: "notAvailable" };

export interface SsoTestRequest {
  preset: SsoPreset;
  issuer: string;
  clientId: string;
}

export type SsoTestResult =
  | { kind: "ok"; host: string; signingKeys: number; pkce: boolean }
  | { kind: "failed"; message: string }
  /** The server cannot test providers yet. */
  | { kind: "notAvailable" };

export type SsoPreset = "authentik" | "keycloak" | "entra" | "google" | "generic";

export interface MailServerTarget {
  host: string;
  port: number;
  security: TransportSecurity;
}

export type MailServerConfig =
  | { kind: "mailcow"; host: string; apiKey: string | null }
  | {
      kind: "other";
      imap: MailServerTarget;
      smtp: MailServerTarget;
      sieveHost: string | null;
      davUrl: string | null;
    };

export interface SsoProviderConfig {
  preset: SsoPreset;
  /** Button name: "Sign In With <name>". */
  name: string;
  /** Path segment of the redirect URL, derived from the name. */
  slug: string;
  issuer: string;
  clientId: string;
  clientSecret: string;
  scopes: string[];
  emailClaim: string;
  adminGroup: string | null;
  newPeople: "automatic" | "invitedOnly";
  requireVerifiedEmail: boolean;
}

export interface CompleteSetupRequest {
  administrator: {
    name: string;
    email: string;
    password: string;
    setUpTwoStepAtFirstSignIn: boolean;
  };
  /** null: skipped, add it later in Administration. */
  mailServer: MailServerConfig | null;
  signIn: {
    /** null: method off. */
    local: {
      selfRegistration: { allowed: boolean; domains: string[] };
      requireTwoStep: "administrators" | "everyone" | "optional";
    } | null;
    mailbox: {
      server: { source: "mailServer" } | { source: "other"; host: string };
      domains: string[];
      addMailboxOnFirstSignIn: boolean;
    } | null;
    sso: { providers: SsoProviderConfig[] } | null;
  };
}

export type CompleteSetupResult =
  | { kind: "ok" }
  /** The setup session expired or the Setup Code stopped working. */
  | { kind: "sessionExpired" }
  /** The server refused the settings; `message` says why. */
  | { kind: "rejected"; message: string };

export interface SetupClient {
  getStatus(): Promise<SetupStatus>;
  /** Exchanges the Setup Code for a setup session (a cookie). */
  startSession(setupCode: string): Promise<SetupSessionResult>;
  detectMailServer(host: string): Promise<DetectResult>;
  testSso(request: SsoTestRequest): Promise<SsoTestResult>;
  complete(request: CompleteSetupRequest): Promise<CompleteSetupResult>;
  /** The redirect URL to register at an identity provider for a provider slug. */
  ssoRedirectUrl(slug: string): string;
}

// ---------------------------------------------------------------- auth

/** "notAvailable": switched on, but this server cannot do it yet. */
export type MethodAvailability = "on" | "off" | "notAvailable";

export interface SsoButton {
  id: string;
  name: string;
  available: boolean;
}

export interface SignInMethods {
  local: MethodAvailability;
  mailbox: MethodAvailability;
  /** Mailbox Login is limited to these domains; empty means any. */
  mailboxDomains: string[];
  sso: SsoButton[];
}

export interface SessionUser {
  name: string;
  email: string;
  administrator: boolean;
}

export type LoginKind = "local" | "mailbox";

export type LoginResult =
  | { kind: "ok"; user: SessionUser }
  | { kind: "invalid" }
  | { kind: "throttled"; retryAfterSeconds: number }
  | { kind: "notAvailable" };

export interface AuthClient {
  getMethods(): Promise<SignInMethods>;
  /** The signed-in person, or null when nobody is signed in. */
  getSession(): Promise<SessionUser | null>;
  login(kind: LoginKind, email: string, password: string): Promise<LoginResult>;
  logout(): Promise<void>;
  /** Leaves the app for the identity provider. */
  beginSso(providerId: string): void;
}

export interface ApiClients {
  setup: SetupClient;
  auth: AuthClient;
}
