/**
 * The desktop app's mail client: the embedded engine through Tauri's `invoke`.
 *
 * Every mail operation is one command (`apps/desktop/src-tauri/src/commands/`) that
 * stands for one route of the server, with the same result shapes and the same error
 * body (`{ code, message, fields?, retryAfterSeconds? }`) plus the HTTP `status` the
 * server would have used. So each answer becomes a `Reply` and is read by the same
 * `ReplyMailClient` as the browser's: the client shows the same texts and makes the
 * same decisions (retry a send with the same key, "busy", "throttled"…) on both.
 *
 * Differences from the server:
 *
 * - Ids are integers in the commands' arguments (they stay strings everywhere else). An
 *   id that is not a positive whole number is answered here, as the server answers it:
 *   404 `not_found`.
 * - HTML mail's frame document comes from the app's own scheme (`htmlUrl`:
 *   `http://wemailit-mail.localhost/{id}` on Windows, `wemailit-mail://localhost/{id}`
 *   elsewhere; `{id}-images` with the pictures Load Images fetched), not from
 *   `/mail/messages/{id}/html`.
 * - Attachments are not handed to the page: `saveAttachment` asks the app to save one,
 *   and the app shows its own Save dialog and writes the file (`mail_save_attachment`).
 *   Pictures sent inside a message are saved the same way (`mail_save_picture`), and
 *   Save All asks for a folder (`mail_save_pictures`); only the pictures shown in the
 *   viewer reach the page, as bytes the app typed (`mail_picture_data`).
 * - A refused password is not fixed by signing in again (`DESKTOP_MAIL_TEXTS`).
 */

import {
  errorCode,
  mailFailure,
  ReplyMailClient,
  type MailExchange,
  type MailTexts,
  type Reply,
  type ReminderStateRequestWire,
} from "./http.ts";
import {
  ApiError,
  type CalendarSettingsWire,
  type TagColorWire,
  type TagMailRequestWire,
  type EventAnswerRequestWire,
  type FreeBusyRequestWire,
  type EventChangeWire,
  type EventDeleteRequestWire,
  type EventTransferRequestWire,
  type SeriesSplitRequestWire,
  type TransferChoice,
  type InvitationAnswerRequestWire,
  type InvitationAddRequestWire,
  type InvitationChangeRequestWire,
  type EventFieldsWire,
  type ContactFieldsWire,
  type ContactQueryWire,
  type ContactsExportTarget,
  type CalendarExportRequestWire,
  type ListChangeWire,
  type ListMemberRequestWire,
  type MergeRequestWire,
  type ChooseDraftCopyRequestWire,
  type DraftsFolderRequestWire,
  type EventRangeRequest,
  type EventSearchRequest,
  type ReadOptions,
  type SaveDraftRequestWire,
  type FilterApplyRequestWire,
  type FiltersSaveRequestWire,
  type VacationSaveRequestWire,
  type FlagsRequestWire,
  type FrameOptions,
  type MoveRequestWire,
  type SaveOutcome,
  type SearchParamsWire,
  type ServerSearchParamsWire,
  type OpenServerHitParamsWire,
  type SavedSearchQueryWire,
  type SenderQueryWire,
  type SendRequestWire,
  type SubscribeRequestWire,
  type SubscriptionRefresh,
  type SyncChoice,
} from "./types.ts";
import { type SignatureOp, signatureCommand } from "./signatures.ts";
import { type LaterOp, laterCommand } from "./later.ts";
import { TauriAccountsClient, type DesktopAccountsClient } from "./tauriAccounts.ts";
import { TauriLinkClient, type DesktopLinkClient } from "./tauriLink.ts";

/** Calls one command; resolves with its result, rejects with its error. */
export type Invoke = (command: string, args: Record<string, unknown>) => Promise<unknown>;

/** Tauri's address of a path on a custom scheme (`convertFileSrc`). */
export type ConvertFileSrc = (path: string, protocol: string) => string;

/** The app's scheme for HTML mail (`apps/desktop/src-tauri/src/mail_frame.rs`). */
export const MAIL_FRAME_SCHEME = "wemailit-mail";

/** Wire: `startup_status`. `message` is a fixed text that can be shown as it is. */
export type StartupStatusWire =
  | { status: "ok"; dataDir: string }
  | { status: "error"; kind: string; message: string; dataDir: string | null };

export const DESKTOP_MAIL_TEXTS: MailTexts = {
  authenticationFailed:
    "The mail server no longer accepts the password saved on this computer for this account.",
  sendAuthenticationFailed:
    "The mail server no longer accepts the password saved on this computer for this account. Nothing was sent.",
  imagesBusy: "Images were not loaded: WeMailIt is busy.",
};

const tauriInvoke: Invoke = async (command, args) => {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke(command, args);
};

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** A command's error: the server's error body with the status it would have used. */
function isCommandError(value: unknown): value is { status: number; code: string } {
  return (
    isObject(value) &&
    typeof value.status === "number" &&
    Number.isInteger(value.status) &&
    value.status >= 400 &&
    value.status <= 599 &&
    typeof value.code === "string"
  );
}

const reply = (status: number, body: unknown): Reply => ({ status, headers: new Headers(), body });

/** What the server answers for an id it cannot read. */
const NOT_FOUND = reply(404, { code: "not_found", message: "Not found." });

/** Thrown inside the exchange for an unreadable id; answered as `NOT_FOUND`. */
class BadId extends Error {}

/** A server id (a string) as a command argument: a positive whole number. */
function id(value: string): number {
  if (!/^[1-9][0-9]{0,15}$/.test(value)) throw new BadId();
  const n = Number(value);
  if (!Number.isSafeInteger(n)) throw new BadId();
  return n;
}

function ids(values: string[] | undefined): number[] | undefined {
  return values?.map(id);
}

/** A list member as the commands take it (the contact's id as a number). */
function memberArg(m: ListMemberRequestWire): Record<string, unknown> {
  if ("contactId" in m) return { contactId: id(m.contactId) };
  return m.name === undefined ? { address: m.address } : { address: m.address, name: m.name };
}

