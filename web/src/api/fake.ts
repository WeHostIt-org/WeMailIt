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

import { sniffPictureType } from "../mail/pictures.ts";
import { matches, parseSearch, searchProblem } from "../mail/searchText.ts";
import { charCount } from "../setup/web/model.ts";
import { slugify } from "../setup/web/presets.ts";
import { FakeCalendar, fakeInvitationMail } from "./fakeCalendar.ts";
import { FakeContacts } from "./fakeContacts.ts";
import { FakeSignatures } from "./fakeSignatures.ts";
import { FakeMailcow, type MailcowCaller } from "./fakeMailcow.ts";
import { FakeSharedMailboxes } from "./fakeSharedMailboxes.ts";
import type { MailcowClient } from "./mailcow.ts";
import { FakeLinks } from "./fakeLinks.ts";
import { FakeSsoMail } from "./fakeSsoMail.ts";
import { FakePasswordLinks, type PasswordLinkCaller } from "./fakePasswordLinks.ts";
import type { PasswordLinksClient } from "./passwordLinks.ts";
import { FakePeople, type HostPerson, type PeopleCaller, type PeopleHost } from "./fakePeople.ts";
import type { PeopleClient } from "./peopleTypes.ts";
import { FAKE_MAX_KEYS, FakePasskeys, type FakeKey } from "./fakePasskeys.ts";
import type { KeyUse, PasskeysClient } from "./passkeyTypes.ts";
import type { AssertionJSON, RegistrationJSON } from "../passkeys/wire.ts";
import type { ProviderResult } from "../twostep/providerWindow.ts";
import { createHttpClients, PASSIVE_HEADER } from "./http.ts";
import { base32Encode, sha1, totpAt, totpStep } from "./totp.ts";
import type {
  AccountClient,
  AdminClient,
  DraftSentWire,
  ApiClients,
  AuthClient,
  DetectFinding,
  DetectOutcome,
  FieldProblem,
  FilterLimitsWire,
  FilterRuleWire,
  FiltersStatus,
  MadeElsewhereWire,
  MailClient,
  MailLimits,
  MailSettingsLookup,
  MailAccess,
  NewPeoplePolicy,
  SecondStep,
  SessionMethod,
  SetupClient,
  SetupCompleteRequest,
  SignsInWith,
  SsoProviderType,
  SsoTestOutcome,
  SsoTestRequest,
  SyncChoice,
  SyncProblemWire,
  TwoStepClient,
  ConfirmKind,
  TwoStepPolicy,
  ForeignVacationWire,
  VacationInputWire,
  VacationLimitsWire,
  VacationReplyWire,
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

/** A person who signs in with single sign-on, for the people list. */
export const FAKE_SSO_PERSON = {
  name: "Single Sign-On Person",
  email: "sso@example.test",
  password: "",
} as const;

/** A mailbox the fake "mail server" accepts for Mailbox Login. */
export const FAKE_MAILBOX = {
  name: "Mailbox Person",
  email: "mailbox@example.test",
  password: "fake-mailbox-password",
} as const;

export type FakeStart = "setupRequired" | "signedOut" | "signedIn" | "unreachable";

/** See `FakeServer.nextDraftSaves`. */
export type FakeDraftTrouble =
  "full" | "busy" | "throttled" | "unavailable" | "refused" | "network";

/** Drafts over this size are saved at most every `BIG_DRAFT_SECONDS` (the engine's rule). */
const BIG_DRAFT_BYTES = 5 * 1024 * 1024;
const BIG_DRAFT_SECONDS = 120;
/** Saves the person asked for of such a draft: at most one every this many seconds. */
const MANUAL_BIG_DRAFT_SECONDS = 10;
/** The `mail_drafts` limit: requests per person per window. */
const DRAFT_REQUESTS = 120;
const DRAFT_WINDOW_SECONDS = 600;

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
  maxActionMessages: 1000,
  maxPictureBytes: 10 * MIB,
  maxPictures: 50,
};

/** The real server's default attachment download limit (`WEMAILIT_MAIL_MAX_ATTACHMENT_MB`). */
export const FAKE_MAX_DOWNLOAD_BYTES = 40 * MIB;

/**
 * See `FakeServer.nextDownloads`. `too_large`: the administrator's limit is lower than the
 * page knows (Save All's ZIP answers 413 whatever the sizes).
 */
export type FakeDownloadTrouble = "busy" | "unavailable" | "too_large";

/**
 * See `FakeServer.nextFilterSaves`: what the next filter saves meet. The outcomes are the
 * server's `FiltersSaveResult` outcomes (nothing saved; `over_quota` is `not_accepted`
 * over the server's limits); `warnings` saves with a warning; `invalid` is `422
 * validation_failed` on the first rule's first condition; `failed` and `timeout` are
 * `502`/`504 filter_service_failed`; `busy` `429 mail_busy`; `throttled` `429
 * rate_limited`; `noStoredPassword` `422 mail_authentication_failed`.
 */
export type FakeFilterSaveTrouble =
  | "changed_elsewhere"
  | "not_accepted"
  | "over_quota"
  | "no_space"
  | "missing_extensions"
  | "name_taken"
  | "unavailable"
  | "sign_in_refused"
  | "warnings"
  | "invalid"
  | "failed"
  | "timeout"
  | "busy"
  | "throttled"
  | "noStoredPassword";

/**
 * See `FakeServer.nextVacationReads`: what the next vacation reply reads meet, as the
 * server answers them: `throttled` is `429 rate_limited` (the reads' own window,
 * `mail_vacation_read`, with `Retry-After`), `busy` `429 mail_busy`, `failed` and `timeout`
 * `502`/`504 filter_service_failed`.
 */
export type FakeVacationReadTrouble = "throttled" | "busy" | "failed" | "timeout";

/** Filter limits as the real server's (wemailit-core `filters`). */
export const FAKE_FILTER_LIMITS: FilterLimitsWire = {
  maxRules: 500,
  maxNameChars: 100,
  maxValueBytes: 1000,
  maxHeaderNameBytes: 100,
  maxFolderBytes: 1000,
  maxAddressBytes: 254,
};

/** Vacation reply limits as the real server's (wemailit-core `sieve::vacation`). */
export const FAKE_VACATION_LIMITS: VacationLimitsWire = {
  maxSubjectChars: 150,
  maxMessageChars: 4000,
  minDays: 1,
  maxDays: 30,
  defaultDays: 7,
};

/** Time zones the fake knows (the real server knows every IANA zone). */
const FAKE_ZONES = new Set([
  "UTC",
  "Europe/Berlin",
  "Europe/London",
  "America/New_York",
  "Asia/Kolkata",
]);

/** Whether `day` is a `YYYY-MM-DD` day of the calendar, years 1000 to 9999 (the server's). */
function isCalendarDay(day: string): boolean {
  if (!/^[1-9][0-9]{3}-[0-9]{2}-[0-9]{2}$/.test(day)) return false;
  const d = new Date(`${day}T00:00:00Z`);
  return !Number.isNaN(d.getTime()) && d.toISOString().slice(0, 10) === day;
}

/** A control character as Rust's `char::is_control`: C0, DEL and C1. */
function isControl(c: number): boolean {
  return c < 32 || (c >= 127 && c <= 159);
}

/** White space as Rust's `char::is_whitespace` (not U+FEFF, which `String.trim` drops). */
const RUST_WHITE_SPACE = new Set([
  0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x20, 0x85, 0xa0, 0x1680, 0x2000, 0x2001, 0x2002, 0x2003, 0x2004,
  0x2005, 0x2006, 0x2007, 0x2008, 0x2009, 0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000,
]);

/** The longest version and time zone name the server reads (`MAX_VERSION_CHARS`, `MAX_ZONE_CHARS`). */
const MAX_VACATION_VERSION_CHARS = 128;
const MAX_VACATION_ZONE_CHARS = 64;

/** The server's answer to a zone it cannot use. */
const UNKNOWN_ZONE = "Choose a time zone WeMailIt knows, such as Europe/Berlin.";

/** What `vacationCheck` found: the field problems, and the days that are kept. */
interface VacationVerdict {
  problems: FieldProblem[];
  /** The days and their zone as saved; null: no days (none asked, or dropped while off). */
  dates: { startDate: string; endDate: string; timeZone: string } | null;
}

/**
 * The sizes the server checks before the fields (`check_sizes` in the server's
 * `api/vacation.rs`): one problem at most.
 */
function vacationSizeProblem(
  version: string,
  zone: string | null,
  addresses: readonly string[],
): FieldProblem | null {
  if (version === "" || charCount(version) > MAX_VACATION_VERSION_CHARS)
    return {
      field: "version",
      code: "invalid",
      message: "Load the vacation reply again, then save.",
    };
  if (zone !== null && charCount(zone) > MAX_VACATION_ZONE_CHARS)
    return { field: "timeZone", code: "unknown_zone", message: UNKNOWN_ZONE };
  if (addresses.length > 20)
    return {
      field: "vacation.addresses",
      code: "too_many_addresses",
      message: "Answer for at most 20 addresses.",
    };
  return null;
}

/**
 * The vacation reply's field problems, exactly as wemailit-core `sieve::vacation::prepare`
 * (`api/vacation-validation-vectors.json` holds the server's answers; `fakeVacation.test.ts`
 * checks the fake against them): the same paths, codes and texts, every problem, in field
 * order (subject, message, days, the days of the calendar, zone, addresses). The days are
 * checked only while on: off, days that cannot be used are dropped and days in the wrong
 * order kept. `zone` is the request's, else the stored reply's. Never holds a submitted
 * value.
 */
function vacationCheck(v: VacationInputWire, zone: string | null, main: string): VacationVerdict {
  const problems: FieldProblem[] = [];
  const add = (field: string, code: string, message: string): void => {
    problems.push({ field, code, message });
  };
  // A control character: anything but a line break in the message.
  const control = (text: string, lineBreaks: boolean): boolean => {
    for (let i = 0; i < text.length; i++) {
      const c = text.charCodeAt(i);
      if (lineBreaks && c === 10) continue;
      if (isControl(c)) return true;
    }
    return false;
  };
  // Every white space character is one UTF-16 unit.
  const blank = (text: string): boolean => {
    for (let i = 0; i < text.length; i++)
      if (!RUST_WHITE_SPACE.has(text.charCodeAt(i))) return false;
    return true;
  };
  const message = v.message.replace(/\r\n/g, "\n");
  if (control(v.subject, false))
    add(
      "vacation.subject",
      "control_character",
      "Line breaks, tabs and other control characters are not allowed in the subject.",
    );
  else if (charCount(v.subject) > FAKE_VACATION_LIMITS.maxSubjectChars)
    add("vacation.subject", "too_long", "Keep the subject to 150 characters or fewer.");
  else if (v.enabled && blank(v.subject))
    add("vacation.subject", "empty_subject", "Write a subject for the reply.");
  if (control(message, true))
    add(
      "vacation.message",
      "control_character",
      "Tabs and other control characters are not allowed in the message; line breaks are fine.",
    );
  else if (charCount(message) > FAKE_VACATION_LIMITS.maxMessageChars)
    add("vacation.message", "too_long", "Keep the message to 4,000 characters or fewer.");
  else if (v.enabled && blank(message))
    add(
      "vacation.message",
      "empty_message",
      "Write the message people get. An empty reply is never sent.",
    );
  if (v.days < FAKE_VACATION_LIMITS.minDays || v.days > FAKE_VACATION_LIMITS.maxDays)
    add("vacation.days", "bad_days", "Choose a whole number of days from 1 to 30.");
  let dates: VacationVerdict["dates"] = null;
  const first = v.startDate === null || blank(v.startDate) ? null : v.startDate;
  const last = v.endDate === null || blank(v.endDate) ? null : v.endDate;
  if (first === null && last !== null) {
    if (v.enabled)
      add(
        "vacation.startDate",
        "no_day",
        "Choose the first day, or untick Only Between These Dates.",
      );
  } else if (first !== null && last === null) {
    if (v.enabled)
      add("vacation.endDate", "no_day", "Choose the last day, or untick Only Between These Dates.");
  } else if (first !== null && last !== null) {
    const found: FieldProblem[] = [];
    const firstOk = isCalendarDay(first);
    const lastOk = isCalendarDay(last);
    const bad = (field: string): void => {
      found.push({ field, code: "bad_date", message: "This is not a day WeMailIt can use." });
    };
    if (!firstOk) bad("vacation.startDate");
    if (!lastOk) bad("vacation.endDate");
    else if (firstOk && v.enabled && last < first)
      found.push({
        field: "vacation.endDate",
        code: "last_before_first",
        message: "The last day is before the first day.",
      });
    const known = zone !== null && FAKE_ZONES.has(zone);
    if (!known) found.push({ field: "timeZone", code: "unknown_zone", message: UNKNOWN_ZONE });
    if (found.length === 0 && zone !== null)
      dates = { startDate: first, endDate: last, timeZone: zone };
    // Off: days that cannot be used are dropped, not refused.
    else if (v.enabled) problems.push(...found);
  }
  const others = v.addresses.filter((a) => a.trim().toLowerCase() !== main.toLowerCase());
  if (others.length > 0)
    add(
      "vacation.addresses",
      "unknown_address",
      "WeMailIt only answers for this account's own addresses.",
    );
  return { problems, dates };
}

/** The fake mailbox's rules at the start (fictional). */
export const FAKE_FILTER_RULES: readonly FilterRuleWire[] = [
  {
    id: "rnews",
    name: "Newsletters",
    enabled: true,
    match: "any",
    conditions: [
      { field: "header", header: "List-Id", op: "contains", value: "news.example.test" },
      { field: "from", op: "ends_with", value: "@news.example.test" },
    ],
    actions: [{ action: "move_to", folder: "Archive" }, { action: "mark_read" }],
    stop: true,
  },
  {
    id: "rlarge",
    name: "Large Files",
    enabled: false,
    match: "all",
    conditions: [{ field: "size", op: "larger_than", amount: 10, unit: "mb" }],
    actions: [{ action: "flag" }],
    stop: false,
  },
];

/** See `FakeServer.nextActions`. */
export type FakeActionTrouble =
  "refused" | "busy" | "unavailable" | "partial" | "cut" | "copied" | "marked" | "mixed";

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
  /** Answer Detect Settings as if another detection were still running (429). */
  detectBusy?: boolean;
  /** What Test Connection finds. Defaults to "connected". */
  ssoTest?: SsoTestOutcome;
  /**
   * false: Mailbox Login is on but this server cannot do it (no IMAP server is set), so it
   * reports `available: false`. Defaults to true.
   */
  mailboxAvailable?: boolean;
  /**
   * false: single sign-on providers are on but cannot be used (no public URL or client
   * secret on the server), so they report `available: false`. Defaults to true.
   */
  ssoAvailable?: boolean;
  /** Two-step verification; by default optional and off for everyone (as test fixtures). */
  twoStep?: FakeTwoStep;
  /** The people of the Single Sign-On page (Administration); by default one, linked. */
  singleSignOn?: FakeSingleSignOn;
  /**
   * The clock in Unix seconds. Defaults to a fixed fake time that tests move forward;
   * development passes the real clock so codes from a real authenticator app work.
   */
  clock?: () => number;
  /**
   * true: `mail.htmlUrl` gives the real server's address of the frame document, as
   * the HTTP client does (tests check the frame; nothing loads it). By default null: no
   * server serves frame documents to the fake, so the reading pane shows the text.
   */
  htmlFrames?: boolean;
  /**
   * Administration · Mailcow: by default not set up. `readWrite` saves a read-write key
   * with changes on, `changesOff` a read-write key with changes off, `readOnly` a
   * read-only key, `keyRefused` a key Mailcow stopped accepting.
   */
  mailcow?: "notSetUp" | "readWrite" | "changesOff" | "readOnly" | "keyRefused";
  /**
   * Passkeys and security keys: `available` false is a server without an https public
   * address; `signIn` and `secondStep` are the administrator's two switches (default on).
   * Keys are added with `FakeServer.seedPasskey` (tests) or through the screens.
   */
  passkeys?: { available?: boolean; signIn?: boolean; secondStep?: boolean };
}

export interface FakeTwoStep {
  policy?: TwoStepPolicy;
  askAfterMailboxLogin?: boolean;
  allowTrustedBrowsers?: boolean;
  /** The update made it optional (`madeOptionalByUpdate`). */
  madeOptionalByUpdate?: boolean;
  /** Emails with two-step verification already on (their keys: `FakeServer.codeFor`). */
  enabledFor?: string[];
  /** How many unused recovery codes those people have (default 10). */
  recoveryCodesLeft?: number;
}

export interface FakeSingleSignOn {
  /**
   * `linked`: everyone who signs in with single sign-on is linked (one person). `mixed`:
   * the issuer changed a while ago; two people were re-linked, one may re-link, three are
   * not linked (one an administrator). `after`: the issuer changed just now; nobody is
   * linked. `everyone`: the six extra people, all linked. The extra people are fictional
   * (example.test).
   */
  people?: "linked" | "mixed" | "after" | "everyone";
  /** The server setting "Allow Administrators" (default off). */
  allowAdministrators?: boolean;
  /** Who gets in at the first provider (default `create_automatically`). */
  newPeople?: NewPeoplePolicy;
  /** How many fictional people were added and have not signed in yet (default 0). */
  invitations?: number;
}

/** The first provider's settings that Change Provider edits. */
interface FakeSsoProvider {
  type: SsoProviderType;
  issuer: string;
  clientId: string;
  scopes: string[];
  emailClaim: string;
  adminGroup: string | null;
  usersGroup: string | null;
  newPeople: NewPeoplePolicy;
  requireVerifiedEmail: boolean;
  privateNetwork: boolean;
  mailAccess: MailAccess;
}

/** A person added for the first provider who has not signed in yet. */
interface FakeSsoInvitation {
  id: string;
  name: string;
  email: string;
  createdAt: number;
  createdBy: string;
  expiresAt: number;
}

/** Fictional people who were added and have not signed in yet. */
const FAKE_SSO_INVITED: { name: string; email: string }[] = [
  { name: "Robin Patel", email: "robin.patel@example.test" },
  { name: "Sam Okafor", email: "sam.okafor@example.test" },
];

/** A person's link to the fake's single sign-on provider. */
interface FakeSsoLink {
  status: "linked" | "not_linked" | "relink_allowed";
  linkedAt: number | null;
  relinked: boolean;
  unlinkedAt: number | null;
  relinkCancelledAt: number | null;
  relinkCancelledBy: string | null;
  relinkAllowedAt: number | null;
  relinkAllowedBy: string | null;
  relinkExpiresAt: number | null;
  lastSignInAt: number | null;
}

/** Fictional people for the Single Sign-On page states (`FakeSingleSignOn.people`). */
const FAKE_SSO_PEOPLE: { id: string; name: string; email: string; admin?: boolean }[] = [
  { id: "u-lc", name: "Lee Chen", email: "lee.chen@example.test" },
  { id: "u-mh", name: "Morgan Hale", email: "morgan.hale@example.test" },
  { id: "u-pn", name: "Priya Nair", email: "priya.nair@example.test" },
  { id: "u-jr", name: "Jamie Ross", email: "jamie.ross@example.test" },
  { id: "u-am", name: "Alex Moreno", email: "alex.moreno@example.test" },
  { id: "u-cf", name: "Casey Ford", email: "casey.ford@example.test", admin: true },
];

const RELINK_DAYS = 7;
const DAY = 86_400;

/**
 * "Ten minutes ago", but never before today's local midnight: the pages say
 * "today" for the same calendar day, so sample data dated just now must not
 * become yesterday in the first minutes of a day.
 */
function earlierToday(now: number): number {
  const midnight = new Date(now * 1000);
  midnight.setHours(0, 0, 0, 0);
  return Math.max(now - 600, Math.floor(midnight.getTime() / 1000));
}
export const FAKE_SSO_PROVIDER_ID = "p-example-sso";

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
const LOGIN = { free: 5, base: 30, max: 900 };
const RECOVERY = { free: 3, base: 60, max: 900 };
/** Wrong codes and recovery codes together, per account (the contract's rules). */
const CODES = { free: 5, base: 30, max: 900 };
const STANDARD_LIFETIME = 7 * 24 * 3600;
const RECOVERY_LIFETIME = 3600;
const PENDING_LIFETIME = 300;
const SET_UP_LIFETIME = 900;
const PROOF_LIFETIME = 8 * 3600;
/** How long a typed code allows changing the authenticator app and recovery codes. */
const CODE_PROOF_LIFETIME = 300;
const TRUSTED_LIFETIME = 30 * 24 * 3600;
const RECOVERY_CODE_COUNT = 10;
const CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

interface TwoStepState {
  /** The active setup key (base32); null while off. */
  secret: string | null;
  /** A key handed out by a set-up that is not confirmed yet. */
  setupSecret: string | null;
  enabledAt: number | null;
  lastUsedAt: number | null;
  /** The last accepted time step: a code of this step or older is "already used". */
  lastStep: number;
  /** Unused recovery codes, normalised (10 characters, no dash). */
  recoveryCodes: string[];
  resetAt: number | null;
  resetBy: string | null;
  /**
   * Turned on by a key (passkeys D9): on as a stored fact without an app. Two-step
   * verification is on when this is true or `secret` is set.
   */
  keysOn: boolean;
}

interface Account {
  id: string;
  name: string;
  email: string;
  password: string;
  role: "administrator" | "user";
  signsInWith: SignsInWith;
  /** Chose "Set Up Two-Step Verification At First Sign-In" during setup. */
  twoStepAtFirstSignIn: boolean;
  passwordChangedAt: number | null;
  twoStep: TwoStepState;
  /** Blocked by an administrator (Block Person): every sign-in is refused. */
  blocked?: boolean;
  /** Stopped by a password link (Reset WeMailIt Password): the password signs nobody in. */
  passwordStoppedAt?: number | null;
}

interface Session {
  /** Public id (the cookie value is the map key, never shown). */
  id: string;
  email: string;
  kind: "standard" | "recovery";
  method: SessionMethod;
  secondStep: SecondStep;
  label: string;
  clientIp: string | null;
  createdAt: number;
  lastSeenAt: number;
  /** "Confirm It Is You" proof, bound to this session. */
  confirmedUntil: number;
  /** The same by a typed code, for the authenticator app and recovery codes. */
  codeConfirmedUntil?: number;
  /** Signed in with this passkey (its public id). */
  passkeyId?: string | null;
  /** This key was the second step (its public id). */
  keyStepId?: string | null;
  /** The password change opened this session: its key review is allowed until then (D28). */
  reviewUntil?: number;
}

interface Pending {
  email: string;
  method: SessionMethod;
  kind: "standard" | "recovery";
  stage: "code" | "set_up" | "codes";
  requiredFor: "administrators" | "everyone" | "you" | null;
  codesReason: "set_up" | "none_left" | null;
  expiresAt: number;
  /** The first step was this passkey. */
  passkeyId?: string | null;
  /** A key passed (or was added as) the second step. */
  keyId?: string | null;
  /** The session's second step when stage `codes` finishes, when not the usual one. */
  second?: SecondStep;
}

interface Trusted {
  id: string;
  email: string;
  label: string;
  createdAt: number;
  expiresAt: number;
  lastUsedAt: number | null;
}

const THIS_BROWSER = "Firefox On Windows";
const THIS_IP = "203.0.113.24";

function freshTwoStep(): TwoStepState {
  return {
    secret: null,
    setupSecret: null,
    enabledAt: null,
    lastUsedAt: null,
    lastStep: -1,
    recoveryCodes: [],
    resetAt: null,
    resetBy: null,
    keysOn: false,
  };
}

/** Two-step verification is on: an app, or turned on by a key (D9). */
function isOn(a: Account): boolean {
  return a.twoStep.secret !== null || a.twoStep.keysOn;
}

/** "abcde12345" → "ABCDE-12345"; anything else unchanged. */
export function formatRecoveryCode(normalised: string): string {
  return normalised.length === 10 ? `${normalised.slice(0, 5)}-${normalised.slice(5)}` : normalised;
}

const normaliseRecoveryCode = (code: string) => code.replace(/[\s-]/g, "").toUpperCase();

/** One request and its answer, as seen on the wire. */
export interface Exchange {
  method: string;
  /** Path below /api/v1. */
  path: string;
  request: unknown;
  status: number;
  response: unknown;
  /** Sent with `X-Passive-Request: 1`: a read the window made by itself. */
  byItself: boolean;
}

/** `file`: a binary answer (a download) instead of a JSON `body`. */
type Answer = {
  status: number;
  body?: unknown;
  headers?: Record<string, string>;
  file?: Uint8Array<ArrayBuffer>;
};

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

/** Settings → Mail's choices and their own minutes, in the server's order. */
const SYNC_CHOICE_MINUTES: readonly (readonly [SyncChoice, number | null])[] = [
  ["every5", 5],
  ["every15", 15],
  ["every30", 30],
  ["manual", null],
];

const normaliseCode = (code: string) => code.replace(/[\s-]/g, "").toUpperCase();
/** Twelve characters from the setup code alphabet (src/setup_code.rs). */
const isWellFormedCode = (code: string) => /^[A-HJ-NP-Z2-9]{12}$/.test(normaliseCode(code));
const normaliseEmail = (email: string) => email.trim().toLowerCase();
const isEmail = (email: string) => /^[^@\s]+@[^@\s]+\.[^@\s.]+$/.test(email.trim());
const isHost = (host: string) => /^(?!-)[a-z0-9-]+(\.[a-z0-9-]+)*$/i.test(host.trim());
const isHttps = (url: string) => /^https:\/\/[^/\s?#]+/i.test(url.trim());

/**
 * Detections per 15 minutes (src/throttle.rs): per setup session (`setup_detect_session`),
 * per client address (`setup_detect_ip`) and on the whole server (`setup_detect_global`).
 */
const DETECTIONS_PER_SESSION = 10;
const DETECTIONS_PER_ADDRESS = 10;
const DETECTIONS_ON_SERVER = 100;

/** Rust's `Ipv4Addr` parser: four decimal numbers up to 255, no leading zeros. */
function parseV4(v: string): number[] | null {
  const parts = v.split(".");
  if (parts.length !== 4 || !parts.every((p) => /^(0|[1-9]\d{0,2})$/.test(p))) return null;
  const n = parts.map(Number);
  return n.every((x) => x <= 255) ? n : null;
}

/** Rust's `Ipv6Addr` parser: eight 16-bit groups, `::` for one or more zero groups. */
function parseV6(v: string): number[] | null {
  const halves = v.split("::");
  if (halves.length > 2) return null;
  const groups = (s: string, last: boolean): number[] | null => {
    if (s === "") return [];
    const parts = s.split(":");
    const out: number[] = [];
    for (const [i, p] of parts.entries()) {
      if (last && i === parts.length - 1 && p.includes(".")) {
        const v4 = parseV4(p);
        if (!v4) return null;
        const [a = 0, b = 0, c = 0, d = 0] = v4;
        out.push(a * 256 + b, c * 256 + d);
      } else if (/^[0-9a-f]{1,4}$/.test(p)) out.push(parseInt(p, 16));
      else return null;
    }
    return out;
  };
  const head = groups(halves[0] ?? "", halves.length === 1);
  if (!head) return null;
  if (halves.length === 1) return head.length === 8 ? head : null;
  const tail = groups(halves[1] ?? "", true);
  if (!tail || head.length + tail.length > 7) return null;
  return [...head, ...Array<number>(8 - head.length - tail.length).fill(0), ...tail];
}

/**
 * An IP address in Rust's canonical text (`IpAddr::to_canonical`, then `Display`):
 * `::ffff:a.b.c.d` becomes `a.b.c.d`; IPv6 in lower case with the first longest run of
 * two or more zero groups as `::`. Null when `v` is not an IP address.
 */
function canonicalIp(v: string): string | null {
  const v4 = parseV4(v);
  if (v4) return v4.join(".");
  if (!v.includes(":")) return null;
  const g = parseV6(v);
  if (!g) return null;
  if (g.slice(0, 5).every((x) => x === 0) && g[5] === 0xffff) {
    const [hi = 0, lo = 0] = g.slice(6);
    return [hi >> 8, hi & 255, lo >> 8, lo & 255].join(".");
  }
  let best = -1;
  let bestLen = 1;
  for (let i = 0; i < 8;) {
    if (g[i] !== 0) {
      i += 1;
      continue;
    }
    let j = i;
    while (j < 8 && g[j] === 0) j += 1;
    if (j - i > bestLen) {
      best = i;
      bestLen = j - i;
    }
    i = j;
  }
  const hex = (xs: number[]) => xs.map((x) => x.toString(16)).join(":");
  if (best < 0) return hex(g);
  return `${hex(g.slice(0, best))}::${hex(g.slice(best + bestLen))}`;
}

/** The server's `is_dns_name`: labels of a–z, 0–9 and `-`, not starting or ending in `-`. */
function isDnsName(v: string): boolean {
  return (
    v.length > 0 &&
    v.length <= 253 &&
    v
      .split(".")
      .every((l) => l.length > 0 && l.length <= 63 && /^[a-z0-9]([a-z0-9-]*[a-z0-9])?$/.test(l))
  );
}

/** The server's `looks_numeric`: a name resolvers would read as a number (`127.1`, `0x7f`). */
function looksNumeric(v: string): boolean {
  const number = (l: string) =>
    l.startsWith("0x") ? /^[0-9a-f]*$/.test(l.slice(2)) : /^\d+$/.test(l);
  const last = v.split(".").pop() ?? "";
  return /^\d*$/.test(last) || v.split(".").every(number);
}

/** The server's `parse_host`: a lower-case host name or a canonical IP address, or null. */
function detectHost(value: string): string | null {
  const v = value.trim().replace(/\.+$/, "").toLowerCase();
  const ip = canonicalIp(v);
  if (ip) return ip;
  return isDnsName(v) && !looksNumeric(v) ? v : null;
}

/** The server's address rule for an IP literal: null when it may be contacted. */
function refusedAddress(host: string, privateNetwork: boolean): DetectOutcome | null {
  const v4 = host.replace(/^::ffff:/, "");
  if (/^\d+\.\d+\.\d+\.\d+$/.test(v4)) {
    const [a = 0, b = 0] = v4.split(".").map(Number);
    const never =
      a === 0 ||
      a === 127 ||
      (a === 169 && b === 254) ||
      (a === 100 && b >= 64 && b <= 127) ||
      (a === 192 && b === 0) ||
      (a === 198 && (b === 18 || b === 19 || b === 51)) ||
      (a === 203 && b === 0) ||
      a >= 224;
    if (never) return "address_not_allowed";
    const isPrivate = a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168);
    return isPrivate && !privateNetwork ? "private_network_needed" : null;
  }
  if (!host.includes(":")) return null;
  // IPv6: global unicast (2000::/3) is public, fc00::/7 private; everything else
  // (loopback, link-local, NAT64-mapped metadata, documentation, multicast) never.
  if (/^(fc|fd)/.test(host)) return privateNetwork ? null : "private_network_needed";
  if (/^[23]/.test(host) && !host.startsWith("2001:db8")) return null;
  return "address_not_allowed";
}

/**
 * A lookup's answer by domain: `nothing.*` publishes nothing; `elsewhere.*` has its file on
 * its web site, naming servers of another provider; any other domain publishes
 * `mail.<domain>` on `autoconfig.<domain>` (Mailcow's layout).
 */
export function fakeLookup(domain: string): MailSettingsLookup {
  if (domain.startsWith("nothing."))
    return {
      domain,
      found: null,
      tried: [
        { source: "autoconfig_host", problem: "not_published" },
        { source: "well_known", problem: "not_published" },
      ],
    };
  const elsewhere = domain.startsWith("elsewhere.");
  const server = (host: string, port: number, security: "tls" | "starttls") => ({
    host,
    port,
    security,
    place: elsewhere ? ("elsewhere" as const) : ("in_domain" as const),
    addresses: "public" as const,
    username: null,
  });
  return elsewhere
    ? {
        domain,
        found: {
          source: "well_known",
          sourceAddress: `https://${domain}/.well-known/autoconfig/mail/config-v1.1.xml`,
          imap: server("imap.mailhost.example", 993, "tls"),
          smtp: server("smtp.mailhost.example", 587, "starttls"),
          refused: 0,
        },
        tried: [{ source: "autoconfig_host", problem: "not_published" }],
      }
    : {
        domain,
        found: {
          source: "autoconfig_host",
          sourceAddress: `https://autoconfig.${domain}/mail/config-v1.1.xml`,
          imap: server(`mail.${domain}`, 993, "tls"),
          smtp: server(`mail.${domain}`, 587, "starttls"),
          refused: 0,
        },
        tried: [],
      };
}

/**
 * What the fake "finds" for a host, by convention (names are not looked up):
 * `unknown.*` or `*.invalid` → name not found; `nothing.*` → nothing answers;
 * `partial.*` → IMAP and SMTP only; `badcert.*` → every certificate fails;
 * `many.*` → too many addresses; `policy.*` → refused by the connection rules;
 * `plaintext.*` → IMAP not encrypted, SMTP TLS failed, Sieve without a trust store, DAV found;
 * anything else → all four Mailcow services.
 */
function fakeDetection(host: string, privateNetwork: boolean): Record<string, unknown> {
  const service = (port: number, security: string, result: DetectFinding) => ({
    port,
    security,
    result,
  });
  const answer = (
    outcome: DetectOutcome,
    results: [DetectFinding, DetectFinding, DetectFinding, DetectFinding],
  ) => ({
    host,
    outcome,
    imap: service(993, "tls", results[0]),
    smtp: service(587, "starttls", results[1]),
    sieve: service(4190, "starttls", results[2]),
    dav: service(443, "https", results[3]),
  });
  const notChecked: [DetectFinding, DetectFinding, DetectFinding, DetectFinding] = [
    "not_checked",
    "not_checked",
    "not_checked",
    "not_checked",
  ];
  const refused = refusedAddress(host, privateNetwork);
  if (refused) return answer(refused, notChecked);
  if (host.startsWith("unknown.") || host.endsWith(".invalid"))
    return answer("name_not_found", notChecked);
  if (host.startsWith("nothing."))
    return answer("checked", ["not_reachable", "not_reachable", "not_reachable", "not_reachable"]);
  if (host.startsWith("partial."))
    return answer("checked", ["found", "found", "not_reachable", "not_offered"]);
  if (host.startsWith("many.")) return answer("too_many_addresses", notChecked);
  if (host.startsWith("policy.")) return answer("not_allowed_by_policy", notChecked);
  if (host.startsWith("plaintext."))
    return answer("checked", ["not_encrypted", "tls_failed", "trust_store_unavailable", "found"]);
  if (host.startsWith("badcert."))
    return answer("checked", [
      "certificate_problem",
      "certificate_problem",
      "certificate_problem",
      "certificate_problem",
    ]);
  return answer("checked", ["found", "found", "found", "found"]);
}

/** The field of the server's `409` that says identity links would be removed. */
function linksAtRiskField(field: string, n: number): FieldProblem {
  return {
    field,
    code: "links_at_risk",
    message: `${String(n)} identity link${n === 1 ? "" : "s"} would be removed.`,
  };
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** The server's checks of a rule list (a subset, with its paths and codes). */
function filterProblems(rules: FilterRuleWire[]): FieldProblem[] {
  const problems: FieldProblem[] = [];
  const add = (field: string, code: string, message: string) => {
    problems.push({ field, code, message });
  };
  if (rules.length > FAKE_FILTER_LIMITS.maxRules)
    add("rules", "too_many", "Use at most 500 rules.");
  const seen = new Set<string>();
  rules.forEach((rule, i) => {
    const at = `rules[${String(i)}]`;
    if (!/^[A-Za-z0-9_-]{1,64}$/.test(rule.id)) add(`${at}.id`, "bad_id", "Not a rule id.");
    else if (seen.has(rule.id)) add(`${at}.id`, "duplicate_id", "Two rules have this id.");
    seen.add(rule.id);
    if (!rule.name.trim()) add(`${at}.name`, "empty_name", "Give the rule a name.");
    else if (
      rule.name.replace(/[\uD800-\uDBFF][\uDC00-\uDFFF]/g, "_").length >
      FAKE_FILTER_LIMITS.maxNameChars
    )
      add(`${at}.name`, "too_long", "Use at most 100 characters.");
    if (rule.conditions.length === 0)
      add(`${at}.conditions`, "no_conditions", "Add at least one condition.");
    rule.conditions.forEach((c, j) => {
      const here = `${at}.conditions[${String(j)}]`;
      if (c.field === "header" && !/^[!-9;-~]{1,100}$/.test(c.header))
        add(here, "bad_header_name", "Enter a header name without spaces, such as List-Id.");
      else if (c.field === "size" && (c.amount < 1 || c.amount > 999_999))
        add(here, "bad_size", "Enter a whole number, such as 10.");
      else if ("value" in c && !c.value.trim()) add(here, "empty_value", "Enter what to look for.");
    });
    if (rule.actions.length === 0) add(`${at}.actions`, "no_actions", "Add at least one action.");
    let moves = 0;
    let forwards = 0;
    const trash = rule.actions.some((a) => a.action === "move_to_trash");
    rule.actions.forEach((a, j) => {
      const here = `${at}.actions[${String(j)}]`;
      if (a.action === "move_to") {
        moves += 1;
        if (moves > 1) add(here, "two_moves", "A message can only be moved to one folder.");
        else if (trash) add(here, "move_and_trash", "Choose either Move To Folder or Delete.");
      }
      if ("folder" in a && !a.folder) add(here, "no_folder", "Choose a folder.");
      if (a.action === "forward_to") {
        forwards += 1;
        if (forwards > 1) add(here, "two_forwards", "A rule can forward to one address.");
        else if (!isEmail(a.address)) add(here, "bad_address", "Enter one full email address.");
      }
    });
  });
  return problems;
}

class Lockout {
  private readonly failures = new Map<string, { count: number; until: number }>();
  constructor(private readonly policy: { free: number; base: number; max: number }) {}

  retryAfter(key: string, now: number): number | null {
    const entry = this.failures.get(key);
    return entry && entry.until > now ? entry.until - now : null;
  }
  fail(key: string, now: number): void {
    const entry = this.failures.get(key) ?? { count: 0, until: 0 };
    entry.count += 1;
    if (entry.count >= this.policy.free)
      entry.until =
        now + Math.min(this.policy.max, this.policy.base * 2 ** (entry.count - this.policy.free));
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
  readonly twoStep: TwoStepClient;
  readonly account: AccountClient;
  readonly admin: AdminClient;
  readonly mailcow: MailcowClient;
  /** The pretend Mailcow behind Administration · Mailcow (tests set its troubles). */
  readonly mailcowServer: FakeMailcow;
  /** Shared mailboxes: who may open them, and who added them. */
  readonly sharedMailboxes: FakeSharedMailboxes;
  readonly people: PeopleClient;
  readonly passkeys: PasskeysClient;
  /** Passkeys and security keys: the keys and the switches (tests change it directly). */
  readonly passkeyState: FakePasskeys = new FakePasskeys(() => this.now);
  /** Administration · People and Devices, and link requests (tests change it directly). */
  readonly peopleState: FakePeople;
  /** Your own links: Link Mailbox and the single sign-on self-link (tests change it). */
  readonly linksState: FakeLinks = new FakeLinks(() => this.now);
  readonly ssoMail: FakeSsoMail = new FakeSsoMail(() => this.now);
  readonly passwordLinks: PasswordLinksClient;
  /** Reset WeMailIt Password's links (tests read and change them directly). */
  readonly passwordLinkState: FakePasswordLinks;

  /** Every request and answer, for tests (secrets included: this never leaves the test). */
  readonly exchanges: Exchange[] = [];
  /** Full-page navigations the web client asked for (single sign-on starts). */
  readonly navigations: string[] = [];

  unreachable: boolean;
  setupRequired: boolean;
  signIn: FakeSignIn;
  /** "Allow Administrators" of single sign-on (a server setting). */
  ssoAllowAdministrators: boolean;
  /** Two-step verification settings (`/admin/two-step`). */
  twoStepPolicy: TwoStepPolicy;
  askAfterMailboxLogin: boolean;
  allowTrustedBrowsers: boolean;
  madeOptionalByUpdate: boolean;
  /** Whether the single sign-on provider can confirm it is you (Google cannot). */
  ssoConfirms = true;
  /** How the next "Confirm It Is You" at the provider ends. */
  providerSignIn: ProviderResult = "confirmed";

  private fixedNow = 1_800_000_000;
  private clockShift = 0;

  private readonly options: FakeOptions;
  private readonly accounts: Account[];
  private readonly sessions = new Map<string, Session>();
  private readonly setupSessions = new Set<string>();
  private readonly pendings = new Map<string, Pending>();
  private readonly trusted = new Map<string, Trusted>();
  /** Links to the single sign-on provider, by account id (people who sign in with it). */
  private readonly ssoLinks = new Map<string, FakeSsoLink>();
  private ssoIssuerChangedAt: number | null = null;
  private ssoClientIdChangedAt: number | null = null;
  /** The first provider's editable settings (created on first use). */
  private ssoProvider: FakeSsoProvider | null = null;
  /** False once the first provider was removed. */
  private ssoFirstPresent = true;
  private readonly ssoInvitations: FakeSsoInvitation[] = [];
  private nextInvitation = 1;
  /** The browser's cookie jar for this origin. */
  private readonly jar: {
    session: string | null;
    setup: string | null;
    pending: string | null;
    trusted: string | null;
  } = {
    session: null,
    setup: null,
    pending: null,
    trusted: null,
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
  /**
   * What the next attachment downloads meet, one entry per request: `busy` is
   * `429 mail_busy` (too many downloads at once), `unavailable` `502`.
   */
  readonly nextDownloads: FakeDownloadTrouble[] = [];
  /**
   * Attachments (`messageId/index`) Save All's ZIP cannot read: left out and named in
   * `x-attachments-left-out`, as the server does.
   */
  readonly unreadableAttachments = new Set<string>();
  /**
   * What the next flag changes and moves meet, one entry per request: `refused` is
   * `422 mail_action_refused` (a read-only folder), `busy` `429 mail_busy`, `unavailable`
   * `502`, `partial` changes every message but the first (its outcome is `failed`), `cut`
   * likewise but the first one's outcome is `unknown` (a move cut off part-way). For
   * moves only: `copied` copies the first message to the target but leaves it in the
   * folder too (`copied_not_removed`, a server without MOVE), `marked` likewise with the
   * one left behind still marked deleted (`copied_marked_deleted`), and `mixed` gives the
   * first four messages one each of `copied_not_removed`, `copied_marked_deleted`,
   * `unknown` and `failed`.
   */
  readonly nextActions: FakeActionTrouble[] = [];
  /** Tests: message body requests wait for this before they are answered (null: at once). */
  bodyHold: Promise<void> | null = null;
  /** Tests: conversation (message list) requests wait for this before they are answered. */
  conversationHold: Promise<void> | null = null;
  /** Tests: every search answers `429 mail_busy` (the error state of the search results). */
  failingSearch = false;
  /** Tests: the bodies of the searches asked (`POST /mail/search`). */
  readonly searchRequests: Record<string, unknown>[] = [];
  /** Tests: the account's last sync outcome in search answers (D19). */
  searchSyncState: string | null = "connected";
  /** Tests: what Search On The Mail Server finds. */
  serverSearchHits: Record<string, unknown>[] = [];
  /** Tests: whether every folder was searched on the mail server. */
  serverSearchComplete = true;
  /** Tests: Search On The Mail Server answers this error status (null: it works). */
  serverSearchFails: number | null = null;
  /** Tests: the bodies of the mail server searches asked. */
  readonly serverSearchRequests: Record<string, unknown>[] = [];
  /** Tests: how many messages the mail server holds in search answers (D20; null: unknown). */
  searchServerMessages: number | null = null;
  /**
   * Tests: what opening a mail-server hit answers (D22): the stored message and its
   * conversation; a string is the refusal's message (422 `refused`).
   */
  serverHitOpens: { messageId: string; conversationId: string } | string | null = null;
  /** Tests: the bodies of the mail-server hits opened. */
  readonly serverHitOpenRequests: Record<string, unknown>[] = [];
  /** Saved searches, per signed-in person's email (D24). */
  private readonly savedSearches = new Map<
    string,
    {
      id: string;
      name: string;
      query: Record<string, unknown>;
      createdAt: number;
      updatedAt: number;
      removedAt: number | null;
    }[]
  >();
  private nextSavedSearch = 0;
  /** Tests: message ids whose body requests answer `502 mail_server_unavailable`. */
  readonly failingBodies = new Set<string>();
  /**
   * Tests: the answers of Load Images (`POST /mail/messages/{id}/images`), in order (the
   * last one repeats). A number is an error status (`409 conflict`, `429 mail_busy`,
   * `429 rate_limited` when given as 430); an object is the `RemoteImagesView`. Empty:
   * every image of the message loads. A message in Junk always answers `409`.
   */
  readonly imagesAnswers: (number | Record<string, unknown>)[] = [];
  /** Tests: Load Images waits for this before it answers. */
  imagesHold: Promise<void> | null = null;
  /**
   * Tests: the pictures sent inside a message (`GET /mail/messages/{id}/pictures`), by
   * message id: each a `PictureView` without `label`, and the sender as the server judged
   * it (its own Authentication-Results). A message not listed has no pictures and no
   * verified sender. The bytes are `pictureBytes` (`messageId/index`), else zeros.
   */
  readonly pictureLists = new Map<
    string,
    { pictures: FakePicture[]; sender: { address: string | null; verified: boolean } }
  >();
  /** Tests: the bytes of a picture, by `messageId/index`. */
  readonly pictureBytes = new Map<string, Uint8Array<ArrayBuffer>>();
  /** Tests: the next picture downloads answer this status (413, 429…), one per request. */
  readonly pictureTroubles: number[] = [];
  /** The senders each person always loads images from, by email (as the engine keeps them). */
  private readonly imageSenders = new Map<
    string,
    { id: string; accountId: string; address: string; addedAt: number }[]
  >();
  private imageSenderSeq = 0;
  /** Tests: conversation ids whose message lists answer `502 mail_server_unavailable`. */
  readonly failingConversations = new Set<string>();
  /** Tests: folder conversation lists wait for this before they are answered. */
  listHold: Promise<void> | null = null;
  /**
   * Tests: Detect Settings waits for this before it is answered. Aborting the request
   * while it waits ends it like the browser does (an `AbortError`), counted in
   * {@link detectAborts}; the server then stops the detection and releases its claim.
   */
  detectHold: Promise<void> | null = null;
  /** Tests: Detect Settings requests aborted while they waited. */
  detectAborts = 0;
  /**
   * Tests: the next Detect Settings request fails this way instead: `network` (the
   * WeMailIt server cannot be reached) or an HTTP status the client does not expect.
   */
  nextDetectTrouble: "network" | number | null = null;
  /** Tests: looking up mail settings waits for this (aborted like {@link detectHold}). */
  lookupHold: Promise<void> | null = null;
  /** Tests: the next lookup answers this instead of {@link fakeLookup}'s. */
  nextLookup: MailSettingsLookup | null = null;
  /**
   * Tests: the next lookup is refused as the server refuses one while another lookup or
   * detection of the setup session runs (`429 rate_limited`, a few seconds).
   */
  nextLookupBusy = false;
  /** Lookups per setup session (the server allows 10 in 15 minutes). */
  private readonly lookupsBySession = new Map<string, number>();
  /** Tests: every folder's conversation list answers `502 mail_server_unavailable`. */
  failingLists = false;
  /** Tests: conversation ids whose message lists come back empty. */
  readonly emptyConversations = new Set<string>();
  /**
   * Tests: folders whose mail server keeps no new keywords (a Dovecot folder whose list of
   * keywords is full, D8): putting on a tag not used there yet is refused.
   */
  readonly fullKeywordFolders = new Set<string>();
  /**
   * Tests: folders the mail server opens read-only, known as such at once (as after a
   * sync): `tag-rules` says `readOnly`, a tag change is refused with `folder_read_only`
   * and every other change with `mail_action_refused`.
   */
  readonly readOnlyFolders = new Set<string>();
  /** Folders opened to change tags, whose keyword rules are known (`tag-rules`). */
  private readonly tagRulesKnown = new Set<string>();
  /** Each person's tag list, by email (`mail_tags`). */
  private readonly tagLists = new Map<string, FakeTag[]>();
  private tagSeq = 0;
  /** Tests: the next tag list change answers `502` (the server cannot be reached). */
  failNextTagChange = false;
  /**
   * Tests: the most messages one `places` answer lists; past it the answer says `more`
   * (the server's limit, made small).
   */
  tagPlacesLimit: number | null = null;

  /** The tag list of `email` (made empty on first use). */
  private tagsOf(email: string): FakeTag[] {
    let list = this.tagLists.get(email);
    if (!list) {
      list = [];
      this.tagLists.set(email, list);
    }
    return list;
  }

  /** Tests: puts IMAP keywords on a stored message, as another mail program would. */
  setKeywords(email: string, messageId: string, keywords: string[]): void {
    const box = this.mailboxes.get(email);
    const m = box?.conversations.flatMap((c) => c.messages).find((x) => x.meta.id === messageId);
    if (!m) throw new Error(`no message ${messageId}`);
    (m.meta.flags as { keywords?: string[] }).keywords = [...keywords];
  }

  /** `TagListView`: the list with counts over the person's mail outside Junk and Trash. */
  private tagListView(email: string): Record<string, unknown> {
    const box = this.mailboxes.get(email);
    const counted = new Map<string, { keyword: string; conversations: number; messages: number }>();
    if (box?.synced)
      for (const c of box.conversations) {
        const role = box.folders.find((f) => f.id === c.folderId)?.role;
        if (role === "junk" || role === "trash") continue;
        const inConv = new Set<string>();
        for (const m of c.messages)
          for (const k of fakeKeywords(m.meta)) {
            if (fakeSystemKeyword(k)) continue;
            const key = k.toLowerCase();
            const entry = counted.get(key) ?? { keyword: k, conversations: 0, messages: 0 };
            entry.messages += 1;
            if (!inConv.has(key)) {
              entry.conversations += 1;
              inConv.add(key);
            }
            counted.set(key, entry);
          }
      }
    const now = this.now;
    const list = this.tagsOf(email).filter(
      (t) => t.removedAt === null || t.removedAt > now - 30 * 86_400,
    );
    const count = (k: string) => counted.get(k.toLowerCase());
    return {
      tags: list
        .filter((t) => t.removedAt === null)
        .sort((a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase()))
        .map((t) => ({
          id: t.id,
          name: t.name,
          color: t.color,
          keyword: t.keyword,
          conversationCount: count(t.keyword)?.conversations ?? 0,
          messageCount: count(t.keyword)?.messages ?? 0,
        })),
      recentlyRemoved: list
        .filter((t) => t.removedAt !== null)
        .sort((a, b) => (b.removedAt ?? 0) - (a.removedAt ?? 0))
        .map((t) => ({
          id: t.id,
          name: t.name,
          color: t.color,
          keyword: t.keyword,
          removedAt: t.removedAt ?? 0,
          restoreUntil: (t.removedAt ?? 0) + 30 * 86_400,
        })),
      found: [...counted.values()]
        .filter((c) => fakeTagKeyword(c.keyword))
        .filter((c) => !list.some((t) => sameKeyword(t.keyword, c.keyword)))
        .sort((a, b) => b.conversations - a.conversations)
        .slice(0, 50)
        .map((c) => ({
          keyword: c.keyword,
          name: fakeNameForKeyword(c.keyword),
          conversationCount: c.conversations,
          messageCount: c.messages,
        })),
      maxTags: 20,
      maxNameLength: 40,
    };
  }

  /** The `/mail/tags` routes, like the server's (`api/mail_tags.rs`). */
  private tagsRoute(
    email: string,
    method: string,
    parts: string[],
    body: unknown,
    query: string,
  ): Answer {
    const notFound = err(404, "not_found", "Not found.");
    const invalid = err(
      400,
      "invalid_body",
      "The request body is not valid JSON or is missing fields.",
    );
    const problem = (field: string, code: string, message: string) =>
      err(422, "validation_failed", "Some values need attention.", {
        fields: [{ field, code, message }],
      });
    const list = this.tagsOf(email);
    const listed = () => list.filter((t) => t.removedAt === null);
    const holderOf = (name: string, except?: string) =>
      listed().find((t) => t.id !== except && t.name.toLowerCase() === name.trim().toLowerCase());
    const nameTaken = (name: string, except?: string) => holderOf(name, except) !== undefined;
    const takenProblem = (name: string, except?: string) =>
      problem(
        "name",
        "taken",
        `You already have a tag called ${holderOf(name, except)?.name ?? name.trim()} (upper and lower case do not count).`,
      );
    // Every row counts, removed ones included, until it leaves after its 30 days.
    // A removed tag's row is deleted 30 days after it was removed; the mail keeps the
    // keyword.
    const dropOld = () => {
      for (let i = list.length - 1; i >= 0; i -= 1) {
        const removedAt = list[i]?.removedAt ?? null;
        if (removedAt !== null && removedAt <= now - 30 * 86_400) list.splice(i, 1);
      }
    };
    const keptRows = () =>
      list.filter((t) => t.removedAt === null || t.removedAt > now - 30 * 86_400).length;
    const tooManyKept = () =>
      problem(
        "name",
        "too_many_kept",
        "You have made 200 tags in the last 30 days, counting the ones you removed. Restore one under Recently Removed, or give the new tag the name of a removed one. Removed tags leave your list 30 days after you removed them.",
      );
    const full = () =>
      problem(
        "name",
        "too_many",
        "You have 20 tags, the most there can be. Remove one in Settings → Tags first.",
      );
    const colors = ["cyan", "green", "blue", "amber", "pink", "grey"];
    const colorOf = (v: unknown): FakeTag["color"] | null | undefined =>
      v === undefined || v === null
        ? null
        : typeof v === "string" && colors.includes(v)
          ? (v as FakeTag["color"])
          : undefined;
    const nextColor = (): FakeTag["color"] => {
      const used = listed().map((t) => t.color);
      let best = colors[0] as FakeTag["color"];
      let fewest = Infinity;
      for (const c of colors) {
        const n = used.filter((u) => u === c).length;
        if (n < fewest) {
          fewest = n;
          best = c as FakeTag["color"];
        }
      }
      return best;
    };
    const change = (tagId: string | null, added: number) =>
      ok({ ...(tagId === null ? {} : { tagId }), added, list: this.tagListView(email) });
    const unavailable = () => {
      this.failNextTagChange = false;
      return err(
        502,
        "mail_server_unavailable",
        "The WeMailIt server cannot be reached right now.",
      );
    };
    const now = this.now;
    const id = parts[1] ? decodeURIComponent(parts[1]) : "";

    if (method === "GET" && parts.length === 1) return ok(this.tagListView(email));
    if (method === "POST" && parts.length === 1) {
      if (!isObject(body) || typeof body.name !== "string") return invalid;
      if (Object.keys(body).some((k) => k !== "name" && k !== "color")) return invalid;
      const color = colorOf(body.color);
      if (color === undefined) return invalid;
      const bad = fakeTagNameProblem(body.name);
      if (bad) return problem("name", bad.code, bad.message);
      if (this.failNextTagChange) return unavailable();
      dropOld();
      if (listed().length >= 20) return full();
      const name = body.name.trim();
      if (nameTaken(name)) return takenProblem(name);
      const old = list.find(
        (t) => t.removedAt !== null && t.name.toLowerCase() === name.toLowerCase(),
      );
      if (old) {
        old.removedAt = null;
        old.color = color ?? nextColor();
        return change(old.id, 1);
      }
      if (keptRows() >= 200) return tooManyKept();
      this.tagSeq += 1;
      const tag: FakeTag = {
        id: `tag-${String(this.tagSeq)}`,
        name,
        color: color ?? nextColor(),
        keyword: fakeKeywordFor(
          name,
          list.map((t) => t.keyword),
        ),
        removedAt: null,
      };
      list.push(tag);
      return change(tag.id, 1);
    }
    if (method === "POST" && parts[0] === "tags" && parts[1] === "adopt" && parts.length === 2) {
      if (!isObject(body) || typeof body.keyword !== "string") return invalid;
      if (Object.keys(body).some((k) => k !== "keyword" && k !== "color")) return invalid;
      const color = colorOf(body.color);
      if (color === undefined) return invalid;
      const found = (this.tagListView(email).found as { keyword: string }[]).find((f) =>
        sameKeyword(f.keyword, String(body.keyword)),
      );
      const keyword = body.keyword;
      if (list.some((t) => t.removedAt === null && sameKeyword(t.keyword, keyword)))
        return problem("keyword", "already_listed", "This is one of your tags already.");
      if (!found)
        return problem(
          "keyword",
          "not_found",
          "This keyword is not on your mail, or it cannot be a tag.",
        );
      dropOld();
      if (listed().length >= 20) return full();
      const name = fakeNameForKeyword(found.keyword);
      if (nameTaken(name)) return takenProblem(name);
      if (keptRows() >= 200) return tooManyKept();
      this.tagSeq += 1;
      const tag: FakeTag = {
        id: `tag-${String(this.tagSeq)}`,
        name,
        color: color ?? nextColor(),
        keyword: found.keyword,
        removedAt: null,
      };
      list.push(tag);
      return change(tag.id, 1);
    }
    if (method === "POST" && parts[1] === "common" && parts.length === 2) {
      if (this.failNextTagChange) return unavailable();
      let added = 0;
      for (const c of FAKE_COMMON_TAGS) {
        if (listed().length >= 20) break;
        const existing = list.find((t) => sameKeyword(t.keyword, c.keyword));
        if (existing?.removedAt === null) continue;
        if (nameTaken(existing?.name ?? c.name)) continue;
        if (existing) {
          existing.removedAt = null;
          existing.color = c.color;
        } else {
          this.tagSeq += 1;
          list.push({ id: `tag-${String(this.tagSeq)}`, ...c, removedAt: null });
        }
        added += 1;
      }
      return change(null, added);
    }
    const tag = list.find((t) => t.id === id);
    const sub = parts[2] ?? "";
    if (!tag) return notFound;
    if (method === "PUT" && parts.length === 2) {
      if (tag.removedAt !== null) return notFound;
      if (!isObject(body) || Object.keys(body).some((k) => k !== "name" && k !== "color"))
        return invalid;
      const color = colorOf(body.color);
      if (
        color === undefined ||
        (body.name !== undefined && body.name !== null && typeof body.name !== "string")
      )
        return invalid;
      const name = typeof body.name === "string" ? body.name : null;
      if (name !== null) {
        const bad = fakeTagNameProblem(name);
        if (bad) return problem("name", bad.code, bad.message);
      }
      if (name === null && color === null)
        return problem("name", "required", "Give a new name or colour.");
      if (this.failNextTagChange) return unavailable();
      if (name !== null && nameTaken(name, tag.id)) return takenProblem(name, tag.id);
      if (name !== null) tag.name = name.trim();
      if (color !== null) tag.color = color;
      return change(tag.id, 0);
    }
    if (method === "POST" && sub === "remove" && parts.length === 3) {
      if (tag.removedAt !== null) return notFound;
      if (this.failNextTagChange) return unavailable();
      tag.removedAt = now;
      return change(tag.id, 0);
    }
    if (method === "POST" && sub === "restore" && parts.length === 3) {
      if (tag.removedAt !== null && tag.removedAt <= now - 30 * 86_400) return notFound;
      if (tag.removedAt !== null) {
        if (listed().length >= 20) return full();
        if (nameTaken(tag.name, tag.id)) return takenProblem(tag.name, tag.id);
        tag.removedAt = null;
      }
      return change(tag.id, 0);
    }
    const box = this.mailboxes.get(email);
    const carrying = (c: FakeMailbox["conversations"][number]) =>
      c.messages.filter((m) => fakeKeywords(m.meta).some((k) => sameKeyword(k, tag.keyword)));
    const roleOf = (folderId: string) => box?.folders.find((f) => f.id === folderId)?.role;
    if (method === "GET" && sub === "conversations" && parts.length === 3) {
      const params = new URLSearchParams(query);
      const offset = Number(params.get("offset") ?? "0");
      const limit = Number(params.get("limit") ?? "50");
      const found = (box?.synced ? box.conversations : [])
        .filter((c) => roleOf(c.folderId) !== "junk" && roleOf(c.folderId) !== "trash")
        .filter((c) => carrying(c).length > 0)
        .sort((a, b) => Number(b.summary.latestDate ?? 0) - Number(a.summary.latestDate ?? 0));
      return ok({
        items: found.slice(offset, offset + limit).map((c) => ({
          ...wireSummary(c),
          accountId: box?.account.id ?? "",
          folderId: c.folderId,
          matchedMessages: carrying(c).length,
          folderCount: 1,
        })),
        total: found.length,
        offset,
        limit,
        // As the server: the tag's list names no searched accounts.
        accounts: [],
      });
    }
    if (method === "GET" && sub === "places" && parts.length === 3) {
      const folders = new Map<string, string[]>();
      let conversations = 0;
      let messages = 0;
      let more = false;
      const room = this.tagPlacesLimit ?? Infinity;
      for (const c of box?.synced ? box.conversations : []) {
        if (roleOf(c.folderId) === "trash") continue;
        const ms = carrying(c);
        if (ms.length === 0) continue;
        conversations += 1;
        messages += ms.length;
        const listedHere = [...folders.values()].flat().length;
        const ids = ms.map((m) => m.meta.id).slice(0, Math.max(0, room - listedHere));
        if (ids.length < ms.length) more = true;
        if (ids.length > 0) folders.set(c.folderId, [...(folders.get(c.folderId) ?? []), ...ids]);
      }
      return ok({
        folders: [...folders.entries()].map(([folderId, messageIds]) => ({
          folderId,
          accountId: box?.account.id ?? "",
          messageIds,
        })),
        conversationCount: conversations,
        messageCount: messages,
        more,
      });
    }
    return err(404, "not_found", "No such API endpoint");
  }
  /**
   * Drafts (round one): the mailbox is made without a Drafts folder (set before signing
   * in), so a save answers `409 drafts_folder_missing` until one is created or chosen.
   */
  noDraftsFolder = false;
  /**
   * Drafts: the mailbox also has "Notes", a plain folder with no special use (the only
   * kind besides Drafts a person can choose for drafts). Set before signing in.
   */
  plainFolder = false;
  /**
   * What the next draft saves meet, one entry per request: `full` is `507 mailbox_full`,
   * `busy` `429 mail_busy`, `throttled` `429 rate_limited`, `unavailable` `502`,
   * `refused` `422 mail_action_refused` (a read-only Drafts folder), `network` no answer.
   */
  readonly nextDraftSaves: FakeDraftTrouble[] = [];
  /** Tests: draft saves wait for this before they are answered. */
  draftHold: Promise<void> | null = null;
  /** Tests: how many draft saves have reached the server (counted before `draftHold`). */
  draftSaveStarts = 0;
  /** Tests: each draft save's `manual` flag, in order (after the body checks). */
  readonly draftManualSaves: boolean[] = [];
  /** The last stored draft's number (`m-draft-N`). */
  private draftSeq = 0;
  /** What happens to Sent copies; `pending` turns into `saved` after `pendingPolls` asks. */
  sentCopyMode: "saved" | "pending" | "no_sent_folder" | "failed" = "saved";
  /** Tests: the mail server refuses to mark the original answered or forwarded. */
  refuseMarks = false;
  /**
   * Tests: a sent draft cannot be removed now (the connection is lost): it stays, listed
   * as "Sent · Removing", and the send answers `draftRemoval: "removing"`.
   */
  draftRemovalTrouble = false;
  /**
   * Tests, once: the next save's predecessor is not removed now (`pending`: the next sync
   * tries again) or kept on the server (`kept`); either way it is no longer listed.
   */
  draftOldCopy: "pending" | "kept" | null = null;
  pendingPolls = 2;
  /** The draft limits (`GET /mail/limits`). */
  limits: MailLimits = { ...FAKE_LIMITS };
  /** The server's own background sync interval in minutes; null: it does not sync by itself. */
  backgroundSyncMinutes: number | null = 5;
  /** Tests: a sync by itself is running now (`GET /mail/sync-status`). */
  backgroundSyncRunning = false;
  /** How often each person's mail syncs by itself (Settings → Mail), by address. */
  readonly syncChoices = new Map<string, SyncChoice>();
  /** Syncs that changed each person's mail, by address (the status's change marker). */
  readonly mailChanges = new Map<string, number>();
  /** Tests: accounts background sync cannot sync now (`GET /mail/sync-status`). */
  syncProblems: SyncProblemWire[] = [];
  /**
   * Contacts (round one): every person's address books, contacts sync, Recently
   * Written To and the sender check, with test knobs (`nextOutcomes`, `runningPolls`,
   * `forbidden`, `empty`, `throttleNext`).
   */
  readonly contacts = new FakeContacts(() => this.now);
  /** Signatures and templates (`fakeSignatures.ts`); `failNext` for a refused write. */
  readonly signatures = new FakeSignatures(() => this.now);
  /** Send Later and Snooze: scheduled messages (sent by `runScheduled`, not by itself). */
  readonly scheduledItems: FakeScheduled[] = [];
  /** The next Send Now of a scheduled message fails as an unreachable mail server would. */
  failNextSendNow = false;
  /** Snoozed mail (woken by `runSnoozes`, not by itself). */
  readonly snoozeItems: FakeSnooze[] = [];
  /** Each account's Snoozed folder (D19): none until made or chosen. */
  private readonly snoozedFolders = new Map<string, string>();
  /** The administrator's switch Send And Wake Mail While People Are Signed Out (D31). */
  sendWhileAway = true;
  private laterSeq = 0;
  /**
   * Calendar (round one): every person's calendars, calendar sync, show/hide and the
   * events, with test knobs (`nextOutcomes`, `runningPolls`, `holdRunning`, `forbidden`,
   * `empty`, `throttleNext`, `failEvents`).
   */
  readonly calendar = new FakeCalendar(() => this.now);
  /** Tests: `PUT /mail/sync-settings` answers `403 partial_mail_access`. */
  partialMailAccess = false;
  /** Filters: `ready`, or the filter service is missing or refuses the sign-in. */
  filtersStatus: FiltersStatus = "ready";
  /** Filters: the active script was made elsewhere (read-only); null: WeMailIt's own. */
  filtersMadeElsewhere: MadeElsewhereWire | null = null;
  /** Filters: the other scripts on the mail server (not active). */
  filterScripts: string[] = [];
  /** Filters: the server can check for attachments (Sieve `mime`). */
  filtersAttachments = true;
  /** Filters: the server's `MAXREDIRECTS`; null when it does not announce one. */
  filtersMaxRedirects: number | null = 4;
  /** Tests: the filter requests answer `403 forbidden` (as for a single sign-on session). */
  filtersForbidden = false;
  /** Tests: reading the filters answers `502 filter_service_failed`. */
  failingFilters = false;
  /** Tests: reading the filters answers `429 mail_busy` (a save for the account is under way). */
  busyFilters = false;
  /** Tests: what the next filter saves meet, one entry per save. */
  readonly nextFilterSaves: FakeFilterSaveTrouble[] = [];
  /** Tests: what the next Apply To Mail Already Here requests meet (then normal again). */
  readonly nextFilterApplies: ("busy" | "throttled")[] = [];
  /** Filters: the account's own filter server (desktop Server Settings); null: the default. */
  filterServer: { host: string; port: number } | null = null;
  /** The rules and version of each person's filters, by address. */
  private readonly filterState = new Map<string, { rules: FilterRuleWire[]; version: number }>();
  /** Vacation reply: the server has Sieve `vacation`. */
  vacationSupported = true;
  /** Vacation reply: the server has Sieve `date` and `relational` (the days can be used). */
  vacationDates = true;
  /** Vacation reply: what was read of one in a script made elsewhere (with `filtersMadeElsewhere`). */
  vacationFound: ForeignVacationWire | null = null;
  /** Tests: what the next vacation reply saves meet, one entry per save. */
  readonly nextVacationSaves: FakeFilterSaveTrouble[] = [];
  /** Tests: what the next vacation reply reads meet, one entry per read (then normal again). */
  readonly nextVacationReads: FakeVacationReadTrouble[] = [];
  /** Each person's vacation reply, by address (in the filters' script: the same version). */
  private readonly vacationState = new Map<string, VacationReplyWire>();
  /** Messages the fake "mail server" transmitted, for tests (`never sent twice`). */
  readonly transmitted: {
    from: string;
    recipients: string[];
    subject: string;
    text: string;
    html: string | null;
    /** File names attached: uploaded ones, then the original's forwarded along. */
    files: string[];
    /** Pictures in the text, by Content-ID: sent with their bytes, then kept ones. */
    pictures?: string[];
  }[] = [];
  private loseResponse = false;
  /** Save To Sent outcomes by `messageId/key` (the engine's idempotency record). */
  private readonly savedToSent = new Map<string, Record<string, unknown>>();
  /** See `failNextSavesToSent`. */
  private readonly nextSaveToSent: SaveToSentTrouble[] = [];
  /** See `refuseNextChoice` and `busyNextChoice`. */
  private chooseTrouble: "refused" | "busy" | null = null;
  private codeFailures = 0;
  private codePausedUntil = 0;
  private setupAttempts = 0;
  private readonly detectionsBySession = new Map<string, number>();
  /** The fake has one client address, so this counts every session's detections too. */
  private detectionsFromAddress = 0;
  private detectionsOnServer = 0;
  private readonly loginLockout = new Lockout(LOGIN);
  private readonly recoveryLockout = new Lockout(RECOVERY);
  private readonly codeLockout = new Lockout(CODES);
  private nextToken = 1;
  private nextSecret = 1;

  constructor(options: FakeOptions = {}) {
    this.options = options;
    const start = options.start ?? "signedOut";
    this.unreachable = start === "unreachable";
    this.setupRequired = start === "setupRequired";
    this.signIn = options.signIn ?? DEFAULT_SIGN_IN;
    const two = options.twoStep ?? {};
    this.twoStepPolicy = two.policy ?? "optional";
    this.askAfterMailboxLogin = two.askAfterMailboxLogin ?? true;
    this.madeOptionalByUpdate = two.madeOptionalByUpdate ?? false;
    this.allowTrustedBrowsers = two.allowTrustedBrowsers ?? true;
    const person = (
      id: string,
      role: Account["role"],
      who: { name: string; email: string; password: string },
      signsInWith: SignsInWith = "local_accounts",
    ): Account => ({
      id,
      role,
      ...who,
      signsInWith,
      twoStepAtFirstSignIn: false,
      passwordChangedAt: signsInWith === "local_accounts" ? this.now - 30 * 86_400 : null,
      twoStep: freshTwoStep(),
    });
    this.accounts = this.setupRequired
      ? []
      : [
          person("u1", "administrator", FAKE_ADMIN),
          person("u2", "user", FAKE_USER),
          person("u3", "user", FAKE_SSO_PERSON, "single_sign_on"),
        ];
    const sso = options.singleSignOn ?? {};
    this.ssoAllowAdministrators = sso.allowAdministrators ?? false;
    if (!this.setupRequired) {
      this.seedSingleSignOn(sso.people ?? "linked", person);
      if (sso.newPeople !== undefined) this.ssoSettings().newPeople = sso.newPeople;
      FAKE_SSO_INVITED.slice(0, sso.invitations ?? 0).forEach((p, i) => {
        this.ssoInvitations.push({
          id: `i-${String(this.nextInvitation++)}`,
          name: p.name,
          email: p.email,
          createdAt: this.now - (i + 1) * DAY,
          createdBy: FAKE_ADMIN.email,
          expiresAt: this.now - (i + 1) * DAY + RELINK_DAYS * DAY,
        });
      });
    }
    for (const email of two.enabledFor ?? []) {
      const account = this.accounts.find((a) => a.email === email);
      if (!account) continue;
      account.twoStep.secret = this.keyFor(email, 0);
      account.twoStep.enabledAt = this.now - 60 * 86_400;
      account.twoStep.lastUsedAt = this.now - 86_400;
      account.twoStep.recoveryCodes = this.makeRecoveryCodes(email).slice(
        0,
        two.recoveryCodesLeft ?? RECOVERY_CODE_COUNT,
      );
    }
    if (!this.setupRequired) this.seedOtherSessions();
    if (start === "signedIn") {
      const token = this.newSession(FAKE_ADMIN.email, "standard", "local_accounts", "none");
      this.jar.session = token;
      // Signed in more than 8 hours ago, so tests see what still asks.
      const session = this.sessions.get(token);
      if (session) session.confirmedUntil = 0;
    }
    const clients = createHttpClients({
      fetch: this.fetch,
      origin: "https://webmail.example.test",
      navigate: (url) => {
        this.navigations.push(url);
      },
    });
    this.setup = clients.setup;
    this.auth = clients.auth;
    const mail = clients.mail;
    this.mail = options.htmlFrames
      ? mail
      : Object.assign(Object.create(mail) as MailClient, { htmlUrl: () => null });
    this.twoStep = clients.twoStep;
    this.account = clients.account;
    this.admin = clients.admin;
    this.mailcow = clients.mailcow;
    this.people = clients.people;
    this.passkeys = clients.passkeys;
    this.passwordLinks = clients.passwordLinks;
    this.passwordLinkState = new FakePasswordLinks({
      now: () => this.now,
      person: (id) => {
        const a = this.accounts.find((x) => x.id === id);
        if (!a) return null;
        return {
          id: a.id,
          name: a.name,
          email: a.email,
          administrator: a.role === "administrator",
          hasPassword: a.password !== "" && a.signsInWith === "local_accounts",
          blocked: a.blocked === true,
          twoStepOn: isOn(a),
          passkeys: this.passkeyState.keysOf(a.id).length,
          linkedApps: this.peopleState.devices
            .filter((d) => d.personId === a.id && d.unlinkRequestedAt === null)
            .map((d) => d.name),
          stoppedAt: a.passwordStoppedAt ?? null,
        };
      },
      mailcowConnected: () => this.peopleState.mailcow !== "not_set_up",
      stopPassword: (id) => {
        const a = this.accounts.find((x) => x.id === id);
        if (!a) return 0;
        a.passwordStoppedAt = this.now;
        return this.endSessionsOf(a.email);
      },
      setPassword: (id, password) => {
        const a = this.accounts.find((x) => x.id === id);
        if (!a) return 0;
        a.password = password;
        a.passwordStoppedAt = null;
        a.passwordChangedAt = this.now;
        return this.endSessionsOf(a.email);
      },
      audit: (actor, action, target) => {
        this.peopleState.audit.push({ at: this.now, actor, action, target });
      },
    });
    const pk = options.passkeys ?? {};
    this.passkeyState.available = pk.available ?? true;
    this.passkeyState.signIn = pk.signIn ?? true;
    this.passkeyState.secondStep = pk.secondStep ?? true;
    this.mailcowServer = new FakeMailcow({
      now: () => this.now,
      people: () =>
        this.accounts.map((a) => ({
          id: a.id,
          name: a.name,
          email: a.email,
          administrator: a.role === "administrator",
        })),
      linkedMailboxes: () => this.linksState.mailboxes.filter((m) => !m.hidden),
      addPerson: (name, email) => {
        if (this.accounts.some((a) => a.email === email)) return "exists";
        this.accounts.push({
          id: `u${String(this.accounts.length + 1)}`,
          role: "user",
          name,
          email,
          // No password: nothing a person can type matches it.
          password: "\u0000no-password",
          signsInWith: "local_accounts",
          twoStepAtFirstSignIn: false,
          passwordChangedAt: null,
          twoStep: freshTwoStep(),
        });
        return null;
      },
    });
    const fakeMailcow = this.mailcowServer;
    this.sharedMailboxes = new FakeSharedMailboxes({
      now: () => this.now,
      people: () =>
        this.accounts.map((a) => ({
          id: a.id,
          name: a.name,
          email: a.email,
          administrator: a.role === "administrator",
        })),
      linkedMailboxes: () => this.linksState.mailboxes.filter((m) => !m.hidden),
      gate: (c) => fakeMailcow.gate(c),
      mailboxExists: (address) =>
        (fakeMailcow.peopleMailboxes() ?? []).some((m) => m.address === address),
    });
    const mc = options.mailcow ?? "notSetUp";
    if (mc !== "notSetUp") {
      const key = mc === "readOnly" ? "ro-saved-key" : "rw-saved-key";
      this.mailcowServer.connection = {
        address: "https://mail.example.test",
        key,
        keyAccess: mc === "readOnly" ? "read_only" : "read_write",
        changesAllowed: mc === "readWrite" || mc === "keyRefused",
        keySavedAt: this.now - 12 * DAY,
        keyTestedAt: this.now - 12 * DAY,
        keyRefused: mc === "keyRefused" ? { at: this.now - 300, reason: "wrong_key" } : null,
        lastContactAt: this.now - 120,
        mailcowVersion: "2026-10",
      };
    }
    // People reaches the same pretend Mailcow (as the server's adapter).
    const mailcow = this.mailcowServer;
    const asMailcowCaller = (c: PeopleCaller): MailcowCaller => ({
      email: c.person.email,
      administrator: c.person.role === "administrator",
      recovery: c.recovery,
      proofOk: c.proofFresh,
      sessionId: c.sessionId,
    });
    this.peopleState = new FakePeople(this.peopleHost(), {
      state: () => mailcow.peopleState(),
      setState: (s) => {
        mailcow.setPeopleState(s);
      },
      checkedAt: () => mailcow.lastContact(),
      mailboxes: () => mailcow.peopleMailboxes(),
      ensureMailbox: (address, name) => {
        mailcow.ensureMailbox(address, name);
      },
      gate: (c) => mailcow.gate(asMailcowCaller(c)),
      setSignIn: (c, address, block) => mailcow.peopleSetSignIn(asMailcowCaller(c), address, block),
      withdrawLinks: (c, address, why) =>
        mailcow.peopleWithdrawLinks(asMailcowCaller(c), address, why),
    });
    const [admin, user] = this.peopleState.hostPeople();
    if (admin && user) this.peopleState.seed(admin, user, FAKE_MAILBOX.email);
  }

  /** Tests: the current session signed in, or confirmed it is you, just now. */
  confirmSession(): void {
    const session = this.jar.session ? this.sessions.get(this.jar.session) : undefined;
    if (session) session.confirmedUntil = this.now + PROOF_LIFETIME;
  }

  /** The caller of a Mailcow route, from the session. */
  private mailcowCaller(session: Session): MailcowCaller {
    return {
      email: session.email,
      administrator: this.accounts.find((a) => a.email === session.email)?.role === "administrator",
      recovery: session.kind === "recovery",
      proofOk: session.confirmedUntil > this.now,
      sessionId: session.id,
    };
  }

  /** The clock in Unix seconds; tests may move it forward. */
  get now(): number {
    return this.options.clock ? Math.floor(this.options.clock()) + this.clockShift : this.fixedNow;
  }

  set now(value: number) {
    if (this.options.clock) this.clockShift += value - this.now;
    else this.fixedNow = value;
  }

  /** Who the browser is signed in as, or null. */
  get session(): Session | null {
    return this.jar.session ? (this.sessions.get(this.jar.session) ?? null) : null;
  }

  /** Whether the browser holds a pending sign-in (after the password, before the code). */
  get pendingSignIn(): boolean {
    return this.jar.pending !== null && this.pendings.has(this.jar.pending);
  }

  /**
   * The code an authenticator app shows now for `email` (tests and development): of the
   * active key, or with `setup` of the key from a set-up not confirmed yet. `offset`
   * moves by time steps (-1: the previous code).
   */
  codeFor(email: string, { setup = false, offset = 0 } = {}): string {
    const account = this.accounts.find((a) => a.email === normaliseEmail(email));
    const key = setup ? account?.twoStep.setupSecret : account?.twoStep.secret;
    if (!key) throw new Error(`No ${setup ? "set-up" : "active"} key for ${email}`);
    return totpAt(key, totpStep(this.now) + offset);
  }

  /** The unused recovery codes of `email`, as shown to the person (tests). */
  recoveryCodesOf(email: string): string[] {
    const account = this.accounts.find((a) => a.email === normaliseEmail(email));
    return (account?.twoStep.recoveryCodes ?? []).map(formatRecoveryCode);
  }

  /**
   * Tests and development: gives `email` a key as if it had been added, and turns two-step
   * verification on with it when it was off (`keysOn`, recovery codes made). Returns the
   * stored key and the person's user handle, for the fake authenticator.
   */
  seedPasskey(
    email: string,
    key: {
      credentialId: string;
      name: string;
      use?: KeyUse;
      discoverable?: boolean;
      synced?: boolean;
      rpId?: string;
      paused?: boolean;
      lastUsedAt?: number | null;
      /** Leave two-step verification as it is. */
      leaveTwoStep?: boolean;
    },
  ): { key: FakeKey; userHandle: string } {
    const account = this.accounts.find((a) => a.email === normaliseEmail(email));
    if (!account) throw new Error(`No account ${email}`);
    const use = key.use ?? (account.signsInWith === "local_accounts" ? "sign_in" : "second_step");
    const stored = this.passkeyState.add({
      userId: account.id,
      credentialId: key.credentialId,
      name: key.name,
      use,
      discoverable: key.discoverable ?? use === "sign_in",
      synced: key.synced ?? false,
      createdAt: this.now - 30 * DAY,
      lastUsedAt: key.lastUsedAt === undefined ? this.now - DAY : key.lastUsedAt,
      counter: 0,
      rpId: key.rpId ?? this.passkeyState.rpId,
      pausedAt: key.paused === true ? this.now - 2 * DAY : null,
      addedBy: account.signsInWith,
      removedAt: null,
      removedBy: null,
      removedReason: null,
    });
    if (key.leaveTwoStep !== true && !isOn(account)) {
      account.twoStep.keysOn = true;
      account.twoStep.recoveryCodes = this.makeRecoveryCodes(account.email);
    }
    return { key: stored, userHandle: this.passkeyState.handleOf(account.id) };
  }

  /** Tests: the person's user handle (what their passkeys carry). */
  userHandleOf(email: string): string {
    const account = this.accounts.find((a) => a.email === normaliseEmail(email));
    if (!account) throw new Error(`No account ${email}`);
    return this.passkeyState.handleOf(account.id);
  }

  /** Tests: the person's recovery codes are all used up. */
  useUpRecoveryCodes(email: string): void {
    const account = this.accounts.find((a) => a.email === normaliseEmail(email));
    if (account) account.twoStep.recoveryCodes = [];
  }

  /** A deterministic base32 key (32 characters): fictional, like every value here. */
  private keyFor(email: string, n: number): string {
    return base32Encode(sha1(new TextEncoder().encode(`fake-key:${email}:${String(n)}`)));
  }

  private makeRecoveryCodes(email: string): string[] {
    const batch = this.nextSecret;
    this.nextSecret += 1;
    return Array.from({ length: RECOVERY_CODE_COUNT }, (_, i) => {
      const bytes = sha1(
        new TextEncoder().encode(`fake-codes:${email}:${String(batch)}:${String(i)}`),
      );
      return Array.from(bytes.slice(0, 10), (b) => CROCKFORD[b & 31] ?? "0").join("");
    });
  }

  /** Two other sessions of the administrator, for "Where You Are Signed In". */
  private seedOtherSessions(): void {
    const at = this.now;
    const seed = (label: string, ip: string, ago: number, secondStep: SecondStep) => {
      const token = this.token();
      this.sessions.set(token, {
        id: `s-${token}`,
        email: FAKE_ADMIN.email,
        kind: "standard",
        method: "local_accounts",
        secondStep,
        label,
        clientIp: ip,
        createdAt: at - ago - 3600,
        lastSeenAt: at - ago,
        confirmedUntil: 0,
      });
    };
    seed("Firefox On Android", "198.51.100.7", 7200, "none");
    seed("Safari On iPhone", "192.0.2.15", 3 * 86_400, "none");
  }

  /** Request bodies sent to `path`, for tests. */
  /** Tests: the open sessions count as signed in with the first provider. */
  sessionsFromSingleSignOn(): void {
    for (const s of this.sessions.values()) s.method = "single_sign_on";
  }

  /** Tests: the open sessions count as signed in with this key (`FakeKey.id`). */
  sessionsFromPasskey(keyId: string): void {
    for (const s of this.sessions.values()) s.passkeyId = keyId;
  }

  /** Tests: the open sessions count as recovery sign-ins. */
  sessionsFromRecovery(): void {
    for (const s of this.sessions.values()) s.kind = "recovery";
  }

  /** Tests: makes a person (by address) an administrator. */
  makeAdministrator(email: string): void {
    const a = this.accounts.find((x) => x.email === email);
    if (a) a.role = "administrator";
  }

  /** Tests: a person (by name) links to the first provider, as after a sign-in. */
  linkSsoPerson(name: string): void {
    const a = this.accounts.find((x) => x.name === name);
    const link = a ? this.ssoLinks.get(a.id) : undefined;
    if (!link) throw new Error(`no single sign-on person ${name}`);
    Object.assign(link, { status: "linked", linkedAt: this.now, relinked: true });
  }

  sent(path: string): unknown[] {
    return this.exchanges.filter((e) => e.path === path).map((e) => e.request);
  }

  /** Whether the last request's answer is to be lost on the way back. */
  private responseLost(): boolean {
    return this.loseResponse;
  }

  /** Waits for `hold`, or rejects like `fetch` when `signal` aborts first. */
  private async heldUnlessAborted(
    hold: Promise<void>,
    signal: AbortSignal | null | undefined,
  ): Promise<void> {
    const aborted = () => {
      this.detectAborts += 1;
      return new DOMException("The operation was aborted.", "AbortError");
    };
    if (signal?.aborted === true) throw aborted();
    await new Promise<void>((resolve, reject) => {
      const onAbort = () => {
        reject(aborted());
      };
      signal?.addEventListener("abort", onAbort, { once: true });
      void hold.then(() => {
        signal?.removeEventListener("abort", onAbort);
        resolve();
      });
    });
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
    if (this.bodyHold && /^\/mail\/messages\/[^/]+\/body$/.test(path)) await this.bodyHold;
    if (this.imagesHold && /^\/mail\/messages\/[^/]+\/images$/.test(path)) await this.imagesHold;
    if (this.conversationHold && /^\/mail\/conversations\/[^/]+$/.test(path))
      await this.conversationHold;
    if (this.listHold && /^\/mail\/folders\/[^/]+\/conversations\?/.test(path)) await this.listHold;
    const method = (init.method ?? "GET").toUpperCase();
    if (method === "POST" && path === "/setup/mail-server/detect") {
      const trouble = this.nextDetectTrouble;
      this.nextDetectTrouble = null;
      if (trouble === "network") throw new TypeError("Failed to fetch");
      if (trouble !== null)
        return new Response(JSON.stringify({ code: "internal", message: "Something failed." }), {
          status: trouble,
          headers: { "Content-Type": "application/json" },
        });
      if (this.detectHold) await this.heldUnlessAborted(this.detectHold, init.signal);
    }
    if (method === "POST" && path === "/setup/mail-server/look-up" && this.lookupHold)
      await this.heldUnlessAborted(this.lookupHold, init.signal);
    if (method === "POST" && /^\/mail\/accounts\/[^/]+\/drafts$/.test(path)) {
      this.draftSaveStarts += 1;
      if (this.draftHold) await this.draftHold;
      if (this.nextDraftSaves[0] === "network") {
        this.nextDraftSaves.shift();
        throw new TypeError("Failed to fetch");
      }
    }
    const headers = new Headers(init.headers);
    let request: unknown = undefined;
    let answer: Answer;
    // A calendar file for an import is sent as text, never read as JSON.
    const calendarFile =
      method === "POST" &&
      /^\/mail\/calendars\/[^/]+\/import(\?|$)/.test(path) &&
      (headers.get("Content-Type") ?? "").split(";")[0]?.trim() === "text/calendar";
    if (typeof init.body === "string") {
      if (calendarFile) {
        // Its name comes in a header, percent-encoded (never in the address).
        const named = headers.get("X-File-Name") ?? "";
        let fileName: string;
        try {
          fileName = decodeURIComponent(named);
        } catch {
          fileName = named;
        }
        request = { calendarFile: init.body, fileName };
      } else
        try {
          request = JSON.parse(init.body);
        } catch {
          request = init.body;
        }
    }
    this.loseResponse = false;
    if (
      init.body !== undefined &&
      !calendarFile &&
      headers.get("Content-Type") !== "application/json"
    ) {
      answer = err(415, "unsupported_media_type", "Send the body as application/json.");
    } else {
      answer = this.handle(method, path, headers.get("X-CSRF-Token"), request);
    }
    this.exchanges.push({
      method,
      path,
      request,
      status: answer.status,
      response: answer.body,
      byItself: headers.get(PASSIVE_HEADER) === "1",
    });
    // The request was carried out, but the answer never reaches the browser.
    if (this.responseLost()) throw new TypeError("Failed to fetch");
    if (answer.file)
      return new Response(answer.file, { status: answer.status, headers: answer.headers ?? {} });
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
        return this.withSetup(csrf, true, (token) => this.detect(token, body));
      case "POST /setup/mail-server/look-up":
        return this.withSetup(csrf, true, (token) => this.lookUp(token, body));
      case "POST /setup/sso/test":
        return this.withSetup(csrf, true, (token) => this.testSso(token, body));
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
      case "POST /auth/password":
        return this.withSession(csrf, true, (_token, s) => this.changePassword(s, body));
      case "POST /auth/passkey/begin":
        return this.passkeySignInBegin();
      case "POST /auth/passkey/finish":
        return this.passkeySignInFinish(body);
      default:
        if (path === "/auth/two-step" || path.startsWith("/auth/two-step/"))
          return this.pendingRoute(method, path, csrf, body);
        if (/^\/admin\/people\/[^/]+\/password-link(\/withdraw)?$/.test(path))
          return this.withSession(csrf, method !== "GET", (_token, session) =>
            this.passwordLinkState.adminRoute(method, path, body, this.passwordLinkCaller(session)),
          );
        if (path === "/set-password/check" || path === "/set-password/set")
          return this.passwordLinkState.publicRoute(method, path, body);
        if (
          path === "/account/password-link-notice" ||
          path === "/account/password-link-notice/dismiss"
        )
          return this.withSession(csrf, method !== "GET", (_token, session) =>
            this.passwordLinkState.noticeRoute(
              method,
              path,
              this.accounts.find((a) => a.email === session.email)?.id ?? "",
            ),
          );
        if (path === "/admin/passkeys" || /^\/admin\/people\/[^/]+\/passkeys(\/|$)/.test(path))
          return this.withSession(csrf, method !== "GET", (_token, session) =>
            this.passkeyAdminRoute(method, path, session, body),
          );
        if (
          path === "/admin/people" ||
          path.startsWith("/admin/people/") ||
          path === "/admin/devices" ||
          path.startsWith("/admin/devices/")
        )
          return this.withSession(csrf, method !== "GET", (_token, session) =>
            this.peopleState.adminRoute(method, path, body, this.peopleCaller(session)),
          );
        if (path === "/account/devices" && method === "GET")
          return this.withSession(csrf, false, (_token, session) =>
            this.peopleState.ownDevices(this.peopleCaller(session)),
          );
        // The desktop app's side of linking (POST /device-links, …/poll) is public on the
        // server, authenticated by its poll token, not a session. The fake does not play
        // the desktop app: it answers 404 there before any session check, so a later test
        // against it fails plainly instead of with a misleading 401.
        if (path === "/device-links" || /^\/device-links\/[^/]+\/poll$/.test(path))
          return err(404, "not_found", "No such API endpoint");
        if (path.startsWith("/device-links/"))
          return this.withSession(csrf, method !== "GET", (_token, session) =>
            this.peopleState.linkRoute(method, path, body, this.peopleCaller(session)),
          );
        if (path === "/account/shared-mailboxes" || path.startsWith("/account/shared-mailboxes/"))
          return this.withSession(csrf, method !== "GET", (_token, session) =>
            this.sharedMailboxes.accountRoute(method, path, this.mailcowCaller(session)),
          );
        if (
          path === "/account/mailbox" ||
          path.startsWith("/account/mailbox/") ||
          path === "/account/sign-in-methods" ||
          path.startsWith("/account/single-sign-on-mailbox") ||
          path.startsWith("/account/sso/")
        )
          return this.withSession(csrf, method !== "GET", (_token, session) =>
            this.linksRoute(method, path, body, session),
          );
        if (
          path === "/account/passkeys" ||
          path.startsWith("/account/passkeys/") ||
          path.startsWith("/account/confirm/passkey/")
        )
          return this.withSession(csrf, method !== "GET", (token, session) =>
            this.passkeyAccountRoute(method, path, token, session, body),
          );
        if (path.startsWith("/account/"))
          return this.withSession(csrf, method !== "GET", (token, session) =>
            this.accountRoute(method, path, token, session, body),
          );
        if (path === "/admin/settings/general")
          return this.withSession(csrf, method !== "GET", (_token, session) =>
            this.generalRoute(method, session, body),
          );
        if (path === "/admin/two-step" || path.startsWith("/admin/two-step/"))
          return this.withSession(csrf, method !== "GET", (_token, session) =>
            this.adminRoute(method, path, session, body),
          );
        if (path === "/admin/single-sign-on" || path.startsWith("/admin/single-sign-on/"))
          return this.withSession(csrf, method !== "GET", (_token, session) =>
            this.ssoAdminRoute(method, path, session, body),
          );
        if (path.startsWith("/mail/"))
          return this.withSession(csrf, method !== "GET", (_token, session) =>
            this.mailRoute(method, path, session, body),
          );
        if (path === "/admin/mailcow" || path.startsWith("/admin/mailcow/"))
          return this.withSession(csrf, method !== "GET", (_token, session) =>
            this.mailcowServer.adminRoute(method, path, this.mailcowCaller(session), body),
          );
        if (path === "/admin/shared-mailboxes" || path.startsWith("/admin/shared-mailboxes/"))
          return this.withSession(csrf, method !== "GET", (_token, session) =>
            this.sharedMailboxes.adminRoute(method, path, this.mailcowCaller(session), body),
          );
        if (path.startsWith("/mailbox-password/"))
          return this.mailcowServer.publicRoute(method, path, body);
        return err(404, "not_found", "No such API endpoint");
    }
  }

  private token(): string {
    const token = `token-${String(this.nextToken)}`;
    this.nextToken += 1;
    return token;
  }

  private csrfFor(purpose: "setup" | "session" | "pending", token: string): string {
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

  /**
   * Detect Settings like the server (src/api/setup.rs): the same refusals for IP
   * addresses and the same limits. Names are not looked up; see {@link fakeDetection}.
   */
  private detect(token: string, body: unknown): Answer {
    if (
      !isObject(body) ||
      typeof body.host !== "string" ||
      Object.keys(body).some((k) => k !== "host" && k !== "privateNetwork") ||
      (body.privateNetwork !== undefined && typeof body.privateNetwork !== "boolean")
    )
      return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
    const host = detectHost(body.host);
    if (!host)
      return err(422, "validation_failed", "Some values need attention.", {
        fields: [
          {
            field: "host",
            code: "invalid",
            message: "Enter a host name such as mail.example.com, without https:// or a path.",
          },
        ],
      });
    if (this.options.detectBusy)
      return err(429, "rate_limited", "A detection is already running. Wait for it to finish.", {
        retryAfterSeconds: 5,
      });
    return this.countDetection(token) ?? ok(fakeDetection(host, body.privateNetwork === true));
  }

  /** The limits Detect Settings and Test Connection share: a refusal, or null and counted. */
  private countDetection(token: string): Answer | null {
    // All three limits are checked before any is counted, like `hit_detection_limits`.
    const session = this.detectionsBySession.get(token) ?? 0;
    if (
      session >= DETECTIONS_PER_SESSION ||
      this.detectionsFromAddress >= DETECTIONS_PER_ADDRESS ||
      this.detectionsOnServer >= DETECTIONS_ON_SERVER
    )
      return err(429, "rate_limited", "Too many attempts. Wait and try again.", {
        retryAfterSeconds: 900,
      });
    this.detectionsBySession.set(token, session + 1);
    this.detectionsFromAddress += 1;
    this.detectionsOnServer += 1;
    return null;
  }

  /** Like `look_up_mail_settings`: no `privateNetwork`, 10 per setup session. */
  private lookUp(token: string, body: unknown): Answer {
    if (!isObject(body) || typeof body.email !== "string" || Object.keys(body).length !== 1)
      return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
    const email = body.email.trim();
    const at = email.lastIndexOf("@");
    const domain = at > 0 ? email.slice(at + 1).toLowerCase() : "";
    if (!isHost(domain) || !domain.includes(".") || /\s/.test(email))
      return err(422, "validation_failed", "Some values need attention.", {
        fields: [
          {
            field: "email",
            code: "invalid",
            message: "Enter a full email address, such as name@example.com.",
          },
        ],
      });
    if (this.nextLookupBusy) {
      this.nextLookupBusy = false;
      return err(
        429,
        "rate_limited",
        "A lookup or detection is already running. Wait for it to finish.",
        { retryAfterSeconds: 5 },
      );
    }
    const count = this.lookupsBySession.get(token) ?? 0;
    if (count >= 10)
      return err(
        429,
        "rate_limited",
        "Too many lookups in a short time. Try again later, or enter the servers yourself.",
        { retryAfterSeconds: 900 },
      );
    this.lookupsBySession.set(token, count + 1);
    const answer = this.nextLookup ?? fakeLookup(domain);
    this.nextLookup = null;
    return ok(answer);
  }

  private testSso(token: string, body: unknown): Answer {
    const request = body as Partial<SsoTestRequest>;
    if (request.type !== "google" && !isHttps(request.issuer ?? ""))
      return err(422, "validation_failed", "Some values need attention.", {
        fields: [
          {
            field: "issuer",
            code: "invalid",
            message: "The address must start with https://.",
          },
        ],
      });
    return (
      this.countDetection(token) ??
      ok({
        outcome: this.options.ssoTest ?? ("connected" as const),
        publicUrlSet: this.options.ssoAvailable !== false,
      })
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
    this.twoStepPolicy = methods.localAccounts.twoStepPolicy;
    this.accounts.push({
      id: "u-admin",
      role: "administrator",
      name: admin.name.trim(),
      email: normaliseEmail(admin.email),
      password: admin.password,
      signsInWith: "local_accounts",
      twoStepAtFirstSignIn: admin.twoStepAtFirstSignIn,
      passwordChangedAt: this.now,
      twoStep: freshTwoStep(),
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
    return this.afterPassword(normaliseEmail(admin.email), "standard", "local_accounts");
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
              available: this.options.ssoAvailable !== false,
            }))
          : [],
      },
    };
  }

  private newSession(
    email: string,
    kind: Session["kind"],
    method: SessionMethod,
    secondStep: SecondStep,
  ): string {
    const token = this.token();
    this.sessions.set(token, {
      id: `s-${token}`,
      email: normaliseEmail(email),
      kind,
      method,
      secondStep,
      label: THIS_BROWSER,
      clientIp: THIS_IP,
      createdAt: this.now,
      lastSeenAt: this.now,
      // As the server: signing in counts, unless the code was skipped or it is the
      // recovery sign-in.
      confirmedUntil:
        kind === "recovery" || secondStep === "trusted_browser" ? 0 : this.now + PROOF_LIFETIME,
    });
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
        twoStepEnabled: account ? isOn(account) : false,
      },
      session: {
        kind: session.kind,
        expiresAt: this.now + lifetime,
        idleExpiresAt: this.now + (session.kind === "recovery" ? 900 : 12 * 3600),
        method: session.method,
        secondStep: session.secondStep,
      },
      csrfToken: this.csrfFor("session", token),
    };
  }

  // ------------------------------------------------------------ two-step: sign-in

  /** Whether the server asks for a code after this first factor. */
  private asksAfter(method: SessionMethod): boolean {
    if (method === "mailbox_login") return this.askAfterMailboxLogin;
    return method !== "single_sign_on";
  }

  /** Why the policy requires two-step verification for this person, or null. */
  private requiredFor(account: Account): "administrators" | "everyone" | null {
    if (this.twoStepPolicy === "optional") return null;
    if (account.role === "administrator") return "administrators";
    if (this.twoStepPolicy !== "everyone") return null;
    const method: SessionMethod = account.signsInWith;
    return this.asksAfter(method) ? "everyone" : null;
  }

  /**
   * After a right password: 200 with a session when no second step is needed (or this
   * browser is trusted), else 202 with a pending sign-in.
   */
  private afterPassword(email: string, kind: Session["kind"], method: SessionMethod): Answer {
    const account = this.accounts.find((a) => a.email === email);
    if (!account) return err(500, "internal", "Lost account.");
    // A blocked person gets the same answer as a wrong password (decision 10).
    if (account.blocked === true)
      return err(401, "invalid_credentials", "The email address or password is incorrect.");
    const firstFactor: SessionMethod = kind === "recovery" ? "recovery" : method;
    const asks = kind === "recovery" || this.asksAfter(method);
    if (isOn(account) && asks) {
      const trusted = this.trustedFor(email);
      if (kind === "standard" && trusted) {
        trusted.lastUsedAt = this.now;
        return this.openSession(email, kind, firstFactor, "trusted_browser");
      }
      return this.startPending(email, kind, firstFactor, "code", null);
    }
    const required = this.requiredFor(account) ?? (account.twoStepAtFirstSignIn ? "you" : null);
    // D9: off but required, with a usable key kept (after Turn Off): the key is asked for
    // and turns it on; set-up is offered only to people without one.
    if (!isOn(account) && required && asks)
      return this.keyStepOffered(account)
        ? this.startPending(email, kind, firstFactor, "code", required)
        : this.startPending(email, kind, firstFactor, "set_up", required);
    return this.openSession(email, kind, firstFactor, "none");
  }

  /** A key is offered as the second step: available, allowed, and one is usable. */
  private keyStepOffered(account: Account): boolean {
    const pk = this.passkeyState;
    return pk.available && pk.secondStep && pk.usableOf(account.id).length > 0;
  }

  /** The valid trusted-browser record of this browser for `email`, or null. */
  private trustedFor(email: string): Trusted | null {
    if (!this.allowTrustedBrowsers || !this.jar.trusted) return null;
    const record = this.trusted.get(this.jar.trusted);
    return record && record.email === email && record.expiresAt > this.now ? record : null;
  }

  private startPending(
    email: string,
    kind: Pending["kind"],
    method: SessionMethod,
    stage: Pending["stage"],
    requiredFor: Pending["requiredFor"],
  ): Answer {
    // As the server: a session already open in this browser stays until the new sign-in
    // has finished (opening its session ends the old one).
    if (this.jar.pending) this.pendings.delete(this.jar.pending);
    const token = this.token();
    this.pendings.set(token, {
      email,
      kind,
      method,
      stage,
      requiredFor,
      codesReason: null,
      expiresAt: this.now + (stage === "set_up" ? SET_UP_LIFETIME : PENDING_LIFETIME),
    });
    this.jar.pending = token;
    return { status: 202, body: this.pendingBody(token) };
  }

  private pendingBody(token: string): unknown {
    const p = this.pendings.get(token);
    const account = this.accounts.find((a) => a.email === p?.email);
    if (!p || !account) return null;
    return {
      stage: p.stage,
      user: { name: account.name, email: account.email },
      method: p.method,
      kind: p.kind,
      trustBrowserOffered: this.allowTrustedBrowsers && p.kind === "standard",
      requiredFor: p.stage === "set_up" ? p.requiredFor : null,
      codesReason: p.stage === "codes" ? p.codesReason : null,
      securityKeyOffered:
        p.stage === "code"
          ? this.keyStepOffered(account)
          : p.stage === "set_up" && this.passkeyState.available && this.passkeyState.secondStep,
      codeOffered: p.stage === "code" && isOn(account),
      appOffered: p.stage === "code" && account.twoStep.secret !== null,
      expiresAt: p.expiresAt,
      csrfToken: this.csrfFor("pending", token),
    };
  }

  private endPending(): void {
    if (this.jar.pending) this.pendings.delete(this.jar.pending);
    this.jar.pending = null;
  }

  /**
   * Checks a 6-digit code against `key`: the current time step ±1; a step at or before the
   * last accepted one is "already used". Wrong codes count towards the account's lock.
   */
  private checkCode(account: Account, key: string, code: unknown): Answer | null {
    const wait = this.codeLockout.retryAfter(account.email, this.now);
    if (wait !== null)
      return err(429, "rate_limited", "Too many attempts. Wait and try again.", {
        retryAfterSeconds: wait,
      });
    const value = typeof code === "string" ? code : "";
    const now = totpStep(this.now);
    const step = /^\d{6}$/.test(value)
      ? [now - 1, now, now + 1].find((s) => totpAt(key, s) === value)
      : undefined;
    if (step === undefined) {
      this.codeLockout.fail(account.email, this.now);
      return err(422, "invalid_code", "That code is not right.");
    }
    if (step <= account.twoStep.lastStep)
      return err(422, "code_already_used", "That code was already used.");
    this.codeLockout.succeed(account.email);
    account.twoStep.lastStep = step;
    account.twoStep.lastUsedAt = this.now;
    return null;
  }

  private wrongStep(): Answer {
    return err(409, "wrong_step", "This step does not fit the sign-in.");
  }

  private setupBody(account: Account, key: string, expiresAt: number): unknown {
    const host = "webmail.example.test";
    const issuer = `WeMailIt (${host})`;
    const label = encodeURIComponent(`${issuer}:${account.email}`);
    return {
      setupKey: key,
      otpauthUri: `otpauth://totp/${label}?secret=${key}&issuer=${encodeURIComponent(issuer)}&algorithm=SHA1&digits=6&period=30`,
      account: account.email,
      issuer,
      algorithm: "SHA1",
      digits: 6,
      period: 30,
      expiresAt,
    };
  }

  /** `/auth/two-step*`: the pending sign-in (access class PendingSignIn). */
  private pendingRoute(method: string, path: string, csrf: string | null, body: unknown): Answer {
    const token = this.jar.pending;
    const p = token ? this.pendings.get(token) : undefined;
    if (!token || !p || p.expiresAt <= this.now) {
      this.endPending();
      return err(401, "unauthenticated", "Sign in to continue.");
    }
    if (method !== "GET" && csrf !== this.csrfFor("pending", token)) return this.csrfRejected();
    const account = this.accounts.find((a) => a.email === p.email);
    if (!account) return err(401, "unauthenticated", "Sign in to continue.");
    const input = isObject(body) ? body : {};
    switch (`${method} ${path}`) {
      case "GET /auth/two-step":
        return ok(this.pendingBody(token));
      case "POST /auth/two-step/code": {
        if (p.stage !== "code" || !account.twoStep.secret) return this.wrongStep();
        const problem = this.checkCode(account, account.twoStep.secret, input.code);
        if (problem) return problem;
        this.endPending();
        if (input.trustBrowser === true && this.allowTrustedBrowsers && p.kind === "standard") {
          const id = this.token();
          this.trusted.set(id, {
            id: `b-${id}`,
            email: account.email,
            label: THIS_BROWSER,
            createdAt: this.now,
            expiresAt: this.now + TRUSTED_LIFETIME,
            lastUsedAt: null,
          });
          this.jar.trusted = id;
        }
        return this.openSession(account.email, p.kind, p.method, "code");
      }
      case "POST /auth/two-step/recovery-code": {
        if (p.stage !== "code" || !isOn(account)) return this.wrongStep();
        const wait = this.codeLockout.retryAfter(account.email, this.now);
        if (wait !== null)
          return err(429, "rate_limited", "Too many attempts. Wait and try again.", {
            retryAfterSeconds: wait,
          });
        const code = normaliseRecoveryCode(typeof input.code === "string" ? input.code : "");
        const index = account.twoStep.recoveryCodes.indexOf(code);
        if (index < 0) {
          this.codeLockout.fail(account.email, this.now);
          return err(422, "invalid_code", "That recovery code is not right.");
        }
        this.codeLockout.succeed(account.email);
        account.twoStep.recoveryCodes.splice(index, 1);
        const left = account.twoStep.recoveryCodes.length;
        if (left === 0) {
          p.stage = "codes";
          p.codesReason = "none_left";
          p.expiresAt = this.now + SET_UP_LIFETIME;
          return ok({ recoveryCodesLeft: 0, session: null });
        }
        this.endPending();
        const answer = this.openSession(account.email, p.kind, p.method, "recovery_code");
        return ok({ recoveryCodesLeft: left, session: answer.body });
      }
      case "POST /auth/two-step/setup": {
        if (p.stage !== "set_up") return this.wrongStep();
        account.twoStep.setupSecret = this.keyFor(account.email, this.nextSecret++);
        return ok(this.setupBody(account, account.twoStep.setupSecret, p.expiresAt));
      }
      case "POST /auth/two-step/setup/confirm": {
        const key = account.twoStep.setupSecret;
        if (p.stage !== "set_up" || !key) return this.wrongStep();
        const problem = this.checkCode(account, key, input.code);
        if (problem) return problem;
        this.turnOn(account, key);
        p.stage = "codes";
        p.codesReason = "set_up";
        p.expiresAt = this.now + SET_UP_LIFETIME;
        return ok({ codes: this.recoveryCodesOf(account.email) });
      }
      case "POST /auth/two-step/recovery-codes": {
        if (p.stage !== "codes") return this.wrongStep();
        account.twoStep.recoveryCodes = this.makeRecoveryCodes(account.email);
        return ok({ codes: this.recoveryCodesOf(account.email) });
      }
      case "POST /auth/two-step/finish": {
        if (p.stage !== "codes") return this.wrongStep();
        if (input.savedCodes !== true)
          return err(422, "validation_failed", "Some values need attention.", {
            fields: [
              {
                field: "savedCodes",
                code: "required",
                message: "Confirm that you saved the codes.",
              },
            ],
          });
        // New codes must be made first (after the last recovery code, or after a key
        // turned two-step verification on).
        if (account.twoStep.recoveryCodes.length === 0) return this.wrongStep();
        this.endPending();
        const second: SecondStep =
          p.second ?? (p.codesReason === "none_left" ? "recovery_code" : "code");
        return this.openSession(account.email, p.kind, p.method, second, {
          passkeyId: p.passkeyId ?? null,
          keyStepId: p.keyId ?? null,
        });
      }
      case "POST /auth/two-step/cancel":
        this.endPending();
        return { status: 204 };
      case "POST /auth/two-step/security-key/begin":
        return this.keyStepBegin(token, p, account);
      case "POST /auth/two-step/security-key/finish":
        return this.keyStepFinish(token, p, account, input);
      case "POST /auth/two-step/setup/security-key/begin":
        return this.setUpKeyBegin(token, p, account, input);
      case "POST /auth/two-step/setup/security-key/finish":
        return this.setUpKeyFinish(token, p, account, input);
      default:
        return err(404, "not_found", "No such API endpoint");
    }
  }

  private turnOn(account: Account, key: string): void {
    const wasOn = account.twoStep.secret !== null;
    account.twoStep.secret = key;
    account.twoStep.setupSecret = null;
    account.twoStep.enabledAt = wasOn ? account.twoStep.enabledAt : this.now;
    account.twoStepAtFirstSignIn = false;
    if (!wasOn) account.twoStep.recoveryCodes = this.makeRecoveryCodes(account.email);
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
        a.password !== "" &&
        a.password === body.password &&
        (a.passwordStoppedAt ?? null) === null &&
        (kind === "standard" || a.role === "administrator"),
    );
    if (!account) {
      lockout.fail(email, this.now);
      return err(401, "invalid_credentials", "The email address or password is incorrect.");
    }
    lockout.succeed(email);
    return this.afterPassword(email, kind, "local_accounts");
  }

  private openSession(
    email: string,
    kind: Session["kind"],
    method: SessionMethod,
    secondStep: SecondStep,
    keys: { passkeyId?: string | null; keyStepId?: string | null } = {},
  ): Answer {
    if (this.jar.session) this.sessions.delete(this.jar.session);
    this.endPending();
    const token = this.newSession(email, kind, method, secondStep);
    this.jar.session = token;
    const session = this.sessions.get(token);
    if (!session) return err(500, "internal", "Lost session.");
    session.passkeyId = keys.passkeyId ?? null;
    session.keyStepId = keys.keyStepId ?? null;
    return ok(this.sessionBody(token, session));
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
        signsInWith: "mailbox_login",
        twoStepAtFirstSignIn: false,
        passwordChangedAt: null,
        twoStep: freshTwoStep(),
      });
    if (!this.mailboxes.has(email)) {
      const box = fakeMailbox(email, !this.noDraftsFolder, this.plainFolder);
      if (this.calendar.withInvitations) {
        box.conversations.push(...invitationConversations(email));
        this.calendar.seedInvitations(email);
      }
      this.mailboxes.set(email, box);
    }
    return this.afterPassword(email, "standard", "mailbox_login");
  }

  /** `POST /auth/password` (WeMailIt passwords only): signs out every other session. */
  private changePassword(session: Session, body: unknown): Answer {
    const account = this.accounts.find((a) => a.email === session.email);
    if (!account || !isObject(body) || typeof body.currentPassword !== "string")
      return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
    const next = typeof body.newPassword === "string" ? body.newPassword : "";
    const fields: FieldProblem[] = [];
    if (account.signsInWith !== "local_accounts" || body.currentPassword !== account.password)
      fields.push({
        field: "currentPassword",
        code: "incorrect",
        message: "The current password is not right.",
      });
    else if (charCount(next) < 12)
      fields.push({ field: "newPassword", code: "policy", message: "Use at least 12 characters." });
    else if (next.trim().toLowerCase() === account.email)
      fields.push({
        field: "newPassword",
        code: "policy",
        message: "The password cannot be your email address.",
      });
    if (fields.length > 0)
      return err(422, "validation_failed", "Some values need attention.", { fields });
    account.password = next;
    account.passwordChangedAt = this.now;
    account.passwordStoppedAt = null;
    // Reset WeMailIt Password D12: the person's own change stops an open link.
    this.passwordLinkState.withdrawFor(account.id, account.email, "password_changed");
    for (const [t, s] of this.sessions) if (s.email === account.email) this.sessions.delete(t);
    for (const [t, b] of this.trusted) if (b.email === account.email) this.trusted.delete(t);
    const fresh = this.newSession(account.email, session.kind, session.method, session.secondStep);
    this.jar.session = fresh;
    const s = this.sessions.get(fresh);
    if (!s) return err(500, "internal", "Lost session.");
    // D28: this session may review the person's keys once, within 15 minutes.
    // Never the recovery sign-in: it cannot remove keys.
    if (s.kind !== "recovery") s.reviewUntil = this.now + 900;
    return ok(this.sessionBody(fresh, s));
  }

  // ------------------------------------------------------------ people and devices

  private hostPerson(a: Account): HostPerson {
    return {
      id: a.id,
      name: a.name,
      email: a.email,
      role: a.role,
      hasPassword: a.password !== "",
      singleSignOn: this.ssoLinks.has(a.id) || a.signsInWith === "single_sign_on",
      twoStepOn: isOn(a),
      blocked: a.blocked === true,
      passkey: this.passkeyState.keysOf(a.id).some((k) => k.use === "sign_in"),
    };
  }

  /** Ends every session and trusted browser of the person; how many sessions ended. */
  private endSessionsOf(email: string): number {
    let ended = 0;
    for (const [t, s] of this.sessions)
      if (s.email === email) {
        this.sessions.delete(t);
        ended += 1;
      }
    for (const [t, b] of this.trusted) if (b.email === email) this.trusted.delete(t);
    if (this.jar.session && !this.sessions.has(this.jar.session)) this.jar.session = null;
    return ended;
  }

  /** The caller of a Reset WeMailIt Password route, from the session. */
  private passwordLinkCaller(session: Session): PasswordLinkCaller {
    const a = this.accounts.find((x) => x.email === session.email);
    return {
      id: a?.id ?? "",
      name: a?.name ?? session.email,
      email: session.email,
      administrator: a?.role === "administrator" && a.blocked !== true,
      recovery: session.kind === "recovery",
      proofFresh: this.proofOk(session),
    };
  }

  private peopleHost(): PeopleHost {
    return {
      now: () => this.now,
      people: () => this.accounts.map((a) => this.hostPerson(a)),
      addPerson: (name, email) => {
        if (this.accounts.some((a) => a.email === email)) return null;
        const account: Account = {
          id: `u${String(this.accounts.length + 1)}`,
          role: "user",
          name,
          email,
          password: "",
          signsInWith: "mailbox_login",
          twoStepAtFirstSignIn: false,
          passwordChangedAt: null,
          twoStep: freshTwoStep(),
        };
        this.accounts.push(account);
        return this.hostPerson(account);
      },
      setBlocked: (id, blocked) => {
        const account = this.accounts.find((a) => a.id === id);
        if (!account) return 0;
        account.blocked = blocked;
        if (!blocked) return 0;
        // Reset WeMailIt Password D9: Block Person withdraws an open password link.
        const by = this.jar.session ? this.sessions.get(this.jar.session)?.email : undefined;
        this.passwordLinkState.withdrawFor(account.id, by ?? "system", "blocked");
        return this.endSessionsOf(account.email);
      },
      sessionsOf: (email) =>
        [...this.sessions.values()]
          .filter((s) => s.email === email)
          .map((s) => ({ label: s.label, method: s.method, lastSeenAt: s.lastSeenAt })),
    };
  }

  /** `/account/mailbox*`, `/account/sign-in-methods`, `/account/sso/*` (see fakeLinks.ts). */
  private linksRoute(method: string, path: string, body: unknown, session: Session): Answer {
    const account = this.accounts.find((a) => a.email === session.email);
    if (!account) return err(401, "unauthenticated", "Sign in to continue.");
    if (path.startsWith("/account/single-sign-on-mailbox")) {
      const provider = this.signIn.sso[0];
      return this.ssoMail.route(
        method,
        path,
        account.email,
        session.kind === "recovery",
        provider &&
          (session.method === "single_sign_on" ||
            (this.linksState.ssoLinks.get(account.email)?.size ?? 0) > 0 ||
            this.ssoLinks.get(account.id)?.status === "linked")
          ? { name: provider.buttonName, mailAccess: this.ssoSettings().mailAccess }
          : null,
      );
    }
    return this.linksState.route(method, path, body, {
      email: account.email,
      administrator: account.role === "administrator",
      method: session.method,
      recovery: session.kind === "recovery",
      proofFresh: this.proofOk(session),
      hasPassword: account.password !== "",
      passwordSignInOn: this.signIn.local,
      mailboxLoginOn: this.signIn.mailbox,
      // As the server: Mailbox Login's domains apply even while it is off.
      allowedDomains: this.signIn.mailboxDomains,
      // The fake keeps no separate switch: single sign-on is off when no provider is set.
      ssoOn: this.signIn.sso.length > 0,
      ssoProviders: this.signIn.sso.map((p) => ({ id: p.slug, name: p.buttonName })),
      administratorsMayUseSso: this.ssoAllowAdministrators,
      linkToMe: this.mailcowServer.mailAccountsOf(account.email),
      otherAddresses: this.accounts.filter((a) => a !== account).map((a) => a.email),
      checkLinkProof: (password, code) => this.linkProofProblem(account, password, code),
    });
  }

  /**
   * Confirm It Is You for linking single sign-on, as the server checks it: the WeMailIt
   * password, and the code (or a recovery code) when two-step verification is on.
   */
  private linkProofProblem(account: Account, password: unknown, code: unknown): Answer | null {
    const invalid = (name: string, reason: string, message: string) =>
      err(422, "validation_failed", "Some values need attention.", {
        fields: [{ field: name, code: reason, message }],
      });
    if (typeof password !== "string" || password === "")
      return invalid("password", "required", "Enter your WeMailIt password to confirm it is you.");
    const secret = account.twoStep.secret;
    if (secret && (typeof code !== "string" || code === ""))
      return invalid(
        "code",
        "required",
        "Enter a code from your authenticator app to confirm it is you.",
      );
    const wait = this.loginLockout.retryAfter(account.email, this.now);
    if (wait !== null)
      return err(429, "rate_limited", "Too many attempts. Wait and try again.", {
        retryAfterSeconds: wait,
      });
    if (password !== account.password) {
      this.loginLockout.fail(account.email, this.now);
      return invalid("password", "incorrect", "The password is incorrect.");
    }
    this.loginLockout.succeed(account.email);
    if (secret && typeof code === "string") {
      const recovery = normaliseRecoveryCode(code);
      const index = account.twoStep.recoveryCodes.indexOf(recovery);
      if (recovery.length === 10 && index >= 0) account.twoStep.recoveryCodes.splice(index, 1);
      else return this.checkCode(account, secret, code);
    }
    return null;
  }

  private peopleCaller(session: Session): PeopleCaller {
    const account = this.accounts.find((a) => a.email === session.email);
    const person: HostPerson = account
      ? this.hostPerson(account)
      : {
          id: "",
          name: "",
          email: session.email,
          role: "user",
          hasPassword: false,
          singleSignOn: false,
          twoStepOn: false,
          blocked: true,
        };
    return {
      person,
      recovery: session.kind === "recovery",
      proofFresh: this.proofOk(session),
      sessionId: session.id,
    };
  }

  // ------------------------------------------------------------ account security

  private proofOk(session: Session): boolean {
    return session.confirmedUntil > this.now;
  }

  private confirmRequired(): Answer {
    return err(403, "confirm_required", "Confirm it is you first.");
  }

  /** Your own authenticator app and recovery codes: a code typed just now, with an app. */
  private codeProofMissing(account: Account, session: Session): Answer | null {
    if (!account.twoStep.secret) return this.proofOk(session) ? null : this.confirmRequired();
    if ((session.codeConfirmedUntil ?? 0) > this.now) return null;
    return err(403, "confirm_code_required", "Confirm it is you with a code first.");
  }

  /**
   * As the server: a single sign-on session signs in at its provider again, where that can
   * confirm; with two-step verification on, a code (or a recovery code); else the WeMailIt password when the person has one; else the mailbox password
   * in a Mailbox Login session; else (single sign-on) none.
   */
  private confirmKind(account: Account, session: Session): ConfirmKind {
    if (session.method === "single_sign_on" && this.ssoConfirms && this.signIn.sso.length > 0)
      return "provider";
    if (isOn(account)) return "code";
    if (session.method === "local_accounts" || session.kind === "recovery") return "password";
    if (session.method === "mailbox_login")
      return account.password ? "password" : "mailbox_password";
    return "unavailable";
  }

  private sessionsOf(email: string, currentToken: string): unknown[] {
    return [...this.sessions.entries()]
      .filter(([, s]) => s.email === email)
      .sort(([ta, a], [tb, b]) =>
        ta === currentToken ? -1 : tb === currentToken ? 1 : b.createdAt - a.createdAt,
      )
      .map(([t, s]) => ({
        id: s.id,
        label: s.label,
        current: t === currentToken,
        kind: s.kind,
        method: s.method,
        secondStep: s.secondStep,
        passkey: s.passkeyId != null,
        createdAt: s.createdAt,
        lastSeenAt: s.lastSeenAt,
        clientIp: s.clientIp,
      }));
  }

  private securityBody(account: Account, token: string, session: Session): unknown {
    const two = account.twoStep;
    const browsers = [...this.trusted.entries()]
      .filter(([, b]) => b.email === account.email && b.expiresAt > this.now)
      .map(([t, b]) => ({
        id: b.id,
        label: b.label,
        createdAt: b.createdAt,
        expiresAt: b.expiresAt,
        lastUsedAt: b.lastUsedAt,
        thisBrowser: t === this.jar.trusted,
      }));
    return {
      user: { name: account.name, email: account.email, role: account.role },
      session: { method: session.method, kind: session.kind },
      policy: this.twoStepPolicy,
      twoStep: {
        enabled: isOn(account),
        // The app's dates: null when the person has no app (on with keys only).
        enabledAt: two.secret ? two.enabledAt : null,
        lastUsedAt: two.secret ? two.lastUsedAt : null,
        required: this.requiredFor(account) !== null,
        askedAfterThisSignIn: session.kind === "recovery" || this.asksAfter(session.method),
        recoveryCodesLeft: isOn(account) ? two.recoveryCodes.length : null,
        trustedBrowsersAllowed: this.allowTrustedBrowsers,
        trustedBrowsers: browsers,
      },
      password: {
        kind:
          account.signsInWith === "local_accounts"
            ? "wemailit"
            : account.signsInWith === "mailbox_login"
              ? "mailbox"
              : "single_sign_on",
        changedAt: account.passwordChangedAt,
      },
      sessions: this.sessionsOf(account.email, token),
      confirm: {
        kind: this.confirmKind(account, session),
        providerName:
          this.confirmKind(account, session) === "provider"
            ? (this.signIn.sso[0]?.buttonName ?? null)
            : null,
        codeOffered: isOn(account),
        confirmedUntil: this.proofOk(session) ? session.confirmedUntil : null,
        codeConfirmedUntil:
          (session.codeConfirmedUntil ?? 0) > this.now
            ? (session.codeConfirmedUntil ?? null)
            : null,
        passkeyOffered: this.keyStepOffered(account),
      },
    };
  }

  /** `/account/*` (access class SignedIn). */
  private accountRoute(
    method: string,
    path: string,
    token: string,
    session: Session,
    body: unknown,
  ): Answer {
    const account = this.accounts.find((a) => a.email === session.email);
    if (!account) return err(401, "unauthenticated", "Sign in to continue.");
    const input = isObject(body) ? body : {};
    const parts = path.split("/").slice(2); // ["two-step", "setup"] or ["sessions", "s-1"]
    const id = parts[1] === undefined ? "" : decodeURIComponent(parts[1]);
    if (method === "DELETE" && parts[0] === "trusted-browsers" && parts.length === 2) {
      const entry = [...this.trusted.entries()].find(
        ([, b]) => b.id === id && b.email === account.email,
      );
      if (!entry) return err(404, "not_found", "Not found.");
      this.trusted.delete(entry[0]);
      return { status: 204 };
    }
    if (method === "DELETE" && parts[0] === "sessions" && parts.length === 2) {
      const entry = [...this.sessions.entries()].find(
        ([, s]) => s.id === id && s.email === account.email,
      );
      if (!entry) return err(404, "not_found", "Not found.");
      if (entry[0] === token) return err(409, "conflict", "Use Sign Out for this session.");
      this.sessions.delete(entry[0]);
      return { status: 204 };
    }
    switch (`${method} ${path}`) {
      case "GET /account/security":
        return ok(this.securityBody(account, token, session));
      case "POST /account/confirm/provider": {
        if (this.confirmKind(account, session) !== "provider")
          return err(409, "conflict", "Confirming at a provider is not possible here.");
        if (this.providerSignIn === "confirmed") session.confirmedUntil = this.now + PROOF_LIFETIME;
        return ok({ url: `/confirmed?result=${this.providerSignIn}` });
      }
      case "POST /account/confirm": {
        const kind = this.confirmKind(account, session);
        if (kind === "unavailable" || (kind === "provider" && !isOn(account)))
          return err(409, "conflict", "Confirming is not available for this account.");
        if ((kind === "code" || kind === "provider") && typeof input.code !== "string")
          return err(422, "validation_failed", "Some values need attention.", {
            fields: [{ field: "code", code: "required", message: "Enter a code." }],
          });
        if (typeof input.code === "string") {
          if (!isOn(account)) return this.wrongStep();
          const recovery = normaliseRecoveryCode(input.code);
          const index = account.twoStep.recoveryCodes.indexOf(recovery);
          if (recovery.length === 10 && index >= 0) {
            // A recovery code confirms too (and is used up).
            account.twoStep.recoveryCodes.splice(index, 1);
          } else if (account.twoStep.secret) {
            const problem = this.checkCode(account, account.twoStep.secret, input.code);
            if (problem) return problem;
          } else {
            // On with keys only: no app, so only a recovery code (or a key) confirms.
            this.codeLockout.fail(account.email, this.now);
            return err(422, "invalid_code", "That code is not right.");
          }
          session.codeConfirmedUntil = this.now + CODE_PROOF_LIFETIME;
        } else {
          const wait = this.loginLockout.retryAfter(account.email, this.now);
          if (wait !== null)
            return err(429, "rate_limited", "Too many attempts. Wait and try again.", {
              retryAfterSeconds: wait,
            });
          const expected = kind === "mailbox_password" ? FAKE_MAILBOX.password : account.password;
          if (typeof input.password !== "string" || input.password !== expected) {
            this.loginLockout.fail(account.email, this.now);
            return err(422, "validation_failed", "Some values need attention.", {
              fields: [
                { field: "password", code: "incorrect", message: "The password is not right." },
              ],
            });
          }
          this.loginLockout.succeed(account.email);
        }
        session.confirmedUntil = this.now + PROOF_LIFETIME;
        return ok({ confirmedUntil: session.confirmedUntil });
      }
      case "POST /account/two-step/setup": {
        const missing = this.codeProofMissing(account, session);
        if (missing) return missing;
        account.twoStep.setupSecret = this.keyFor(account.email, this.nextSecret++);
        return ok(this.setupBody(account, account.twoStep.setupSecret, this.now + SET_UP_LIFETIME));
      }
      case "POST /account/two-step/setup/confirm": {
        const key = account.twoStep.setupSecret;
        if (!key) return this.wrongStep();
        const problem = this.checkCode(account, key, input.code);
        if (problem) return problem;
        const turningOn = account.twoStep.secret === null;
        this.turnOn(account, key);
        // A new app makes trusted browsers ask again and ends the other sessions.
        for (const [t, b] of this.trusted) if (b.email === account.email) this.trusted.delete(t);
        for (const [t, s] of this.sessions)
          if (s.email === account.email && t !== token) this.sessions.delete(t);
        return ok({ recoveryCodes: turningOn ? this.recoveryCodesOf(account.email) : null });
      }
      case "POST /account/two-step/recovery-codes": {
        if (!isOn(account)) return this.wrongStep();
        const missing = this.codeProofMissing(account, session);
        if (missing) return missing;
        account.twoStep.recoveryCodes = this.makeRecoveryCodes(account.email);
        return ok({ codes: this.recoveryCodesOf(account.email) });
      }
      case "POST /account/two-step/disable": {
        // As the server: checked first; turning it off alone stays allowed.
        if (input.alsoRemovePasskeys === true && session.kind === "recovery")
          return err(
            403,
            "forbidden",
            "The recovery sign-in cannot remove passkeys. Sign in normally to do this.",
          );
        const missing = this.codeProofMissing(account, session);
        if (missing) return missing;
        if (this.requiredFor(account))
          return err(403, "two_step_required", "This server requires two-step verification.");
        if (!isOn(account)) return this.wrongStep();
        account.twoStep = { ...freshTwoStep(), lastStep: account.twoStep.lastStep };
        for (const [t, b] of this.trusted) if (b.email === account.email) this.trusted.delete(t);
        // D32: second-step-only keys go with it; passkeys that sign in stay unless asked.
        const also = input.alsoRemovePasskeys === true;
        const gone = this.passkeyState
          .keysOf(account.id)
          .filter((k) => also || k.use === "second_step");
        for (const k of gone)
          this.passkeyState.markRemoved(k, account.email, "two_step_turned_off");
        this.endKeySessions(gone.map((k) => k.id));
        return { status: 204 };
      }
      case "DELETE /account/trusted-browsers": {
        let forgotten = 0;
        for (const [t, b] of this.trusted)
          if (b.email === account.email) {
            this.trusted.delete(t);
            forgotten += 1;
          }
        return ok({ forgotten });
      }
      case "DELETE /account/sessions": {
        let signedOut = 0;
        for (const [t, s] of this.sessions)
          if (s.email === account.email && t !== token) {
            this.sessions.delete(t);
            signedOut += 1;
          }
        return ok({ signedOut });
      }
      default:
        return err(404, "not_found", "No such API endpoint");
    }
  }

  // ------------------------------------------------------------ administration

  private adminBody(you: Account): unknown {
    return {
      policy: this.twoStepPolicy,
      askAfterMailboxLogin: this.askAfterMailboxLogin,
      allowTrustedBrowsers: this.allowTrustedBrowsers,
      madeOptionalByUpdate: this.madeOptionalByUpdate,
      people: this.accounts.map((a) => ({
        id: a.id,
        name: a.name,
        email: a.email,
        role: a.role,
        signsInWith: a.signsInWith,
        enabled: isOn(a),
        enabledAt: a.twoStep.secret ? a.twoStep.enabledAt : null,
        required: this.requiredFor(a) !== null,
        resetAt: a.twoStep.resetAt,
        resetBy: a.twoStep.resetBy,
        passkeys: this.passkeyState.keysOf(a.id).length,
        you: a.id === you.id,
      })),
    };
  }

  /** `/admin/settings/general` (administrators only): language, theme, Send While Away. */
  private generalRoute(method: string, session: Session, body: unknown): Answer {
    const you = this.accounts.find((a) => a.email === session.email);
    if (!you || you.role !== "administrator")
      return err(403, "forbidden", "Only administrators can do this.");
    const view = () => ({ language: "en-US", theme: "system", sendWhileAway: this.sendWhileAway });
    if (method === "GET") return ok(view());
    if (method !== "PUT") return err(405, "method_not_allowed", "Method not allowed.");
    const known = ["language", "theme", "sendWhileAway"];
    if (
      !isObject(body) ||
      Object.keys(body).some((k) => !known.includes(k)) ||
      (body.sendWhileAway !== undefined && typeof body.sendWhileAway !== "boolean")
    )
      return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
    // Left out: the stored value is kept (security review L4).
    if (typeof body.sendWhileAway === "boolean") this.sendWhileAway = body.sendWhileAway;
    return ok(view());
  }

  /** `/admin/two-step*` (administrators only; changes need a fresh proof). */
  private adminRoute(method: string, path: string, session: Session, body: unknown): Answer {
    const you = this.accounts.find((a) => a.email === session.email);
    if (!you || you.role !== "administrator")
      return err(403, "forbidden", "Only administrators can do this.");
    const parts = path.split("/").slice(3); // ["people", "u2", "reset"]
    if (method === "POST" && parts[0] === "people" && parts[2] === "reset" && parts.length === 3) {
      // As the server: an administrator can always recover another person's account,
      // from the recovery sign-in too (owner's decision, 2026-12-05).
      const input = isObject(body) ? body : {};
      const reason = input.reason;
      if (
        reason !== undefined &&
        reason !== null &&
        (typeof reason !== "string" || reason.length > 200)
      )
        return err(422, "validation_failed", "Some values need attention.", {
          fields: [{ field: "reason", code: "too_long", message: "Use at most 200 characters." }],
        });
      if (!this.proofOk(session)) return this.confirmRequired();
      const target = this.accounts.find((a) => a.id === decodeURIComponent(parts[1] ?? ""));
      if (!target) return err(404, "not_found", "Not found.");
      if (target.id === you.id)
        return err(409, "conflict", "Use Account Security for your own account.");
      target.twoStep = {
        ...freshTwoStep(),
        lastStep: target.twoStep.lastStep,
        resetAt: this.now,
        resetBy: you.name,
      };
      // D20: Reset also removes every passkey and security key of the person.
      for (const k of this.passkeyState.keysOf(target.id))
        this.passkeyState.markRemoved(k, you.email, "two_step_reset");
      for (const [t, s] of this.sessions) if (s.email === target.email) this.sessions.delete(t);
      for (const [t, b] of this.trusted) if (b.email === target.email) this.trusted.delete(t);
      return { status: 204 };
    }
    switch (`${method} ${path}`) {
      case "GET /admin/two-step":
        return ok(this.adminBody(you));
      case "PUT /admin/two-step": {
        const input = isObject(body) ? body : {};
        const policies: unknown[] = ["administrators_only", "everyone", "optional"];
        const flags = ["askAfterMailboxLogin", "allowTrustedBrowsers"];
        if (!policies.includes(input.policy) || flags.some((f) => typeof input[f] !== "boolean"))
          return err(
            400,
            "invalid_body",
            "The request body is not valid JSON or is missing fields.",
          );
        // Making it stricter asks nothing.
        const strict = { optional: 0, administrators_only: 1, everyone: 2 };
        const looser =
          strict[input.policy as TwoStepPolicy] < strict[this.twoStepPolicy] ||
          (this.askAfterMailboxLogin && input.askAfterMailboxLogin !== true) ||
          (!this.allowTrustedBrowsers && input.allowTrustedBrowsers === true);
        if (looser && !this.proofOk(session)) return this.confirmRequired();
        this.madeOptionalByUpdate = false;
        this.twoStepPolicy = input.policy as TwoStepPolicy;
        this.askAfterMailboxLogin = input.askAfterMailboxLogin === true;
        this.allowTrustedBrowsers = input.allowTrustedBrowsers === true;
        return ok(this.adminBody(you));
      }
      default:
        return err(404, "not_found", "No such API endpoint");
    }
  }

  // ------------------------------------------------------------ passkeys and security keys

  private passkeysUnavailable(): Answer {
    return err(409, "passkeys_unavailable", "Passkeys are not available on this server.");
  }

  private challengeExpired(): Answer {
    return err(409, "challenge_expired", "That took too long. Start again.");
  }

  private keyRefused(): Answer {
    return err(422, "key_refused", "This key cannot be used.");
  }

  private nameProblem(name: unknown): Answer | null {
    const value = typeof name === "string" ? name.trim() : "";
    if (value.length >= 1 && charCount(value) <= 64) return null;
    return err(422, "validation_failed", "Some values need attention.", {
      fields: [
        {
          field: "name",
          code: value.length === 0 ? "required" : "too_long",
          message: value.length === 0 ? "Enter a name." : "Use at most 64 characters.",
        },
      ],
    });
  }

  private credentialOf(body: unknown): Record<string, unknown> | null {
    return isObject(body) && isObject(body.credential) ? body.credential : null;
  }

  /**
   * Ends every session and pending sign-in where one of these keys was the first or the
   * second step (D15). Returns how many sessions ended.
   */
  private endKeySessions(keyIds: string[]): number {
    if (keyIds.length === 0) return 0;
    let ended = 0;
    for (const [t, s] of this.sessions)
      if (keyIds.includes(s.passkeyId ?? "") || keyIds.includes(s.keyStepId ?? "")) {
        this.sessions.delete(t);
        this.passkeyState.forgetOwner(t);
        ended += 1;
      }
    for (const [t, p] of this.pendings)
      if (keyIds.includes(p.passkeyId ?? "") || keyIds.includes(p.keyId ?? ""))
        this.pendings.delete(t);
    return ended;
  }

  /** Every other session and pending sign-in of the person ends (two-step turned on). */
  private endOtherSessions(email: string, keepSession: string | null, keepPending: string | null) {
    for (const [t, s] of this.sessions)
      if (s.email === email && t !== keepSession) this.sessions.delete(t);
    for (const [t, p] of this.pendings)
      if (p.email === email && t !== keepPending) this.pendings.delete(t);
    for (const [t, b] of this.trusted) if (b.email === email) this.trusted.delete(t);
  }

  /** Removing these would take the last usable second step with no codes left (D15). */
  private lastSecondStepWithoutCodes(account: Account, removing: string[]): boolean {
    if (!isOn(account) || account.twoStep.recoveryCodes.length > 0 || account.twoStep.secret)
      return false;
    const usable = this.passkeyState.usableOf(account.id).map((k) => k.id);
    const others = usable.some((id) => !removing.includes(id));
    const takes = usable.some((id) => removing.includes(id));
    return takes && !others;
  }

  /** A pending sign-in at stage `codes`, the session waiting for new recovery codes. */
  private startCodesPending(
    email: string,
    kind: Pending["kind"],
    method: SessionMethod,
    reason: "set_up" | "none_left",
    extra: { passkeyId?: string; keyId?: string; second: SecondStep },
  ): Answer {
    if (this.jar.pending) this.pendings.delete(this.jar.pending);
    const token = this.token();
    this.pendings.set(token, {
      email,
      kind,
      method,
      stage: "codes",
      requiredFor: null,
      codesReason: reason,
      expiresAt: this.now + SET_UP_LIFETIME,
      passkeyId: extra.passkeyId ?? null,
      keyId: extra.keyId ?? null,
      second: extra.second,
    });
    this.jar.pending = token;
    return { status: 202, body: this.pendingBody(token) };
  }

  /** Passkey sign-in is possible: https, Local Accounts on, and the switch on. */
  private passkeySignInOn(): boolean {
    const pk = this.passkeyState;
    return !this.setupRequired && pk.available && this.signIn.local && pk.signIn;
  }

  private passkeyThrottle(): Answer | null {
    const wait = this.loginLockout.retryAfter(`passkey:${THIS_IP}`, this.now);
    return wait === null
      ? null
      : err(429, "rate_limited", "Too many attempts. Wait and try again.", {
          retryAfterSeconds: wait,
        });
  }

  /** `POST /auth/passkey/begin` (public): the options for the button and autofill. */
  private passkeySignInBegin(): Answer {
    if (!this.passkeySignInOn()) return this.passkeysUnavailable();
    const busy = this.passkeyThrottle();
    if (busy) return busy;
    const challenge = this.passkeyState.issue("sign_in", "public");
    return ok(this.passkeyState.requestOptions(challenge, []));
  }

  /**
   * `POST /auth/passkey/finish` (public). Every refusal is the same `401` (D18): unknown,
   * removed, paused or old-address key, a second-step-only key, a person without a
   * WeMailIt password, a blocked person, a wrong user handle or signature.
   */
  private passkeySignInFinish(body: unknown): Answer {
    const credential = this.credentialOf(body);
    if (!credential)
      return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
    if (!this.passkeySignInOn()) return this.passkeysUnavailable();
    const busy = this.passkeyThrottle();
    if (busy) return busy;
    const pk = this.passkeyState;
    const taken = pk.take(credential, "sign_in", "public", "webauthn.get");
    if (taken.kind === "expired") return this.challengeExpired();
    const refuse = () => {
      this.loginLockout.fail(`passkey:${THIS_IP}`, this.now);
      return err(401, "invalid_credentials", "This passkey cannot sign you in.");
    };
    if (taken.kind !== "taken") return refuse();
    const answer = credential as unknown as AssertionJSON;
    const id = pk.credentialIdOf(credential);
    const key = id === null ? undefined : pk.byCredential(id);
    const account = key ? this.accounts.find((a) => a.id === key.userId) : undefined;
    if (
      !key ||
      !account ||
      account.blocked === true ||
      answer.response.userHandle !== pk.handleOf(account.id) ||
      key.use !== "sign_in" ||
      !pk.usable(key) ||
      account.signsInWith !== "local_accounts" ||
      account.password === "" ||
      !pk.checkAssertion(answer, key, taken.challenge)
    )
      return refuse();
    this.loginLockout.succeed(`passkey:${THIS_IP}`);
    const required = this.requiredFor(account) ?? (account.twoStepAtFirstSignIn ? "you" : null);
    if (isOn(account) && account.twoStep.recoveryCodes.length === 0)
      return this.startCodesPending(account.email, "standard", "local_accounts", "none_left", {
        passkeyId: key.id,
        second: "passkey",
      });
    if (!isOn(account) && required) {
      // D9: a passkey sign-in counts as both steps; two-step verification is turned on
      // now and the session opens once new recovery codes are saved.
      account.twoStep.keysOn = true;
      account.twoStepAtFirstSignIn = false;
      const answerPending = this.startCodesPending(
        account.email,
        "standard",
        "local_accounts",
        "set_up",
        { passkeyId: key.id, second: "passkey" },
      );
      this.endOtherSessions(account.email, null, this.jar.pending);
      return answerPending;
    }
    return this.openSession(account.email, "standard", "local_accounts", "passkey", {
      passkeyId: key.id,
    });
  }

  /** `POST /auth/two-step/security-key/begin` (pending sign-in, stage `code`). */
  private keyStepBegin(token: string, p: Pending, account: Account): Answer {
    const pk = this.passkeyState;
    if (!pk.available || !pk.secondStep) return this.passkeysUnavailable();
    if (p.stage !== "code") return this.wrongStep();
    const usable = pk.usableOf(account.id);
    if (usable.length === 0) return this.passkeysUnavailable();
    const wait = this.codeLockout.retryAfter(account.email, this.now);
    if (wait !== null)
      return err(429, "rate_limited", "Too many attempts. Wait and try again.", {
        retryAfterSeconds: wait,
      });
    return ok(pk.requestOptions(pk.issue("second_step", token), usable));
  }

  /**
   * `POST /auth/two-step/security-key/finish`. A wrong key counts with wrong codes. While
   * two-step verification is off (and required) the key turns it on; with no recovery
   * codes left, new ones are made before the session (both: `session: null`).
   */
  private keyStepFinish(
    token: string,
    p: Pending,
    account: Account,
    input: Record<string, unknown>,
  ): Answer {
    const credential = this.credentialOf(input);
    if (!credential)
      return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
    const pk = this.passkeyState;
    if (!pk.available || !pk.secondStep) return this.passkeysUnavailable();
    if (p.stage !== "code") return this.wrongStep();
    const wait = this.codeLockout.retryAfter(account.email, this.now);
    if (wait !== null)
      return err(429, "rate_limited", "Too many attempts. Wait and try again.", {
        retryAfterSeconds: wait,
      });
    const taken = pk.take(credential, "second_step", token, "webauthn.get");
    if (taken.kind === "expired") return this.challengeExpired();
    const id = pk.credentialIdOf(credential);
    const key = id === null ? undefined : pk.byCredential(id);
    if (
      taken.kind !== "taken" ||
      !key ||
      key.userId !== account.id ||
      !pk.usable(key) ||
      !pk.checkAssertion(credential as unknown as AssertionJSON, key, taken.challenge)
    ) {
      this.codeLockout.fail(account.email, this.now);
      return this.keyRefused();
    }
    this.codeLockout.succeed(account.email);
    if (!isOn(account) || account.twoStep.recoveryCodes.length === 0) {
      const turningOn = !isOn(account);
      account.twoStep.keysOn = true;
      p.stage = "codes";
      p.codesReason = turningOn ? "set_up" : "none_left";
      p.keyId = key.id;
      p.second = "security_key";
      p.expiresAt = this.now + SET_UP_LIFETIME;
      if (turningOn) this.endOtherSessions(account.email, null, token);
      return ok({ session: null });
    }
    if (input.trustBrowser === true && this.allowTrustedBrowsers && p.kind === "standard") {
      const t = this.token();
      this.trusted.set(t, {
        id: `b-${t}`,
        email: account.email,
        label: THIS_BROWSER,
        createdAt: this.now,
        expiresAt: this.now + TRUSTED_LIFETIME,
        lastUsedAt: null,
      });
      this.jar.trusted = t;
    }
    const opened = this.openSession(account.email, p.kind, p.method, "security_key", {
      keyStepId: key.id,
    });
    return ok({ session: opened.body });
  }

  /** `POST /auth/two-step/setup/security-key/begin` (stage `set_up`, D30). */
  private setUpKeyBegin(
    token: string,
    p: Pending,
    account: Account,
    input: Record<string, unknown>,
  ): Answer {
    const pk = this.passkeyState;
    if (p.stage !== "set_up") return this.wrongStep();
    if (!pk.available || !pk.secondStep) return this.passkeysUnavailable();
    const problem = this.nameProblem(input.name);
    if (problem) return problem;
    const name = typeof input.name === "string" ? input.name.trim() : "";
    const challenge = pk.issue("set_up", token, {
      use: "second_step",
      name,
      replaces: null,
      addedBy: p.method,
    });
    return ok(pk.creationOptions(challenge, account, "second_step"));
  }

  /** `POST /auth/two-step/setup/security-key/finish`: 204, then stage `codes`. */
  private setUpKeyFinish(
    token: string,
    p: Pending,
    account: Account,
    input: Record<string, unknown>,
  ): Answer {
    const credential = this.credentialOf(input);
    if (!credential)
      return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
    const pk = this.passkeyState;
    if (!pk.available || !pk.secondStep) return this.passkeysUnavailable();
    if (p.stage !== "set_up") return this.wrongStep();
    const taken = pk.take(credential, "set_up", token, "webauthn.create");
    if (taken.kind === "expired") return this.challengeExpired();
    if (taken.kind !== "taken") return this.keyRefused();
    const reg = pk.readRegistration(credential as unknown as RegistrationJSON);
    if (
      !reg ||
      !taken.intent ||
      pk.byCredential(reg.credentialId) ||
      pk.keysOf(account.id).length >= FAKE_MAX_KEYS
    )
      return this.keyRefused();
    const key = pk.add({
      userId: account.id,
      credentialId: reg.credentialId,
      name: taken.intent.name,
      use: "second_step",
      discoverable: reg.discoverable,
      synced: reg.synced,
      createdAt: this.now,
      lastUsedAt: null,
      counter: reg.counter,
      rpId: pk.rpId,
      pausedAt: null,
      addedBy: p.method,
      removedAt: null,
      removedBy: null,
      removedReason: null,
    });
    account.twoStep.keysOn = true;
    account.twoStepAtFirstSignIn = false;
    p.stage = "codes";
    p.codesReason = "set_up";
    p.keyId = key.id;
    p.second = "security_key";
    p.expiresAt = this.now + SET_UP_LIFETIME;
    this.endOtherSessions(account.email, null, token);
    return { status: 204 };
  }

  /** What a key added from this session may do (D10 to D12); null: the recovery sign-in. */
  private addUseOf(session: Session): KeyUse | null {
    if (session.kind === "recovery" || session.method === "recovery") return null;
    return session.method === "local_accounts" ? "sign_in" : "second_step";
  }

  private passkeyList(account: Account, session: Session): unknown {
    const pk = this.passkeyState;
    const keys = pk.keysOf(account.id);
    const add = this.addUseOf(session);
    const canConfirm = isOn(account) || this.confirmKind(account, session) !== "unavailable";
    const useless = !pk.secondStep && (add === "second_step" || !isOn(account));
    const addBlocked =
      !pk.available || !(pk.signIn || pk.secondStep) || useless
        ? "unavailable"
        : add === null
          ? "recovery_session"
          : keys.length >= FAKE_MAX_KEYS
            ? "limit"
            : !canConfirm
              ? this.asksAfter(session.method)
                ? "no_second_step_yet"
                : "second_step_never_asked"
              : null;
    return {
      keys: keys.map((k) => pk.view(k)),
      maxKeys: FAKE_MAX_KEYS,
      addUse: add ?? "second_step",
      addBlocked,
      signInAllowed: pk.signIn,
      secondStepAllowed: pk.secondStep,
      twoStepOn: isOn(account),
      recoveryCodesLeft: account.twoStep.recoveryCodes.length,
    };
  }

  /** `/account/passkeys*` and `/account/confirm/passkey/*` (access class SignedIn). */
  private passkeyAccountRoute(
    method: string,
    path: string,
    token: string,
    session: Session,
    body: unknown,
  ): Answer {
    const account = this.accounts.find((a) => a.email === session.email);
    if (!account) return err(401, "unauthenticated", "Sign in to continue.");
    const pk = this.passkeyState;
    const input = isObject(body) ? body : {};
    const route = `${method} ${path}`;
    if (route === "GET /account/passkeys") return ok(this.passkeyList(account, session));
    if (route === "POST /account/passkeys/register/begin") {
      if (typeof input.name !== "string")
        return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
      if (!pk.available) return this.passkeysUnavailable();
      const use = this.addUseOf(session);
      if (use === null) return err(403, "forbidden", "The recovery sign-in cannot add a key.");
      const problem = this.nameProblem(input.name);
      if (problem) return problem;
      if (!this.proofOk(session)) return this.confirmRequired();
      if (!(pk.signIn || pk.secondStep)) return this.passkeysUnavailable();
      if (!pk.secondStep && (use === "second_step" || !isOn(account)))
        return this.passkeysUnavailable();
      let replaces: string | null = null;
      if (typeof input.replaces === "string") {
        const old = pk.keysOf(account.id).find((k) => k.id === input.replaces);
        if (!old) return err(404, "not_found", "No such key.");
        replaces = old.id;
      }
      if (pk.keysOf(account.id).length - (replaces ? 1 : 0) >= FAKE_MAX_KEYS)
        return err(
          409,
          "conflict",
          "You have 10 keys, the most allowed. Remove one to add another.",
        );
      const challenge = pk.issue("register", token, {
        use,
        name: input.name.trim(),
        replaces,
        addedBy: session.method,
      });
      return ok(pk.creationOptions(challenge, account, use));
    }
    if (route === "POST /account/passkeys/register/finish") {
      const credential = this.credentialOf(input);
      if (!credential)
        return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
      if (!pk.available) return this.passkeysUnavailable();
      const taken = pk.take(credential, "register", token, "webauthn.create");
      if (taken.kind === "expired" || (taken.kind === "taken" && !taken.intent))
        return this.challengeExpired();
      const intent = taken.kind === "taken" ? taken.intent : null;
      if (!pk.secondStep && (!pk.signIn || intent?.use === "second_step" || !isOn(account)))
        return this.passkeysUnavailable();
      const reg =
        taken.kind === "taken"
          ? pk.readRegistration(credential as unknown as RegistrationJSON)
          : null;
      const replacing = intent?.replaces ?? null;
      if (
        !reg ||
        !intent ||
        pk.byCredential(reg.credentialId) ||
        pk.keysOf(account.id).length - (replacing ? 1 : 0) >= FAKE_MAX_KEYS
      )
        return this.keyRefused();
      const key = pk.add({
        userId: account.id,
        credentialId: reg.credentialId,
        name: intent.name,
        use: intent.use,
        discoverable: reg.discoverable,
        synced: reg.synced,
        createdAt: this.now,
        lastUsedAt: null,
        counter: reg.counter,
        rpId: pk.rpId,
        pausedAt: null,
        addedBy: intent.addedBy,
        removedAt: null,
        removedBy: null,
        removedReason: null,
      });
      if (replacing) {
        const old = pk.keysOf(account.id).find((k) => k.id === replacing);
        if (old) {
          pk.markRemoved(old, account.email, "replaced");
          this.endKeySessions([old.id]);
        }
      }
      let codes: string[] | null = null;
      if (!isOn(account)) {
        // D9: the first second step turns two-step verification on.
        account.twoStep.keysOn = true;
        account.twoStep.recoveryCodes = this.makeRecoveryCodes(account.email);
        codes = this.recoveryCodesOf(account.email);
        this.endOtherSessions(account.email, token, null);
      }
      return ok({ key: pk.view(key), recoveryCodes: codes });
    }
    if (route === "POST /account/passkeys/password-change-review") {
      if (session.kind === "recovery")
        return err(
          403,
          "forbidden",
          "The recovery sign-in cannot change passkeys or security keys. Sign in normally to do this.",
        );
      if (!(session.reviewUntil !== undefined && session.reviewUntil > this.now)) {
        delete session.reviewUntil;
        return this.confirmRequired();
      }
      const keys = pk.keysOf(account.id);
      const asked = Array.isArray(input.remove) ? input.remove : [];
      let chosen: FakeKey[] = [];
      for (const id of asked) {
        const k = keys.find((x) => x.id === id);
        if (!k) return err(404, "not_found", "No such key.");
        if (!chosen.includes(k)) chosen.push(k);
      }
      if (input.removeAll === true) chosen = keys;
      if (
        this.lastSecondStepWithoutCodes(
          account,
          chosen.map((k) => k.id),
        )
      )
        return err(
          409,
          "conflict",
          "This would remove your last second step and no recovery codes are left. Make new recovery codes first.",
        );
      delete session.reviewUntil;
      for (const k of chosen) pk.markRemoved(k, account.email, "password_changed");
      this.endKeySessions(chosen.map((k) => k.id));
      if (chosen.length > 0)
        for (const [t, b] of this.trusted) if (b.email === account.email) this.trusted.delete(t);
      return ok({ kept: keys.length - chosen.length, removed: chosen.length });
    }
    if (route === "POST /account/confirm/passkey/begin") {
      if (!pk.available) return this.passkeysUnavailable();
      const keys = pk.secondStep ? pk.usableOf(account.id) : [];
      if (keys.length === 0) return this.passkeysUnavailable();
      return ok(pk.requestOptions(pk.issue("confirm", token), keys));
    }
    if (route === "POST /account/confirm/passkey/finish") {
      const credential = this.credentialOf(input);
      if (!credential)
        return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
      if (!pk.available) return this.passkeysUnavailable();
      const taken = pk.take(credential, "confirm", token, "webauthn.get");
      if (taken.kind === "expired") return this.challengeExpired();
      const id = pk.credentialIdOf(credential);
      const key = id === null ? undefined : pk.byCredential(id);
      if (
        taken.kind !== "taken" ||
        !pk.secondStep ||
        !key ||
        key.userId !== account.id ||
        !pk.usable(key) ||
        !pk.checkAssertion(credential as unknown as AssertionJSON, key, taken.challenge)
      )
        return this.keyRefused();
      session.confirmedUntil = this.now + PROOF_LIFETIME;
      return ok({ confirmedUntil: session.confirmedUntil });
    }
    const parts = path.split("/").slice(3); // ["pk-1"] or ["pk-1", "remove"]
    const key = pk.keysOf(account.id).find((k) => k.id === decodeURIComponent(parts[0] ?? ""));
    if (session.kind === "recovery" && (method === "PUT" || parts[1] === "remove"))
      return err(
        403,
        "forbidden",
        "The recovery sign-in cannot change passkeys or security keys. Sign in normally to do this.",
      );
    if (method === "PUT" && parts.length === 1) {
      if (typeof input.name !== "string")
        return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
      const problem = this.nameProblem(input.name);
      if (problem) return problem;
      if (!key) return err(404, "not_found", "No such key.");
      key.name = input.name.trim();
      return { status: 204 };
    }
    if (method === "POST" && parts.length === 2 && parts[1] === "remove") {
      if (!this.proofOk(session)) return this.confirmRequired();
      if (!key) return err(404, "not_found", "No such key.");
      if (this.lastSecondStepWithoutCodes(account, [key.id]))
        return err(
          409,
          "conflict",
          "This is your last second step and no recovery codes are left. Replace it, or ask an administrator.",
        );
      pk.markRemoved(key, account.email, "removed");
      const ended = this.endKeySessions([key.id]);
      return ok({ recoveryCodesLeft: account.twoStep.recoveryCodes.length, sessionsEnded: ended });
    }
    return err(404, "not_found", "No such API endpoint");
  }

  private passkeyAdminView(): unknown {
    const pk = this.passkeyState;
    const live = pk.keys.filter((k) => k.removedAt === null);
    const keysOnly = this.accounts.filter(
      (a) => isOn(a) && a.twoStep.secret === null && pk.usableOf(a.id).length > 0,
    );
    return {
      available: pk.available,
      rpId: pk.available ? pk.rpId : null,
      signIn: pk.signIn,
      secondStep: pk.secondStep,
      peopleWithKeys: new Set(live.map((k) => k.userId)).size,
      keys: live.length,
      keysOnlyPeople: keysOnly.length,
      keysOnlyWithoutCodes: keysOnly.filter((a) => a.twoStep.recoveryCodes.length === 0).length,
      oldAddressKeys: live.filter((k) => k.rpId !== pk.rpId).length,
    };
  }

  /** `/admin/passkeys` and `/admin/people/{id}/passkeys*` (administrators only). */
  private passkeyAdminRoute(method: string, path: string, session: Session, body: unknown): Answer {
    const you = this.accounts.find((a) => a.email === session.email);
    if (!you || you.role !== "administrator")
      return err(403, "forbidden", "Only administrators can do this.");
    const pk = this.passkeyState;
    const input = isObject(body) ? body : {};
    // As the server (passkeysweb-sec L1): the recovery sign-in reads the settings, and
    // reads and removes another person's keys (owner's decision, 2026-12-05: an
    // administrator can always recover another person's account); nothing else.
    if (session.kind === "recovery" && path === "/admin/passkeys" && method !== "GET")
      return err(
        403,
        "forbidden",
        "The recovery sign-in cannot change passkeys or security keys. Sign in normally to do this.",
      );
    if (path === "/admin/passkeys") {
      if (method === "GET") return ok(this.passkeyAdminView());
      if (method !== "PUT") return err(404, "not_found", "No such API endpoint");
      if (
        (input.signIn !== undefined && typeof input.signIn !== "boolean") ||
        (input.secondStep !== undefined && typeof input.secondStep !== "boolean") ||
        (input.acknowledgeKeysOnly !== undefined && typeof input.acknowledgeKeysOnly !== "boolean")
      )
        return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
      if (!this.proofOk(session)) return this.confirmRequired();
      // A switch left out keeps its stored value (passkeysweb-sec L5).
      const nextSignIn = typeof input.signIn === "boolean" ? input.signIn : pk.signIn;
      const nextSecond = typeof input.secondStep === "boolean" ? input.secondStep : pk.secondStep;
      const view = this.passkeyAdminView() as { keysOnlyPeople: number };
      if (
        pk.secondStep &&
        !nextSecond &&
        view.keysOnlyPeople > 0 &&
        input.acknowledgeKeysOnly !== true
      )
        return err(422, "validation_failed", "Some values need attention.", {
          fields: [
            {
              field: "acknowledgeKeysOnly",
              code: "required",
              message: "Some people have only keys as their second step.",
            },
          ],
        });
      const signInOff = pk.signIn && !nextSignIn;
      const secondOff = pk.secondStep && !nextSecond;
      pk.signIn = nextSignIn;
      pk.secondStep = nextSecond;
      for (const [t, s] of this.sessions)
        if ((signInOff && s.passkeyId) || (secondOff && s.keyStepId)) this.sessions.delete(t);
      return ok(this.passkeyAdminView());
    }
    const parts = path.split("/").slice(3); // ["u2", "passkeys"] or [..., "pk-1", "remove"]
    const target = this.accounts.find((a) => a.id === decodeURIComponent(parts[0] ?? ""));
    if (method === "GET" && parts.length === 2) {
      if (!target) return err(404, "not_found", "Not found.");
      return ok({ keys: pk.keysOf(target.id, true).map((k) => pk.view(k, true)) });
    }
    if (method === "POST" && parts.length === 4 && parts[3] === "remove") {
      const reason = typeof input.reason === "string" ? input.reason.trim() : "";
      if (reason === "" || charCount(reason) > 200)
        return err(422, "validation_failed", "Some values need attention.", {
          fields: [
            {
              field: "reason",
              code: reason === "" ? "required" : "too_long",
              message: reason === "" ? "Enter a reason." : "Use at most 200 characters.",
            },
          ],
        });
      if (session.kind === "recovery" && !this.proofOk(session)) return this.confirmRequired();
      if (session.kind === "recovery" && target?.id === you.id)
        return err(
          409,
          "conflict",
          "You cannot remove your own keys from the recovery sign-in. Sign in normally to do this.",
        );
      const key = target
        ? pk.keysOf(target.id).find((k) => k.id === decodeURIComponent(parts[2] ?? ""))
        : undefined;
      if (!target || !key) return err(404, "not_found", "No such key.");
      pk.markRemoved(key, you.email, reason);
      this.endKeySessions([key.id]);
      return { status: 204 };
    }
    return err(404, "not_found", "No such API endpoint");
  }

  // ------------------------------------------------------------ single sign-on page

  private seedSingleSignOn(
    people: NonNullable<FakeSingleSignOn["people"]>,
    person: (
      id: string,
      role: Account["role"],
      who: { name: string; email: string; password: string },
      signsInWith?: SignsInWith,
    ) => Account,
  ): void {
    const now = this.now;
    const link = (patch: Partial<FakeSsoLink>): FakeSsoLink => ({
      status: "linked",
      linkedAt: now - 200 * DAY,
      relinked: false,
      unlinkedAt: null,
      relinkCancelledAt: null,
      relinkCancelledBy: null,
      relinkAllowedAt: null,
      relinkAllowedBy: null,
      relinkExpiresAt: null,
      lastSignInAt: now - 2 * DAY,
      ...patch,
    });
    for (const a of this.accounts)
      if (a.signsInWith === "single_sign_on") this.ssoLinks.set(a.id, link({}));
    if (people === "linked") return;
    for (const p of FAKE_SSO_PEOPLE)
      this.accounts.push(
        person(
          p.id,
          p.admin ? "administrator" : "user",
          { name: p.name, email: p.email, password: "" },
          "single_sign_on",
        ),
      );
    if (people === "everyone") {
      const ago = [now - earlierToday(now), DAY, 3 * DAY, 3 * DAY, 8 * DAY, 49 * DAY];
      FAKE_SSO_PEOPLE.forEach((p, i) => {
        this.ssoLinks.set(p.id, link({ lastSignInAt: now - (ago[i] ?? DAY) }));
      });
      return;
    }
    if (people === "after") {
      this.ssoIssuerChangedAt = earlierToday(now);
      const ago = [now - earlierToday(now), DAY, 3 * DAY, 3 * DAY, 8 * DAY, 49 * DAY];
      FAKE_SSO_PEOPLE.forEach((p, i) => {
        this.ssoLinks.set(
          p.id,
          link({
            status: "not_linked",
            linkedAt: null,
            unlinkedAt: earlierToday(now),
            lastSignInAt: now - (ago[i] ?? DAY),
          }),
        );
      });
      for (const a of this.accounts)
        if (a.id === "u3") this.ssoLinks.set(a.id, link({ status: "not_linked", linkedAt: null }));
      return;
    }
    // Mixed: the issuer changed two days ago.
    const changed = now - 2 * DAY;
    this.ssoIssuerChangedAt = changed;
    const removed = { status: "not_linked" as const, linkedAt: null, unlinkedAt: changed };
    const states: FakeSsoLink[] = [
      link({ linkedAt: now - DAY, relinked: true, unlinkedAt: changed, lastSignInAt: now - 3600 }),
      link({ linkedAt: now - DAY, relinked: true, unlinkedAt: changed, lastSignInAt: now - DAY }),
      link({
        ...removed,
        status: "relink_allowed",
        relinkAllowedAt: now - DAY,
        relinkAllowedBy: FAKE_ADMIN.email,
        relinkExpiresAt: now - DAY + RELINK_DAYS * DAY,
        lastSignInAt: changed - DAY,
      }),
      link({ ...removed, lastSignInAt: changed - DAY }),
      link({ ...removed, lastSignInAt: changed - 6 * DAY }),
      link({ ...removed, lastSignInAt: changed - 47 * DAY }),
    ];
    FAKE_SSO_PEOPLE.forEach((p, i) => {
      const state = states[i];
      if (state) this.ssoLinks.set(p.id, state);
    });
  }

  /** The first provider's editable settings. */
  private ssoSettings(): FakeSsoProvider {
    this.ssoProvider ??= {
      type: "authentik",
      issuer:
        this.ssoIssuerChangedAt !== null
          ? "https://login.example.test/realms/example"
          : "https://sso.example.test/application/o/wemailit/",
      clientId: "wemailit",
      scopes: ["openid", "email", "profile"],
      emailClaim: "email",
      adminGroup: null,
      usersGroup: null,
      newPeople: "create_automatically",
      requireVerifiedEmail: true,
      privateNetwork: false,
      mailAccess: "ask",
    };
    return this.ssoProvider;
  }

  /** Tests: the last sign-in through the first provider had no list of groups. */
  ssoGroupsMissingAt: number | null = null;

  /** The first provider's settings as an opaque `version` (like the server's digest). */
  private ssoVersion(): string {
    const p = this.signIn.sso[0];
    return `v${String(
      Array.from(
        JSON.stringify([this.ssoSettings(), p?.buttonName, this.ssoAllowAdministrators]),
      ).reduce((h, ch) => (h * 31 + (ch.codePointAt(0) ?? 0)) >>> 0, 7),
    )}`;
  }

  /** The page; `session`: who looks (for `yourSession`). */
  private ssoBody(session?: Session): unknown {
    this.ssoInvitations.splice(
      0,
      this.ssoInvitations.length,
      ...this.ssoInvitations.filter((i) => i.expiresAt > this.now),
    );
    const providers = this.signIn.sso.map((p, i) => {
      const first = i === 0 && this.ssoFirstPresent;
      const settings: FakeSsoProvider = first
        ? this.ssoSettings()
        : {
            type: "authentik",
            issuer: "https://sso.example.test/application/o/wemailit/",
            clientId: "wemailit",
            scopes: ["openid", "email", "profile"],
            emailClaim: "email",
            adminGroup: null,
            usersGroup: null,
            newPeople: "create_automatically",
            requireVerifiedEmail: true,
            privateNetwork: false,
            mailAccess: "ask",
          };
      return {
        id: first ? FAKE_SSO_PROVIDER_ID : `p-${p.slug}`,
        slug: p.slug,
        type: settings.type,
        buttonName: p.buttonName,
        issuer: settings.issuer,
        clientId: settings.clientId,
        clientSecretSet: true,
        redirectUri:
          this.options.ssoAvailable === false
            ? null
            : `https://webmail.example.test/auth/oidc/${p.slug}/callback`,
        redirectPath: `/auth/oidc/${p.slug}/callback`,
        scopes: settings.scopes,
        emailClaim: settings.emailClaim,
        adminGroup: settings.adminGroup,
        usersGroup: settings.usersGroup,
        groupsMissingAt:
          first && settings.newPeople === "group_members" ? this.ssoGroupsMissingAt : null,
        newPeople: settings.newPeople,
        requireVerifiedEmail: settings.requireVerifiedEmail,
        privateNetwork: settings.privateNetwork,
        mailAccess: settings.mailAccess,
        issuerChangedAt: first ? this.ssoIssuerChangedAt : null,
        clientIdChangedAt: first ? this.ssoClientIdChangedAt : null,
        people: first
          ? this.accounts
              .filter((a) => this.ssoLinks.has(a.id))
              .sort((a, b) => a.name.localeCompare(b.name))
              .map((a) => this.ssoPerson(a))
          : [],
        invitations: first
          ? [...this.ssoInvitations].sort((a, b) => a.name.localeCompare(b.name))
          : [],
        version: first ? this.ssoVersion() : `v-${p.slug}`,
        yourSession: first && session?.method === "single_sign_on",
      };
    });
    return {
      enabled: this.signIn.sso.length > 0,
      allowAdministrators: this.ssoAllowAdministrators,
      relinkDays: RELINK_DAYS,
      mailcow: this.ssoMail.mailcow,
      providers,
    };
  }

  /** As if an administrator had saved another Connect Mailboxes choice. */
  setMailAccess(mailAccess: MailAccess): void {
    this.ssoSettings().mailAccess = mailAccess;
  }

  private ssoPerson(a: Account): unknown {
    const link = this.ssoLinks.get(a.id);
    if (link?.status === "relink_allowed" && (link.relinkExpiresAt ?? 0) <= this.now)
      Object.assign(link, {
        status: "not_linked",
        relinkAllowedAt: null,
        relinkAllowedBy: null,
        relinkExpiresAt: null,
      });
    const status = link?.status ?? "linked";
    return {
      id: a.id,
      name: a.name,
      email: a.email,
      role: a.role,
      status,
      linkedAt: link?.linkedAt ?? null,
      relinked: link?.relinked ?? false,
      relinkedRecently:
        status === "linked" &&
        (link?.relinked ?? false) &&
        (link?.linkedAt ?? 0) > this.now - RELINK_DAYS * DAY,
      unlinkedAt: link?.unlinkedAt ?? null,
      relinkCancelledAt: link?.relinkCancelledAt ?? null,
      relinkCancelledBy: link?.relinkCancelledBy ?? null,
      relinkAllowedAt: link?.relinkAllowedAt ?? null,
      relinkAllowedBy: link?.relinkAllowedBy ?? null,
      relinkExpiresAt: link?.relinkExpiresAt ?? null,
      lastSignInAt: link?.lastSignInAt ?? null,
      relinkBlocked:
        status !== "linked" && a.role === "administrator" && !this.ssoAllowAdministrators
          ? "administrator"
          : null,
      mail: status === "linked" ? this.ssoMail.person(a.email) : null,
    };
  }

  /** Whether `a` may be allowed to re-link now (the server's rule, as far as the fake knows). */
  private relinkRefusal(a: Account | undefined): string | null {
    const link = a ? this.ssoLinks.get(a.id) : undefined;
    if (!a || !link) return "Only people created by single sign-on can be allowed to re-link.";
    if (link.status === "linked") return "This person is already linked to this provider.";
    if (a.role === "administrator" && !this.ssoAllowAdministrators)
      return 'Administrators can be re-linked only while "Allow Administrators" is on.';
    return null;
  }

  private allowRelinkFor(a: Account, by: Account): void {
    const link = this.ssoLinks.get(a.id);
    if (!link) return;
    Object.assign(link, {
      status: "relink_allowed",
      relinkAllowedAt: this.now,
      relinkAllowedBy: by.email,
      relinkExpiresAt: this.now + RELINK_DAYS * DAY,
    });
  }

  /** `/admin/single-sign-on*` (administrators only; most changes need a fresh proof). */
  private ssoAdminRoute(method: string, path: string, session: Session, body: unknown): Answer {
    const you = this.accounts.find((a) => a.email === session.email);
    if (!you || you.role !== "administrator")
      return err(403, "forbidden", "Only administrators can do this.");
    if (method === "GET" && path === "/admin/single-sign-on") return ok(this.ssoBody(session));
    // ["providers", "{p}"], ["providers", "{p}", action], ["providers", "{p}", "people",
    // "{u}", action] or ["providers", "{p}", "invitations", "{i}", "cancel"]
    const parts = path.split("/").slice(3).map(decodeURIComponent);
    if (parts[0] !== "providers") return err(404, "not_found", "No such API endpoint");
    const known = this.ssoFirstPresent && parts[1] === FAKE_SSO_PROVIDER_ID;
    // As on the server (security review H1): from the recovery sign-in nothing that
    // decides who signs in as whom may change.
    const recoveryRefused =
      session.kind === "recovery" &&
      ((method === "PUT" && parts.length === 2) ||
        (method === "POST" &&
          ((parts.length === 3 &&
            (parts[2] === "remove" || parts[2] === "test" || parts[2] === "allow-relink-all")) ||
            (parts.length === 5 && parts[2] === "people" && parts[4] === "remove-link") ||
            (parts.length === 6 && parts[4] === "mailbox"))));
    if (recoveryRefused)
      return err(
        403,
        "forbidden",
        "The recovery sign-in cannot change single sign-on. Sign in normally with your WeMailIt password to change it.",
      );
    if (method === "PUT" && parts.length === 2) {
      if (!known) return err(404, "not_found", "No such provider.");
      return this.ssoChangeProvider(session, body, false);
    }
    if (method !== "POST") return err(404, "not_found", "No such API endpoint");
    if (parts.length === 3 && parts[2] === "check") {
      if (!known) return err(404, "not_found", "No such provider.");
      return this.ssoChangeProvider(session, body, true);
    }
    if (parts.length === 3 && parts[2] === "test") {
      if (!known) return err(404, "not_found", "No such provider.");
      return ok({
        outcome: this.options.ssoTest ?? ("connected" as const),
        publicUrlSet: this.options.ssoAvailable !== false,
      });
    }
    if (parts.length === 3 && parts[2] === "remove") {
      if (!known) return err(404, "not_found", "No such provider.");
      return this.ssoRemoveProvider(session, body);
    }
    if (parts.length === 3 && parts[2] === "invitations") {
      if (session.kind === "recovery")
        return err(403, "forbidden", "The recovery sign-in cannot change who may sign in.");
      if (!known) return err(404, "not_found", "No such provider.");
      return this.ssoAddPerson(you, body);
    }
    if (parts.length === 5 && parts[2] === "invitations" && parts[4] === "cancel") {
      if (!known) return err(404, "not_found", "No such provider.");
      const at = this.ssoInvitations.findIndex((i) => i.id === parts[3] && i.expiresAt > this.now);
      if (at < 0)
        return err(
          409,
          "conflict",
          "This person is not waiting to sign in: they signed in, or it expired or was cancelled.",
        );
      this.ssoInvitations.splice(at, 1);
      return ok(this.ssoBody());
    }
    const action = parts.length === 5 && parts[2] === "people" ? parts[4] : parts[2];
    if (parts.length === 6 && parts[2] === "people" && parts[4] === "mailbox") {
      if (parts[5] === "connect" && !this.proofOk(session)) return this.confirmRequired();
      const target = this.accounts.find((a) => a.id === parts[3]);
      if (!known || !target || !this.ssoLinks.has(target.id))
        return err(404, "not_found", "This person or provider does not exist (any more).");
      if (parts[5] === "connect") {
        const mail = this.ssoMail.person(target.email);
        if (!mail?.canConnect)
          return err(
            409,
            "conflict",
            "This address or mailbox belongs to another person in WeMailIt.",
          );
        if (this.ssoMail.mailcow !== "ready")
          return err(409, "mailcow_changes_off", "Changes in Mailcow are off.");
        this.ssoMail.connect(target.email, "administrator", you.name);
        return ok(this.ssoBody());
      }
      if (parts[5] !== "disconnect") return err(404, "not_found", "No such API endpoint");
      if (!this.ssoMail.disconnect(target.email, "administrator", you.name))
        return err(404, "not_found", "No mailbox is connected through single sign-on.");
      return ok(this.ssoBody());
    }
    if (!(
      (parts.length === 5 &&
        (action === "allow-relink" || action === "cancel-relink" || action === "remove-link")) ||
      (parts.length === 3 && action === "allow-relink-all")
    ))
      return err(404, "not_found", "No such API endpoint");
    if (action !== "cancel-relink" && action !== "remove-link" && !this.proofOk(session))
      return this.confirmRequired();
    if (!known) return err(404, "not_found", "No such provider.");
    if (action === "remove-link") {
      const target = this.accounts.find((a) => a.id === parts[3]);
      if (!target) return err(404, "not_found", "No such person.");
      const link = this.ssoLinks.get(target.id);
      if (link?.status !== "linked")
        return err(409, "conflict", "This person is not linked to this provider.");
      Object.assign(link, {
        status: "not_linked",
        linkedAt: null,
        relinked: false,
        unlinkedAt: this.now,
        relinkCancelledAt: null,
        relinkCancelledBy: null,
      });
      return ok(this.ssoBody());
    }
    if (action === "allow-relink-all") {
      let allowed = 0;
      let leftOut = 0;
      for (const a of this.accounts) {
        if (this.ssoLinks.get(a.id)?.status !== "not_linked") continue;
        if (this.relinkRefusal(a) !== null) {
          leftOut += 1;
          continue;
        }
        this.allowRelinkFor(a, you);
        allowed += 1;
      }
      return ok({ allowed, leftOut, singleSignOn: this.ssoBody() });
    }
    const target = this.accounts.find((a) => a.id === parts[3]);
    if (!target) return err(404, "not_found", "No such person.");
    const link = this.ssoLinks.get(target.id);
    if (action === "cancel-relink") {
      if (link?.status !== "relink_allowed" || (link.relinkExpiresAt ?? 0) <= this.now)
        return err(
          409,
          "conflict",
          "This person has no permission to re-link: it was used, expired or cancelled.",
        );
      Object.assign(link, {
        status: "not_linked",
        relinkAllowedAt: null,
        relinkAllowedBy: null,
        relinkExpiresAt: null,
        relinkCancelledAt: this.now,
        relinkCancelledBy: you.email,
      });
      return ok(this.ssoBody());
    }
    if (session.kind === "recovery" && target.role === "administrator")
      return err(
        409,
        "conflict",
        "You cannot allow an administrator to re-link from the recovery sign-in. Sign in normally to do this.",
      );
    const refusal = this.relinkRefusal(target);
    if (refusal !== null) return err(409, "conflict", refusal);
    this.allowRelinkFor(target, you);
    return ok(this.ssoBody());
  }

  /** The people linked to the first provider, by name. */
  private ssoLinked(): Account[] {
    return this.accounts
      .filter((a) => this.ssoLinks.get(a.id)?.status === "linked")
      .sort((a, b) => a.name.localeCompare(b.name));
  }

  /** `PUT …/providers/{p}` and `POST …/check`, with the server's checks in its order. */
  private ssoChangeProvider(session: Session, body: unknown, dryRun: boolean): Answer {
    if (!isObject(body)) return err(400, "invalid_body", "The body is not valid JSON.");
    if (!dryRun && typeof body.version === "string" && body.version !== this.ssoVersion())
      return err(
        409,
        "conflict",
        "This provider was changed by someone else after you opened the form, so nothing was saved. Close the form and open Change Provider again to see the current settings.",
      );
    const str = (k: string) => (typeof body[k] === "string" ? body[k] : "");
    const fields: FieldProblem[] = [];
    const field = (f: string, code: string, message: string) =>
      fields.push({ field: f, code, message });
    const old = this.ssoSettings();
    const type = (typeof body.type === "string" ? body.type : old.type) as SsoProviderType;
    const buttonName = str("buttonName").trim();
    if (buttonName === "") field("buttonName", "required", "Enter a value.");
    const clientId = str("clientId").trim();
    if (clientId === "") field("clientId", "required", "Enter the client id.");
    let issuer = str("issuer").trim();
    if (type === "google") issuer = "https://accounts.google.com";
    else if (issuer === "") field("issuer", "required", "Enter an https:// address.");
    else if (!isHttps(issuer)) field("issuer", "insecure", "The address must start with https://.");
    issuer = issuer.replace(/\/\.well-known\/openid-configuration$/, "");
    const scopes = Array.isArray(body.scopes)
      ? body.scopes.filter((s): s is string => typeof s === "string").map((s) => s.trim())
      : [];
    if (!scopes.includes("openid"))
      field("scopes", "openid_required", "The scopes must include openid.");
    const emailClaim = str("emailClaim").trim() || "email";
    const secret = typeof body.clientSecret === "string" ? body.clientSecret.trim() : "";
    const trim = (s: string) => s.replace(/\/+$/, "");
    const issuerChanged =
      fields.every((f) => f.field !== "issuer") && trim(issuer) !== trim(old.issuer);
    if (issuerChanged && secret === "" && !dryRun)
      field(
        "clientSecret",
        "resend_required",
        "The issuer changed. Enter the client secret again; the stored one is not sent to a new address.",
      );
    const newPeople: NewPeoplePolicy =
      body.newPeople === "administrator_added_only" || body.newPeople === "group_members"
        ? body.newPeople
        : "create_automatically";
    // Left out keeps the stored group; empty removes it.
    const usersGroup =
      typeof body.usersGroup === "string" ? body.usersGroup.trim() || null : old.usersGroup;
    if (newPeople === "group_members" && usersGroup === null)
      field("usersGroup", "required", "Enter the group's name.");
    if (
      body.mailAccess === "automatic" &&
      old.mailAccess !== "automatic" &&
      body.mailAddressesTrusted !== true &&
      !dryRun
    )
      field(
        "mailAddressesTrusted",
        "required",
        "Confirm that people cannot change or choose their own email address there.",
      );
    if (fields.length > 0)
      return err(422, "validation_failed", "Some values need attention.", { fields });
    const next: FakeSsoProvider = {
      type,
      issuer,
      clientId,
      scopes,
      emailClaim,
      // Left out keeps the stored group; empty removes it.
      adminGroup:
        typeof body.adminGroup === "string" ? body.adminGroup.trim() || null : old.adminGroup,
      usersGroup,
      newPeople,
      requireVerifiedEmail: body.requireVerifiedEmail !== false,
      privateNetwork: body.privateNetwork === true,
      mailAccess:
        body.mailAccess === "ask" || body.mailAccess === "automatic" || body.mailAccess === "off"
          ? body.mailAccess
          : old.mailAccess,
    };
    const allowAdministrators = body.allowAdministrators === true;
    const clientIdChanged = clientId !== old.clientId;
    const identityChanged = issuerChanged || clientIdChanged;
    const rulesChanged =
      next.emailClaim !== old.emailClaim ||
      next.adminGroup !== old.adminGroup ||
      next.usersGroup !== old.usersGroup ||
      next.requireVerifiedEmail !== old.requireVerifiedEmail ||
      next.newPeople !== old.newPeople ||
      (next.mailAccess === "automatic" && old.mailAccess !== "automatic");
    const needsProof =
      identityChanged ||
      rulesChanged ||
      (allowAdministrators && !this.ssoAllowAdministrators) ||
      (next.privateNetwork && !old.privateNetwork);
    const linked = identityChanged ? this.ssoLinked() : [];
    const storedChanged =
      issuer !== old.issuer || clientIdChanged || next.emailClaim !== old.emailClaim;
    const relinking = this.accounts.filter(
      (a) => this.ssoLinks.get(a.id)?.status === "relink_allowed",
    );
    const invitationsGo = storedChanged || next.newPeople !== old.newPeople;
    if (dryRun)
      return ok({
        issuerChanged,
        issuerSpellingOnly: !issuerChanged && issuer !== old.issuer,
        clientIdChanged,
        emailClaimChanged: next.emailClaim !== old.emailClaim,
        linksRemoved: linked.length,
        people: linked.map((a) => ({ name: a.name, email: a.email })),
        relinksCancelled: storedChanged ? relinking.map((a) => a.name).sort() : [],
        invitationsCancelled: invitationsGo ? this.ssoInvitations.map((i) => i.name).sort() : [],
        clientSecretNeeded: issuerChanged,
        confirmRequired: needsProof && !this.proofOk(session),
      });
    if (linked.length > 0 && body.removeIdentityLinks !== true)
      return err(
        409,
        "conflict",
        `This change of a provider's issuer or client id, or removal of a provider, removes ${String(linked.length)} single sign-on identity link${linked.length === 1 ? "" : "s"}.`,
        { fields: [linksAtRiskField("removeIdentityLinks", linked.length)] },
      );
    if (needsProof && !this.proofOk(session)) return this.confirmRequired();
    for (const a of linked)
      Object.assign(this.ssoLinks.get(a.id) ?? {}, {
        status: "not_linked",
        linkedAt: null,
        relinked: false,
        unlinkedAt: this.now,
      });
    if (storedChanged)
      for (const a of relinking)
        Object.assign(this.ssoLinks.get(a.id) ?? {}, {
          status: "not_linked",
          relinkAllowedAt: null,
          relinkAllowedBy: null,
          relinkExpiresAt: null,
        });
    if (invitationsGo) this.ssoInvitations.splice(0);
    if (issuerChanged) this.ssoIssuerChangedAt = this.now;
    if (clientIdChanged) this.ssoClientIdChangedAt = this.now;
    this.ssoProvider = next;
    this.ssoAllowAdministrators = allowAdministrators;
    this.signIn = {
      ...this.signIn,
      sso: this.signIn.sso.map((p, i) => (i === 0 ? { ...p, buttonName } : p)),
    };
    return ok(this.ssoBody());
  }

  /** `POST …/providers/{p}/remove`. */
  private ssoRemoveProvider(session: Session, body: unknown): Answer {
    const linked = this.ssoLinked();
    if (this.signIn.sso.length === 1 && !this.signIn.local && !this.signIn.mailbox)
      return err(
        409,
        "conflict",
        "Single sign-on is the only way to sign in that is on. Turn on another sign-in method before removing this provider.",
      );
    if (linked.length > 0 && !(isObject(body) && body.removeIdentityLinks === true))
      return err(
        409,
        "conflict",
        `This removal removes ${String(linked.length)} single sign-on identity links.`,
        { fields: [linksAtRiskField("removeIdentityLinks", linked.length)] },
      );
    // Exactly the people the administrator agreed to, as they are now.
    const expected = isObject(body) ? body.expectedLinkedPeople : undefined;
    if (expected !== undefined && expected !== null) {
      const ids = Array.isArray(expected) ? expected : [];
      const same =
        Array.isArray(expected) &&
        new Set(ids).size === linked.length &&
        linked.every((a) => ids.includes(a.id));
      if (!same)
        return err(
          409,
          "conflict",
          "The people linked to this provider changed after you looked. Check who loses their link now, then try again.",
          { fields: [linksAtRiskField("expectedLinkedPeople", linked.length)] },
        );
    }
    if (!this.proofOk(session)) return this.confirmRequired();
    this.ssoLinks.clear();
    this.ssoInvitations.splice(0);
    this.ssoFirstPresent = false;
    this.signIn = { ...this.signIn, sso: this.signIn.sso.slice(1) };
    // The remover's own session from this provider ends too.
    if (session.method === "single_sign_on")
      for (const [token, s] of this.sessions) if (s === session) this.sessions.delete(token);
    return ok(this.ssoBody());
  }

  /** `POST …/providers/{p}/invitations` (proof and recovery checked by the caller). */
  private ssoAddPerson(you: Account, body: unknown): Answer {
    if (this.ssoSettings().newPeople !== "administrator_added_only")
      return err(
        409,
        "conflict",
        "This provider creates accounts automatically; nobody needs to be added.",
      );
    const name = isObject(body) && typeof body.name === "string" ? body.name.trim() : "";
    const raw = isObject(body) && typeof body.email === "string" ? body.email.trim() : "";
    const fields: FieldProblem[] = [];
    if (name === "") fields.push({ field: "name", code: "required", message: "Enter a name." });
    const email = normaliseEmail(raw);
    if (raw === "")
      fields.push({ field: "email", code: "required", message: "Enter an email address." });
    else if (!/^[\x20-\x7e]*$/.test(raw))
      fields.push({
        field: "email",
        code: "not_ascii",
        message:
          "Use an address without accented letters. Single sign-on accepts plain addresses only.",
      });
    else if (!isEmail(raw))
      fields.push({
        field: "email",
        code: "invalid",
        message: "Enter an email address like name@example.com.",
      });
    else if (this.accounts.some((a) => a.email === email))
      fields.push({
        field: "email",
        code: "taken",
        message:
          "Someone already has this address. If their link was removed, use Allow Re-Link instead.",
      });
    else if (this.ssoInvitations.some((i) => i.email === email && i.expiresAt > this.now))
      fields.push({
        field: "email",
        code: "already_added",
        message: "This address was already added and has not signed in yet.",
      });
    if (fields.length > 0)
      return err(422, "validation_failed", "Some values need attention.", { fields });
    this.ssoInvitations.push({
      id: `i-${String(this.nextInvitation++)}`,
      name,
      email,
      createdAt: this.now,
      createdBy: you.email,
      expiresAt: this.now + RELINK_DAYS * DAY,
    });
    return ok(this.ssoBody());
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
    // As serde reads `forwardAttachments: Vec<u32>`: anything else is not valid JSON input.
    const forwardRaw: unknown =
      body.forwardAttachments === undefined ? [] : body.forwardAttachments;
    if (
      !Array.isArray(forwardRaw) ||
      !forwardRaw.every(
        (n) => Number.isInteger(n) && (n as number) >= 0 && (n as number) <= 0xffffffff,
      )
    )
      return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
    const forwarded = forwardRaw as number[];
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
    const recipientNames = new Map<string, string>();
    for (const [name, list] of Object.entries(lists)) {
      if (list === undefined) continue;
      if (!Array.isArray(list)) return err(400, "invalid_body", "The request body is not valid.");
      list.forEach((r: unknown, i) => {
        const address = isObject(r) && typeof r.address === "string" ? r.address : "";
        if (!/^[^@\s"(),:;<>[\]\\]+@[A-Za-z0-9.-]+$/.test(address))
          add(`${name}[${String(i)}].address`, "invalid", "Enter a complete email address.");
        recipients.push({ field: `${name}[${String(i)}]`, address: address.toLowerCase() });
        if (isObject(r) && typeof r.name === "string" && r.name.trim() !== "")
          recipientNames.set(address.toLowerCase(), r.name.trim());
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
    const link = isObject(body.link) ? body.link : null;
    if (forwarded.length > 0 && link?.kind !== "forward")
      add(
        "forwardAttachments",
        "not_allowed",
        "Attachments of the original can only be sent along with a forward.",
      );
    else if (forwarded.length <= this.limits.maxAttachments) {
      // As the server: an index named twice is refused before anything is looked up.
      const named = new Set<number>();
      for (const [i, index] of forwarded.entries()) {
        if (named.has(index))
          add(`forwardAttachments[${String(i)}]`, "duplicate", "This attachment is named twice.");
        named.add(index);
      }
    }
    if (attachments.length + forwarded.length > this.limits.maxAttachments)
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
    const original = link
      ? box.conversations.flatMap((c) => c.messages).find((m) => m.meta.id === link.messageId)
      : undefined;
    if (link && !original)
      add(
        "link.messageId",
        "not_found",
        "The message you are replying to or forwarding was not found.",
      );
    // Round one of drafts: the saved draft this is sent from (removed once Sent has a copy).
    const draftRef = isObject(body.draft) ? body.draft : null;
    if (body.draft !== undefined && body.draft !== null) {
      const keptRaw = draftRef?.keptAttachments ?? [];
      if (
        !draftRef ||
        typeof draftRef.messageId !== "string" ||
        // Required, may be null (a draft of another program).
        !("draftId" in draftRef) ||
        (draftRef.draftId !== null && typeof draftRef.draftId !== "string") ||
        !Array.isArray(keptRaw) ||
        !keptRaw.every((n) => Number.isInteger(n) && (n as number) >= 0)
      )
        return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
    }
    const sentDraftId = typeof draftRef?.messageId === "string" ? draftRef.messageId : null;
    const sentKept = (draftRef?.keptAttachments ?? []) as number[];
    const draftsFolder = this.draftsFolderOf(box);
    const sentDraft = sentDraftId === null ? undefined : box.drafts.get(sentDraftId);
    const draftStored =
      sentDraftId !== null &&
      box.conversations.some(
        (c) => c.folderId === draftsFolder?.id && c.messages.some((m) => m.meta.id === sentDraftId),
      );
    // As the engine: a WeMailIt draft is named by its copy and its draft id; another id (or
    // none) reads like a missing draft. A draft of another program has no id.
    const sentDraftIdNamed = typeof draftRef?.draftId === "string" ? draftRef.draftId : null;
    const idMismatch =
      sentDraft !== undefined &&
      sentDraft.draftId !== null &&
      sentDraft.draftId !== sentDraftIdNamed;
    const sentDraftGone = sentDraftId !== null && (!sentDraft || !draftStored || idMismatch);
    if (sentDraftGone)
      add(
        "draft.messageId",
        "not_found",
        "The saved draft was not found. It may have been sent or deleted elsewhere.",
      );
    const named = new Set<number>();
    for (const [i, index] of sentKept.entries()) {
      if (named.has(index))
        add(
          `draft.keptAttachments[${String(i)}]`,
          "duplicate",
          "This file of the saved draft is listed twice.",
        );
      else if (sentDraftGone || !sentDraft?.files.some((f) => f.index === index))
        // As the engine: each kept file the saved draft no longer has, by its place;
        // nothing is sent and nothing removed.
        add(
          `draft.keptAttachments[${String(i)}]`,
          "kept_file_missing",
          "This file of the saved draft could not be found. Add it again, or remove it.",
        );
      named.add(index);
    }
    const keptFiles = sentKept.flatMap((index) => {
      const file = sentDraft?.files.find((f) => f.index === index);
      return file ? [file] : [];
    });
    if (
      attachments.length + forwarded.length <= this.limits.maxAttachments &&
      attachments.length + forwarded.length + sentKept.length > this.limits.maxAttachments
    )
      add("attachments", "too_many", "Too many attachments.");
    // Pictures in the text: with their bytes, or kept from the saved draft by index.
    const keptPictures: unknown = draftRef?.keptPictures;
    if (Array.isArray(keptPictures) && keptPictures.length > 0 && sentDraftId === null)
      add("draft.keptPictures", "not_allowed", "Pictures can only be kept from a saved draft.");
    const pictures = fakePictures(
      body,
      typeof body.html === "string" ? body.html : null,
      sentDraftGone ? [] : (sentDraft?.files ?? []),
      "draft.keptPictures",
      keptPictures,
    );
    if (pictures.invalid)
      return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
    if (pictures.tooLarge)
      return err(413, "message_too_large", "A picture is larger than WeMailIt sends.", {
        fields: pictures.problems.filter((p) => p.code === "too_large" || p.code === "too_many"),
      });
    problems.push(...pictures.problems);
    size += pictures.bytes;
    if (problems.length > 0)
      return err(422, "validation_failed", "Some values need attention.", { fields: problems });
    size += keptFiles.reduce((n, f) => n + f.size, 0);
    if (tooLarge || size > this.limits.maxMessageBytes)
      return err(413, "message_too_large", "The message is too large.");
    // The engine's check: the original's forwardable parts (every part, pictures in its text
    // too since decision 17), each within the attachment limit, all within the message limit.
    const forwardedFiles: FakeAttachment[] = [];
    if (original && link?.kind === "forward" && forwarded.length > 0) {
      const files =
        (original.body as { attachments?: FakeAttachment[] } | undefined)?.attachments ?? [];
      const overLimit: FieldProblem[] = [];
      let total = 0;
      for (const [i, index] of forwarded.entries()) {
        const field = `forwardAttachments[${String(i)}]`;
        const file = files.find((a) => a.index === index && a.forwardable);
        if (!file) add(field, "not_found", "The original has no such attachment to forward.");
        else {
          total += file.size;
          forwardedFiles.push(file);
          if (file.size > this.limits.maxAttachmentBytes)
            overLimit.push({
              field,
              code: "too_large",
              message: `Each file can be at most ${String(this.limits.maxAttachmentBytes)} bytes.`,
            });
        }
      }
      if (problems.length > 0)
        return err(422, "validation_failed", "Some values need attention.", { fields: problems });
      if (overLimit.length === 0 && size + total > this.limits.maxMessageBytes)
        overLimit.push({
          field: "message",
          code: "too_large",
          message: `A message can carry at most ${String(this.limits.maxMessageBytes)} bytes in all.`,
        });
      if (overLimit.length > 0)
        return err(413, "message_too_large", "The message is larger than WeMailIt sends.", {
          fields: overLimit,
        });
    }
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
    if (!accepted.some((r) => r.address === FAKE_UNKNOWN_OUTCOME))
      this.contacts.recordSent(
        box.account.email,
        accepted.map((r) => ({ address: r.address, name: recipientNames.get(r.address) ?? null })),
      );
    this.transmitted.push({
      from: box.account.email,
      recipients: accepted.map((r) => r.address),
      subject,
      text: body.text,
      html: typeof body.html === "string" ? body.html : null,
      files: [
        ...(attachments as unknown[]).map((a) =>
          isObject(a) && typeof a.filename === "string" ? a.filename : "",
        ),
        ...forwardedFiles.map((f) => f.filename ?? "attachment"),
        ...keptFiles.map((f) => f.filename ?? "attachment"),
      ],
      ...(pictures.parts.length > 0
        ? { pictures: pictures.parts.map((p) => p.contentId ?? "") }
        : {}),
    });
    if (accepted.some((r) => r.address === FAKE_UNKNOWN_OUTCOME)) {
      box.sends.set(key, { kind: "unknown" });
      return sendOutcomeUnknown();
    }
    // As the engine after the Sent copy: the original is marked answered or forwarded.
    // A mark the mail server refuses (`refuseMarks`) is only logged; the send succeeds.
    if (original && link && !this.refuseMarks) {
      const flags = original.meta.flags as Record<string, boolean>;
      if (link.kind === "forward") flags.forwarded = true;
      else flags.answered = true;
      this.changedMail(box.account.email);
    }
    const messageId = `fake-${String(this.transmitted.length)}@example.test`;
    const stored = `m-sent-${String(this.transmitted.length)}`;
    const copy: {
      status: string;
      folderId: string | null;
      messageId: string | null;
      draftRemoval?: string | null;
    } =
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
    // As the engine: the draft is removed only after the copy in Sent was saved. When the
    // copy in Sent failed (or there is no Sent folder) the draft stays as the person's
    // copy of what was sent, listed as "Sent · Kept Here".
    let draftRemoval: string | null = null;
    if (sentDraftId !== null && sentDraft) {
      if (this.sentCopyMode === "saved") {
        if (this.draftRemovalTrouble) {
          sentDraft.sent = "removing";
          draftRemoval = "removing";
        } else {
          this.removeStored(box, sentDraftId);
          draftRemoval = "removed";
        }
      } else if (this.sentCopyMode !== "pending") {
        sentDraft.sent = "kept_here";
        // As the engine: the message as it was sent is kept for Save To Sent.
        sentDraft.sentCopy = {
          stored,
          subject,
          text: body.text,
          to: accepted.map((r) => r.address),
        };
        draftRemoval = "kept_here";
      }
      if (draftRemoval !== "removed") this.changedMail(box.account.email);
    }
    copy.draftRemoval = draftRemoval;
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
            flags: { seen: true, answered: false, flagged: false, draft: false, forwarded: false },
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

  // ------------------------------------------------------------ drafts (round one)

  /** The folder drafts are saved in: the one chosen, else the Drafts role, else "Drafts". */
  private draftsFolderOf(box: FakeMailbox): FakeMailbox["folders"][number] | undefined {
    if (box.draftsFolderId !== null) {
      const chosen = box.folders.find((f) => f.id === box.draftsFolderId);
      if (chosen) return chosen;
    }
    return (
      box.folders.find((f) => f.role === "drafts") ??
      box.folders.find((f) => f.name.toLowerCase() === "drafts")
    );
  }

  /** The `mail_drafts` limit: 120 requests per person per 10 minutes. */
  private countDraftRequest(box: FakeMailbox): Answer | null {
    const since = this.now - DRAFT_WINDOW_SECONDS;
    box.draftRequests = box.draftRequests.filter((t) => t > since);
    if (box.draftRequests.length >= DRAFT_REQUESTS) {
      const first = box.draftRequests[0] ?? this.now;
      return err(429, "rate_limited", "Too many draft saves in a short time.", {
        retryAfterSeconds: Math.max(1, first + DRAFT_WINDOW_SECONDS - this.now),
      });
    }
    box.draftRequests.push(this.now);
    return null;
  }

  private draftsFolderView(box: FakeMailbox): Record<string, unknown> {
    return {
      accountId: box.account.id,
      folder: this.draftsFolderOf(box) ?? null,
      chosen: box.draftsFolderId !== null,
    };
  }

  /** `POST /mail/accounts/{id}/drafts-folder`: create "Drafts", or choose a folder. */
  private setDraftsFolder(box: FakeMailbox, body: unknown): Answer {
    const invalid = err(
      400,
      "invalid_body",
      "The request body is not valid JSON or is missing fields.",
    );
    if (!isObject(body) || Object.keys(body).some((k) => k !== "action" && k !== "folderId"))
      return invalid;
    if (body.action !== "create" && body.action !== "choose") return invalid;
    if (body.folderId !== undefined && body.folderId !== null && typeof body.folderId !== "string")
      return invalid;
    const problem = (code: string, message: string) =>
      err(422, "validation_failed", "Some values need attention.", {
        fields: [{ field: "folderId", code, message }],
      });
    if (body.action === "create") {
      if (!this.draftsFolderOf(box)) {
        const n = box.folders.length + 1;
        box.folders.push({
          id: `f${String(n)}`,
          accountId: box.account.id,
          name: "Drafts",
          delimiter: "/",
          role: "drafts",
          selectable: true,
          totalCount: 0,
          unreadCount: 0,
          lastSyncedAt: this.now,
        });
      }
      return ok(this.draftsFolderView(box));
    }
    if (typeof body.folderId !== "string") return problem("required", "Choose a folder.");
    const folder = box.folders.find((f) => f.id === body.folderId);
    if (!folder) return problem("not_found", "That folder was not found.");
    // As the engine: a folder with another special use (Inbox, Sent, Trash, Junk,
    // Archive, All, Flagged) holds real mail, never drafts.
    const role = folder.role ?? null;
    if ((role !== null && role !== "drafts") || !folder.selectable)
      return problem("not_allowed", "Drafts cannot be saved in that folder.");
    box.draftsFolderId = folder.id;
    return ok(this.draftsFolderView(box));
  }

  /**
   * `POST /mail/accounts/{id}/drafts` like the engine's: the send's field checks without
   * a recipient needed, then the new copy is stored and the copy it replaces goes (kept
   * when it changed on another device: the new one is a new draft).
   */
  private saveDraft(box: FakeMailbox, body: unknown): Answer {
    const invalid = err(
      400,
      "invalid_body",
      "The request body is not valid JSON or is missing fields.",
    );
    const known = [
      "draftId",
      "savedCopyId",
      "keptAttachments",
      "from",
      "to",
      "cc",
      "bcc",
      "subject",
      "text",
      "html",
      "attachments",
      "link",
      "forwardAttachments",
      "manual",
      "keptPictures",
      "pictures",
    ];
    if (!isObject(body) || Object.keys(body).some((k) => !known.includes(k))) return invalid;
    if (body.manual !== undefined && body.manual !== null && typeof body.manual !== "boolean")
      return invalid;
    const manual = body.manual === true;
    this.draftManualSaves.push(manual);
    const indexes = (v: unknown): number[] | null =>
      v === undefined
        ? []
        : Array.isArray(v) &&
            v.every((n) => Number.isInteger(n) && (n as number) >= 0 && (n as number) <= 0xffffffff)
          ? (v as number[])
          : null;
    const kept = indexes(body.keptAttachments);
    const forwarded = indexes(body.forwardAttachments);
    if (!kept || !forwarded) return invalid;
    for (const k of ["draftId", "savedCopyId", "subject", "text"])
      if (body[k] !== undefined && body[k] !== null && typeof body[k] !== "string") return invalid;
    if (JSON.stringify(body).length > this.limits.maxRequestBytes)
      return err(413, "payload_too_large", "The request body is too large.");
    const problems: FieldProblem[] = [];
    const add = (field: string, code: string, message: string) => {
      problems.push({ field, code, message });
    };
    const savedCopyId = typeof body.savedCopyId === "string" ? body.savedCopyId : null;
    const draftId = typeof body.draftId === "string" ? body.draftId : null;
    if (draftId !== null && !/^[0-9a-f]{32}$/.test(draftId))
      add("draftId", "invalid", "This is not a WeMailIt draft id.");
    const from = isObject(body.from) ? body.from : null;
    if (from && normaliseEmail(String(from.address)) !== box.account.email)
      add("from.address", "not_allowed", "You can only send from this account's own address.");
    const lists: Record<"to" | "cc" | "bcc", { name: string | null; address: string }[]> = {
      to: [],
      cc: [],
      bcc: [],
    };
    for (const name of ["to", "cc", "bcc"] as const) {
      const list: unknown = body[name];
      if (list === undefined) continue;
      if (!Array.isArray(list)) return invalid;
      list.forEach((r: unknown, i) => {
        const address = isObject(r) && typeof r.address === "string" ? r.address : "";
        if (!/^[^@\s"(),:;<>[\]\\]+@[A-Za-z0-9.-]+$/.test(address))
          add(`${name}[${String(i)}].address`, "invalid", "Enter a complete email address.");
        const given = isObject(r) && typeof r.name === "string" ? r.name : "";
        // eslint-disable-next-line no-control-regex
        if (/[\u0000-\u001f\u007f]/.test(given))
          add(`${name}[${String(i)}].name`, "invalid", "A name cannot contain line breaks.");
        lists[name].push({ name: given.trim() === "" ? null : given.trim(), address });
      });
    }
    if (lists.to.length + lists.cc.length + lists.bcc.length > this.limits.maxRecipients)
      add("recipients", "too_many", "Too many recipients.");
    const subject = typeof body.subject === "string" ? body.subject : "";
    // eslint-disable-next-line no-control-regex
    if (/[\u0000-\u001f\u007f]/.test(subject))
      add("subject", "invalid", "The subject cannot contain line breaks or control characters.");
    const text = typeof body.text === "string" ? body.text : "";
    const html = typeof body.html === "string" ? body.html : null;
    const attachments: unknown[] = Array.isArray(body.attachments) ? body.attachments : [];
    const link = isObject(body.link) ? body.link : null;
    if (forwarded.length > 0 && link?.kind !== "forward")
      add(
        "forwardAttachments",
        "not_allowed",
        "Attachments of the original can only be sent along with a forward.",
      );
    if (kept.length > 0 && savedCopyId === null)
      add(
        "keptAttachments",
        "not_allowed",
        "Files can only be kept from a saved copy of the draft.",
      );
    else {
      const named = new Set<number>();
      for (const [i, index] of kept.entries()) {
        if (named.has(index))
          add(
            `keptAttachments[${String(i)}]`,
            "duplicate",
            "This file of the saved draft is listed twice.",
          );
        named.add(index);
      }
    }
    if (attachments.length + forwarded.length + kept.length > this.limits.maxAttachments)
      add("attachments", "too_many", "Too many attachments.");
    let size = new TextEncoder().encode(subject + text + (html ?? "")).length;
    let tooLarge = false;
    const uploaded: FakeAttachment[] = [];
    for (const [i, a] of attachments.entries()) {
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
      uploaded.push({
        index: 0,
        filename: isObject(a) && typeof a.filename === "string" ? a.filename : null,
        contentType: type,
        size: bytes,
        inline: false,
        forwardable: true,
      });
    }
    const original =
      link && typeof link.messageId === "string"
        ? box.conversations.flatMap((c) => c.messages).find((m) => m.meta.id === link.messageId)
        : undefined;
    if (link && !original)
      add(
        "link.messageId",
        "not_found",
        "The message you are replying to or forwarding was not found.",
      );
    // Pictures in the text: new ones checked now, kept ones once the saved copy is known.
    const fresh = fakePictures(body, html, null, "keptPictures", undefined, false);
    if (fresh.invalid) return invalid;
    const keptPictures: unknown = body.keptPictures;
    if (keptPictures !== undefined && !Array.isArray(keptPictures)) return invalid;
    if (Array.isArray(keptPictures) && keptPictures.length > 0 && savedCopyId === null)
      add(
        "keptPictures",
        "not_allowed",
        "Pictures can only be kept from a saved copy of the draft.",
      );
    problems.push(...fresh.problems);
    size += fresh.bytes;
    if (fresh.tooLarge)
      return err(413, "message_too_large", "A picture is larger than WeMailIt sends.", {
        fields: fresh.problems.filter((p) => p.code === "too_large" || p.code === "too_many"),
      });
    if (problems.length > 0)
      return err(422, "validation_failed", "Some values need attention.", { fields: problems });
    if (tooLarge || size > this.limits.maxMessageBytes)
      return err(413, "message_too_large", "The draft is larger than WeMailIt saves.");

    // The engine.
    const folder = this.draftsFolderOf(box);
    if (!folder)
      return err(
        409,
        "drafts_folder_missing",
        "This account has no Drafts folder. Create one, or choose a folder for drafts.",
      );
    const trouble = this.nextDraftSaves.shift();
    if (trouble === "full")
      return err(
        507,
        "mailbox_full",
        "The mailbox is full, so the draft was not saved on the mail server.",
      );
    if (trouble === "busy")
      return err(
        429,
        "mail_busy",
        "This draft is being saved, or was saved moments ago. It is saved again shortly.",
        { retryAfterSeconds: 5 },
      );
    if (trouble === "throttled")
      return err(429, "rate_limited", "Too many draft saves in a short time.", {
        retryAfterSeconds: 60,
      });
    if (trouble === "unavailable")
      return err(502, "mail_server_unavailable", "The mail server cannot be reached.");
    if (trouble === "refused")
      return err(422, "mail_action_refused", "The Drafts folder is read-only on the mail server.");
    // The copy it continues (its direct predecessor): a draft of yours in the Drafts
    // folder. One that is gone, or not found, is no predecessor: nothing is removed and
    // the draft is saved all the same ("removed_elsewhere"), but its files cannot be kept.
    const found = savedCopyId === null ? undefined : box.drafts.get(savedCopyId);
    const foundMessage =
      savedCopyId === null
        ? undefined
        : box.conversations.flatMap((c) => c.messages).find((m) => m.meta.id === savedCopyId);
    // As the engine: a copy written as another draft than the request's `draftId` is no
    // predecessor of this one (nothing of it is removed, and its files cannot be kept).
    const otherDraft =
      found !== undefined &&
      draftId !== null &&
      found.draftId !== null &&
      found.draftId !== draftId;
    const old =
      found && foundMessage?.meta.folderId === folder.id && !otherDraft ? found : undefined;
    const baseGone = savedCopyId !== null && !old;
    const keptMissing = (place: number): FieldProblem => ({
      field: `keptAttachments[${String(place)}]`,
      code: "kept_file_missing",
      message: "This file of the saved draft could not be found. Add it again, or remove it.",
    });
    if (baseGone && kept.length > 0)
      return err(422, "validation_failed", "Some values need attention.", {
        fields: [
          {
            field: "savedCopyId",
            code: "not_found",
            message: "The saved draft was not found. It may have been sent or deleted elsewhere.",
          },
          ...kept.map((_, i) => keptMissing(i)),
        ],
      });
    const keptFiles: FakeAttachment[] = [];
    const missing: FieldProblem[] = [];
    for (const [i, index] of kept.entries()) {
      const file = old?.files.find((f) => f.index === index);
      if (file) keptFiles.push(file);
      else missing.push(keptMissing(i));
    }
    if (missing.length > 0)
      return err(422, "validation_failed", "Some values need attention.", { fields: missing });
    // As the engine: kept pictures come from the saved copy itself, by index.
    const pictures = fakePictures(
      { pictures: body.pictures },
      html,
      old?.files ?? [],
      "keptPictures",
      body.keptPictures,
    );
    if (pictures.problems.length > 0)
      return err(422, "validation_failed", "Some values need attention.", {
        fields: pictures.problems,
      });
    const forwardedFiles: FakeAttachment[] = [];
    if (original && link?.kind === "forward") {
      const files =
        (original.body as { attachments?: FakeAttachment[] } | undefined)?.attachments ?? [];
      for (const index of forwarded) {
        const file = files.find((f) => f.index === index && f.forwardable);
        if (!file)
          return err(422, "validation_failed", "Some values need attention.", {
            fields: [
              {
                field: "forwardAttachments",
                code: "not_found",
                message: "The original has no such attachment to forward.",
              },
            ],
          });
        forwardedFiles.push(file);
      }
    }
    const total =
      size -
      fresh.bytes +
      pictures.bytes +
      [...keptFiles, ...forwardedFiles].reduce((n, f) => n + f.size, 0);
    // As the engine: only the direct predecessor is ever removed. Any other copy of the
    // same draft in the folder (another tab, browser or device) means it was changed
    // elsewhere: that copy is kept and this one is saved as a new draft.
    const continued = old ? old.draftId : draftId;
    const others =
      continued === null
        ? []
        : [...box.drafts.entries()].filter(
            ([mid, d]) =>
              d.draftId === continued &&
              mid !== savedCopyId &&
              box.conversations.some(
                (c) => c.folderId === folder.id && c.messages.some((m) => m.meta.id === mid),
              ),
          );
    const elsewhere = old?.changedElsewhere === true || others.length > 0;
    // As the engine's size fence: the predecessor itself was rewritten in place by another
    // program. It is kept (and no longer this draft's), this save keeps the draft id.
    const rewritten = !elsewhere && old?.rewritten === true;
    let note: string | null = elsewhere || rewritten ? "newer_copy_elsewhere" : null;
    const otherCopyId = elsewhere ? (others[0]?.[0] ?? savedCopyId) : null;
    let id = elsewhere ? null : (old?.draftId ?? null);
    if (!old && !elsewhere) {
      if (baseGone) note = "removed_elsewhere";
      if (draftId !== null) {
        // A draft saved before whose copy is not named continues from its id; it was
        // removed elsewhere (sent or deleted) when no copy carries that id any more.
        if (box.draftIds.has(draftId)) note = "removed_elsewhere";
        box.draftIds.add(draftId);
        id = draftId;
      }
    }
    // Large drafts: an automatic save at most every two minutes per draft (per account
    // while the draft has no copy yet); a save the person asked for is never held back.
    const paceKey = continued !== null && (old || others.length > 0) ? continued : "account";
    if (total > BIG_DRAFT_BYTES && !manual) {
      const last = box.bigSaves.get(paceKey);
      if (last !== undefined && this.now - last < BIG_DRAFT_SECONDS)
        return err(
          429,
          "mail_busy",
          "This draft is large, so it is saved automatically at most every two minutes. Save it yourself to save it now.",
          { retryAfterSeconds: BIG_DRAFT_SECONDS - (this.now - last) },
        );
    }
    // A save the person asked for is never held back by that, but a large draft is saved
    // that way at most every 10 seconds (so a client cannot upload it continuously).
    if (total > BIG_DRAFT_BYTES && manual) {
      const last = box.bigSaves.get(`manual:${paceKey}`);
      if (last !== undefined && this.now - last < MANUAL_BIG_DRAFT_SECONDS)
        return err(
          429,
          "mail_busy",
          "This draft is large, so saving it yourself works at most every 10 seconds. Try again in a moment.",
          { retryAfterSeconds: MANUAL_BIG_DRAFT_SECONDS - (this.now - last) },
        );
    }
    const newId = id ?? this.newDraftId(box);
    if (total > BIG_DRAFT_BYTES) {
      box.bigSaves.set(newId, this.now);
      box.bigSaves.set("account", this.now);
      if (manual) {
        box.bigSaves.set(`manual:${newId}`, this.now);
        box.bigSaves.set("manual:account", this.now);
      }
    }
    // The engine's order: the text's pictures (multipart/related), then the files.
    const files = [...pictures.parts, ...keptFiles, ...forwardedFiles, ...uploaded].map(
      (f, index) => ({ ...f, index }),
    );
    const revision = old && !elsewhere ? old.revision + 1 : 1;
    const record: FakeDraft = {
      draftId: newId,
      revision,
      to: lists.to,
      cc: lists.cc,
      bcc: lists.bcc,
      subject,
      text,
      html,
      files,
      link:
        link &&
        (link.kind === "reply" || link.kind === "forward") &&
        typeof link.messageId === "string"
          ? { kind: link.kind, messageId: link.messageId }
          : null,
      changedElsewhere: false,
      editable: true,
    };
    const messageId = this.storeDraft(box, folder.id, record, total);
    let oldCopy = "none";
    if (old && savedCopyId !== null) {
      if (elsewhere) oldCopy = "kept";
      else if (rewritten) {
        // Kept and listed, no longer this engine's copy.
        old.rewritten = false;
        oldCopy = "kept";
      } else if (old.draftId === null) {
        // A draft of another program goes to Trash, never removed.
        const trash = box.folders.find((f) => f.role === "trash");
        if (trash) {
          this.mailAction(box, folder, "move", { messageIds: [savedCopyId], target: "trash" });
          oldCopy = "moved_to_trash";
        } else oldCopy = "kept";
      } else {
        // `draftOldCopy`: the engine could not remove it now ("pending": the next sync
        // tries again) or keeps it ("kept": no size to check, or neither UIDPLUS nor MOVE).
        // Either way it is no longer listed.
        this.removeStored(box, savedCopyId);
        oldCopy = this.draftOldCopy ?? "removed";
        this.draftOldCopy = null;
      }
    }
    return ok({
      draftId: newId,
      revision,
      folderId: folder.id,
      messageId,
      savedAt: this.now,
      note,
      otherCopyId,
      oldCopy,
      attachments: files,
    });
  }

  private newDraftId(box: FakeMailbox): string {
    const n = box.draftIds.size + 1;
    const id = n.toString(16).padStart(32, "0");
    box.draftIds.add(id);
    return id;
  }

  /** Stores a draft as its own conversation in the Drafts folder; answers its message id. */
  private storeDraft(box: FakeMailbox, folderId: string, record: FakeDraft, size: number): string {
    this.draftSeq += 1;
    const id = `m-draft-${String(this.draftSeq)}`;
    const me = { name: box.account.displayName, address: box.account.email };
    const snippet = record.text.slice(0, 80);
    box.drafts.set(id, record);
    box.conversations.unshift({
      folderId,
      summary: {
        id: `c-${id}`,
        subject: record.subject,
        participants: [me, ...record.to],
        messageCount: 1,
        unreadCount: 0,
        flagged: false,
        hasAttachments: record.files.length > 0,
        latestDate: this.now,
        snippet,
      },
      messages: [
        {
          meta: {
            id,
            folderId,
            date: this.now,
            subject: record.subject,
            from: [me],
            to: record.to,
            cc: record.cc,
            flags: { seen: true, answered: false, flagged: false, draft: true, forwarded: false },
            hasAttachments: record.files.length > 0,
            snippet,
            size,
          },
          body: { messageId: id, text: record.text, hasHtml: false, attachments: record.files },
        },
      ],
    });
    recount(box);
    return id;
  }

  /** Removes one stored message (the engine's `UID EXPUNGE` of a replaced or sent draft). */
  private removeStored(box: FakeMailbox, messageId: string): void {
    box.drafts.delete(messageId);
    for (const c of box.conversations)
      c.messages = c.messages.filter((m) => m.meta.id !== messageId);
    box.conversations = box.conversations.filter((c) => c.messages.length > 0);
    for (const c of box.conversations) refreshSummary(c);
    recount(box);
  }

  /** `GET /mail/messages/{id}/draft`: only a draft in its account's Drafts folder opens. */
  private openDraft(box: FakeMailbox, messageId: string): Answer {
    const notFound = err(404, "not_found", "Not found.");
    const folder = this.draftsFolderOf(box);
    const message = box.synced
      ? box.conversations.flatMap((c) => c.messages).find((m) => m.meta.id === messageId)
      : undefined;
    const record = box.drafts.get(messageId);
    if (!folder || !message || !record || message.meta.folderId !== folder.id) return notFound;
    const original = record.link?.messageId
      ? box.conversations
          .flatMap((c) => c.messages)
          .some((m) => m.meta.id === record.link?.messageId)
      : false;
    return ok({
      messageId,
      accountId: box.account.id,
      draftId: record.draftId,
      revision: record.draftId === null ? null : record.revision,
      to: record.to,
      cc: record.cc,
      bcc: record.bcc,
      subject: record.subject,
      text: record.text,
      html: record.html,
      attachments: record.files,
      link: record.link
        ? { kind: record.link.kind, messageId: original ? record.link.messageId : null }
        : null,
      editable: record.editable,
      savedAt: typeof message.meta.date === "number" ? message.meta.date : null,
    });
  }

  /**
   * `POST /mail/messages/{id}/draft/choose` like the engine's: this copy and the other must
   * still be those copies, and neither draft may have a newer copy (the fence); otherwise
   * nothing moves (`changed_again`, with the other draft's newest copy). The copy not kept
   * goes to Trash (never removed), with the other draft's older copies saved here.
   */
  private chooseDraftCopy(box: FakeMailbox, messageId: string, body: unknown): Answer {
    const notFound = err(404, "not_found", "Not found.");
    const all = box.conversations.flatMap((c) => c.messages);
    // The owner-scoped lookup first, as the server's: before the body is looked at.
    if (!box.synced || !all.some((m) => m.meta.id === messageId)) return notFound;
    if (
      !isObject(body) ||
      Object.keys(body).some((k) => !["draftId", "otherCopyId", "keep"].includes(k)) ||
      typeof body.draftId !== "string" ||
      typeof body.otherCopyId !== "string" ||
      (body.keep !== "mine" && body.keep !== "other")
    )
      return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
    const otherId = body.otherCopyId;
    const invalid = (field: string, message: string) =>
      err(422, "validation_failed", "Some values need attention.", {
        fields: [{ field, code: "invalid", message }],
      });
    if (!/^[0-9a-f]{32}$/.test(body.draftId))
      return invalid("draftId", "This is not a WeMailIt draft id.");
    if (otherId === messageId)
      return invalid("otherCopyId", "The other copy must be another message.");
    const folder = this.draftsFolderOf(box);
    const stored = (id: string) =>
      folder !== undefined && all.some((m) => m.meta.id === id && m.meta.folderId === folder.id);
    const inDrafts = (id: string) => stored(id) && box.drafts.has(id);
    // As the server and the desktop app: no Drafts folder is its own answer (nothing moved).
    if (!folder)
      return err(
        409,
        "drafts_folder_missing",
        "This account has no Drafts folder, so no copy can be chosen.",
      );
    const mine = box.drafts.get(messageId);
    if (!mine || !inDrafts(messageId) || mine.draftId !== body.draftId) return notFound;
    const changed = (otherCopyId: string | null) =>
      ok({
        outcome: "changed_again",
        keptId: null,
        draftsFolderId: folder.id,
        trashFolderId: null,
        trashed: [],
        otherCopyId,
      });
    // As the engine: any message stored in this Drafts folder can be the other copy
    // (another program's draft too, with no record here and so no draft id).
    if (!stored(otherId)) return changed(null);
    const other = box.drafts.get(otherId);
    const otherDraftId = other?.draftId ?? null;
    // As the engine: another of the person's changes, or a save of this draft, is running.
    if (this.chooseTrouble === "busy") {
      this.chooseTrouble = null;
      return err(
        429,
        "mail_busy",
        "This draft is being saved, or your mail is being synced. Try again in a moment.",
      );
    }
    const copiesOf = (draftId: string | null) =>
      draftId === null
        ? []
        : [...box.drafts.entries()]
            .filter(([id, d]) => d.draftId === draftId && inDrafts(id))
            .map(([id]) => id);
    const newestOf = (draftId: string | null) =>
      copiesOf(draftId).reduce<string | null>(
        (best, id) => (best === null || draftSeq(id) > draftSeq(best) ? id : best),
        null,
      );
    const mineNewer = copiesOf(mine.draftId).some(
      (id) => id !== messageId && id !== otherId && draftSeq(id) > draftSeq(messageId),
    );
    const otherNewer = copiesOf(otherDraftId).some(
      (id) => id !== otherId && draftSeq(id) > draftSeq(otherId),
    );
    if (mineNewer || otherNewer || other?.changedAgain === true) {
      if (other) other.changedAgain = false;
      return changed(otherDraftId === mine.draftId ? otherId : newestOf(otherDraftId));
    }
    const trash = box.folders.find((f) => f.role === "trash");
    if (!trash) return err(422, "mail_action_refused", "This account has no Trash folder.");
    if (this.chooseTrouble === "refused") {
      this.chooseTrouble = null;
      return err(
        422,
        "mail_action_refused",
        "The mail server cannot move messages safely (it supports neither MOVE nor UIDPLUS).",
      );
    }
    const discarded = body.keep === "mine" ? otherId : messageId;
    // The other draft's older copies saved here (not changed elsewhere) go with it.
    const older =
      otherDraftId === mine.draftId
        ? []
        : copiesOf(otherDraftId).filter(
            (id) =>
              id !== otherId &&
              draftSeq(id) < draftSeq(otherId) &&
              box.drafts.get(id)?.changedElsewhere !== true,
          );
    const moved = this.mailAction(box, folder, "move", {
      messageIds: [discarded, ...older],
      target: "trash",
    });
    const results =
      (moved.body as { results?: { messageId: string; movedToMessageId?: string }[] } | undefined)
        ?.results ?? [];
    // As the engine: the copy kept saves on without a conflict (it is the newest there is).
    if (body.keep === "other" && other) other.changedElsewhere = false;
    this.changedMail(box.account.email);
    return ok({
      outcome: "done",
      keptId: body.keep === "mine" ? messageId : otherId,
      draftsFolderId: folder.id,
      trashFolderId: trash.id,
      trashed: results.map((r) => ({
        messageId: r.messageId,
        trashMessageId: r.movedToMessageId ?? null,
      })),
      otherCopyId: null,
    });
  }

  /**
   * `POST /mail/messages/{id}/draft/save-to-sent` like the engine's: for a draft kept for a
   * failed copy in Sent, the message as it was sent goes to Sent, then the draft goes. A
   * failure leaves the draft; a repeat with the same key answers the first outcome.
   */
  private saveDraftToSent(box: FakeMailbox, messageId: string, body: unknown): Answer {
    const notFound = err(404, "not_found", "Not found.");
    // The owner-scoped lookup first, as the server's. A draft that is gone may still have
    // been saved to Sent with this key (answered from the record below); with an unknown
    // draft every problem with the body is not found too.
    const all = box.conversations.flatMap((c) => c.messages);
    const known = box.synced && all.some((m) => m.meta.id === messageId);
    if (
      !isObject(body) ||
      Object.keys(body).some((k) => k !== "idempotencyKey") ||
      typeof body.idempotencyKey !== "string"
    )
      return known
        ? err(400, "invalid_body", "The request body is not valid JSON or is missing fields.")
        : notFound;
    const key = body.idempotencyKey;
    if (!/^[A-Za-z0-9._:-]{1,128}$/.test(key))
      return known
        ? err(422, "validation_failed", "Some values need attention.", {
            fields: [
              {
                field: "idempotencyKey",
                code: "invalid",
                message: "Use 1 to 128 letters, digits, '.', '_', ':' or '-'.",
              },
            ],
          })
        : notFound;
    const recordKey = `${box.account.id}/${messageId}/${key}`;
    const stored = this.savedToSent.get(recordKey);
    if (stored) return ok({ ...stored, replayed: true });
    if (!known) return notFound;
    const draft = box.drafts.get(messageId);
    const waiting = draft?.sent === "kept_here" ? draft.sentCopy : undefined;
    if (!draft || !waiting)
      return err(
        422,
        "mail_action_refused",
        "This draft has no copy waiting to be saved to Sent. It was saved there already, or it was not sent from here.",
      );
    const trouble = this.nextSaveToSent.shift();
    if (trouble === "busy")
      return err(429, "mail_busy", "This draft is being saved to Sent. Try again in a moment.");
    if (trouble === "rate_limited")
      return err(429, "rate_limited", "Too many requests. Try again in a moment.");
    if (trouble === "full")
      return err(
        507,
        "mailbox_full",
        "The mailbox is full, so the copy was not saved in Sent. The draft stays.",
      );
    if (trouble === "refused")
      return err(422, "mail_action_refused", "The Sent folder is read-only on the mail server.");
    if (trouble === "unavailable")
      return err(502, "mail_server_unavailable", "The mail server cannot be reached.");
    const sent = box.folders.find((f) => f.role === "sent");
    if (!sent)
      return err(
        422,
        "mail_action_refused",
        "This account has no Sent folder, so the copy cannot be saved there.",
      );
    const already = all.some((m) => m.meta.id === waiting.stored);
    if (!already)
      this.storeSentCopy(box, waiting.stored, waiting.subject, waiting.text, waiting.to);
    // Exception (b): the draft goes only now that the copy is in Sent; one that changed
    // elsewhere stays, listed as in Sent (never kept here, no Save To Sent).
    const stays = trouble === "not_removed";
    if (stays) {
      draft.sent = "in_sent";
      delete draft.sentCopy;
    } else this.removeStored(box, messageId);
    this.changedMail(box.account.email);
    const saved = {
      sentFolderId: sent.id,
      sentMessageId: waiting.stored,
      alreadySaved: already,
      draft: stays ? "not_removed" : "removed",
      replayed: false,
    };
    this.savedToSent.set(recordKey, saved);
    if (trouble === "lost") this.loseResponse = true;
    return ok(saved);
  }

  /** Tests: the draft `messageId` was saved again on another device while being compared. */
  changeDraftAgain(email: string, messageId: string): void {
    const draft = this.mailboxes.get(email)?.drafts.get(messageId);
    if (!draft) throw new Error(`no draft ${messageId}`);
    draft.changedAgain = true;
  }

  /** Tests: the next choice of a copy is refused by the mail server (nothing moves). */
  refuseNextChoice(): void {
    this.chooseTrouble = "refused";
  }

  /** Tests: the next choice of a copy finds the draft busy (`429 mail_busy`; nothing moves). */
  busyNextChoice(): void {
    this.chooseTrouble = "busy";
  }

  /**
   * Tests: what the next Save To Sent runs into, in order. `not_removed`: the copy goes to
   * Sent but the draft stays (changed elsewhere), listed as `in_sent`; `rate_limited`:
   * WeMailIt's own limit (`429 rate_limited`), `busy`: the draft is being saved
   * (`429 mail_busy`).
   */
  failNextSavesToSent(...troubles: SaveToSentTrouble[]): void {
    this.nextSaveToSent.push(...troubles);
  }

  /** Tests: the drafts in `email`'s Drafts folder, by message id (content included). */
  savedDrafts(email: string): Map<string, Readonly<FakeDraft>> {
    return this.storedDrafts(email, (folderId, box) => folderId === this.draftsFolderOf(box)?.id);
  }

  /** Tests: the saved drafts that were moved to Trash (Discard), by message id. */
  trashedDrafts(email: string): Map<string, Readonly<FakeDraft>> {
    return this.storedDrafts(
      email,
      (folderId, box) => box.folders.find((f) => f.id === folderId)?.role === "trash",
    );
  }

  private storedDrafts(
    email: string,
    where: (folderId: string, box: FakeMailbox) => boolean,
  ): Map<string, Readonly<FakeDraft>> {
    const box = this.mailboxes.get(email);
    const found = new Map<string, Readonly<FakeDraft>>();
    if (!box) return found;
    for (const c of box.conversations) {
      if (!where(c.folderId, box)) continue;
      for (const m of c.messages) {
        const draft = box.drafts.get(m.meta.id);
        if (draft) found.set(m.meta.id, draft);
      }
    }
    return found;
  }

  /** Tests: the draft `messageId` was changed on another device (the next save keeps it). */
  changeDraftElsewhere(email: string, messageId: string): void {
    const draft = this.mailboxes.get(email)?.drafts.get(messageId);
    if (!draft) throw new Error(`no draft ${messageId}`);
    draft.changedElsewhere = true;
  }

  /**
   * Tests: another program rewrote the copy `messageId` in place (same headers, other bytes):
   * the next save naming it keeps it and answers `newer_copy_elsewhere` with the same
   * `draftId`, no `otherCopyId` and `oldCopy: "kept"`, as the engine's size check does.
   */
  rewriteDraftElsewhere(email: string, messageId: string): void {
    const draft = this.mailboxes.get(email)?.drafts.get(messageId);
    if (!draft) throw new Error(`no draft ${messageId}`);
    draft.rewritten = true;
  }

  /** Tests: the draft `messageId` was sent or deleted on another device. */
  removeDraftElsewhere(email: string, messageId: string): void {
    const box = this.mailboxes.get(email);
    if (!box) throw new Error(`no mailbox for ${email}`);
    this.removeStored(box, messageId);
    this.changedMail(email);
  }

  /**
   * Tests: a draft stored by another program (no WeMailIt draft id), or one WeMailIt
   * cannot rebuild (`editable: false`); answers its message id. Text only, as given.
   */
  storeOtherDraft(
    email: string,
    draft: {
      subject: string;
      text: string;
      html?: string | null;
      to?: string[];
      editable?: boolean;
    },
  ): string {
    const box = this.mailboxes.get(email);
    const folder = box ? this.draftsFolderOf(box) : undefined;
    if (!box || !folder) throw new Error(`no Drafts folder for ${email}`);
    return this.storeDraft(
      box,
      folder.id,
      {
        draftId: null,
        revision: 0,
        to: (draft.to ?? []).map((address) => ({ name: null, address })),
        cc: [],
        bcc: [],
        subject: draft.subject,
        text: draft.text,
        html: draft.html ?? null,
        files: [],
        link: null,
        changedElsewhere: false,
        editable: draft.editable ?? true,
      },
      draft.text.length,
    );
  }

  /**
   * GET /mail/messages/{id}/attachments/{index}: the bytes with the server's download
   * headers (the recorded `response` is undefined: the answer is not JSON). The same 404
   * for a missing message, a foreign one and a missing attachment, as on the server.
   */
  /**
   * POST /mail/messages/{id}/images (Load Images) like the server's: `404` for a message
   * that is not there, `409 conflict` in Junk, else the next of `imagesAnswers` (by
   * default every remote image of the message loads).
   */
  private loadImages(box: FakeMailbox, messageId: string): Answer {
    const message = box.synced
      ? box.conversations.flatMap((c) => c.messages).find((m) => m.meta.id === messageId)
      : undefined;
    if (!message) return err(404, "not_found", "Not found.");
    const folder = box.folders.find((f) => f.id === message.meta.folderId);
    if (folder?.role === "junk") return err(409, "conflict", "Images are never loaded in Junk.");
    const answer =
      this.imagesAnswers.length > 1 ? this.imagesAnswers.shift() : this.imagesAnswers[0];
    if (answer === 409) return err(409, "conflict", "Images are never loaded in Junk.");
    if (answer === 429)
      return err(429, "mail_busy", "Images were not loaded: the server is busy.", {
        retryAfterSeconds: 5,
      });
    if (answer === 430)
      return err(429, "rate_limited", "Too many attempts. Wait and try again.", {
        retryAfterSeconds: 30,
      });
    if (typeof answer === "number") return err(answer, "internal", "Something went wrong.");
    if (answer) return ok(answer);
    const html = (message.body as { html?: { remoteImagesBlocked?: number } | null }).html;
    const total = html?.remoteImagesBlocked ?? 0;
    return ok({ total, loaded: total, failed: 0, leftOut: 0, reasons: [], asked: total > 0 });
  }

  /** A synced message of `box` and whether it is in Junk, or null (as the server's 404). */
  private messageOf(box: FakeMailbox, messageId: string) {
    const message = box.synced
      ? box.conversations.flatMap((c) => c.messages).find((m) => m.meta.id === messageId)
      : undefined;
    if (!message) return null;
    const folder = box.folders.find((f) => f.id === message.meta.folderId);
    return { message, inJunk: folder?.role === "junk" };
  }

  /** The always-load record of `email` for the sender `address` (ignoring case), if any. */
  private imageSenderFor(email: string, address: string | null) {
    if (!address) return undefined;
    const key = address.toLowerCase();
    return this.imageSenders.get(email)?.find((s) => s.address.toLowerCase() === key);
  }

  /**
   * The pictures routes like the server's: `GET messages/{id}/pictures` (the list),
   * `…/pictures/{index}` (the bytes as a download), `…/picture-archive` (a ZIP),
   * `GET trusted-senders` and `DELETE trusted-senders/{id}`. The same 404 for a missing
   * message, another person's and a picture not listed.
   */
  private picturesRoute(box: FakeMailbox, email: string, method: string, parts: string[]): Answer {
    const notFound = err(404, "not_found", "Not found.");
    if (parts[0] === "trusted-senders") {
      const mine = this.imageSenders.get(email) ?? [];
      if (method === "GET" && parts.length === 1) return ok({ senders: [...mine].reverse() });
      if (method === "DELETE" && parts.length === 2) {
        const id = decodeURIComponent(parts[1] ?? "");
        const at = mine.findIndex((s) => s.id === id);
        if (at < 0) return notFound;
        mine.splice(at, 1);
        return { status: 204 };
      }
      return err(404, "not_found", "No such API endpoint");
    }
    const messageId = decodeURIComponent(parts[1] ?? "");
    const found = this.messageOf(box, messageId);
    if (!found || method !== "GET") return notFound;
    const seeded = this.pictureLists.get(messageId);
    const pictures = seeded?.pictures ?? [];
    if (parts[2] === "pictures" && parts.length === 3) {
      const verified = seeded?.sender.verified === true && seeded.sender.address !== null;
      const trusted = verified ? this.imageSenderFor(email, seeded.sender.address) : undefined;
      return ok({
        messageId,
        inJunk: found.inJunk,
        pictures: pictures.map((p) => ({ ...p, label: FAKE_PICTURE_LABELS[p.kind] })),
        sender: {
          address: verified ? seeded.sender.address : null,
          verified,
          canAlwaysLoad: verified && !found.inJunk && !trusted,
          alwaysLoad: verified && !found.inJunk && trusted !== undefined,
          trustedId: trusted?.id ?? null,
        },
      });
    }
    const trouble = this.pictureTroubles.shift();
    if (trouble === 429)
      return err(429, "mail_busy", "You are downloading many attachments at once.", {
        retryAfterSeconds: 5,
      });
    if (trouble === 413)
      return err(413, "message_too_large", "This is larger than this server downloads.");
    if (trouble !== undefined) return err(trouble, "internal", "Something went wrong.");
    const headers = (type: string, name: string) => ({
      "Content-Type": type,
      "Content-Disposition": `attachment; filename="${name}"`,
      "X-Content-Type-Options": "nosniff",
      "Cache-Control": "no-store",
      "Content-Security-Policy": "default-src 'none'; frame-ancestors 'none'; sandbox",
      "Cross-Origin-Resource-Policy": "same-origin",
    });
    if (parts[2] === "pictures" && parts.length === 4) {
      const index = parts[3] ?? "";
      const picture = /^\d{1,10}$/.test(index)
        ? pictures.find((p) => p.index === Number(index))
        : undefined;
      if (!picture) return notFound;
      const file = this.pictureBytes.get(`${messageId}/${index}`) ?? new Uint8Array(picture.size);
      // As the server: the type from the bytes only, and only for what the list shows as a
      // picture (never the declared kind).
      const sniffed =
        picture.state === "not_picture" || picture.state === "unreadable"
          ? null
          : fakeRasterType(file);
      return {
        status: 200,
        file,
        headers: headers(sniffed ?? "application/octet-stream", picture.filename),
      };
    }
    if (parts[2] === "picture-archive" && parts.length === 3) {
      // Every listed picture, as the server's Save All.
      if (pictures.length === 0) return notFound;
      // Not a real ZIP: the page only hands the bytes to the browser.
      const file = new TextEncoder().encode(`PK\u0003\u0004${String(pictures.length)}`);
      return { status: 200, file, headers: headers("application/zip", "pictures.zip") };
    }
    return err(404, "not_found", "No such API endpoint");
  }

  /**
   * POST /mail/messages/{id}/trusted-sender like the server's: `409 conflict` in Junk or
   * for a sender the server did not verify (nothing added), else the record (once).
   */
  private trustSender(box: FakeMailbox, email: string, messageId: string): Answer {
    const found = this.messageOf(box, messageId);
    if (!found) return err(404, "not_found", "Not found.");
    const sender = this.pictureLists.get(messageId)?.sender;
    if (found.inJunk) return err(409, "conflict", "Images are never loaded in Junk.");
    if (!sender?.verified || !sender.address)
      return err(
        409,
        "conflict",
        "WeMailIt cannot confirm who sent this message, so images cannot always be loaded from this sender.",
      );
    const known = this.imageSenderFor(email, sender.address);
    if (known) return ok(known);
    this.imageSenderSeq += 1;
    const record = {
      id: String(this.imageSenderSeq),
      accountId: box.account.id,
      // As it was shown; only the lookup ignores case (the server's `address_key`).
      address: sender.address,
      addedAt: this.now,
    };
    const mine = this.imageSenders.get(email) ?? [];
    mine.push(record);
    this.imageSenders.set(email, mine);
    return ok(record);
  }

  private download(box: FakeMailbox, messageId: string, index: string): Answer {
    const notFound = err(404, "not_found", "Not found.");
    if (!/^\d{1,10}$/.test(index)) return notFound;
    const message = box.synced
      ? box.conversations.flatMap((c) => c.messages).find((m) => m.meta.id === messageId)
      : undefined;
    const body = message?.body as { attachments?: { index: number; size: number }[] } | undefined;
    const meta = body?.attachments?.find((a) => a.index === Number(index));
    if (!meta) return notFound;
    const trouble = this.nextDownloads.shift();
    if (trouble === "busy")
      return err(429, "mail_busy", "You are downloading many attachments at once.", {
        retryAfterSeconds: 5,
      });
    if (trouble === "unavailable")
      return err(502, "mail_server_unavailable", "The mail server cannot be reached.");
    if (trouble === "too_large" || meta.size > FAKE_MAX_DOWNLOAD_BYTES)
      return err(413, "message_too_large", "This attachment is larger than this server downloads.");
    const file = box.files.get(`${messageId}/${index}`) ?? new Uint8Array(meta.size);
    return {
      status: 200,
      file,
      headers: {
        "Content-Type": "application/octet-stream",
        "Content-Disposition": `attachment; filename="attachment"`,
        "X-Content-Type-Options": "nosniff",
        "Cache-Control": "no-store",
        "Content-Security-Policy": "default-src 'none'; frame-ancestors 'none'; sandbox",
        "Cross-Origin-Resource-Policy": "same-origin",
      },
    };
  }

  /**
   * GET /mail/messages/{id}/attachment-archive like the server's Save All: the listed
   * attachments (not the pictures shown in the text) as one `attachments.zip`; 404 with none
   * (or another person's message), 413 above 40 MB together or 100 files. Attachments named
   * in `unreadableAttachments` (`messageId/index`) are left out and named in
   * `x-attachments-left-out`. `nextDownloads` applies as for one attachment.
   */
  private attachmentArchive(box: FakeMailbox, messageId: string): Answer {
    const notFound = err(404, "not_found", "Not found.");
    const message = box.synced
      ? box.conversations.flatMap((c) => c.messages).find((m) => m.meta.id === messageId)
      : undefined;
    const body = message?.body as
      | {
          attachments?: {
            index: number;
            size: number;
            inline?: boolean;
            contentType?: string;
            contentId?: string | null;
          }[];
        }
      | undefined;
    const listed = (body?.attachments ?? []).filter(
      (a) =>
        !(
          a.inline === true &&
          (a.contentType ?? "").toLowerCase().startsWith("image/") &&
          typeof a.contentId === "string" &&
          a.contentId !== ""
        ),
    );
    if (listed.length === 0) return notFound;
    const trouble = this.nextDownloads.shift();
    if (trouble === "busy")
      return err(429, "mail_busy", "You are downloading many attachments at once.", {
        retryAfterSeconds: 5,
      });
    if (trouble === "unavailable")
      return err(502, "mail_server_unavailable", "The mail server cannot be reached.");
    const total = listed.reduce((sum, a) => sum + a.size, 0);
    if (trouble === "too_large" || listed.length > 100 || total > FAKE_MAX_DOWNLOAD_BYTES)
      return err(
        413,
        "message_too_large",
        "These attachments are larger together than this server hands out at once.",
      );
    const leftOut = listed
      .filter((a) => this.unreadableAttachments.has(`${messageId}/${String(a.index)}`))
      .map((a) => a.index);
    // Not a real ZIP: the page only hands the bytes to the browser.
    const file = new TextEncoder().encode(
      `PK\u0003\u0004${String(listed.length - leftOut.length)}`,
    );
    return {
      status: 200,
      file,
      headers: {
        "Content-Type": "application/zip",
        "Content-Disposition": `attachment; filename="attachments.zip"`,
        "X-Content-Type-Options": "nosniff",
        "Cache-Control": "no-store",
        "Content-Security-Policy": "default-src 'none'; frame-ancestors 'none'; sandbox",
        "Cross-Origin-Resource-Policy": "same-origin",
        ...(leftOut.length > 0 ? { "x-attachments-left-out": leftOut.join(",") } : {}),
      },
    };
  }

  /**
   * POST /mail/search like the server's: a JSON body with no unknown fields, the
   * same validation, ids that are not the person's are `404`, Junk and Trash only when
   * asked for by folder, newest match first. Searches subject, people, snippets and
   * bodies of synced mail.
   */
  private searchMail(box: FakeMailbox | undefined, body: unknown): Answer {
    const invalid = err(
      400,
      "invalid_body",
      "The request body is not valid JSON or is missing fields.",
    );
    if (!isObject(body)) return invalid;
    const known = [
      "q",
      "accountId",
      "folderId",
      "offset",
      "limit",
      "includeJunkAndTrash",
      "from",
      "sentTo",
      "subject",
      "after",
      "before",
      "hasAttachment",
      "unread",
      "flagged",
      "keywords",
      "folderIds",
      "sort",
    ];
    if (Object.keys(body).some((k) => !known.includes(k))) return invalid;
    const text = (v: unknown) =>
      v === undefined || v === null ? null : typeof v === "string" ? v : undefined;
    const whole = (v: unknown, fallback: number) =>
      v === undefined || v === null
        ? fallback
        : typeof v === "number" && Number.isInteger(v) && v >= 0
          ? v
          : undefined;
    const flag = (v: unknown) =>
      v === undefined || v === null ? false : typeof v === "boolean" ? v : undefined;
    const time = (v: unknown) =>
      v === undefined || v === null ? null : typeof v === "number" ? v : undefined;
    const strings = (v: unknown) =>
      v === undefined || v === null
        ? []
        : Array.isArray(v) && v.every((s) => typeof s === "string")
          ? v
          : undefined;
    const q = text(body.q) ?? "";
    const accountId = text(body.accountId);
    const folderId = text(body.folderId);
    const offset = whole(body.offset, 0);
    const limit = whole(body.limit, 50);
    const from = text(body.from);
    const sentTo = text(body.sentTo);
    const subject = text(body.subject);
    const after = time(body.after);
    const before = time(body.before);
    const withJunk = flag(body.includeJunkAndTrash);
    const hasAttachment = flag(body.hasAttachment);
    const unread = flag(body.unread);
    const flagged = flag(body.flagged);
    const keywords = strings(body.keywords);
    const folderIds = strings(body.folderIds);
    const sort = body.sort ?? "newest";
    if (
      text(body.q) === undefined ||
      accountId === undefined ||
      folderId === undefined ||
      offset === undefined ||
      limit === undefined ||
      from === undefined ||
      sentTo === undefined ||
      subject === undefined ||
      after === undefined ||
      before === undefined ||
      withJunk === undefined ||
      hasAttachment === undefined ||
      unread === undefined ||
      flagged === undefined ||
      keywords === undefined ||
      folderIds === undefined ||
      (sort !== "newest" && sort !== "oldest")
    )
      return invalid;
    if (this.failingSearch)
      return err(429, "mail_busy", "Other searches of yours are still running.");
    this.searchRequests.push({ ...body });
    const problem = (field: string, code: string, message: string) =>
      err(422, "validation_failed", "Some values need attention.", {
        fields: [{ field, code, message }],
      });
    if (limit < 1 || limit > 100)
      return problem("limit", "invalid", "Use a whole number (limit: 1 to 100).");
    if (offset >= 1000)
      return problem(
        "offset",
        "too_far",
        "Only the first 1,000 results can be shown. Add words or filters.",
      );
    const anyFilter =
      [from, sentTo, subject].some((t) => (t ?? "").trim() !== "") ||
      after !== null ||
      before !== null ||
      hasAttachment ||
      unread ||
      flagged ||
      keywords.length > 0 ||
      folderIds.length > 0;
    if (q.trim() === "" && !anyFilter)
      return problem("q", "required", "Enter something to search for.");
    if (keywords.length > 100)
      return problem("keywords", "too_many", "This filter names too many things.");
    if (folderIds.length > 50)
      return problem("folderIds", "too_many", "This filter names too many things.");
    for (const [field, value] of [
      ["from", from],
      ["sentTo", sentTo],
      ["subject", subject],
    ] as const) {
      const long = value ? searchProblem(value) : null;
      if (long) return problem(field, "too_long", long);
    }
    if (after !== null && before !== null && after >= before)
      return problem("after", "invalid", "The first day must come before the last day.");
    const notFound = err(404, "not_found", "Not found.");
    if (accountId !== null && accountId !== box?.account.id) return notFound;
    const folder = folderId === null ? undefined : box?.folders.find((f) => f.id === folderId);
    if (folderId !== null && !folder) return notFound;
    if (folderIds.some((id) => !box?.folders.some((f) => f.id === id))) return notFound;
    const tooLong = q.trim() === "" ? null : searchProblem(q);
    if (tooLong) return problem("q", "too_long", tooLong);
    const terms = q.trim() === "" ? null : parseSearch(q);
    const role = (id: string) => box?.folders.find((f) => f.id === id)?.role ?? null;
    type Person = { name?: string | null; address: string };
    type Meta = {
      date?: number | null;
      subject?: string | null;
      snippet?: string | null;
      from: Person[];
      to: Person[];
      cc: Person[];
      hasAttachments?: boolean;
      flags?: { seen?: boolean; flagged?: boolean; keywords?: string[] };
    };
    const holds = (people: Person[], value: string) =>
      people.some((p) =>
        `${p.name ?? ""} ${p.address}`.toLowerCase().includes(value.trim().toLowerCase()),
      );
    const messageMatches = (m: FakeMailbox["conversations"][number]["messages"][number]) => {
      const meta = m.meta as unknown as Meta;
      const body = m.body as { text?: string | null };
      if (
        terms &&
        !matches(
          [
            meta.subject ?? "",
            ...[...meta.from, ...meta.to, ...meta.cc].flatMap((p) => [p.name ?? "", p.address]),
            meta.snippet ?? "",
            body.text ?? "",
          ],
          terms,
        )
      )
        return false;
      if (from && from.trim() !== "" && !holds(meta.from, from)) return false;
      if (sentTo && sentTo.trim() !== "" && !holds([...meta.to, ...meta.cc], sentTo)) return false;
      if (subject && subject.trim() !== "") {
        const words = subject.toLowerCase().split(/\s+/).filter(Boolean);
        const s = (meta.subject ?? "").toLowerCase();
        if (!words.every((w) => s.includes(w))) return false;
      }
      const date = meta.date ?? 0;
      if (after !== null && date < after) return false;
      if (before !== null && date >= before) return false;
      if (hasAttachment && !meta.hasAttachments) return false;
      if (unread && meta.flags?.seen !== false) return false;
      if (flagged && meta.flags?.flagged !== true) return false;
      if (
        keywords.length > 0 &&
        !(meta.flags?.keywords ?? []).some((k) =>
          keywords.some((w) => w.toLowerCase() === k.toLowerCase()),
        )
      )
        return false;
      return true;
    };
    const found = (box?.synced ? box.conversations : [])
      .filter((c) =>
        folderIds.length > 0
          ? folderIds.includes(c.folderId)
          : folder
            ? c.folderId === folder.id
            : withJunk || (role(c.folderId) !== "junk" && role(c.folderId) !== "trash"),
      )
      .map((c) => ({ c, matched: c.messages.filter(messageMatches).length }))
      .filter((x) => x.matched > 0)
      .sort((a, b) => {
        const d = Number(b.c.summary.latestDate ?? 0) - Number(a.c.summary.latestDate ?? 0);
        return sort === "oldest" ? -d : d;
      });
    const synced = box?.folders.filter((f) => f.selectable) ?? [];
    const times = synced.flatMap((f) => (f.lastSyncedAt === null ? [] : [f.lastSyncedAt]));
    return ok({
      items: found.slice(offset, offset + limit).map(({ c, matched }) => ({
        ...wireSummary(c),
        accountId: box?.account.id ?? "",
        folderId: c.folderId,
        matchedMessages: matched,
        folderCount: 1,
      })),
      total: found.length,
      offset,
      limit,
      accounts: box
        ? [
            {
              accountId: box.account.id,
              folders: synced.length,
              unsyncedFolders: synced.filter((f) => f.lastSyncedAt === null).length,
              syncedUpTo: times.length ? Math.min(...times) : null,
              lastSynced: times.length ? Math.max(...times) : null,
              syncState: this.searchSyncState,
              syncStateAt: null,
              storedMessages: box.conversations.reduce((n, c) => n + c.messages.length, 0),
              serverMessages: this.searchServerMessages,
            },
          ]
        : [],
    });
  }

  // ------------------------------------------------------------ Send Later and Snooze

  private scheduledView(s: FakeScheduled): Record<string, unknown> {
    const view: Partial<FakeScheduled> = { ...s };
    delete view.owner;
    delete view.request;
    return view;
  }

  private snoozedView(s: FakeSnooze): Record<string, unknown> {
    const view: Partial<FakeSnooze> = { ...s };
    delete view.owner;
    delete view.originId;
    return { ...view, count: s.messageIds.length, folderMissing: s.folderMissing ?? false };
  }

  /** The routes of `crates/wemailit-server/src/api/later.rs`; null for any other path. */
  private laterRoute(
    owner: string,
    box: FakeMailbox | undefined,
    method: string,
    parts: string[],
    body: unknown,
    query = "",
  ): Answer | null {
    const head = parts[0];
    const notFound = err(404, "not_found", "Not found.");
    const field = (name: string, code: string, message: string) =>
      err(422, "validation_failed", "Some values need attention.", {
        fields: [{ field: name, code, message }],
      });
    const off = () =>
      err(
        403,
        "method_disabled",
        "Your administrator has switched off Send Later and Snooze on this server.",
      );
    const now = this.now;
    const mine = (id: string | undefined) =>
      this.scheduledItems.find((s) => s.id === id && s.owner === owner);
    const listed = ["waiting", "paused", "sending", "not_sent", "maybe_sent", "held"];
    const twice = () =>
      field(
        "maySendTwice",
        "confirm_required",
        "It may have been sent already. Confirm that it may go out twice.",
      );
    if (method === "POST" && head === "scheduled" && parts[1] === "resume-held") {
      if (!this.sendWhileAway) return off();
      const resumed = this.scheduledItems.filter((s) => s.owner === owner && s.state === "held");
      for (const s of resumed) Object.assign(s, { state: "waiting", problem: null });
      return ok({ items: resumed.map((s) => this.scheduledView(s)) });
    }
    if (method === "GET" && head === "scheduled" && parts.length === 1)
      return ok({
        items: this.scheduledItems
          .filter((s) => s.owner === owner && listed.includes(s.state))
          .map((s) => this.scheduledView(s)),
        accounts: box
          ? [
              {
                accountId: box.account.id,
                canSchedule: this.sendWhileAway,
                canSnooze: this.sendWhileAway,
                reason: this.sendWhileAway ? null : "paused_by_administrator",
              },
            ]
          : [],
        pausedByAdministrator: !this.sendWhileAway,
      });
    if (method === "POST" && head === "accounts" && parts[2] === "scheduled") {
      if (!box || parts[1] !== box.account.id) return notFound;
      if (!this.sendWhileAway) return off();
      if (!isObject(body) || !isObject(body.draft) || typeof body.sendAt !== "number")
        return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
      if (body.sendAt < now + 120 || body.sendAt > now + 366 * 86_400)
        return field(
          "sendAt",
          "out_of_range",
          "Choose a time at least 2 minutes and at most a year ahead.",
        );
      const draft = body.draft;
      const existing = this.scheduledItems.find(
        (s) => s.owner === owner && s.draftId === draft.draftId && listed.includes(s.state),
      );
      const saved = this.saveDraft(box, draft);
      if (saved.status !== 200 || !isObject(saved.body)) return saved;
      const to = Array.isArray(draft.to) ? (draft.to as { address: string }[]) : [];
      const item: FakeScheduled = existing ?? {
        id: String(++this.laterSeq),
        owner,
        accountId: box.account.id,
        messageId: "",
        messageStored: true,
        draftId: "",
        sendAt: 0,
        timeZone: "UTC",
        state: "waiting",
        problem: null,
        attempts: 0,
        nextTryAt: 0,
        sentAt: null,
        refused: [],
        subject: "",
        to: [],
        request: {},
      };
      Object.assign(item, {
        messageId: String(saved.body.messageId),
        draftId: String(saved.body.draftId),
        sendAt: body.sendAt,
        nextTryAt: body.sendAt,
        timeZone: typeof body.timeZone === "string" && body.timeZone ? body.timeZone : "UTC",
        state: "waiting",
        problem: null,
        subject: typeof draft.subject === "string" ? draft.subject : "",
        to: to.map((a) => ({ name: null, address: a.address })),
        request: draft,
      });
      if (!existing) this.scheduledItems.push(item);
      return ok({ saved: saved.body, item: this.scheduledView(item) });
    }
    if (head === "scheduled" && parts.length === 3) {
      const item = mine(parts[1]);
      if (!item || item.state === "sent") return notFound;
      const action = `${method} ${parts[2] ?? ""}`;
      if (item.state === "sending") return err(429, "mail_busy", "It is being sent now.");
      if (action === "POST pause") {
        if (item.state === "kept") return notFound;
        item.state = "paused";
        return ok(this.scheduledView(item));
      }
      if (action === "PUT time") {
        if (!this.sendWhileAway) return off();
        if (!isObject(body) || typeof body.sendAt !== "number")
          return err(
            400,
            "invalid_body",
            "The request body is not valid JSON or is missing fields.",
          );
        if (body.sendAt < now + 120 || body.sendAt > now + 366 * 86_400)
          return field(
            "sendAt",
            "out_of_range",
            "Choose a time at least 2 minutes and at most a year ahead.",
          );
        if (item.state === "maybe_sent" && body.maySendTwice !== true) return twice();
        Object.assign(item, {
          sendAt: body.sendAt,
          nextTryAt: body.sendAt,
          state: "waiting",
          problem: null,
        });
        return ok(this.scheduledView(item));
      }
      if (action === "POST keep-as-draft") {
        item.state = "kept";
        item.problem = null;
        return ok(this.scheduledView(item));
      }
      if (action === "POST send-now") {
        if (this.failNextSendNow) {
          this.failNextSendNow = false;
          return err(502, "mail_server_unavailable", "The mail server could not be reached.");
        }
        if (item.state === "kept") return err(429, "mail_busy", "It is being sent now.");
        if (query !== "" && query !== "maySendTwice=true" && query !== "maySendTwice=false")
          return field("maySendTwice", "invalid", "Give maySendTwice=true or nothing.");
        if (item.state === "maybe_sent" && query !== "maySendTwice=true") return twice();
        item.state = "sent";
        item.sentAt = now;
        item.problem = null;
        return ok({ outcome: "sent", item: this.scheduledView(item) });
      }
      return null;
    }
    if (method === "GET" && head === "snoozed" && parts.length === 1)
      return ok({
        items: this.snoozeItems
          .filter(
            (s) =>
              s.owner === owner &&
              (s.state === "snoozed" || (s.wokeAt !== null && s.wokeAt > now - 7 * 86_400)),
          )
          .map((s) => this.snoozedView(s)),
        pausedByAdministrator: !this.sendWhileAway,
      });
    if (head === "accounts" && parts[2] === "snoozed-folder" && parts.length === 3) {
      if (!box || parts[1] !== box.account.id) return notFound;
      const suggested = box.folders.find((f) => f.name.toLowerCase() === "snoozed")?.id ?? null;
      if (method === "GET")
        return ok({
          folderId: this.snoozedFolders.get(box.account.id) ?? null,
          suggestedFolderId: suggested,
        });
      if (method !== "PUT") return null;
      if (!isObject(body))
        return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
      let chosen: string;
      if (body.create === true) {
        chosen =
          suggested ??
          (() => {
            const id = `snoozed-${box.account.id}`;
            box.folders.push({
              id,
              accountId: box.account.id,
              name: "Snoozed",
              delimiter: "/",
              role: null,
              selectable: true,
              totalCount: 0,
              unreadCount: 0,
              lastSyncedAt: now,
            });
            return id;
          })();
      } else {
        const f = box.folders.find((x) => x.id === body.folderId);
        if (!f) return notFound;
        if (f.role !== null && f.role !== "archive")
          return field("folderId", "not_allowed", "Snoozed mail cannot be kept in that folder.");
        chosen = f.id;
      }
      this.snoozedFolders.set(box.account.id, chosen);
      return ok({ folderId: chosen, suggestedFolderId: suggested });
    }
    if (method === "POST" && head === "folders" && parts[2] === "snooze" && parts.length === 3) {
      const folder = box?.folders.find((f) => f.id === parts[1]);
      if (!box || !folder) return notFound;
      if (!this.sendWhileAway) return off();
      if (!isObject(body) || typeof body.wakeAt !== "number")
        return err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");
      if (body.wakeAt <= now || body.wakeAt > now + 366 * 86_400)
        return field(
          "wakeAt",
          "out_of_range",
          "Choose a time in the future, at most a year ahead.",
        );
      const snoozedId = this.snoozedFolders.get(box.account.id);
      if (!snoozedId)
        return field("snoozedFolder", "required", "Create a Snoozed folder or choose one first.");
      if (
        ["drafts", "sent", "trash", "junk"].includes(folder.role ?? "") ||
        folder.id === snoozedId
      )
        return field("folderId", "not_allowed", "Mail in this folder cannot be snoozed.");
      const moved = this.mailAction(box, folder, "move", {
        messageIds: body.messageIds ?? [],
        conversationIds: body.conversationIds ?? [],
        targetFolderId: snoozedId,
      });
      if (moved.status !== 200 || !isObject(moved.body)) return moved;
      const results = (moved.body.results ?? []) as {
        messageId: string;
        outcome: string;
        movedToMessageId?: string;
      }[];
      const ids = results.flatMap((r) => (r.movedToMessageId ? [r.movedToMessageId] : []));
      const conv = box.conversations.find((c) => c.messages.some((m) => ids.includes(m.meta.id)));
      const snooze: FakeSnooze = {
        id: String(++this.laterSeq),
        owner,
        accountId: box.account.id,
        wakeAt: body.wakeAt,
        timeZone: typeof body.timeZone === "string" && body.timeZone ? body.timeZone : "UTC",
        state: "snoozed",
        originName: folder.name,
        originId: folder.id,
        wokeBecause: null,
        wokeAt: null,
        backInFolderId: null,
        messageIds: ids,
        conversationId: conv?.summary.id ?? null,
        subject: typeof conv?.summary.subject === "string" ? conv.summary.subject : "",
        from: null,
      };
      if (ids.length > 0) this.snoozeItems.push(snooze);
      return ok({
        snoozed: ids.length > 0 ? [this.snoozedView(snooze)] : [],
        failed: results.filter((r) => !r.movedToMessageId).map((r) => r.messageId),
      });
    }
    if (head === "snoozed" && parts.length === 3) {
      const item = this.snoozeItems.find((s) => s.id === parts[1] && s.owner === owner);
      if (!item || !box || item.state !== "snoozed") return notFound;
      if (method === "PUT" && parts[2] === "time") {
        if (!isObject(body) || typeof body.wakeAt !== "number")
          return err(
            400,
            "invalid_body",
            "The request body is not valid JSON or is missing fields.",
          );
        if (body.wakeAt <= now || body.wakeAt > now + 366 * 86_400)
          return field(
            "wakeAt",
            "out_of_range",
            "Choose a time in the future, at most a year ahead.",
          );
        item.wakeAt = body.wakeAt;
        return ok(this.snoozedView(item));
      }
      if (method === "POST" && parts[2] === "wake")
        return ok(this.wakeSnooze(box, item, "by_hand"));
    }
    return null;
  }

  /** Brings snooze `item` back to its folder (or the Inbox), unread. */
  private wakeSnooze(
    box: FakeMailbox,
    item: FakeSnooze,
    because: "time" | "by_hand" | "new_reply",
  ): Record<string, unknown> {
    const snoozed = box.folders.find((f) => f.id === this.snoozedFolders.get(item.accountId));
    const origin = box.folders.find((f) => f.id === item.originId);
    const back = origin ?? box.folders.find((f) => f.role === "inbox");
    const moved = this.mailAction(box, snoozed, "move", {
      messageIds: item.messageIds,
      targetFolderId: back?.id,
    });
    const results =
      isObject(moved.body) && Array.isArray(moved.body.results)
        ? (moved.body.results as { movedToMessageId?: string }[])
        : [];
    item.messageIds = results.flatMap((r) => (r.movedToMessageId ? [r.movedToMessageId] : []));
    for (const c of box.conversations)
      for (const m of c.messages)
        if (item.messageIds.includes(m.meta.id)) (m.meta.flags as { seen: boolean }).seen = false;
    for (const c of box.conversations) refreshSummary(c);
    recount(box);
    Object.assign(item, {
      state: "woken",
      wokeBecause: because,
      wokeAt: this.now,
      backInFolderId: back?.id ?? null,
    });
    return { item: this.snoozedView(item), toInboxInstead: origin === undefined };
  }

  /** Tests: sends the scheduled messages whose time came (the server's worker). */
  runScheduled(): void {
    for (const s of this.scheduledItems)
      if (s.state === "waiting" && s.sendAt <= this.now) {
        // Switched off: it waits, and goes once switched on again (L8).
        if (!this.sendWhileAway) continue;
        s.state = "sent";
        s.sentAt = this.now;
      }
  }

  /** Tests: wakes the snoozes whose time came. */
  runSnoozes(): void {
    for (const s of this.snoozeItems) {
      const box = [...this.mailboxes.values()].find((b) => b.account.id === s.accountId);
      if (box && s.state === "snoozed" && s.wakeAt <= this.now) this.wakeSnooze(box, s, "time");
    }
  }

  /**
   * POST /mail/search/server like the server's: the account is required and must be the
   * person's; the words or a condition; what it finds is `serverSearchHits` (tests).
   */
  private searchServer(box: FakeMailbox | undefined, body: unknown): Answer {
    if (!isObject(body)) return err(400, "invalid_body", "The request body is not valid JSON.");
    this.serverSearchRequests.push(body);
    if (this.serverSearchFails !== null)
      return err(
        this.serverSearchFails,
        "mail_unavailable",
        "The mail server could not be reached.",
      );
    const problem = (field: string, code: string, message: string) =>
      err(422, "validation_failed", "Some values need attention.", {
        fields: [{ field, code, message }],
      });
    if (typeof body.accountId !== "string")
      return problem("accountId", "required", "Choose an account.");
    if (!box || body.accountId !== box.account.id) return err(404, "not_found", "Not found.");
    const words = ["q", "from", "sentTo", "subject"].some((k) => {
      const v = body[k];
      return typeof v === "string" && v.trim() !== "";
    });
    if (!words && body.unread !== true && body.flagged !== true && !body.since && !body.before)
      return problem("q", "required", "Enter something to search for.");
    const hits = this.serverSearchHits;
    return ok({
      hits,
      matched: hits.length,
      more: false,
      complete: this.serverSearchComplete,
      folders: box.folders
        .filter((f) => f.selectable)
        .map((f, i) => ({
          folderId: f.id,
          outcome: this.serverSearchComplete || i === 0 ? "searched" : "timed_out",
          matched: i === 0 ? hits.length : null,
        })),
    });
  }

  /**
   * POST /mail/search/server/open like the server's: the folder must be the person's
   * (404 otherwise); answers `serverHitOpens` (tests).
   */
  private openServerHit(box: FakeMailbox | undefined, body: unknown): Answer {
    if (!isObject(body)) return err(400, "invalid_body", "The request body is not valid JSON.");
    this.serverHitOpenRequests.push(body);
    if (!box?.folders.some((f) => f.id === body.folderId))
      return err(404, "not_found", "Not found.");
    const opens = this.serverHitOpens;
    if (typeof opens === "string") return err(422, "refused", opens);
    if (opens === null) return err(422, "refused", "This message is no longer on the mail server.");
    return ok(opens);
  }

  /** The saved searches routes, like the server's (kept per signed-in person). */
  private savedSearchRoute(
    email: string,
    box: FakeMailbox | undefined,
    method: string,
    parts: string[],
    body: unknown,
  ): Answer | null {
    const list = this.savedSearches.get(email) ?? [];
    this.savedSearches.set(email, list);
    const now = this.now;
    const view = (s: (typeof list)[number]) => ({ ...s, query: { ...s.query } });
    const route = parts.length === 1 ? `${method} saved-searches/` : "";
    if (route === "GET saved-searches/")
      return ok({
        items: list.filter((s) => s.removedAt === null).map(view),
        removed: list.filter((s) => s.removedAt !== null).map(view),
        max: 20,
      });
    const problem = (field: string, code: string, message: string) =>
      err(422, "validation_failed", "Some values need attention.", {
        fields: [{ field, code, message }],
      });
    const checkName = (name: unknown) =>
      typeof name !== "string" || name.trim() === "" || name.trim().length > 60
        ? problem("name", "invalid", "Give the search a name of 1 to 60 characters.")
        : null;
    const checkQuery = (query: unknown) => {
      if (!isObject(query)) return err(400, "invalid_body", "The request body is not valid JSON.");
      const own = (id: unknown) =>
        id === undefined || id === null || box?.folders.some((f) => f.id === id);
      if (
        query.accountId !== undefined &&
        query.accountId !== null &&
        query.accountId !== box?.account.id
      )
        return err(404, "not_found", "Not found.");
      if (!own(query.folderId)) return err(404, "not_found", "Not found.");
      if (Array.isArray(query.folders) && !query.folders.every(own))
        return err(404, "not_found", "Not found.");
      return null;
    };
    if (route === "POST saved-searches/") {
      if (!isObject(body)) return err(400, "invalid_body", "The request body is not valid JSON.");
      const refused = checkName(body.name) ?? checkQuery(body.query);
      if (refused) return refused;
      if (list.filter((s) => s.removedAt === null).length >= 20)
        return problem(
          "name",
          "too_many",
          "You have 20 saved searches, the most there can be. Remove one first.",
        );
      this.nextSavedSearch += 1;
      const saved = {
        id: String(this.nextSavedSearch),
        name: (body.name as string).trim(),
        query: body.query as Record<string, unknown>,
        createdAt: now,
        updatedAt: now,
        removedAt: null as number | null,
      };
      list.push(saved);
      return ok(view(saved));
    }
    if (parts.length < 2 || parts.length > 3) return null;
    const saved = list.find((s) => s.id === parts[1]);
    const action = parts[2];
    if (method === "PUT" && action === undefined) {
      if (!saved || saved.removedAt !== null) return err(404, "not_found", "Not found.");
      if (!isObject(body)) return err(400, "invalid_body", "The request body is not valid JSON.");
      const refused =
        (body.name === undefined ? null : checkName(body.name)) ??
        (body.query === undefined ? null : checkQuery(body.query));
      if (refused) return refused;
      if (typeof body.name === "string") saved.name = body.name.trim();
      if (isObject(body.query)) saved.query = body.query;
      saved.updatedAt = now;
      return ok(view(saved));
    }
    if (method === "POST" && action === "remove") {
      if (!saved || saved.removedAt !== null) return err(404, "not_found", "Not found.");
      saved.removedAt = now;
      return ok(view(saved));
    }
    if (method === "POST" && action === "restore") {
      if (!saved || saved.removedAt === null) return err(404, "not_found", "Not found.");
      if (list.filter((s) => s.removedAt === null).length >= 20)
        return problem(
          "name",
          "too_many",
          "You have 20 saved searches, the most there can be. Remove one first.",
        );
      saved.removedAt = null;
      return ok(view(saved));
    }
    return null;
  }

  /**
   * POST /mail/folders/{id}/flags and /move like the server's: a JSON body with no
   * unknown fields; messages and conversations must be in the folder (else `404`, the
   * same as a missing folder); a conversation stands for its messages in that folder only.
   * Nothing is ever deleted: Delete is a move to Trash, and Trash to Trash is refused.
   */
  private mailAction(
    box: FakeMailbox,
    folder: FakeMailbox["folders"][number] | undefined,
    kind: "flags" | "move" | "tags",
    body: unknown,
    email = "",
  ): Answer {
    const notFound = err(404, "not_found", "Not found.");
    if (!folder) return notFound;
    const invalid = err(
      400,
      "invalid_body",
      "The request body is not valid JSON or is missing fields.",
    );
    if (!isObject(body)) return invalid;
    const known =
      kind === "flags"
        ? ["messageIds", "conversationIds", "seen", "flagged"]
        : kind === "tags"
          ? ["messageIds", "conversationIds", "tagId", "add"]
          : ["messageIds", "conversationIds", "target", "targetFolderId"];
    if (Object.keys(body).some((k) => !known.includes(k))) return invalid;
    // Tags: the tag by id from the person's own list (never a keyword), before the ids.
    let tag: FakeTag | undefined;
    if (kind === "tags") {
      if (typeof body.tagId !== "string" || typeof body.add !== "boolean") return invalid;
      tag = this.tagsOf(email).find((t) => t.id === body.tagId);
      if (!tag || (body.add && tag.removedAt !== null)) return notFound;
    }
    const ids = (v: unknown): string[] | undefined =>
      v === undefined || v === null
        ? []
        : Array.isArray(v) && v.every((s) => typeof s === "string")
          ? v
          : undefined;
    const flag = (v: unknown): boolean | null | undefined =>
      v === undefined || v === null ? null : typeof v === "boolean" ? v : undefined;
    const messageIds = ids(body.messageIds);
    const conversationIds = ids(body.conversationIds);
    if (!messageIds || !conversationIds) return invalid;
    const problem = (field: string, code: string, message: string) =>
      err(422, "validation_failed", "Some values need attention.", {
        fields: [{ field, code, message }],
      });
    const max = this.limits.maxActionMessages;
    if (messageIds.length + conversationIds.length > max)
      return problem("messageIds", "too_many", `Choose at most ${String(max)} messages at once.`);
    if (messageIds.length + conversationIds.length === 0)
      return problem("messageIds", "required", "Choose at least one message or conversation.");

    const inFolder = box.synced ? box.conversations.filter((c) => c.folderId === folder.id) : [];
    const chosen = new Set<string>();
    for (const id of messageIds) {
      if (!inFolder.some((c) => c.messages.some((m) => m.meta.id === id))) return notFound;
      chosen.add(id);
    }
    for (const id of conversationIds) {
      const conv = inFolder.find((c) => c.summary.id === id);
      if (!conv) return notFound;
      for (const m of conv.messages) chosen.add(m.meta.id);
    }

    // A folder the mail server opens read-only: refused before anything changes, once the
    // request itself is in order.
    const readOnly = this.readOnlyFolders.has(folder.id);

    let target: FakeMailbox["folders"][number] | undefined;
    let seen: boolean | null = null;
    let flagged: boolean | null = null;
    if (kind === "flags") {
      const s = flag(body.seen);
      const f = flag(body.flagged);
      if (s === undefined || f === undefined) return invalid;
      if (s === null && f === null)
        return problem("seen", "required", "Say what to change: seen or flagged.");
      seen = s;
      flagged = f;
    } else if (kind === "tags") {
      if (readOnly)
        return err(
          422,
          "folder_read_only",
          "This folder is read-only, so tags cannot be changed here.",
        );
      // The folder is opened to change tags: what it keeps is known from now on (D8).
      this.tagRulesKnown.add(folder.id);
      const keyword = tag?.keyword ?? "";
      const used = inFolder.some((c) =>
        c.messages.some((m) => fakeKeywords(m.meta).some((k) => sameKeyword(k, keyword))),
      );
      if (body.add === true && this.fullKeywordFolders.has(folder.id) && !used)
        return err(
          422,
          "mail_action_refused",
          "This folder does not accept new tags: the mail server keeps a limited number of different tags in each folder, and this one is full. Tags already used here still work.",
        );
    } else {
      const role = body.target;
      const targetId = body.targetFolderId;
      const roles = ["inbox", "archive", "trash", "junk"];
      if (
        role !== undefined &&
        role !== null &&
        (typeof role !== "string" || !roles.includes(role))
      )
        return invalid;
      if (targetId !== undefined && targetId !== null && typeof targetId !== "string")
        return invalid;
      const hasRole = typeof role === "string";
      const hasId = typeof targetId === "string";
      if (hasRole === hasId)
        return problem("target", "required", "Give either target or targetFolderId.");
      if (hasId) {
        target = box.folders.find((f) => f.id === targetId);
        if (!target) return notFound;
      } else {
        target = box.folders.find((f) => f.role === role);
        const name = typeof role === "string" ? role.replace(/^./, (c) => c.toUpperCase()) : "";
        if (!target) return problem("target", "invalid", `This account has no ${name} folder.`);
      }
      if (target.id === folder.id)
        return problem(
          "target",
          "invalid",
          target.role === "trash"
            ? "These messages are already in Trash. WeMailIt does not delete mail permanently."
            : "These messages are already in this folder.",
        );
    }
    if (readOnly)
      return err(422, "mail_action_refused", "This folder is read-only on the mail server.");

    const trouble = this.nextActions.shift();
    if (trouble === "refused")
      return err(
        422,
        "mail_action_refused",
        "The mail server does not allow changes in this folder (it is read-only).",
      );
    if (trouble === "busy")
      return err(429, "mail_busy", "Other changes of yours are still running.", {
        retryAfterSeconds: 5,
      });
    if (trouble === "unavailable")
      return err(502, "mail_server_unavailable", "The mail server cannot be reached.");
    // `partial` / `cut`: the first chosen message fails (or its outcome is not known),
    // the rest are done. `copied` / `marked` / `mixed` (moves): see `nextActions`.
    const order = [...chosen];
    const troubled = new Map<string, string>();
    if (trouble === "partial" || trouble === "cut") {
      const first = order[0];
      if (first !== undefined) troubled.set(first, trouble === "cut" ? "unknown" : "failed");
    } else if (kind === "move" && (trouble === "copied" || trouble === "marked")) {
      const first = order[0];
      if (first !== undefined)
        troubled.set(first, trouble === "copied" ? "copied_not_removed" : "copied_marked_deleted");
    } else if (kind === "move" && trouble === "mixed") {
      ["copied_not_removed", "copied_marked_deleted", "unknown", "failed"].forEach((outcome, i) => {
        const id = order[i];
        if (id !== undefined) troubled.set(id, outcome);
      });
    }

    const results: {
      messageId: string;
      outcome: string;
      movedToMessageId?: string;
      wasSeen?: boolean;
      wasFlagged?: boolean;
      wasTagged?: boolean;
    }[] = [];
    for (const conv of inFolder) {
      const moving: typeof conv.messages = [];
      const copying: typeof conv.messages = [];
      for (const m of conv.messages) {
        if (!chosen.has(m.meta.id)) continue;
        const outcome = troubled.get(m.meta.id);
        if (outcome === "copied_not_removed" || outcome === "copied_marked_deleted") {
          // Copied to the target; the message stays in this folder as well.
          copying.push(m);
          results.push({ messageId: m.meta.id, outcome });
          continue;
        }
        if (outcome) {
          results.push({ messageId: m.meta.id, outcome });
          continue;
        }
        if (kind === "flags") {
          const f = m.meta.flags as { seen: boolean; flagged: boolean };
          // What each was before, for Undo (as the server reports it).
          results.push({
            messageId: m.meta.id,
            outcome: "done",
            wasSeen: f.seen,
            wasFlagged: f.flagged,
          });
          if (seen !== null) f.seen = seen;
          if (flagged !== null) f.flagged = flagged;
        } else if (kind === "tags" && tag) {
          const f = m.meta.flags as { keywords?: string[] };
          const before = fakeKeywords(m.meta);
          const had = before.some((k) => sameKeyword(k, tag.keyword));
          const rest = before.filter((k) => !sameKeyword(k, tag.keyword));
          f.keywords = body.add === true ? [...rest, tag.keyword] : rest;
          results.push({
            messageId: m.meta.id,
            outcome: "done",
            wasSeen: (m.meta.flags as { seen: boolean }).seen,
            wasFlagged: (m.meta.flags as { flagged: boolean }).flagged,
            wasTagged: had,
          });
        } else moving.push(m);
      }
      if ((moving.length === 0 && copying.length === 0) || !target) continue;
      const to = target;
      conv.messages = conv.messages.filter((m) => !moving.includes(m));
      const copy = (m: (typeof conv.messages)[number]) => {
        const newId = `${m.meta.id}-${to.id}`;
        return {
          meta: { ...m.meta, id: newId, folderId: to.id },
          body: { ...(m.body as object), messageId: newId },
        };
      };
      const moved = moving.map((m) => {
        // A saved draft keeps its content under its new id (to Trash and back again).
        const draft = box.drafts.get(m.meta.id);
        if (draft) {
          box.drafts.delete(m.meta.id);
          box.drafts.set(`${m.meta.id}-${to.id}`, draft);
        }
        results.push({
          messageId: m.meta.id,
          outcome: "done",
          movedToMessageId: `${m.meta.id}-${to.id}`,
        });
        return copy(m);
      });
      box.conversations.push({
        folderId: to.id,
        summary: { ...conv.summary, id: `${conv.summary.id}-${to.id}` },
        messages: [...moved, ...copying.map(copy)],
      });
    }
    box.conversations = box.conversations.filter((c) => c.messages.length > 0);
    for (const c of box.conversations) refreshSummary(c);
    recount(box);
    const done = results.filter((r) => r.outcome === "done").length;
    const unknown = results.filter((r) => r.outcome === "unknown").length;
    return ok({
      folderId: folder.id,
      ...(target ? { targetFolderId: target.id } : {}),
      done,
      failed: results.length - done - unknown,
      unknown,
      results,
    });
  }

  /**
   * Tests: replaces the attachments of a synced message (by its id) and the bytes each
   * download answers (`files`, by index; zeros of the listed size otherwise).
   */
  setAttachments(
    email: string,
    messageId: string,
    attachments: FakeAttachment[],
    files: Record<number, Uint8Array<ArrayBuffer>> = {},
  ): void {
    const box = this.mailboxes.get(email);
    const message = box?.conversations
      .flatMap((c) => c.messages)
      .find((m) => m.meta.id === messageId);
    if (!box || !message) throw new Error(`no message ${messageId} for ${email}`);
    (message.body as { attachments: FakeAttachment[] }).attachments = attachments;
    for (const [index, bytes] of Object.entries(files))
      box.files.set(`${messageId}/${index}`, bytes);
  }

  /**
   * Tests: a sync by itself brings one new conversation into `email`'s INBOX, from
   * `sender`, dated now, and every folder is synced now (as the server's background sync).
   */
  deliver(email: string, subject: string, sender = "New Sender"): void {
    const box = this.mailboxes.get(email);
    if (!box) throw new Error(`no mailbox for ${email}`);
    const n = box.conversations.length + 1;
    const from = { name: sender, address: "new.sender@example.test" };
    const me = { name: FAKE_MAILBOX.name, address: email };
    const id = `m-new-${String(n)}`;
    const conv: FakeMailbox["conversations"][number] = {
      folderId: "f1",
      summary: { id: `c-new-${String(n)}`, subject, participants: [from, me] },
      messages: [
        {
          meta: {
            id,
            folderId: "f1",
            date: this.now,
            subject,
            from: [from],
            to: [me],
            cc: [],
            flags: { seen: false, answered: false, flagged: false, draft: false, forwarded: false },
            hasAttachments: false,
            snippet: "Just arrived.",
            size: 300,
          },
          body: { messageId: id, text: "Just arrived.", hasHtml: false, attachments: [] },
        },
      ],
    };
    refreshSummary(conv);
    box.conversations.push(conv);
    recount(box);
    box.synced = true;
    for (const f of box.folders) f.lastSyncedAt = this.now;
    this.changedMail(email);
  }

  /**
   * Tests: a sync by itself brings a reply from `sender` into the conversation
   * `conversationId` of `email`'s mail, dated now.
   */
  deliverReply(email: string, conversationId: string, sender = "New Sender"): void {
    const box = this.mailboxes.get(email);
    const conv = box?.conversations.find((c) => c.summary.id === conversationId);
    const last = conv?.messages.at(-1);
    if (!box || !conv || !last) throw new Error(`no conversation ${conversationId}`);
    const id = `${conversationId}-reply-${String(conv.messages.length + 1)}`;
    const from = { name: sender, address: "new.sender@example.test" };
    conv.messages.push({
      meta: {
        ...last.meta,
        id,
        date: this.now,
        from: [from],
        to: [{ name: FAKE_MAILBOX.name, address: email }],
        cc: [],
        flags: { seen: false, answered: false, flagged: false, draft: false, forwarded: false },
        hasAttachments: false,
        snippet: "A reply that just arrived.",
      },
      body: { messageId: id, text: "A reply that just arrived.", hasHtml: false, attachments: [] },
    });
    refreshSummary(conv);
    recount(box);
    for (const f of box.folders) f.lastSyncedAt = this.now;
    this.changedMail(email);
  }

  /** Tests: a sync by itself finds `conversationId` gone (moved or deleted elsewhere). */
  removeElsewhere(email: string, conversationId: string): void {
    const box = this.mailboxes.get(email);
    if (!box) throw new Error(`no mailbox for ${email}`);
    box.conversations = box.conversations.filter((c) => c.summary.id !== conversationId);
    recount(box);
    for (const f of box.folders) f.lastSyncedAt = this.now;
    this.changedMail(email);
  }

  /** Tests: another mail program marked `messageId` replied to or forwarded (seen at sync). */
  markElsewhere(
    email: string,
    messageId: string,
    marks: { answered?: boolean; forwarded?: boolean },
  ): void {
    const message = this.mailboxes
      .get(email)
      ?.conversations.flatMap((c) => c.messages)
      .find((m) => m.meta.id === messageId);
    if (!message) throw new Error(`no message ${messageId}`);
    Object.assign(message.meta.flags as object, marks);
    this.changedMail(email);
  }

  /** Tests: the stored `messageId` lost its attachments (changed on the mail server). */
  dropAttachments(email: string, messageId: string): void {
    const message = this.mailboxes
      .get(email)
      ?.conversations.flatMap((c) => c.messages)
      .find((m) => m.meta.id === messageId);
    if (!message) throw new Error(`no message ${messageId}`);
    (message.body as { attachments: unknown[] }).attachments = [];
  }

  /**
   * Tests: `messageId` of `email` gets one more attachment; `contentId` says whether the
   * part has a Content-ID (an inline part with one is a picture in the text: listed by its
   * `contentId`, forwarded as a file since decision 17). Returns its index.
   */
  addAttachment(
    email: string,
    messageId: string,
    file: { filename: string; contentType: string; size: number; inline: boolean },
    contentId = false,
  ): number {
    const message = this.mailboxes
      .get(email)
      ?.conversations.flatMap((c) => c.messages)
      .find((m) => m.meta.id === messageId);
    if (!message) throw new Error(`no message ${messageId}`);
    const body = message.body as { attachments: FakeAttachment[] };
    const index = body.attachments.length;
    body.attachments.push({
      ...file,
      index,
      forwardable: true,
      contentId: file.inline && contentId ? `part${String(index)}@example.org` : null,
    });
    return index;
  }

  /** A sync changed `email`'s stored mail: the status's change marker moves on. */
  changedMail(email: string): void {
    this.mailChanges.set(email, (this.mailChanges.get(email) ?? 0) + 1);
  }

  /**
   * A sync by itself that found nothing new: the time of the last sync moves on, the
   * change marker does not.
   */
  syncedNothing(email: string): void {
    const box = this.mailboxes.get(email);
    if (!box) throw new Error(`no mailbox for ${email}`);
    for (const f of box.folders) f.lastSyncedAt = this.now;
  }

  /** The choices as the server offers them: none more frequent than its own interval. */
  private offeredSyncChoices(): { choice: SyncChoice; minutes: number | null }[] {
    const floor = this.backgroundSyncMinutes ?? 5;
    const offered: { choice: SyncChoice; minutes: number | null }[] = [];
    for (const [choice, own] of SYNC_CHOICE_MINUTES) {
      const minutes = own === null ? null : Math.max(own, floor);
      const same = offered.findIndex((o) => o.minutes === minutes);
      // The choice with more minutes of its own stands for the ones it equals.
      if (same >= 0) offered[same] = { choice, minutes };
      else offered.push({ choice, minutes });
    }
    return offered;
  }

  private syncSettingsOf(email: string) {
    const choices = this.offeredSyncChoices();
    const chosen = this.syncChoices.get(email) ?? "every5";
    const own = SYNC_CHOICE_MINUTES.find(([c]) => c === chosen)?.[1] ?? null;
    const minutes = own === null ? null : Math.max(own, this.backgroundSyncMinutes ?? 5);
    const shown = choices.find((c) => c.minutes === minutes)?.choice ?? chosen;
    return { choice: shown, choices, serverMinutes: this.backgroundSyncMinutes };
  }

  private putSyncSettings(email: string, body: unknown): Answer {
    const keys = typeof body === "object" && body !== null ? Object.keys(body) : [];
    const choice = (body as { choice?: unknown } | null)?.choice;
    if (keys.length !== 1 || !SYNC_CHOICE_MINUTES.some(([c]) => c === choice))
      return err(400, "invalid_body", "The request could not be read.");
    if (!this.offeredSyncChoices().some((c) => c.choice === choice))
      return err(422, "validation_failed", "Some values need attention.", {
        fields: [
          {
            field: "choice",
            code: "not_offered",
            message: "This server does not sync that often. Choose one of the offered choices.",
          },
        ],
      });
    this.syncChoices.set(email, choice as SyncChoice);
    return ok(this.syncSettingsOf(email));
  }

  private syncStatusOf(email: string, box: FakeMailbox | undefined) {
    const times = (box?.folders ?? []).flatMap((f) =>
      f.lastSyncedAt === null ? [] : [f.lastSyncedAt],
    );
    const last = times.length > 0 ? Math.max(...times) : null;
    const settings = this.syncSettingsOf(email);
    const minutes = settings.choices.find((c) => c.choice === settings.choice)?.minutes ?? null;
    const interval = this.backgroundSyncMinutes === null ? null : minutes;
    return {
      running: this.backgroundSyncRunning,
      nextSyncAt: interval === null ? null : (last ?? this.now) + interval * 60,
      lastSyncedAt: last,
      intervalMinutes: interval,
      changeMarker: String(this.mailChanges.get(email) ?? 0),
      problems: interval === null ? [] : this.syncProblems,
    };
  }

  private filtersOf(email: string): { rules: FilterRuleWire[]; version: number } {
    let state = this.filterState.get(email);
    if (!state) {
      state = { rules: structuredClone([...FAKE_FILTER_RULES]), version: 1 };
      this.filterState.set(email, state);
    }
    return state;
  }

  /** `FiltersView` of one person's (only) account. */
  private filtersView(email: string, box: FakeMailbox): Record<string, unknown> {
    const base = {
      accountId: box.account.id,
      host: this.filterServer?.host ?? "mail.example.test",
      port: this.filterServer?.port ?? 4190,
      customServer: this.filterServer !== null,
      code: [] as string[],
      attachments: this.filtersAttachments,
      maxRedirects: this.filtersMaxRedirects,
      limits: FAKE_FILTER_LIMITS,
    };
    if (this.filtersStatus !== "ready")
      return {
        ...base,
        status: this.filtersStatus,
        version: null,
        editable: false,
        rules: [],
        madeElsewhere: null,
        scripts: [],
        forwardLimit: null,
      };
    const state = this.filtersOf(email);
    const elsewhere = this.filtersMadeElsewhere;
    const rules = elsewhere ? [] : state.rules;
    const forwarding = rules.filter(
      (r) => r.enabled && r.actions.some((a) => a.action === "forward_to"),
    ).length;
    const max = this.filtersMaxRedirects;
    return {
      ...base,
      status: "ready",
      version: `v${String(state.version)}`,
      editable: elsewhere === null,
      rules,
      // Show Sieve Code: what a real server would hold, roughly (text only).
      code: rules.map(
        (r) =>
          `# wemailit:rule {"id":${JSON.stringify(r.id)},"name":${JSON.stringify(r.name)}}\nif ${r.match === "all" ? "allof" : "anyof"} (…) {\n  …\n}`,
      ),
      madeElsewhere: elsewhere,
      scripts: [
        { name: elsewhere ? elsewhere.scriptName : "wemailit", active: true },
        ...this.filterScripts.map((name) => ({ name, active: false })),
      ],
      forwardLimit:
        max !== null && forwarding > max
          ? { forwardingRules: forwarding, maxRedirects: max }
          : null,
    };
  }

  /** `PUT /mail/accounts/{id}/filters` like the server's: read, compare, write. */
  private putFilters(email: string, box: FakeMailbox, body: unknown): Answer {
    if (
      !isObject(body) ||
      typeof body.version !== "string" ||
      !Array.isArray(body.rules) ||
      Object.keys(body).some((k) => k !== "version" && k !== "rules")
    )
      return err(400, "invalid_body", "The request could not be read.");
    const state = this.filtersOf(email);
    const asked = /^v[0-9]{1,9}$/.test(body.version) ? Number(body.version.slice(1)) : 0;
    if (asked < 1 || asked > state.version)
      return err(422, "validation_failed", "Some values need attention.", {
        fields: [{ field: "version", code: "unknown_version", message: "Load the filters again." }],
      });
    const rules = body.rules as FilterRuleWire[];
    const problems = filterProblems(rules);
    if (problems.length > 0)
      return err(422, "validation_failed", "Some values need attention.", { fields: problems });
    const outcome = (name: string, extra: Record<string, unknown> = {}): Answer =>
      ok({
        outcome: name,
        filters: null,
        warnings: false,
        missingExtensions: [],
        overQuota: false,
        scriptName: null,
        ...extra,
      });
    const trouble = this.nextFilterSaves.shift();
    switch (trouble) {
      case "invalid":
        return err(422, "validation_failed", "Some values need attention.", {
          fields: [
            {
              field: "rules[0].conditions[0]",
              code: "empty_value",
              message: "Enter what to look for.",
            },
          ],
        });
      case "failed":
        return err(
          502,
          "filter_service_failed",
          "The filter service of the mail server refused the request. Nothing was saved.",
        );
      case "timeout":
        return err(
          504,
          "filter_service_failed",
          "The filter service of the mail server did not answer in time. Nothing was saved.",
        );
      case "busy":
        return err(429, "mail_busy", "These filters are being saved already.");
      case "throttled":
        return err(429, "rate_limited", "Too many filter requests.", { retryAfterSeconds: 30 });
      case "noStoredPassword":
        return err(422, "mail_authentication_failed", "No password is saved for this account.");
      case "changed_elsewhere":
        // Someone else saved in the meantime: the version moves on.
        state.version += 1;
        return outcome("changed_elsewhere");
      case "over_quota":
        return outcome("not_accepted", { overQuota: true });
      case "missing_extensions":
        return outcome("missing_extensions", { missingExtensions: ["mime", "copy"] });
      case "name_taken":
        return outcome("name_taken", { scriptName: "wemailit" });
      case "not_accepted":
      case "no_space":
      case "unavailable":
      case "sign_in_refused":
        return outcome(trouble);
      case "warnings":
      case undefined:
        break;
    }
    if (this.filtersStatus !== "ready") return outcome(this.filtersStatus);
    if (this.filtersMadeElsewhere) return outcome("read_only");
    if (asked !== state.version) return outcome("changed_elsewhere");
    state.rules = structuredClone(rules);
    state.version += 1;
    return ok({
      outcome: "saved",
      filters: this.filtersView(email, box),
      warnings: trouble === "warnings",
      missingExtensions: [],
      overQuota: false,
      scriptName: null,
    });
  }

  /** `VacationView` of one person's (only) account. */
  private vacationView(email: string, box: FakeMailbox): Record<string, unknown> {
    const base = {
      accountId: box.account.id,
      host: this.filterServer?.host ?? "mail.example.test",
      port: this.filterServer?.port ?? 4190,
      customServer: this.filterServer !== null,
      mainAddress: email,
      addresses: [email],
      limits: FAKE_VACATION_LIMITS,
      supported: this.vacationSupported,
      dates: this.vacationDates,
    };
    if (this.filtersStatus !== "ready")
      return {
        ...base,
        status: this.filtersStatus,
        version: null,
        editable: false,
        vacation: null,
        code: null,
        madeElsewhere: null,
        found: null,
      };
    const elsewhere = this.filtersMadeElsewhere;
    const reply = elsewhere ? null : (this.vacationState.get(email) ?? null);
    return {
      ...base,
      status: "ready",
      version: `v${String(this.filtersOf(email).version)}`,
      editable: elsewhere === null,
      // The fake only takes zones it knows.
      vacation: reply ? { ...reply, timeZoneKnown: true } : null,
      // Show Sieve Code: roughly what a real server would hold (text only).
      code: reply
        ? `# wemailit:vacation {"format":2}\nif allof (${reply.enabled ? "" : "false, "}…) {\n  vacation :days ${String(reply.days)} :subject ${JSON.stringify(reply.subject)} text:\n…\n.\n  ;\n}`
        : null,
      madeElsewhere: elsewhere,
      found: elsewhere ? this.vacationFound : null,
    };
  }

  /** `PUT /mail/accounts/{id}/vacation` like the server's: check, read, compare, write. */
  private putVacation(email: string, box: FakeMailbox, body: unknown): Answer {
    const asked = isObject(body) && isObject(body.vacation) ? body.vacation : null;
    if (
      !isObject(body) ||
      typeof body.version !== "string" ||
      !(body.timeZone === null || typeof body.timeZone === "string") ||
      asked === null ||
      Object.keys(body).some((k) => k !== "version" && k !== "timeZone" && k !== "vacation") ||
      typeof asked.enabled !== "boolean" ||
      typeof asked.subject !== "string" ||
      typeof asked.message !== "string" ||
      typeof asked.days !== "number" ||
      !Number.isInteger(asked.days) ||
      !(asked.startDate === null || typeof asked.startDate === "string") ||
      !(asked.endDate === null || typeof asked.endDate === "string") ||
      !Array.isArray(asked.addresses) ||
      asked.addresses.some((a) => typeof a !== "string")
    )
      return err(400, "invalid_body", "The request could not be read.");
    const input = asked as unknown as VacationInputWire;
    const state = this.filtersOf(email);
    const invalid = (fields: FieldProblem[]): Answer =>
      err(422, "validation_failed", "Some values need attention.", { fields });
    // As the server: the sizes, then every field before connecting (a request without a
    // zone checked as if it named a known one), then the version, then the days in the
    // stored zone when the request names none.
    const size = vacationSizeProblem(body.version, body.timeZone, input.addresses);
    if (size !== null) return invalid([size]);
    const before = vacationCheck(input, body.timeZone ?? "UTC", email);
    if (before.problems.length > 0) return invalid(before.problems);
    const outcome = (name: string, extra: Record<string, unknown> = {}): Answer =>
      ok({
        outcome: name,
        vacation: null,
        warnings: false,
        missingExtensions: [],
        overQuota: false,
        scriptName: null,
        ...extra,
      });
    const trouble = this.nextVacationSaves.shift();
    switch (trouble) {
      case "invalid":
        return err(422, "validation_failed", "Some values need attention.", {
          fields: [
            { field: "vacation.subject", code: "empty_subject", message: "Write a subject." },
          ],
        });
      case "failed":
        return err(
          502,
          "filter_service_failed",
          "The filter service of the mail server refused the request. Nothing was saved.",
        );
      case "timeout":
        return err(
          504,
          "filter_service_failed",
          "The filter service of the mail server did not answer in time. Nothing was saved.",
        );
      case "busy":
        return err(429, "mail_busy", "This vacation reply is being saved already.");
      case "throttled":
        return err(429, "rate_limited", "Too many filter requests.", { retryAfterSeconds: 30 });
      case "noStoredPassword":
        return err(422, "mail_authentication_failed", "No password is saved for this account.");
      case "changed_elsewhere":
        state.version += 1;
        return outcome("changed_elsewhere");
      case "over_quota":
        return outcome("not_accepted", { overQuota: true });
      case "missing_extensions":
        return outcome("missing_extensions", { missingExtensions: ["vacation"] });
      case "name_taken":
        return outcome("name_taken", { scriptName: "wemailit" });
      case "not_accepted":
      case "no_space":
      case "unavailable":
      case "sign_in_refused":
        return outcome(trouble);
      case "warnings":
      case undefined:
        break;
    }
    if (this.filtersStatus !== "ready") return outcome(this.filtersStatus);
    if (body.version !== `v${String(state.version)}`) return outcome("changed_elsewhere");
    if (this.filtersMadeElsewhere) return outcome("read_only");
    const stored = this.vacationState.get(email);
    // The stored time zone is the truth: kept unless the request names one.
    const zone = body.timeZone ?? stored?.timeZone ?? null;
    const { problems, dates } = vacationCheck(input, zone, email);
    if (problems.length > 0) return invalid(problems);
    const missing = [
      ...(this.vacationSupported ? [] : ["vacation"]),
      ...(dates !== null && !this.vacationDates ? ["date", "relational"] : []),
    ];
    if (missing.length > 0) return outcome("missing_extensions", { missingExtensions: missing });
    const reply: VacationReplyWire = {
      enabled: input.enabled,
      startDate: dates?.startDate ?? null,
      endDate: dates?.endDate ?? null,
      timeZone: dates?.timeZone ?? null,
      subject: input.subject,
      message: input.message.replace(/\r\n/g, "\n"),
      days: input.days,
      addresses: [email],
    };
    if (JSON.stringify(stored) !== JSON.stringify(reply)) {
      this.vacationState.set(email, reply);
      state.version += 1;
    }
    return ok({
      outcome: "saved",
      vacation: this.vacationView(email, box),
      warnings: trouble === "warnings",
      missingExtensions: [],
      overQuota: false,
      scriptName: null,
    });
  }

  /**
   * `POST /mail/accounts/{id}/filters/apply` like the server's: the rule is checked on
   * the stored Inbox messages (A Header cannot be: `cannot_check`), and carried out with
   * the fake's own flag and move actions. Forward To and Copy To are never applied;
   * Delete is a move to Trash.
   */
  private applyFilter(box: FakeMailbox, body: unknown): Answer {
    if (
      !isObject(body) ||
      (body.mode !== "count" && body.mode !== "apply") ||
      !isObject(body.rule) ||
      Object.keys(body).some((k) => k !== "mode" && k !== "rule")
    )
      return err(400, "invalid_body", "The request could not be read.");
    const trouble = this.nextFilterApplies.shift();
    if (trouble === "busy")
      return err(429, "mail_busy", "Other changes of yours are still running.");
    if (trouble === "throttled")
      return err(429, "rate_limited", "Too many requests.", { retryAfterSeconds: 30 });
    const rule = body.rule as unknown as FilterRuleWire;
    const problems = filterProblems([rule]).map((p) => ({
      ...p,
      field: p.field.replace(/^rules\[0\]/, "rule"),
    }));
    if (problems.length > 0)
      return err(422, "validation_failed", "Some values need attention.", { fields: problems });
    const inbox = box.folders.find((f) => f.role === "inbox");
    if (!inbox)
      return err(422, "validation_failed", "Some values need attention.", {
        fields: [{ field: "rule", code: "no_inbox", message: "No Inbox yet." }],
      });
    const metas = box.synced
      ? box.conversations
          .filter((c) => c.folderId === inbox.id)
          .flatMap((c) => c.messages.map((m) => m.meta as unknown as FakeMeta))
      : [];
    const cap = this.limits.maxActionMessages;
    const notApplied: string[] = [];
    if (rule.actions.some((a) => a.action === "forward_to")) notApplied.push("forward_to");
    if (rule.actions.some((a) => a.action === "copy_to")) notApplied.push("copy_to");
    const result = (outcome: string, extra: Record<string, unknown> = {}): Answer =>
      ok({
        outcome,
        folderId: inbox.id,
        folderName: inbox.name,
        total: metas.length,
        scanned: 0,
        matched: 0,
        changed: 0,
        failed: 0,
        remaining: 0,
        partlyChanged: 0,
        cap,
        notApplied,
        header: null,
        missingFolder: null,
        ...extra,
      });
    const header = rule.conditions.find((c) => c.field === "header");
    if (header) return result("cannot_check", { header: header.header });
    const seen = rule.actions.some((a) => a.action === "mark_read") ? true : null;
    const flagged = rule.actions.some((a) => a.action === "flag") ? true : null;
    const move = rule.actions.find((a) => a.action === "move_to" || a.action === "move_to_trash");
    if (seen === null && flagged === null && !move) return result("nothing_to_apply");
    const target =
      move?.action === "move_to_trash"
        ? box.folders.find((f) => f.role === "trash")
        : move?.action === "move_to"
          ? box.folders.find((f) => f.name === move.folder)
          : undefined;
    if (move && !target)
      return result("folder_missing", {
        missingFolder: "folder" in move ? move.folder : "Trash",
      });
    const matches = metas.filter((m) => fakeRuleMatches(rule, m));
    const counts = { scanned: metas.length, matched: matches.length };
    if (body.mode === "count") return result("counted", counts);
    const chosen = matches
      .filter(
        (m) =>
          move !== undefined ||
          (seen !== null && !m.flags.seen) ||
          (flagged !== null && !m.flags.flagged),
      )
      .slice(0, cap);
    const ids = chosen.map((m) => m.id);
    let failed = 0;
    if (ids.length > 0 && (seen !== null || flagged !== null)) {
      const done = this.mailAction(box, inbox, "flags", { messageIds: ids, seen, flagged });
      if (done.status !== 200) return done;
    }
    if (ids.length > 0 && target) {
      const done = this.mailAction(box, inbox, "move", {
        messageIds: ids,
        targetFolderId: target.id,
      });
      if (done.status !== 200) return done;
      failed = (done.body as { failed: number }).failed;
    }
    return result("applied", {
      ...counts,
      changed: ids.length - failed,
      failed,
      remaining: Math.max(0, matches.length - cap),
    });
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
    if (
      session.method === "single_sign_on" &&
      (parts[0] === "contacts" ||
        parts[0] === "address-books" ||
        parts[2] === "contacts" ||
        parts[2] === "contact-duplicates" ||
        parts[0] === "contact-duplicates" ||
        parts[0] === "contact-merges" ||
        parts[0] === "calendars" ||
        parts[0] === "calendar-settings" ||
        parts[2] === "calendars")
    )
      return err(403, "forbidden", "Single sign-on sessions cannot open mail yet.");
    const contacts = this.contacts.route(
      method,
      parts,
      body,
      session.email,
      box ? box.account.id : null,
      query,
    );
    if (contacts) return contacts;
    if (parts[0] === "messages" && parts[2] === "invitation" && parts.length <= 4) {
      if (session.method === "single_sign_on")
        return err(403, "forbidden", "Single sign-on sessions cannot open mail yet.");
      const conv = box?.synced
        ? box.conversations.find((c) => c.messages.some((m) => m.meta.id === id))
        : undefined;
      const folderRole = conv ? box?.folders.find((f) => f.id === conv.folderId)?.role : null;
      return this.calendar.invitationRoute(
        method,
        parts[3] ?? null,
        id,
        conv !== undefined,
        folderRole === "junk",
        body,
        session.email,
      );
    }
    const calendar = this.calendar.route(
      method,
      parts,
      query,
      body,
      session.email,
      box ? box.account.id : null,
    );
    if (calendar) return calendar;
    if (route === "GET accounts/") return ok(box ? [box.account] : []);
    if (parts[0] === "tags") return this.tagsRoute(session.email, method, parts, body, query);
    const signatures = this.signatures.route(
      method,
      parts,
      body,
      session.email,
      box ? [box.account.id] : [],
    );
    if (signatures) return signatures;
    const later = this.laterRoute(session.email, box, method, parts, body, query);
    if (later) return later;
    if (route === "GET limits/") return ok(this.limits);
    if (route === "POST search/") return this.searchMail(box, body);
    if (route === "POST search/{id}" && id === "server") return this.searchServer(box, body);
    if (
      method === "POST" &&
      parts.length === 3 &&
      parts[0] === "search" &&
      parts[1] === "server" &&
      parts[2] === "open"
    )
      return this.openServerHit(box, body);
    if (parts[0] === "saved-searches") {
      const answer = this.savedSearchRoute(session.email, box, method, parts, body);
      if (answer) return answer;
    }
    if (route === "GET sync-settings/") return ok(this.syncSettingsOf(session.email));
    if (route === "PUT sync-settings/" && this.partialMailAccess)
      return err(
        403,
        "partial_mail_access",
        "This sign-in opens only some of your mail accounts, so it cannot change how often all of them sync. Sign in with your WeMailIt password to change it.",
      );
    if (route === "PUT sync-settings/") return this.putSyncSettings(session.email, body);
    if (route === "GET sync-status/") return ok(this.syncStatusOf(session.email, box));
    if (
      method === "POST" &&
      parts.length === 4 &&
      parts[0] === "accounts" &&
      parts[2] === "filters" &&
      parts[3] === "apply"
    ) {
      if (this.filtersForbidden || session.method === "single_sign_on")
        return err(403, "forbidden", "Single sign-on sessions cannot open mail yet.");
      if (!box || id !== box.account.id) return notFound;
      return this.applyFilter(box, body);
    }
    if (route === "GET accounts/{id}/filters" || route === "PUT accounts/{id}/filters") {
      if (this.filtersForbidden || session.method === "single_sign_on")
        return err(403, "forbidden", "Single sign-on sessions cannot open mail yet.");
      if (!box || id !== box.account.id) return notFound;
      if (method === "GET") {
        if (this.failingFilters)
          return err(
            502,
            "filter_service_failed",
            "The filter service of the mail server could not be reached securely.",
          );
        if (this.busyFilters) return err(429, "mail_busy", "The filters are busy.");
        return ok(this.filtersView(session.email, box));
      }
      return this.putFilters(session.email, box, body);
    }
    if (route === "GET accounts/{id}/vacation" || route === "PUT accounts/{id}/vacation") {
      if (this.filtersForbidden || session.method === "single_sign_on")
        return err(403, "forbidden", "Single sign-on sessions cannot open mail yet.");
      if (!box || id !== box.account.id) return notFound;
      if (method === "GET") {
        switch (this.nextVacationReads.shift()) {
          case "throttled":
            return err(429, "rate_limited", "Too many requests. Try again in a moment.", {
              retryAfterSeconds: 30,
            });
          case "busy":
            return err(
              429,
              "mail_busy",
              "The mail server is busy with these filters. Try again in a moment.",
            );
          case "failed":
            return err(
              502,
              "filter_service_failed",
              "The filter service of the mail server could not be reached securely.",
            );
          case "timeout":
            return err(
              504,
              "filter_service_failed",
              "The filter service of the mail server did not answer in time.",
            );
          case undefined:
            break;
        }
        if (this.failingFilters)
          return err(
            502,
            "filter_service_failed",
            "The filter service of the mail server could not be reached securely.",
          );
        if (this.busyFilters) return err(429, "mail_busy", "The filters are busy.");
        return ok(this.vacationView(session.email, box));
      }
      return this.putVacation(session.email, box, body);
    }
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
    if (
      route === "POST messages/{id}/draft" &&
      parts.length === 4 &&
      (parts[3] === "choose" || parts[3] === "save-to-sent")
    ) {
      // As the server: counted towards `mail_drafts` before anything is looked at.
      const limited = this.countDraftRequest(box);
      if (limited) return limited;
      return parts[3] === "choose"
        ? this.chooseDraftCopy(box, id, body)
        : this.saveDraftToSent(box, id, body);
    }
    if (
      route === "GET accounts/{id}/drafts-folder" ||
      route === "POST accounts/{id}/drafts-folder" ||
      route === "POST accounts/{id}/drafts" ||
      route === "GET messages/{id}/draft"
    ) {
      // As the server: counted before any id or the body is looked at.
      const limited = this.countDraftRequest(box);
      if (limited) return limited;
      if (route === "GET messages/{id}/draft") return this.openDraft(box, id);
      if (id !== box.account.id) return notFound;
      if (route === "GET accounts/{id}/drafts-folder") return ok(this.draftsFolderView(box));
      if (route === "POST accounts/{id}/drafts-folder") return this.setDraftsFolder(box, body);
      return this.saveDraft(box, body);
    }
    if (
      method === "GET" &&
      parts.length === 4 &&
      parts[0] === "messages" &&
      parts[2] === "attachments"
    )
      return this.download(box, id, parts[3] ?? "");
    if (method === "GET" && parts.length === 3 && route === "GET messages/{id}/attachment-archive")
      return this.attachmentArchive(box, id);
    if (
      parts[0] === "trusted-senders" ||
      (parts[0] === "messages" && parts[2]?.startsWith("pictur"))
    )
      return this.picturesRoute(box, session.email, method, parts);
    if (route === "POST messages/{id}/trusted-sender")
      return this.trustSender(box, session.email, id);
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
        if (fresh > 0) this.changedMail(session.email);
        return ok({ status: "completed", newMessages: fresh, failedFolders: 0, partial: false });
      }
      case "GET folders/{id}/conversations": {
        if (!folder) return notFound;
        if (this.failingLists)
          return err(502, "mail_server_unavailable", "The mail server cannot be reached.");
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
        const inDrafts = this.draftsFolderOf(box)?.id === folder.id;
        return ok({
          items: all
            .slice(offset, offset + limit)
            .map((c) =>
              inDrafts ? { ...wireSummary(c), draft: draftEntry(c, box.drafts) } : wireSummary(c),
            ),
          total: all.length,
          offset,
          limit,
        });
      }
      case "GET conversations/{id}": {
        const conv = box.synced ? box.conversations.find((c) => c.summary.id === id) : undefined;
        if (!conv) return notFound;
        if (this.failingConversations.has(id))
          return err(502, "mail_server_unavailable", "The mail server cannot be reached.");
        return ok({
          id: conv.summary.id,
          accountId: box.account.id,
          messages: this.emptyConversations.has(id)
            ? []
            : conv.messages.map((m) => ({
                ...m.meta,
                flags: {
                  ...(m.meta.flags as object),
                  keywords: fakeKeywords(m.meta).filter((k) => !fakeSystemKeyword(k)),
                },
              })),
        });
      }
      case "POST folders/{id}/flags":
        return this.mailAction(box, folder, "flags", body);
      case "POST folders/{id}/move":
        return this.mailAction(box, folder, "move", body);
      case "POST folders/{id}/tags":
        return this.mailAction(box, folder, "tags", body, session.email);
      case "GET folders/{id}/tag-rules": {
        if (!folder) return notFound;
        if (this.readOnlyFolders.has(folder.id))
          return ok({ known: true, readOnly: true, anyNew: true, notAcceptedTagIds: [] });
        const known = this.tagRulesKnown.has(folder.id);
        const full = known && this.fullKeywordFolders.has(folder.id);
        const used = new Set(
          box.conversations
            .filter((c) => c.folderId === folder.id)
            .flatMap((c) => c.messages.flatMap((m) => fakeKeywords(m.meta)))
            .map((k) => k.toLowerCase()),
        );
        return ok({
          known,
          readOnly: false,
          anyNew: !full,
          notAcceptedTagIds: full
            ? this.tagsOf(session.email)
                .filter((t) => t.removedAt === null && !used.has(t.keyword.toLowerCase()))
                .map((t) => t.id)
            : [],
        });
      }
      case "POST messages/{id}/images":
        return this.loadImages(box, id);
      case "GET messages/{id}/body": {
        if (this.failingBodies.has(id))
          return err(502, "mail_server_unavailable", "The mail server cannot be reached.");
        const message = box.synced
          ? box.conversations.flatMap((c) => c.messages).find((m) => m.meta.id === id)
          : undefined;
        // The server sends `html: null` for a message without HTML.
        return message ? ok({ html: null, ...(message.body as object) }) : notFound;
      }
      default:
        return err(404, "not_found", "No such API endpoint");
    }
  }
}

/** The stored message fields the fake's Apply To Mail Already Here looks at. */
interface FakeMeta {
  id: string;
  subject?: string | null;
  from: { address: string }[];
  to: { address: string }[];
  cc: { address: string }[];
  flags: { seen: boolean; flagged: boolean };
  hasAttachments: boolean;
  size: number;
}

/** A picture sent inside a message, as the pictures route lists it (`PictureView`). */
/** The server's short names of the picture kinds (`PictureKind::label`). */
const FAKE_PICTURE_LABELS: Record<FakePicture["kind"], string> = {
  png: "PNG",
  jpeg: "JPEG",
  gif: "GIF",
  webp: "WebP",
  svg: "SVG",
  other: "Other",
};

/** The raster type of `bytes` by their signature, as the server's `raster_type`. */
function fakeRasterType(bytes: Uint8Array): string | null {
  const starts = (sig: readonly number[], from = 0) => sig.every((b, i) => bytes[from + i] === b);
  if (starts([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])) return "image/png";
  if (starts([0xff, 0xd8, 0xff])) return "image/jpeg";
  if (starts([0x47, 0x49, 0x46, 0x38])) return "image/gif";
  if (starts([0x52, 0x49, 0x46, 0x46]) && starts([0x57, 0x45, 0x42, 0x50], 8)) return "image/webp";
  return null;
}

export interface FakePicture {
  index: number;
  filename: string;
  kind: "png" | "jpeg" | "gif" | "webp" | "svg" | "other";
  size: number;
  width: number | null;
  height: number | null;
  description: string | null;
  state: "shown" | "large" | "too_large" | "too_big" | "not_picture" | "unreadable";
}

/** A stored message's attachment as the body route lists it (`MailAttachmentWire`). */
interface FakeAttachment {
  index: number;
  filename?: string | null;
  contentType: string;
  size: number;
  inline: boolean;
  /** The engine's rule (`forwardable`): every part now, pictures in the text too. */
  forwardable: boolean;
  /** An inline part's Content-ID (a picture the HTML shows by `cid:`). */
  contentId?: string | null;
}

/** The engine's picture limits (`MAX_PICTURE_BYTES`, `MAX_PICTURES_IN_TEXT`). */
const FAKE_MAX_PICTURE_BYTES = 10 * 1024 * 1024;
const FAKE_MAX_PICTURES = 50;

/**
 * The engine's checks of a request's pictures in the text (`pictures`, and the kept ones
 * by index from the saved copy, `keptField`: `keptPictures` or `draft.keptPictures`): the
 * type from the bytes (PNG, JPEG, GIF or WebP), at most 10 MB each and 50 in all, a new
 * Content-ID of 32 hex digits at `wemailit`, named by the HTML, never twice. Returns the
 * parts as the saved copy lists them (inline, with their Content-ID), or the problems.
 */
function fakePictures(
  body: Record<string, unknown>,
  html: string | null,
  saved: FakeAttachment[] | null,
  keptField: string,
  keptValue: unknown,
  /** false for a first look at the new pictures alone (the kept ones come later). */
  whole = true,
): {
  problems: FieldProblem[];
  parts: FakeAttachment[];
  bytes: number;
  tooLarge: boolean;
  invalid: boolean;
} {
  const problems: FieldProblem[] = [];
  const parts: FakeAttachment[] = [];
  let bytes = 0;
  let tooLarge = false;
  const list: unknown = body.pictures;
  const kept: unknown = keptValue;
  if ((list !== undefined && !Array.isArray(list)) || (kept !== undefined && !Array.isArray(kept)))
    return { problems, parts, bytes, tooLarge, invalid: true };
  const given: unknown[] = Array.isArray(list) ? list : [];
  const keptList: unknown[] = Array.isArray(kept) ? kept : [];
  const add = (field: string, code: string, message: string) => {
    problems.push({ field, code, message });
  };
  // The engine's `Missing`: the text shows a picture of WeMailIt's own that the request
  // does not carry, so a save or a send would lose it.
  const missing = (carried: Set<string>) => {
    if (whole && fakeOwnPictures(html).some((id) => !carried.has(id)))
      add(
        "pictures",
        "not_found",
        "A picture shown in the text was not sent with the message, so nothing was saved or sent. Insert it again, or remove it.",
      );
  };
  if (given.length + keptList.length === 0) {
    missing(new Set());
    return { problems, parts, bytes, tooLarge, invalid: false };
  }
  // The engine's order: the count first, answered with 413 like the other limits.
  if (given.length + keptList.length > FAKE_MAX_PICTURES) {
    add("pictures", "too_many", "A message can have at most 50 pictures in the text.");
    return { problems, parts, bytes, tooLarge: true, invalid: false };
  }
  if (html === null) add("pictures", "not_allowed", "Pictures in the text need the HTML part.");
  const seen = new Set<string>();
  for (const [i, k] of keptList.entries()) {
    const index = isObject(k) && Number.isInteger(k.index) ? (k.index as number) : -1;
    const part = saved?.find((f) => f.index === index && f.inline && f.contentId);
    if (!part?.contentId) {
      add(
        `${keptField}[${String(i)}]`,
        "kept_file_missing",
        "This picture of the saved draft could not be found. Add it again, or remove it.",
      );
      continue;
    }
    if (seen.has(part.contentId))
      add(`${keptField}[${String(i)}]`, "duplicate", "This picture is listed twice.");
    seen.add(part.contentId);
    if (html !== null && !html.includes(`cid:${part.contentId}`))
      add(
        `${keptField}[${String(i)}]`,
        "not_in_text",
        "This picture is not in the text of the message.",
      );
    bytes += part.size;
    parts.push({ ...part });
  }
  for (const [i, p] of given.entries()) {
    const field = `pictures[${String(i)}]`;
    if (!isObject(p)) return { problems, parts, bytes, tooLarge, invalid: true };
    const contentId = typeof p.contentId === "string" ? p.contentId : "";
    const b64 = typeof p.contentBase64 === "string" ? p.contentBase64 : "";
    if (!/^[0-9a-f]{32}@wemailit$/.test(contentId)) {
      add(
        `${field}.contentId`,
        "invalid",
        "Use 32 lowercase hexadecimal characters, then @wemailit.",
      );
      continue;
    }
    if (seen.has(contentId)) add(field, "duplicate", "This picture is listed twice.");
    seen.add(contentId);
    const filename = typeof p.filename === "string" ? p.filename.trim() : "";
    // eslint-disable-next-line no-control-regex
    const hasControl = /[\u0000-\u001f\u007f]/.test(filename);
    if (filename === "" || Array.from(filename).length > 255 || hasControl)
      add(`${field}.filename`, "invalid", "Use a file name of 1 to 255 characters.");
    if (!/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(b64)) {
      add(`${field}.contentBase64`, "invalid", "The picture is not valid base64.");
      continue;
    }
    const size = (b64.length / 4) * 3 - (b64.endsWith("==") ? 2 : b64.endsWith("=") ? 1 : 0);
    if (size > FAKE_MAX_PICTURE_BYTES) {
      tooLarge = true;
      add(
        field,
        "too_large",
        "Each picture in the text can be at most 10485760 bytes. Make it smaller, or attach it as a file.",
      );
      continue;
    }
    const head = Uint8Array.from(atob(b64.slice(0, 64)), (c) => c.charCodeAt(0));
    const type = sniffPictureType(head);
    if (!type) {
      add(
        field,
        "not_allowed",
        "Only PNG, JPEG, GIF and WebP pictures can be put in the text. Attach this one as a file instead.",
      );
      continue;
    }
    if (fakeMovingWebp(head)) {
      add(
        field,
        "not_allowed",
        "Moving WebP pictures cannot be put in the text. Attach this one as a file instead.",
      );
      continue;
    }
    if (html !== null && !html.includes(`cid:${contentId}`))
      add(field, "not_in_text", "This picture is not in the text of the message.");
    bytes += size;
    parts.push({
      index: 0,
      filename: filename === "" ? null : filename,
      contentType: type,
      size,
      inline: true,
      forwardable: true,
      contentId,
    });
  }
  if (problems.length === 0) missing(seen);
  return { problems, parts, bytes, tooLarge, invalid: false };
}

/** The engine's `own_pictures_shown`: every `cid:` of WeMailIt's own the HTML shows. */
function fakeOwnPictures(html: string | null): string[] {
  if (html === null) return [];
  return Array.from(html.matchAll(/cid:([0-9a-f]{32}@wemailit)/g), (m) => m[1] ?? "");
}

/** The engine's `moving_webp`: a WebP whose VP8X header says it is animated. */
function fakeMovingWebp(head: Uint8Array): boolean {
  const text = (from: number, to: number) => String.fromCharCode(...head.slice(from, to));
  return (
    head.length > 20 &&
    text(0, 4) === "RIFF" &&
    text(8, 12) === "WEBP" &&
    text(12, 16) === "VP8X" &&
    ((head[20] ?? 0) & 0x02) !== 0
  );
}

/** Sieve's `:matches` (`*`, `?`, `\` escapes) as a whole-text pattern, ignoring case. */
function fakeGlob(pattern: string): RegExp {
  let out = "";
  for (let i = 0; i < pattern.length; i += 1) {
    const c = pattern.charAt(i);
    if (c === "\\" && i + 1 < pattern.length) {
      i += 1;
      out += pattern.charAt(i).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    } else if (c === "*") out += ".*";
    else if (c === "?") out += ".";
    else out += c.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  }
  return new RegExp(`^${out}$`, "is");
}

function fakeText(op: string, value: string, have: string): boolean {
  const a = have.toLowerCase();
  const b = value.toLowerCase();
  switch (op) {
    case "is":
      return a === b;
    case "begins_with":
      return a.startsWith(b);
    case "ends_with":
      return a.endsWith(b);
    case "matches_pattern":
      return fakeGlob(value).test(have);
    default:
      return a.includes(b);
  }
}

/** Whether a stored message matches the rule (A Header is never checked here). */
function fakeRuleMatches(rule: FilterRuleWire, m: FakeMeta): boolean {
  const one = (c: FilterRuleWire["conditions"][number]): boolean => {
    switch (c.field) {
      case "from":
        return m.from.some((a) => fakeText(c.op, c.value, a.address));
      case "to_or_cc":
        return [...m.to, ...m.cc].some((a) => fakeText(c.op, c.value, a.address));
      case "subject":
        return typeof m.subject === "string" && fakeText(c.op, c.value, m.subject);
      case "size": {
        const limit = c.amount * (c.unit === "mb" ? 1024 * 1024 : 1024);
        return c.op === "larger_than" ? m.size > limit : m.size < limit;
      }
      case "has_attachment":
        return m.hasAttachments;
      default:
        return false;
    }
  };
  return rule.match === "all" ? rule.conditions.every(one) : rule.conditions.some(one);
}

/** A scheduled message of the fake (the server's `ScheduledView`, with its owner). */
interface FakeScheduled {
  id: string;
  owner: string;
  accountId: string;
  messageId: string;
  messageStored: boolean;
  draftId: string;
  sendAt: number;
  timeZone: string;
  state: string;
  problem: string | null;
  attempts: number;
  nextTryAt: number;
  sentAt: number | null;
  refused: string[];
  subject: string;
  to: { name: string | null; address: string }[];
  request: unknown;
}

/** Snoozed mail of the fake (the server's `SnoozedView`, with its owner). */
interface FakeSnooze {
  id: string;
  owner: string;
  accountId: string;
  wakeAt: number;
  timeZone: string;
  state: string;
  originName: string;
  originId: string;
  wokeBecause: string | null;
  wokeAt: number | null;
  backInFolderId: string | null;
  messageIds: string[];
  conversationId: string | null;
  subject: string;
  from: { name: string | null; address: string } | null;
  /** Tests: its Snoozed folder is gone. */
  folderMissing?: boolean;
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
  /** Attachment bytes by `messageId/index` (missing: zero bytes of the listed size). */
  files: Map<string, Uint8Array<ArrayBuffer>>;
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
  /** Saved drafts by their message id (the content the engine would read back). */
  drafts: Map<string, FakeDraft>;
  /** The folder the person chose for drafts; null: the one with the Drafts role. */
  draftsFolderId: string | null;
  /** Draft ids ever given out (a known id whose copy is gone was removed elsewhere). */
  draftIds: Set<string>;
  /** When each draft over 5 MB was last saved (Unix seconds), by draft id. */
  bigSaves: Map<string, number>;
  /** The draft routes' requests (Unix seconds), for the `mail_drafts` limit. */
  draftRequests: number[];
}

/** A saved draft as the fake's engine keeps it. Never logged. */
interface FakeDraft {
  /** null: a draft of another program. */
  draftId: string | null;
  revision: number;
  to: { name: string | null; address: string }[];
  cc: { name: string | null; address: string }[];
  bcc: { name: string | null; address: string }[];
  subject: string;
  text: string;
  html: string | null;
  files: FakeAttachment[];
  link: { kind: "reply" | "forward"; messageId: string | null } | null;
  /** Changed on another device since it was saved here (a save keeps it). */
  changedElsewhere: boolean;
  /** Rewritten in place by another program (see `rewriteDraftElsewhere`). */
  rewritten?: boolean;
  /** false: an encrypted or signed draft that opens to read only. */
  editable: boolean;
  /**
   * Its message was sent: `kept_here` (the copy in Sent failed, so it stays as the copy),
   * `removing` (not removed yet; the next sync tries again) or `in_sent` (Save To Sent put
   * it in Sent; the draft stays as it changed elsewhere).
   */
  sent?: DraftSentWire | null;
  /** With `kept_here`: the message as it was sent, for Save To Sent. */
  sentCopy?: { stored: string; subject: string; text: string; to: string[] };
  /** Tests: saved again elsewhere while being compared (`changeDraftAgain`). */
  changedAgain?: boolean;
}

/** What a fake Save To Sent can run into (`FakeServer.failNextSavesToSent`). */
type SaveToSentTrouble =
  "full" | "refused" | "unavailable" | "lost" | "busy" | "rate_limited" | "not_removed";

/** The order a fake draft copy was stored in (`m-draft-7`, also once moved): 0 for others. */
function draftSeq(messageId: string): number {
  const found = /^m-draft-(\d+)/.exec(messageId);
  return found ? Number(found[1]) : 0;
}

/** A conversation's summary after its messages changed (counts, flag, newest message). */
function refreshSummary(conv: FakeMailbox["conversations"][number]): void {
  const metas = conv.messages.map(
    (m) =>
      m.meta as unknown as {
        date?: number | null;
        snippet?: string | null;
        hasAttachments: boolean;
        flags: { seen: boolean; flagged: boolean };
      },
  );
  let newest: (typeof metas)[number] | undefined;
  for (const m of metas) if (!newest || (m.date ?? 0) >= (newest.date ?? 0)) newest = m;
  conv.summary.messageCount = metas.length;
  conv.summary.unreadCount = metas.filter((m) => !m.flags.seen).length;
  conv.summary.flagged = metas.some((m) => m.flags.flagged);
  conv.summary.hasAttachments = metas.some((m) => m.hasAttachments);
  conv.summary.latestDate = newest?.date ?? null;
  conv.summary.snippet = newest?.snippet ?? null;
}

/**
 * A conversation's summary as the server sends it: `answered` and `forwarded` when any of
 * its messages carries `\Answered` or `$Forwarded`.
 */
function wireSummary(conv: FakeMailbox["conversations"][number]): Record<string, unknown> {
  const flags = conv.messages.map(
    (m) => m.meta.flags as { answered?: boolean; forwarded?: boolean } | undefined,
  );
  // As the server: the keywords of its messages in this folder, once each (no case),
  // without system flags and marks, sorted.
  const keywords = new Map<string, string>();
  for (const m of conv.messages)
    for (const k of fakeKeywords(m.meta))
      if (!fakeSystemKeyword(k) && !keywords.has(k.toLowerCase())) keywords.set(k.toLowerCase(), k);
  return {
    ...conv.summary,
    answered: flags.some((f) => f?.answered === true),
    forwarded: flags.some((f) => f?.forwarded === true),
    keywords: [...keywords.values()].sort(),
  };
}

/** A tag on the fake's list of one person (`mail_tags`). */
interface FakeTag {
  id: string;
  name: string;
  color: "cyan" | "green" | "blue" | "amber" | "pink" | "grey";
  keyword: string;
  removedAt: number | null;
}

/** A stored message's IMAP keywords (kept in its flags; none when not set). */
function fakeKeywords(meta: Record<string, unknown>): string[] {
  const k = (meta.flags as { keywords?: unknown } | undefined)?.keywords;
  return Array.isArray(k) ? k.filter((x): x is string => typeof x === "string") : [];
}

/** Keywords compare without case, as IMAP servers keep them. */
function sameKeyword(a: string, b: string): boolean {
  return a.toLowerCase() === b.toLowerCase();
}

/** The engine's system keywords and marks that are never tags (`is_system_keyword`). */
function fakeSystemKeyword(k: string): boolean {
  return (
    k.startsWith("\\") ||
    [
      "$forwarded",
      "$junk",
      "$notjunk",
      "junk",
      "nonjunk",
      "notjunk",
      "$mdnsent",
      "$phishing",
      "$submitpending",
      "$submitted",
      "$mailflagbit0",
      "$mailflagbit1",
      "$mailflagbit2",
    ].includes(k.toLowerCase())
  );
}

/** Whether a keyword could be a tag (`Keyword::new`). */
function fakeTagKeyword(k: string): boolean {
  return (
    k.length > 0 &&
    k.length <= 50 &&
    /^[!#$&'+,\-./0-9:;<=>?@A-Z^_`a-z|~]+$/.test(k) &&
    !fakeSystemKeyword(k) &&
    (!k.startsWith("$") || /^\$label[1-5]$/i.test(k))
  );
}

/** The five common tags (D3). */
const FAKE_COMMON_TAGS: { keyword: string; name: string; color: FakeTag["color"] }[] = [
  { keyword: "$label1", name: "Important", color: "pink" },
  { keyword: "$label2", name: "Work", color: "amber" },
  { keyword: "$label3", name: "Personal", color: "green" },
  { keyword: "$label4", name: "To Do", color: "blue" },
  { keyword: "$label5", name: "Later", color: "grey" },
];

/** The name a found keyword gets (`name_for_keyword`, without modified UTF-7). */
function fakeNameForKeyword(k: string): string {
  const common = FAKE_COMMON_TAGS.find((c) => sameKeyword(c.keyword, k));
  if (common) return common.name;
  return k.replace(/_/g, " ").trim().slice(0, 40) || k.slice(0, 40);
}

/** The keyword of a new tag (`Keyword::for_name`; other letters as `_` in the fake). */
function fakeKeywordFor(name: string, taken: string[]): string {
  const base =
    name
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9]/g, "_")
      .slice(0, 50) || "tag";
  const free = (k: string) => fakeTagKeyword(k) && !taken.some((t) => sameKeyword(t, k));
  if (free(base)) return base;
  for (let n = 2; ; n += 1) {
    const suffix = `_${String(n)}`;
    const candidate = base.slice(0, 50 - suffix.length) + suffix;
    if (free(candidate)) return candidate;
  }
}

/** A tag name's problem (D7), as the server words it; null when it can be used. */
function fakeTagNameProblem(name: string): { code: string; message: string } | null {
  const trimmed = name.trim();
  if (trimmed === "") return { code: "required", message: "Type a name for the tag." };
  if (/[\p{Cc}\u{2028}\u{2029}\u0085]/u.test(trimmed))
    return {
      code: "invalid",
      message: "A tag name cannot have line breaks or control characters.",
    };
  const n = Array.from(trimmed).length;
  if (n > 40)
    return {
      code: "too_long",
      message: `Use at most 40 characters. This name has ${String(n)}.`,
    };
  return null;
}

/** A Drafts folder row's `draft`: its newest message, with its first five recipients. */
function draftEntry(
  conv: FakeMailbox["conversations"][number],
  drafts: FakeMailbox["drafts"],
): Record<string, unknown> | null {
  let newest: (typeof conv.messages)[number] | undefined;
  for (const m of conv.messages)
    if (!newest || Number(m.meta.date ?? 0) >= Number(newest.meta.date ?? 0)) newest = m;
  if (!newest) return null;
  const to = Array.isArray(newest.meta.to) ? (newest.meta.to as unknown[]) : [];
  return {
    messageId: newest.meta.id,
    subject: typeof newest.meta.subject === "string" ? newest.meta.subject : null,
    to: to.slice(0, 5),
    sent: drafts.get(newest.meta.id)?.sent ?? null,
    sentCopyMissing:
      drafts.get(newest.meta.id)?.sent === "kept_here" &&
      drafts.get(newest.meta.id)?.sentCopy !== undefined,
  };
}

/** Folder counts from the stored messages, as the server computes them. */
function recount(box: FakeMailbox): void {
  for (const f of box.folders) {
    const messages = box.conversations
      .filter((c) => c.folderId === f.id)
      .flatMap((c) => c.messages);
    f.totalCount = messages.length;
    f.unreadCount = messages.filter((m) => !(m.meta.flags as { seen: boolean }).seen).length;
  }
}

function sendOutcomeUnknown(): Answer {
  return err(
    502,
    "send_outcome_unknown",
    "The connection to the mail server broke after the message was handed over, so it may have been sent.",
  );
}

/** Round three: the fictional invitation messages (opt-in, `calendar.withInvitations`). */
function invitationConversations(email: string): FakeMailbox["conversations"] {
  const me = { name: FAKE_MAILBOX.name, address: email };
  const at = 1_799_990_000;
  return fakeInvitationMail().map((m, i) => {
    const folderId = m.junk ? "f5" : "f1";
    const date = at + 1200 + i * 60;
    return {
      folderId,
      summary: {
        id: m.conversationId,
        subject: m.subject,
        participants: [m.from, me],
        messageCount: 1,
        unreadCount: 1,
        flagged: false,
        hasAttachments: false,
        latestDate: date,
        snippet: m.text.slice(0, 80),
      },
      messages: [
        {
          meta: {
            id: m.messageId,
            folderId,
            date,
            subject: m.subject,
            from: [m.from],
            to: [me],
            cc: [],
            flags: { seen: false, answered: false, flagged: false, draft: false, forwarded: false },
            hasAttachments: false,
            // As the server: the message's structure shows a `text/calendar` part.
            hasInvitation: true,
            snippet: m.text.slice(0, 80),
            size: 1200,
          },
          body: { messageId: m.messageId, text: m.text, hasHtml: false, attachments: [] },
        },
      ],
    };
  });
}

/** Fictional mail for `FAKE_MAILBOX`. Bodies are text; one message is HTML only. */
function fakeMailbox(email: string, withDrafts = true, withNotes = false): FakeMailbox {
  const sender = { name: "Test Sender", address: "sender@example.test" };
  const me = { name: FAKE_MAILBOX.name, address: email };
  const flags = (seen: boolean, flagged = false) => ({
    seen,
    answered: false,
    flagged,
    draft: false,
    forwarded: false,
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
  const csv = new TextEncoder().encode("Quarter,Revenue\nQ1,120\nQ2,135\nQ3,150\nQ4,170\n");
  return {
    account: { id: "a1", email, displayName: FAKE_MAILBOX.name },
    folders: [
      folder("f1", "INBOX", "inbox"),
      folder("f2", "Sent", "sent"),
      folder("f3", "Archive", "archive"),
      folder("f4", "Trash", "trash"),
      folder("f5", "Junk", "junk"),
      ...(withDrafts ? [folder("f6", "Drafts", "drafts")] : []),
      // A plain folder with no special use: the only kind besides Drafts that can be
      // chosen for drafts (`FakeServer.plainFolder`).
      ...(withNotes ? [folder("f9", "Notes", null)] : []),
    ],
    synced: false,
    sends: new Map(),
    drafts: new Map(),
    draftsFolderId: null,
    draftIds: new Set(),
    bigSaves: new Map(),
    draftRequests: [],
    files: new Map([["m3/0", csv]]),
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
            body: {
              messageId: "m2",
              text: null,
              hasHtml: true,
              html: { status: "ready", remoteImagesBlocked: 3, imagesRemoved: 1 },
              attachments: [],
            },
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
              // Shown as text with a notice.
              html: { status: "too_complex", remoteImagesBlocked: 0, imagesRemoved: 0 },
              attachments: [
                {
                  index: 0,
                  filename: "numbers.csv",
                  contentType: "text/csv",
                  size: csv.length,
                  inline: false,
                  forwardable: true,
                },
                // Above the download limit: the server answers 413.
                {
                  index: 1,
                  filename: "all-quarters.zip",
                  contentType: "application/zip",
                  size: 60 * MIB,
                  inline: false,
                  forwardable: true,
                },
                // A name disguised with a right-to-left override (it would show as
                // "invoiceexe.pdf"): shown, labelled and saved as "invoice_fdp.exe".
                {
                  index: 2,
                  filename: "invoice‮fdp.exe",
                  contentType: "application/octet-stream",
                  size: 3,
                  inline: false,
                  forwardable: true,
                },
              ],
            },
          },
        ],
      },
    ],
  };
}
