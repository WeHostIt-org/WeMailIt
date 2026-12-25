/**
 * What the UI needs from the WeMailIt server for First Time Setup, sign-in and reading
 * mail.
 *
 * Components depend on these interfaces only. `http.ts` implements them over `/api/v1`
 * (the only module that knows URLs, status codes, error bodies and the CSRF header);
 * `fake.ts` is an in-memory server for tests and for UI development without a server.
 *
 * The server's contract is `api/openapi.json`. The request types marked "wire" below are
 * sent exactly as they are, so they mirror the contract's schemas field for field;
 * `contract.test.ts` checks them (and the fake's answers) against `api/openapi.json`.
 *
 * Secrets (passwords, the client secret, the Mailcow API key, the Setup Code) are
 * passed through these calls and never kept anywhere else than in component state.
 */

import type { MailcowClient } from "./mailcow.ts";
import type { PasskeysClient } from "./passkeyTypes.ts";
import type { PasswordLinksClient } from "./passwordLinks.ts";
import type { PeopleClient } from "./peopleTypes.ts";
import type { SignatureStore } from "./signatures.ts";
import type { LaterStore } from "./later.ts";

/**
 * `503`: the server is busy for a moment (`server_busy`, or a proxy's own 503). Said the
 * same way everywhere, so the person knows to try again rather than that something broke.
 */
export const SERVER_BUSY = "The server is busy right now. Wait a moment and try again.";

/** A request the server could not answer, or answered with an unexpected status. */
export class ApiError extends Error {
  /** HTTP status, or 0 when the server could not be reached at all. */
  readonly status: number;
  /** Machine-readable code from the server's error body, when there is one. */
  readonly code: string | undefined;
  /** A busy answer (429): how long to wait before asking again, when the server said. */
  readonly retryAfterSeconds: number | undefined;

  constructor(message: string, status: number, code?: string, retryAfterSeconds?: number) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
    this.retryAfterSeconds = retryAfterSeconds;
  }
}

/**
 * What to say when a sign-in request failed without an answer to show: busy for a `503`,
 * otherwise that the server could not be reached.
 */
export function signInFailureText(err: unknown): string {
  return err instanceof ApiError && err.status === 503
    ? SERVER_BUSY
    : "Cannot reach the server. Check your connection and try again.";
}

