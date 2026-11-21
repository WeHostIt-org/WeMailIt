import type {
  AgendaItem,
  Contact,
  Conversation,
  ConversationQuery,
  MailboxOverview,
  Message,
  MessageBody,
  SearchQuery,
  SearchResults,
} from "./model.ts";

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

  /** Accounts, folders with counts, tags, quarantine and connection status. */
  getOverview(): Promise<MailboxOverview>;

  /** Conversations for a folder, tag or virtual view, filtered and sorted. */
  listConversations(query: ConversationQuery): Promise<Conversation[]>;

  /**
   * Conversations whose messages match the search, the newest match first (then
   * filtered and sorted as asked). Throws an error whose message can be shown as it is.
   * Sources without it leave the search box as "Not Available Yet".
   */
  search?(query: SearchQuery): Promise<SearchResults>;

  /** The messages of one conversation, oldest first. */
  getMessages(conversationId: string): Promise<Message[]>;

  /** The body of a message whose `bodyText` is null. Plain text only. */
  getBody(messageId: string): Promise<MessageBody>;

  /**
   * The bytes of one attachment of a message from `getBody` (its `Attachment.id`). Throws
   * an error whose message can be shown as it is. Sources without it (sample data) show
   * attachments without a download.
   */
  downloadAttachment?(messageId: string, attachmentId: string): Promise<Blob>;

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
