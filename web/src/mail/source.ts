import type {
  ActionOutcome,
  AgendaItem,
  Contact,
  Conversation,
  ConversationQuery,
  ConversationSelection,
  FolderTagRules,
  MailboxOverview,
  Tag,
  Message,
  ImagesFetchedBy,
  MessageBody,
  RemoteImages,
  MoveDestination,
  OpenedServerHitWire,
  OpenServerHitParamsWire,
  SavedSearchListWire,
  SavedSearchQueryWire,
  SavedSearchWire,
  SearchQuery,
  SearchResults,
  ServerSearchParamsWire,
  ServerSearchWire,
} from "./model.ts";
import type {
  FrameOptions,
  PictureListWire,
  ReadOptions,
  SaveAgain,
  SaveAllOutcome,
  SaveAttachmentsProgressWire,
  SaveAttachmentsWire,
  SaveOutcome,
  TrustedSenderWire,
} from "../api/types.ts";

/**
 * Save All for attachments: the web's ZIP was handed to the browser (`leftOut`: the
 * attachments, by id, that could not be read and are not in it), or the desktop app saved
 * each file into a folder (`result`: which saved and which did not).
 */
export type SaveAllAttachmentsOutcome =
  { kind: "downloaded"; leftOut: string[] } | { kind: "saved"; result: SaveAttachmentsWire };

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

  /**
   * Search On The Mail Server (design/mockups/search.html D22): one account, only when the
   * person asks. Throws an error whose message can be shown as it is. Sources without it
   * do not offer the button.
   */
  searchServer?(params: ServerSearchParamsWire): Promise<ServerSearchWire>;

  /**
   * Opens a mail-server hit that is not downloaded yet (D22): one message fetched and
   * stored as a sync stores it. Answers its message and conversation.
   */
  openServerHit?(params: OpenServerHitParamsWire): Promise<OpenedServerHitWire>;

  /**
   * Saved searches (D24): on the server for the web, on the computer for the desktop app.
   * Sources without them show no Saved Searches.
   */
  savedSearches?(): Promise<SavedSearchListWire>;
  createSavedSearch?(name: string, query: SavedSearchQueryWire): Promise<SavedSearchWire>;
  renameSavedSearch?(savedSearchId: string, name: string): Promise<SavedSearchWire>;
  /** Removed from the list, kept for Undo; no mail is touched. */
  removeSavedSearch?(savedSearchId: string): Promise<SavedSearchWire>;
  restoreSavedSearch?(savedSearchId: string): Promise<SavedSearchWire>;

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
   * Pictures in mail (design/mockups/pictures-in-mail.html). The address of the frame
   * document as asked for: with the pictures Load Images fetched, Show Large Pictures,
   * Show Pictures Sent Inside (Junk), for the dark theme. null: the source cannot serve
   * one. Sources without it show no picture actions, and their frames are always light.
   */
  frameSrc?(messageId: string, options: FrameOptions): string | null;

  /** The pictures sent inside a message, and what Always Load can do for its sender. */
  getPictures?(messageId: string): Promise<PictureListWire>;

  /**
   * One picture as a `data:` URL the page can show: its type comes from its own bytes
   * (PNG, JPEG, GIF or WebP only); anything else is refused. Throws an error whose message
   * can be shown as it is.
   */
  pictureData?(messageId: string, index: number): Promise<string>;

  /**
   * Saves one picture as it came: the browser's download (`downloaded`), or the desktop
   * app's Save dialog (`saved` / `cancelled`).
   */
  savePicture?(
    messageId: string,
    index: number,
    fileName: string,
  ): Promise<SaveOutcome | "downloaded">;

  /** Save All: a ZIP on the web (`downloaded`), a folder the person chooses on the desktop. */
  saveAllPictures?(messageId: string): Promise<SaveAllOutcome | { outcome: "downloaded" }>;

  /**
   * How Save All for attachments works here: one ZIP the browser saves (`zip`, the web), or
   * a folder the person chooses with each file saved into it (`folder`, the desktop app).
   * Absent: the source cannot (sample data), and Save All stays "Not Available Yet".
   */
  readonly saveAllAttachmentsBy?: "zip" | "folder";

  /**
   * Save All for attachments (design/mockups/calendar-export-save-all.html, views 3 and 4).
   * `again` (desktop only): Try Again for the files not saved last time, into the same
   * folder or another one. Throws an error whose message can be shown as it is.
   */
  saveAllAttachments?(messageId: string, again?: SaveAgain): Promise<SaveAllAttachmentsOutcome>;

  /** The desktop app's Save All while it runs (for the bar and the list). */
  saveAllAttachmentsProgress?(messageId: string): Promise<SaveAttachmentsProgressWire>;

  /** Stop: the file being written is finished; the rest are not started. */
  stopSavingAttachments?(messageId: string): Promise<boolean>;

  /** Always Load From This Sender (the address is taken from the message itself). */
  trustSender?(messageId: string): Promise<TrustedSenderWire>;

  /** The senders whose remote images always load (Settings → Mail). */
  trustedSenders?(): Promise<TrustedSenderWire[]>;

  /** Stops loading remote images by themselves from a sender. */
  removeTrustedSender?(senderId: string): Promise<void>;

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
   * Tags (design/mockups/tags.html): puts one of the person's tags on the selected
   * conversations' messages in their folder, or takes it off. Only that tag's keyword
   * changes. Throws an error whose message can be shown as it is (a folder that keeps no new
   * tags, a read-only folder…). Sources without it show tags without changing them.
   */
  setTag?(selection: ConversationSelection, tagId: string, add: boolean): Promise<ActionOutcome>;

  /** What is known of whether a folder keeps new tags (D8). */
  tagRules?(folderId: string): Promise<FolderTagRules>;

  /**
   * Creates a tag from the tag list (Create Tag “…”): the new tag, after which the overview
   * lists it. Throws an error whose message can be shown as it is.
   */
  createTag?(name: string): Promise<Tag>;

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
