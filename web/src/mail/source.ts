import type {
  AgendaItem,
  Contact,
  Conversation,
  ConversationQuery,
  MailboxOverview,
  Message,
} from "./model.ts";

/**
 * Where the mail view gets its data.
 *
 * Components depend on this interface only. Today the app uses `SampleMailSource`
 * (built-in sample data); a source backed by the WeMailIt engine (Tauri `invoke` on the
 * desktop, `/api/v1` in the browser) will implement the same interface.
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

  /** The messages of one conversation, oldest first. */
  getMessages(conversationId: string): Promise<Message[]>;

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