/**
 * The commands as a `MailExchange`. A rejection that is not a command's error (Tauri
 * refused the call, the app is closing) is a 500 for reads and changes; for a send it
 * is thrown, because the send may or may not have started (`ambiguous`: retried with
 * the same key, which never sends twice).
 */
export class TauriMailExchange implements MailExchange {
  constructor(private readonly invoke: Invoke = tauriInvoke) {}

  private async call(
    command: string,
    args: () => Record<string, unknown>,
    unknownThrows = false,
  ): Promise<Reply> {
    let built: Record<string, unknown>;
    try {
      built = args();
    } catch (err) {
      if (err instanceof BadId) return NOT_FOUND;
      throw err;
    }
    try {
      return reply(200, await this.invoke(command, built));
    } catch (err) {
      if (isCommandError(err)) return reply(err.status, err);
      if (unknownThrows) throw err;
      return reply(500, { code: "internal", message: "The desktop app did not answer." });
    }
  }

  accounts(): Promise<Reply> {
    return this.call("mail_accounts", () => ({}));
  }

  folders(accountId: string): Promise<Reply> {
    return this.call("mail_folders", () => ({ accountId: id(accountId) }));
  }

  conversations(folderId: string, page: { offset: number; limit: number }): Promise<Reply> {
    return this.call("mail_conversations", () => ({
      folderId: id(folderId),
      offset: page.offset,
      limit: page.limit,
    }));
  }

  /** Always this computer's copy, linked or not (design/mockups/search.html D27). */
  search(request: SearchParamsWire): Promise<Reply> {
    return this.call("mail_search", () => {
      const { accountId, folderId, folderIds, ...rest } = request;
      return {
        request: {
          ...rest,
          ...(accountId === undefined ? {} : { accountId: id(accountId) }),
          ...(folderId === undefined ? {} : { folderId: id(folderId) }),
          ...(folderIds === undefined ? {} : { folderIds: ids(folderIds) }),
        },
      };
    });
  }

  searchServer(request: ServerSearchParamsWire): Promise<Reply> {
    return this.call("mail_search_server", () => {
      const { accountId, folderId, ...rest } = request;
      return {
        request: {
          ...rest,
          accountId: id(accountId),
          ...(folderId === undefined ? {} : { folderId: id(folderId) }),
        },
      };
    });
  }

  openServerHit(request: OpenServerHitParamsWire): Promise<Reply> {
    return this.call("mail_search_server_open", () => ({
      request: {
        folderId: id(request.folderId),
        uidvalidity: request.uidvalidity,
        uid: request.uid,
      },
    }));
  }

  // Saved searches (D24): kept on this computer, not synced with a linked server.

  savedSearches(): Promise<Reply> {
    return this.call("mail_saved_searches", () => ({}));
  }

  createSavedSearch(request: { name: string; query: SavedSearchQueryWire }): Promise<Reply> {
    return this.call("mail_saved_search_create", () => ({ request }));
  }

  changeSavedSearch(
    savedSearchId: string,
    request: { name?: string; query?: SavedSearchQueryWire },
  ): Promise<Reply> {
    return this.call("mail_saved_search_change", () => ({
      savedSearchId: id(savedSearchId),
      request,
    }));
  }

  removeSavedSearch(savedSearchId: string): Promise<Reply> {
    return this.call("mail_saved_search_remove", () => ({ savedSearchId: id(savedSearchId) }));
  }

  restoreSavedSearch(savedSearchId: string): Promise<Reply> {
    return this.call("mail_saved_search_restore", () => ({ savedSearchId: id(savedSearchId) }));
  }

  conversation(conversationId: string): Promise<Reply> {
    return this.call("mail_conversation", () => ({ conversationId: id(conversationId) }));
  }

  body(messageId: string): Promise<Reply> {
    return this.call("mail_body", () => ({ messageId: id(messageId) }));
  }

  loadImages(messageId: string): Promise<Reply> {
    return this.call("mail_load_images", () => ({ messageId: id(messageId) }));
  }

  /** The bytes never reach the page in the desktop app: see `saveAttachment`. */
  attachment(): Promise<Reply & { file: Blob | null }> {
    return Promise.resolve({
      ...reply(501, {
        code: "not_available_yet",
        message: DESKTOP_DOWNLOAD_TEXT,
      }),
      file: null,
    });
  }

  /** The app shows its Save dialog and writes the file; only the two ids travel. */
  saveAttachment(messageId: string, index: number): Promise<Reply> {
    return this.call("mail_save_attachment", () => {
      if (!Number.isSafeInteger(index) || index < 0) throw new BadId();
      return { messageId: id(messageId), index };
    });
  }

  pictures(messageId: string): Promise<Reply> {
    return this.call("mail_pictures", () => ({ messageId: id(messageId) }));
  }

  /**
   * `mail_picture_data`: one picture for the viewer and the tiles, `{ contentType, data }`
   * (base64), only for a picture the app typed by its bytes as PNG, JPEG, GIF or WebP.
   * The page decides the type again from the bytes before it shows it.
   */
  async picture(messageId: string, index: number): Promise<Reply & { file: Blob | null }> {
    const answer = await this.call("mail_picture_data", () => {
      if (!Number.isSafeInteger(index) || index < 0) throw new BadId();
      return { messageId: id(messageId), index };
    });
    const body = answer.body;
    if (
      answer.status === 200 &&
      isObject(body) &&
      typeof body.contentType === "string" &&
      typeof body.data === "string"
    ) {
      try {
        const binary = atob(body.data);
        const bytes = new Uint8Array(binary.length);
        for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
        return { ...answer, file: new Blob([bytes], { type: body.contentType }) };
      } catch {
        return { ...reply(500, { code: "internal", message: "Unexpected answer." }), file: null };
      }
    }
    return { ...answer, file: null };
  }

