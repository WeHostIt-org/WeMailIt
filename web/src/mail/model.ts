/**
 * Mail domain model used by the UI.
 *
 * These types describe what the interface shows, independent of where the data comes
 * from: built-in sample data (`sampleSource.ts`) or the WeMailIt server's mail routes
 * (`serverSource.ts`).
 *
 * Dates are `Date` objects; sizes are bytes.
 */

import type {
  OpenedServerHitWire,
  OpenServerHitParamsWire,
  SavedSearchListWire,
  SavedSearchQueryWire,
  SavedSearchWire,
  SearchParamsWire,
  ServerSearchParamsWire,
  ServerSearchWire,
} from "../api/types.ts";

/** Saved searches and Search On The Mail Server, as the sources hand them over. */
export type {
  OpenedServerHitWire,
  OpenServerHitParamsWire,
  SavedSearchListWire,
  SavedSearchQueryWire,
  SavedSearchWire,
  ServerSearchParamsWire,
  ServerSearchWire,
};

/** Identity colour slot for an account (maps to `--color-account-N`). */
export type AccountColor = 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12;

const ACCOUNT_COLORS: readonly AccountColor[] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];

/** The colour of the account at `index` in the list: all different up to twelve accounts. */
export function accountColorAt(index: number): AccountColor {
  return ACCOUNT_COLORS[index % ACCOUNT_COLORS.length] ?? 1;
}

/** Tag colour (maps to `--tag-<color>-bg/fg`). */
export type TagColor = "cyan" | "green" | "blue" | "amber" | "pink" | "grey";

/** Avatar colour slot (maps to `--avatar-N-bg/fg`); 6 is neutral. */
export type AvatarColor = 1 | 2 | 3 | 4 | 5 | 6;

export type ServerKind = "mailcow" | "imap";

export interface Account {
  id: string;
  /** Display name of the account owner. */
  name: string;
  address: string;
  serverKind: ServerKind;
  color: AccountColor;
}

export type FolderRole = "inbox" | "drafts" | "sent" | "archive" | "junk" | "trash" | "custom";

export interface Folder {
  id: string;
  accountId: string;
  name: string;
  role: FolderRole;
  /** Parent folder for nested folders, if any. */
  parentId?: string;
  /**
   * A folder only for folders (IMAP `\Noselect`): shown greyed so the folders inside it
   * read right, never opened or moved to.
   */
  cannotHoldMail?: boolean;
  /** Messages in the folder, as reported by the server. */
  totalCount: number;
  unreadCount: number;
}

export interface Tag {
  id: string;
  name: string;
  color: TagColor;
  /** Conversations carrying this tag. */
  conversationCount: number;
  /**
   * Its IMAP keyword on the mail (tags.html D2), fixed when the tag was made; the server's
   * tags only. Messages whose keywords hold it (no case) carry the tag.
   */
  keyword?: string;
}

/** Messages a Mailcow server's spam filter is holding for an account. */
export interface Quarantine {
  accountId: string;
  heldCount: number;
}

export interface Person {
  name: string;
  address: string;
  avatarColor: AvatarColor;
}

export interface Attachment {
  id: string;
  fileName: string;
  mimeType: string;
  sizeBytes: number;
}

export interface Message {
  id: string;
  conversationId: string;
  from: Person;
  to: Person[];
  cc: Person[];
  date: Date;
  unread: boolean;
  /**
   * Plain-text body. Blank lines separate paragraphs; lines starting "- " form lists.
   * null: not loaded with the conversation; the reading pane asks `MailSource.getBody`.
   */
  bodyText: string | null;
  /** Start of the text, shown while the message is collapsed and its body not loaded. */
  snippet?: string;
  /** Plain-text signature, shown muted under the body. */
  signature?: string;
  attachments: Attachment[];
  /**
   * Calendar round three: the message carries an invitation (a calendar part), as the
   * server says. Undefined: not known (sample data, older servers): the reader asks anyway
   * and shows nothing when that fails.
   */
  hasInvitation?: boolean;
  /** Replied to (`\Answered`), by WeMailIt after a reply or by another mail program. */
  answered?: boolean;
  /** Forwarded (the `$Forwarded` keyword). */
  forwarded?: boolean;
}

