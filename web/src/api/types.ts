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

/** Answer of a check (detect settings, test a provider) the server cannot do yet. */
export type CheckResult =
  /** The server cannot do this yet; `message` is its explanation. */
  | { kind: "notAvailable"; message: string }
  /** The server refused the input; `message` says what is wrong. */
  | { kind: "invalid"; message: string };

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
  | { kind: "mailcow"; host: string; apiKey?: string | null }
  | {
      kind: "other";
      imap: Endpoint;
      smtp: Endpoint;
      sieveHost?: string | null;
      davUrl?: string | null;
    };

/** Wire: `TwoStepPolicy`. */
export type TwoStepPolicy = "administrators_only" | "everyone" | "optional";

/** Wire: `NewPeoplePolicy`. */
export type NewPeoplePolicy = "create_automatically" | "administrator_added_only";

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
  detectMailServer(host: string): Promise<CheckResult>;
  testSso(request: SsoTestRequest): Promise<CheckResult>;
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

export interface SessionUser {
  name: string;
  email: string;
  administrator: boolean;
  /** Signed in with the administrator recovery sign-in (a short session). */
  recovery: boolean;
}

export type LoginKind = "local" | "mailbox";

export type LoginResult =
  | { kind: "ok"; user: SessionUser }
  | { kind: "invalid" }
  | { kind: "throttled"; retryAfterSeconds: number }
  /** The method is off, or this server cannot do it yet. */
  | { kind: "notAvailable" };

export interface AuthClient {
  getMethods(): Promise<SignInMethods>;
  /** The signed-in person, or null when nobody is signed in. */
  getSession(): Promise<SessionUser | null>;
  login(kind: LoginKind, email: string, password: string): Promise<LoginResult>;
  /** The administrator recovery sign-in (works even when Local Accounts is off). */
  recover(email: string, password: string): Promise<LoginResult>;
  logout(): Promise<void>;
}

// ---------------------------------------------------------------- mail

/**
 * Wire: the read-only mail routes under `/mail` (access class "mail": the signed-in
 * person's own mail only). Ids are opaque strings; dates are Unix seconds.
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
  hasAttachments: boolean;
  latestDate?: number | null;
  snippet?: string | null;
}

/** Wire: `ConversationPageView`. */
export interface ConversationPageWire {
  items: ConversationSummaryWire[];
  total: number;
  offset: number;
  limit: number;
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
  flags: { seen: boolean; answered: boolean; flagged: boolean; draft: boolean };
  hasAttachments: boolean;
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
  filename?: string | null;
  contentType: string;
  size: number;
  inline: boolean;
}

/** Wire: `MessageBodyView`. The server never sends HTML; `hasHtml` says there is some. */
export interface MessageBodyWire {
  messageId: string;
  text?: string | null;
  hasHtml: boolean;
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
  /** The mail server refused or could not be reached; `message` says which, in plain words. */
  | { kind: "failed"; message: string };

/**
 * Reading the signed-in person's mail. Failures other than the sync outcomes above throw
 * an `ApiError` whose message can be shown as it is.
 */
export interface MailClient {
  accounts(): Promise<MailAccountWire[]>;
  folders(accountId: string): Promise<MailFolderWire[]>;
  conversations(
    folderId: string,
    page: { offset: number; limit: number },
  ): Promise<ConversationPageWire>;
  conversation(conversationId: string): Promise<ConversationWire>;
  body(messageId: string): Promise<MessageBodyWire>;
  syncAccount(accountId: string): Promise<SyncResult>;
}

export interface ApiClients {
  setup: SetupClient;
  auth: AuthClient;
  mail: MailClient;
}