  /** Save All in the desktop app is a folder of files (`savePictures`), never a ZIP. */
  pictureArchive(): Promise<Reply & { file: Blob | null }> {
    return Promise.resolve({
      ...reply(501, { code: "not_available_yet", message: DESKTOP_DOWNLOAD_TEXT }),
      file: null,
    });
  }

  /** The app's Save dialog for one picture; only the two ids travel. */
  savePicture(messageId: string, index: number): Promise<Reply> {
    return this.call("mail_save_picture", () => {
      if (!Number.isSafeInteger(index) || index < 0) throw new BadId();
      return { messageId: id(messageId), index };
    });
  }

  /** Save All: the app asks for a folder and writes every picture into it. */
  savePictures(messageId: string): Promise<Reply> {
    return this.call("mail_save_pictures", () => ({ messageId: id(messageId) }));
  }

  /** Save All for attachments in the desktop app is a folder of files, never a ZIP. */
  attachmentArchive(): Promise<Reply & { file: Blob | null }> {
    return this.pictureArchive();
  }

  /**
   * Save All for attachments: the app asks for a folder and writes each attachment into it.
   * Only the message (and, for Try Again, which folder) travels: never names or paths.
   */
  saveAttachments(messageId: string, again?: "same_folder" | "other_folder"): Promise<Reply> {
    return this.call("mail_save_attachments", () => ({
      messageId: id(messageId),
      ...(again ? { again } : {}),
    }));
  }

  saveAttachmentsProgress(messageId: string): Promise<Reply> {
    return this.call("mail_save_attachments_progress", () => ({ messageId: id(messageId) }));
  }

  stopSavingAttachments(messageId: string): Promise<Reply> {
    return this.call("mail_save_attachments_stop", () => ({ messageId: id(messageId) }));
  }

  trustSender(messageId: string): Promise<Reply> {
    return this.call("mail_trust_sender", () => ({ messageId: id(messageId) }));
  }

  trustedSenders(): Promise<Reply> {
    return this.call("mail_trusted_senders", () => ({}));
  }

  removeTrustedSender(senderId: string): Promise<Reply> {
    return this.call("mail_remove_trusted_sender", () => ({ senderId: id(senderId) }));
  }

  // Signatures and templates (D24, D25): kept on this computer, not synced with a server.

  signatures(op: SignatureOp): Promise<Reply> {
    const command = signatureCommand(op);
    return this.call(command.name, () => command.args as Record<string, unknown>);
  }

  // Send Later and Snooze (D9, D10): sent and woken by this app while it runs.

  later(op: LaterOp): Promise<Reply> {
    // Nothing is ever Held For Your Check in the desktop app: Resume All resumes nothing.
    if (op.op === "resumeHeld") return Promise.resolve(reply(200, { items: [] }));
    const command = laterCommand(op);
    return this.call(command.name, () => command.args);
  }

  // Tags (D5): the list is kept on this computer, not synced with a linked server.

  tags(): Promise<Reply> {
    return this.call("mail_tags", () => ({}));
  }

  createTag(request: { name: string; color?: TagColorWire }): Promise<Reply> {
    return this.call("mail_tag_create", () => ({ request }));
  }

  changeTag(tagId: string, request: { name?: string; color?: TagColorWire }): Promise<Reply> {
    return this.call("mail_tag_change", () => ({ tagId: id(tagId), request }));
  }

  removeTag(tagId: string): Promise<Reply> {
    return this.call("mail_tag_remove", () => ({ tagId: id(tagId) }));
  }

  restoreTag(tagId: string): Promise<Reply> {
    return this.call("mail_tag_restore", () => ({ tagId: id(tagId) }));
  }

  adoptTag(request: { keyword: string; color?: TagColorWire }): Promise<Reply> {
    return this.call("mail_tag_adopt", () => ({ request }));
  }

  addCommonTags(): Promise<Reply> {
    return this.call("mail_tags_common", () => ({}));
  }

  tagMail(folderId: string, request: TagMailRequestWire): Promise<Reply> {
    return this.call("mail_tag_mail", () => ({
      folderId: id(folderId),
      request: {
        messageIds: ids(request.messageIds) ?? [],
        conversationIds: ids(request.conversationIds) ?? [],
        tagId: id(request.tagId),
        add: request.add,
      },
    }));
  }

  folderTagRules(folderId: string): Promise<Reply> {
    return this.call("mail_folder_tag_rules", () => ({ folderId: id(folderId) }));
  }

  tagConversations(tagId: string, page: { offset: number; limit: number }): Promise<Reply> {
    return this.call("mail_tag_conversations", () => ({
      tagId: id(tagId),
      offset: page.offset,
      limit: page.limit,
    }));
  }

  tagPlaces(tagId: string): Promise<Reply> {
    return this.call("mail_tag_places", () => ({ tagId: id(tagId) }));
  }

  setFlags(folderId: string, request: FlagsRequestWire): Promise<Reply> {
    return this.call("mail_set_flags", () => ({
      folderId: id(folderId),
      request: {
        ...request,
        messageIds: ids(request.messageIds),
        conversationIds: ids(request.conversationIds),
      },
    }));
  }

  moveMessages(folderId: string, request: MoveRequestWire): Promise<Reply> {
    return this.call("mail_move", () => ({
      folderId: id(folderId),
      request: {
        ...request,
        messageIds: ids(request.messageIds),
        conversationIds: ids(request.conversationIds),
        targetFolderId:
          request.targetFolderId === undefined ? undefined : id(request.targetFolderId),
      },
    }));
  }

  limits(): Promise<Reply> {
    return this.call("mail_limits", () => ({}));
  }

