/**
 * Shared mailboxes (design/mockups/add-another-mailbox.html): an administrator picks who may
 * open a mailbox that is nobody's own (`/admin/shared-mailboxes`), and those people add it
 * themselves without its password (`/account/shared-mailboxes`). The calls are part of
 * `MailcowClient`; no password or app password is ever sent back.
 */

/** Wire: `PickedPersonView`. */
export interface PickedPerson {
  id: string;
  name: string;
  email: string;
  /** They added it to their mail. */
  added: boolean;
  /** They are blocked, so they cannot open it now. */
  blocked: boolean;
}

/** Wire: `SharedMailboxView`. */
export interface SharedMailbox {
  address: string;
  sharedAt: number;
  /** Whose own mailbox it has become since: nobody new can add it. */
  /** Shared on another Mailcow than the connected one: nobody can add it. */
  otherMailcow: boolean;
  nowBelongsTo: string | null;
  people: PickedPerson[];
}

/** Wire: `SharedMailboxesResponse`. */
export interface SharedMailboxes {
  mailboxes: SharedMailbox[];
  /** Everyone who can be picked. */
  choices: { id: string; name: string; email: string }[];
}

/** Wire: `GivenMailboxView`: given to you, not added yet. */
export interface GivenMailbox {
  address: string;
  /** Names of the others who added it. */
  others: string[];
}

/** Wire: `AddedMailboxView`. */
export interface AddedMailbox {
  accountId: string;
  address: string;
  addedAt: number;
  /** False: the mail server no longer accepts its app password. */
  connected: boolean;
  others: string[];
}

/** Wire: `OwnSharedMailboxesResponse`. */
export interface OwnSharedMailboxes {
  available: GivenMailbox[];
  added: AddedMailbox[];
  /** Who else can open your own mailbox: it was a shared one before it was yours. */
  ownSharedWith: { name: string; addedAt: number }[];
}
