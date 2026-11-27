/** The composing state shared through the mail window; see `ComposeContext.tsx`. */

import { createContext, useContext } from "react";

import type { DraftsFolderRequestWire, MailClient, MailLimits } from "../api/types.ts";
import type { Account, Conversation } from "../mail/model.ts";
import type { Draft, DraftKey, DraftServer, Notice } from "./composeState.ts";
import type { PeopleBook } from "./peopleBook.ts";
import type { ReplyMode } from "./replyDefaults.ts";

export interface ComposeServices {
  client: MailClient;
  people: PeopleBook;
  /**
   * The server's limits, asked once and shared with the mail source
   * (`api/sharedLimits.ts`); a failed request is asked again on the next call.
   */
  limits: () => Promise<MailLimits>;
  /** Reloads the lists after a send, through the normal data paths. */
  onSent: () => void;
}

export type LimitsState =
  | { status: "loading" }
  | { status: "ready"; limits: MailLimits }
  | { status: "error"; message: string };

export interface ComposeApi {
  available: boolean;
  accounts: Account[];
  client: MailClient | null;
  people: PeopleBook | null;
  limits: LimitsState;
  reloadLimits: () => void;
  drafts: ReadonlyMap<DraftKey, Draft>;
  /** The New Message composer is shown in the reading pane. */
  newOpen: boolean;
  /** The draft open in the pop-out window. */
  popped: DraftKey | null;
  notice: Notice | null;
  /** Bumped to show an account's Sent folder. */
  sentFolder: { accountId: string; n: number } | null;
  mine: (address: string) => boolean;
  openNew: () => void;
  /**
   * New Message to this address (the sender card, the Contacts window). An open New
   * Message keeps its draft and gets the address added to To.
   */
  openNewTo: (to: { name?: string; address: string }) => void;
  openReply: (conversation: Conversation, mode: ReplyMode) => void;
  update: (key: DraftKey, change: (draft: Draft) => Draft) => void;
  /** Removes the draft (after Discard, Close or a send). */
  close: (key: DraftKey) => void;
  /** Hides the New Message composer, keeping its draft. */
  hideNew: () => void;
  setPopped: (key: DraftKey | null) => void;
  /** A send went out: removes the draft, shows the result, follows a pending Sent copy. */
  sent: (key: DraftKey, notice: Notice) => void;
  dismissNotice: () => void;
  openSentFolder: (accountId: string) => void;
  // ---------------------------------------------------- drafts saved on the server
  /** The client saves drafts to the server (else they stay in this tab). */
  savesDrafts: boolean;
  /** Ctrl+S, Try Again, From changed: saves now (`announce`: say "Saved To Drafts"). */
  saveDraft: (key: DraftKey, announce?: boolean) => void;
  /** Save Draft on close: saves, then closes; a failed save keeps the composer open. */
  saveAndClose: (key: DraftKey) => void;
  /** Discard: moves the saved draft to Trash (saving it first), with Undo. */
  discardDraft: (key: DraftKey) => void;
  /** Settles when the running save is done; the draft's server state then. */
  whenSaved: (key: DraftKey) => Promise<DraftServer | null>;
  /**
   * Edit Draft: opens a saved draft in the New Message composer. `toast` (a phone, which
   * has no preview to say it in): what it came to is said in a note, and a draft open
   * already is shown full screen.
   */
  openDraft: (
    messageId: string,
    folderId: string,
    opts?: { toast?: boolean },
  ) => Promise<OpenDraftResult>;
  /** Go To It: shows the New Message composer again. */
  showNew: () => void;
  /** Go To It for a draft already open: brings the composer holding it forward. */
  goToDraft: (key: DraftKey, opts?: { phone?: boolean }) => void;
  /** Bumped when Go To It asks for a reply composer (a phone shows it full screen). */
  focusDraft: { key: DraftKey; n: number } | null;
  /** Create Drafts Folder or Choose A Folder; then the account's drafts are saved. */
  setDraftsFolder: (accountId: string, request: DraftsFolderRequestWire) => Promise<void>;
  /** The note after a save on close, a discard and its Undo. */
  draftToast: DraftToast | null;
  dismissDraftToast: () => void;
  /**
   * Bumped to show an account's Drafts folder (Open Drafts); `folderId` when known;
   * `messageId`: the draft to show in it (Open The Other Copy).
   */
  draftsFolder: {
    accountId: string;
    folderId: string | null;
    messageId: string | null;
    n: number;
  } | null;
  openDraftsFolder: (
    accountId: string,
    folderId?: string | null,
    messageId?: string | null,
  ) => void;
  /**
   * Each account's Drafts folder as far as known (saves, the folder question, a lookup):
   * a chosen folder has no Drafts role, so the folder's own states need this.
   */
  draftsFolderIds: ReadonlyMap<string, string>;
  /** Asks the server once which folder is the account's Drafts folder. */
  lookUpDraftsFolder: (accountId: string) => void;
  /** A folder's name as the folder list shows it; null when not known. */
  folderName: (folderId: string | null) => string | null;
  /** What the last Edit Draft came to, when it did not open (shown in the preview). */
  openNote: OpenDraftNote | null;
  dismissOpenNote: () => void;
}

