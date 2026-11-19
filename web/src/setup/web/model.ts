/**
 * State, validation and the Finish payload of the web server setup wizard.
 *
 * Pure functions only, so every rule is unit-tested without rendering. The state holds
 * secrets (administrator password, client secrets, Mailcow API key, Setup Code); it lives
 * in React state and is never written to storage, URLs or logs.
 */

import type {
  CompleteSetupRequest,
  DetectResult,
  SignInMethods,
  SsoPreset,
  SsoTestResult,
  TransportSecurity,
} from "../../api/types.ts";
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
  preset: SsoPreset;
  name: string;
  issuer: string;
  clientId: string;
  clientSecret: string;
  scopes: string;
  emailClaim: string;
  adminGroup: string;
  newPeople: "automatic" | "invitedOnly";
  requireVerifiedEmail: boolean;
  test: AsyncCheck<SsoTestResult>;
}

export type TwoStepRule = "administrators" | "everyone" | "optional";

export interface WebSetupState {
  setupCode: string;
  /** The server accepted the Setup Code and opened a setup session. */
  codeVerified: boolean;
  language: string;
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
    detect: AsyncCheck<DetectResult>;
    /** The host the last detection was for. */
    detectedHost: string;
    imapHost: string;
    imapSecurity: ImapSecurity;
    smtpHost: string;
    smtpSecurity: SmtpSecurity;
    sieveHost: string;
    davUrl: string;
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
    domains: string[];
    autoAdd: boolean;
  };
  sso: {
    on: boolean;
    expanded: boolean;
    providers: ProviderDraft[];
  };
}

export function newProvider(key: number, preset: SsoPreset = "generic"): ProviderDraft {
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
    newPeople: "automatic",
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
      imapHost: "",
      imapSecurity: "993-tls",
      smtpHost: "",
      smtpSecurity: "465-tls",
      sieveHost: "",
      davUrl: "",
    },
    local: {
      on: true,
      expanded: true,
      selfRegistration: false,
      selfRegDomains: "",
      twoStep: "administrators",
    },
    mailbox: {
      on: true,
      expanded: true,
      hostMode: "same",
      otherHost: "",
      domains: [],
      autoAdd: true,
    },
    sso: { on: true, expanded: true, providers: [newProvider(1, "authentik")] },
  };
}

// ---------------------------------------------------------------- field ids

export const FIELD = {
  setupCode: "setup-code",
  adminName: "admin-name",
  adminEmail: "admin-email",
  adminPassword: "admin-password",
  adminConfirm: "admin-confirm",
  mailcowHost: "mailcow-host",
  otherImap: "other-imap",
  otherSmtp: "other-smtp",
  otherDav: "other-dav",
  mailboxSame: "mailbox-host-same",
  mailboxHost: "mailbox-host",
  domainInput: "domain-input",
  providerName: (key: number) => `provider-${String(key)}-name`,
  providerIssuer: (key: number) => `provider-${String(key)}-issuer`,
  providerClientId: (key: number) => `provider-${String(key)}-client-id`,
  providerSecret: (key: number) => `provider-${String(key)}-secret`,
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

const isHttps = (value: string) => /^https:\/\/\S+$/i.test(value.trim());

/** 0 not entered, 1 too weak, 2 fair, 3 strong (the mockup's rule). */
export function passwordStrength(value: string): 0 | 1 | 2 | 3 {
  if (!value) return 0;
  const classes = [/[a-z]/, /[A-Z]/, /[0-9]/, /[^A-Za-z0-9]/].filter((r) => r.test(value)).length;
  if ((value.length >= 16 && classes >= 2) || (value.length >= 12 && classes >= 4)) return 3;
  if (value.length >= 12 && classes >= 2) return 2;
  return 1;
}

export const MIN_PASSWORD = 12;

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
  if (!name.trim()) errors[FIELD.adminName] = "Enter the administrator's full name.";
  if (!email.trim()) errors[FIELD.adminEmail] = "Enter the administrator's email address.";
  else if (!isEmail(email))
    errors[FIELD.adminEmail] = "Enter a full email address, such as name@example.com.";
  if (!password) errors[FIELD.adminPassword] = "Enter a password.";
  else if (password.length < MIN_PASSWORD)
    errors[FIELD.adminPassword] = "Use at least 12 characters.";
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
          message: `Two providers are named ${label}; each needs its own name.`,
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
    }
  }
  if (methodsOn(state) === 0)
    problems.push({ message: "Turn on at least one sign-in method.", step: "methods" });
  return problems;
}

// ---------------------------------------------------------------- payload and preview

function target(
  host: string,
  value: string,
  options: readonly { value: string; port: number; security: TransportSecurity }[],
) {
  const option = options.find((o) => o.value === value) ?? options[0];
  return {
    host: normaliseHost(host),
    port: option?.port ?? 0,
    security: option?.security ?? "tls",
  };
}

const orNull = (value: string): string | null => value.trim() || null;

/** The body of POST /setup/complete. Call only when `reviewProblems` is empty. */
export function buildCompleteRequest(state: WebSetupState): CompleteSetupRequest {
  const { admin, mail, local, mailbox, sso } = state;
  return {
    administrator: {
      name: admin.name.trim(),
      email: admin.email.trim(),
      password: admin.password,
      setUpTwoStepAtFirstSignIn: admin.twoStep,
    },
    mailServer: mail.skipped
      ? null
      : mail.kind === "mailcow"
        ? { kind: "mailcow", host: normaliseHost(mail.mailcowHost), apiKey: orNull(mail.apiKey) }
        : {
            kind: "other",
            imap: target(mail.imapHost, mail.imapSecurity, SECURITY_OPTIONS.imap),
            smtp: target(mail.smtpHost, mail.smtpSecurity, SECURITY_OPTIONS.smtp),
            sieveHost: orNull(normaliseHost(mail.sieveHost)),
            davUrl: orNull(mail.davUrl),
          },
    signIn: {
      local: local.on
        ? {
            selfRegistration: {
              allowed: local.selfRegistration,
              domains: local.selfRegistration ? splitList(local.selfRegDomains) : [],
            },
            requireTwoStep: local.twoStep,
          }
        : null,
      mailbox: mailbox.on
        ? {
            server:
              mailbox.hostMode === "same"
                ? { source: "mailServer" }
                : { source: "other", host: normaliseHost(mailbox.otherHost) },
            domains: [...mailbox.domains],
            addMailboxOnFirstSignIn: mailbox.autoAdd,
          }
        : null,
      sso: sso.on
        ? {
            providers: sso.providers.map((p) => ({
              preset: p.preset,
              name: p.name.trim(),
              slug: slugify(p.name),
              issuer: PRESETS[p.preset].fixedIssuer ?? p.issuer.trim(),
              clientId: p.clientId.trim(),
              clientSecret: p.clientSecret.trim(),
              scopes: splitList(p.scopes),
              emailClaim: p.emailClaim.trim(),
              adminGroup: orNull(p.adminGroup),
              newPeople: p.newPeople,
              requireVerifiedEmail: p.requireVerifiedEmail,
            })),
          }
        : null,
    },
  };
}

/** The sign-in page these choices produce, for the live preview. */
export function previewMethods(state: WebSetupState): SignInMethods {
  return {
    local: state.local.on ? "on" : "off",
    mailbox: state.mailbox.on ? "on" : "off",
    mailboxDomains: state.mailbox.domains,
    sso: state.sso.on
      ? state.sso.providers.map((p) => ({
          id: String(p.key),
          name: providerLabel(p),
          available: true,
        }))
      : [],
  };
}
