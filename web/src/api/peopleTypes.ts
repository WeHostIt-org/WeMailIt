/**
 * Administration · People and Devices, and linking a desktop app
 * (design/mockups/people-and-devices.html). The wire shapes of `/admin/people*`,
 * `/admin/devices*`, `/account/devices` and the browser side of `/device-links/*`.
 */

import type { SsoMailState } from "./types.ts";

/** Where the Mailcow connection stands. `key_refused`: Mailcow refuses the saved API key. */
export type MailcowState =
  "not_set_up" | "read_only" | "changes_allowed" | "not_answering" | "key_refused";

export interface MailcowStatus {
  state: MailcowState;
  /** When Mailcow was last asked (Unix seconds), if ever. */
  checkedAt: number | null;
  /** Whether Block Person can also block sign-in in Mailcow. */
  canBlock: boolean;
}

export type SignInMethod = "wemailit_password" | "mail_account" | "single_sign_on";

/** The Mailcow Mailbox column. */
export type MailboxState =
  | "linked"
  | "not_linked"
  | "no_such_mailbox"
  | "sign_in_blocked"
  | "turned_off"
  | "block_failed"
  | "allow_failed"
  | "unknown";

export interface PersonSummary {
  id: string;
  name: string;
  email: string;
  role: "administrator" | "user";
  signsInWith: SignInMethod[];
  /** They have a passkey that signs in (the Passkey tag; second-step keys do not count). */
  passkey: boolean;
  twoStepEnabled: boolean;
  mailbox: MailboxState;
  devices: number;
  lastActiveAt: number | null;
  status: "active" | "blocked";
}

export interface OrphanMailbox {
  address: string;
  name: string;
  createdAt: number | null;
}

export interface MailcowSync {
  readAt: number;
  mailboxes: number;
  withoutAccount: OrphanMailbox[];
}

export interface PeoplePage {
  mailcow: MailcowStatus;
  people: PersonSummary[];
  /** Null when Mailcow cannot be read. */
  sync: MailcowSync | null;
  /** The signed-in administrator's id. */
  you: string;
}

export type MailcowFailure =
  | "not_set_up"
  | "read_only"
  | "not_answering"
  | "unreachable"
  | "refused"
  | "key_refused"
  | "no_such_mailbox"
  | "turned_off"
  /** Another Mailcow change for the person was still running: nothing was sent. */
  | "busy"
  /** Confirm It Is You for Mailcow was needed: nothing was sent. */
  | "confirm_required";

export interface PersonSession {
  label: string;
  method: "local_accounts" | "mailbox_login" | "single_sign_on" | "recovery";
  lastSeenAt: number;
}

/** The audit actions a person's Recent Activity shows (the server's names). */
export type ActivityAction =
  | "person.added"
  | "person.blocked"
  | "person.unblocked"
  | "person.mailcow_blocked"
  | "person.mailcow_block_failed"
  | "person.mailcow_block_unknown"
  | "person.mailcow_allowed"
  | "person.mailcow_allow_failed"
  | "person.mailcow_allow_unknown"
  | "person.mailcow_block_asked"
  | "person.mailcow_allow_asked"
  | "device.linked"
  | "device.signed_in_again"
  | "device.link_approved"
  | "device.link_cancelled"
  | "device.link_wrong_code"
  | "device.link_cancelled_wrong_codes"
  | "device.locked"
  | "device.unlocked"
  | "device.unlinked"
  | "device.unlink_delivered"
  | "device.checked_in_after_lock"
  | "auth.signed_in"
  | "two_step.turned_on"
  | "two_step.turned_off"
  | "two_step.reset"
  | "account.password_link_made"
  | "account.password_link_withdrawn"
  | "account.password_set_by_link";

export interface PersonActivity {
  at: number;
  /** Who did it: an address, or `system`. */
  actor: string;
  action: ActivityAction;
  /** `by_them`: the panel's person did it; `to_them`: it was done to them. */
  role: "by_them" | "to_them";
  /** With `by_them`, the other person it was done to; otherwise null. */
  target: string | null;
}

export type DeviceStatus =
  | "active"
  | "not_seen"
  | "lock_pending"
  | "locked"
  | "person_blocked"
  | "sign_in_required"
  | "unlink_pending";

export interface DeviceView {
  id: string;
  name: string;
  platform: string;
  appVersion: string;
  linkedAt: number;
  lastCheckInAt: number | null;
  /** How many mail accounts the app has (never which). */
  mailAccounts: number;
  status: DeviceStatus;
  person: { id: string; name: string; email: string; blocked: boolean };
}