export interface OpenDraftNote {
  messageId: string;
  result: Exclude<OpenDraftResult, { kind: "opened" }>;
}

/** What Edit Draft came to. */
export type OpenDraftResult =
  | { kind: "opened" }
  /** The draft is open in a composer already (Go To It): `key` holds it. */
  | { kind: "already"; key: DraftKey }
  /** Another new message is being written. */
  | { kind: "busy" }
  | { kind: "error"; message: string };

/**
 * What the composers ask before the window closes or the person signs out: there are
 * drafts with changes not in Drafts yet. `save` saves them now and gives the subjects of
 * those that could not be saved (an empty list: everything is in Drafts).
 */
export interface ComposeLeave {
  save: () => Promise<string[]>;
}

/** The note under the reading pane after closing or discarding a draft. */
export type DraftToast = { n: number } & (
  | { kind: "saved"; subject: string; accountId: string; folderId: string | null }
  /** Save Draft while offline: kept on this device until the connection is back. */
  | { kind: "kept" }
  /** A saved draft moved to Trash. */
  | { kind: "trashed"; undo: (() => void) | null }
  /** A draft that never reached the server, discarded; Undo puts the text back. */
  | { kind: "discarded"; undo: () => void }
  | { kind: "restored" }
  | { kind: "failed"; text: string }
);

/**
 * The New Message composer's React key: a draft opened from Drafts gets a fresh composer
 * (its fields, editor and focus), never the state of the one before.
 */
export function newComposerKey(api: Pick<ComposeApi, "drafts">): string {
  const draft = api.drafts.get("new");
  return draft ? `new:${draft.uid}` : "new";
}

const noop = () => undefined;

export const UNAVAILABLE: ComposeApi = {
  available: false,
  accounts: [],
  client: null,
  people: null,
  limits: { status: "loading" },
  reloadLimits: noop,
  drafts: new Map(),
  newOpen: false,
  popped: null,
  notice: null,
  sentFolder: null,
  mine: () => false,
  openNew: noop,
  openNewTo: noop,
  openReply: noop,
  update: noop,
  close: noop,
  hideNew: noop,
  setPopped: noop,
  sent: noop,
  dismissNotice: noop,
  openSentFolder: noop,
  savesDrafts: false,
  saveDraft: noop,
  saveAndClose: noop,
  discardDraft: noop,
  whenSaved: () => Promise.resolve(null),
  openDraft: () => Promise.resolve({ kind: "error", message: "Composing is not available." }),
  showNew: noop,
  goToDraft: noop,
  focusDraft: null,
  setDraftsFolder: () => Promise.resolve(),
  draftToast: null,
  dismissDraftToast: noop,
  draftsFolder: null,
  openDraftsFolder: noop,
  draftsFolderIds: new Map(),
  lookUpDraftsFolder: noop,
  folderName: () => null,
  openNote: null,
  dismissOpenNote: noop,
};

export const ComposeContext = createContext<ComposeApi>(UNAVAILABLE);

export function useCompose(): ComposeApi {
  return useContext(ComposeContext);
}