/**
 * How a message's HTML part can be shown. The HTML itself never reaches the app: the
 * server sanitises it into a document that only a sandboxed frame loads.
 */
export interface MessageHtml {
  /**
   * `ready`: the sanitised document can be shown. Otherwise the text is shown with a
   * notice saying why.
   */
  status: "ready" | "too_large" | "too_complex" | "timed_out" | "unsafe" | "busy";
  /** The frame document's address; null when the source cannot serve one (the fake API). */
  src: string | null;
  /** Remote images not loaded (blocked until Load Images). */
  remoteImagesBlocked: number;
  /** Other images left out (missing, unsupported or too large). */
  imagesRemoved: number;
}

/** Why remote images could not be loaded (Load Images). */
export type PictureFailure =
  "not_found" | "not_picture" | "too_large" | "timed_out" | "unreachable" | "limited";

/**
 * What Load Images did for one message: counts of images (one address used twice counts
 * twice), why some failed, and the frame document with the loaded ones.
 */
/** Who fetches remote images, so whose address the sender sees. */
export type ImagesFetchedBy = "server" | "app";

export interface RemoteImages {
  total: number;
  loaded: number;
  failed: number;
  /** Past the first 50 picture addresses: never fetched, still blocked. */
  leftOut: number;
  /** Why images failed, each reason once. */
  reasons: PictureFailure[];
  /** Whether any remote site was asked (the sender may know the message was opened). */
  asked: boolean;
  /** The frame document with the loaded images; null when the source cannot serve one. */
  src: string | null;
}

/**
 * A message body loaded on its own: plain text, and how its HTML can be shown (only in a
 * sandboxed frame, never in the app's page).
 */
export interface MessageBody {
  /** null: the message has no text. This is also what Reply and Forward quote. */
  text: string | null;
  /** The message also (or only) has an HTML part. */
  hasHtml: boolean;
  /** How the HTML part can be shown; null without one. */
  html: MessageHtml | null;
  attachments: Attachment[];
  /**
   * The pictures its text shows (by `cid:`), which a forward offers as files (decision
   * 17). Not listed with the files when reading.
   */
  pictureFiles?: Attachment[];
}

/** A thread as shown in the message list (no message bodies). */
export interface Conversation {
  id: string;
  accountId: string;
  folderId: string;
  subject: string;
  /** People in the thread other than the mailbox owner, most relevant first. */
  participants: Person[];
  /** Date of the newest message. */
  lastDate: Date;
  snippet: string;
  messageCount: number;
  unread: boolean;
  flagged: boolean;
  hasAttachments: boolean;
  /** A message in it was replied to (by WeMailIt or another mail program). */
  answered?: boolean;
  /** A message in it was forwarded. */
  forwarded?: boolean;
  tagIds: string[];
  /**
   * A row of the Drafts folder: the newest draft, to open in the composer. Its row shows
   * the recipients (`to`) with a Draft tag instead of the sender.
   */
  draft?: DraftEntry;
  /** Search results only: how many of its messages match ("2 of 5 match", D12). */
  matchedMessages?: number;
  /** Search results only: how many folders it is in ("+1 folder", D14). */
  folderCount?: number;
  /**
   * Search On The Mail Server only (D22): found on the mail server, not downloaded yet; it
   * cannot be opened until the next sync stores it.
   */
  onServer?: boolean;
}

