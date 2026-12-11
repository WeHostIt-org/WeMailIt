import type {
  ActionOutcome,
  AgendaItem,
  Contact,
  Conversation,
  ConversationQuery,
  ConversationSelection,
  Folder,
  MailboxOverview,
  MailboxView,
  Message,
  MessageBody,
  MessageResult,
  MoveDestination,
  SearchQuery,
  SearchResults,
} from "./model.ts";
import { NO_OUTCOME } from "./model.ts";
import * as data from "./sampleData.ts";
import { matches, parseSearch, searchProblem } from "./searchText.ts";
import type { MailSource } from "./source.ts";

const sameAddress = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();

/**
 * Built-in sample data behind the `MailSource` interface.
 *
 * In memory. Flag, Mark Read and Unread, Archive, Delete, Junk, Not Junk and Move To
 * change the sample data here only,
 * until the app is reloaded. Folder and tag counts are derived from the sample
 * conversations so the numbers in the folder pane match what the list shows.
 */
export class SampleMailSource implements MailSource {
  readonly kind = "sample";

  private readonly conversations: Conversation[];
  private readonly messages: Map<string, Message[]>;
  private readonly folderRole: Map<string, Folder["role"]>;

  constructor(private readonly clock: () => Date = () => data.SAMPLE_NOW) {
    this.messages = new Map();
    this.conversations = data.threads.map((thread) => {
      const messages: Message[] = thread.messages
        .map((m, i) => ({
          ...m,
          id: `${thread.id}-${String(i + 1)}`,
          conversationId: thread.id,
          cc: m.cc ?? [],
          attachments: m.attachments ?? [],
          unread: m.unread ?? false,
        }))
        .sort((a, b) => a.date.getTime() - b.date.getTime());
      this.messages.set(thread.id, messages);
      const last = messages[messages.length - 1];
      if (!last) throw new Error(`Sample thread ${thread.id} has no messages`);
      return {
        id: thread.id,
        accountId: thread.accountId,
        folderId: thread.folderId,
        subject: thread.subject,
        participants: thread.participants,
        lastDate: last.date,
        snippet: thread.snippet,
        messageCount: messages.length,
        unread: messages.some((m) => m.unread),
        flagged: thread.flagged ?? false,
        hasAttachments: messages.some((m) => m.attachments.length > 0),
        tagIds: thread.tagIds ?? [],
      };
    });
    this.folderRole = new Map(data.folderDefs.map((f) => [f.id, f.role]));
  }

  now(): Date {
    return this.clock();
  }

  getOverview(): Promise<MailboxOverview> {
    const folders: Folder[] = data.folderDefs.map((def) => {
      const inFolder = this.conversations.filter((c) => c.folderId === def.id);
      const messages = inFolder.flatMap((c) => this.messages.get(c.id) ?? []);
      return {
        ...def,
        totalCount: messages.length,
        unreadCount: messages.filter((m) => m.unread).length,
      };
    });
    return Promise.resolve({
      owner: data.owner,
      accounts: data.accounts,
      folders,
      tags: data.tagDefs.map((tag) => ({
        ...tag,
        conversationCount: this.conversations.filter((c) => c.tagIds.includes(tag.id)).length,
      })),
      quarantine: data.quarantine,
      flaggedCount: this.conversations.filter((c) => this.inView(c, { kind: "flagged" })).length,
      status: data.status,
    });
  }

  listConversations(query: ConversationQuery): Promise<Conversation[]> {
    return Promise.resolve(
      this.filterAndSort(
        this.conversations.filter((c) => this.inView(c, query.view)),
        query,
      ),
    );
  }