/** One problem with one field of a request (wire: `FieldError`). */
export interface FieldProblem {
  /** Path in the request body, e.g. `signInMethods.singleSignOn.providers[0].issuer`. */
  field: string;
  /** Machine-readable reason, e.g. `required`, `policy`, `invalid`. */
  code: string;
  /** Human-readable explanation. */
  message: string;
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
  /** That was the fifth wrong code; the server has printed a new one in its log. */
  | { kind: "replaced" }
  /** Too many attempts from this address; wait before trying again. */
  | { kind: "throttled"; retryAfterSeconds: number }
  /** Setup was finished by someone else in the meantime. */
  | { kind: "alreadyComplete" };

/** Wire: `DetectOutcome`. The outcome of Detect Settings as a whole. */
export type DetectOutcome =
  /** The host was looked up and each service was asked. */
  | "checked"
  /** The name could not be looked up. */
  | "name_not_found"
  /** The host resolves to a private address and `privateNetwork` was not set. */
  | "private_network_needed"
  /** The host resolves to an address that is never contacted (loopback, link-local, …). */
  | "address_not_allowed"
  /** The name resolves to more addresses than a detection looks at; nothing was contacted. */
  | "too_many_addresses"
  /** This server's own connection rules refused the address; nothing was contacted. */
  | "not_allowed_by_policy";

/** Wire: `DetectFinding`. What one service gave; never anything the server said. */
export type DetectFinding =
  | "found"
  | "not_reachable"
  | "not_offered"
  | "certificate_problem"
  /** The port answered, but not with encryption (plain text where TLS was expected). */
  | "not_encrypted"
  /** The encrypted connection could not be set up (broken off or refused mid-way). */
  | "tls_failed"
  /** This server could not load the certificates it checks others against. */
  | "trust_store_unavailable"
  | "not_checked";

/** Wire: `DetectedService`. A Mailcow service at its fixed port and security. */
export interface DetectedService {
  port: number;
  security: "tls" | "starttls" | "https";
  result: DetectFinding;
}

/** Wire: `DetectMailServerResponse`. */
export interface MailDetection {
  /** The host, normalised. */
  host: string;
  outcome: DetectOutcome;
  imap: DetectedService;
  smtp: DetectedService;
  sieve: DetectedService;
  dav: DetectedService;
}

/** Answer of Detect Settings. */
export type DetectResult =
  /** The server ran the detection (it may have found nothing, or refused the host). */
  | { kind: "done"; detection: MailDetection }
  /** The server refused the host name; `message` says what is wrong. */
  | { kind: "invalid"; message: string }
  /** A detection is already running, or too many were run; wait before trying again. */
  | { kind: "throttled"; retryAfterSeconds: number; message: string }
  /** The setup session ended: enter the Setup Code again. */
  | { kind: "sessionExpired" }
  /** Someone else finished setup in the meantime. */
  | { kind: "alreadyComplete" };

/** Where looked-up settings came from: `autoconfig.<domain>` or the domain's web site. */
export type LookupSource = "autoconfig_host" | "well_known";

/** Why a source gave no settings (wire: `LookupProblem` / the desktop's `problem`). */
export type LookupProblem =
  | "not_published"
  | "unreachable"
  | "timed_out"
  | "refused"
  | "too_large"
  | "not_settings"
  | "no_secure_settings"
  | "redirected_elsewhere"
  | "server_not_public"
  /** Not asked now: the site had its share of requests, or asked WeMailIt to wait. */
  | "busy";

/** One server a lookup suggests (wire: `SuggestedServer`). */
export interface SuggestedServer {
  /** In ASCII (an international name in its `xn--` form). */
  host: string;
  port: number;
  security: TransportSecurity;
  /** In the address's domain (or a subdomain of it), or elsewhere. */
  place: "in_domain" | "elsewhere";
  /**
   * What the host resolves to. `not_public` only on the desktop app (the server drops such
   * suggestions); `not_found`: it does not resolve now.
   */
  addresses: "public" | "not_public" | "not_found";
  /** A login name other than the email address, if the file names one. */
  username: string | null;
}

/** Settings a lookup found (wire: `FoundMailSettings`). */
export interface FoundMailSettings {
  source: LookupSource;
  /** The address that answered, without its query. */
  sourceAddress: string;
  imap: SuggestedServer;
  smtp: SuggestedServer;
  /** IMAP and SMTP entries of the file that were refused (unencrypted ones). */
  refused: number;
}

/** What a lookup found (wire: `LookUpMailSettingsResponse`). */
export interface MailSettingsLookup {
  /** The domain asked, in ASCII. */
  domain: string;
  found: FoundMailSettings | null;
  /** The sources that gave nothing, in order. */
  tried: { source: LookupSource; problem: LookupProblem }[];
}

export type LookupResult =
  | { kind: "done"; lookup: MailSettingsLookup }
  /** The address was refused; `message` says what is wrong. */
  | { kind: "invalid"; message: string }
  /** A lookup or detection is running, or too many were run. */
  | { kind: "throttled"; retryAfterSeconds: number; message: string }
  | { kind: "sessionExpired" }
  | { kind: "alreadyComplete" };

/** Wire: `TestSsoOutcome`. */
export type SsoTestOutcome =
  /** Discovery and signing keys can be used; the client id and secret were not checked. */
  | "connected"
  | "address_not_allowed"
  | "unreachable"
  | "timed_out"
  | "not_found"
  | "not_a_provider"
  /** The provider names another issuer; often only the last "/" differs. */
  | "issuer_differs"
  | "not_supported"
  | "keys_unavailable"
  | "no_signing_keys";

/** Answer of Test Connection. */
export type SsoTestResult =
  /** `publicUrlSet` false: signing in stays off until the server's public address is set. */
  | { kind: "done"; outcome: SsoTestOutcome; publicUrlSet: boolean }
  /** The server refused the input; `message` says what is wrong. */
  | { kind: "invalid"; message: string }
  | { kind: "throttled"; retryAfterSeconds: number; message: string }
  | { kind: "sessionExpired" }
  | { kind: "alreadyComplete" };

/** Answer of Test Connection for a saved provider (Administration). */
export type TestProviderResult =
  Extract<SsoTestResult, { kind: "done" | "throttled" }> | { kind: "notFound" };

/** Wire: `SsoProviderType`. */
export type SsoProviderType = "authentik" | "keycloak" | "entra_id" | "google" | "generic";

/** Wire: `TestSsoRequest`. */
export interface SsoTestRequest {
  type: SsoProviderType;
  /** Omit for Google. */
  issuer?: string;
}

/** Wire: `TransportSecurity`. */
export type TransportSecurity = "tls" | "starttls";

/** Wire: `Endpoint`. */
export interface Endpoint {
  host: string;
  port: number;
  security: TransportSecurity;
}

/** Wire: `MailServerInput`. */
export type MailServerInput =
  | { kind: "mailcow"; host: string; apiKey?: string | null; privateNetwork?: boolean }
  | {
      kind: "other";
      imap: Endpoint;
      smtp: Endpoint;
      sieveHost?: string | null;
      davUrl?: string | null;
      /**
       * The administrator states that the mail servers are on a private network (host
       * names may resolve to private addresses). The server's default is `false`; the
       * web client never sends it.
       */
      privateNetwork?: boolean;
    };

/** Wire: `TwoStepPolicy`. */
export type TwoStepPolicy = "administrators_only" | "everyone" | "optional";

/** Wire: `NewPeoplePolicy`. */
export type NewPeoplePolicy = "create_automatically" | "administrator_added_only" | "group_members";

/** Wire: `SsoProviderInput` (as sent during setup: no `id`). */
export interface SsoProviderInput {
  type: SsoProviderType;
  buttonName: string;
  /** Omit for Google. */
  issuer?: string;
  clientId: string;
  clientSecret: string;
  scopes: string[];
  emailClaim?: string;
  adminGroup?: string | null;
  newPeople: NewPeoplePolicy;
  requireVerifiedEmail: boolean;
}

/** Wire: `SignInMethodsInput`. */
export interface SignInMethodsInput {
  localAccounts: {
    enabled: boolean;
    selfRegistration: boolean;
    selfRegistrationDomains: string[];
    twoStepPolicy: TwoStepPolicy;
  };
  mailboxLogin: {
    enabled: boolean;
    server: "mail_server" | "custom";
    customImap?: Endpoint | null;
    allowedDomains: string[];
    autoAddMailbox: boolean;
  };
  singleSignOn: {
    enabled: boolean;
    providers: SsoProviderInput[];
  };
}

/** Wire: `Language`. */
export type Language = "en-US" | "en-GB" | "de" | "es" | "fr" | "nl";

/** Wire: `Theme`. */
export type Theme = "system" | "light" | "dark";

/** Wire: `SetupCompleteRequest`, the body of `POST /setup/complete`. */
export interface SetupCompleteRequest {
  general: { language: Language; theme: Theme };
  administrator: {
    name: string;
    email: string;
    password: string;
    twoStepAtFirstSignIn: boolean;
  };
  /** null: the step was skipped; add it later. */
  mailServer: MailServerInput | null;
  signInMethods: SignInMethodsInput;
}

export type CompleteSetupResult =
  /** Saved; the administrator is now signed in. */
  | { kind: "ok"; user: SessionUser }
  /** Saved; the administrator must set up two-step verification before the session opens. */
  | { kind: "twoStep"; pending: PendingSignIn }
  /** The setup session ended (or the page lost it): enter the Setup Code again. */
  | { kind: "sessionExpired" }
  /** Someone else finished setup in the meantime. */
  | { kind: "alreadyComplete" }
  /** The server refused some values; `fields` says which (may be empty). */
  | { kind: "invalid"; message: string; fields: FieldProblem[] };

export interface SetupClient {
  getStatus(): Promise<SetupStatus>;
  /** Exchanges the Setup Code for a setup session (a cookie plus a CSRF token in memory). */
  startSession(setupCode: string): Promise<SetupSessionResult>;
  /**
   * Detect Settings for a Mailcow host, without credentials. `privateNetwork`: the
   * administrator states the server is on a private network (private addresses allowed).
   * `signal` aborts it (the server then stops the detection); the call rejects with an
   * `ApiError` of status 0 and code `aborted`.
   */
  detectMailServer(
    host: string,
    privateNetwork: boolean,
    signal?: AbortSignal,
  ): Promise<DetectResult>;
  /**
   * Looks up the settings an email address's domain publishes (`autoconfig.<domain>`, then
   * the domain's web site), without credentials. Only for the administrator's setup step.
   * `signal` aborts it like `detectMailServer`.
   */
  lookUpMailSettings(email: string, signal?: AbortSignal): Promise<LookupResult>;
  /** Checks a provider's discovery document and signing keys. */
  testSso(request: SsoTestRequest): Promise<SsoTestResult>;
  complete(request: SetupCompleteRequest): Promise<CompleteSetupResult>;
  /** The redirect URL to register at an identity provider for a provider slug. */
  ssoRedirectUrl(slug: string): string;
}

// ---------------------------------------------------------------- auth

/** "notAvailable": turned on by the administrator, but this server cannot do it yet. */
export type MethodAvailability = "on" | "off" | "notAvailable";

export interface SsoButton {
  /** The provider's slug. */
  id: string;
  /** Shown as "Sign In With <name>". */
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

/** Wire: `SessionMethod`. How the first factor of a sign-in was done. */
export type SessionMethod = "local_accounts" | "mailbox_login" | "single_sign_on" | "recovery";

/**
 * Wire: `SecondStep`. What the second step of a sign-in was. `passkey`: a passkey sign-in
 * (both steps at once, D7); `security_key`: a key after the first step.
 */
export type SecondStep =
  "none" | "code" | "recovery_code" | "trusted_browser" | "passkey" | "security_key";

export interface SessionUser {
  name: string;
  email: string;
  administrator: boolean;
  /** Signed in with the administrator recovery sign-in (a short session). */
  recovery: boolean;
  twoStepEnabled: boolean;
  method: SessionMethod;
  secondStep: SecondStep;
}

export type LoginKind = "local" | "mailbox";

/** Wire: `PendingStage`. */
export type PendingStage = "code" | "set_up" | "codes";

/**
 * Wire: `PendingSignInResponse` without its CSRF token (kept by the HTTP client). The
 * password was accepted; a second step is needed before a session opens.
 */
export interface PendingSignIn {
  /** code: enter a code; set_up: required enrolment; codes: save recovery codes. */
  stage: PendingStage;
  user: { name: string; email: string };
  method: SessionMethod;
  kind: "standard" | "recovery";
  /** The administrator allows trusted browsers and this is not the recovery sign-in. */
  trustBrowserOffered: boolean;
  /** Why set-up is required (stage `set_up`). */
  requiredFor: "administrators" | "everyone" | "you" | null;
  /** At stage `codes`: after enrolment, or the last recovery code was used. */
  codesReason: "set_up" | "none_left" | null;
  /**
   * Stage `code`: Use Your Security Key is offered first (a usable key, keys allowed as a
   * second step). Stage `set_up`: adding one security key is offered beside the app (D30).
   */
  securityKeyOffered: boolean;
  /** Stage `code`: two-step verification is on, so a recovery code passes (D9). */
  codeOffered: boolean;
  /** Stage `code`: the person has an authenticator app, so its code passes. */
  appOffered: boolean;
  expiresAt: number;
}

export type LoginResult =
  | { kind: "ok"; user: SessionUser }
  /** The password was right; a second step is needed (`202`). */
  | { kind: "twoStep"; pending: PendingSignIn }
  | { kind: "invalid" }
  | { kind: "throttled"; retryAfterSeconds: number }
  /** The method is off, or this server cannot do it yet. */
  | { kind: "notAvailable" };

export interface AuthClient {
  getMethods(): Promise<SignInMethods>;
  /** The signed-in person, or null when nobody is signed in. */
  getSession(): Promise<SessionUser | null>;
  login(kind: LoginKind, email: string, password: string): Promise<LoginResult>;
  /**
   * Starts single sign-on with a provider (its slug): leaves the page for the identity
   * provider. The browser comes back to `/`, or to `/?sso=failed` when it did not work.
   */
  startSso(slug: string): void;
  /** The administrator recovery sign-in (works even when Local Accounts is off). */
  recover(email: string, password: string): Promise<LoginResult>;
  logout(): Promise<void>;
  /** Changes the signed-in person's WeMailIt password; other sessions end. */
  changePassword(currentPassword: string, newPassword: string): Promise<ChangePasswordResult>;
}

export type ChangePasswordResult =
  | { kind: "ok"; user: SessionUser }
  /** `fields` name `currentPassword` (code `incorrect`) or `newPassword` (policy). */
  | { kind: "invalid"; fields: FieldProblem[] }
  | { kind: "throttled"; retryAfterSeconds: number };

// ---------------------------------------------------------------- two-step verification

/** Wire: `TwoStepSetupResponse`. The setup key is a secret: keep it in component state only. */
export interface TwoStepSetup {
  /** Base32, 32 characters, no spaces. */
  setupKey: string;
  otpauthUri: string;
  account: string;
  issuer: string;
  algorithm: "SHA1";
  digits: 6;
  period: 30;
  expiresAt: number;
}

/**
 * Answers to a code or recovery code. `expired`: the pending sign-in (or the session) is
 * gone, sign in again; `wrongStep`: the request does not fit the current stage.
 */
export type CodeProblem =
  | { kind: "invalid" }
  | { kind: "alreadyUsed" }
  | { kind: "throttled"; retryAfterSeconds: number }
  | { kind: "wrongStep" }
  | { kind: "expired" };

export type PendingResult<T> = ({ kind: "ok" } & T) | { kind: "wrongStep" } | { kind: "expired" };

export type PendingCodeResult = { kind: "ok"; user: SessionUser } | CodeProblem;

export type RecoveryCodeResult =
  /** Signed in; `user` is null when no codes are left: make new ones, then finish. */
  { kind: "ok"; recoveryCodesLeft: number; user: SessionUser | null } | CodeProblem;

export type SetupConfirmResult = { kind: "ok"; recoveryCodes: string[] } | CodeProblem;

/**
 * The half-finished sign-in after the password (`/auth/two-step/*`). It is not a session:
 * nothing else works until it is finished. Recovery codes and setup keys returned here are
 * secrets: show them, never store them.
 */
export interface TwoStepClient {
  /** The pending sign-in, or null when there is none (or it expired). */
  getPending(): Promise<PendingSignIn | null>;
  submitCode(code: string, trustBrowser: boolean): Promise<PendingCodeResult>;
  submitRecoveryCode(code: string): Promise<RecoveryCodeResult>;
  startSetup(): Promise<PendingResult<{ setup: TwoStepSetup }>>;
  confirmSetup(code: string): Promise<SetupConfirmResult>;
  newRecoveryCodes(): Promise<PendingResult<{ codes: string[] }>>;
  /** After the codes were saved: opens the session. */
  finish(): Promise<PendingResult<{ user: SessionUser }>>;
  /** Ends the pending sign-in (Sign Out). */
  cancel(): Promise<void>;
}

// ---------------------------------------------------------------- account security

export interface TrustedBrowser {
  id: string;
  label: string;
  createdAt: number;
  expiresAt: number;
  lastUsedAt: number | null;
  thisBrowser: boolean;
}

export interface SessionEntry {
  id: string;
  label: string;
  current: boolean;
  kind: "standard" | "recovery";
  method: SessionMethod;
  secondStep: SecondStep;
  /** Signed in with a passkey (its method is the passkey's root, `local_accounts`). */
  passkey: boolean;
  createdAt: number;
  lastSeenAt: number;
  clientIp: string | null;
}

/** `provider`: a new sign-in at the single sign-on provider of this session. */
export type ConfirmKind = "password" | "code" | "mailbox_password" | "provider" | "unavailable";

/** Wire: `AccountSecurityResponse`. */
export interface AccountSecurity {
  user: { name: string; email: string; role: "administrator" | "user" };
  session: { method: SessionMethod; kind: "standard" | "recovery" };
  policy: TwoStepPolicy;
  twoStep: {
    enabled: boolean;
    enabledAt: number | null;
    lastUsedAt: number | null;
    /** The policy requires it for this person: it cannot be turned off. */
    required: boolean;
    /** False after single sign-on, and after Mailbox Login when the administrator says so. */
    askedAfterThisSignIn: boolean;
    recoveryCodesLeft: number | null;
    trustedBrowsersAllowed: boolean;
    trustedBrowsers: TrustedBrowser[];
  };
  password: { kind: "wemailit" | "mailbox" | "single_sign_on"; changedAt: number | null };
  /** The current session first, then the newest. */
  sessions: SessionEntry[];
  /** `passkeyOffered`: a usable key can confirm too (keys allowed as a second step, D14). */
  confirm: {
    kind: ConfirmKind;
    /** The provider's button name (kind `provider`). */
    providerName: string | null;
    /** A code or recovery code confirms too. */
    codeOffered: boolean;
    /** Signing in counts, for 8 hours. */
    confirmedUntil: number | null;
    /** Until when a typed code allows changing the authenticator app and recovery codes. */
    codeConfirmedUntil: number | null;
    passkeyOffered: boolean;
  };
}

export type ConfirmResult =
  | { kind: "ok"; confirmedUntil: number }
  /** The password is not right. */
  | { kind: "incorrect" }
  /** This account cannot confirm here (single sign-on). */
  | { kind: "unavailable" }
  | Exclude<CodeProblem, { kind: "wrongStep" }>;

/** Where to sign in again, to confirm it is you. */
export type ConfirmAtProviderResult =
  { kind: "ok"; url: string } | { kind: "throttled"; retryAfterSeconds: number };

/**
 * An action that needs "Confirm It Is You" (`403 confirm_required`). `code`: only a typed
 * code or recovery code will do (`403 confirm_code_required`).
 */
export type ProofResult<T> = ({ kind: "ok" } & T) | { kind: "confirmRequired"; code?: boolean };

export type AccountSetupConfirmResult =
  /** `recoveryCodes` is null when the app was replaced (the codes did not change). */
  { kind: "ok"; recoveryCodes: string[] | null } | CodeProblem;

/**
 * The signed-in person's own security settings (`/account/*`). Other failures throw an
 * `ApiError` whose message can be shown.
 */
export interface AccountClient {
  security(): Promise<AccountSecurity>;
  confirm(proof: { password: string } | { code: string }): Promise<ConfirmResult>;
  /** Starts confirming at the provider (kind `provider`): open the address in a new window. */
  confirmAtProvider(): Promise<ConfirmAtProviderResult>;
  /** Turning on, or replacing the authenticator app. */
  startSetup(): Promise<ProofResult<{ setup: TwoStepSetup }>>;
  confirmSetup(code: string): Promise<AccountSetupConfirmResult>;
  newRecoveryCodes(): Promise<ProofResult<{ codes: string[] }>>;
  /**
   * `required`: the policy requires two-step verification for this person. Second-step-only
   * keys go with it; passkeys that sign in stay unless `alsoRemovePasskeys` (D32).
   */
  disable(alsoRemovePasskeys?: boolean): Promise<ProofResult<object> | { kind: "required" }>;
  forgetTrustedBrowser(id: string): Promise<void>;
  /** How many were forgotten. */
  forgetTrustedBrowsers(): Promise<number>;
  signOutSession(id: string): Promise<void>;
  /** Every session but this one: how many. */
  signOutOtherSessions(): Promise<number>;
}

// ---------------------------------------------------------------- administrator

export type SignsInWith = "local_accounts" | "mailbox_login" | "single_sign_on";

export interface TwoStepPerson {
  id: string;
  name: string;
  email: string;
  role: "administrator" | "user";
  signsInWith: SignsInWith;
  enabled: boolean;
  enabledAt: number | null;
  required: boolean;
  resetAt: number | null;
  resetBy: string | null;
  /** Passkeys and security keys (not removed); a reset removes them all (D20). */
  passkeys: number;
  you: boolean;
}

/** Wire: the settings part of `TwoStepAdminResponse` (also the body of `PUT /admin/two-step`). */
export interface TwoStepSettings {
  policy: TwoStepPolicy;
  askAfterMailboxLogin: boolean;
  allowTrustedBrowsers: boolean;
}

export interface TwoStepAdmin extends TwoStepSettings {
  /** The update made it optional, and nobody has saved the rule since. */
  madeOptionalByUpdate: boolean;
  people: TwoStepPerson[];
}

export type ResetTwoStepResult =
  | { kind: "ok" }
  | { kind: "confirmRequired" }
  /** Your own: use Account Security. */
  | { kind: "self" }
  | { kind: "notFound" };

/** Wire: `SsoLinkStatus`. */
export type SsoLinkStatus = "linked" | "not_linked" | "relink_allowed";

/** Wire: `RelinkBlock`: why Allow Re-Link is not offered. */
export type RelinkBlock = "administrator" | "password";

/** Wire: `SsoPerson`. Times are Unix seconds. */
export interface SsoPerson {
  id: string;
  name: string;
  email: string;
  role: "administrator" | "user";
  status: SsoLinkStatus;
  linkedAt: number | null;
  relinked: boolean;
  /** The link was made by a re-link in the last 7 days: the page shows "Re-Linked". */
  relinkedRecently: boolean;
  unlinkedAt: number | null;
  relinkCancelledAt: number | null;
  relinkCancelledBy: string | null;
  relinkAllowedAt: number | null;
  relinkAllowedBy: string | null;
  relinkExpiresAt: number | null;
  lastSignInAt: number | null;
  relinkBlocked: RelinkBlock | null;
  /** Their mailbox; null: not linked, or they linked it with its password. */
  mail: SsoPersonMail | null;
}

/** Wire: `MailAccess`: how people of a provider get their mailbox. */
export type MailAccess = "ask" | "automatic" | "off";

/** Wire: `SsoMailState` (design/mockups/single-sign-on-mail.html). */
export type SsoMailState =
  | "none"
  | "not_checked"
  | "sign_in_again"
  | "connecting"
  | "connected"
  | "stopped"
  | "waiting"
  | "off"
  | "no_mailbox"
  | "not_connected"
  | "blocked"
  | "unavailable"
  | "disconnected";

/** Wire: `SsoPersonMail`: the Mail column of the Single Sign-On page. */
export interface SsoPersonMail {
  state: SsoMailState;
  /** Why it is not connected, as a reason class. */
  reason: string | null;
  mailbox: string;
  /** When it was connected or disconnected. */
  at: number | null;
  /** `automatic`, `administrator`, `person` or `ended`. */
  by: string | null;
  byName: string | null;
  /** The person whose mailbox it is instead. */
  other: { id: string; name: string } | null;
  addressVerified: boolean;
  canConnect: boolean;
}

/** Wire: `SsoMailcow`: whether WeMailIt can connect mailboxes in Mailcow now. */
export type SsoMailcow = "ready" | "not_mailcow" | "read_only_key" | "changes_off";

/** Wire: `SsoProviderPeople`: one provider (never its client secret) and its people. */
export interface SsoProviderPeople {
  id: string;
  slug: string;
  type: SsoProviderType;
  buttonName: string;
  issuer: string;
  clientId: string;
  clientSecretSet: boolean;
  redirectUri: string | null;
  redirectPath: string;
  scopes: string[];
  emailClaim: string;
  /** The group at the provider whose members are administrators. */
  adminGroup: string | null;
  /** The group whose members can sign in when `newPeople` is `group_members`. */
  usersGroup: string | null;
  /** The last sign-in had no list of groups and was refused (Unix seconds). */
  groupsMissingAt: number | null;
  newPeople: NewPeoplePolicy;
  requireVerifiedEmail: boolean;
  privateNetwork: boolean;
  mailAccess: MailAccess;
  issuerChangedAt: number | null;
  clientIdChangedAt: number | null;
  people: SsoPerson[];
  /** People an administrator added who have not signed in yet. */
  invitations: SsoInvitation[];
  /** The settings as they are now, opaque; Change Provider sends it back as `version`. */
  version: string;
  /** The administrator viewing the page signed in with this provider. */
  yourSession: boolean;
}

/** Wire: `SsoInvitationView`: a person added who has not signed in yet. */
export interface SsoInvitation {
  id: string;
  name: string;
  email: string;
  createdAt: number;
  /** Email address of the administrator who added them. */
  createdBy: string;
  expiresAt: number;
}

/** Wire: `SingleSignOnAdminResponse`. */
export interface SingleSignOnAdmin {
  enabled: boolean;
  allowAdministrators: boolean;
  relinkDays: number;
  mailcow: SsoMailcow;
  providers: SsoProviderPeople[];
}

/** Wire: `ProviderChangeInput`: the Change Provider form. */
export interface ProviderChange {
  type: SsoProviderType;
  buttonName: string;
  /** Null for Google (fixed issuer). */
  issuer: string | null;
  clientId: string;
  /** Only when replacing the stored secret; never read back. */
  clientSecret?: string;
  scopes: string[];
  emailClaim: string;
  /** Empty: no group. Left out: the stored one stays. */
  adminGroup?: string;
  /** Needed with `group_members`. Left out: the stored one stays. */
  usersGroup?: string;
  newPeople: NewPeoplePolicy;
  requireVerifiedEmail: boolean;
  privateNetwork: boolean;
  /** Left out: the stored one stays. */
  mailAccess?: MailAccess;
  /** People cannot choose their own address there: needed when it becomes `automatic`. */
  mailAddressesTrusted?: boolean;
  allowAdministrators: boolean;
  removeIdentityLinks?: boolean;
  /** The provider's `version` when the form was opened: a change saved meanwhile is refused. */
  version?: string;
}

/** Wire: `ProviderChangeEffects`: what saving would do, from the server. */
export interface ProviderChangeEffects {
  issuerChanged: boolean;
  issuerSpellingOnly: boolean;
  clientIdChanged: boolean;
  emailClaimChanged: boolean;
  linksRemoved: number;
  people: { name: string; email: string }[];
  relinksCancelled: string[];
  invitationsCancelled: string[];
  clientSecretNeeded: boolean;
  confirmRequired: boolean;
}

export type ChangeProviderResult =
  | { kind: "ok"; page: SingleSignOnAdmin }
  | { kind: "confirmRequired" }
  /** The change removes links and was not acknowledged. */
  | { kind: "linksAtRisk" }
  /** Someone else changed the provider after the form was opened; nothing was saved. */
  | { kind: "stale"; message: string }
  | { kind: "invalid"; fields: FieldProblem[] }
  | { kind: "notFound" };

export type CheckProviderResult =
  | { kind: "ok"; effects: ProviderChangeEffects }
  | { kind: "invalid"; fields: FieldProblem[] }
  | { kind: "notFound" };

export type AddPersonResult =
  | { kind: "ok"; page: SingleSignOnAdmin }
  | { kind: "confirmRequired" }
  | { kind: "invalid"; fields: FieldProblem[] }
  /** `message` says why (for example the provider creates accounts automatically). */
  | { kind: "refused"; message: string }
  | { kind: "notFound" };

export type RelinkResult =
  | { kind: "ok"; page: SingleSignOnAdmin }
  | { kind: "confirmRequired" }
  /** The person cannot be (or is no longer) allowed or cancelled; `message` says why. */
  | { kind: "refused"; message: string }
  | { kind: "notFound" };

export type RemoveProviderResult = RelinkResult | { kind: "linksAtRisk" };

export type RelinkAllResult =
  | { kind: "ok"; allowed: number; leftOut: number; page: SingleSignOnAdmin }
  | { kind: "confirmRequired" }
  | { kind: "notFound" };

/** Wire: `GeneralSettings` (`/admin/settings/general`). */
export interface GeneralSettingsWire {
  language: string;
  theme: string;
  /** Send And Wake Mail While People Are Signed Out (send-later-snooze.html D31). */
  sendWhileAway: boolean;
}

export interface AdminClient {
  /** Administration · General. */
  general(): Promise<GeneralSettingsWire>;
  /** Saves them; answers what is now in force. */
  saveGeneral(settings: GeneralSettingsWire): Promise<GeneralSettingsWire>;
  twoStep(): Promise<TwoStepAdmin>;
  saveTwoStep(settings: TwoStepSettings): Promise<ProofResult<{ admin: TwoStepAdmin }>>;
  resetTwoStep(userId: string, reason: string | null): Promise<ResetTwoStepResult>;
  /** The Single Sign-On page: providers (read-only) and their people. */
  singleSignOn(): Promise<SingleSignOnAdmin>;
  /** Needs a fresh proof. */
  allowRelink(providerId: string, userId: string): Promise<RelinkResult>;
  /** Needs no proof: it only takes access away. */
  cancelRelink(providerId: string, userId: string): Promise<RelinkResult>;
  /** Everyone not linked who can be; needs a fresh proof. */
  allowRelinkAll(providerId: string): Promise<RelinkAllResult>;
  /** Change one provider; the secret only when `clientSecret` is given. */
  changeProvider(providerId: string, change: ProviderChange): Promise<ChangeProviderResult>;
  /** What saving `change` would do (nothing is saved, no secret is sent). */
  checkProvider(providerId: string, change: ProviderChange): Promise<CheckProviderResult>;
  /** Test Connection for the saved provider; never sends the client secret. */
  testProvider(providerId: string): Promise<TestProviderResult>;
  /**
   * Needs a fresh proof; `refused`: it is the only way left to sign in; `linksAtRisk`:
   * it has links and `removeIdentityLinks` was false (send true once the person agreed), or
   * the people linked now are not exactly `expectedLinkedPeople` (the ids the person agreed
   * would lose their link).
   */
  removeProvider(
    providerId: string,
    removeIdentityLinks: boolean,
    expectedLinkedPeople?: string[],
  ): Promise<RemoveProviderResult>;
  /** One person's link to one provider; needs a fresh proof. */
  removeLink(providerId: string, userId: string): Promise<RelinkResult>;
  /** Connects the mailbox with the person's address to them; needs a fresh proof. */
  connectMailbox(providerId: string, userId: string): Promise<RelinkResult>;
  /** The person keeps their sign-in, but has no mail; needs a fresh proof. */
  disconnectMailbox(providerId: string, userId: string): Promise<RelinkResult>;
  /** Only for providers set to "Only People An Administrator Has Added"; needs a fresh proof. */
  addPerson(providerId: string, name: string, email: string): Promise<AddPersonResult>;
  /** Needs no proof: it only takes access away. */
  cancelPerson(providerId: string, invitationId: string): Promise<RelinkResult>;
}

// ---------------------------------------------------------------- mail

/**
 * Wire: the mail routes under `/mail` (access class "mail": the signed-in person's own
 * mail only). Ids are opaque strings; dates are Unix seconds.
 */
export interface MailAccountWire {
  id: string;
  email: string;
  displayName: string;
}

/** Wire: `MailFolderRole`. */
export type MailFolderRoleWire =
  "inbox" | "sent" | "drafts" | "trash" | "junk" | "archive" | "all" | "flagged";

/** Wire: `MailFolderView`. */
export interface MailFolderWire {
  id: string;
  accountId: string;
  name: string;
  delimiter?: string | null;
  role?: MailFolderRoleWire | null;
  selectable: boolean;
  totalCount: number;
  unreadCount: number;
  lastSyncedAt?: number | null;
}

/** Wire: `MailAddressView`. */
export interface MailAddressWire {
  name?: string | null;
  address: string;
}

/** Wire: `ConversationSummaryView`. */
export interface ConversationSummaryWire {
  id: string;
  subject?: string | null;
  participants: MailAddressWire[];
  messageCount: number;
  unreadCount: number;
  flagged: boolean;
  /** Any message replied to (`\Answered`: by WeMailIt after a reply, or another program). */
  answered: boolean;
  /** Any message forwarded (the `$Forwarded` keyword). */
  forwarded: boolean;
  hasAttachments: boolean;
  latestDate?: number | null;
  snippet?: string | null;
  /**
   * Tags: the IMAP keywords of its messages in this folder (tags, and other programs'
   * marks), without system flags. The app shows those that are keywords of the person's
   * tags (compared without case). Absent from older servers.
   */
  keywords?: string[];
  /** In a Drafts folder: the conversation's newest draft. Left out elsewhere. */
  draft?: DraftEntryWire | null;
}

/** Wire: `ConversationPageView`. */
export interface ConversationPageWire {
  items: ConversationSummaryWire[];
  total: number;
  offset: number;
  limit: number;
}

/** Wire: `SearchResultView`: a conversation a search found. */
export interface SearchResultWire extends ConversationSummaryWire {
  accountId: string;
  /** Folder of the newest matching message. */
  folderId: string;
  /** How many of its messages match (absent from older servers). */
  matchedMessages?: number;
  /** How many folders it is in (absent from older servers). */
  folderCount?: number;
}

/** Wire: `SearchedAccountView`: how fresh one searched account's copy is. */
export interface SearchedAccountWire {
  accountId: string;
  /** Folders searched. */
  folders: number;
  /** Of those, never synced (a first sync still running). */
  unsyncedFolders: number;
  /** The oldest last sync of the searched folders (Unix seconds). */
  syncedUpTo?: number | null;
  /** The newest last sync. */
  lastSynced?: number | null;
  /** The account's last sync outcome: `connected`, `password_needed`, `cannot_connect`. */
  syncState?: string | null;
  syncStateAt?: number | null;
  /** Messages stored in the searched folders (absent from older servers). */
  storedMessages?: number;
  /** About how many the mail server holds in them; null while unknown (D20). */
  serverMessages?: number | null;
}

/** Wire: `SearchPageView`, the newest matching conversation first. */
export interface SearchPageWire {
  items: SearchResultWire[];
  /** Every conversation that matches. */
  total: number;
  offset: number;
  limit: number;
  /** Each searched account's copy (absent from older servers; empty for a tag). */
  accounts?: SearchedAccountWire[];
}

/** Wire: `SearchSortView`. */
export type SearchSortWire = "newest" | "oldest";

/**
 * Wire: `SearchRequest`, the JSON body of `POST /mail/search`. Words, or at least one
 * filter (design/mockups/search.html D7): filters run in the index over every match.
 */
export interface SearchParamsWire {
  /** Plain words, at most 200 characters and 10 words. */
  q?: string;
  accountId?: string;
  /** Only this folder; without one, every folder except Junk and Trash. */
  folderId?: string;
  /** Junk and Trash too (D2). */
  includeJunkAndTrash?: boolean;
  /** A sender's name or address holds this text. */
  from?: string;
  /** A `To` or `Cc` recipient's name or address holds this text (D11). */
  sentTo?: string;
  /** The subject holds each of these words. */
  subject?: string;
  /** The message's date is at or after this time (Unix seconds). */
  after?: number;
  /** The message's date is before this time. */
  before?: number;
  hasAttachment?: boolean;
  unread?: boolean;
  flagged?: boolean;
  /** Carries one of these keywords (tags), at most 100. */
  keywords?: string[];
  /** In one of these folders, at most 50. */
  folderIds?: string[];
  sort?: SearchSortWire;
  /** Conversations to skip, below 1,000 (D17). */
  offset: number;
  limit: number;
}

/** Wire: `ServerSearchRequest`, the JSON body of `POST /mail/search/server` (D22). */
export interface ServerSearchParamsWire {
  accountId: string;
  folderId?: string;
  includeJunkAndTrash?: boolean;
  q?: string;
  from?: string;
  sentTo?: string;
  subject?: string;
  /** Received on or after this day (`YYYY-MM-DD`). */
  since?: string;
  /** Received before this day. */
  before?: string;
  unread?: boolean;
  flagged?: boolean;
  /** 1 to 100. */
  limit?: number;
}

/** Wire: `ServerSearchHitView`: one message the mail server found. */
export interface ServerSearchHitWire {
  accountId: string;
  folderId: string;
  /** The folder's UIDVALIDITY when searched (with `uid`, what Open fetches). */
  uidvalidity: number;
  uid: number;
  /** The stored message, when it is downloaded already. */
  messageId?: string | null;
  conversationId?: string | null;
  received?: number | null;
  date?: number | null;
  subject?: string | null;
  from: MailAddressWire[];
  to: MailAddressWire[];
  unread: boolean;
  flagged: boolean;
  hasAttachments: boolean;
  snippet?: string | null;
}

/** Wire: `OpenServerHitRequest`, the body of `POST /mail/search/server/open` (D22). */
export interface OpenServerHitParamsWire {
  folderId: string;
  uidvalidity: number;
  uid: number;
}

/** Wire: `OpenedServerHitView`: the stored message and its conversation. */
export interface OpenedServerHitWire {
  messageId: string;
  conversationId: string;
}

/** Wire: `ServerSearchFolderView`. */
export interface ServerSearchFolderWire {
  folderId: string;
  /** `searched`, `timed_out`, `refused`, `not_supported`, `failed`, `not_searched`. */
  outcome: string;
  matched?: number | null;
}

/** Wire: `ServerSearchView`. */
export interface ServerSearchWire {
  hits: ServerSearchHitWire[];
  matched: number;
  /** More matched than are listed. */
  more: boolean;
  /** Every folder was searched. */
  complete: boolean;
  folders: ServerSearchFolderWire[];
}

/** Wire: `SavedSearchScopeView`. */
export type SavedSearchScopeWire = "allAccounts" | "account" | "folder";

/** Wire: `SavedSearchQueryView`: words, filters and scope, never results (D24). */
export interface SavedSearchQueryWire {
  text?: string;
  scope?: SavedSearchScopeWire;
  accountId?: string | null;
  folderId?: string | null;
  includeJunkAndTrash?: boolean;
  from?: string | null;
  sentTo?: string | null;
  subject?: string | null;
  /** `last7Days`, `last30Days`, `last12Months`. */
  datePreset?: string | null;
  /** Between: first day (`YYYY-MM-DD`). */
  after?: string | null;
  /** Between: last day. */
  before?: string | null;
  hasAttachment?: boolean;
  unread?: boolean;
  flagged?: boolean;
  /** Tag keywords. */
  tags?: string[];
  folders?: string[];
}

/** Wire: `SavedSearchView`. */
export interface SavedSearchWire {
  id: string;
  name: string;
  query: SavedSearchQueryWire;
  createdAt: number;
  updatedAt: number;
  /** When it was removed (kept for Undo); null while listed. */
  removedAt?: number | null;
}

/** Wire: `SavedSearchListView`. */
export interface SavedSearchListWire {
  items: SavedSearchWire[];
  removed: SavedSearchWire[];
  max: number;
}

/** Wire: `MailMessageView` (metadata only). */
export interface MailMessageWire {
  id: string;
  folderId: string;
  date?: number | null;
  subject?: string | null;
  from: MailAddressWire[];
  to: MailAddressWire[];
  cc: MailAddressWire[];
  /**
   * `answered`: replied to (`\Answered`); `forwarded`: the `$Forwarded` keyword; `keywords`:
   * its IMAP keywords (tags), absent from older servers.
   */
  flags: {
    seen: boolean;
    answered: boolean;
    flagged: boolean;
    draft: boolean;
    forwarded: boolean;
    keywords?: string[];
  };
  hasAttachments: boolean;
  /**
   * Round three: the message holds a calendar invitation (a `text/calendar` part, from the
   * mail server's structure of it). Missing: not known yet (a message stored before this was
   * read); ask `messageInvitation`.
   */
  hasInvitation?: boolean;
  snippet?: string | null;
  size: number;
}

/** Wire: `ConversationView`. */
export interface ConversationWire {
  id: string;
  accountId: string;
  messages: MailMessageWire[];
}

/** Wire: `MailAttachmentView`. */
export interface MailAttachmentWire {
  /** Position among the message's attachments (0-based): the download route's `index`. */
  index: number;
  /** The sender's: show as text only. */
  filename?: string | null;
  contentType: string;
  size: number;
  inline: boolean;
  /**
   * Can be sent along with a forward (`forwardAttachments`). Every part is now, pictures
   * in the text included (they go along as files, decision 17).
   */
  forwardable: boolean;
  /** An inline part's Content-ID, without `<>` (a picture the HTML shows by `cid:`). */
  contentId?: string | null;
}

/** Wire: `MessageHtmlView`: whether the HTML part can be shown, and what was left out. */
export interface MessageHtmlWire {
  /**
   * `ready`: the frame document shows the sanitised HTML. Otherwise it shows the text
   * with a notice (too large, too complex, took too long, could not be made safe, or the
   * server was busy).
   */
  status: "ready" | "too_large" | "too_complex" | "timed_out" | "unsafe" | "busy";
  /** Remote images not loaded (blocked until Load Images). */
  remoteImagesBlocked: number;
  /** Other images left out (missing, unsupported or too large). */
  imagesRemoved: number;
}

/** Wire: `PictureFailureView`: why remote images could not be loaded. */
export type PictureFailureWire =
  "not_found" | "not_picture" | "too_large" | "timed_out" | "unreachable" | "limited";

/**
 * Wire: `RemoteImagesView`: what Load Images did for one message (counts of images, one
 * address used twice counts twice). The client named the message only; the server (or
 * the desktop engine) fetched its pictures itself.
 */
export interface RemoteImagesWire {
  total: number;
  /** Shown now, in the frame document from `htmlUrl(messageId, true)`. */
  loaded: number;
  failed: number;
  /** Past the first 50 picture addresses: never fetched, still blocked. */
  leftOut: number;
  /** Why images failed, each reason once. */
  reasons: PictureFailureWire[];
  /** Whether any remote site was asked (the sender may know the message was opened). */
  asked: boolean;
}

/** Wire: `PictureKindView`: what a picture sent inside a message is, by its own bytes. */
export type PictureKindWire = "png" | "jpeg" | "gif" | "webp" | "svg" | "other";

/** Wire: `PictureStateView`: whether a picture is shown in the message, and if not why. */
export type PictureStateWire =
  "shown" | "large" | "too_large" | "too_big" | "not_picture" | "unreadable";

/** Wire: `PictureView`: one picture sent inside a message. The name is already safe. */
export interface PictureWire {
  index: number;
  filename: string;
  kind: PictureKindWire;
  /** The type's short name, e.g. `PNG`. */
  label: string;
  size: number;
  width: number | null;
  height: number | null;
  /** The sender's description (`alt` text), cleaned: text, never markup. */
  description: string | null;
  state: PictureStateWire;
}

/** Wire: `SenderTrustView`: what Always Load From This Sender can do for a message. */
export interface SenderTrustWire {
  /** The exact address that would be trusted; only for a verified sender. */
  address: string | null;
  verified: boolean;
  canAlwaysLoad: boolean;
  alwaysLoad: boolean;
  trustedId: string | null;
}

/** Wire: `PictureListView`: the pictures sent inside one message. */
export interface PictureListWire {
  messageId: string;
  pictures: PictureWire[];
  inJunk: boolean;
  sender: SenderTrustWire;
}

/** Wire: `TrustedSenderView`: a sender whose remote images are always loaded. */
export interface TrustedSenderWire {
  id: string;
  accountId: string;
  address: string;
  /** Unix seconds. */
  addedAt: number;
}

/** How the frame document is asked for (pictures in mail). */
export interface FrameOptions {
  /** With the pictures Load Images fetched. */
  withImages?: boolean;
  /** Show Large Pictures. */
  large?: boolean;
  /** Show Pictures Sent Inside (Junk). */
  inside?: boolean;
  /** For the dark theme: a dark page, the message's own colours made readable on it. */
  dark?: boolean;
}

/** What Save All did on the desktop: the folder chosen, or nothing when cancelled. */
export type SaveAllOutcome =
  { outcome: "saved"; folder: string; saved: number } | { outcome: "cancelled" };

/**
 * Save All for attachments on the web: one `attachments.zip` from the server. `leftOut`:
 * the attachments (by index, as `MailAttachmentWire.index`) that could not be read and are
 * not in it.
 */
export interface AttachmentArchive {
  file: Blob;
  leftOut: number[];
}

/** One file of the desktop app's Save All for attachments (wire: `FileView`). */
export interface SavedAttachmentWire {
  index: number;
  /** The name it is saved under in the folder when nothing is there already. */
  name: string;
  /** The name it was saved as: a ` (2)` name when the folder had one already. */
  savedAs?: string;
  /** Another attachment's name this one shares (it got a ` (2)` name). */
  sameNameAs?: string;
  size: number;
  state: "waiting" | "saving" | "saved" | "failed";
  /** `name`: written, but its name (and every numbered name) could not be used there. */
  note?:
    "already_there" | "same_name" | "too_large" | "unreadable" | "timed_out" | "name" | "folder";
}

/** Wire: the desktop app's `mail_save_attachments` answer. */
export interface SaveAttachmentsWire {
  status: "done" | "cancelled" | "stopped" | "folder_failed";
  /** The folder's own name (never its full path). */
  folder?: string;
  files: SavedAttachmentWire[];
  /** On Try Again: how many were tried this time. */
  retried: number;
  /**
   * Every saved file is in `folder`; false once Choose Another Folder… was used while some
   * files were already saved in the earlier folder.
   */
  allInFolder: boolean;
}

/** Wire: `mail_save_attachments_progress`. */
export interface SaveAttachmentsProgressWire {
  /** A Save All of the message runs (or its folder dialog is open: no `folder` yet). */
  running: boolean;
  folder?: string;
  files: SavedAttachmentWire[];
  /** When none runs: how the last Save All of the message ended, if the app remembers it. */
  result?: SaveAttachmentsWire;
}

/** Try Again in the desktop app's Save All: into the same folder, or another one. */
export type SaveAgain = "same_folder" | "other_folder";

/**
 * Wire: `MessageBodyView`. The server never sends HTML here; `hasHtml` says there is
 * some, and `html` how it can be shown (in the sandboxed frame, from `htmlUrl`).
 */
export interface MessageBodyWire {
  messageId: string;
  text?: string | null;
  hasHtml: boolean;
  html?: MessageHtmlWire | null;
  attachments: MailAttachmentWire[];
}

export type SyncResult =
  /** Finished within the request. */
  | { kind: "completed"; newMessages: number; failedFolders: number; partial: boolean }
  /** Still running on the server; load the lists again later. */
  | { kind: "running" }
  /** A sync of this person is already running. */
  | { kind: "busy" }
  /** Too many syncs; wait. */
  | { kind: "throttled"; retryAfterSeconds: number }
  /**
   * The mail server refused or could not be reached; `message` says which, in plain words.
   * `passwordRefused`: the mail server refused the saved password (or none is saved).
   */
  | { kind: "failed"; message: string; passwordRefused?: boolean };

/** Wire: `MailLimitsView`. All sizes are bytes. */
export interface MailLimits {
  /** Subject, text and HTML (UTF-8) plus every attachment (decoded) together. */
  maxMessageBytes: number;
  maxAttachmentBytes: number;
  maxAttachments: number;
  /** To, Cc and Bcc together. */
  maxRecipients: number;
  /** The whole send request body (JSON, attachments as base64). */
  maxRequestBytes: number;
  /** Most messages one flag change or move may name (conversations counted as their messages). */
  maxActionMessages: number;
  /** One picture in the text (decoded); counted in `maxMessageBytes` too. Older servers leave it out. */
  maxPictureBytes?: number;
  /** Pictures in the text of one message (not counted as attachments). */
  maxPictures?: number;
}

/** Wire: `PictureInput`, a picture put in the text since the last save. */
export interface PictureInputWire {
  /** 32 random lowercase hex characters, then `@wemailit`; the HTML names it `cid:`. */
  contentId: string;
  filename: string;
  contentBase64: string;
  /** Keep its location and camera details (left out: they are removed). */
  keepDetails?: boolean;
}

/** Wire: `KeptPictureInput`, a picture in the saved copy's text, by its `index` there. */
export interface KeptPictureWire {
  index: number;
  keepDetails?: boolean;
}

/** Wire: `FlagsRequest`, the body of `POST /mail/folders/{folderId}/flags`. */
export interface FlagsRequestWire {
  /** Messages in the folder. */
  messageIds?: string[];
  /** Conversations with messages in the folder (only those messages change). */
  conversationIds?: string[];
  /** true marks read, false unread; absent leaves it. */
  seen?: boolean;
  /** true flags, false unflags; absent leaves it. */
  flagged?: boolean;
}

/** Wire: `MoveRole`: a folder by its purpose. */
export type MoveRoleWire = "inbox" | "archive" | "trash" | "junk";

/**
 * Wire: `MoveRequest`, the body of `POST /mail/folders/{folderId}/move`. Exactly one of
 * `target` and `targetFolderId`. "Delete" is a move to Trash: nothing is ever deleted
 * permanently.
 */
export interface MoveRequestWire {
  messageIds?: string[];
  conversationIds?: string[];
  target?: MoveRoleWire;
  targetFolderId?: string;
}

/** Wire: `ActionOutcomeView`. */
export type ActionOutcomeWire =
  "done" | "gone" | "failed" | "copied_not_removed" | "copied_marked_deleted" | "unknown";

/** Wire: `ActionResultView`. */
export interface ActionResultWire {
  messageId: string;
  outcome: ActionOutcomeWire;
  /** After a move: the message's id in the target folder, when the server said it. */
  movedToMessageId?: string | null;
  /** After a flag change: read before it (for Undo). Absent from older servers and moves. */
  wasSeen?: boolean | null;
  /** After a flag change: flagged before it (for Undo). Absent from older servers and moves. */
  wasFlagged?: boolean | null;
  /** After a tag change: whether it had the tag before it (for Undo). */
  wasTagged?: boolean | null;
}

/** Wire: `TagColorView`, one of the six tag colours (D6). */
export type TagColorWire = "cyan" | "green" | "blue" | "amber" | "pink" | "grey";

/** Wire: `TagView`, one tag on the person's list. */
export interface TagWire {
  id: string;
  name: string;
  color: TagColorWire;
  /** Its fixed IMAP keyword: messages whose `keywords` hold it (no case) carry the tag. */
  keyword: string;
  conversationCount: number;
  messageCount: number;
}

/** Wire: `RemovedTagView`, removed in the last 30 days (D16). */
export interface RemovedTagWire {
  id: string;
  name: string;
  color: TagColorWire;
  keyword: string;
  removedAt: number;
  restoreUntil: number;
}

/** Wire: `FoundKeywordView`, a keyword another program put on the mail (D4). */
export interface FoundKeywordWire {
  keyword: string;
  name: string;
  conversationCount: number;
  messageCount: number;
}

/** Wire: `TagListView`. */
export interface TagListWire {
  tags: TagWire[];
  recentlyRemoved: RemovedTagWire[];
  found: FoundKeywordWire[];
  maxTags: number;
  maxNameLength: number;
}

/** Wire: `TagListChangeView`: the tag a change was about and the list after it. */
export interface TagListChangeWire {
  tagId?: string;
  added: number;
  list: TagListWire;
}

/** Wire: `TagMailRequest`, the body of `POST /mail/folders/{folderId}/tags`. */
export interface TagMailRequestWire {
  messageIds?: string[];
  conversationIds?: string[];
  /** The tag by id, never a keyword (D22). */
  tagId: string;
  add: boolean;
}

/** Wire: `FolderTagRulesView` (D8, Read-Only Folder). */
export interface FolderTagRulesWire {
  known: boolean;
  /** The mail server opens the folder read-only: no tag can change there. */
  readOnly: boolean;
  anyNew: boolean;
  notAcceptedTagIds: string[];
}

/** Wire: `TagPlacesView`, where a tag is (every folder except Trash). */
export interface TagPlacesWire {
  folders: { folderId: string; accountId: string; messageIds: string[] }[];
  conversationCount: number;
  messageCount: number;
  more: boolean;
}

/** Wire: `ActionReportView`. */
export interface ActionReportWire {
  folderId: string;
  targetFolderId?: string | null;
  /** Messages changed. */
  done: number;
  /**
   * Messages not changed (`failed`, `copied_not_removed`, `copied_marked_deleted`); `gone`
   * ones count in none of these.
   */
  failed: number;
  /** Messages that may or may not have changed (`unknown`: a move cut off part-way). */
  unknown: number;
  results: ActionResultWire[];
}
/** Wire: `AddressInput`. */
export interface AddressInputWire {
  name?: string | null;
  address: string;
}

/** Wire: `AttachmentInput`. */
export interface AttachmentInputWire {
  filename: string;
  contentType: string;
  contentBase64: string;
}

/** Wire: `SendMessageRequest`, the body of `POST /mail/accounts/{accountId}/send`. */
export interface SendRequestWire {
  /** Made once per press of Send; reused only for automatic retries of that press. */
  idempotencyKey: string;
  from?: AddressInputWire | null;
  to: AddressInputWire[];
  cc: AddressInputWire[];
  bcc: AddressInputWire[];
  subject: string;
  /** Always sent, also with `html`. */
  text: string;
  html?: string | null;
  attachments: AttachmentInputWire[];
  /**
   * The message replied to or forwarded. Once the message went out, the server marks it
   * answered or forwarded on the mail server (when the folder allows it).
   */
  link?: { kind: "reply" | "forward"; messageId: string } | null;
  /**
   * With a `forward` link: the original's attachments to send along, by their `index`.
   * The server takes them from the original itself (never uploaded again); they count
   * towards the attachment limits.
   */
  forwardAttachments?: number[];
  /** Pictures in the text, with their bytes (the HTML names each by `cid:`). */
  pictures?: PictureInputWire[];
  /**
   * The saved draft this message is sent from. Once the copy in Sent is saved, the server
   * removes the draft from Drafts; without a Sent copy the draft stays.
   */
  draft?: SentDraftWire | null;
}

/** Wire: `SentDraftInput`: the saved draft a message is sent from. */
export interface SentDraftWire {
  /** The saved copy (`messageId` of the last save, or of the draft opened). */
  messageId: string;
  /**
   * Required: the draft's WeMailIt id (`draftId` of the same save, or of the draft opened);
   * `null` only for a draft of another program WeMailIt never saved. A copy WeMailIt wrote
   * is used only when its draft id is this one: any other answers `draft.messageId`
   * `not_found`, and nothing is sent.
   */
  draftId: string | null;
  /** Files of the saved copy to send along, by their `index` in it. */
  keptAttachments: number[];
  /** Pictures in the saved copy's text to send, by their `index` in it. */
  keptPictures?: KeptPictureWire[];
}

// ------------------------------------------------- drafts saved on the server (round one)

/** Wire: `DraftEntryView`: a draft row of the Drafts folder. */
export interface DraftEntryWire {
  /** The draft message, to open with `GET /mail/messages/{messageId}/draft`. */
  messageId: string;
  subject?: string | null;
  /** Its first recipients (at most 5). */
  to: MailAddressWire[];
  /**
   * Its message was sent: `kept_here` (the copy in Sent was not saved, so the draft stays
   * as the copy: "Sent · Kept Here"), `removing` (not removed yet; the next sync tries
   * again: "Sent · Removing") or `in_sent` (Save To Sent put the message in Sent, but the
   * draft stays because it changed elsewhere; never retried, no Save To Sent: "Sent · Now
   * In Sent"). null for a draft not sent.
   */
  sent?: DraftSentWire | null;
  /**
   * With `kept_here`: the message as it was sent is kept, so Save To Sent can still put it
   * in Sent (`POST /mail/messages/{messageId}/draft/save-to-sent`). false otherwise.
   */
  sentCopyMissing?: boolean;
}

/** Wire: `DraftSentView`. */
export type DraftSentWire = "kept_here" | "removing" | "in_sent";

/** Wire: `DraftsFolderView`. */
export interface DraftsFolderWire {
  accountId: string;
  /** null: the account has none (ask the person to create or choose one). */
  folder?: MailFolderWire | null;
  /** The person chose it (rather than WeMailIt finding it). */
  chosen: boolean;
}

/** Wire: `DraftsFolderRequest`, the body of `POST /mail/accounts/{accountId}/drafts-folder`. */
export interface DraftsFolderRequestWire {
  action: "create" | "choose";
  /** The folder, with `choose`. */
  folderId?: string;
}

/**
 * Wire: `SaveDraftRequest`, the body of `POST /mail/accounts/{accountId}/drafts`: the
 * fields of a send, with no idempotency key and no recipient required.
 */
export interface SaveDraftRequestWire {
  /** From the last save; left out for a draft not saved before. */
  draftId?: string;
  /** The saved copy this save replaces (the last save's `messageId`, or the draft opened). */
  savedCopyId?: string;
  /** Files of the saved copy to keep, by `index`. Only with `savedCopyId`. */
  keptAttachments: number[];
  /** Pictures in the saved copy's text to keep, by `index`. Only with `savedCopyId`. */
  keptPictures?: KeptPictureWire[];
  /** Pictures put in the text since the last save, with their bytes. */
  pictures?: PictureInputWire[];
  from?: AddressInputWire | null;
  to: AddressInputWire[];
  cc: AddressInputWire[];
  bcc: AddressInputWire[];
  subject: string;
  text: string;
  html?: string | null;
  /** New files only. */
  attachments: AttachmentInputWire[];
  link?: { kind: "reply" | "forward"; messageId: string } | null;
  /** A forward's first save only. */
  forwardAttachments?: number[];
  /**
   * The person asked for this save (Ctrl+S, Save Draft on close, Try Again, leaving the
   * page): a large draft is never held back by the two-minute pace then.
   */
  manual?: boolean;
}

/** Wire: `DraftNoteView`. */
export type DraftNoteWire = "newer_copy_elsewhere" | "removed_elsewhere";

/** Wire: `OldCopyView`. */
export type OldCopyWire = "none" | "replaced" | "removed" | "moved_to_trash" | "kept" | "pending";

/** Wire: `DraftSavedView`. Ids, times and file metadata only. */
export interface DraftSavedWire {
  draftId: string;
  revision: number;
  folderId: string;
  /** The saved copy: send it as `savedCopyId` next time. Never null. */
  messageId: string;
  savedAt: number;
  note?: DraftNoteWire | null;
  /** With `newer_copy_elsewhere`: the other copy, kept (to open it), when known. */
  otherCopyId?: string | null;
  oldCopy: OldCopyWire;
  /** The saved copy's files, by index: keep them next time with `keptAttachments`. */
  attachments: MailAttachmentWire[];
}

/** Wire: `OpenedDraftView`: a saved draft read back for the composer. */
export interface OpenedDraftWire {
  messageId: string;
  accountId: string;
  /** null for a draft of another program. */
  draftId?: string | null;
  revision?: number | null;
  to: MailAddressWire[];
  cc: MailAddressWire[];
  bcc: MailAddressWire[];
  subject: string;
  text: string;
  /**
   * The HTML as stored, NOT sanitised: load it only through `blocksFromHtml` (the
   * composer's own allow-list), never as a page.
   */
  html?: string | null;
  attachments: MailAttachmentWire[];
  link?: { kind: "reply" | "forward"; messageId?: string | null } | null;
  /** false: an encrypted or signed draft WeMailIt cannot rebuild; it opens to read only. */
  editable: boolean;
  /** When it was saved, as its date says (Unix seconds); null when it has none. */
  savedAt?: number | null;
}

// ------------------------------------------------- drafts saved on the server (round two)

/** Wire: `DraftKeepView`: Keep My Copy (`mine`) or Use The Other Copy (`other`). */
export type DraftKeepWire = "mine" | "other";

/** Wire: `ChooseDraftCopyRequest`, the body of `POST /mail/messages/{messageId}/draft/choose`. */
export interface ChooseDraftCopyRequestWire {
  /** This copy's draft id (the save that answered `newer_copy_elsewhere`). */
  draftId: string;
  /** The other copy, as compared (`otherCopyId` of that save). */
  otherCopyId: string;
  keep: DraftKeepWire;
}

/** Wire: `TrashedCopyView`. */
export interface TrashedCopyWire {
  /** The copy, as it was in Drafts. */
  messageId: string;
  /** The copy in Trash, when the server named it: move it back to Drafts for Undo. */
  trashMessageId?: string | null;
}

/** Wire: `DraftChosenView`. */
export interface DraftChosenWire {
  /** `changed_again`: a copy changed (or is gone) while choosing; nothing was moved. */
  outcome: "done" | "changed_again";
  keptId?: string | null;
  draftsFolderId: string;
  trashFolderId?: string | null;
  /** What went to Trash, the copy not kept first. */
  trashed: TrashedCopyWire[];
  /** With `changed_again`: the other draft's newest copy now; null: none is left. */
  otherCopyId?: string | null;
}

/** Wire: `SavedToSentView`. */
export interface SavedToSentWire {
  sentFolderId: string;
  sentMessageId?: string | null;
  /** Sent held it already (an earlier try got there): nothing was added. */
  alreadySaved: boolean;
  /** What became of the draft. */
  draft: "removed" | "removing" | "not_removed";
  /** A repeat with the same key: this is the first answer. */
  replayed: boolean;
}

/** What one Save To Sent came to. Never throws. */
export type SaveToSentResult =
  | { kind: "saved"; saved: SavedToSentWire }
  /** `507 mailbox_full`: the draft stays. */
  | { kind: "mailboxFull" }
  /**
   * `429`: try again in a moment (same key). `throttled`: `rate_limited` (too many draft
   * requests of WeMailIt's own in a short time), else `mail_busy` (this draft is being saved
   * or saved to Sent, or other changes are running).
   */
  | { kind: "busy"; retryAfterSeconds: number; throttled: boolean }
  /** The server could not be reached: try again with the same key. */
  | { kind: "network" }
  /** Anything else (refused, not found…); `message` can be shown as it is. The draft stays. */
  | { kind: "failed"; message: string; status: number };

/** What one save of a draft came to. Never throws. */
export type SaveDraftResult =
  | { kind: "saved"; saved: DraftSavedWire }
  /** `409 drafts_folder_missing`: nothing saved; ask to create or choose one. */
  | { kind: "folderMissing" }
  /** `507 mailbox_full`. */
  | { kind: "mailboxFull" }
  /** `413`: larger than the server saves. */
  | { kind: "tooLarge" }
  /** `429 mail_busy` (try later, not an error) or `rate_limited`. */
  | { kind: "busy"; retryAfterSeconds: number; throttled: boolean }
  /** `422 validation_failed`. */
  | { kind: "invalid"; fields: FieldProblem[] }
  /** The server could not be reached. */
  | { kind: "network" }
  /** Anything else; `message` can be shown as it is. */
  | { kind: "failed"; message: string; status: number };

/** Drafts saved on the server; clients without them keep drafts in the tab only. */
export interface DraftMethods {
  /** The account's Drafts folder (or none). Throws an `ApiError` that can be shown. */
  draftsFolder?(accountId: string): Promise<DraftsFolderWire>;
  /**
   * Creates the Drafts folder or chooses one. Throws an `ApiError` that can be shown, a
   * `FieldsError` for `422 validation_failed` (`folderId`).
   */
  setDraftsFolder?(accountId: string, request: DraftsFolderRequestWire): Promise<DraftsFolderWire>;
  /** Saves a draft. Never throws. */
  saveDraft?(accountId: string, request: SaveDraftRequestWire): Promise<SaveDraftResult>;
  /** Opens a saved draft. Throws an `ApiError` that can be shown (404 for no such draft). */
  openDraft?(messageId: string): Promise<OpenedDraftWire>;
  /**
   * Keeps one copy of a draft changed elsewhere; the other goes to Trash. Throws an
   * `ApiError` that can be shown (nothing was moved).
   */
  chooseDraftCopy?(
    messageId: string,
    request: ChooseDraftCopyRequestWire,
  ): Promise<DraftChosenWire>;
  /** Save To Sent for a draft kept as the copy of a sent message. Never throws. */
  saveDraftToSent?(messageId: string, idempotencyKey: string): Promise<SaveToSentResult>;
}

/** Wire: `SentCopyStatus`. */
export type SentCopyStatus = "saved" | "no_sent_folder" | "failed" | "pending" | "unknown";

/** Wire: `SentCopyView`. */
export interface SentCopyWire {
  status: SentCopyStatus;
  folderId?: string | null;
  messageId?: string | null;
  /**
   * With a send from a saved draft (`draft.messageId`): what became of the draft. null
   * without one, while not known yet, and for a repeated request.
   */
  draftRemoval?: DraftRemovalWire | null;
}

/** Wire: `DraftRemovalView`. */
export type DraftRemovalWire = "removed" | "kept_here" | "removing" | "not_removed";

/** Wire: `RejectedRecipientView`. */
export interface RejectedRecipientWire {
  address: string;
  code: number;
  reason: string;
}

/** A recipient the server refused when it refused every recipient (nothing was sent). */
export interface RefusedRecipient {
  /** Where it came from in the request: `to[0]`, `cc[1]`, `bcc[2]` … */
  field: string;
  /** The SMTP reply code, e.g. "550". */
  code: string;
  reason: string;
}

/**
 * What one send attempt came to. Only `sent` and `unknown` mean something may have gone
 * out; `busy` and `ambiguous` may be retried automatically with the same key; every other
 * kind means nothing was sent.
 */
export type SendResult =
  | {
      kind: "sent";
      messageId: string;
      accepted: string[];
      rejected: RejectedRecipientWire[];
      sentCopy: SentCopyWire;
      replayed: boolean;
    }
  /** `502 send_outcome_unknown`: it may have been sent. Never resend. */
  | { kind: "unknown" }
  /** The request may or may not have reached the server (network failure, proxy error). */
  | { kind: "ambiguous" }
  /** `429 mail_busy`: nothing sent; retrying with the same key is safe. */
  | { kind: "busy"; retryAfterSeconds: number }
  /** `429 rate_limited`: too many messages or recipients in a short time. */
  | { kind: "throttled"; retryAfterSeconds: number }
  /** `422 recipients_refused`: every recipient was refused. */
  | { kind: "refused"; recipients: RefusedRecipient[] }
  /** `422 validation_failed` (or `400 invalid_body`). */
  | { kind: "invalid"; fields: FieldProblem[] }
  /** `413`: over the limits, or the mail server refused the size. */
  | { kind: "tooLarge" }
  /** `422 send_sign_in_rejected`: the outgoing server refused the sign-in. */
  | { kind: "signInRejected" }
  /** `502 mail_server_unavailable` / `504`: the mail server could not be used. */
  | { kind: "unavailable"; message: string }
  /** Anything else (session ended, account gone …); `message` can be shown as it is. */
  | { kind: "failed"; message: string };

/** How often mail syncs by itself (Settings → Mail). Wire: `SyncChoiceName`. */
export type SyncChoice = "every5" | "every15" | "every30" | "manual";

/** Wire: `SyncSettingsView`. */
export interface SyncSettingsWire {
  /** The choice in force: one of `choices`. */
  choice: SyncChoice;
  /**
   * What can be chosen, in order; `minutes` null for "Only When I Press Sync". Choices
   * more frequent than the server's own interval are left out.
   */
  choices: { choice: SyncChoice; minutes: number | null }[];
  /** The server's own interval; null when the server does not sync by itself. */
  serverMinutes: number | null;
}

/** Wire: `SyncStatusView`. Times are Unix seconds. */
export interface SyncStatusWire {
  /** A sync started by itself is running now. */
  running: boolean;
  /** When the next sync by itself is due; null when none is planned or the due time has come. */
  nextSyncAt: number | null;
  /** When a folder was last synced, by any sync; null before the first. */
  lastSyncedAt: number | null;
  /** How often mail syncs by itself now; null for "Only When I Press Sync" or off. */
  intervalMinutes: number | null;
  /**
   * Changes when a sync changed the stored mail; the lists are loaded again only when it
   * differs from the last one seen. Compared for equality only.
   */
  changeMarker: string;
  /** Accounts that cannot sync by themselves now; empty when every one syncs. */
  problems: SyncProblemWire[];
}

/** Wire: `SyncProblemCode`. Never the mail server's own text. */
export type SyncProblemCode = "not_synced" | "password_refused";

/** Wire: `SyncProblemView`. */
export interface SyncProblemWire {
  accountId: string;
  problem: SyncProblemCode;
  /** When background sync tries it again (Unix seconds); null when not by itself. */
  nextTryAt: number | null;
}

/** Wire: `FilterTextOp`. How a text condition compares (ignoring case). */
export type FilterTextOp = "contains" | "is" | "begins_with" | "ends_with" | "matches_pattern";

/** Wire: `FilterSizeOp`. */
export type FilterSizeOp = "larger_than" | "smaller_than";

/** Wire: `FilterSizeUnit`. KB (1024 bytes) or MB (1024² bytes). */
export type FilterSizeUnit = "kb" | "mb";

/** Wire: `FilterMatch`. */
export type FilterMatch = "all" | "any";

/** Wire: `FilterCondition` (tagged by `field`). */
export type FilterConditionWire =
  | { field: "from" | "to_or_cc" | "subject"; op: FilterTextOp; value: string }
  | { field: "header"; header: string; op: FilterTextOp; value: string }
  | { field: "size"; op: FilterSizeOp; amount: number; unit: FilterSizeUnit }
  | { field: "has_attachment" };

/** Wire: `FilterAction` (tagged by `action`). Folders are full names from the folder list. */
export type FilterActionWire =
  | { action: "move_to" | "copy_to" | "move_to_trash"; folder: string }
  | { action: "mark_read" | "flag" }
  | { action: "forward_to"; address: string };

/** Wire: `FilterRule`. Rules run in list order. */
export interface FilterRuleWire {
  /** 1 to 64 of `A-Z a-z 0-9 - _`, unique in the list; the client makes it. */
  id: string;
  name: string;
  enabled: boolean;
  match: FilterMatch;
  conditions: FilterConditionWire[];
  actions: FilterActionWire[];
  stop: boolean;
}

/** Wire: `FiltersStatus`. */
export type FiltersStatus = "ready" | "unavailable" | "sign_in_refused";

/** Wire: `ElsewhereReason`. Why the active script cannot be edited in WeMailIt. */
export type ElsewhereReason =
  "too_large" | "not_utf8" | "not_wemailit" | "older_format" | "newer_format" | "changed";

/** Wire: `MadeElsewhereView`. Shown read-only, never changed. */
export interface MadeElsewhereWire {
  scriptName: string;
  reason: ElsewhereReason;
  forwardsMail: boolean;
  formatVersion?: number | null;
  /** The script's text, shown as text; null when too large. */
  text?: string | null;
}

/** Wire: `ForwardLimitView`. */
export interface ForwardLimitWire {
  forwardingRules: number;
  maxRedirects: number;
}

/** Wire: `FilterLimitsView`. The limits a rule must keep (the server checks the same). */
export interface FilterLimitsWire {
  maxRules: number;
  maxNameChars: number;
  maxValueBytes: number;
  maxHeaderNameBytes: number;
  maxFolderBytes: number;
  maxAddressBytes: number;
}

/** Wire: `FilterScriptView`. */
export interface FilterScriptWire {
  name: string;
  active: boolean;
}

/** Wire: `FiltersView`. One account's filters. */
export interface FiltersWire {
  accountId: string;
  /** The mail host the filters are kept on. */
  host: string;
  /** The filter service's port (4190 unless the account names another). */
  port: number;
  /** The account names its own filter server (not the IMAP host on 4190). */
  customServer: boolean;
  status: FiltersStatus;
  /** `ready`: to send back when saving (opaque); null otherwise. */
  version?: string | null;
  /** The rules can be edited (false when the active script was made elsewhere). */
  editable: boolean;
  rules: FilterRuleWire[];
  /**
   * Show Sieve Code: each rule's part of the script stored on the mail server (same order
   * as `rules`; "" when not found). Text only: never rendered as HTML.
   */
  code: string[];
  madeElsewhere?: MadeElsewhereWire | null;
  scripts: FilterScriptWire[];
  /** The server can check Has An Attachment. */
  attachments: boolean;
  maxRedirects?: number | null;
  forwardLimit?: ForwardLimitWire | null;
  limits: FilterLimitsWire;
}

/** Wire: `FiltersSaveRequest`: the whole list, in order. */
export interface FiltersSaveRequestWire {
  version: string;
  rules: FilterRuleWire[];
}

/** Wire: `FiltersSaveOutcome`. Only `saved` changed anything on the mail server. */
export type FiltersSaveOutcome =
  | "saved"
  | "changed_elsewhere"
  | "read_only"
  | "missing_extensions"
  | "not_accepted"
  | "no_space"
  | "name_taken"
  | "unavailable"
  | "sign_in_refused";

/** Wire: `FiltersSaveResult`. */
export interface FiltersSaveResultWire {
  outcome: FiltersSaveOutcome;
  /** `saved`: the filters now. */
  filters?: FiltersWire | null;
  /** `saved`: accepted with a warning (its text is never shown). */
  warnings: boolean;
  missingExtensions: string[];
  overQuota: boolean;
  /** `name_taken`: the script in the way. */
  scriptName?: string | null;
}

/** Wire: `FilterApplyMode`. */
export type FilterApplyMode = "count" | "apply";

/** Wire: `FilterApplyRequest`. The rule need not be saved. */
export interface FilterApplyRequestWire {
  mode: FilterApplyMode;
  rule: FilterRuleWire;
}

/** Wire: `FilterApplyOutcome`. Only `applied` changed anything. */
export type FilterApplyOutcome =
  "counted" | "applied" | "cannot_check" | "nothing_to_apply" | "folder_missing";

/** Wire: `FilterNotApplied`. Actions never applied to mail already here. */
export type FilterNotApplied = "forward_to" | "copy_to";

/** Wire: `FilterApplyResult`: Apply To Mail Already Here, counted or done. */
export interface FilterApplyResultWire {
  outcome: FilterApplyOutcome;
  /** The folder looked at: the account's Inbox. */
  folderId: string;
  folderName: string;
  /** Messages WeMailIt keeps for that folder. */
  total: number;
  /** Messages looked at (the newest, at most 50 000). */
  scanned: number;
  matched: number;
  /** `applied`: messages changed. */
  changed: number;
  /** `applied`: messages the mail server did not change. */
  failed: number;
  /** `applied`: matching messages over `cap`, left as they are. */
  remaining: number;
  /**
   * `applied`: messages moved whose Mark Read or Flag could not be set (also
   * counted in `failed`). 0 when an older server leaves it out.
   */
  partlyChanged: number;
  /** The most messages changed in one go (1000). */
  cap: number;
  notApplied: FilterNotApplied[];
  /** `cannot_check`: the header the rule checks. */
  header?: string | null;
  /** `folder_missing`: the folder the rule names. */
  missingFolder?: string | null;
}

/** Wire: `VacationReplyView`. A vacation reply as WeMailIt keeps it (on or off). */
export interface VacationReplyWire {
  enabled: boolean;
  /** The first day, `YYYY-MM-DD`; null: from saving. */
  startDate?: string | null;
  /** The last day, `YYYY-MM-DD` (replies stop at its end); null: until turned off. */
  endDate?: string | null;
  /**
   * The IANA time zone of the days. It is the truth: a save with `timeZone: null` keeps it
   * (send a zone only when the person changes the days or the zone).
   */
  timeZone?: string | null;
  /**
   * Whether the server's time zone database knows `timeZone` (true without days; absent
   * from an older server: true). When not, the reply can be saved with the same days (send
   * `timeZone: null`) or switched off; other days need a zone it knows.
   */
  timeZoneKnown?: boolean;
  subject: string;
  /** Plain text, LF line breaks. */
  message: string;
  /** One reply to the same sender every this many days. */
  days: number;
  /** The addresses answered for, the main one first. */
  addresses: string[];
}

/** Wire: `ForeignVacationView`. A vacation reply in a script made elsewhere (a best guess). */
export interface ForeignVacationWire {
  /** Its arguments could be read (else only that there is one). */
  readable: boolean;
  subject?: string | null;
  days?: number | null;
  addresses: string[];
  message?: string | null;
  startDate?: string | null;
  endDate?: string | null;
}

/** Wire: `VacationLimitsView`. The limits the server checks. */
export interface VacationLimitsWire {
  maxSubjectChars: number;
  maxMessageChars: number;
  minDays: number;
  maxDays: number;
  defaultDays: number;
}

/** Wire: `VacationView`. One account's vacation reply. */
export interface VacationWire {
  accountId: string;
  host: string;
  port: number;
  customServer: boolean;
  /** As the filters' status. */
  status: FiltersStatus;
  /** `ready`: to send back when saving (the filters' version: one script). */
  version?: string | null;
  /** The mail server can send vacation replies (Sieve `vacation`). */
  supported: boolean;
  /** The mail server can check dates (Sieve `date` and `relational`). */
  dates: boolean;
  /** WeMailIt's own script (or none): it can be edited. */
  editable: boolean;
  /** The reply as saved; null when none was ever saved. */
  vacation?: VacationReplyWire | null;
  /** Show Sieve Code: the stored text, shown as text only. */
  code?: string | null;
  madeElsewhere?: MadeElsewhereWire | null;
  /** A vacation reply found in that script; null when none was found. */
  found?: ForeignVacationWire | null;
  /** Always answered for. */
  mainAddress: string;
  /** The addresses that may be ticked, the main one first. */
  addresses: string[];
  limits: VacationLimitsWire;
}

/** Wire: `VacationInputView`. */
export interface VacationInputWire {
  enabled: boolean;
  startDate: string | null;
  endDate: string | null;
  subject: string;
  message: string;
  days: number;
  /** The ticked addresses (the main one is always included). */
  addresses: string[];
}

/** Wire: `VacationSaveRequest`. */
export interface VacationSaveRequestWire {
  version: string;
  /** The person's IANA time zone; the days are whole days in it. */
  timeZone: string | null;
  vacation: VacationInputWire;
}

/** Wire: `VacationSaveOutcomeView`. Only `saved` changed anything on the mail server. */
export type VacationSaveOutcome = FiltersSaveOutcome;

/** Wire: `VacationSaveResult`. */
export interface VacationSaveResultWire {
  outcome: VacationSaveOutcome;
  /** `saved`: the reply now. */
  vacation?: VacationWire | null;
  warnings: boolean;
  missingExtensions: string[];
  overQuota: boolean;
  scriptName?: string | null;
}

/**
 * An `ApiError` with the server's field problems (`422 validation_failed`): the saving of
 * filters maps them onto the rule editor by their paths (`rules[2].conditions[0]` …).
 */
export class FieldsError extends ApiError {
  readonly fields: FieldProblem[];