  send(accountId: string, request: SendRequestWire): Promise<Reply> {
    return this.call(
      "mail_send",
      () => ({
        accountId: id(accountId),
        request: {
          ...request,
          // An unreadable link is the server's "link not found" (id 0 is never found).
          link: request.link
            ? { kind: request.link.kind, messageId: linkId(request.link.messageId) }
            : request.link,
          // An unreadable saved draft is the server's "draft not found", like the link.
          ...(request.draft
            ? {
                draft: {
                  messageId: linkId(request.draft.messageId),
                  draftId: request.draft.draftId,
                  keptAttachments: request.draft.keptAttachments,
                  ...(request.draft.keptPictures
                    ? { keptPictures: request.draft.keptPictures }
                    : {}),
                },
              }
            : {}),
        },
      }),
      true,
    );
  }

  sentCopy(accountId: string, idempotencyKey: string): Promise<Reply> {
    return this.call("mail_sent_copy", () => ({ accountId: id(accountId), idempotencyKey }));
  }

  draftsFolder(accountId: string): Promise<Reply> {
    return this.call("mail_drafts_folder", () => ({ accountId: id(accountId) }));
  }

  setDraftsFolder(accountId: string, request: DraftsFolderRequestWire): Promise<Reply> {
    return this.call("mail_set_drafts_folder", () => ({
      accountId: id(accountId),
      request: {
        action: request.action,
        // An unreadable folder is the server's "folder not found" (id 0 is never found).
        ...(request.folderId === undefined ? {} : { folderId: linkId(request.folderId) }),
      },
    }));
  }

  /** Throws when the app did not answer, so the save is kept and tried again. */
  saveDraft(accountId: string, request: SaveDraftRequestWire): Promise<Reply> {
    return this.call(
      "mail_save_draft",
      () => ({
        accountId: id(accountId),
        request: {
          ...request,
          ...(request.savedCopyId === undefined
            ? {}
            : { savedCopyId: linkId(request.savedCopyId) }),
          link: request.link
            ? { kind: request.link.kind, messageId: linkId(request.link.messageId) }
            : request.link,
        },
      }),
      true,
    );
  }

  openDraft(messageId: string): Promise<Reply> {
    return this.call("mail_open_draft", () => ({ messageId: id(messageId) }));
  }

  chooseDraftCopy(messageId: string, request: ChooseDraftCopyRequestWire): Promise<Reply> {
    return this.call("mail_choose_draft_copy", () => ({
      messageId: id(messageId),
      request: {
        draftId: request.draftId,
        // An unreadable id is the server's "not found" (id 0 is never found).
        otherCopyId: linkId(request.otherCopyId),
        keep: request.keep,
      },
    }));
  }

  /** Throws when the app did not answer, so the same key is tried again. */
  saveDraftToSent(messageId: string, idempotencyKey: string): Promise<Reply> {
    return this.call(
      "mail_save_draft_to_sent",
      () => ({ messageId: id(messageId), request: { idempotencyKey } }),
      true,
    );
  }

  syncAccount(accountId: string): Promise<Reply> {
    return this.call("mail_sync_account", () => ({ accountId: id(accountId) }));
  }

  syncSettings(): Promise<Reply> {
    return this.call("mail_sync_settings", () => ({}));
  }

  setSyncSettings(choice: SyncChoice): Promise<Reply> {
    return this.call("mail_set_sync_settings", () => ({ request: { choice } }));
  }

  syncStatus(): Promise<Reply> {
    return this.call("mail_sync_status", () => ({}));
  }

  filters(accountId: string): Promise<Reply> {
    return this.call("mail_filters", () => ({ accountId: id(accountId) }));
  }

  saveFilters(accountId: string, request: FiltersSaveRequestWire): Promise<Reply> {
    return this.call("mail_save_filters", () => ({
      accountId: id(accountId),
      request: { version: request.version, rules: request.rules },
    }));
  }

  vacation(accountId: string): Promise<Reply> {
    return this.call("mail_vacation", () => ({ accountId: id(accountId) }));
  }

  saveVacation(accountId: string, request: VacationSaveRequestWire): Promise<Reply> {
    return this.call("mail_save_vacation", () => ({
      accountId: id(accountId),
      request: {
        version: request.version,
        timeZone: request.timeZone,
        vacation: {
          enabled: request.vacation.enabled,
          startDate: request.vacation.startDate,
          endDate: request.vacation.endDate,
          subject: request.vacation.subject,
          message: request.vacation.message,
          days: request.vacation.days,
          addresses: request.vacation.addresses,
        },
      },
    }));
  }

  applyFilter(accountId: string, request: FilterApplyRequestWire): Promise<Reply> {
    return this.call("mail_apply_filter", () => ({
      accountId: id(accountId),
      request: { mode: request.mode, rule: request.rule },
    }));
  }

  addressBooks(): Promise<Reply> {
    return this.call("mail_address_books", () => ({}));
  }

  syncContacts(accountId: string): Promise<Reply> {
    return this.call("mail_contacts_sync", () => ({ accountId: id(accountId) }));
  }

  contactsSyncStatus(accountId: string): Promise<Reply> {
    return this.call("mail_contacts_sync_status", () => ({ accountId: id(accountId) }));
  }

  queryContacts(request: ContactQueryWire): Promise<Reply> {
    return this.call("mail_contacts_query", () => ({
      request: {
        ...request,
        accountId: request.accountId === undefined ? undefined : id(request.accountId),
        bookId: request.bookId === undefined ? undefined : id(request.bookId),
      },
    }));
  }

  contact(contactId: string): Promise<Reply> {
    return this.call("mail_contact", () => ({ contactId: id(contactId) }));
  }

  completeAddresses(request: { q: string; limit?: number }): Promise<Reply> {
    return this.call("mail_contacts_complete", () => ({ request }));
  }

  checkSenders(request: { senders: SenderQueryWire[] }): Promise<Reply> {
    return this.call("mail_contacts_senders", () => ({ request }));
  }

  forgetRecent(request: { address?: string; all?: boolean }): Promise<Reply> {
    return this.call("mail_contacts_forget_recent", () => ({ request }));
  }

  contactRecipients(request: { ids: string[] }): Promise<Reply> {
    return this.call("mail_contacts_recipients", () => ({ request: { ids: request.ids.map(id) } }));
  }

