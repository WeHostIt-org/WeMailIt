/**
 * State, validation and the Finish payload of the web server setup wizard.
 *
 * Pure functions only, so every rule is unit-tested without rendering. The state holds
 * secrets (administrator password, client secrets, Mailcow API key, Setup Code); it lives
 * in React state and is never written to storage, URLs or logs.
 *
 * The Finish payload is the server's `SetupCompleteRequest` (api/openapi.json), and
 * `serverProblems` maps the server's field errors (422 `fields`) back onto the wizard's
 * steps and fields.
 */

import type {
  CheckResult,
  DetectResult,
  Endpoint,
  FieldProblem,
  Language,
  NewPeoplePolicy,
  SetupCompleteRequest,
  SignInMethods,
  SsoProviderType,
  Theme,
  TransportSecurity,
  TwoStepPolicy,
  LookupResult,
} from "../../api/types.ts";
import { NO_CONFIRM, type LookupConfirm } from "../../api/lookup.ts";
import { PRESETS, slugify } from "./presets.ts";

export const WEB_STEPS = [
  { id: "welcome", name: "Welcome" },
  { id: "admin", name: "Administrator" },
  { id: "mail", name: "Mail Server" },
  { id: "methods", name: "Sign-In Methods" },
  { id: "review", name: "Review" },
] as const;

export type WebStepId = (typeof WEB_STEPS)[number]["id"];

export const stepIndex = (id: WebStepId): number => WEB_STEPS.findIndex((s) => s.id === id);

export type ImapSecurity = "993-tls" | "143-starttls";
export type SmtpSecurity = "465-tls" | "587-starttls";

export const SECURITY_OPTIONS = {
  imap: [
    { value: "993-tls", label: "993 · TLS", port: 993, security: "tls" },
    { value: "143-starttls", label: "143 · STARTTLS", port: 143, security: "starttls" },
  ],
  smtp: [
    { value: "465-tls", label: "465 · TLS", port: 465, security: "tls" },
    { value: "587-starttls", label: "587 · STARTTLS", port: 587, security: "starttls" },
  ],
} as const satisfies Record<
  string,
  readonly { value: string; label: string; port: number; security: TransportSecurity }[]
>;

export type AsyncCheck<T> =
  | { kind: "idle" }
  | { kind: "busy" }
  | { kind: "done"; result: T }
  | { kind: "error"; message: string };

export interface ProviderDraft {
  /** Stable key for React and field ids. */
  key: number;
  preset: SsoProviderType;
  name: string;
  issuer: string;
  clientId: string;
  clientSecret: string;
  scopes: string;
  emailClaim: string;
  adminGroup: string;
  newPeople: NewPeoplePolicy;
  requireVerifiedEmail: boolean;
  test: AsyncCheck<CheckResult>;
}

export type TwoStepRule = TwoStepPolicy;

/** The server fields Use These Settings fills in (Use A Different Mail Server). */
export interface LookupFilled {
  imapHost: string;
  imapSecurity: ImapSecurity;
  smtpHost: string;
  smtpSecurity: SmtpSecurity;
}

/**
 * `mail` without what an earlier Use These Settings filled in: each field still holding
 * the filled value goes back to empty (or the default port); what was typed stays.
 */
export function withoutLookupFilled(mail: WebSetupState["mail"]): Partial<WebSetupState["mail"]> {
  const empty = initialWebState().mail;
  const f = mail.lookupFilled;
  const out: Partial<WebSetupState["mail"]> = { lookupFilled: null, lookupChanged: false };
  if (f === null) return out;
  if (mail.imapHost === f.imapHost) out.imapHost = empty.imapHost;
  if (mail.imapSecurity === f.imapSecurity) out.imapSecurity = empty.imapSecurity;
  if (mail.smtpHost === f.smtpHost) out.smtpHost = empty.smtpHost;
  if (mail.smtpSecurity === f.smtpSecurity) out.smtpSecurity = empty.smtpSecurity;
  return out;
}

