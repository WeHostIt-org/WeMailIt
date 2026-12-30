import type {
  ActionReportWire,
  ConversationSummaryWire,
  FrameOptions,
  MailAddressWire,
  MailAttachmentWire,
  MailClient,
  MailFolderWire,
  MailLimits,
  PictureListWire,
  ReadOptions,
  OpenedServerHitWire,
  OpenServerHitParamsWire,
  SaveAgain,
  SaveAllOutcome,
  SaveAttachmentsProgressWire,
  SaveOutcome,
  SavedSearchListWire,
  SavedSearchQueryWire,
  SavedSearchWire,
  SearchPageWire,
  ServerSearchParamsWire,
  ServerSearchWire,
  SessionUser,
  SyncResult,
  TagListWire,
  TagWire,
  TrustedSenderWire,
} from "../api/types.ts";
import { pictureDataUrl } from "./pictures.ts";
import { saveFile } from "./saveFile.ts";
import type {
  Account,
  ActionOutcome,
  AgendaItem,
  Attachment,
  AvatarColor,
  Contact,
  Conversation,
  ConversationQuery,
  ConversationSelection,
  Folder,
  FolderTagRules,
  MailboxOverview,
  ImagesFetchedBy,
  Tag,
  Message,
  MessageResult,
  ListFilter,
  ListSort,
  MessageBody,
  MoveDestination,
  Person,
  RemoteImages,
  SearchQuery,
  SearchResults,
} from "./model.ts";
import { accountColorAt, NO_OUTCOME } from "./model.ts";
import { sharedLimits } from "../api/sharedLimits.ts";
import type { PeopleBook } from "../compose/peopleBook.ts";
import type { MailSource, SaveAllAttachmentsOutcome } from "./source.ts";
import { searchProblem } from "./searchText.ts";
import { nestFolders } from "./folderTree.ts";

/** Conversations loaded per folder: the newest page. */
export const PAGE_SIZE = 100;

/** Search results loaded: the newest matches (the server's most per page). */
export const SEARCH_PAGE_SIZE = 100;