  createContact(bookId: string, request: { fields: ContactFieldsWire }): Promise<Reply> {
    return this.call("mail_contact_create", () => ({
      bookId: id(bookId),
      request: { fields: request.fields },
    }));
  }

  updateContact(
    contactId: string,
    request: { revision: string; base: ContactFieldsWire; fields: ContactFieldsWire },
  ): Promise<Reply> {
    return this.call("mail_contact_update", () => ({
      contactId: id(contactId),
      request: { revision: request.revision, base: request.base, fields: request.fields },
    }));
  }

  deleteContacts(request: { ids: string[] }): Promise<Reply> {
    return this.call("mail_contacts_delete", () => ({ request: { ids: request.ids.map(id) } }));
  }

  copyContact(contactId: string, request: { bookId: string }): Promise<Reply> {
    return this.call("mail_contact_copy", () => ({
      contactId: id(contactId),
      request: { bookId: id(request.bookId) },
    }));
  }

  deletedContacts(): Promise<Reply> {
    return this.call("mail_contacts_deleted", () => ({}));
  }

  restoreContacts(request: { ids: string[] }): Promise<Reply> {
    return this.call("mail_contacts_restore", () => ({ request: { ids: request.ids.map(id) } }));
  }

  /** The app asks where to save with its own Save dialog and writes the file. */
  exportContacts(request: ContactsExportTarget): Promise<Reply> {
    return this.call("mail_contacts_export", () => ({
      request: "ids" in request ? { ids: request.ids.map(id) } : { bookId: id(request.bookId) },
    }));
  }

  createList(
    bookId: string,
    request: { name: string; members: ListMemberRequestWire[] },
  ): Promise<Reply> {
    return this.call("mail_list_create", () => ({
      bookId: id(bookId),
      request: { name: request.name, members: request.members.map(memberArg) },
    }));
  }

  updateList(listId: string, request: ListChangeWire): Promise<Reply> {
    return this.call("mail_list_update", () => {
      const out: Record<string, unknown> = {};
      if (request.revision !== undefined && request.revision !== null)
        out.revision = request.revision;
      if (request.name !== undefined && request.name !== null) out.name = request.name;
      if (request.add !== undefined) out.add = request.add.map(memberArg);
      if (request.remove !== undefined) out.remove = request.remove;
      return { listId: id(listId), request: out };
    });
  }

  undoListChange(undoId: string): Promise<Reply> {
    return this.call("mail_list_undo", () => ({ changeId: id(undoId) }));
  }

  copyList(listId: string, request: { bookId: string }): Promise<Reply> {
    return this.call("mail_list_copy", () => ({
      listId: id(listId),
      request: { bookId: id(request.bookId) },
    }));
  }

  contactLists(contactId: string): Promise<Reply> {
    return this.call("mail_contact_lists", () => ({ contactId: id(contactId) }));
  }

  contactDuplicates(
    accountId: string,
    hidden: boolean,
    _options?: unknown,
    contactId?: string,
  ): Promise<Reply> {
    return this.call("mail_contact_duplicates", () =>
      contactId === undefined
        ? { accountId: id(accountId), hidden }
        : { accountId: id(accountId), hidden, contactId: id(contactId) },
    );
  }

  hideDuplicates(request: { contactIds: string[]; hide: boolean }): Promise<Reply> {
    return this.call("mail_hide_duplicates", () => ({
      request: { contactIds: request.contactIds.map(id), hide: request.hide },
    }));
  }

  mergePreview(request: { contactIds: string[] }): Promise<Reply> {
    return this.call("mail_merge_preview", () => ({
      request: { contactIds: request.contactIds.map(id) },
    }));
  }

  mergeContacts(request: MergeRequestWire): Promise<Reply> {
    return this.call("mail_merge_contacts", () => {
      const c = request.choices ?? {};
      const choice = (v: string | null | undefined) =>
        v === undefined || v === null ? undefined : id(v);
      const choices: Record<string, unknown> = {};
      for (const [key, value] of [
        ["nameId", c.nameId],
        ["nicknameId", c.nicknameId],
        ["companyId", c.companyId],
        ["birthdayId", c.birthdayId],
        ["noteId", c.noteId],
        ["photoId", c.photoId],
      ] as const) {
        const v = choice(value);
        if (v !== undefined) choices[key] = v;
      }
      if (c.bothNotes) choices.bothNotes = true;
      return {
        request: {
          keepId: id(request.keepId),
          otherIds: request.otherIds.map(id),
          revisions: request.revisions.map((r) => ({
            contactId: id(r.contactId),
            revision: r.revision,
          })),
          choices,
          copyOnly: request.copyOnly === true,
        },
      };
    });
  }

  finishMerge(mergeId: string): Promise<Reply> {
    return this.call("mail_merge_finish", () => ({ mergeId: id(mergeId) }));
  }

  undoMerge(mergeId: string): Promise<Reply> {
    return this.call("mail_merge_undo", () => ({ mergeId: id(mergeId) }));
  }

  calendars(): Promise<Reply> {
    return this.call("mail_calendars", () => ({}));
  }

  syncCalendars(accountId: string): Promise<Reply> {
    return this.call("mail_calendar_sync", () => ({ accountId: id(accountId) }));
  }

  calendarSyncStatus(accountId: string): Promise<Reply> {
    return this.call("mail_calendar_sync_status", () => ({ accountId: id(accountId) }));
  }

  setCalendarShown(calendarId: string, request: { shown: boolean }): Promise<Reply> {
    return this.call("mail_calendar_set_shown", () => ({
      calendarId: id(calendarId),
      request: { shown: request.shown },
    }));
  }

  events(range: EventRangeRequest): Promise<Reply> {
    return this.call("mail_calendar_events", () => ({
      from: range.from,
      to: range.to,
      timeZone: range.timeZone,
      // Sent only when asked, as the server's query.
      ...(range.showDeclined === true ? { showDeclined: true } : {}),
    }));
  }