export interface WebSetupState {
  setupCode: string;
  /** The server accepted the Setup Code and opened a setup session. */
  codeVerified: boolean;
  language: Language;
  admin: {
    name: string;
    email: string;
    password: string;
    confirm: string;
    twoStep: boolean;
  };
  mail: {
    kind: "mailcow" | "other";
    /** Skip This Step was chosen (Continue clears it). */
    skipped: boolean;
    /** Continue or Skip has been used on the step, so the step list can name the choice. */
    decided: boolean;
    mailcowHost: string;
    apiKey: string;
    /** Detect Settings (Mailcow): what the server found for {@link detectedHost}. */
    detect: AsyncCheck<DetectResult>;
    /**
     * The host the last detection was for, as sent (scheme and path removed, otherwise
     * as typed). The host field is never rewritten; the server's normalised host is shown
     * in the answer.
     */
    detectedHost: string;
    /**
     * Which detection {@link detect} belongs to (unique in the page). Changing the host or
     * the Private Network box starts a new number, so an answer that arrives later for the
     * old one is never shown.
     */
    detectRequest: number;
    /** Use A Different Mail Server → Find The Settings From An Email Address. */
    lookupEmail: string;
    /** Look Up: what the server found for {@link lookupEmail}. */
    lookup: AsyncCheck<LookupResult>;
    /** Which lookup {@link lookup} belongs to (as {@link detectRequest}). */
    lookupRequest: number;
    /** The ticks the found settings need before Use These Settings. */
    lookupConfirm: LookupConfirm;
    /** Use These Settings was pressed: the found servers were filled in below. */
    lookupUsed: boolean;
    /**
     * The values Use These Settings filled in, or null. A new address or Look Up clears
     * the fields that still hold them (sec L1).
     */
    lookupFilled: LookupFilled | null;
    /**
     * D5: a server setting was changed after Use These Settings. The found box, its ticks
     * and its "published by" are gone: the settings are the administrator's own.
     */
    lookupChanged: boolean;
    imapHost: string;
    imapSecurity: ImapSecurity;
    smtpHost: string;
    smtpSecurity: SmtpSecurity;
    sieveHost: string;
    davUrl: string;
    /**
     * The administrator states that the mail server is on a private network, so its host
     * names may resolve to private addresses (the server's `privateNetwork`, default off).
     */
    privateNetwork: boolean;
  };
  local: {
    on: boolean;
    expanded: boolean;
    selfRegistration: boolean;
    selfRegDomains: string;
    twoStep: TwoStepRule;
  };
  mailbox: {
    on: boolean;
    expanded: boolean;
    hostMode: "same" | "other";
    otherHost: string;
    otherSecurity: ImapSecurity;
    domains: string[];
    autoAdd: boolean;
  };
  sso: {
    on: boolean;
    expanded: boolean;
    providers: ProviderDraft[];
  };
}

export function newProvider(key: number, preset: SsoProviderType = "generic"): ProviderDraft {
  return {
    key,
    preset,
    name: "",
    issuer: PRESETS[preset].fixedIssuer ?? "",
    clientId: "",
    clientSecret: "",
    scopes: "openid email profile",
    emailClaim: PRESETS[preset].emailClaim,
    adminGroup: "",
    newPeople: "create_automatically",
    requireVerifiedEmail: true,
    test: { kind: "idle" },
  };
}

/** The mockup's defaults, without its fictional names and addresses. */
export function initialWebState(): WebSetupState {
  return {
    setupCode: "",
    codeVerified: false,
    language: "en-US",
    admin: { name: "", email: "", password: "", confirm: "", twoStep: true },
    mail: {
      kind: "mailcow",
      skipped: false,
      decided: false,
      mailcowHost: "",
      apiKey: "",
      detect: { kind: "idle" },
      detectedHost: "",
      detectRequest: 0,
      lookupEmail: "",
      lookup: { kind: "idle" },
      lookupRequest: 0,
      lookupConfirm: NO_CONFIRM,
      lookupUsed: false,
      lookupFilled: null,
      lookupChanged: false,
      imapHost: "",
      imapSecurity: "993-tls",
      smtpHost: "",
      smtpSecurity: "465-tls",
      sieveHost: "",
      davUrl: "",
      privateNetwork: false,
    },
    local: {
      on: true,
      expanded: true,
      selfRegistration: false,
      selfRegDomains: "",
      twoStep: "administrators_only",
    },
    mailbox: {
      on: true,
      expanded: true,
      hostMode: "same",
      otherHost: "",
      otherSecurity: "993-tls",
      domains: [],
      autoAdd: true,
    },
    sso: { on: true, expanded: true, providers: [newProvider(1, "authentik")] },
  };
}