/** `list` with the list filter and sort applied. */
function filterAndSort(list: Conversation[], filter: ListFilter, sort: ListSort): Conversation[] {
  return list
    .filter((c) => {
      switch (filter) {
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
      sort === "newest"
        ? b.lastDate.getTime() - a.lastDate.getTime()
        : a.lastDate.getTime() - b.lastDate.getTime(),
    );
}

/** What one press of Sync did, over all accounts. */
export type SyncReport =
  /** `partial`: the server stopped early (time or message cap); the next sync continues. */
  | { kind: "completed"; newMessages: number; failedFolders: number; partial: boolean }
  /** At least one account is still syncing on the server. */
  | { kind: "running" }
  | { kind: "failed"; message: string };

const ROLE_ORDER: Folder["role"][] = ["inbox", "drafts", "sent", "archive", "junk", "trash"];

function role(folder: MailFolderWire): Folder["role"] {
  switch (folder.role) {
    case "inbox":
    case "drafts":
    case "sent":
    case "archive":
    case "junk":
    case "trash":
      return folder.role;
    default:
      return "custom";
  }
}

/** A stable avatar colour (1–5) for an address. */
function avatarColor(address: string): AvatarColor {
  let hash = 0;
  for (const ch of address.toLowerCase()) hash = (hash * 31 + ch.charCodeAt(0)) >>> 0;
  return ((hash % 5) + 1) as AvatarColor;
}

function person(a: MailAddressWire): Person {
  const name = a.name?.trim();
  return { name: name || a.address, address: a.address, avatarColor: avatarColor(a.address) };
}

const fromSeconds = (s: number | null | undefined) => new Date((s ?? 0) * 1000);

/**
 * The per-message outcomes of a flag change or move, counted by kind (the same on the
 * server and in the desktop app, whose commands answer the same `ActionReportView`).
 * `gone` messages are counted in none. A report without per-message results (an older
 * server) falls back to its totals, with everything not done counted as failed.
 */
const DRAFT_ROW = /^draft:([^:]+):(.+)$/;

/** The list id of a Drafts row: its draft message and the conversation it belongs to. */
export function draftRowId(conversationId: string, messageId: string): string {
  return `draft:${messageId}:${conversationId}`;
}

/** A Drafts row's ids, or null for an ordinary conversation id. */
export function parseDraftRowId(id: string): { messageId: string; conversationId: string } | null {
  const m = DRAFT_ROW.exec(id);
  return m?.[1] !== undefined && m[2] !== undefined
    ? { messageId: m[1], conversationId: m[2] }
    : null;
}

/** An action's ids: a Drafts row changes only its own draft message. */
function byKind(ids: string[]): { messageIds?: string[]; conversationIds?: string[] } {
  const messageIds: string[] = [];
  const conversationIds: string[] = [];
  for (const id of ids) {
    const row = parseDraftRowId(id);
    if (row) messageIds.push(row.messageId);
    else conversationIds.push(id);
  }
  return {
    ...(messageIds.length > 0 ? { messageIds } : {}),
    ...(conversationIds.length > 0 || messageIds.length === 0 ? { conversationIds } : {}),
  };
}

/**
 * An action's ids: messages by id (Undo) or the conversations' messages (a Drafts row
 * changes only its own draft message).
 */
function idsOf(selection: ConversationSelection): {
  messageIds?: string[];
  conversationIds?: string[];
} {
  return selection.messageIds
    ? { messageIds: selection.messageIds }
    : byKind(selection.conversationIds);
}

/** What each message was and where it went, as the report says (for Undo). */
function resultsOf(report: ActionReportWire): MessageResult[] {
  return report.results.map((r) => ({
    messageId: r.messageId,
    done: r.outcome === "done",
    ...(typeof r.movedToMessageId === "string" ? { movedTo: r.movedToMessageId } : {}),
    ...(typeof r.wasSeen === "boolean" ? { wasSeen: r.wasSeen } : {}),
    ...(typeof r.wasFlagged === "boolean" ? { wasFlagged: r.wasFlagged } : {}),
    ...(typeof r.wasTagged === "boolean" ? { wasTagged: r.wasTagged } : {}),
  }));
}

/** The server's tag as the window shows it. */
export function tagOf(t: TagWire): Tag {
  return {
    id: t.id,
    name: t.name,
    color: t.color,
    conversationCount: t.conversationCount,
    keyword: t.keyword,
  };
}

export function outcomeOf(report: ActionReportWire): ActionOutcome {
  const outcome: ActionOutcome = {
    ...NO_OUTCOME,
    ...(report.results.length > 0 ? { results: resultsOf(report) } : {}),
    ...(typeof report.targetFolderId === "string" ? { targetFolderId: report.targetFolderId } : {}),
  };
  if (report.results.length === 0 && report.done + report.failed + report.unknown > 0)
    return { ...outcome, done: report.done, failed: report.failed, unknown: report.unknown };
  for (const r of report.results) {
    switch (r.outcome) {
      case "done":
        outcome.done += 1;
        break;
      case "failed":
        outcome.failed += 1;
        break;
      case "copied_not_removed":
        outcome.copiedNotRemoved += 1;
        break;
      case "copied_marked_deleted":
        outcome.copiedMarkedDeleted += 1;
        break;
      case "unknown":
        outcome.unknown += 1;
        break;
      case "gone":
        break;
      default:
        // An outcome this window does not know yet: not counted as done.
        outcome.failed += 1;
    }
  }
  return outcome;
}

/**
 * Whether a part is listed with the message's files (and offered when forwarding). Only an
 * inline part with a Content-ID is left out: the HTML shows it as a `cid:` image, and the
 * server does not forward it. An inline part without one (some phones and Apple Mail send
 * photos and PDFs that way) is an ordinary file. The server says which is which
 * (`forwardable`, the engine's rule); one that does not say gets the old, safe answer for
 * an inline part: left out.
 */
export function listed(a: MailAttachmentWire): boolean {
  if (!a.inline) return true;
  // A picture the text shows (`contentId`) is in the text, not with the files, now that
  // the server forwards it too (decision 17: `inText`).
  if (inText(a)) return false;
  // Read defensively until every server sends it.
  const forwardable: unknown = (a as { forwardable?: unknown }).forwardable;
  return forwardable === true;
}

/**
 * A picture in the original's text that a forward offers as a file (decision 17): an
 * inline picture part (`image/…`) with a Content-ID, from a server that forwards it. An
 * inline PDF or contact card with a Content-ID (Apple Mail sends those) is a file.
 */
export function inText(a: MailAttachmentWire): boolean {
  const contentId: unknown = (a as { contentId?: unknown }).contentId;
  const picture = a.contentType.split(";")[0]?.trim().toLowerCase().startsWith("image/") === true;
  return a.inline && picture && typeof contentId === "string" && contentId !== "" && a.forwardable;
}

/** The id is the server's `index`, the download route's. */
function attachment(a: MailAttachmentWire): Attachment {
  return {
    id: String(a.index),
    fileName: a.filename ?? "Unnamed Attachment",
    mimeType: a.contentType,
    sizeBytes: a.size,
  };
}

/**
 * The signed-in person's mail from the WeMailIt server (`/api/v1/mail`). Sending is done
 * by the composer (`compose/`) through the same client.
 *
 * The server stores mail per person and syncs it with the mail server on request; this
 * source reads what is stored, and changes mail (Flag, Archive, Delete, marking read)
 * through the server, which changes the mail server first and the stored copy only once
 * the mail server agreed. Each folder shows its newest `PAGE_SIZE`
 * conversations. Tags come from the person's tag list (the keywords each conversation's
 * messages carry, matched to it); contacts and agenda are empty here. Bodies are
 * loaded one message at a time, as plain text.
 *
 * `App` makes a new instance after every sync (`revision`), so every view reloads.
 *
 * The desktop app uses the same source over its embedded engine (`api/tauri.ts`):
 * there is no signed-in person (`user` is null; the first account names the owner),
 * the status says "This Computer", and attachments are saved by the app itself
 * (`desktop`): `saveAttachment` instead of `downloadAttachment`, so the page never gets
 * the bytes and the app's own Save dialog asks where to put the file.
 */
export class ServerMailSource implements MailSource {
  readonly kind = "engine";

  /** The WeMailIt server fetches remote images on the web; this computer on the desktop. */
  get imagesFetchedBy(): ImagesFetchedBy {
    return this.desktop ? "app" : "server";
  }

  /** The server's download: the bytes, saved by the browser. Absent on the desktop. */
  readonly downloadAttachment?: (messageId: string, attachmentId: string) => Promise<Blob>;

  /** The desktop app's: saved with its own Save dialog. Absent on the web. */
  readonly saveAttachment?: (messageId: string, attachmentId: string) => Promise<SaveOutcome>;

  /** Save All for attachments: the server's ZIP on the web, a folder on the desktop. */
  get saveAllAttachmentsBy(): "zip" | "folder" {
    return this.desktop ? "folder" : "zip";
  }

  /**
   * Tags: only with a client that has them (the server, and the desktop app, whose list is
   * kept on the computer, D5).
   */
  readonly setTag?: (
    selection: ConversationSelection,
    tagId: string,
    add: boolean,
  ) => Promise<ActionOutcome>;
  readonly tagRules?: (folderId: string) => Promise<FolderTagRules>;
  readonly createTag?: (name: string) => Promise<Tag>;

  constructor(
    private readonly client: MailClient,
    /** The signed-in person; null in the desktop app. */
    private readonly user: SessionUser | null,
    /** Bumped after each sync or send; views reload when the source changes. */
    readonly revision = 0,
    /** Collects the addresses of loaded mail for recipient suggestions. */
    private readonly people?: PeopleBook,
    /** The embedded engine of the desktop app rather than a WeMailIt server. */
    private readonly desktop = false,
    /**
     * The server's limits, asked once (`api/sharedLimits.ts`); `App` passes the loader
     * the composer uses too, so the route is fetched once per session.
     */
    private readonly limits: () => Promise<MailLimits> = sharedLimits(client),
  ) {
    if (!desktop) this.downloadAttachment = (m, a) => this.download(m, a);
    else if (client.saveAttachment) this.saveAttachment = (m, a) => this.saveToFile(m, a);
    if (client.tagMail && client.tags) {
      this.setTag = (s, t, add) => this.putTag(s, t, add);
      this.tagRules = (f) => this.rulesOf(f);
      if (client.createTag) this.createTag = (name) => this.newTag(name);
    }
  }

  now(): Date {
    return new Date();
  }

  private folderCache: Promise<{ accounts: Account[]; folders: MailFolderWire[] }> | null = null;

  forgetFolders(): void {
    this.folderCache = null;
  }

  /**
   * The accounts and their folders, kept until `forgetFolders` or an action. The load that
   * finds nothing kept reads them, marked as made by itself when `options` says so.
   */
  private loadAccounts(
    options?: ReadOptions,
  ): Promise<{ accounts: Account[]; folders: MailFolderWire[] }> {
    this.folderCache ??= (async () => {
      const wire = await this.client.accounts(options);
      const accounts: Account[] = wire.map((a, i) => ({
        id: a.id,
        name: a.displayName || a.email,
        address: a.email,
        serverKind: "imap",
        color: accountColorAt(i),
      }));
      const folders = (
        await Promise.all(wire.map((a) => this.client.folders(a.id, options)))
      ).flat();
      return { accounts, folders };
    })();
    // A failed load is not kept, so the next view tries again.
    this.folderCache.catch(() => {
      this.folderCache = null;
    });
    return this.folderCache;
  }

  private tagCache: Promise<TagListWire | null> | null = null;
  /** Tag ids by lower-case keyword, from the tag list loaded last. */
  private tagByKeyword = new Map<string, string>();

  /**
   * The person's tag list, kept until the overview is loaded again or a tag changes. A
   * client without tags, or a list that cannot be loaded, gives none: the mail is shown
   * without tags, never refused for it.
   */
  private loadTags(): Promise<TagListWire | null> {
    const tags = this.client.tags?.bind(this.client);
    if (!tags) return Promise.resolve(null);
    this.tagCache ??= tags().then(
      (list) => {
        this.keepTags(list);
        return list;
      },
      () => {
        this.tagCache = null;
        return null;
      },
    );
    return this.tagCache;
  }

  private keepTags(list: TagListWire): void {
    this.tagByKeyword = new Map(list.tags.map((t) => [t.keyword.toLowerCase(), t.id]));
    this.tagCache = Promise.resolve(list);
  }

  async getOverview(options?: ReadOptions): Promise<MailboxOverview> {
    // The tag counts change with the mail: asked again with each overview.
    this.tagCache = null;
    const [{ accounts, folders: wire }, tagList] = await Promise.all([
      this.loadAccounts(options),
      this.loadTags(),
    ]);
    const order = (f: Folder) => {
      const i = ROLE_ORDER.indexOf(f.role);
      return i === -1 ? ROLE_ORDER.length : i;
    };
    // Folders inside folders get their own name and their parent (folderTree.ts).
    const folders: Folder[] = nestFolders(
      wire,
      (f, name, parentId) => ({
        id: f.id,
        accountId: f.accountId,
        name,
        role: f.selectable ? role(f) : "custom",
        ...(parentId === undefined ? {} : { parentId }),
        totalCount: f.selectable ? f.totalCount : 0,
        unreadCount: f.selectable ? f.unreadCount : 0,
      }),
      (a, b) => order(a) - order(b) || a.name.localeCompare(b.name),
    );
    const synced = wire.map((f) => f.lastSyncedAt ?? 0).filter((s) => s > 0);
    return {
      owner: this.user
        ? { name: this.user.name, address: this.user.email, avatarColor: 6 }
        : { name: accounts[0]?.name ?? "", address: accounts[0]?.address ?? "", avatarColor: 6 },
      accounts,
      folders,
      tags: (tagList?.tags ?? []).map(tagOf),
      quarantine: [],
      flaggedCount: 0,
      status: {
        state: "server",
        server: this.desktop ? "This Computer" : "WeMailIt Server",
        serverKind: "imap",
        protocolDetail: "Read And Send",
        tls: "",
        lastSync: synced.length > 0 ? fromSeconds(Math.max(...synced)) : null,
        storageUsedBytes: 0,
        storageQuotaBytes: 0,
      },
    };
  }

  async listConversations(
    query: ConversationQuery,
    options?: ReadOptions,
  ): Promise<Conversation[]> {
    const [{ accounts, folders }] = await Promise.all([
      this.loadAccounts(options),
      this.loadTags(),
    ]);
    const own = new Set(accounts.map((a) => a.address.toLowerCase()));
    const selectable = folders.filter((f) => f.selectable);
    const view = query.view;
    // A tag's own list: its conversations in every folder except Junk and Trash (D9).
    const tagConversations = this.client.tagConversations?.bind(this.client);
    if (view.kind === "tag") {
      if (!tagConversations) return [];
      const page = await tagConversations(view.tagId, { offset: 0, limit: PAGE_SIZE });
      const found = page.items.map((item) =>
        this.conversation(item, { id: item.folderId, accountId: item.accountId }, own),
      );
      return filterAndSort(found, query.filter, query.sort);
    }
    const targets =
      view.kind === "folder"
        ? selectable.filter((f) => f.id === view.folderId)
        : view.kind === "unified-inbox"
          ? selectable.filter((f) => f.role === "inbox")
          : view.kind === "flagged"
            ? selectable.filter((f) => f.role !== "trash" && f.role !== "junk")
            : [];
    const pages = await Promise.all(
      targets.map(async (f) => {
        const page = await this.client.conversations(
          f.id,
          { offset: 0, limit: PAGE_SIZE },
          options,
        );
        return page.items.map((c) => this.conversation(c, f, own));
      }),
    );
    return filterAndSort(
      pages.flat().filter((c) => (view.kind === "flagged" ? c.flagged : true)),
      query.filter,
      query.sort,
    );
  }

  /**
   * The server searches the mail it stores, filters applied over every match (D7); the
   * newest `SEARCH_PAGE_SIZE` per page asked for are shown, up to 1,000 (D17).
   */
  async search(query: SearchQuery): Promise<SearchResults> {
    // Refused here with the server's limits, without a request.
    const problem = searchProblem(query.text);
    if (problem) throw new Error(problem);
    const [{ accounts }] = await Promise.all([this.loadAccounts(), this.loadTags()]);
    const own = new Set(accounts.map((a) => a.address.toLowerCase()));
    const pages = Math.min(10, Math.max(1, query.pages ?? 1));
    const base = {
      ...(query.params ?? {}),
      ...(query.text.trim() === "" ? {} : { q: query.text }),
      ...(query.folderId === undefined ? {} : { folderId: query.folderId }),
      ...(query.accountId === undefined ? {} : { accountId: query.accountId }),
      ...(query.params === undefined ? {} : { sort: query.sort }),
    };
    const items: SearchPageWire["items"] = [];
    let total = 0;
    let searched: SearchPageWire["accounts"];
    // One page after another (the server's most per page), never past 1,000.
    for (let n = 0; n < pages; n += 1) {
      const page = await this.client.search({
        ...base,
        offset: n * SEARCH_PAGE_SIZE,
        limit: SEARCH_PAGE_SIZE,
      });
      items.push(...page.items);
      total = page.total;
      searched ??= page.accounts;
      if (page.items.length < SEARCH_PAGE_SIZE || items.length >= total) break;
    }
    const found = items.map((item) => {
      const c = this.conversation(item, { id: item.folderId, accountId: item.accountId }, own);
      if (typeof item.matchedMessages === "number") c.matchedMessages = item.matchedMessages;
      if (typeof item.folderCount === "number") c.folderCount = item.folderCount;
      return c;
    });
    const results: SearchResults = {
      // With filters the server sorts; the list filter stays "all" while searching.
      conversations:
        query.params === undefined ? filterAndSort(found, query.filter, query.sort) : found,
      total,
      returned: found.length,
    };
    if (Array.isArray(searched))
      results.accounts = searched.map((a) => ({
        accountId: a.accountId,
        folders: a.folders,
        unsyncedFolders: a.unsyncedFolders,
        syncedUpTo: a.syncedUpTo ? fromSeconds(a.syncedUpTo) : null,
        lastSynced: a.lastSynced ? fromSeconds(a.lastSynced) : null,
        syncState: a.syncState ?? null,
        ...(a.storedMessages !== undefined ? { storedMessages: a.storedMessages } : {}),
        ...(a.serverMessages !== undefined ? { serverMessages: a.serverMessages } : {}),
      }));
    return results;
  }

  async searchServer(params: ServerSearchParamsWire): Promise<ServerSearchWire> {
    if (!this.client.searchServer) throw new Error("This is not available here yet.");
    return this.client.searchServer(params);
  }

  async openServerHit(params: OpenServerHitParamsWire): Promise<OpenedServerHitWire> {
    if (!this.client.openServerHit) throw new Error("This is not available here yet.");
    return this.client.openServerHit(params);
  }

  async savedSearches(): Promise<SavedSearchListWire> {
    if (!this.client.savedSearches) throw new Error("This is not available here yet.");
    return this.client.savedSearches();
  }

  async createSavedSearch(name: string, query: SavedSearchQueryWire): Promise<SavedSearchWire> {
    if (!this.client.createSavedSearch) throw new Error("This is not available here yet.");
    return this.client.createSavedSearch(name, query);
  }

  async renameSavedSearch(savedSearchId: string, name: string): Promise<SavedSearchWire> {
    if (!this.client.changeSavedSearch) throw new Error("This is not available here yet.");
    return this.client.changeSavedSearch(savedSearchId, { name });
  }

  async removeSavedSearch(savedSearchId: string): Promise<SavedSearchWire> {
    if (!this.client.removeSavedSearch) throw new Error("This is not available here yet.");
    return this.client.removeSavedSearch(savedSearchId);
  }

  async restoreSavedSearch(savedSearchId: string): Promise<SavedSearchWire> {
    if (!this.client.restoreSavedSearch) throw new Error("This is not available here yet.");
    return this.client.restoreSavedSearch(savedSearchId);
  }

  private conversation(
    c: ConversationSummaryWire,
    folder: Pick<MailFolderWire, "id" | "accountId">,
    own: Set<string>,
  ): Conversation {
    for (const p of c.participants) this.people?.add(p);
    const everyone = c.participants.map(person);
    const others = everyone.filter((p) => !own.has(p.address.toLowerCase()));
    const draft = c.draft && typeof c.draft.messageId === "string" ? c.draft : null;
    // Read defensively: older servers do not send it.
    const sent: unknown = draft ? (draft as { sent?: unknown }).sent : null;
    return {
      // The Drafts folder lists one row per draft message: two drafts (both copies of a
      // draft changed elsewhere, two replies) may share a conversation, so the row is
      // named by its draft (`draftRowId`).
      id: draft ? draftRowId(c.id, draft.messageId) : c.id,
      accountId: folder.accountId,
      folderId: folder.id,
      subject: c.subject?.trim() || "(No Subject)",
      participants: others.length > 0 ? others : everyone,
      lastDate: fromSeconds(c.latestDate),
      snippet: c.snippet ?? "",
      messageCount: c.messageCount,
      unread: c.unreadCount > 0,
      flagged: c.flagged,
      hasAttachments: c.hasAttachments,
      // Read defensively: older servers do not send the marks.
      ...(c.answered ? { answered: true } : {}),
      ...(c.forwarded ? { forwarded: true } : {}),
      // The tags whose keyword the conversation's messages carry (read defensively: older
      // servers do not send keywords).
      tagIds: [
        ...new Set(
          (Array.isArray(c.keywords) ? c.keywords : []).flatMap((k) => {
            const id = typeof k === "string" ? this.tagByKeyword.get(k.toLowerCase()) : undefined;
            return id === undefined ? [] : [id];
          }),
        ),
      ],
      ...(draft
        ? {
            draft: {
              messageId: draft.messageId,
              to: (Array.isArray(draft.to) ? draft.to : []).map(person),
              ...(sent === "kept_here" || sent === "removing" || sent === "in_sent"
                ? { sent }
                : {}),
              ...(sent === "kept_here" &&
              (draft as { sentCopyMissing?: unknown }).sentCopyMissing === true
                ? { sentCopyMissing: true }
                : {}),
            },
          }
        : {}),
    };
  }

  async getMessages(conversationId: string, options?: ReadOptions): Promise<Message[]> {
    // A Drafts row shows its own draft, not the whole conversation (Inbox messages too).
    const row = parseDraftRowId(conversationId);
    const conv = await this.client.conversation(row?.conversationId ?? conversationId, options);
    const own = row ? conv.messages.filter((m) => m.id === row.messageId) : [];
    const messages = row && own.length > 0 ? own : conv.messages;
    for (const m of messages) for (const p of [...m.from, ...m.to, ...m.cc]) this.people?.add(p);
    return messages.map((m) => {
      // Round three: read defensively until every server sends it.
      const invitation: unknown = (m as { hasInvitation?: unknown }).hasInvitation;
      return {
        id: m.id,
        conversationId: row ? conversationId : conv.id,
        from: person(m.from[0] ?? { address: "", name: "Unknown Sender" }),
        to: m.to.map(person),
        cc: m.cc.map(person),
        date: fromSeconds(m.date),
        unread: !m.flags.seen,
        bodyText: null,
        ...(m.snippet ? { snippet: m.snippet } : {}),
        attachments: [],
        ...(typeof invitation === "boolean" ? { hasInvitation: invitation } : {}),
        ...(m.flags.answered ? { answered: true } : {}),
        ...(m.flags.forwarded ? { forwarded: true } : {}),
      };
    });
  }

  async getBody(messageId: string): Promise<MessageBody> {
    const body = await this.client.body(messageId);
    return {
      text: body.text ?? null,
      hasHtml: body.hasHtml,
      html: body.html ? { ...body.html, src: this.client.htmlUrl(messageId) } : null,
      attachments: body.attachments.filter(listed).map(attachment),
      pictureFiles: body.attachments.filter(inText).map(attachment),
    };
  }

  async loadImages(messageId: string): Promise<RemoteImages> {
    const report = await this.client.loadImages(messageId);
    return { ...report, src: this.client.htmlUrl(messageId, true) };
  }

  frameSrc(messageId: string, options: FrameOptions): string | null {
    return this.client.htmlUrl(messageId, options.withImages === true, options);
  }

  getPictures(messageId: string): Promise<PictureListWire> {
    if (!this.client.pictures) return Promise.reject(new Error("Pictures are not available."));
    return this.client.pictures(messageId);
  }

  async pictureData(messageId: string, index: number): Promise<string> {
    if (!this.client.picture) throw new Error("This picture cannot be shown here.");
    return pictureDataUrl(await this.client.picture(messageId, index));
  }

  async savePicture(
    messageId: string,
    index: number,
    fileName: string,
  ): Promise<SaveOutcome | "downloaded"> {
    if (this.desktop) {
      if (!this.client.savePicture) throw new Error("This picture cannot be saved.");
      return this.client.savePicture(messageId, index);
    }
    if (!this.client.picture) throw new Error("This picture cannot be saved.");
    saveFile(await this.client.picture(messageId, index), fileName);
    return "downloaded";
  }

  async saveAllPictures(messageId: string): Promise<SaveAllOutcome | { outcome: "downloaded" }> {
    if (this.desktop) {
      if (!this.client.savePictures) throw new Error("These pictures cannot be saved.");
      return this.client.savePictures(messageId);
    }
    if (!this.client.pictureArchive) throw new Error("These pictures cannot be saved.");
    saveFile(await this.client.pictureArchive(messageId), "pictures.zip");
    return { outcome: "downloaded" };
  }

  async saveAllAttachments(
    messageId: string,
    again?: SaveAgain,
  ): Promise<SaveAllAttachmentsOutcome> {
    if (this.desktop) {
      if (!this.client.saveAttachments) throw new Error("These attachments cannot be saved.");
      return { kind: "saved", result: await this.client.saveAttachments(messageId, again) };
    }
    if (!this.client.attachmentArchive) throw new Error("These attachments cannot be saved.");
    const archive = await this.client.attachmentArchive(messageId);
    saveFile(archive.file, "attachments.zip");
    return { kind: "downloaded", leftOut: archive.leftOut.map(String) };
  }

  saveAllAttachmentsProgress(messageId: string): Promise<SaveAttachmentsProgressWire> {
    if (!this.client.saveAttachmentsProgress) return Promise.resolve({ running: false, files: [] });
    return this.client.saveAttachmentsProgress(messageId);
  }

  stopSavingAttachments(messageId: string): Promise<boolean> {
    if (!this.client.stopSavingAttachments) return Promise.resolve(false);
    return this.client.stopSavingAttachments(messageId);
  }

  trustSender(messageId: string): Promise<TrustedSenderWire> {
    if (!this.client.trustSender) return Promise.reject(new Error("Not available."));
    return this.client.trustSender(messageId);
  }

  trustedSenders(): Promise<TrustedSenderWire[]> {
    if (!this.client.trustedSenders) return Promise.resolve([]);
    return this.client.trustedSenders();
  }

  removeTrustedSender(senderId: string): Promise<void> {
    if (!this.client.removeTrustedSender) return Promise.reject(new Error("Not available."));
    return this.client.removeTrustedSender(senderId);
  }

  private download(messageId: string, attachmentId: string): Promise<Blob> {
    const index = Number(attachmentId);
    if (!/^\d+$/.test(attachmentId) || !Number.isSafeInteger(index))
      return Promise.reject(new Error("This attachment cannot be downloaded."));
    return this.client.attachment(messageId, index);
  }

  private saveToFile(messageId: string, attachmentId: string): Promise<SaveOutcome> {
    const index = Number(attachmentId);
    if (!/^\d+$/.test(attachmentId) || !Number.isSafeInteger(index) || !this.client.saveAttachment)
      return Promise.reject(new Error("This attachment cannot be saved."));
    return this.client.saveAttachment(messageId, index);
  }

  /** `POST /mail/folders/{id}/flags`; folder counts are loaded again afterwards. */
  async setFlags(
    selection: ConversationSelection,
    change: { seen?: boolean; flagged?: boolean },
  ): Promise<ActionOutcome> {
    const report = await this.client.setFlags(selection.folderId, {
      ...idsOf(selection),
      ...change,
    });
    this.folderCache = null;
    return outcomeOf(report);
  }

  /**
   * `POST /mail/folders/{id}/move` to a folder of the account by its purpose (Archive,
   * Trash, Junk, Inbox) or by its id (Move To).
   */
  async moveConversations(
    selection: ConversationSelection,
    destination: MoveDestination,
  ): Promise<ActionOutcome> {
    const report = await this.client.moveMessages(selection.folderId, {
      ...idsOf(selection),
      ...(typeof destination === "string"
        ? { target: destination }
        : { targetFolderId: destination.folderId }),
    });
    this.folderCache = null;
    return outcomeOf(report);
  }

  /**
   * `POST /mail/folders/{id}/tags`: one tag on or off, by its id (the server finds its
   * keyword; the window never sends one). Counts are loaded again afterwards.
   */
  private async putTag(
    selection: ConversationSelection,
    tagId: string,
    add: boolean,
  ): Promise<ActionOutcome> {
    if (!this.client.tagMail) throw new Error("Tags cannot be changed here.");
    const report = await this.client.tagMail(selection.folderId, {
      ...idsOf(selection),
      tagId,
      add,
    });
    this.folderCache = null;
    this.tagCache = null;
    return outcomeOf(report);
  }

  private async rulesOf(folderId: string): Promise<FolderTagRules> {
    if (!this.client.folderTagRules)
      return { known: false, readOnly: false, anyNew: true, notAccepted: [] };
    const rules = await this.client.folderTagRules(folderId);
    return {
      known: rules.known,
      readOnly: rules.readOnly,
      anyNew: rules.anyNew,
      notAccepted: rules.notAcceptedTagIds,
    };
  }

  private async newTag(name: string): Promise<Tag> {
    if (!this.client.createTag) throw new Error("Tags cannot be created here.");
    const change = await this.client.createTag(name);
    this.keepTags(change.list);
    const made = change.list.tags.find((t) => t.id === change.tagId);
    if (!made) throw new Error("The tag was created, but the list does not show it yet.");
    return tagOf(made);
  }

  /** The server's `maxActionMessages`, from the limits shared with the composer. */
  actionLimit(): Promise<number> {
    return this.limits().then((l) => l.maxActionMessages);
  }

  getContact(): Promise<Contact | null> {
    return Promise.resolve(null);
  }

  getAgenda(): Promise<AgendaItem[]> {
    return Promise.resolve([]);
  }

  getRecentConversations(): Promise<Conversation[]> {
    return Promise.resolve([]);
  }

  /**
   * Syncs every account, one after the other, and sums up what happened. On the desktop an
   * account whose saved password is refused is skipped and the others still sync; the sync
   * chip then says "Password Needed" (from the account list).
   */
  async sync(): Promise<SyncReport> {
    const { accounts } = await this.loadAccounts();
    let newMessages = 0;
    let failedFolders = 0;
    let running = false;
    let partial = false;
    for (const account of accounts) {
      const result: SyncResult = await this.client.syncAccount(account.id);
      switch (result.kind) {
        case "completed":
          newMessages += result.newMessages;
          failedFolders += result.failedFolders;
          partial ||= result.partial;
          break;
        case "running":
        case "busy":
          running = true;
          break;
        case "throttled":
          return {
            kind: "failed",
            message: `Synced too often. Try again in ${String(result.retryAfterSeconds)} seconds.`,
          };
        case "failed":
          if (this.desktop && result.passwordRefused === true) break;
          return { kind: "failed", message: result.message };
      }
    }
    return running
      ? { kind: "running" }
      : { kind: "completed", newMessages, failedFolders, partial };
  }
}