  event(eventId: string): Promise<Reply> {
    return this.call("mail_calendar_event", () => ({ eventId: id(eventId) }));
  }

  async searchEvents(request: EventSearchRequest, options?: ReadOptions): Promise<Reply> {
    const signal = options?.signal;
    const stop = () => {
      if (signal?.aborted === true) throw new ApiError("Aborted", 0, "aborted");
    };
    stop();
    const reply = await this.call("mail_calendar_search", () => ({
      request: {
        q: request.q,
        timeZone: request.timeZone,
        ...(request.showDeclined === true ? { showDeclined: true } : {}),
      },
    }));
    // A command cannot be stopped from here: the answer of a search replaced by a newer one
    // is dropped, as an aborted request is.
    stop();
    return reply;
  }

  eventEditor(eventId: string, occurrence: number | null): Promise<Reply> {
    return this.call("mail_calendar_event_editor", () => ({
      eventId: id(eventId),
      ...(occurrence === null ? {} : { occurrence }),
    }));
  }

  createEvent(calendarId: string, request: { fields: EventFieldsWire }): Promise<Reply> {
    return this.call("mail_calendar_event_create", () => ({
      calendarId: id(calendarId),
      request: { fields: request.fields },
    }));
  }

  updateEvent(eventId: string, request: EventChangeWire): Promise<Reply> {
    return this.call("mail_calendar_event_update", () => ({
      eventId: id(eventId),
      request: {
        occurrence: request.occurrence ?? null,
        revision: request.revision,
        base: request.base,
        fields: request.fields,
      },
    }));
  }

  deleteEvent(eventId: string, request: EventDeleteRequestWire): Promise<Reply> {
    return this.call("mail_calendar_event_delete", () => ({
      eventId: id(eventId),
      request: {
        occurrence: request.occurrence ?? null,
        series: request.series,
        revision: request.revision,
        tell: request.tell ?? true,
      },
    }));
  }

  transferEvent(eventId: string, request: EventTransferRequestWire): Promise<Reply> {
    return this.call("mail_calendar_event_transfer", () => ({
      eventId: id(eventId),
      request: {
        calendarId: id(request.calendarId),
        mode: request.mode,
        ...(request.revision === undefined || request.revision === null
          ? {}
          : { revision: request.revision }),
      },
    }));
  }

  splitSeries(eventId: string, request: SeriesSplitRequestWire): Promise<Reply> {
    return this.call("mail_calendar_event_split", () => ({
      eventId: id(eventId),
      request: {
        occurrence: request.occurrence,
        revision: request.revision,
        base: request.base,
        fields: request.fields,
      },
    }));
  }

  openTransfers(): Promise<Reply> {
    return this.call("mail_calendar_transfers", () => ({}));
  }

  resolveTransfer(transferId: string, request: { choice: TransferChoice }): Promise<Reply> {
    return this.call("mail_calendar_transfer_resolve", () => ({
      transferId: id(transferId),
      request: { choice: request.choice },
    }));
  }

  answerEvent(eventId: string, request: EventAnswerRequestWire): Promise<Reply> {
    return this.call("mail_calendar_event_answer", () => ({
      eventId: id(eventId),
      request: {
        answer: request.answer,
        revision: request.revision,
        sendReply: request.sendReply,
        // Answer As (Meetings D3, review M1): only when the person chose it.
        ...(request.answerAsSelf === true ? { answerAsSelf: true } : {}),
      },
    }));
  }

  async freeBusy(
    calendarId: string,
    request: FreeBusyRequestWire,
    options?: ReadOptions,
  ): Promise<Reply> {
    const signal = options?.signal;
    const stop = () => {
      if (signal?.aborted === true) throw new ApiError("Aborted", 0, "aborted");
    };
    stop();
    const reply = await this.call("mail_calendar_free_busy", () => ({
      calendarId: id(calendarId),
      request: { people: request.people, from: request.from, to: request.to },
    }));
    // A command cannot be stopped from here: the answer of a question replaced by a newer
    // one is dropped, as an aborted request is.
    stop();
    return reply;
  }

  messageInvitation(messageId: string, timeZone?: string): Promise<Reply> {
    return this.call("mail_message_invitation", () => ({
      messageId: id(messageId),
      ...(timeZone === undefined ? {} : { timeZone }),
    }));
  }

  answerInvitation(messageId: string, request: InvitationAnswerRequestWire): Promise<Reply> {
    return this.call("mail_message_invitation_answer", () => ({
      messageId: id(messageId),
      request: {
        answer: request.answer,
        sendReply: request.sendReply,
        comment: request.comment,
        // Ids in a command's body are whole numbers too (as `restoreEvents`).
        calendarId: request.calendarId === null ? null : id(request.calendarId),
        revision: request.revision,
        ...(request.answerAsSelf === true ? { answerAsSelf: true } : {}),
      },
    }));
  }

  addInvitation(messageId: string, request: InvitationAddRequestWire): Promise<Reply> {
    return this.call("mail_message_invitation_add", () => ({
      messageId: id(messageId),
      request: { calendarId: id(request.calendarId) },
    }));
  }

  updateInvitation(messageId: string, request: InvitationChangeRequestWire): Promise<Reply> {
    return this.call("mail_message_invitation_update", () => ({
      messageId: id(messageId),
      request: changeRequest(request),
    }));
  }

  removeInvitation(messageId: string, request: InvitationChangeRequestWire): Promise<Reply> {
    return this.call("mail_message_invitation_remove", () => ({
      messageId: id(messageId),
      request: changeRequest(request),
    }));
  }

  deletedEvents(): Promise<Reply> {
    return this.call("mail_calendar_deleted", () => ({}));
  }

  restoreEvents(request: { ids: string[]; inviteAgain?: boolean }): Promise<Reply> {
    return this.call("mail_calendar_restore", () => ({
      request: {
        ids: request.ids.map(id),
        ...(request.inviteAgain === true ? { inviteAgain: true } : {}),
      },
    }));
  }