// ---------------------------------------------------------------- field ids

export const FIELD = {
  setupCode: "setup-code",
  language: "web-language",
  adminName: "admin-name",
  adminEmail: "admin-email",
  adminPassword: "admin-password",
  adminConfirm: "admin-confirm",
  mailcowHost: "mailcow-host",
  mailcowKey: "mailcow-key",
  otherImap: "other-imap",
  otherSmtp: "other-smtp",
  otherSieve: "other-sieve",
  otherDav: "other-dav",
  mailPrivateNetwork: "mail-private-network",
  selfRegDomains: "self-reg-domains",
  mailboxSame: "mailbox-host-same",
  mailboxHost: "mailbox-host",
  domainInput: "domain-input",
  providerName: (key: number) => `provider-${String(key)}-name`,
  providerIssuer: (key: number) => `provider-${String(key)}-issuer`,
  providerClientId: (key: number) => `provider-${String(key)}-client-id`,
  providerSecret: (key: number) => `provider-${String(key)}-secret`,
  providerScopes: (key: number) => `provider-${String(key)}-scopes`,
  providerClaim: (key: number) => `provider-${String(key)}-claim`,
  providerAdmins: (key: number) => `provider-${String(key)}-admins`,
} as const;

/** Field id → message, in the order the fields appear on the page. */
export type FieldErrors = Record<string, string>;

// ---------------------------------------------------------------- helpers

const EMAIL = /^[^@\s]+@[^@\s]+\.[^@\s]+$/;
const DOMAIN = /^(?!-)[a-z0-9-]+(\.[a-z0-9-]+)+$/;

export function isEmail(value: string): boolean {
  return EMAIL.test(value.trim());
}