/** A saved draft as the Drafts folder lists it. */
export interface DraftEntry {
  messageId: string;
  /** Its first recipients (at most five). */
  to: Person[];
  /**
   * It was sent already (drafts.html, view 7): `kept_here` the copy in Sent failed, so the
   * draft stays as the person's copy; `removing` it leaves Drafts at the next sync;
   * `in_sent` Save To Sent put it in Sent, but the draft stays (it changed elsewhere), never
   * removed by itself: the person discards it when it is no longer needed.
   */
  sent?: "kept_here" | "removing" | "in_sent";
  /**
   * With `kept_here`: the message as it was sent is kept, so Save To Sent can put it in
   * Sent (drafts round two).
   */
  sentCopyMissing?: boolean;
}

export interface Contact {
  name: string;
  address: string;
  avatarColor: AvatarColor;
  role?: string;
  phone?: string;
  /** IANA time zone, used to show the contact's local time. */
  timeZone?: string;
  groups: string[];
}

export interface AgendaItem {
  id: string;
  title: string;
  start: Date;
  end: Date;
  location?: string;
  accountId: string;
}

/** Connection state as the status bar shows it. */
export interface SourceStatus {
  /**
   * "sample": no server is involved, everything shown is built-in sample data.
   * "server": mail stored by the WeMailIt server, which syncs it with the mail server.
   */
  state: "sample" | "connected" | "offline" | "server";
  server: string;
  serverKind: ServerKind;
  protocolDetail: string;
  /** Empty when not known. */
  tls: string;
  lastSync: Date | null;
  storageUsedBytes: number;
  /** 0 when not known; storage is then not shown. */
  storageQuotaBytes: number;
}

/** Everything the folder pane and chrome need, loaded once. */
export interface MailboxOverview {
  /** The mailbox owner, shown as the account avatar. */
  owner: Person;
  accounts: Account[];
  folders: Folder[];
  tags: Tag[];
  quarantine: Quarantine[];
  flaggedCount: number;
  status: SourceStatus;
}

/** What the message list is showing. */
export type MailboxView =
  | { kind: "unified-inbox" }
  | { kind: "flagged" }
  | { kind: "folder"; folderId: string }
  | { kind: "tag"; tagId: string }
  | { kind: "quarantine"; accountId: string }
  // Send Later and Snooze (send-later-snooze.html D5, D21): across every account.
  | { kind: "scheduled" }
  | { kind: "snoozed" };

export type ListFilter = "all" | "unread" | "flagged" | "attachments";
export type ListSort = "newest" | "oldest";

export interface ConversationQuery {
  view: MailboxView;
  filter: ListFilter;
  sort: ListSort;
}

/** A search of the mail, from the search box. */
export interface SearchQuery {
  /** What the person typed: plain words (shortcuts already read into `filters`). */
  text: string;
  /**
   * Search only this folder. Without one, every folder except Junk and Trash is searched;
   * those are searched only from inside them.
   */
  folderId?: string;
  /** Search only this account (the scope This Account, D1). */
  accountId?: string;
  filter: ListFilter;
  sort: ListSort;
  /**
   * The filters of design/mockups/search.html (D7): fields of the request, applied by the
   * source over every match. Absent: none.
   */
  params?: Omit<SearchParamsWire, "offset" | "limit">;
  /** Pages of `SEARCH_PAGE_SIZE` wanted (Show 100 More, D17): 1 to 10. Default 1. */
  pages?: number;
}

/** How fresh one searched account's copy is (D19, D20). */
export interface SearchedAccount {
  accountId: string;
  /** Folders searched. */
  folders: number;
  /** Of those, never synced: a first sync still running. */
  unsyncedFolders: number;
  /** The oldest last sync of the searched folders. */
  syncedUpTo: Date | null;
  /** The newest last sync. */
  lastSynced: Date | null;
  /** `connected`, `password_needed`, `cannot_connect`, or null when unknown. */
  syncState: string | null;
  /** Messages stored in the searched folders (0 from older servers). */
  storedMessages?: number;
  /** About how many the mail server holds there; null while unknown (D20). */
  serverMessages?: number | null;
}