  calendarSettings(): Promise<Reply> {
    return this.call("mail_calendar_settings", () => ({}));
  }

  setCalendarSettings(request: CalendarSettingsWire): Promise<Reply> {
    return this.call("mail_calendar_set_settings", () => ({ request }));
  }

  reminders(range: EventRangeRequest): Promise<Reply> {
    return this.call("mail_calendar_reminders", () => ({
      from: range.from,
      to: range.to,
      timeZone: range.timeZone,
    }));
  }

  setReminderState(request: ReminderStateRequestWire): Promise<Reply> {
    return this.call("mail_calendar_reminder_state", () => ({
      request: {
        eventId: id(request.eventId),
        occurrence: request.occurrence,
        action: request.action,
        ...(request.until === undefined ? {} : { until: request.until }),
      },
    }));
  }

  subscribeCalendar(accountId: string, request: SubscribeRequestWire): Promise<Reply> {
    return this.call("mail_calendar_subscribe", () => ({
      accountId: id(accountId),
      request: {
        address: request.address,
        ...(request.name === undefined ? {} : { name: request.name }),
        ...(request.refresh === undefined ? {} : { refresh: request.refresh }),
      },
    }));
  }

  refreshSubscription(calendarId: string): Promise<Reply> {
    return this.call("mail_calendar_subscription_refresh", () => ({ calendarId: id(calendarId) }));
  }

  updateSubscription(
    calendarId: string,
    request: { name?: string | null; refresh?: SubscriptionRefresh | null },
  ): Promise<Reply> {
    return this.call("mail_calendar_subscription_update", () => ({
      calendarId: id(calendarId),
      request: {
        ...(request.name === undefined ? {} : { name: request.name }),
        ...(request.refresh === undefined ? {} : { refresh: request.refresh }),
      },
    }));
  }

  removeSubscription(calendarId: string): Promise<Reply> {
    return this.call("mail_calendar_subscription_remove", () => ({ calendarId: id(calendarId) }));
  }

  restoreSubscription(calendarId: string): Promise<Reply> {
    return this.call("mail_calendar_subscription_restore", () => ({ calendarId: id(calendarId) }));
  }

  removedSubscriptions(): Promise<Reply> {
    return this.call("mail_calendar_subscriptions_removed", () => ({}));
  }

  readCalendarFile(calendarId: string, fileName: string, text: string): Promise<Reply> {
    return this.call("mail_calendar_import_read", () => ({
      calendarId: id(calendarId),
      fileName,
      text,
    }));
  }

  previewImport(token: string, request: { calendarId: string }): Promise<Reply> {
    return this.call("mail_calendar_import_preview", () => ({
      token,
      request: { calendarId: id(request.calendarId) },
    }));
  }

  importEvents(token: string, request: { calendarId: string; uids: string[] }): Promise<Reply> {
    return this.call("mail_calendar_import_events", () => ({
      token,
      request: { calendarId: id(request.calendarId), uids: request.uids },
    }));
  }

  forgetImport(token: string): Promise<Reply> {
    return this.call("mail_calendar_import_forget", () => ({ token }));
  }

  /**
   * Made from this computer's copy (works offline); the app asks where to save with its own
   * Save dialog and writes the file.
   */
  exportCalendar(calendarId: string, request: CalendarExportRequestWire): Promise<Reply> {
    return this.call("mail_calendar_export", () => ({ calendarId: id(calendarId), request }));
  }
}

function linkId(value: string): number {
  try {
    return id(value);
  } catch {
    return 0;
  }
}

const DESKTOP_DOWNLOAD_TEXT = "The desktop app saves attachments with its own Save dialog.";

/** Tauri's `convertFileSrc`, when the page runs inside the app. */
function tauriConvertFileSrc(): ConvertFileSrc | undefined {
  if (typeof window === "undefined") return undefined;
  const internals = (window as { __TAURI_INTERNALS__?: { convertFileSrc?: unknown } })
    .__TAURI_INTERNALS__;
  const convert = internals?.convertFileSrc;
  return typeof convert === "function" ? (convert as ConvertFileSrc) : undefined;
}

/**
 * The address of a message's frame document on the app's scheme, from its id only: null
 * for an id that is not a positive whole number, or outside the app (the text is shown).
 * `withImages`: the document with the pictures Load Images fetched (`{id}-images`);
 * `options.large`: Show Large Pictures (`-large`); `options.inside`: Show Pictures Sent
 * Inside, in Junk (`-inside`); `options.dark`: for the dark theme (`-dark`). The suffixes come in that order (`apps/desktop/src-tauri/
 * src/mail_frame.rs` accepts no other).
 */
export function mailFrameUrl(
  messageId: string,
  convert: ConvertFileSrc | undefined = tauriConvertFileSrc(),
  withImages = false,
  options?: FrameOptions,
): string | null {
  if (!/^[1-9][0-9]{0,15}$/.test(messageId) || !Number.isSafeInteger(Number(messageId)))
    return null;
  const path =
    messageId +
    (withImages ? "-images" : "") +
    (options?.large === true ? "-large" : "") +
    (options?.inside === true ? "-inside" : "") +
    (options?.dark === true ? "-dark" : "");
  return convert ? convert(path, MAIL_FRAME_SCHEME) : null;
}

/** The mail client of the desktop app (see the module docs). */
export class TauriMailClient extends ReplyMailClient {
  private readonly desktop: TauriMailExchange;

  /** `convert`: Tauri's `convertFileSrc` (found in the page when left out). */
  constructor(invoke: Invoke = tauriInvoke, convert?: ConvertFileSrc) {
    const exchange = new TauriMailExchange(invoke);
    super(exchange, {
      htmlUrl: (messageId, withImages, options) =>
        mailFrameUrl(messageId, convert, withImages, options),
      texts: DESKTOP_MAIL_TEXTS,
      keptOn: "computer",
    });
    this.desktop = exchange;
  }

  override attachment(): Promise<Blob> {
    return Promise.reject(new ApiError(DESKTOP_DOWNLOAD_TEXT, 501, "not_available_yet"));
  }