  /**
   * Searches the sample data here, with the server's rules (`searchText.ts`): subject,
   * people, and every message's text; Junk and Trash only from inside them.
   */
  search(query: SearchQuery): Promise<SearchResults> {
    const problem = searchProblem(query.text);
    if (problem) return Promise.reject(new Error(problem));
    const terms = query.text.trim() === "" ? null : parseSearch(query.text);
    const p = query.params ?? {};
    const found = this.conversations.filter((c) => {
      const role = this.folderRole.get(c.folderId);
      const inScope = p.folderIds?.length
        ? p.folderIds.includes(c.folderId)
        : query.folderId === undefined
          ? p.includeJunkAndTrash === true || (role !== "junk" && role !== "trash")
          : c.folderId === query.folderId;
      if (!inScope) return false;
      if (query.accountId !== undefined && c.accountId !== query.accountId) return false;
      // The filters the sample data can answer (the whole conversation, as a guide).
      if (p.unread && !c.unread) return false;
      if (p.flagged && !c.flagged) return false;
      if (p.hasAttachment && !c.hasAttachments) return false;
      if (p.after !== undefined && c.lastDate.getTime() / 1000 < p.after) return false;
      if (p.before !== undefined && c.lastDate.getTime() / 1000 >= p.before) return false;
      const holds = (people: { name: string; address: string }[], text: string | undefined) =>
        !text ||
        people.some((x) => `${x.name} ${x.address}`.toLowerCase().includes(text.toLowerCase()));
      const messages = this.messages.get(c.id) ?? [];
      if (p.from && !messages.some((m) => holds([m.from], p.from))) return false;
      if (p.sentTo && !messages.some((m) => holds([...m.to, ...m.cc], p.sentTo))) return false;
      if (p.subject && !c.subject.toLowerCase().includes(p.subject.toLowerCase())) return false;
      if (!terms) return true;
      return messages.some((m) =>
        matches(
          [
            c.subject,
            ...[m.from, ...m.to, ...m.cc].flatMap((p) => [p.name, p.address]),
            m.bodyText ?? "",
            m.snippet ?? "",
          ],
          terms,
        ),
      );
    });
    return Promise.resolve({
      conversations: this.filterAndSort(found, query),
      total: found.length,
      returned: found.length,
    });
  }

  private filterAndSort(
    list: Conversation[],
    query: Pick<SearchQuery, "filter" | "sort">,
  ): Conversation[] {
    return list
      .filter((c) => {
        switch (query.filter) {
          case "all":
            return true;
          case "unread":
            return c.unread;
          case "flagged":
            return c.flagged;
          case "attachments":
            return c.hasAttachments;
        }
      })
      .sort((a, b) =>
        query.sort === "newest"
          ? b.lastDate.getTime() - a.lastDate.getTime()
          : a.lastDate.getTime() - b.lastDate.getTime(),
      );
  }

  getMessages(conversationId: string): Promise<Message[]> {
    return Promise.resolve(this.messages.get(conversationId) ?? []);
  }

  /** Sample messages carry their bodies; this answers for them anyway. */
  getBody(messageId: string): Promise<MessageBody> {
    const message = [...this.messages.values()].flat().find((m) => m.id === messageId);
    if (!message) return Promise.reject(new Error("No such sample message"));
    return Promise.resolve({
      text: message.bodyText,
      hasHtml: false,
      html: null,
      attachments: message.attachments,
    });
  }

  /** Changes the sample data in memory only (nothing leaves the app). */
  setFlags(
    selection: ConversationSelection,
    change: { seen?: boolean; flagged?: boolean },
  ): Promise<ActionOutcome> {
    const results: MessageResult[] = [];
    for (const c of this.selected(selection)) {
      const all = this.messages.get(c.id) ?? [];
      const messages = this.named(all, selection);
      for (const m of messages) {
        results.push({ messageId: m.id, done: true, wasSeen: !m.unread, wasFlagged: c.flagged });
        if (change.seen !== undefined) m.unread = !change.seen;
      }
      c.unread = all.some((m) => m.unread);
      if (change.flagged !== undefined) c.flagged = change.flagged;
    }
    return Promise.resolve({ ...NO_OUTCOME, done: results.length, results });
  }

  /** The conversation's messages the selection names (all of them without `messageIds`). */
  private named(messages: Message[], selection: ConversationSelection): Message[] {
    const ids = selection.messageIds;
    return ids ? messages.filter((m) => ids.includes(m.id)) : messages;
  }

