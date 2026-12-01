/**
 * Administration · People and Devices, and linking a desktop app
 * (design/mockups/people-and-devices.html). The wire shapes of `/admin/people*`,
 * `/admin/devices*`, `/account/devices` and the browser side of `/device-links/*`.
 */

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
  | "two_step.reset";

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

export interface PeopleClient {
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
