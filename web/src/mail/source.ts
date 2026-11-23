import type {
  ActionOutcome,
  AgendaItem,
  Contact,
  Conversation,
  ConversationQuery,
  ConversationSelection,
  MailboxOverview,
  Message,
  ImagesFetchedBy,
  MessageBody,
  RemoteImages,
  MoveDestination,
  SearchQuery,
  SearchResults,
} from "./model.ts";
import type { ReadOptions, SaveOutcome } from "../api/types.ts";

/**
 * Where the mail view gets its data.
 *
 * Components depend on this interface only. The browser, once signed in, uses
 * `ServerMailSource` (the server's `/api/v1/mail` routes, through `api/http.ts`); the
 * desktop app and tests use `SampleMailSource` (built-in sample data) until the desktop
 * engine is connected.
 *
 * All methods are asynchronous because a real source talks to the engine.
 */
export interface MailSource {
  /** "sample": built-in sample data, nothing comes from a mail server. */
  readonly kind: "sample" | "engine";

  /** The source's clock. Date groups ("Today", "Yesterday") are relative to it. */
  now(): Date;

  /**
   * Accounts, folders with counts, tags, quarantine and connection status. `options.byItself`:
   * loaded again by itself after a sync by itself (see `ReadOptions`), not for the person.
   */
  getOverview(options?: ReadOptions): Promise<MailboxOverview>;

  /**
   * A sync by itself changed the stored mail: the next loads read the accounts and
   * folders (counts, last sync) again instead of the ones kept since the source was made.
   */
  forgetFolders?(): void;

  /** Conversations for a folder, tag or virtual view, filtered and sorted. */
  listConversations(query: ConversationQuery, options?: ReadOptions): Promise<Conversation[]>;

  /**
   * Conversations whose messages match the search, the newest match first (then
   * filtered and sorted as asked). Throws an error whose message can be shown as it is.
   * Sources without it leave the search box as "Not Available Yet".
   */
  search?(query: SearchQuery): Promise<SearchResults>;

  /** The messages of one conversation, oldest first (`options`: as for `getOverview`). */
  getMessages(conversationId: string, options?: ReadOptions): Promise<Message[]>;

  /** The body of a message whose `bodyText` is null. Plain text only. */
  getBody(messageId: string): Promise<MessageBody>;

  /**
   * Load Images: the engine (the server, or the desktop app's) fetches the remote
   * pictures of this one message itself and makes its document with them; the page never
   * contacts the sender's sites. Not remembered: the message shows blocked again when
   * opened again. Try Again (calling it again) fetches only the pictures that failed.
   * Throws an error whose message can be shown as it is (`ApiError.code`: `mail_busy`,
   * `rate_limited`, `conflict` in Junk…). Sources without it show no Load Images.
   */
  loadImages?(messageId: string): Promise<RemoteImages>;

  /**
   * Who fetches remote images for `loadImages`, so whose address the sender sees: the
   * WeMailIt server (the web, the default) or this computer (the desktop app).
   */
  readonly imagesFetchedBy?: ImagesFetchedBy;

  /**
   * The bytes of one attachment of a message from `getBody` (its `Attachment.id`). Throws
   * an error whose message can be shown as it is. Sources without it (sample data) show
   * attachments without a download.
   */
  downloadAttachment?(messageId: string, attachmentId: string): Promise<Blob>;

  /**
   * Saves one attachment of a message from `getBody` straight to a file the person
   * chooses in the app's own Save dialog (the desktop app, whose page never gets the
   * bytes): `saved`, or `cancelled` when the dialog was closed. Throws an error whose
   * message can be shown as it is. A source has either this or `downloadAttachment`.
   */
  saveAttachment?(messageId: string, attachmentId: string): Promise<SaveOutcome>;

  /**
   * Marks the selected conversations' messages in their folder read or unread, flagged or
   * not (only the named ones change). Throws an error whose message can be shown as it is.
   * Sources without it leave Flag and Mark Read "Not Available Yet" and never mark mail
   * read.
   */
  setFlags?(
    selection: ConversationSelection,
    change: { seen?: boolean; flagged?: boolean },
  ): Promise<ActionOutcome>;

  /**
   * Moves the selected conversations' messages in their folder to the account's Archive,
   * Trash, Junk or Inbox folder, or to another folder of the same account. Junk and the
   * Inbox from Junk also tell the mail server's spam filter, where it allows that.
   * Nothing is ever deleted permanently: moving out of Trash to Trash is refused. Throws
   * an error whose message can be shown as it is (no Archive folder, a read-only
   * folder…). Sources without it leave Archive, Delete, Junk and Move To "Not Available
   * Yet". The outcome counts each kind of per-message result the engine reported.
   */
  moveConversations?(
    selection: ConversationSelection,
    destination: MoveDestination,
  ): Promise<ActionOutcome>;

  /**
   * The most messages one flag change or move may cover (the engine's limit). Sources
   * without it have the engine's default, 1,000.
   */
  actionLimit?(): Promise<number>;

  /** Address book entry for an address, or null when there is none. */
  getContact(address: string): Promise<Contact | null>;

  /** Upcoming events shared with a contact, soonest first. */
  getAgenda(address: string): Promise<AgendaItem[]>;

  /** Other recent conversations with a contact, newest first. */
  getRecentConversations(
    address: string,
    options: { excludeId?: string; limit: number },
  ): Promise<Conversation[]>;
}

/** A load the window makes by itself after a sync by itself (see `ReadOptions`). */
export const BY_ITSELF: ReadOptions = { byItself: true };