  /**
   * Moves sample conversations to a folder of their account, in memory: by its purpose
   * (Archive, Trash, Junk, Inbox) or by its id (Move To). The personal sample account has
   * no Archive folder, as some mail servers do not. A folder of another account is
   * refused, as the engine refuses it.
   */
  moveConversations(
    selection: ConversationSelection,
    destination: MoveDestination,
  ): Promise<ActionOutcome> {
    const selected = this.selected(selection);
    const accountId = data.folderDefs.find((f) => f.id === selection.folderId)?.accountId;
    const target =
      typeof destination === "string"
        ? data.folderDefs.find((f) => f.accountId === accountId && f.role === destination)
        : data.folderDefs.find((f) => f.id === destination.folderId);
    if (!target) {
      if (typeof destination !== "string")
        return Promise.reject(new Error("This folder is no longer there."));
      const name = destination.replace(/^./, (ch) => ch.toUpperCase());
      return Promise.reject(new Error(`This account has no ${name} folder.`));
    }
    if (target.accountId !== accountId)
      return Promise.reject(
        new Error("Messages can only be moved to a folder of their own account."),
      );
    if (target.id === selection.folderId)
      return Promise.reject(
        new Error(
          target.role === "trash"
            ? "These messages are already in Trash. WeMailIt does not delete mail permanently."
            : "These messages are already in this folder.",
        ),
      );
    // A sample conversation moves whole, and its messages keep their ids.
    const results: MessageResult[] = [];
    for (const c of selected) {
      c.folderId = target.id;
      for (const m of this.messages.get(c.id) ?? [])
        results.push({ messageId: m.id, done: true, movedTo: m.id });
    }
    return Promise.resolve({
      ...NO_OUTCOME,
      done: results.length,
      results,
      targetFolderId: target.id,
    });
  }

  private selected(selection: ConversationSelection): Conversation[] {
    const ids = selection.messageIds;
    return this.conversations.filter(
      (c) =>
        c.folderId === selection.folderId &&
        (ids
          ? (this.messages.get(c.id) ?? []).some((m) => ids.includes(m.id))
          : selection.conversationIds.includes(c.id)),
    );
  }

  getContact(address: string): Promise<Contact | null> {
    return Promise.resolve(data.contacts.find((c) => sameAddress(c.address, address)) ?? null);
  }

  getAgenda(address: string): Promise<AgendaItem[]> {
    const now = this.now().getTime();
    const items = data.agenda
      .filter((ev) => ev.end.getTime() > now && ev.attendees.some((a) => sameAddress(a, address)))
      .sort((a, b) => a.start.getTime() - b.start.getTime())
      .map((ev): AgendaItem => ({
        id: ev.id,
        title: ev.title,
        start: ev.start,
        end: ev.end,
        accountId: ev.accountId,
        ...(ev.location === undefined ? {} : { location: ev.location }),
      }));
    return Promise.resolve(items);
  }

  getRecentConversations(
    address: string,
    options: { excludeId?: string; limit: number },
  ): Promise<Conversation[]> {
    const list = this.conversations
      .filter(
        (c) =>
          c.id !== options.excludeId && c.participants.some((p) => sameAddress(p.address, address)),
      )
      .sort((a, b) => b.lastDate.getTime() - a.lastDate.getTime())
      .slice(0, options.limit);
    return Promise.resolve(list);
  }

  private inView(c: Conversation, view: MailboxView): boolean {
    const role = this.folderRole.get(c.folderId);
    switch (view.kind) {
      case "unified-inbox":
        return role === "inbox";
      case "flagged":
        return c.flagged && role !== "trash" && role !== "junk";
      case "folder":
        return c.folderId === view.folderId;
      case "tag":
        return c.tagIds.includes(view.tagId);
      case "quarantine":
      case "scheduled":
      case "snoozed":
        // Quarantined messages live on the Mailcow server; Scheduled and Snoozed list
        // their own items, not conversations.
        return false;
    }
  }
}