/** "https://mail.example.com/admin" → "mail.example.com". */
export function normaliseHost(value: string): string {
  return value
    .trim()
    .replace(/^[a-z]+:\/\//i, "")
    .replace(/\/.*$/, "");
}

/** The Mailcow services Detect Settings asks for, in the order they are shown. */
export const DETECT_SERVICES = [
  { key: "imap", name: "IMAP" },
  { key: "smtp", name: "SMTP" },
  { key: "sieve", name: "Sieve" },
  { key: "dav", name: "CalDAV And CardDAV" },
] as const;

/**
 * The names of the services the last detection found, when it was for the host now
 * entered and the host was checked; null otherwise (not detected, refused, or changed).
 */
export function detectedServices(mail: WebSetupState["mail"]): string[] | null {
  const host = normaliseHost(mail.mailcowHost);
  if (!host || host !== mail.detectedHost) return null;
  if (mail.detect.kind !== "done" || mail.detect.result.kind !== "done") return null;
  const detection = mail.detect.result.detection;
  if (detection.outcome !== "checked") return null;
  return DETECT_SERVICES.filter((s) => detection[s.key].result === "found").map((s) => s.name);
}

/** Normalises a typed domain ("@Example.COM" → "example.com"), or null if it is not one. */
export function parseDomain(value: string): string | null {
  const domain = value.trim().toLowerCase().replace(/^@/, "");
  return DOMAIN.test(domain) ? domain : null;
}

export function splitList(value: string): string[] {
  return value
    .split(/[\s,;]+/)
    .map((v) => v.trim().toLowerCase().replace(/^@/, ""))
    .filter(Boolean);
}

/**
 * Length in Unicode code points, the way the server counts characters (Rust's
 * `chars().count()`), so the limits here match its validation exactly.
 */
export const charCount = (value: string): number => Array.from(value).length;

const isHttps = (value: string) => /^https:\/\/\S+$/i.test(value.trim());

/** 0 not entered, 1 too weak, 2 fair, 3 strong (the mockup's rule). */
export function passwordStrength(value: string): 0 | 1 | 2 | 3 {
  if (!value) return 0;
  const length = charCount(value);
  const classes = [/[a-z]/, /[A-Z]/, /[0-9]/, /[^A-Za-z0-9]/].filter((r) => r.test(value)).length;
  if ((length >= 16 && classes >= 2) || (length >= 12 && classes >= 4)) return 3;
  if (length >= 12 && classes >= 2) return 2;
  return 1;
}

/** The server's password policy (password.rs): 12 to 256 characters, not the email. */
export const MIN_PASSWORD = 12;
export const MAX_PASSWORD = 256;

export function methodsOn(state: WebSetupState): number {
  return [state.local.on, state.mailbox.on, state.sso.on].filter(Boolean).length;
}

// ---------------------------------------------------------------- validation per step

export function validateWelcome(state: WebSetupState): FieldErrors {
  const errors: FieldErrors = {};
  if (!state.setupCode.trim())
    errors[FIELD.setupCode] = "Enter the Setup Code from the server log to continue.";
  return errors;
}

export function validateAdmin(state: WebSetupState): FieldErrors {
  const { name, email, password, confirm } = state.admin;
  const errors: FieldErrors = {};
  const length = charCount(password);
  if (!name.trim()) errors[FIELD.adminName] = "Enter the administrator's full name.";
  else if (charCount(name.trim()) > 100) errors[FIELD.adminName] = "Use at most 100 characters.";
  if (!email.trim()) errors[FIELD.adminEmail] = "Enter the administrator's email address.";
  else if (!isEmail(email))
    errors[FIELD.adminEmail] = "Enter a full email address, such as name@example.com.";
  if (!password) errors[FIELD.adminPassword] = "Enter a password.";
  else if (!password.trim()) errors[FIELD.adminPassword] = "The password cannot be only spaces.";
  else if (length < MIN_PASSWORD) errors[FIELD.adminPassword] = "Use at least 12 characters.";
  else if (length > MAX_PASSWORD) errors[FIELD.adminPassword] = "Use at most 256 characters.";
  else if (password.trim().toLowerCase() === email.trim().toLowerCase())
    errors[FIELD.adminPassword] = "The password cannot be the email address.";
  if (!confirm && password) errors[FIELD.adminConfirm] = "Enter the password again to confirm it.";
  else if (confirm !== password) errors[FIELD.adminConfirm] = "The passwords do not match.";
  return errors;
}

export function validateMail(state: WebSetupState): FieldErrors {
  const { mail } = state;
  const errors: FieldErrors = {};
  if (mail.kind === "mailcow") {
    if (!normaliseHost(mail.mailcowHost))
      errors[FIELD.mailcowHost] = "Enter the host name of your Mailcow server.";
  } else {
    if (!normaliseHost(mail.imapHost)) errors[FIELD.otherImap] = "Enter the IMAP host name.";
    if (!normaliseHost(mail.smtpHost)) errors[FIELD.otherSmtp] = "Enter the SMTP host name.";
    if (mail.davUrl.trim() && !isHttps(mail.davUrl))
      errors[FIELD.otherDav] = "Enter an address starting with https://.";
  }
  return errors;
}

/** A mail server is set: the step was not skipped and its settings are complete. */
export function mailServerSet(state: WebSetupState): boolean {
  return !state.mail.skipped && Object.keys(validateMail(state)).length === 0;
}

/** Where Mailbox Login checks passwords when it uses the Mail Server step's server. */
export function mailServerImap(state: WebSetupState): { host: string; detail: string } | null {
  if (!mailServerSet(state)) return null;
  const { mail } = state;
  if (mail.kind === "mailcow")
    return { host: normaliseHost(mail.mailcowHost), detail: "port 993 with TLS" };
  const option = SECURITY_OPTIONS.imap.find((o) => o.value === mail.imapSecurity);
  return {
    host: normaliseHost(mail.imapHost),
    detail: option?.security === "starttls" ? "port 143 with STARTTLS" : "port 993 with TLS",
  };
}

export function providerLabel(p: ProviderDraft): string {
  return p.name.trim() || "New Provider";
}

export function validateProvider(p: ProviderDraft, all: readonly ProviderDraft[]): FieldErrors {
  const errors: FieldErrors = {};
  const name = p.name.trim();
  if (!name) errors[FIELD.providerName(p.key)] = "Enter a button name.";
  else if (charCount(name) > 64) errors[FIELD.providerName(p.key)] = "Use at most 64 characters.";
  else if (all.some((o) => o.key !== p.key && o.name.trim() && slugify(o.name) === slugify(name)))
    errors[FIELD.providerName(p.key)] =
      "Another provider already uses this name. Each needs its own redirect URL.";
  if (!PRESETS[p.preset].fixedIssuer) {
    if (!p.issuer.trim()) errors[FIELD.providerIssuer(p.key)] = "Enter the issuer URL.";
    else if (!isHttps(p.issuer))
      errors[FIELD.providerIssuer(p.key)] = "Enter an address starting with https://.";
  }
  if (!p.clientId.trim()) errors[FIELD.providerClientId(p.key)] = "Enter the client ID.";
  if (!p.clientSecret.trim())
    errors[FIELD.providerSecret(p.key)] = "Paste the client secret from your provider.";
  if (!splitList(p.scopes).includes("openid"))
    errors[FIELD.providerScopes(p.key)] = "The scopes must include openid.";
  return errors;
}

export function validateMethods(state: WebSetupState): FieldErrors {
  let errors: FieldErrors = {};
  if (state.mailbox.on) {
    if (state.mailbox.hostMode === "same" && !mailServerSet(state))
      errors[FIELD.mailboxSame] =
        "No mail server is set. Set one on the Mail Server step, choose A Different Server, or turn Mailbox Login off.";
    if (state.mailbox.hostMode === "other" && !normaliseHost(state.mailbox.otherHost))
      errors[FIELD.mailboxHost] = "Enter the IMAP host name for Mailbox Login.";
  }
  if (state.sso.on) {
    for (const p of state.sso.providers)
      errors = { ...errors, ...validateProvider(p, state.sso.providers) };
  }
  return errors;
}

export function validateStep(step: WebStepId, state: WebSetupState): FieldErrors {
  switch (step) {
    case "welcome":
      return validateWelcome(state);
    case "admin":
      return validateAdmin(state);
    case "mail":
      return state.mail.skipped ? {} : validateMail(state);
    case "methods":
      return validateMethods(state);
    case "review":
      return {};
  }
}

// ---------------------------------------------------------------- review

export interface Problem {
  message: string;
  /** The step that fixes it. */
  step: WebStepId;
}

/** Everything that keeps Finish Setup disabled, in step order. */
export function reviewProblems(state: WebSetupState): Problem[] {
  const problems: Problem[] = [];
  if (!state.codeVerified)
    problems.push({ message: "Setup Code is not entered.", step: "welcome" });

  const admin = validateAdmin(state);
  if (admin[FIELD.adminName] ?? admin[FIELD.adminEmail])
    problems.push({
      message: "Administrator name or email address is missing or not valid.",
      step: "admin",
    });
  if (admin[FIELD.adminPassword] ?? admin[FIELD.adminConfirm])
    problems.push({
      message: "Administrator password is missing, shorter than 12 characters, or not confirmed.",
      step: "admin",
    });

  if (!state.mail.skipped && Object.keys(validateMail(state)).length > 0)
    problems.push({ message: "Mail server settings are not complete.", step: "mail" });

  if (state.mailbox.on) {
    if (state.mailbox.hostMode === "same" && !mailServerSet(state))
      problems.push({
        message:
          "Mailbox Login needs a mail server. Set one in step 3, or choose a different server in step 4.",
        step: "mail",
      });
    if (state.mailbox.hostMode === "other" && !normaliseHost(state.mailbox.otherHost))
      problems.push({
        message: "IMAP host for Mailbox Login is not entered.",
        step: "methods",
      });
  }
  if (state.sso.on) {
    for (const p of state.sso.providers) {
      const errors = validateProvider(p, state.sso.providers);
      const label = providerLabel(p);
      if (!p.name.trim())
        problems.push({
          message: "A single sign-on provider has no button name.",
          step: "methods",
        });
      else if (errors[FIELD.providerName(p.key)])
        problems.push({
          message: `Button name for ${label} is too long or used twice; each provider needs its own name.`,
          step: "methods",
        });
      if (errors[FIELD.providerIssuer(p.key)])
        problems.push({
          message: `Issuer URL for ${label} is empty or not valid.`,
          step: "methods",
        });
      if (errors[FIELD.providerClientId(p.key)])
        problems.push({ message: `Client ID for ${label} is empty.`, step: "methods" });
      if (errors[FIELD.providerSecret(p.key)])
        problems.push({ message: `Client secret for ${label} is empty.`, step: "methods" });
      if (errors[FIELD.providerScopes(p.key)])
        problems.push({ message: `Scopes for ${label} do not include openid.`, step: "methods" });
    }
  }
  if (methodsOn(state) === 0)
    problems.push({ message: "Turn on at least one sign-in method.", step: "methods" });
  return problems;
}

// ---------------------------------------------------------------- server field errors

/** A field error from the server, placed on the wizard. */
export interface ServerProblem {
  step: WebStepId;
  /** The field's element id, or null when no single field shows it. */
  field: string | null;
  message: string;
}

const PROVIDER_FIELDS: Record<string, (key: number) => string> = {
  buttonName: FIELD.providerName,
  issuer: FIELD.providerIssuer,
  clientId: FIELD.providerClientId,
  clientSecret: FIELD.providerSecret,
  scopes: FIELD.providerScopes,
  emailClaim: FIELD.providerClaim,
  adminGroup: FIELD.providerAdmins,
};

/** Fixed request paths (and path prefixes) → step and field id. Most specific first. */
const PATHS: readonly [RegExp, WebStepId, string | null][] = [
  [/^general\b/, "welcome", FIELD.language],
  [/^administrator\.name$/, "admin", FIELD.adminName],
  [/^administrator\.email$/, "admin", FIELD.adminEmail],
  [/^administrator\.password$/, "admin", FIELD.adminPassword],
  [/^administrator\b/, "admin", null],
  [/^mailServer\.host$/, "mail", FIELD.mailcowHost],
  [/^mailServer\.apiKey$/, "mail", FIELD.mailcowKey],
  [/^mailServer\.imap\b/, "mail", FIELD.otherImap],
  [/^mailServer\.smtp\b/, "mail", FIELD.otherSmtp],
  [/^mailServer\.sieveHost$/, "mail", FIELD.otherSieve],
  [/^mailServer\.davUrl$/, "mail", FIELD.otherDav],
  [/^mailServer\b/, "mail", null],
  [/^signInMethods\.localAccounts\.selfRegistrationDomains\b/, "methods", FIELD.selfRegDomains],
  [/^signInMethods\.mailboxLogin\.server$/, "methods", FIELD.mailboxSame],
  [/^signInMethods\.mailboxLogin\.customImap\b/, "methods", FIELD.mailboxHost],
  [/^signInMethods\.mailboxLogin\.allowedDomains\b/, "methods", FIELD.domainInput],
  [/^signInMethods\b/, "methods", null],
];

/**
 * Places the server's field errors (`fields` of a 422 from `POST /setup/complete`) on
 * the step and field that fix them. `state` must be the state the request was built from,
 * so `providers[i]` refers to the i-th provider on the page.
 */
export function serverProblems(state: WebSetupState, fields: FieldProblem[]): ServerProblem[] {
  return fields.map(({ field: path, message }) => {
    const provider = /^signInMethods\.singleSignOn\.providers\[(\d+)\]\.(\w+)/.exec(path);
    if (provider) {
      const draft = state.sso.providers[Number(provider[1])];
      const toId = PROVIDER_FIELDS[provider[2] ?? ""];
      return { step: "methods", field: draft && toId ? toId(draft.key) : null, message };
    }
    const match = PATHS.find(([re]) => re.test(path));
    return match
      ? { step: match[1], field: match[2], message }
      : { step: "review", field: null, message };
  });
}

// ---------------------------------------------------------------- payload and preview

function target(
  host: string,
  value: string,
  options: readonly { value: string; port: number; security: TransportSecurity }[],
): Endpoint {
  const option = options.find((o) => o.value === value) ?? options[0];
  return {
    host: normaliseHost(host),
    port: option?.port ?? 0,
    security: option?.security ?? "tls",
  };
}

const orNull = (value: string): string | null => value.trim() || null;

/**
 * The body of POST /setup/complete (`SetupCompleteRequest`). Call only when
 * `reviewProblems` is empty. A method that is off is sent with `enabled: false` and its
 * default settings, so leftovers in its hidden fields are not validated.
 */
export function buildCompleteRequest(state: WebSetupState, theme: Theme): SetupCompleteRequest {
  const { admin, mail, local, mailbox, sso } = state;
  return {
    general: { language: state.language, theme },
    administrator: {
      name: admin.name.trim(),
      email: admin.email.trim(),
      password: admin.password,
      twoStepAtFirstSignIn: admin.twoStep,
    },
    mailServer: mail.skipped
      ? null
      : mail.kind === "mailcow"
        ? {
            kind: "mailcow",
            host: normaliseHost(mail.mailcowHost),
            apiKey: orNull(mail.apiKey),
            privateNetwork: mail.privateNetwork,
          }
        : {
            kind: "other",
            imap: target(mail.imapHost, mail.imapSecurity, SECURITY_OPTIONS.imap),
            smtp: target(mail.smtpHost, mail.smtpSecurity, SECURITY_OPTIONS.smtp),
            sieveHost: orNull(normaliseHost(mail.sieveHost)),
            davUrl: orNull(mail.davUrl),
            privateNetwork: mail.privateNetwork,
          },
    signInMethods: {
      localAccounts: {
        enabled: local.on,
        selfRegistration: local.on && local.selfRegistration,
        selfRegistrationDomains:
          local.on && local.selfRegistration ? splitList(local.selfRegDomains) : [],
        twoStepPolicy: local.twoStep,
      },
      mailboxLogin: mailbox.on
        ? {
            enabled: true,
            server: mailbox.hostMode === "same" ? "mail_server" : "custom",
            customImap:
              mailbox.hostMode === "same"
                ? null
                : target(mailbox.otherHost, mailbox.otherSecurity, SECURITY_OPTIONS.imap),
            allowedDomains: [...mailbox.domains],
            autoAddMailbox: mailbox.autoAdd,
          }
        : {
            enabled: false,
            server: "mail_server",
            customImap: null,
            allowedDomains: [],
            autoAddMailbox: true,
          },
      singleSignOn: {
        enabled: sso.on,
        providers: sso.on
          ? sso.providers.map((p) => ({
              type: p.preset,
              buttonName: p.name.trim(),
              ...(PRESETS[p.preset].fixedIssuer ? {} : { issuer: p.issuer.trim() }),
              clientId: p.clientId.trim(),
              clientSecret: p.clientSecret.trim(),
              scopes: splitList(p.scopes),
              ...(p.emailClaim.trim() ? { emailClaim: p.emailClaim.trim() } : {}),
              adminGroup: orNull(p.adminGroup),
              newPeople: p.newPeople,
              requireVerifiedEmail: p.requireVerifiedEmail,
            }))
          : [],
      },
    },
  };
}

/**
 * The sign-in page these choices produce, for the live preview. It shows what this
 * version of the server offers: Mailbox Login and single sign-on are saved but not
 * available yet, so they appear as they will on the real page.
 */
export function previewMethods(state: WebSetupState): SignInMethods {
  return {
    local: state.local.on ? "on" : "off",
    mailbox: state.mailbox.on ? "notAvailable" : "off",
    mailboxDomains: state.mailbox.domains,
    sso: state.sso.on
      ? state.sso.providers.map((p) => ({
          id: String(p.key),
          name: providerLabel(p),
          available: false,
        }))
      : [],
  };
}