  /**
   * `mail_save_attachment`: the app asks where to save with its own Save dialog and
   * writes the file. `cancelled` when the person closed the dialog. Failures throw an
   * `ApiError` whose message can be shown as it is.
   */
  async saveAttachment(messageId: string, index: number): Promise<SaveOutcome> {
    const answer = await this.desktop.saveAttachment(messageId, index);
    const body = answer.body;
    if (answer.status === 200 && typeof body === "object" && body !== null) {
      const status = (body as { status?: unknown }).status;
      if (status === "saved" || status === "cancelled") return status;
    }
    const code = errorCode(body);
    if (answer.status === 413)
      throw new ApiError("This attachment is larger than WeMailIt downloads.", 413, code);
    if (answer.status === 429 && code === "mail_busy")
      throw new ApiError(
        "Other attachments are still being saved. Wait for them to finish and try again.",
        429,
        code,
      );
    // The app's own fixed texts ("could not be saved there…", "took too long…").
    if (answer.status === 500 || answer.status === 504) {
      const message = (body as { message?: unknown } | null)?.message;
      if (typeof message === "string" && message) throw new ApiError(message, answer.status, code);
    }
    throw mailFailure(answer, "Saving the attachment", DESKTOP_MAIL_TEXTS);
  }
}

/**
 * The main window's close while the page has changes not saved (a contact being edited).
 * Closing an app window does not run `beforeunload`, so the page tells the app instead
 * (`apps/desktop/src-tauri/src/commands/window.rs`).
 */
export interface WindowCloseGuard {
  /**
   * `onClose` set: closing the window is held and `onClose` is called instead (the page
   * asks "Discard Your Changes?"). null: the window closes as usual. Never throws.
   */
  guard(onClose: (() => void) | null): Promise<void>;
  /** Closes the window after Discard Changes (the guard is dropped first). Never throws. */
  close(): Promise<void>;
}

/** Makes a Tauri `Channel` that calls `onMessage` for each message the app sends. */
export type OpenChannel = (onMessage: () => void) => Promise<unknown>;

const tauriChannel: OpenChannel = async (onMessage) => {
  const { Channel } = await import("@tauri-apps/api/core");
  const channel = new Channel<null>();
  channel.onmessage = () => {
    onMessage();
  };
  return channel;
};

/**
 * `window_close_guard` and `window_close`. Each `guard` call replaces the one before: only
 * the latest `onClose` is called (a message for an older channel is ignored), and a guard
 * set after the draft went away never wins over a later `guard(null)` (calls are sent in
 * order).
 */
export function createWindowCloseGuard(
  invoke: Invoke = tauriInvoke,
  openChannel: OpenChannel = tauriChannel,
): WindowCloseGuard {
  let current = 0;
  let queue: Promise<void> = Promise.resolve();
  const send = (step: () => Promise<void>): Promise<void> => {
    queue = queue.then(step).catch(() => undefined);
    return queue;
  };
  return {
    guard(onClose) {
      const n = ++current;
      return send(async () => {
        const channel = await openChannel(() => {
          if (n === current && onClose) onClose();
        });
        await invoke("window_close_guard", {
          guarded: onClose !== null,
          onCloseRequested: channel,
        });
      });
    },
    close() {
      current++;
      return send(async () => {
        await invoke("window_close", {});
      });
    },
  };
}

/** The desktop app's engine: whether it started, its mail and its accounts. */
export interface DesktopHost {
  /** Never throws: an engine that cannot be asked is an error status. */
  startupStatus(): Promise<StartupStatusWire>;
  mail: TauriMailClient;
  /** Adding, changing and removing accounts (`tauriAccounts.ts`). */
  accounts: DesktopAccountsClient;
  /** Asking before the window closes while a contact has changes not saved. */
  windowClose?: WindowCloseGuard | undefined;
  /**
   * A reminder is due: the window's taskbar button flashes when the window is not in front
   * (`window_request_attention`). Never throws.
   */
  requestAttention?: (() => Promise<void>) | undefined;
  /**
   * The link to a WeMailIt server (`tauriLink.ts`): Settings → WeMailIt Server and the
   * lock screens. Left out: the app is used standalone only.
   */
  link?: DesktopLinkClient | undefined;
}

const NO_ANSWER: StartupStatusWire = {
  status: "error",
  kind: "unknown",
  message: "The WeMailIt engine did not answer. Close WeMailIt and open it again.",
  dataDir: null,
};

function parseStartupStatus(value: unknown): StartupStatusWire {
  if (!isObject(value)) return NO_ANSWER;
  if (value.status === "ok" && typeof value.dataDir === "string")
    return { status: "ok", dataDir: value.dataDir };
  if (value.status === "error" && typeof value.message === "string")
    return {
      status: "error",
      kind: typeof value.kind === "string" ? value.kind : "unknown",
      message: value.message,
      dataDir: typeof value.dataDir === "string" ? value.dataDir : null,
    };
  return NO_ANSWER;
}

export function createDesktopHost(invoke: Invoke = tauriInvoke): DesktopHost {
  return {
    async startupStatus() {
      try {
        return parseStartupStatus(await invoke("startup_status", {}));
      } catch {
        return NO_ANSWER;
      }
    },
    mail: new TauriMailClient(invoke),
    accounts: new TauriAccountsClient(invoke),
    windowClose: createWindowCloseGuard(invoke),
    link: new TauriLinkClient(invoke),
    async requestAttention() {
      try {
        await invoke("window_request_attention", {});
      } catch {
        // The notice in the window is enough.
      }
    },
  };
}

/** The body of Update My Calendar or Remove From Calendar (`confirmUnverified` only when set). */
function changeRequest(request: InvitationChangeRequestWire): {
  revision: string;
  confirmUnverified?: boolean;
} {
  return {
    revision: request.revision,
    ...(request.confirmUnverified === true ? { confirmUnverified: true } : {}),
  };
}