/** What a search found. */
export interface SearchResults {
  /** The matching conversations, filtered and sorted as asked. */
  conversations: Conversation[];
  /**
   * Every matching conversation before the filter. More than `returned` when the source
   * returns only the newest ones (the server: `SEARCH_PAGE_SIZE`).
   */
  total: number;
  /** How many the source returned before the filter. */
  returned: number;
  /** Each searched account's copy (absent: not known). */
  accounts?: SearchedAccount[];
}

export function sameView(a: MailboxView, b: MailboxView): boolean {
  switch (a.kind) {
    case "unified-inbox":
    case "flagged":
    case "scheduled":
    case "snoozed":
      return b.kind === a.kind;
    case "folder":
      return b.kind === "folder" && b.folderId === a.folderId;
    case "tag":
      return b.kind === "tag" && b.tagId === a.tagId;
    case "quarantine":
      return b.kind === "quarantine" && b.accountId === a.accountId;
  }
}

/** The conversations a mail action works on: their messages in one folder only. */
export interface ConversationSelection {
  folderId: string;
  conversationIds: string[];
  /**
   * Undo: these messages of the folder only, by their ids (the ids a move reported, or the
   * messages a flag change changed). `conversationIds` then only name their rows.
   */
  messageIds?: string[];
}

/** What a mail action did to one message, for Undo. */
export interface MessageResult {
  messageId: string;
  /** Changed (moved, or its flags set). */
  done: boolean;
  /** After a move: the message's id in the folder it went to, when the server said it. */
  movedTo?: string;
  /** After a flag change: read before it, when the server said it (older servers do not). */
  wasSeen?: boolean;
  /** After a flag change: flagged before it, when the server said it. */
  wasFlagged?: boolean;
  /** After a tag change: whether it had the tag before it, when the server said it. */
  wasTagged?: boolean;
}

/** What is known of whether a folder keeps new tags (tags.html D8, Read-Only Folder). */
export interface FolderTagRules {
  /** The mail server said, when the folder was last opened to change mail or synced. */
  known: boolean;
  /** The mail server opens the folder read-only: no tag can be put on or taken off. */
  readOnly: boolean;
  /** New tags (keywords not used there yet) can be put on its mail. */
  anyNew: boolean;
  /** The listed tags this folder does not accept. */
  notAccepted: string[];
}

/**
 * What a mail action did, counted in messages, one count per kind of outcome the engine
 * reports. Messages that were already gone from the mail server (moved or deleted
 * elsewhere meanwhile) are counted in none of these.
 */
export interface ActionOutcome {
  /** Messages changed. */
  done: number;
  /** Messages not changed; they are still as they were. */
  failed: number;
  /**
   * A move on a mail server without MOVE: copied to the target but still in the source
   * folder too, so they are in both folders now.
   */
  copiedNotRemoved: number;
  /**
   * Like `copiedNotRemoved`, but the message in the source folder may still be marked
   * deleted on the mail server: another mail program could remove it there. The copy in
   * the target stays.
   */
  copiedMarkedDeleted: number;
  /**
   * Messages whose move was cut off part-way (a lost connection): they may be in either
   * folder until the next sync shows where they are.
   */
  unknown: number;
  /** Per message, when the source reports it (Undo works from these). */
  results?: MessageResult[];
  /** After a move: the folder the mail went to, as the source says (Undo moves it back from there). */
  targetFolderId?: string;
}

/** An outcome where every message changed (or was gone already). */
export const NO_OUTCOME: ActionOutcome = {
  done: 0,
  failed: 0,
  copiedNotRemoved: 0,
  copiedMarkedDeleted: 0,
  unknown: 0,
};

/**
 * A folder of the conversations' account chosen by its purpose: Archive, Trash (Delete:
 * nothing is deleted permanently), Junk, or the Inbox (Not Junk).
 */
export type MoveRole = "archive" | "trash" | "junk" | "inbox";

/** Where a move goes: a folder by its purpose, or a folder of the same account (Move To). */
export type MoveDestination = MoveRole | { folderId: string };