export interface PersonDetail {
  person: PersonSummary;
  isYou: boolean;
  mailPasswordSaved: boolean;
  blockedAt: number | null;
  blockedBy: string | null;
  /** `block_pending` / `allow_pending`: asked, and whether Mailcow did it is not known. */
  mailcowSignIn:
    "unchanged" | "blocked" | "block_failed" | "allow_failed" | "block_pending" | "allow_pending";
  mailcowFailure: MailcowFailure | null;
  mailcowChangedAt: number | null;
  sessions: PersonSession[];
  devices: DeviceView[];
  activity: PersonActivity[];
  /** Why Block Person is greyed (yourself), or null. */
  blockRefusal: string | null;
}

export interface PersonPanel {
  mailcow: MailcowStatus;
  detail: PersonDetail;
}

export interface BlockOutcome {
  signedInBlocked: boolean;
  sessionsEnded: number;
  devicesLocked: number;
  mailPasswordsDeleted: number;
  /**
   * `unknown`: Mailcow did not answer in time; it may have done it.
   * `running`: still asking Mailcow when the answer was sent; the outcome is
   * recorded when Mailcow answers (the panel shows it on the next load).
   */
  mailcow: "not_asked" | "done" | "failed" | "unknown" | "running";
  mailcowFailure: MailcowFailure | null;
}

export interface DevicesPage {
  devices: DeviceView[];
  checkInSeconds: number;
  offlineLimitSeconds: number;
}

export interface OwnDevice {
  id: string;
  name: string;
  platform: string;
  appVersion: string;
  linkedAt: number;
  lastCheckInAt: number | null;
  status: DeviceStatus;
}

export interface LinkRequest {
  requestId: string;
  kind: "link" | "sign_in";
  deviceName: string;
  platform: string;
  appVersion: string;
  expiresAt: number;
  state: "waiting" | "approved" | "denied" | "linked" | "expired";
}

/** An action that may need Confirm It Is You first; `refused` carries the server's reason. */
export type PeopleResult<T> =
  | ({ kind: "ok" } & T)
  | { kind: "confirmRequired" }
  | { kind: "refused"; message: string }
  | { kind: "notFound" };

export type LinkRequestResult =
  | { kind: "ok"; request: LinkRequest }
  /** The typed code is not the app's (422 `wrong_code`), or not a code at all. */
  | { kind: "wrongCode"; message: string }
  | { kind: "refused"; message: string }
  | { kind: "notFound" };

/** One of your shown mailboxes (Settings → Mail Accounts). */
export interface LinkedMailbox {
  accountId: string;
  email: string;
  /** The mailbox with your WeMailIt address. */
  main: boolean;
  passwordSaved: boolean;
  linkedAt: number | null;
  /** Connected through single sign-on: see `ssoMailbox()` instead. */
  singleSignOn: boolean;
}

/** GET /account/mailbox. */
export interface MailboxLink {
  address: string;
  administrator: boolean;
  /** The administrator's Mail Server (read-only), or null when none is set up. */
  mailServer: { host: string; port: number } | null;
  /** Only these domains can be linked; empty: any. */
  allowedDomains: string[];
  /** This session was signed in with the WeMailIt password. */
  canLink: boolean;
  mailboxes: LinkedMailbox[];
  /** The mailboxes you linked as an administrator with Link To Me. */
  administratorMailboxes: {
    accountId: string;
    email: string;
    /** Whose mailbox it is; null: a shared one. */
    personName: string | null;
    linkedAt: number;
    /** false: its app password no longer works. */
    passwordSaved: boolean;
  }[];
  /** Administrators who can open your own mailbox. */
  openedBy: { administrator: string; email: string; linkedAt: number }[];
}

/** The answers of Link Mailbox and Replace Password. */
export type MailboxLinkResult =
  | { kind: "ok"; mailbox: LinkedMailbox | null; shownAgain: boolean }
  /** 422 `mail_authentication_failed`. */
  | { kind: "wrongPassword"; message: string }
  /** 502/504: the mail server could not be reached. */
  | { kind: "unreachable"; message: string }
  /** 422 `validation_failed`: the field and its message. */
  | { kind: "invalid"; field: "email" | "password"; message: string }
  /** 403 `confirm_required`: Confirm It Is You first (Link Mailbox). */
  | { kind: "confirmRequired" }
  /** 403, 409 or 429: the server's reason. */
  | { kind: "refused"; message: string }
  | { kind: "notFound" };

/** Confirm It Is You for adding a way in: the WeMailIt password, and the code when
 * two-step verification is on (a recovery code works too). */
export interface SsoLinkProof {
  password: string;
  code?: string;
}