  constructor(message: string, status: number, code: string | undefined, fields: FieldProblem[]) {
    super(message, status, code);
    this.name = "FieldsError";
    this.fields = fields;
  }
}

/** How saving an attachment with the desktop app's Save dialog ended. */
export type SaveOutcome = "saved" | "cancelled";

/**
 * How a mail read is made. `byItself`: the window loads it again by itself after a sync by
 * itself, not because the person did something. The server then checks the session without
 * counting the read as activity (`X-Passive-Request: 1`), so an unattended window lets the
 * session idle out. Only the accounts, folders, conversation list and conversation reads
 * take it (and the sender check, `checkSenders`); the desktop app has no sessions and
 * ignores it.
 */
export interface ReadOptions {
  byItself?: boolean;
  /**
   * Aborts the request: the connection is closed and the call rejects with an `ApiError`
   * of status 0 and code `aborted`. Used by Detect Settings when the host changes.
   */
  signal?: AbortSignal;
}

/**
 * Reading the signed-in person's mail. Failures other than the sync and send outcomes
 * above throw an `ApiError` whose message can be shown as it is.
 */
export interface MailClient
  extends ContactsMethods, CalendarMethods, InvitationMethods, DraftMethods {
  limits(): Promise<MailLimits>;
  /** Never throws: a network failure is `{ kind: "ambiguous" }`. */
  send(accountId: string, request: SendRequestWire): Promise<SendResult>;
  /** The Sent copy of an earlier send by its key; null when the server no longer knows it. */
  sentCopy(accountId: string, idempotencyKey: string): Promise<SentCopyWire | null>;
  accounts(options?: ReadOptions): Promise<MailAccountWire[]>;
  folders(accountId: string, options?: ReadOptions): Promise<MailFolderWire[]>;
  conversations(
    folderId: string,
    page: { offset: number; limit: number },
    options?: ReadOptions,
  ): Promise<ConversationPageWire>;
  conversation(conversationId: string, options?: ReadOptions): Promise<ConversationWire>;
  /**
   * Searches the stored mail. Throws an `ApiError` whose message can be shown as it is
   * (too many words, too broad, too many searches…).
   */
  search(params: SearchParamsWire): Promise<SearchPageWire>;
  /** Search On The Mail Server (design/mockups/search.html D22). */
  searchServer?(params: ServerSearchParamsWire): Promise<ServerSearchWire>;
  /** Opens a mail-server hit that is not downloaded: fetched and stored (D22). */
  openServerHit?(params: OpenServerHitParamsWire): Promise<OpenedServerHitWire>;
  /** Saved searches (D24). */
  savedSearches?(): Promise<SavedSearchListWire>;
  createSavedSearch?(name: string, query: SavedSearchQueryWire): Promise<SavedSearchWire>;
  changeSavedSearch?(
    savedSearchId: string,
    change: { name?: string; query?: SavedSearchQueryWire },
  ): Promise<SavedSearchWire>;
  removeSavedSearch?(savedSearchId: string): Promise<SavedSearchWire>;
  restoreSavedSearch?(savedSearchId: string): Promise<SavedSearchWire>;
  body(messageId: string): Promise<MessageBodyWire>;
  /**
   * The address of the message's frame document (sanitised HTML, or its text), to be used
   * only as the `src` of the sandboxed frame. `withImages`: the document with the
   * pictures Load Images fetched (the same document when none were). null: this client cannot serve one (the
   * fake API), so the text is shown instead.
   */
  htmlUrl(messageId: string, withImages?: boolean, options?: FrameOptions): string | null;
  /**
   * The pictures sent inside a message (`GET /mail/messages/{id}/pictures`). Throws an
   * `ApiError` whose message can be shown as it is. Clients without it show no pictures
   * list.
   */
  pictures?(messageId: string): Promise<PictureListWire>;
  /** One picture's bytes, as it came. Throws an `ApiError` like `attachment`. */
  picture?(messageId: string, index: number): Promise<Blob>;
  /** Save All on the web: a ZIP of every picture of the message. */
  pictureArchive?(messageId: string): Promise<Blob>;
  /** The desktop app: saves one picture with its own Save dialog. */
  savePicture?(messageId: string, index: number): Promise<SaveOutcome>;
  /** The desktop app: saves every picture into a folder the person chooses. */
  savePictures?(messageId: string): Promise<SaveAllOutcome>;
  /**
   * Save All for attachments on the web: one ZIP of the listed attachments. Throws an
   * `ApiError` whose message can be shown as it is (too large, busy, gone…).
   */
  attachmentArchive?(messageId: string): Promise<AttachmentArchive>;
  /**
   * The desktop app's Save All for attachments: asks for a folder (unless `again` is
   * `same_folder`) and writes each attachment into it. Only the message travels.
   */
  saveAttachments?(messageId: string, again?: SaveAgain): Promise<SaveAttachmentsWire>;
  /** How the desktop app's Save All of this message is going. */
  saveAttachmentsProgress?(messageId: string): Promise<SaveAttachmentsProgressWire>;
  /** Stop: the file being written is finished, no more are started. */
  stopSavingAttachments?(messageId: string): Promise<boolean>;
  /** Always Load From This Sender (the address is the message's own). */
  trustSender?(messageId: string): Promise<TrustedSenderWire>;
  /** The senders whose remote images always load. */
  trustedSenders?(): Promise<TrustedSenderWire[]>;
  /** Stops loading remote images by themselves from a sender. */
  removeTrustedSender?(senderId: string): Promise<void>;
  /**
   * Load Images: the server fetches the remote pictures of this message (never in Junk)
   * and keeps the document with them for a while; then `htmlUrl(messageId, true)` shows
   * it. Throws an `ApiError` whose message can be shown as it is (`code`: `mail_busy`,
   * `rate_limited`, `conflict` in Junk…).
   */
  loadImages(messageId: string): Promise<RemoteImagesWire>;
  /**
   * The bytes of one attachment (`index` from `MailAttachmentWire`). Throws an `ApiError`
   * whose message can be shown as it is (too large, busy, gone…).
   */
  attachment(messageId: string, index: number): Promise<Blob>;
  /**
   * Saves one attachment straight to a file the person chooses in the app's own Save
   * dialog (the desktop app only; the bytes never reach the page): `saved`, or
   * `cancelled` when the dialog was closed. Throws an `ApiError` whose message can be
   * shown as it is. Clients without it hand the bytes to `attachment` instead.
   */
  saveAttachment?(messageId: string, index: number): Promise<SaveOutcome>;
  syncAccount(accountId: string): Promise<SyncResult>;
  /**
   * Marks messages read or unread, flagged or not, in one folder. Throws an `ApiError`
   * whose message can be shown as it is (refused, busy, gone, the mail server…).
   */
  setFlags(folderId: string, request: FlagsRequestWire): Promise<ActionReportWire>;
  /**
   * Moves messages from one folder to Archive, Trash, Junk, the Inbox or another folder
   * of the same account. Throws like `setFlags`; a refusal before anything changed (no
   * Archive folder, a read-only folder, a server that cannot move safely) too.
   */
  moveMessages(folderId: string, request: MoveRequestWire): Promise<ActionReportWire>;
  /**
   * Tags (design/mockups/tags.html). The person's tag list with counts, Recently Removed
   * and keywords found in the mail. Throws an `ApiError` whose message can be shown as it
   * is. Clients without these have no tags. The desktop app keeps its list on the
   * computer, not synced with a linked server (D5).
   */
  tags?(): Promise<TagListWire>;
  /** Creates a tag (its keyword is made from the name). Throws a `FieldsError` for `422`. */
  createTag?(name: string, color?: TagColorWire): Promise<TagListChangeWire>;
  /** Renames a tag or changes its colour (the keyword stays). */
  changeTag?(
    tagId: string,
    change: { name?: string; color?: TagColorWire },
  ): Promise<TagListChangeWire>;
  /** Removes a tag from the list (kept 30 days under Recently Removed). */
  removeTag?(tagId: string): Promise<TagListChangeWire>;
  /** Puts a recently removed tag back. */
  restoreTag?(tagId: string): Promise<TagListChangeWire>;
  /** Adds a keyword found in the mail to the list. */
  adoptTag?(keyword: string, color?: TagColorWire): Promise<TagListChangeWire>;
  /** Adds the five common tags (D3). */
  addCommonTags?(): Promise<TagListChangeWire>;
  /** Puts a tag on messages of one folder or takes it off. Throws like `setFlags`. */
  tagMail?(folderId: string, request: TagMailRequestWire): Promise<ActionReportWire>;
  /** What is known of whether a folder keeps new tags (D8). */
  folderTagRules?(folderId: string): Promise<FolderTagRulesWire>;
  /** A tag's own list: conversations in every folder but Junk and Trash, newest first. */
  tagConversations?(
    tagId: string,
    page: { offset: number; limit: number },
  ): Promise<SearchPageWire>;
  /** Where a tag is on the mail (every folder except Trash), message by message. */
  tagPlaces?(tagId: string): Promise<TagPlacesWire>;
  /**
   * Signatures and templates (design/mockups/signatures-templates.html). Clients without
   * it have no Signatures or Templates pages and no Signature or Templates menus.
   */
  readonly signatureStore?: SignatureStore;
  /**
   * Send Later and Snooze (design/mockups/send-later-snooze.html). Clients without it
   * offer neither.
   */
  readonly laterStore?: LaterStore;
  /**
   * How often mail syncs by itself, and what can be chosen. Throws an `ApiError` whose
   * message can be shown as it is. Clients without it have no Settings → Mail page.
   */
  syncSettings?(): Promise<SyncSettingsWire>;
  /** Saves the choice; answers with the settings now in force. Throws like `syncSettings`. */
  setSyncSettings?(choice: SyncChoice): Promise<SyncSettingsWire>;
  /** Whether a sync by itself runs, when the next is due, and when mail last synced. */
  syncStatus?(): Promise<SyncStatusWire>;
  /**
   * The account's filter rules, read from its mail server. A server without a filter
   * service or one that refuses the sign-in for it is a `status`, not an error. Throws an
   * `ApiError` whose message can be shown as it is (`403 forbidden`: a recovery or single
   * sign-on session; `502`/`504 filter_service_failed`: WeMailIt's own text …).
   * Clients without it have no Settings → Filters page.
   */
  filters?(accountId: string): Promise<FiltersWire>;
  /**
   * Saves the whole list in order on top of `version`. Refusals by the mail server are
   * outcomes; throws like `filters`, and a `FieldsError` for `422 validation_failed`.
   */
  saveFilters?(accountId: string, request: FiltersSaveRequestWire): Promise<FiltersSaveResultWire>;
  /**
   * Apply To Mail Already Here: counts (`count`) or carries out (`apply`) one rule on the
   * messages already in the account's Inbox. Never forwards and never deletes (Delete is a
   * move to Trash). Throws like `filters`, and a `FieldsError` for `422 validation_failed`
   * (paths `rule.conditions[0]` …).
   */
  applyFilter?(accountId: string, request: FilterApplyRequestWire): Promise<FilterApplyResultWire>;
  /**
   * The account's vacation reply, read from its mail server (the same script and service
   * as the filters). Throws like `filters`. Clients without it have no Settings →
   * Vacation Reply page.
   */
  vacation?(accountId: string): Promise<VacationWire>;
  /**
   * Saves the vacation reply (on or off; off keeps the text) on top of `version`, keeping
   * the filter rules. Refusals by the mail server are outcomes; throws like `filters`, and
   * a `FieldsError` for `422 validation_failed` (paths `vacation.subject` …).
   */
  saveVacation?(
    accountId: string,
    request: VacationSaveRequestWire,
  ): Promise<VacationSaveResultWire>;
}

// ---------------------------------------------------------------------------
// Contacts (round one: read-only address books, completion, the sender check)
// ---------------------------------------------------------------------------
// Every text below comes from the mail server (the address books are SOGo's):
// show it as text only, never as HTML, and build links only from the
// validated fields (`dial`, `websites`, email addresses).

/** Wire: `AddressBookView`. */
export interface AddressBookWire {
  id: string;
  accountId: string;
  /** Its name on the mail server. */
  name: string;
  /** Read-only on the server (shared with you): no New Contact, Edit or Delete in it. */
  readOnly: boolean;
  /**
   * The account's own default address book (SOGo's `personal` book, told by the server from
   * its address, never from its name). At most one per account; false when it cannot be told.
   * New contacts go here first when it is writable.
   */
  personal: boolean;
  /** Contacts stored (lists left out). */
  contacts: number;
  lastSyncedAt?: number | null;
}

/** Wire: `ContactsSyncStateName`. */
export type ContactsSyncState = "idle" | "running" | "finished";

/** Wire: `ContactsOutcomeName`. */
export type ContactsOutcome =
  "synced" | "none_found" | "sign_in_refused" | "unavailable" | "too_large_to_keep" | "failed";

/** Wire: `TriedView`: one address asked while looking for address books. */
export interface ContactsTriedWire {
  url: string;
  /** `not_found`, `redirect_refused`, `not_dav`, `no_principal` or `no_home`. */
  reason: string;
}

/** Wire: `ContactsSyncView`: the contacts sync of one account. */
export interface ContactsSyncWire {
  state: ContactsSyncState;
  /** A contacts sync of the account runs now (pressed, or with background sync). */
  running: boolean;
  /** The running sync was started by background sync (false when none runs). */
  background: boolean;
  /** When the account’s contacts were last brought up to date (Unix seconds); null: never. */
  lastSyncedAt?: number | null;
  /** Contacts of the account stored now. */
  contacts: number;
  startedAt?: number | null;
  /** Running: still finding the address books. */
  finding: boolean;
  booksDone: number;
  booksTotal: number;
  finishedAt?: number | null;
  outcome?: ContactsOutcome | null;
  /** `synced`: every address book completely up to date. */
  complete: boolean;
  tried: ContactsTriedWire[];
  /** `unavailable`: `unreachable`, `no_answer`, `not_https`, `tls` or `not_allowed`. */
  reason?: string | null;
  /** `too_large_to_keep`: `collection`, `account` or `owner`. */
  limit?: string | null;
  errorCode?: string | null;
  /** `failed`: WeMailIt's fixed text. */
  errorMessage?: string | null;
}

/** Wire: `AccountBooksView`. */
export interface AccountBooksWire {
  accountId: string;
  books: AddressBookWire[];
  sync: ContactsSyncWire;
}

/** Wire: `AddressBooksView`. */
export interface AddressBooksWire {
  accounts: AccountBooksWire[];
}

/** Wire: `ContactSortName`. */
export type ContactSort = "first_name" | "last_name";

/** Wire: `ContactShowName`: people and lists, people only, or lists only. */
export type ContactShow = "all" | "people" | "lists";

/** Wire: `ContactQueryRequest`. The words travel in the body. */
export interface ContactQueryWire {
  /** Default `all`. */
  show?: ContactShow;
  q?: string;
  accountId?: string;
  bookId?: string;
  sort?: ContactSort;
  offset?: number;
  limit?: number;
}

/** Wire: `ContactSummaryView`. */
export interface ContactSummaryWire {
  id: string;
  bookId: string;
  accountId: string;
  /** Empty: none (show the email address or the company). */
  name: string;
  /** "Okafor, Mira" when sorted by last name. */
  listedName: string;
  /** `A` to `Z`, or `#`. */
  letter: string;
  email?: string | null;
  company: string;
  readOnly: boolean;
  /** A contact list (a vCard group, an Apple group or a SOGo list), not a person. */
  list: boolean;
  /** A list's members (0 for a person). */
  members: number;
}

/** Wire: `ContactPageView`. */
export interface ContactPageWire {
  items: ContactSummaryWire[];
  total: number;
  offset: number;
  limit: number;
}

/** Wire: `LabelView`. */
export interface ContactLabelWire {
  /** `work`, `home`, `mobile`, `fax`, `other` or `custom`. */
  kind: string;
  /** `custom`: the card's own label. */
  custom?: string | null;
}

/** Wire: `CardView`: what WeMailIt reads of a card. */
export interface ContactCardWire {
  /** `2.1`, `3.0`, `4.0` or `other`. */
  version: string;
  oldVersion: boolean;
  formattedName: string;
  name: { family: string; given: string; additional: string; prefix: string; suffix: string };
  nickname: string;
  company: string;
  title: string;
  emails: { label: ContactLabelWire; address: string }[];
  /** `dial`: digits for `tel:`/`sms:`, only when the number is plain. */
  phones: { label: ContactLabelWire; text: string; dial?: string | null }[];
  addresses: {
    label: ContactLabelWire;
    street: string;
    locality: string;
    region: string;
    code: string;
    country: string;
  }[];
  birthday?: { year?: number | null; month: number; day: number } | null;
  /** `http` and `https` URLs only. */
  websites: string[];
  note: string;
  hasPhoto: boolean;
  /** A `data:` URL of a PNG, JPEG, GIF or WebP picture (never SVG). */
  photo?: string | null;
  /** `remote`, `too_large`, `not_picture` or `unreadable`. */
  photoProblem?: string | null;
  /** Fields WeMailIt cannot show; they stay on the server unchanged. */
  unknownCount: number;
  /** Their field names only (`X-SOCIALPROFILE`, `IMPP`), each once, never values. */
  unknown: string[];
}

/** Wire: `ContactView`. */
export interface ContactWire {
  summary: ContactSummaryWire;
  bookName: string;
  /** null: the card cannot be read (`unreadable`). */
  card?: ContactCardWire | null;
  /** `not_vcard`, `encoding`, `nested` or `too_long`. */
  unreadable?: string | null;
  /** The version WeMailIt read (the stored etag); sent back with a change. */
  revision?: string | null;
  /** WeMailIt can change this card (its book is writable and the card is safe to edit). */
  editable?: boolean;
  /**
   * Why not: `read_only_book`, `unreadable`, `old_version`, `undecodable`, `no_version`,
   * `too_large` (more lines than WeMailIt changes safely) or `not_kept` (saved on the mail
   * server, not kept here until the next sync). A list that is `editable` is changed with
   * `updateList`, never `updateContact`.
   */
  notEditable?: string | null;
  /**
   * The editor's starting values, read by the server from the stored card (the note exactly
   * as stored). Sent back unchanged as `base` with a change. null when not editable.
   */
  fields?: ContactFieldsWire | null;
  /**
   * Fields the editor shows read-only and sends back unchanged (`note`, `given`, `family`,
   * `additional`, `nickname`, `company`, `title`): longer than WeMailIt edits, or holding
   * characters it does not write.
   */
  lockedFields?: string[];
  /** A list's members (null for a person). */
  list?: ContactListWire | null;
}

/** Wire: `ListMemberView`. */
export interface ListMemberWire {
  /**
   * The member's contact in the list's own address book; null: a plain address. A `mailto:`
   * member is that contact when exactly one person of the book has the address.
   */
  contactId: string | null;
  /**
   * The contact's name. A plain address: empty, or the name a SOGo list saved for a member whose
   * card is gone or cannot be read.
   */
  name: string;
  /** The address used; null: no email address (left out when sending). */
  address: string | null;
  /** The member's key: name it in `remove` of `updateList` to take the member out. */
  key?: string | null;
}

/** A member to add to a list: a contact of the list's own address book, or a plain address. */
export type ListMemberRequestWire = { contactId: string } | { address: string; name?: string };

/** A change to a list; each part optional. */
export interface ListChangeWire {
  /** The `revision` of the list as read; needed with a new `name`. */
  revision?: string | null;
  name?: string | null;
  /** At most 500; one already in the list is skipped. */
  add?: ListMemberRequestWire[];
  /** Member keys to take out (at most 1,000). */
  remove?: string[];
}

/** Wire: `ListSaveView`: what saving a list (new, changed, copied, or undone) ended with. */
export type ListSaveWire =
  /** `undoId`: a saved change, undone with `undoListChange` within two minutes. */
  | { outcome: "saved"; contact: ContactWire; kept: boolean; undoId: string | null }
  /** Changed on the server first: nothing written; `contact` is the newer version. */
  | { outcome: "changed"; contact: ContactWire | null }
  | { outcome: "gone" };

/** Wire: `ContactListView`: a list of a contact's address book. */
export interface ContactListEntryWire {
  list: ContactSummaryWire;
  /** The contact's member key in the list; null: not a member. */
  memberKey: string | null;
}

/** Wire: `ListView`: the members, looked up in the list's own address book only. */
export interface ContactListWire {
  /** At most 1,000, in the list's order. */
  members: ListMemberWire[];
  /** Members whose card was not found (probably deleted, or named by two cards): left out. */
  notFound: number;
  /** Members that are lists themselves (or the list itself): not expanded, left out. */
  nested: number;
  /** Members past the first 1,000, not shown. */
  more: number;
}

/** Wire: `RecipientsView`: contacts and lists as recipients, each address once. */
export interface RecipientsWire {
  recipients: { name: string; address: string }[];
  /** People or members left out without an email address. */
  withoutAddress: number;
  /** List members left out, not found in the list's address book. */
  notFound: number;
  /** List members left out because they are lists themselves (never expanded). */
  nested: number;
  /** List members left out because their list has more than 1,000 (not read). */
  more: number;
  /**
   * Stopped early: 1,000 addresses reached, or 5,000 list members looked at in all; the contacts
   * and lists after that point were left out.
   */
  truncated: boolean;
}

/** Wire: the fields of the contact editor (`ContactFields`), sent as `fields` and `base`. */
export interface ContactFieldsWire {
  given: string;
  family: string;
  additional: string;
  nickname: string;
  company: string;
  title: string;
  emails: { label: ContactLabelWire; value: string }[];
  phones: { label: ContactLabelWire; value: string }[];
  addresses: {
    label: ContactLabelWire;
    street: string;
    locality: string;
    region: string;
    code: string;
    country: string;
  }[];
  birthday: { year: number | null; month: number; day: number } | null;
  website: string;
  note: string;
}

/** Wire: what saving a contact (new, changed or copied) ended with. */
export type ContactSaveWire =
  /**
   * Saved on the mail server. `kept: false`: not kept here until the next sync; `contact`
   * is the card as written (not editable, `summary.id` "" for a new or copied contact).
   */
  | { outcome: "saved"; contact: ContactWire; kept: boolean }
  /**
   * Someone changed the card on the server first (or `base` was not the stored card):
   * nothing was written. `merged`: your change put on the newer version's fields.
   */
  | { outcome: "changed"; contact: ContactWire | null; merged: ContactFieldsWire | null }
  /** The card, or its address book, is no longer on the server. */
  | { outcome: "gone" };

/** Wire: one contact of a delete. */
export interface ContactDeleteResultWire {
  id: string;
  /** `copy_not_kept`: no copy could be kept under Recently Deleted, so it was not deleted. */
  outcome: "deleted" | "changed" | "gone" | "unavailable" | "not_tried" | "copy_not_kept";
  /** Its copy under Recently Deleted (for Restore), whenever one is kept. */
  deletedId: string | null;
}

/** Wire: one copy of a restore. */
export interface ContactRestoreResultWire {
  id: string;
  /** `exists`: a contact is at the same place again; nothing written, the copy stays. */
  outcome: "restored" | "exists" | "book_gone" | "unavailable" | "not_tried";
  /** `restored` only. */
  contactId: string | null;
}

/** Wire: a contact under Recently Deleted (kept 30 days). */
export interface DeletedContactWire {
  id: string;
  name: string;
  email?: string | null;
  bookId: string;
  bookName: string;
  account: string;
  /** Unix seconds. */
  deletedAt: number;
  /** A list (shown with a list mark); Restore puts it back with the same members. */
  list?: boolean;
  /** Part of a merge: Undo Merge with `undoMerge(mergeId)` (null: not part of one). */
  mergeId?: string | null;
  /**
   * The kept contact as it was before the merge: offer Undo Merge only (Restore would find the
   * contact there). False: a contact merged away (Restore, or Undo Merge for the whole merge).
   */
  mergeKept?: boolean;
  /**
   * A step of the merge is not done (it stopped, or its answer was lost): offer Try Again
   * (`finishMerge(mergeId)`) beside Undo Merge.
   */
  mergeUnfinished?: boolean;
}

// Round five: duplicate contacts and merging.

/** Wire: `DuplicateContactView`. */
export interface DuplicateContactWire {
  contact: ContactSummaryWire;
  bookName: string;
  /** The first phone number, as written. */
  phone: string | null;
  /** The last change (`YYYY-MM-DD`), when the card says. */
  changed: string | null;
}

/** Wire: `DuplicateGroupView`: contacts that may be the same person. */
export interface DuplicateGroupWire {
  /** The same email address or phone number (likely) or full name (possible). */
  reason: "email" | "phone" | "name";
  likely: boolean;
  /** The value they share, as written. */
  value: string;
  /** At most 20. */
  contacts: DuplicateContactWire[];
  /** Contacts past 20. */
  more: number;
  /** Marked Not The Same Person. */
  hidden: boolean;
}

/** Wire: `DuplicatesView`: the possible duplicates of one account. */
export interface DuplicatesWire {
  groups: DuplicateGroupWire[];
  /** Groups marked Not The Same Person ("Show N Hidden"). */
  hidden: number;
  compared: number;
  /** People past 5,000, not compared. */
  notCompared: number;
  books: number;
  /** Unix seconds of the account's last contacts sync. */
  syncedAt: number | null;
}

/** Wire: `MergeSideView`: one contact of a merge. */
export interface MergeSideWire {
  contact: ContactWire;
  /** The lists of its address book that name it. */
  lists: ContactSummaryWire[];
  /** In the account's own address book. */
  personal: boolean;
  changed: string | null;
}

/** Wire: `MergePreviewView`: what the merge dialog starts from. */
export interface MergePreviewWire {
  sides: MergeSideWire[];
  /** The one kept unless the person picks another. */
  keepId: string;
  /** Why they cannot be merged (Copy Details Into instead). */
  blocked: "accounts" | "read_only" | null;
}

/** Which contact each single field comes from (null: the kept contact's own). */
export interface MergeChoicesWire {
  nameId?: string | null;
  nicknameId?: string | null;
  /** Company and job title together. */
  companyId?: string | null;
  birthdayId?: string | null;
  noteId?: string | null;
  /** Both notes, one after the other. */
  bothNotes?: boolean;
  photoId?: string | null;
}

/** A merge (or, with `copyOnly`, Copy Details Into). */
export interface MergeRequestWire {
  keepId: string;
  otherIds: string[];
  /** Every contact's `revision` as shown. */
  revisions: { contactId: string; revision: string }[];
  choices?: MergeChoicesWire;
  copyOnly?: boolean;
}

export type MergeStepKind = "copies" | "save" | "list" | "delete";

/** Wire: `MergeStepView`. */
export interface MergeStepWire {
  kind: MergeStepKind;
  /** The contact or list (empty for the copies). */
  name: string;
  state: "done" | "changed" | "gone" | "unavailable" | "not_tried" | "skipped";
  /**
   * Why a list was not changed (`skipped`): it still names the merged-away contact. `null` for
   * every other step.
   */
  reason: MergeStepReason | null;
}

/** Why a merge left a list as it is. */
export type MergeStepReason =
  "read_only" | "no_version" | "too_large" | "not_editable" | "no_address";

/** Wire: `MergeResultView`. */
export type MergeResultWire =
  | {
      outcome: "merged";
      mergeId: string;
      /** The kept contact as stored now (null when it could not be read). */
      contact: ContactWire | null;
      steps: MergeStepWire[];
      finished: boolean;
      /** Fields WeMailIt cannot show that the kept contact gained. */
      unknownAdded: number;
    }
  /** A contact changed on the server since it was shown: nothing merged. */
  | { outcome: "changed"; changed: ContactWire[] };

/** Wire: `UndoPartView`. */
export interface MergeUndoPartWire {
  kind: MergeStepKind;
  name: string;
  state: "restored" | "untouched" | "changed" | "gone" | "exists" | "unavailable";
}

/** What Export ended with: a file for the browser to download, or saved by the desktop app. */
export type ContactsExportWire =
  /** `fileName` ends in `.vcf` here (the server's has none). */
  | { kind: "file"; fileName: string; vcard: string; count: number; skipped: number }
  | { kind: "saved"; saved: boolean; count: number; skipped: number };

/** Export some contacts, or a whole address book. */
export type ContactsExportTarget = { ids: string[] } | { bookId: string };

/**
 * What Export As Calendar File ended with: a file for the browser to download, or saved by
 * the desktop app (`saved` false: the Save dialog was cancelled, or there was nothing to
 * export). `fileName` ends in `.ics`. `count` 0: no events, nothing to save.
 */
export type CalendarExportWire =
  | { kind: "file"; fileName: string; ics: string; count: number; skipped: number }
  | {
      kind: "saved";
      saved: boolean;
      fileName: string;
      count: number;
      skipped: number;
      /** The name of the folder it was saved in (such as "Downloads"), when saved. */
      folder: string | null;
    };

/**
 * Wire: `CalendarExportRequest`. Every event (no fields), or only the events with a day
 * between `from` and `to` (`YYYY-MM-DD`, in `timeZone`); a repeating event comes whole.
 */
export type CalendarExportRequestWire =
  Record<string, never> | { from: string; to: string; timeZone: string };

/** Wire: `CompletionContactView`. */
export interface CompletionContactWire {
  contactId: string;
  name: string;
  address: string;
  label?: ContactLabelWire | null;
  bookName: string;
  lastSentAt?: number | null;
}

/** Wire: `RecentAddressView`: Recently Written To. */
export interface RecentAddressWire {
  address: string;
  name?: string | null;
  lastSentAt: number;
}

/** Wire: `CompletionListView`: a list; picked, it becomes its members. */
export interface CompletionListWire {
  contactId: string;
  name: string;
  members: number;
  bookName: string;
}

/** Wire: `CompletionView`. */
export interface CompletionWire {
  contacts: CompletionContactWire[];
  lists: CompletionListWire[];
  recent: RecentAddressWire[];
}

/** Wire: `SenderRequest`. */
export interface SenderQueryWire {
  address: string;
  name?: string | null;
}

/** Wire: `SenderMatchView`. */
export interface SenderMatchWire {
  address: string;
  /** The contact saved with this address. */
  saved?: {
    contactId: string;
    name: string;
    bookName: string;
    /** The name comes from an address book this account cannot change (shared with you). */
    readOnly: boolean;
  } | null;
  /** Not saved, but a contact has the name the sender gives: show the real address with a warning. */
  nameClash?: { contactId: string; name: string; addresses: string[] } | null;
}

// ---------------------------------------------------------------------------
// Calendar (round one: read-only calendars, design/mockups/calendar.html)
// ---------------------------------------------------------------------------
// Every text below comes from the mail server (the calendars are SOGo's): show it as
// text only, never as HTML (descriptions from other programs may hold HTML: it stays
// text), and build links only from validated http/https addresses.

/** Wire: `CalendarView`. */
export interface CalendarWire {
  id: string;
  accountId: string;
  /** Its name on the mail server. */
  name: string;
  /** The nearest of the six theme colours (`--cal-1` … `--cal-6`). */
  colorIndex: number;
  /** The server's own colour ("#rrggbb"), when it gave one; for information only. */
  serverColor?: string | null;
  /** Read-only on the server (shared with you, or subscribed). */
  readOnly: boolean;
  /** Shown in WeMailIt (remembered by WeMailIt, never sent to the server). */
  shown: boolean;
  /** Events stored. */
  events: number;
  lastSyncedAt?: number | null;
  /**
   * A calendar subscribed by address: WeMailIt's own, read only, never on the mail server
   * (null or missing for the mail server's calendars).
   */
  subscription?: SubscriptionWire | null;
}

/** How often a subscribed calendar is read again (never more often than every 6 hours). */
export type SubscriptionRefresh = "six_hours" | "daily" | "weekly";

/**
 * Why a subscribed calendar could not be read (also why an address was refused). The
 * server's `problemMessage` / `message` says it in words.
 */
export type FeedProblem =
  | "not_https"
  | "private_address"
  | "not_allowed"
  | "unreachable"
  | "timed_out"
  | "too_large"
  | "not_found"
  | "refused"
  | "too_many_redirects"
  | "not_calendar"
  | "too_many_events"
  | "emptied"
  | "busy"
  | "too_large_to_keep"
  | "address_lost";

/** Wire: `SubscriptionView`. The address is never sent back: its host only. */
export interface SubscriptionWire {
  host: string;
  refresh: SubscriptionRefresh;
  /** When its events were last read cleanly (Unix seconds); null: not yet. */
  fetchedAt?: number | null;
  /** Since when reading it fails; null: the last refresh worked. */
  failingSince?: number | null;
  problem?: FeedProblem | null;
  /** A fixed sentence for `problem` (show as text only). */
  problemMessage?: string | null;
  /** Events of its address left out (too large for one event). */
  leftOut: number;
}

/** Body of `subscribeCalendar` (`SubscribeRequest`). */
export interface SubscribeRequestWire {
  /** `https://…`, or `webcal://…` (read over https). */
  address: string;
  /** The name shown (else the calendar's own, else the host); at most 80 characters. */
  name?: string | null;
  refresh?: SubscriptionRefresh | null;
}

/** Wire: `SubscribeView`. A refused address keeps nothing. */
export interface SubscribeWire {
  outcome: "subscribed" | "refused";
  calendar?: CalendarWire | null;
  problem?: FeedProblem | null;
  message?: string | null;
}

/** Wire: `RefreshView`. A failure keeps the events read before. */
export interface SubscriptionRefreshWire {
  calendar: CalendarWire;
  problem?: FeedProblem | null;
  message?: string | null;
}

/** Wire: `RemovedSubscriptionView` (kept under Recently Deleted for 30 days). */
export interface RemovedSubscriptionWire {
  id: string;
  accountId: string;
  name: string;
  host: string;
  events: number;
  removedAt: number;
}

/** What an import does with one event of a file. */
export type ImportState = "new" | "already_there" | "unreadable";

/** Wire: `ImportEventView`. */
export interface ImportEventWire {
  uid: string;
  summary: string;
  location: string;
  start: number;
  /** Unix seconds; `start` when it has no length. */
  end: number;
  allDay: boolean;
  startDate?: string | null;
  repeats: boolean;
  /** People named in it, left out when imported (nobody is sent anything). */
  people: number;
  state: ImportState;
}

/** Wire: `ImportPreviewView`: a file read for an import (kept 30 minutes). */
export interface ImportPreviewWire {
  token: string;
  fileName: string;
  calendarId: string;
  events: ImportEventWire[];
  leftOut: number;
}

/** What one import batch did with one event. */
export type ImportResult = "added" | "already_there" | "unreadable" | "failed" | "not_tried";

/** Wire: `ImportAddedView`. */
export interface ImportAddedWire {
  results: { uid: string; result: ImportResult }[];
  /** Why the `failed` one failed; the batch stops there (the rest are `not_tried`). */
  problem?: string | null;
}

/** Wire: `CalendarSyncView`: the calendar sync of one account. */
export interface CalendarSyncWire {
  state: ContactsSyncState;
  /** A calendar sync of the account runs now (pressed, or with background sync). */
  running: boolean;
  /** The running sync was started by background sync. */
  background: boolean;
  /** When the account's calendars were last brought up to date (Unix seconds); null: never. */
  lastSyncedAt?: number | null;
  /** Events of the account stored now. */
  events: number;
  startedAt?: number | null;
  /** Running: still finding the calendars. */
  finding: boolean;
  calendarsDone: number;
  calendarsTotal: number;
  finishedAt?: number | null;
  outcome?: ContactsOutcome | null;
  /** `synced`: every calendar completely up to date. */
  complete: boolean;
  tried: ContactsTriedWire[];
  /** `unavailable`: `unreachable`, `no_answer`, `not_https`, `tls` or `not_allowed`. */
  reason?: string | null;
  /** `too_large_to_keep`: `collection`, `account` or `owner`. */
  limit?: string | null;
  errorCode?: string | null;
  /** `failed`: WeMailIt's fixed text. */
  errorMessage?: string | null;
  /**
   * Finished: the ids of the calendars that could not be synced (the others were); the
   * outcome is then the worst of their problems. Empty otherwise.
   */
  failedCalendars: string[];
}

/** Wire: `AccountCalendarsView`. */
export interface AccountCalendarsWire {
  accountId: string;
  calendars: CalendarWire[];
  sync: CalendarSyncWire;
}

/** Wire: `CalendarsView`. */
export interface CalendarsWire {
  /**
   * The person asked for calendars once (Find Calendars, or any calendar sync). Until
   * then nothing looks for calendars by itself.
   */
  found: boolean;
  accounts: AccountCalendarsWire[];
}

/** Wire: an event's status. */
export type EventStatus = "confirmed" | "tentative" | "cancelled";

/** Wire: `OccurrenceView`: one occurrence of an event in the range asked for. */
export interface OccurrenceWire {
  /** Unique within the answer, stable across answers. */
  key: string;
  eventId: string;
  calendarId: string;
  accountId: string;
  summary: string;
  location: string;
  /** Unix seconds (floating and all-day times resolved in the zone asked for). */
  start: number;
  end: number;
  allDay: boolean;
  /** All-day: "YYYY-MM-DD"; `endDate` is exclusive. Place all-day events by these. */
  startDate?: string | null;
  endDate?: string | null;
  /** The event's own IANA zone, when it was made in one (null: UTC, floating, all-day). */
  timeZone?: string | null;
  status: EventStatus;
  /** Shown as free (TRANSP:TRANSPARENT). */
  free: boolean;
  repeats: boolean;
  /** One occurrence of a series changed on its own. */
  changed: boolean;
  /** A rule WeMailIt cannot expand: only the first occurrence is shown. */
  ruleUnsupported: boolean;
  readOnly: boolean;
  /**
   * Round three: your answer when you are invited (null: not an invitation, e.g. your own
   * events). Declined occurrences are in the range only when asked with `showDeclined`
   * (then `declined: true`). `tentative` and `needs_action` are drawn tentative.
   */
  myAnswer?: "accepted" | "tentative" | "needs_action" | "declined" | null;
  /** Someone else's meeting you declined (only in a range asked with `showDeclined`). */
  declined?: boolean;
}

/** Wire: `EventRangeView`. */
export interface EventRangeWire {
  from: number;
  to: number;
  timeZone: string;
  occurrences: OccurrenceWire[];
  /** More occurrences than the server answers with at once: some are left out. */
  truncated: boolean;
}

/** Wire: where a search result matched. */
export type EventSearchField = "title" | "place" | "notes" | "people";

/** Wire: `EventSearchHitView`: one event found by a search. */
export interface EventSearchHitWire {
  /**
   * The occurrence shown: a repeating event's next one (with none ahead, its latest one); a
   * day changed on its own, its own. Opened as an occurrence of a range.
   */
  occurrence: OccurrenceWire;
  /** Not ended yet at `now`. */
  upcoming: boolean;
  /** Where the words were found, in the order title, place, notes, people. */
  matched: EventSearchField[];
  /** When the title did not match: a piece of the notes, or the person (text only). */
  excerpt?: string | null;
  /** How a repeating event repeats (shown in words); absent when it does not. */
  rule?: EventRuleWire | null;
}

/** Wire: `EventSearchView`: what a search of events found. */
export interface EventSearchWire {
  /** The window searched: two years back to two years ahead (Unix seconds). */
  from: number;
  to: number;
  /** When upcoming and past were told apart. */
  now: number;
  timeZone: string;
  /** Upcoming ones first (soonest first), then past ones (newest first). */
  results: EventSearchHitWire[];
  /**
   * Not everything could be searched or shown: the results may be incomplete, even when there
   * are none. Never shown as complete.
   */
  truncated: boolean;
}

/** The body of `CalendarMethods.searchEvents` (POST, so the words are not in the URL). */
export interface EventSearchRequest {
  q: string;
  timeZone: string;
  /** Also the meetings you declined; sent only when true. */
  showDeclined?: boolean;
}

/** Wire: an attendee's answer. */
export type ParticipationStatus =
  "accepted" | "declined" | "tentative" | "needs_action" | "delegated";

/** Wire: `PersonView`: the organizer or an attendee (display only). */
export interface EventPersonWire {
  name?: string | null;
  address?: string | null;
  /** This is the account itself. */
  you: boolean;
  status?: ParticipationStatus | null;
  role?: "chair" | "required" | "optional" | "non_participant" | null;
}

/** Wire: `RuleView`. */
export interface EventRuleWire {
  frequency: "daily" | "weekly" | "monthly" | "yearly";
  interval: number;
  count?: number | null;
  until?: number | null;
  untilDate?: string | null;
  /** "MO", "2WE", "-1FR". */
  byDay: string[];
  byMonthDay: number[];
  byMonth: number[];
  bySetPos: number[];
}

/** Wire: `EventView`: one event (a series, or one changed occurrence). */
export interface EventWire {
  id: string;
  calendarId: string;
  accountId: string;
  calendarName: string;
  readOnly: boolean;
  summary: string;
  location: string;
  /** Plain text (HTML from other programs is NOT converted), at most 16 000 characters. */
  description: string;
  status: EventStatus;
  free: boolean;
  start: number;
  end: number;
  allDay: boolean;
  startDate?: string | null;
  endDate?: string | null;
  timeZone?: string | null;
  /** Floating events only: the wall-clock start "YYYY-MM-DDTHH:MM:SS" (in no zone). */
  startLocal?: string | null;
  organizer?: EventPersonWire | null;
  attendees: EventPersonWire[];
  attendeesMore: number;
  rule?: EventRuleWire | null;
  ruleUnsupported: boolean;
  /** Occurrences removed from the series. */
  exceptions: number;
  changed: boolean;
  /** A changed occurrence: when it was before it was changed. */
  originalStart?: number | null;
  /**
   * A changed occurrence of a floating series ("YYYY-MM-DDTHH:MM:SS") or of an all-day
   * one ("YYYY-MM-DD"): where it was, as wall-clock text; null otherwise (then
   * `originalStart` in the viewer's zone).
   */
  originalStartLocal?: string | null;
  /**
   * Round three: `organizer`: your meeting (it has attendees); `attendee`: someone else's
   * meeting you are invited to; `none`: no attendees. Missing from older servers: `none`.
   */
  role?: EventRole;
  /** Your answer (attendee only). */
  myAnswer?: MyAnswer | null;
  /** Someone else's meeting you declined. */
  declined?: boolean;
  /** Who sends your answer to the organizer (attendee only). */
  repliesBy?: "server" | "wemailit" | null;
  /** The version to answer against. */
  revision?: string | null;
}

/** Round three: what you are to an event. */
export type EventRole = "none" | "organizer" | "attendee";

/** Round three: your answer to an invitation. */
export type MyAnswer = "accepted" | "tentative" | "declined" | "needs_action";

/** Round three: an answer you can give. */
export type AnswerChoice = "accepted" | "tentative" | "declined";

/** Body of `answerEvent` (`EventAnswerRequest`). */
export interface EventAnswerRequestWire {
  answer: AnswerChoice;
  revision: string;
  /** False: the answer is saved and nobody is told. */
  sendReply: boolean;
  /**
   * Meetings D3: Answer As your own address, for an event that does not name your address
   * (`myAnswer` null). Sent only after Answer As… was chosen; else `422` on `answerAsSelf`.
   */
  answerAsSelf?: boolean;
}

/**
 * What became of your answer: `sent` (WeMailIt sent it), `not_sent` (nobody told),
 * `failed` (WeMailIt could not send it: `replyError`; the calendar was still written),
 * `by_server` (the calendar server tells the organizer).
 */
export type ReplyState = "sent" | "not_sent" | "failed" | "by_server";

/** Wire: `EventAnswerView`. */
export interface EventAnswerWire {
  /** `changed`: changed elsewhere since `revision`; nothing written or sent. */
  outcome: "saved" | "changed" | "gone";
  /** What became of your answer (missing from older servers: read `sent`). */
  reply?: ReplyState;
  /** Why sending failed (`reply: "failed"`; show as text only). */
  replyError?: string | null;
  /** An answer goes to the organizer (`reply` `sent` or `by_server`). */
  sent: boolean;
  eventId?: string | null;
}

/**
 * The body of `CalendarMethods.freeBusy` (the Scheduling Assistant): the people of the
 * meeting (at most 30; your own address is left out) and the time asked about (Unix
 * seconds, at most two weeks).
 */
export interface FreeBusyRequestWire {
  people: string[];
  from: number;
  to: number;
}

/**
 * How the calendar service answered: `not_offered` ("Busy Times Are Not Available"),
 * `sign_in_refused` (its saved password), `unavailable` (not reached or not in time).
 */
export type FreeBusyOutcome = "answered" | "not_offered" | "sign_in_refused" | "unavailable";

/** One busy time: when and how busy, never what. */
export interface BusyPeriodWire {
  start: number;
  end: number;
  kind: "busy" | "tentative" | "away";
}

/**
 * One person's row: `known` (the busy times are listed; none: free), `outside` (not on
 * your mail server: never asked), `not_known` (asked, not answered).
 */
export interface PersonBusyWire {
  address: string;
  you: boolean;
  state: "known" | "outside" | "not_known";
  busy: BusyPeriodWire[];
  /** More than 1,000 busy times: the rest are left out. */
  truncated: boolean;
}

/** Wire: `FreeBusyView`. Your row first, then the people in the order asked. */
export interface FreeBusyWire {
  outcome: FreeBusyOutcome;
  from: number;
  to: number;
  people: PersonBusyWire[];
}

/** The range of `CalendarMethods.events`. */
export interface EventRangeRequest {
  from: number;
  to: number;
  timeZone: string;
  /** Also the meetings you declined (`declined: true` on them); sent only when true. */
  showDeclined?: boolean;
}

/** Calendar, round one. Optional on `MailClient`: clients without them have no Calendar. */
export interface CalendarMethods {
  /** Every account's calendars and calendar sync (nothing is asked of a server). */
  calendars?(options?: ReadOptions): Promise<CalendarsWire>;
  /** Starts (or joins) a calendar sync of the account; answers with where it stands. */
  syncCalendars?(accountId: string): Promise<CalendarSyncWire>;
  /** Where the calendar sync of the account stands. */
  calendarSyncStatus?(accountId: string, options?: ReadOptions): Promise<CalendarSyncWire>;
  /** Shows or hides a calendar in WeMailIt (never on the server). */
  setCalendarShown?(calendarId: string, shown: boolean): Promise<CalendarWire>;
  /** The occurrences of the shown calendars in a range, in a time zone. */
  events?(range: EventRangeRequest, options?: ReadOptions): Promise<EventRangeWire>;
  /** One event's details. */
  event?(eventId: string, options?: ReadOptions): Promise<EventWire>;
  /**
   * Searches the stored events of the shown calendars (two years either way). `signal`
   * drops a search a newer one replaced; `byItself` for one run again without the person.
   */
  searchEvents?(request: EventSearchRequest, options?: ReadOptions): Promise<EventSearchWire>;
  // Round two: making and changing events on the mail server.
  /** The editor of an event (or of one occurrence of its series, by its key's number). */
  eventEditor?(eventId: string, occurrence?: number | null): Promise<EventEditorWire>;
  /** Saves a new event in a writable calendar. */
  createEvent?(calendarId: string, fields: EventFieldsWire): Promise<EventSaveWire>;
  /** Saves the change from `base` to `fields` onto the version `revision`. */
  updateEvent?(eventId: string, change: EventChangeWire): Promise<EventSaveWire>;
  /** Deletes an event (`series`), or one occurrence of its series. */
  deleteEvent?(eventId: string, request: EventDeleteRequestWire): Promise<EventDeleteWire>;
  /** Moves or copies a whole event to another calendar. */
  transferEvent?(eventId: string, request: EventTransferRequestWire): Promise<EventTransferWire>;
  /** "This One And All After It": splits a series at one occurrence (the new series first). */
  splitSeries?(eventId: string, request: SeriesSplitRequestWire): Promise<SeriesSplitWire>;
  /** Moves that ended half done, unknown, or stopped between their steps (both calendars read). */
  openTransfers?(): Promise<OpenTransferWire[]>;
  /** The person's choice for an open move. */
  resolveTransfer?(transferId: string, choice: TransferChoice): Promise<TransferResolvedWire>;
  /** Events under Recently Deleted. */
  deletedEvents?(): Promise<DeletedEventWire[]>;
  /**
   * Puts deleted events back. `inviteAgain`: Put Back And Invite Again, required when any is
   * your meeting with people (`people` above 0), else 422 on `inviteAgain` (Meetings D6).
   */
  restoreEvents?(ids: string[], inviteAgain?: boolean): Promise<EventRestoreWire[]>;
  /** Settings → Calendar. */
  calendarSettings?(): Promise<CalendarSettingsWire>;
  /** Saves Settings → Calendar. */
  setCalendarSettings?(settings: CalendarSettingsWire): Promise<CalendarSettingsWire>;
  /** The reminders due in a window of at most eight days. */
  reminders?(range: EventRangeRequest, options?: ReadOptions): Promise<ReminderWire[]>;
  /** Dismisses, or snoozes until `until` (Unix seconds), one reminder. */
  setReminderState?(
    eventId: string,
    occurrence: number,
    action: "dismiss" | "snooze",
    until?: number | null,
  ): Promise<void>;
  // Round three: meetings.
  /** Answers an invitation in the calendar (Accept, Tentative, Decline). */
  answerEvent?(eventId: string, request: EventAnswerRequestWire): Promise<EventAnswerWire>;
  // Subscribed calendars and calendar files (calendar-next.html, view 5).
  /** Subscribes an account to the calendar at an address (read now; refused: nothing kept). */
  subscribeCalendar?(accountId: string, request: SubscribeRequestWire): Promise<SubscribeWire>;
  /** Reads a subscribed calendar again now (Try Now). */
  refreshSubscription?(calendarId: string): Promise<SubscriptionRefreshWire>;
  /** Renames a subscribed calendar or changes how often it is read. */
  updateSubscription?(
    calendarId: string,
    request: { name?: string | null; refresh?: SubscriptionRefresh | null },
  ): Promise<CalendarWire>;
  /** Removes a subscribed calendar (kept under Recently Deleted for 30 days). */
  removeSubscription?(calendarId: string): Promise<void>;
  /** Puts a removed subscription back with its events. */
  restoreSubscription?(calendarId: string): Promise<CalendarWire>;
  /** The subscriptions removed in the last 30 days. */
  removedSubscriptions?(): Promise<RemovedSubscriptionWire[]>;
  /** Reads a calendar file for an import into a calendar and previews it (nothing written). */
  readCalendarFile?(calendarId: string, fileName: string, text: string): Promise<ImportPreviewWire>;
  /** The preview of a file read, for another calendar (Add To). */
  previewImport?(token: string, calendarId: string): Promise<ImportPreviewWire>;
  /** Adds 1 to 50 events of a file read, as your own events without people. */
  importEvents?(token: string, calendarId: string, uids: string[]): Promise<ImportAddedWire>;
  /** Forgets a file read (the window closed). */
  forgetImport?(token: string): Promise<void>;
  /**
   * Export As Calendar File (calendar-export-save-all.html): one `.ics` made from the stored
   * copy, of your own calendar or one shared with you, never of a subscribed calendar.
   */
  exportCalendar?(
    calendarId: string,
    request: CalendarExportRequestWire,
  ): Promise<CalendarExportWire>;
  /**
   * The Scheduling Assistant: the busy times of you and the people of a meeting, asked of
   * the mail server of `calendarId`'s account (busy, tentative and away only, never what).
   */
  freeBusy?(
    calendarId: string,
    request: FreeBusyRequestWire,
    options?: ReadOptions,
  ): Promise<FreeBusyWire>;
}

/**
 * Round three: invitations in mail. Optional on `MailClient`: clients without them show no
 * invitation card. Reading never changes anything; the others run only on a button press.
 */
export interface InvitationMethods {
  /**
   * The invitation a message carries (null: none readable). `timeZone`: the viewer's IANA
   * zone, so all-day conflicts are the viewer's own days (default: Settings → Calendar's
   * zone, else UTC).
   */
  messageInvitation?(messageId: string, timeZone?: string): Promise<InvitationWire | null>;
  /** Accept, Tentative or Decline from the card. */
  answerInvitation?(
    messageId: string,
    request: InvitationAnswerRequestWire,
  ): Promise<InvitationActionWire>;
  /** Update My Calendar (nothing is sent). */
  updateInvitation?(
    messageId: string,
    request: InvitationChangeRequestWire,
  ): Promise<InvitationActionWire>;
  /** Remove From Calendar of a cancellation (nobody is told). */
  removeInvitation?(
    messageId: string,
    request: InvitationChangeRequestWire,
  ): Promise<InvitationActionWire>;
  /**
   * Add To My Calendar Only (Meetings D3): an invitation not addressed to you, added as your
   * own event without people. Nothing is sent, now or later.
   */
  addInvitation?(
    messageId: string,
    request: InvitationAddRequestWire,
  ): Promise<InvitationActionWire>;
}

/** Wire: the organizer of an invitation. */
export interface InvitationPersonWire {
  name?: string | null;
  address?: string | null;
}

/** Wire: `InvitationView`: what a `text/calendar` part of a message says. */
export interface InvitationWire {
  messageId: string;
  accountId: string;
  method: "request" | "cancel" | "reply";
  /** The mockup's cases (junk is `junk: true` on top of one of them). */
  kind: "new" | "current" | "update" | "cancel" | "reply";
  junk: boolean;
  summary: string;
  location: string;
  start: number;
  end: number;
  allDay: boolean;
  startDate?: string | null;
  endDate?: string | null;
  /** The organizer's zone, when it gave one. */
  timeZone?: string | null;
  repeats: boolean;
  /**
   * About one day of a series. With the series in your calendar: `update` is Update This Day
   * In My Calendar and `remove` is Remove This Day From My Calendar (Meetings D2).
   */
  occurrence: boolean;
  organizer: InvitationPersonWire;
  senderAddress?: string | null;
  /** False: sent by someone other than the organizer (flagged; actions off). */
  senderMatches: boolean;
  /**
   * The person's own mail server verified the sender's domain (its topmost
   * Authentication-Results: DMARC, or an aligned DKIM, passed). False: say so; Update and
   * Remove then need `confirmUnverified`. Missing (an older server): treat as verified.
   */
  senderVerified?: boolean;
  /**
   * Older than the event in your calendar (`kind: "current"`): changed since, nothing
   * offered; `changes` holds your calendar's newer values.
   */
  outdated?: boolean;
  /** The times are known (a reply or cancellation without them and no copy: 0). */
  timesKnown?: boolean;
  attendeeCount: number;
  /**
   * Set when your address is not among the people invited (a list, another address of
   * yours): answering is only as this address, your account's, and only with
   * `answerAsSelf`. WeMailIt knows no aliases (Meetings D3, D4).
   */
  youAnswerAs?: string | null;
  /**
   * Not addressed to you: the list it most likely came through (an address of the mail's To
   * or Cc among the people invited, else a group among them). Shown only; never answered as.
   */
  via?: string | null;
  addressedToYou: boolean;
  yourAnswer?: MyAnswer | null;
  event?: {
    eventId: string;
    calendarId: string;
    calendarName: string;
    revision?: string | null;
    cancelled: boolean;
    readOnly: boolean;
  } | null;
  /** `update`: the OLD values (the invitation's own fields are the new ones). */
  changes?: {
    summary: string;
    location: string;
    start: number;
    end: number;
    allDay: boolean;
    startDate?: string | null;
    endDate?: string | null;
    timeChanged: boolean;
  } | null;
  /** Up to three of your events at the same time (all-day ones: show `startDate`). */
  conflicts: {
    eventId: string;
    summary: string;
    start: number;
    end: number;
    allDay: boolean;
    startDate?: string | null;
    endDate?: string | null;
  }[];
  /** `reply`: who answered what, and the tally of your copy. */
  reply?: {
    name?: string | null;
    address: string;
    answer: MyAnswer;
    recorded: boolean;
    tally: { accepted: number; tentative: number; declined: number; waiting: number };
  } | null;
  /** `new`: the writable calendars of the receiving account (Add To). */
  calendars: { id: string; name: string }[];
  /** Who sends your answer. */
  replyBy?: "server" | "wemailit" | null;
  /** `addOnly`: Add To My Calendar Only (missing from older servers: false). */
  actions: { answer: boolean; update: boolean; remove: boolean; addOnly?: boolean };
  /** The engine's text when actions are off. */
  reason?: string | null;
}

/** Wire: `MessageInvitationView`. */
export interface MessageInvitationWire {
  invitation: InvitationWire | null;
}

/** Body of `answerInvitation`. */
export interface InvitationAnswerRequestWire {
  answer: AnswerChoice;
  sendReply: boolean;
  /** Only when WeMailIt sends the reply (`replyBy: "wemailit"`); else empty. */
  comment: string;
  /** `new` with accepted/tentative: one of `calendars`. */
  calendarId: string | null;
  /** `event.revision` for `current`. */
  revision: string | null;
  /** Answer As your own address: required when the card has `youAnswerAs`. */
  answerAsSelf?: boolean;
}

/** Body of `addInvitation` (Add To My Calendar Only). */
export interface InvitationAddRequestWire {
  /** One of `calendars`. */
  calendarId: string;
}

/** Body of `updateInvitation` and `removeInvitation`. */
export interface InvitationChangeRequestWire {
  revision: string;
  /**
   * The person confirmed acting on a mail whose sender was not verified
   * (`senderVerified: false`): needed then, else 422 on `confirmUnverified`.
   */
  confirmUnverified?: boolean;
}

/** Wire: `InvitationActionView`. */
export interface InvitationActionWire {
  /**
   * `not_added`: a new invitation declined with no answer sent (nothing added, nothing
   * sent); `sent`: a new invitation declined, only the answer sent.
   */
  outcome:
    | "saved"
    | "sent"
    | "changed"
    | "gone"
    | "deleted"
    | "unavailable"
    | "copy_not_kept"
    | "not_added";
  /** What became of your answer (missing from older servers: read `sent`). */
  reply?: ReplyState;
  /** Why sending failed (`reply: "failed"`; show as text only). */
  replyError?: string | null;
  /** Something was added to your calendar. */
  added?: boolean;
  /** An answer goes to the organizer (`reply` `sent` or `by_server`). */
  sent: boolean;
  eventId?: string | null;
  deletedId?: string | null;
  /** The card as it reads now. */
  invitation?: InvitationWire | null;
}

// ---------------------------------------------------------------------------
// Calendar, round two (the editor, delete, conflicts, reminders, Settings → Calendar)
// ---------------------------------------------------------------------------

/** Wire: `RepeatView`. */
export interface EventRepeatWire {
  /** `kept`: a rule made elsewhere, kept as it is (send it back unchanged). */
  kind: "none" | "kept" | "rule";
  frequency?: "daily" | "weekly" | "monthly" | "yearly";
  interval?: number;
  /** Weekly: the days ("MO" … "SU"); monthly: one ordinal day ("4WE"). */
  byDay?: string[];
  byMonthDay?: number[];
  /** The last day, "YYYY-MM-DD". */
  until?: string | null;
  count?: number | null;
}

/** Wire: `EventFieldsView`: the fields of the event editor. */
export interface EventFieldsWire {
  summary: string;
  location: string;
  /** Notes (line breaks as "\n"). */
  description: string;
  allDay: boolean;
  /** "YYYY-MM-DD". */
  startDate: string;
  /** "HH:MM" (empty for all-day). */
  startTime: string;
  /** "YYYY-MM-DD"; all-day: the last day (inclusive). */
  endDate: string;
  endTime: string;
  /** IANA zone or "UTC"; null: a floating time (kept only for floating events). */
  startZone: string | null;
  endZone: string | null;
  repeat: EventRepeatWire;
  /** Minutes before the start (negative: after), or null: none. */
  reminder: number | null;
  /** Show As Free. */
  free: boolean;
  /**
   * Round three: the invited people's addresses (no `mailto:`), in stored order. The
   * organizer (you) is never in the list. Older servers leave it out: read as `[]`.
   */
  attendees: string[];
}

/** Why an event cannot be changed here. */
export type EventNotEditable =
  | "read_only_calendar"
  | "meeting"
  | "cancelled"
  | "rule_unsupported"
  | "unreadable"
  | "no_version"
  | "too_large"
  | "not_kept"
  | "not_an_occurrence";

/** A field the editor shows but never changes. */
export type EventLockedField =
  | "summary"
  | "location"
  | "description"
  | "start"
  | "end"
  | "allDay"
  | "repeat"
  | "reminder"
  | "calendar"
  | "attendees";

/** Wire: `EventEditorView`. */
export interface EventEditorWire {
  eventId: string;
  /** A changed occurrence: its series' event (for "All Events"). */
  seriesEventId?: string | null;
  calendarId: string;
  accountId: string;
  /** The server's text: show it as text. */
  calendarName: string;
  scope: "single" | "series" | "occurrence";
  /** "This Event Only" of an occurrence not yet changed on its own: send it back. */
  occurrence?: number | null;
  revision?: string | null;
  editable: boolean;
  notEditable?: EventNotEditable | null;
  /** WeMailIt's fixed text. */
  reason?: string | null;
  fields?: EventFieldsWire | null;
  locked: EventLockedField[];
  /** A series: the days changed on their own ("YYYY-MM-DD"). */
  changedDays: string[];
  /** A series: how many days are left out. */
  removedDays: number;
  /**
   * Saving can send the people invited something. False: nothing is ever sent for this save
   * (never say "Send Updates"); true: sent only when the times, repeat, place or attendees
   * change. Missing (an older server): decide from the change.
   */
  sendsUpdates?: boolean;
}

/** A change sent to `updateEvent`. */
export interface EventChangeWire {
  occurrence?: number | null;
  revision: string;
  base: EventFieldsWire;
  fields: EventFieldsWire;
}

/** Wire: `EventSaveView`. */
export interface EventSaveWire {
  /** `changed`: changed elsewhere since it was read; nothing was written. */
  outcome: "saved" | "changed" | "gone";
  eventId?: string | null;
  /** Stored here too (else the next sync shows it). */
  kept: boolean;
  /** Saved: as stored now; changed: the version there now. */
  current?: EventEditorWire | null;
}

/** The body of `deleteEvent`. */
export interface EventDeleteRequestWire {
  occurrence?: number | null;
  series: boolean;
  revision: string;
  /**
   * Round three (default true): your meeting: the attendees get a cancellation (one
   * occurrence: must be true); an invitation: a decline goes to the organizer. A
   * cancelled event: ignored (nobody is told).
   */
  tell?: boolean;
}

/** Wire: `EventDeleteView`. */
export interface EventDeleteWire {
  outcome: "deleted" | "changed" | "gone" | "unavailable" | "copy_not_kept";
  deletedId?: string | null;
  current?: EventEditorWire | null;
}

/** The body of `transferEvent`: move or copy a whole event to another calendar. */
export interface EventTransferRequestWire {
  calendarId: string;
  /** `move`: it leaves its calendar; `copy`: a new event without people, the original stays. */
  mode: "move" | "copy";
  /** `move`: the revision as read (required). */
  revision?: string | null;
}

/** Why a move stopped half way, or why its outcome is not known. */
export type EventHalfDone =
  | "not_removed"
  | "original_changed"
  | "removal_unanswered"
  | "not_checked"
  | "copy_differs"
  | "copy_unanswered"
  | "move_unanswered"
  | "interrupted"
  | "original_gone";

/** Where a half done move's event is, as read just now. */
export type TransferPlace = "both" | "target_only" | "source_only" | "neither" | "unknown";

/** Wire: `OpenTransferView`: a move that ended half done, unknown, or stopped between steps. */
export interface OpenTransferWire {
  id: string;
  account: string;
  fromCalendarId: string;
  toCalendarId: string;
  /** The server's text: show it as text. */
  summary: string;
  why: EventHalfDone;
  place: TransferPlace;
  originalEventId?: string | null;
  eventId?: string | null;
  /** Remove The Original is offered (copy compared and the original unchanged). */
  canRemove: boolean;
  /** The original's copy kept under Recently Deleted, if any. */
  deletedId?: string | null;
  startedAt: number;
  /**
   * A series split by "This One And All After It": the occurrence it was split at (frame
   * seconds). Then the original is the series as it was ("source": it still has the days from
   * the split on), the event is the new series ("target"), and `remove_original` ends the
   * original before that day. `null`: a move.
   */
  splitAt?: number | null;
}

/** The body of `splitSeries`: "This One And All After It". */
export interface SeriesSplitRequestWire {
  /** The occurrence (its key's number); the series' first one changes the whole series. */
  occurrence: number;
  /** The series' revision as read. */
  revision: string;
  /** The series' fields as read (its editor without an occurrence). */
  base: EventFieldsWire;
  /** The new series' fields: from the occurrence on, with the change. */
  fields: EventFieldsWire;
}

/** Wire: `SeriesSplitView`. */
export interface SeriesSplitWire {
  /**
   * `split`: done (the first occurrence: the whole series changed); `half_done`: not finished,
   * or not known whether it was (`transfer`); `changed`: changed elsewhere, nothing done;
   * `copy_not_kept`: no copy could be kept under Recently Deleted, nothing done.
   */
  outcome: "split" | "half_done" | "changed" | "gone" | "copy_not_kept";
  /** `split`: the new series (null until the next sync when not stored here). */
  eventId?: string | null;
  transfer?: OpenTransferWire | null;
  current?: EventEditorWire | null;
}

/** Wire: `TransferResolvedView`. */
export interface TransferResolvedWire {
  /** `moved`: finished; `closed`: forgotten as it is; `open`: still open (`transfer`). */
  outcome: "moved" | "closed" | "open";
  transfer?: OpenTransferWire | null;
}

/** The person's choice for an open move. */
export type TransferChoice = "check" | "remove_original" | "keep_both";

/** Wire: `EventTransferView`. */
export interface EventTransferWire {
  /**
   * `half_done`: not finished, or not known whether it was (`transfer` says what is known);
   * `changed`: changed elsewhere, nothing done; `copy_not_kept`: no copy could be kept under
   * Recently Deleted, nothing done.
   */
  outcome: "moved" | "copied" | "half_done" | "changed" | "gone" | "copy_not_kept";
  /** The event in the new calendar (null until the next sync when not stored here). */
  eventId?: string | null;
  way?: "server_move" | "copy_then_remove" | null;
  /** `copied`: the organizer and attendees were left out. */
  withoutPeople: boolean;
  /** `half_done`: the move as recorded. */
  transfer?: OpenTransferWire | null;
  current?: EventEditorWire | null;
}

/** Wire: `DeletedEventView`. */
export interface DeletedEventWire {
  id: string;
  summary: string;
  start: number;
  allDay: boolean;
  startDate?: string | null;
  calendarId: string;
  calendarName: string;
  account: string;
  deletedAt: number;
  /**
   * Your meeting: how many people Put Back invites again (the calendar server sends them the
   * invitation; ask first, Meetings D6). Missing from older servers: 0.
   */
  people?: number;
  /** Someone else's meeting you were invited to. */
  invited?: boolean;
  /** `invited`: your answer in the copy. */
  yourAnswer?: MyAnswer | null;
  /** `invited`: WeMailIt answers for it, so putting it back sends nothing. */
  answersByWemailit?: boolean;
}

/** Wire: `EventRestoreView`. */
export interface EventRestoreWire {
  id: string;
  outcome: "restored" | "exists" | "calendar_gone" | "unavailable" | "not_tried";
  eventId?: string | null;
}

/** Wire: `CalendarSettingsView`. */
export interface CalendarSettingsWire {
  timedReminder: number | null;
  allDayReminder: "none" | "day_before" | "on_the_day";
  systemNotifications: boolean;
  sound: boolean;
  weekStart: "auto" | "monday" | "sunday" | "saturday";
  openIn: "last" | "day" | "work_week" | "week" | "month" | "agenda";
  workDays: string[];
  workStart: string;
  workEnd: string;
  timeZone: string | null;
}

/** Wire: `ReminderView`. */
export interface ReminderWire {
  key: string;
  eventId: string;
  occurrence: number;
  calendarId: string;
  calendarName: string;
  summary: string;
  location: string;
  start: number;
  end: number;
  allDay: boolean;
  startDate?: string | null;
  alarmAt: number;
  snoozed: boolean;
}

/** Contacts, rounds one to three. Optional on `MailClient`: clients without them have no Contacts. */
export interface ContactsMethods {
  /** Every account's address books and contacts sync (nothing is asked of a server). */
  addressBooks?(options?: ReadOptions): Promise<AddressBooksWire>;
  /** Starts (or joins) a contacts sync of the account; answers with where it stands. */
  syncContacts?(accountId: string): Promise<ContactsSyncWire>;
  /** Where the contacts sync of the account stands. */
  contactsSyncStatus?(accountId: string, options?: ReadOptions): Promise<ContactsSyncWire>;
  /** A page of contacts, searched and sorted. */
  queryContacts?(query: ContactQueryWire): Promise<ContactPageWire>;
  /** One contact with its card. */
  contact?(contactId: string): Promise<ContactWire>;
  /** Address completion: contacts and Recently Written To. */
  completeAddresses?(q: string, limit?: number): Promise<CompletionWire>;
  /** The sender check of a message list (saved names, look-alikes). */
  checkSenders?(senders: SenderQueryWire[], options?: ReadOptions): Promise<SenderMatchWire[]>;
  /** Forgets one address, or all (`null`), from Recently Written To. */
  forgetRecent?(address: string | null): Promise<number>;
  /** Round three: contacts and lists (1 to 500) as recipients, each address once. */
  contactRecipients?(ids: string[]): Promise<RecipientsWire>;
  // Round two: changing address books on the mail server.
  /** Saves a new contact in a writable address book. */
  createContact?(bookId: string, fields: ContactFieldsWire): Promise<ContactSaveWire>;
  /** Saves the changes from `base` to `fields` onto the version `revision` of the card. */
  updateContact?(
    contactId: string,
    revision: string,
    base: ContactFieldsWire,
    fields: ContactFieldsWire,
  ): Promise<ContactSaveWire>;
  /** Deletes contacts on the server (1 to 100), keeping a copy under Recently Deleted. */
  deleteContacts?(ids: string[]): Promise<ContactDeleteResultWire[]>;
  /** Saves a copy of a contact in one of your own address books. */
  copyContact?(contactId: string, bookId: string): Promise<ContactSaveWire>;
  /** Recently Deleted: the copies of the last 30 days, newest first. */
  deletedContacts?(options?: ReadOptions): Promise<DeletedContactWire[]>;
  /** Puts deleted contacts back on the server (1 to 100). */
  restoreContacts?(ids: string[]): Promise<ContactRestoreResultWire[]>;
  /** Exports cards as one vCard file. */
  exportContacts?(target: ContactsExportTarget): Promise<ContactsExportWire>;
  // Round four: contact lists.
  /** Makes a new list in a writable address book. */
  createList?(
    bookId: string,
    name: string,
    members: ListMemberRequestWire[],
  ): Promise<ListSaveWire>;
  /** Changes a list: a new name, members added and taken out. */
  updateList?(listId: string, change: ListChangeWire): Promise<ListSaveWire>;
  /** Undoes a list change (its `undoId`, within two minutes). */
  undoListChange?(undoId: string): Promise<ListSaveWire>;
  /** Copies a list into a writable address book, its members as plain addresses. */
  copyList?(listId: string, bookId: string): Promise<ListSaveWire>;
  /** The lists of a contact's address book, each with the contact's member key. */
  contactLists?(contactId: string, options?: ReadOptions): Promise<ContactListEntryWire[]>;
  // Round five: duplicate contacts and merging.
  /**
   * The possible duplicates of one account (`hidden`: Not The Same Person groups too). With
   * `contactId`, only that contact's groups: a cheap read for the card's Possible Duplicate line
   * (the whole account has a small rate limit of its own).
   */
  contactDuplicates?(
    accountId: string,
    hidden: boolean,
    options?: ReadOptions,
    contactId?: string,
  ): Promise<DuplicatesWire>;
  /** Marks contacts Not The Same Person (`hide`), or shows them again; pairs changed. */
  hideDuplicates?(contactIds: string[], hide: boolean): Promise<number>;
  /** What merging 2 to 5 contacts starts from. */
  mergePreview?(contactIds: string[]): Promise<MergePreviewWire>;
  /** Merges contacts into the kept one (or, with `copyOnly`, copies details into it). */
  mergeContacts?(request: MergeRequestWire): Promise<MergeResultWire>;
  /** Tries the steps of a merge that did not finish again. */
  finishMerge?(mergeId: string): Promise<MergeResultWire>;
  /** Undoes a merge; each part and how it ended. */
  undoMerge?(mergeId: string): Promise<MergeUndoPartWire[]>;
}

export interface ApiClients {
  setup: SetupClient;
  auth: AuthClient;
  mail: MailClient;
  twoStep: TwoStepClient;
  account: AccountClient;
  admin: AdminClient;
  /** Administration · Mailcow and the public mailbox password page (`mailcow.ts`). */
  mailcow: MailcowClient;
  /** Administration · People and Devices, your own linked devices, linking a desktop app. */
  people: PeopleClient;
  /** Passkeys and security keys (passkeyTypes.ts). */
  passkeys: PasskeysClient;
  /** Reset WeMailIt Password, the person's set-password page and its notice (passwordLinks.ts). */
  passwordLinks: PasswordLinksClient;
}