/** The answers of POST /account/sso/{id}/link. */
export type SsoLinkResult =
  | { kind: "ok"; url: string }
  /** 422: a missing or wrong password or code, with its message. */
  | { kind: "invalid"; field: "password" | "code"; message: string }
  /** 403, 409 or 429: the server's reason. */
  | { kind: "refused"; message: string }
  | { kind: "notFound" };

/** One provider on Settings → Sign-In Methods. */
export interface OwnSsoProvider {
  id: string;
  name: string;
  linked: boolean;
  linkedAt: number | null;
  lastUsedAt: number | null;
}

/** GET /account/sign-in-methods. */
export interface OwnSignInMethods {
  address: string;
  administrator: boolean;
  hasPassword: boolean;
  passwordSignInOn: boolean;
  mailboxLoginOn: boolean;
  linkedMailbox: string | null;
  ssoOn: boolean;
  administratorsMayUseSso: boolean;
  canLink: boolean;
  providers: OwnSsoProvider[];
}

/** Wire: `SsoMailView`: your mailbox when you sign in with single sign-on. */
export interface OwnSsoMailbox {
  state: SsoMailState;
  address: string;
  providerName: string | null;
  connectedAt: number | null;
  disconnectedAt: number | null;
  disconnectedByYou: boolean;
  /** Connect Mailbox and Connect Again work. */
  canConnect: boolean;
}

export interface PeopleClient {
  /** GET /account/single-sign-on-mailbox: `none` without single sign-on. */
  ssoMailbox(): Promise<OwnSsoMailbox>;
  /** POST …/check: looks in Mailcow, and connects when the provider is set to. */
  checkSsoMailbox(): Promise<OwnSsoMailbox>;
  /** POST …/connect: Connect Mailbox and Connect Again. */
  connectSsoMailbox(): Promise<OwnSsoMailbox>;
  /** POST …/disconnect. */
  disconnectSsoMailbox(): Promise<OwnSsoMailbox>;
  /** GET /account/mailbox. */
  mailbox(): Promise<MailboxLink>;
  /** POST /account/mailbox: Link Your Mailbox. */
  linkMailbox(email: string, password: string): Promise<MailboxLinkResult>;
  /** PUT /account/mailbox/{id}/password: Replace Password. */
  replaceMailboxPassword(accountId: string, password: string): Promise<MailboxLinkResult>;
  /** POST /account/mailbox/{id}/unlink. */
  unlinkMailbox(accountId: string): Promise<PeopleResult<object>>;
  /** GET /account/sign-in-methods. */
  signInMethods(): Promise<OwnSignInMethods>;
  /** POST /account/sso/{id}/link, with Confirm It Is You: where the browser goes next. */
  linkSso(providerId: string, proof: SsoLinkProof): Promise<SsoLinkResult>;
  /** POST /account/sso/{id}/unlink. */
  unlinkSso(providerId: string): Promise<PeopleResult<object>>;
  /** GET /admin/people. */
  people(): Promise<PeoplePage>;
  /** GET /admin/people/{id}. */
  person(id: string): Promise<PeopleResult<{ panel: PersonPanel }>>;
  /** POST /admin/people: Add Person from a Mailcow mailbox. */
  addPerson(email: string, name: string): Promise<PeopleResult<{ panel: PersonPanel }>>;
  /** POST /admin/people/{id}/block. */
  block(
    id: string,
    blockSignIn: boolean,
    blockMailcow: boolean,
  ): Promise<PeopleResult<{ outcome: BlockOutcome; panel: PersonPanel }>>;
  /** POST /admin/people/{id}/unblock. */
  unblock(id: string): Promise<PeopleResult<{ panel: PersonPanel }>>;
  /** POST /admin/people/{id}/mailcow/block (Try Again). */
  mailcowBlock(id: string): Promise<PeopleResult<{ outcome: BlockOutcome; panel: PersonPanel }>>;
  /** POST /admin/people/{id}/mailcow/allow. */
  mailcowAllow(id: string): Promise<PeopleResult<{ outcome: BlockOutcome; panel: PersonPanel }>>;
  /** GET /admin/devices. */
  devices(): Promise<DevicesPage>;
  /** POST /admin/devices/{id}/lock | unlock | unlink. */
  deviceAction(
    id: string,
    action: "lock" | "unlock" | "unlink",
  ): Promise<PeopleResult<{ page: DevicesPage }>>;
  /** GET /account/devices: your own linked desktop apps. */
  ownDevices(): Promise<OwnDevice[]>;
  /** GET /device-links/{id}. */
  linkRequest(id: string): Promise<LinkRequestResult>;
  /** POST /device-links/{id}/approve with the code the person typed from their app. */
  approveLink(id: string, code: string): Promise<LinkRequestResult>;
  /** POST /device-links/{id}/deny. */
  denyLink(id: string): Promise<LinkRequestResult>;
}
