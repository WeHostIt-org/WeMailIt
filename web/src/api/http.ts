/**
 * The setup, sign-in, two-step verification, account, administration and mail clients over
 * HTTP, following the server's contract in `api/openapi.json`: JSON under `/api/v1`,
 * `HttpOnly` cookie sessions, and the `X-CSRF-Token` header on every POST, PUT and DELETE
 * with a session, setup session or pending sign-in.
 *
 * This is the only module that knows endpoint paths, status codes and error bodies. When
 * the server's API changes, adapt the mapping here (and the fake); the rest of the UI only
 * sees the interfaces in `types.ts`. `contract.test.ts` checks the requests and the fake's
 * answers against `api/openapi.json`.
 *
 * CSRF tokens: the server returns one in the body of `POST /setup/session` (setup
 * session) and of every response that signs someone in or reads the session (`csrfToken`).
 * A pending sign-in (a `202` after the password, before the second step) has its own token,
 * kept apart from the session's. They are kept in this object's memory only, never in
 * storage, cookies or URLs. After a page reload `GET /auth/session` and `GET /auth/two-step`
 * (which the app calls at start) return them again.
 *
 * Two-step secrets (setup keys, codes, recovery codes) pass through these calls and are
 * returned to the caller only; nothing here keeps them.
 *
 * Nothing here logs, caches or stores request bodies: they can hold passwords, the client
 * secret, the Mailcow API key or the Setup Code. Mail is fetched with `cache: "no-store"`
 * like every request and kept only in component state; message bodies are plain text.
 */

import { parseMailSettingsLookup } from "./lookup.ts";
import { HttpMailcowClient } from "./mailcow.ts";
import { HttpPasswordLinksClient } from "./passwordLinks.ts";
import { type SignatureOp, SignatureStore, signatureRoute } from "./signatures.ts";
import { type LaterOp, LaterStore, laterRoute } from "./later.ts";
import {
  ApiError,
  type ImportAddedWire,
  type ImportPreviewWire,
  type RemovedSubscriptionWire,
  type SubscribeRequestWire,
  type SubscribeWire,
  type SubscriptionRefresh,
  type SubscriptionRefreshWire,
  type AccountClient,
  type AccountSecurity,
  type AccountSetupConfirmResult,
  type AddressBookWire,
  type AdminClient,
  type ApiClients,
  type AuthClient,
  type ChangePasswordResult,
  type CodeProblem,
  type DetectedService,
  type DetectFinding,
  type DetectOutcome,
  type DetectResult,
  type LookupResult,
  type MailDetection,
  type ConfirmAtProviderResult,
  type ConfirmResult,
  type PendingCodeResult,
  type PendingResult,
  type PendingSignIn,
  type PendingStage,
  type ProofResult,
  type RecoveryCodeResult,
  type AddPersonResult,
  type ChangeProviderResult,
  type RemoveProviderResult,
  type CheckProviderResult,
  type ProviderChange,
  type ProviderChangeEffects,
  type RelinkAllResult,
  type RelinkResult,
  type SaveOutcome,
  type ResetTwoStepResult,
  type SingleSignOnAdmin,
  type SecondStep,
  type SessionMethod,
  type SetupConfirmResult,
  type TwoStepAdmin,
  type TwoStepClient,
  type TwoStepSettings,
  type TwoStepSetup,
  type CompleteSetupResult,
  type AddressBooksWire,
  type CalendarSyncWire,
  type CalendarWire,
  type CalendarsWire,
  type EventRangeRequest,
  type EventRangeWire,
  type EventSearchRequest,
  type EventSearchWire,
  type EventWire,
  type CalendarSettingsWire,
  type DeletedEventWire,
  type EventChangeWire,
  type EventDeleteRequestWire,
  type EventDeleteWire,
  type EventEditorWire,
  type EventFieldsWire,
  type EventRestoreWire,
  type EventSaveWire,
  type EventTransferRequestWire,
  type EventTransferWire,
  type SeriesSplitRequestWire,
  type SeriesSplitWire,
  type EventHalfDone,
  type OpenTransferWire,
  type TransferChoice,
  type TransferPlace,
  type TransferResolvedWire,
  type EventAnswerRequestWire,
  type EventAnswerWire,
  type FreeBusyRequestWire,
  type FreeBusyWire,
  type BusyPeriodWire,
  type PersonBusyWire,
  type InvitationActionWire,
  type InvitationAnswerRequestWire,
  type InvitationAddRequestWire,
  type InvitationChangeRequestWire,
  type InvitationWire,
  type MyAnswer,
  type ReminderWire,
  type CompletionListWire,
  type CompletionWire,
  type ContactCardWire,
  type ContactListWire,
  type ContactListEntryWire,
  type ContactSummaryWire,
  type ListChangeWire,
  type ListMemberRequestWire,
  type ListSaveWire,
  type RecipientsWire,
  type ContactDeleteResultWire,
  type ContactFieldsWire,
  type ContactLabelWire,
  type ContactPageWire,
  type ContactQueryWire,
  type ContactRestoreResultWire,
  type ContactSaveWire,
  type ContactWire,
  type ContactsExportTarget,
  type ContactsExportWire,
  type CalendarExportRequestWire,
  type CalendarExportWire,
  type ContactsSyncWire,
  type DeletedContactWire,
  type DuplicateGroupWire,
  type DuplicatesWire,
  type MergePreviewWire,
  type MergeRequestWire,
  type MergeResultWire,
  type MergeStepWire,
  type MergeUndoPartWire,
  type DraftNoteWire,
  type DraftRemovalWire,
  type DraftSavedWire,
  type DraftsFolderRequestWire,
  type DraftsFolderWire,
  type MailAttachmentWire,
  type OldCopyWire,
  type OpenedDraftWire,
  type SaveDraftRequestWire,
  type GeneralSettingsWire,
  type SaveDraftResult,
  type ChooseDraftCopyRequestWire,
  type DraftChosenWire,
  type SavedToSentWire,
  type SaveToSentResult,
  type TrashedCopyWire,
  type SenderMatchWire,
  type SenderQueryWire,
  FieldsError,
  type FieldProblem,
  type FilterApplyRequestWire,
  type FilterApplyResultWire,
  type FiltersSaveRequestWire,
  type FiltersSaveResultWire,
  type FiltersWire,
  type ForeignVacationWire,
  type MadeElsewhereWire,
  type VacationReplyWire,
  type VacationSaveRequestWire,
  type VacationSaveResultWire,
  type VacationWire,
  type FlagsRequestWire,
  type LoginKind,
  type LoginResult,
  type ActionReportWire,
  type ConversationPageWire,
  type ConversationWire,
  type MailAccountWire,
  type MailClient,
  type MailFolderWire,
  type MailLimits,
  type ReadOptions,
  type SyncChoice,
  type SyncSettingsWire,
  type SyncStatusWire,
  type FolderTagRulesWire,
  type TagColorWire,
  type TagListChangeWire,
  type TagListWire,
  type TagMailRequestWire,
  type TagPlacesWire,
  type MessageBodyWire,
  type MessageHtmlWire,
  type PictureFailureWire,
  type FrameOptions,
  type PictureKindWire,
  type PictureListWire,
  type PictureStateWire,
  type PictureWire,
  type SaveAllOutcome,
  type AttachmentArchive,
  type SaveAgain,
  type SaveAttachmentsProgressWire,
  type SaveAttachmentsWire,
  type SavedAttachmentWire,
  type TrustedSenderWire,
  type RemoteImagesWire,
  type ReplyState,
  type SearchPageWire,
  type SearchParamsWire,
  type ServerSearchParamsWire,
  type ServerSearchWire,
  type OpenServerHitParamsWire,
  type OpenedServerHitWire,
  type SavedSearchListWire,
  type SavedSearchQueryWire,
  type SavedSearchWire,
  type MethodAvailability,
  type MoveRequestWire,
  type SendRequestWire,
  type SendResult,
  type SentCopyStatus,
  type SentCopyWire,
  type SyncResult,
  type SessionUser,
  SERVER_BUSY,
  type SetupClient,
  type SetupCompleteRequest,
  type SetupSessionResult,
  type SetupStatus,
  type SignInMethods,
  type SsoTestOutcome,
  type SsoTestRequest,
  type SsoTestResult,
  type TestProviderResult,
} from "./types.ts";
import type {
  BlockOutcome,
  DevicesPage,
  LinkedMailbox,
  LinkRequest,
  LinkRequestResult,
  MailboxLink,
  MailboxLinkResult,
  OwnDevice,
  OwnSignInMethods,
  OwnSsoMailbox,
  PeopleClient,
  PeoplePage,
  PeopleResult,
  PersonPanel,
  SsoLinkProof,
  SsoLinkResult,
} from "./peopleTypes.ts";
import type {
  AdminRemoveResult,
  KeyConfirmBegin,
  KeyConfirmResult,
  KeyStepBegin,
  KeyStepResult,
  PasskeyAdmin,
  PasskeyList,
  PasskeySettingsInput,
  PasskeySignInResult,
  PasskeysClient,
  PasskeyView,
  RegisterBegin,
  RegisterResult,
  RemoveResult,
  RenameResult,
  ReviewResult,
  SavePasskeySettingsResult,
  SetUpKeyBegin,
  SetUpKeyResult,
  SignInBegin,
} from "./passkeyTypes.ts";
import type {
  AssertionJSON,
  CreationOptionsJSON,
  RegistrationJSON,
  RequestOptionsJSON,
} from "../passkeys/wire.ts";

export const API_BASE = "/api/v1";

const CSRF_HEADER = "X-CSRF-Token";
/** An imported calendar file's name (percent-encoded UTF-8). */
export const FILE_NAME_HEADER = "X-File-Name";

/**
 * Sent (as `1`) on the mail reads the window makes by itself (`ReadOptions.byItself`): the
 * server then does not count them as the person being active.
 */
export const PASSIVE_HEADER = "X-Passive-Request";

/**
 * The tag menu's Read-Only Folder state (design/mockups/tags.html), word for word the
 * server's `folder_read_only` text: Tag greyed with this as its reason, and the strip.
 */
export const FOLDER_READ_ONLY = "This folder is read-only, so tags cannot be changed here.";

/**
 * Which CSRF token a request needs: the setup session's, the session's, the pending
 * sign-in's (after the password, before the second step), or none.
 */
type Csrf = "setup" | "session" | "pending" | "none";

type Method = "GET" | "POST" | "PUT" | "DELETE";

/** One answer: the HTTP status and the parsed JSON body (desktop: see `api/tauri.ts`). */
export interface Reply {
  status: number;
  headers: Headers;
  body: unknown;
}

type Json = Record<string, unknown>;

/** Whether the request was aborted (a call, so the check is never narrowed away). */
function isAborted(signal: AbortSignal | undefined): boolean {
  return signal?.aborted === true;
}

function isObject(value: unknown): value is Json {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function str(value: unknown): string | undefined {
  return typeof value === "string" ? value : undefined;
}

/** `code` of the server's `ApiError` body. */
export function errorCode(body: unknown): string | undefined {
  return isObject(body) ? str(body.code) : undefined;
}

const HTML_STATUSES: readonly MessageHtmlWire["status"][] = [
  "ready",
  "too_large",
  "too_complex",
  "timed_out",
  "unsafe",
  "busy",
];

function count(value: unknown): number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : 0;
}

/** The `html` field of `MessageBodyView`; anything unexpected is null (show the text). */
export function parseHtmlStatus(value: unknown): MessageHtmlWire | null {
  if (!isObject(value)) return null;
  const status = HTML_STATUSES.find((s) => s === value.status);
  if (status === undefined) return null;
  return {
    status,
    remoteImagesBlocked: count(value.remoteImagesBlocked),
    imagesRemoved: count(value.imagesRemoved),
  };
}

const PICTURE_FAILURES: readonly PictureFailureWire[] = [
  "not_found",
  "not_picture",
  "too_large",
  "timed_out",
  "unreachable",
  "limited",
];

/** A `RemoteImagesView`, or null when it is not one (unknown reasons are dropped). */
export function parseRemoteImages(value: unknown): RemoteImagesWire | null {
  if (!isObject(value) || !Array.isArray(value.reasons)) return null;
  const reasons = PICTURE_FAILURES.filter((r) => (value.reasons as unknown[]).includes(r));
  return {
    total: count(value.total),
    loaded: count(value.loaded),
    failed: count(value.failed),
    leftOut: count(value.leftOut),
    reasons,
    asked: value.asked === true,
  };
}

const PICTURE_KINDS: readonly PictureKindWire[] = ["png", "jpeg", "gif", "webp", "svg", "other"];
const PICTURE_STATES: readonly PictureStateWire[] = [
  "shown",
  "large",
  "too_large",
  "too_big",
  "not_picture",
  "unreadable",
];

function dimension(value: unknown): number | null {
  return typeof value === "number" && Number.isSafeInteger(value) && value > 0 ? value : null;
}

/** One `PictureView`, or null when it is not one. */
function parsePicture(value: unknown): PictureWire | null {
  if (!isObject(value)) return null;
  const kind = PICTURE_KINDS.find((k) => k === value.kind);
  const state = PICTURE_STATES.find((s) => s === value.state);
  const filename = str(value.filename);
  if (
    kind === undefined ||
    state === undefined ||
    !filename ||
    typeof value.index !== "number" ||
    !Number.isSafeInteger(value.index) ||
    value.index < 0
  )
    return null;
  return {
    index: value.index,
    filename,
    kind,
    label: str(value.label) ?? kind.toUpperCase(),
    size: count(value.size),
    width: dimension(value.width),
    height: dimension(value.height),
    description: str(value.description) ?? null,
    state,
  };
}

/** A `PictureListView`, or null when it is not one (unknown pictures are dropped). */
export function parsePictureList(value: unknown): PictureListWire | null {
  if (!isObject(value) || !Array.isArray(value.pictures) || !isObject(value.sender)) return null;
  const sender = value.sender;
  const address = str(sender.address) ?? null;
  const verified = sender.verified === true && address !== null;
  return {
    messageId: str(value.messageId) ?? "",
    pictures: value.pictures.map(parsePicture).filter((p): p is PictureWire => p !== null),
    inJunk: value.inJunk === true,
    sender: {
      address: verified ? address : null,
      verified,
      // Never offered or applied in Junk, whatever the answer says.
      canAlwaysLoad: verified && value.inJunk !== true && sender.canAlwaysLoad === true,
      alwaysLoad: verified && value.inJunk !== true && sender.alwaysLoad === true,
      trustedId: str(sender.trustedId) ?? null,
    },
  };
}

/** A `TrustedSenderView`, or null. */
export function parseTrustedSender(value: unknown): TrustedSenderWire | null {
  if (!isObject(value)) return null;
  const id = str(value.id);
  const accountId = str(value.accountId);
  const address = str(value.address);
  if (!id || !accountId || !address) return null;
  return { id, accountId, address, addedAt: count(value.addedAt) };
}

const TAG_COLORS: readonly string[] = ["cyan", "green", "blue", "amber", "pink", "grey"];

function tagColorOf(value: unknown): TagColorWire {
  return typeof value === "string" && TAG_COLORS.includes(value) ? (value as TagColorWire) : "grey";
}

/** `TagListView`, with entries that are not tags left out; `null` when it is no list. */
export function tagListOf(value: unknown): TagListWire | null {
  if (!isObject(value)) return null;
  const tags = objects(value.tags);
  const removed = objects(value.recentlyRemoved);
  const found = objects(value.found);
  if (!tags || !removed || !found) return null;
  const list: TagListWire = {
    tags: [],
    recentlyRemoved: [],
    found: [],
    maxTags: count(value.maxTags) || 20,
    maxNameLength: count(value.maxNameLength) || 40,
  };
  for (const t of tags) {
    const id = str(t.id);
    const name = str(t.name);
    const keyword = str(t.keyword);
    if (!id || name === undefined || !keyword) continue;
    list.tags.push({
      id,
      name,
      color: tagColorOf(t.color),
      keyword,
      conversationCount: count(t.conversationCount),
      messageCount: count(t.messageCount),
    });
  }
  for (const t of removed) {
    const id = str(t.id);
    const name = str(t.name);
    const keyword = str(t.keyword);
    if (!id || name === undefined || !keyword) continue;
    list.recentlyRemoved.push({
      id,
      name,
      color: tagColorOf(t.color),
      keyword,
      removedAt: count(t.removedAt),
      restoreUntil: count(t.restoreUntil),
    });
  }
  for (const f of found) {
    const keyword = str(f.keyword);
    if (!keyword) continue;
    list.found.push({
      keyword,
      name: str(f.name) ?? keyword,
      conversationCount: count(f.conversationCount),
      messageCount: count(f.messageCount),
    });
  }
  return list;
}

/** The response header naming the attachments left out of Save All's ZIP. */
export const LEFT_OUT_HEADER = "x-attachments-left-out";

/** `x-attachments-left-out`: comma-separated attachment indexes; anything else is dropped. */
export function leftOutHeader(headers: Headers): number[] {
  const value = headers.get(LEFT_OUT_HEADER);
  if (!value) return [];
  return value
    .split(",")
    .map((part) => part.trim())
    .filter((part) => /^\d{1,6}$/.test(part))
    .map(Number);
}

const SAVED_STATES: readonly SavedAttachmentWire["state"][] = [
  "waiting",
  "saving",
  "saved",
  "failed",
];
const SAVED_NOTES: readonly NonNullable<SavedAttachmentWire["note"]>[] = [
  "already_there",
  "same_name",
  "too_large",
  "unreadable",
  "timed_out",
  "name",
  "folder",
];

/** The desktop app's `SaveAllAttachmentsView`, or null when it is not one. */
export function saveAttachmentsResult(value: unknown): SaveAttachmentsWire | null {
  if (!isObject(value)) return null;
  const status = value.status;
  const files = savedFiles(value.files);
  if (
    !files ||
    (status !== "done" &&
      status !== "cancelled" &&
      status !== "stopped" &&
      status !== "folder_failed")
  )
    return null;
  const folder = str(value.folder);
  return {
    status,
    files,
    retried: count(value.retried),
    // Absent (an older app): the files are in the one folder it names.
    allInFolder: value.allInFolder !== false,
    ...(folder ? { folder } : {}),
  };
}

/** The desktop app's `FileView` list, or null when it is not one (bad rows are dropped). */
export function savedFiles(value: unknown): SavedAttachmentWire[] | null {
  if (!Array.isArray(value)) return null;
  const files: SavedAttachmentWire[] = [];
  for (const item of value as unknown[]) {
    if (!isObject(item)) continue;
    const state = SAVED_STATES.find((s) => s === item.state);
    const name = str(item.name);
    if (
      state === undefined ||
      !name ||
      typeof item.index !== "number" ||
      !Number.isSafeInteger(item.index) ||
      item.index < 0
    )
      continue;
    const note = SAVED_NOTES.find((n) => n === item.note);
    const savedAs = str(item.savedAs);
    const sameNameAs = str(item.sameNameAs);
    files.push({
      index: item.index,
      name,
      size: count(item.size),
      state,
      ...(savedAs ? { savedAs } : {}),
      ...(sameNameAs ? { sameNameAs } : {}),
      ...(note ? { note } : {}),
    });
  }
  return files;
}

/** `?large=true&inside=true` for the frame document (nothing for the defaults). */
export function frameQuery(options: FrameOptions | undefined): string {
  const params: string[] = [];
  if (options?.large === true) params.push("large=true");
  if (options?.inside === true) params.push("inside=true");
  if (options?.dark === true) params.push("dark=true");
  return params.length > 0 ? `?${params.join("&")}` : "";
}

/** The answer of an exchange that has no such request (an older server or the desktop). */
function notAvailable(): Promise<Reply> {
  return Promise.resolve({
    status: 501,
    headers: new Headers(),
    body: { code: "not_available_yet", message: "This is not available here yet." },
  });
}

function notAvailableFile(): Promise<Reply & { file: Blob | null }> {
  return notAvailable().then((reply) => ({ ...reply, file: null }));
}

function errorMessage(body: unknown): string {
  return (isObject(body) ? str(body.message) : undefined) ?? "";
}

function errorFields(body: unknown): FieldProblem[] {
  if (!isObject(body) || !Array.isArray(body.fields)) return [];
  return body.fields.flatMap((f: unknown) => {
    if (!isObject(f)) return [];
    const field = str(f.field);
    const code = str(f.code);
    const message = str(f.message);
    return field !== undefined && code !== undefined && message !== undefined
      ? [{ field, code, message }]
      : [];
  });
}

/** Seconds to wait from a 429: `retryAfterSeconds` in the body, else `Retry-After`. */
function retryAfter(reply: Reply): number {
  const fromBody = isObject(reply.body) ? reply.body.retryAfterSeconds : undefined;
  const fromHeader = Number(reply.headers.get("Retry-After") ?? Number.NaN);
  const seconds =
    typeof fromBody === "number" ? fromBody : Number.isFinite(fromHeader) ? fromHeader : 60;
  return Math.max(1, Math.ceil(seconds));
}

function unexpected(reply: Reply, what: string): ApiError {
  return new ApiError(
    reply.status === 503 ? SERVER_BUSY : `${what} failed with HTTP ${String(reply.status)}`,
    reply.status,
    errorCode(reply.body),
  );
}

export interface HttpOptions {
  fetch?: typeof fetch;
  /** Origin used for redirect URLs shown to administrators. */
  origin?: string;
  /** Full-page navigation (single sign-on). Defaults to `window.location.assign`. */
  navigate?: (url: string) => void;
}

/** One connection to the server: sends requests and remembers the CSRF tokens. */
class Transport {
  private readonly tokens: Record<Exclude<Csrf, "none">, string | null> = {
    setup: null,
    session: null,
    pending: null,
  };
  private readonly fetchImpl: typeof fetch;

  constructor(fetchImpl: typeof fetch) {
    this.fetchImpl = fetchImpl;
  }

  /** Remembers the `csrfToken` of a successful response for `kind`. */
  remember(kind: Exclude<Csrf, "none">, body: unknown): void {
    const token = isObject(body) ? str(body.csrfToken) : undefined;
    if (token) this.tokens[kind] = token;
  }

  forget(kind: Exclude<Csrf, "none">): void {
    this.tokens[kind] = null;
  }

  /**
   * The answer to a request that signs someone in: 200 `SessionResponse` (the session
   * opened), or 202 `PendingSignInResponse` (a second step is needed; the server cleared
   * the session cookie and set the pending one). Anything else: null.
   */
  signedIn(
    reply: Reply,
  ): { kind: "ok"; user: SessionUser } | { kind: "twoStep"; pending: PendingSignIn } | null {
    if (reply.status === 200) {
      const user = parseSession(reply.body);
      if (!user) throw unexpected(reply, "Signing in");
      this.forget("pending");
      this.remember("session", reply.body);
      return { kind: "ok", user };
    }
    if (reply.status === 202) {
      const pending = parsePending(reply.body);
      if (!pending) throw unexpected(reply, "Signing in");
      this.forget("session");
      this.remember("pending", reply.body);
      return { kind: "twoStep", pending };
    }
    return null;
  }

  async request(
    method: Method,
    path: string,
    csrf: Csrf,
    body?: unknown,
    options?: ReadOptions,
  ): Promise<Reply> {
    const headers: Record<string, string> = { Accept: "application/json" };
    // Only on reads: the server ignores it everywhere but its marked routes (GET reads,
    // and the POST sender check, which changes nothing but carries addresses in its body).
    if (options?.byItself === true && (method === "GET" || method === "POST"))
      headers[PASSIVE_HEADER] = "1";
    if (body !== undefined) headers["Content-Type"] = "application/json";
    if (csrf !== "none") {
      const token = this.tokens[csrf];
      if (token) headers[CSRF_HEADER] = token;
    }
    // A request aborted before it starts is never sent (fetch would refuse it too).
    if (isAborted(options?.signal)) throw new ApiError("Aborted", 0, "aborted");
    let res: Response;
    try {
      res = await this.fetchImpl(`${API_BASE}${path}`, {
        method,
        headers,
        credentials: "same-origin",
        cache: "no-store",
        ...(body === undefined ? {} : { body: JSON.stringify(body) }),
        ...(options?.signal ? { signal: options.signal } : {}),
      });
    } catch {
      if (isAborted(options?.signal)) throw new ApiError("Aborted", 0, "aborted");
      throw new ApiError("Cannot reach the server", 0);
    }
    let parsed: unknown = null;
    if (res.headers.get("Content-Type")?.includes("json")) {
      try {
        parsed = await res.json();
      } catch {
        parsed = null;
      }
    }
    return { status: res.status, headers: res.headers, body: parsed };
  }

  /**
   * A POST whose body is text of `contentType` (a calendar file), not JSON; the answer is
   * JSON like elsewhere. Always with the session's CSRF token.
   */
  async sendText(
    path: string,
    contentType: string,
    text: string,
    extra: Record<string, string> = {},
  ): Promise<Reply> {
    const headers: Record<string, string> = {
      ...extra,
      Accept: "application/json",
      "Content-Type": contentType,
    };
    const token = this.tokens.session;
    if (token) headers[CSRF_HEADER] = token;
    let res: Response;
    try {
      res = await this.fetchImpl(`${API_BASE}${path}`, {
        method: "POST",
        headers,
        credentials: "same-origin",
        cache: "no-store",
        body: text,
      });
    } catch {
      throw new ApiError("Cannot reach the server", 0);
    }
    let parsed: unknown = null;
    if (res.headers.get("Content-Type")?.includes("json")) {
      try {
        parsed = await res.json();
      } catch {
        parsed = null;
      }
    }
    return { status: res.status, headers: res.headers, body: parsed };
  }

  /**
   * A GET whose successful answer is a file (not JSON): its bytes as a `Blob` of type
   * `application/octet-stream`, whatever the answer claims. Errors are JSON like elsewhere.
   */
  async download(path: string): Promise<Reply & { file: Blob | null }> {
    let res: Response;
    try {
      res = await this.fetchImpl(`${API_BASE}${path}`, {
        method: "GET",
        headers: { Accept: "application/octet-stream, application/json" },
        credentials: "same-origin",
        cache: "no-store",
      });
    } catch {
      throw new ApiError("Cannot reach the server", 0);
    }
    const json = res.headers.get("Content-Type")?.includes("json") === true;
    if (res.status === 200 && !json) {
      let bytes: ArrayBuffer;
      try {
        bytes = await res.arrayBuffer();
      } catch {
        throw new ApiError("The download was interrupted. Try again.", 0);
      }
      const file = new Blob([bytes], { type: "application/octet-stream" });
      return { status: res.status, headers: res.headers, body: null, file };
    }
    let parsed: unknown = null;
    if (json) {
      try {
        parsed = await res.json();
      } catch {
        parsed = null;
      }
    }
    return { status: res.status, headers: res.headers, body: parsed, file: null };
  }
}

// ---------------------------------------------------------------- parsing

const SESSION_METHODS: readonly SessionMethod[] = [
  "local_accounts",
  "mailbox_login",
  "single_sign_on",
  "recovery",
];
const SECOND_STEPS: readonly SecondStep[] = [
  "none",
  "code",
  "recovery_code",
  "trusted_browser",
  "passkey",
  "security_key",
];

function oneOf<T extends string>(values: readonly T[], value: unknown, fallback: T): T {
  return values.find((v) => v === value) ?? fallback;
}

/** `SessionResponse` → the signed-in person. */
export function parseSession(body: unknown): SessionUser | null {
  if (!isObject(body) || !isObject(body.user) || !isObject(body.session)) return null;
  const { user, session } = body;
  const email = str(user.email);
  if (!email) return null;
  const recovery = session.kind === "recovery";
  return {
    email,
    name: str(user.name) ?? email,
    administrator: user.role === "administrator",
    recovery,
    twoStepEnabled: user.twoStepEnabled === true,
    method: oneOf(SESSION_METHODS, session.method, recovery ? "recovery" : "local_accounts"),
    secondStep: oneOf(SECOND_STEPS, session.secondStep, "none"),
  };
}

const PENDING_STAGES: readonly PendingStage[] = ["code", "set_up", "codes"];

/** `PendingSignInResponse` → the pending sign-in (its `csrfToken` stays in the transport). */
export function parsePending(body: unknown): PendingSignIn | null {
  if (!isObject(body) || !isObject(body.user)) return null;
  const stage = PENDING_STAGES.find((s) => s === body.stage);
  const email = str(body.user.email);
  if (!stage || !email) return null;
  const requiredFor = (["administrators", "everyone", "you"] as const).find(
    (r) => r === body.requiredFor,
  );
  const codesReason = (["set_up", "none_left"] as const).find((r) => r === body.codesReason);
  return {
    stage,
    user: { name: str(body.user.name) ?? email, email },
    method: oneOf(SESSION_METHODS, body.method, "local_accounts"),
    kind: body.kind === "recovery" ? "recovery" : "standard",
    trustBrowserOffered: body.trustBrowserOffered === true && body.kind !== "recovery",
    requiredFor: requiredFor ?? null,
    codesReason: codesReason ?? null,
    securityKeyOffered: body.securityKeyOffered === true,
    codeOffered: body.codeOffered === true,
    appOffered: body.appOffered === true,
    expiresAt: typeof body.expiresAt === "number" ? body.expiresAt : 0,
  };
}

function stringList(value: unknown): string[] | null {
  return Array.isArray(value) && value.every((v) => typeof v === "string") ? value : null;
}

/** `TwoStepSetupResponse`; null when it is not one. */
function parseSetup(body: unknown): TwoStepSetup | null {
  if (!isObject(body)) return null;
  const setupKey = str(body.setupKey);
  const otpauthUri = str(body.otpauthUri);
  if (!setupKey || !otpauthUri?.startsWith("otpauth://")) return null;
  return {
    setupKey,
    otpauthUri,
    account: str(body.account) ?? "",
    issuer: str(body.issuer) ?? "",
    algorithm: "SHA1",
    digits: 6,
    period: 30,
    expiresAt: typeof body.expiresAt === "number" ? body.expiresAt : 0,
  };
}

function availability(value: unknown): MethodAvailability {
  if (!isObject(value) || value.enabled !== true) return "off";
  return value.available === true ? "on" : "notAvailable";
}

/** `AuthMethodsResponse` → what the sign-in page offers. */
export function parseSignInMethods(body: unknown): SignInMethods {
  if (!isObject(body)) throw new ApiError("Unexpected sign-in methods from the server", 200);
  const mailbox = body.mailboxLogin;
  const domains =
    isObject(mailbox) && Array.isArray(mailbox.allowedDomains) ? mailbox.allowedDomains : [];
  const sso = body.singleSignOn;
  const providers =
    isObject(sso) && sso.enabled === true && Array.isArray(sso.providers) ? sso.providers : [];
  return {
    local: availability(body.localAccounts),
    mailbox: availability(mailbox),
    mailboxDomains: domains.filter((d): d is string => typeof d === "string"),
    sso: providers.flatMap((p: unknown) => {
      if (!isObject(p)) return [];
      const id = str(p.slug);
      const name = str(p.buttonName);
      return id && name ? [{ id, name, available: p.available === true }] : [];
    }),
  };
}

// ---------------------------------------------------------------- clients

const DETECT_OUTCOMES: readonly DetectOutcome[] = [
  "checked",
  "name_not_found",
  "private_network_needed",
  "address_not_allowed",
  "too_many_addresses",
  "not_allowed_by_policy",
];
const DETECT_FINDINGS: readonly DetectFinding[] = [
  "found",
  "not_reachable",
  "not_offered",
  "certificate_problem",
  "not_encrypted",
  "tls_failed",
  "trust_store_unavailable",
  "not_checked",
];
const DETECT_SECURITY: readonly DetectedService["security"][] = ["tls", "starttls", "https"];

function parseDetectedService(value: unknown): DetectedService | null {
  if (!isObject(value) || typeof value.port !== "number") return null;
  const security = DETECT_SECURITY.find((s) => s === value.security);
  const result = DETECT_FINDINGS.find((f) => f === value.result);
  return security && result ? { port: value.port, security, result } : null;
}

/** `DetectMailServerResponse`; null when it is not one. */
function parseDetection(body: unknown): MailDetection | null {
  if (!isObject(body)) return null;
  const host = str(body.host);
  const outcome = DETECT_OUTCOMES.find((o) => o === body.outcome);
  const imap = parseDetectedService(body.imap);
  const smtp = parseDetectedService(body.smtp);
  const sieve = parseDetectedService(body.sieve);
  const dav = parseDetectedService(body.dav);
  if (!host || !outcome || !imap || !smtp || !sieve || !dav) return null;
  return { host, outcome, imap, smtp, sieve, dav };
}

const SSO_TEST_OUTCOMES: readonly SsoTestOutcome[] = [
  "connected",
  "address_not_allowed",
  "unreachable",
  "timed_out",
  "not_found",
  "not_a_provider",
  "issuer_differs",
  "not_supported",
  "keys_unavailable",
  "no_signing_keys",
];

/** A 200 `TestSsoResponse` or a 429 `rate_limited`; null for any other answer. */
function ssoTestAnswer(
  reply: Reply,
): Extract<SsoTestResult, { kind: "done" | "throttled" }> | null {
  if (reply.status === 200 && isObject(reply.body)) {
    const found = reply.body.outcome;
    const outcome = SSO_TEST_OUTCOMES.find((o) => o === found);
    if (outcome) return { kind: "done", outcome, publicUrlSet: reply.body.publicUrlSet !== false };
  }
  if (reply.status === 429)
    return {
      kind: "throttled",
      retryAfterSeconds: retryAfter(reply),
      message: errorMessage(reply.body),
    };
  return null;
}

class HttpSetupClient implements SetupClient {
  private readonly http: Transport;
  private readonly origin: string;

  constructor(http: Transport, origin: string) {
    this.http = http;
    this.origin = origin;
  }

  /** GET /setup/status → 200 `SetupStatus`. Anything else throws. */
  async getStatus(): Promise<SetupStatus> {
    const reply = await this.http.request("GET", "/setup/status", "none");
    if (
      reply.status === 200 &&
      isObject(reply.body) &&
      typeof reply.body.setupRequired === "boolean"
    )
      return { setupRequired: reply.body.setupRequired };
    throw unexpected(reply, "Setup status");
  }

  /**
   * POST /setup/session { setupCode } → 200 `SetupSessionResponse` (cookie + csrfToken);
   * 401 `invalid_setup_code` / `setup_code_replaced`; 409 `setup_completed`; 429.
   */
  async startSession(setupCode: string): Promise<SetupSessionResult> {
    const reply = await this.http.request("POST", "/setup/session", "none", { setupCode });
    if (reply.status === 200) {
      this.http.remember("setup", reply.body);
      return { kind: "ok" };
    }
    const code = errorCode(reply.body);
    if (reply.status === 401 && code === "setup_code_replaced") return { kind: "replaced" };
    if (reply.status === 401) return { kind: "invalid" };
    if (reply.status === 409) return { kind: "alreadyComplete" };
    if (reply.status === 429) return { kind: "throttled", retryAfterSeconds: retryAfter(reply) };
    throw unexpected(reply, "Checking the Setup Code");
  }

  /**
   * POST /setup/mail-server/detect { host, privateNetwork } → 200 `DetectMailServerResponse`;
   * 422 (`host`); 429 `rate_limited` (busy or too many); 401 / 403 (enter the code again);
   * 409 `setup_completed`. `signal` aborts the request; the server then stops the detection.
   */
  async detectMailServer(
    host: string,
    privateNetwork: boolean,
    signal?: AbortSignal,
  ): Promise<DetectResult> {
    const reply = await this.http.request(
      "POST",
      "/setup/mail-server/detect",
      "setup",
      { host, privateNetwork },
      signal ? { signal } : undefined,
    );
    if (reply.status === 200) {
      const detection = parseDetection(reply.body);
      if (detection) return { kind: "done", detection };
    }
    if (reply.status === 400 || reply.status === 422) {
      const field = errorFields(reply.body)[0];
      return { kind: "invalid", message: field?.message ?? errorMessage(reply.body) };
    }
    if (reply.status === 429)
      return {
        kind: "throttled",
        retryAfterSeconds: retryAfter(reply),
        message: errorMessage(reply.body),
      };
    if (reply.status === 401 || reply.status === 403) {
      this.http.forget("setup");
      return { kind: "sessionExpired" };
    }
    if (reply.status === 409) return { kind: "alreadyComplete" };
    throw unexpected(reply, "Detecting the mail server");
  }

  /**
   * POST /setup/mail-server/look-up { email } → 200 `LookUpMailSettingsResponse`;
   * 422 (`email`); 429 `rate_limited` (busy or too many); 401 / 403 (enter the code
   * again); 409 `setup_completed`. `signal` aborts the request; the server then stops.
   */
  async lookUpMailSettings(email: string, signal?: AbortSignal): Promise<LookupResult> {
    const reply = await this.http.request(
      "POST",
      "/setup/mail-server/look-up",
      "setup",
      { email },
      signal ? { signal } : undefined,
    );
    if (reply.status === 200) {
      const lookup = parseMailSettingsLookup(reply.body);
      if (lookup) return { kind: "done", lookup };
    }
    if (reply.status === 400 || reply.status === 422) {
      const field = errorFields(reply.body)[0];
      return { kind: "invalid", message: field?.message ?? errorMessage(reply.body) };
    }
    if (reply.status === 429)
      return {
        kind: "throttled",
        retryAfterSeconds: retryAfter(reply),
        message: errorMessage(reply.body),
      };
    if (reply.status === 401 || reply.status === 403) {
      this.http.forget("setup");
      return { kind: "sessionExpired" };
    }
    if (reply.status === 409) return { kind: "alreadyComplete" };
    throw unexpected(reply, "Looking up the mail settings");
  }

  /**
   * POST /setup/sso/test { type, issuer? } → 200 `TestSsoResponse`; 422 (`issuer`); 429
   * `rate_limited` (busy or too many); 401 / 403 (enter the code again); 409
   * `setup_completed`.
   */
  async testSso(request: SsoTestRequest): Promise<SsoTestResult> {
    const reply = await this.http.request("POST", "/setup/sso/test", "setup", request);
    const answer = ssoTestAnswer(reply);
    if (answer) return answer;
    if (reply.status === 422) {
      const field = errorFields(reply.body)[0];
      return { kind: "invalid", message: field?.message ?? errorMessage(reply.body) };
    }
    if (reply.status === 401 || reply.status === 403) {
      this.http.forget("setup");
      return { kind: "sessionExpired" };
    }
    if (reply.status === 409) return { kind: "alreadyComplete" };
    throw unexpected(reply, "Testing the provider");
  }

  /**
   * POST /setup/complete `SetupCompleteRequest` → 200 `SessionResponse` (signed in);
   * 401 `setup_session_required` / 403 `csrf_rejected` (enter the code again);
   * 409 `setup_completed`; 422 `validation_failed` with `fields`; 400 `invalid_body`.
   */
  async complete(request: SetupCompleteRequest): Promise<CompleteSetupResult> {
    const reply = await this.http.request("POST", "/setup/complete", "setup", request);
    const signedIn = this.http.signedIn(reply);
    if (signedIn) {
      this.http.forget("setup");
      return signedIn;
    }
    if (reply.status === 401 || reply.status === 403) {
      this.http.forget("setup");
      return { kind: "sessionExpired" };
    }
    if (reply.status === 409) return { kind: "alreadyComplete" };
    if (reply.status === 400 || reply.status === 422)
      return {
        kind: "invalid",
        message: errorMessage(reply.body),
        fields: errorFields(reply.body),
      };
    throw unexpected(reply, "Saving the setup");
  }

  /** The redirect path the server reports for a provider (`redirectPath`) on this origin. */
  ssoRedirectUrl(slug: string): string {
    return `${this.origin}/auth/oidc/${slug}/callback`;
  }
}

class HttpAuthClient implements AuthClient {
  private readonly http: Transport;
  private readonly navigate: (url: string) => void;

  constructor(http: Transport, navigate: (url: string) => void) {
    this.http = http;
    this.navigate = navigate;
  }

  /**
   * Single sign-on: a full-page navigation to GET /auth/oidc/{slug}/start, which sends the
   * browser on to the identity provider. It comes back to `/` signed in (or with a pending
   * second step), or to `/?sso=failed`.
   */
  startSso(slug: string): void {
    this.navigate(`/auth/oidc/${encodeURIComponent(slug)}/start`);
  }

  /** GET /auth/methods → 200 `AuthMethodsResponse`. */
  async getMethods(): Promise<SignInMethods> {
    const reply = await this.http.request("GET", "/auth/methods", "none");
    if (reply.status !== 200) throw unexpected(reply, "Loading sign-in methods");
    return parseSignInMethods(reply.body);
  }

  /** GET /auth/session → 200 `SessionResponse` (also refreshes the CSRF token), 401 signed out. */
  async getSession(): Promise<SessionUser | null> {
    const reply = await this.http.request("GET", "/auth/session", "none");
    if (reply.status === 401) {
      this.http.forget("session");
      return null;
    }
    const user = reply.status === 200 ? parseSession(reply.body) : null;
    if (!user) throw unexpected(reply, "Checking the session");
    this.http.remember("session", reply.body);
    return user;
  }

  /**
   * POST /auth/login or /auth/recovery { email, password } → 200 `SessionResponse`;
   * 401 `invalid_credentials`; 403 `method_disabled`; 429 with `retryAfterSeconds`.
   */
  private async signIn(
    path: string,
    body: { email: string; password: string; method?: "mailbox_login" },
  ): Promise<LoginResult> {
    const reply = await this.http.request("POST", path, "none", body);
    const signedIn = this.http.signedIn(reply);
    if (signedIn) return signedIn;
    if (reply.status === 401) return { kind: "invalid" };
    if (reply.status === 429) return { kind: "throttled", retryAfterSeconds: retryAfter(reply) };
    if (reply.status === 403 && errorCode(reply.body) === "method_disabled")
      return { kind: "notAvailable" };
    throw unexpected(reply, "Signing in");
  }

  /**
   * Both kinds sign in through POST /auth/login. A mailbox sign-in says so with
   * `method: "mailbox_login"`: the server checks the password with the mail server and
   * never falls back to the WeMailIt password (nor the other way round). Every failure
   * of a mailbox sign-in is the same 401.
   */
  login(kind: LoginKind, email: string, password: string): Promise<LoginResult> {
    return kind === "mailbox"
      ? this.signIn("/auth/login", { email, password, method: "mailbox_login" })
      : this.signIn("/auth/login", { email, password });
  }

  recover(email: string, password: string): Promise<LoginResult> {
    return this.signIn("/auth/recovery", { email, password });
  }

  /** POST /auth/logout → 204 (401: already signed out, also fine). */
  async logout(): Promise<void> {
    const reply = await this.http.request("POST", "/auth/logout", "session");
    if (reply.status === 204 || reply.status === 401) {
      this.http.forget("session");
      return;
    }
    throw unexpected(reply, "Signing out");
  }

  /**
   * POST /auth/password { currentPassword, newPassword } → 200 `SessionResponse` (a new
   * session for this browser; every other session ended, trusted browsers forgotten);
   * 422 `validation_failed` with `fields`; 429.
   */
  async changePassword(
    currentPassword: string,
    newPassword: string,
  ): Promise<ChangePasswordResult> {
    const reply = await this.http.request("POST", "/auth/password", "session", {
      currentPassword,
      newPassword,
    });
    if (reply.status === 200) {
      const user = parseSession(reply.body);
      if (!user) throw unexpected(reply, "Changing the password");
      this.http.remember("session", reply.body);
      return { kind: "ok", user };
    }
    if (reply.status === 422 || reply.status === 400)
      return { kind: "invalid", fields: errorFields(reply.body) };
    if (reply.status === 429) return { kind: "throttled", retryAfterSeconds: retryAfter(reply) };
    throw accountFailure(reply, "Changing the password");
  }
}

/** A failed account or administration request as an `ApiError` that can be shown. */
function accountFailure(reply: Reply, what: string): ApiError {
  const code = errorCode(reply.body);
  const text = ((): string => {
    switch (reply.status) {
      case 401:
        return "Your session has ended. Sign in again.";
      case 403:
        return code === "csrf_rejected"
          ? "The server refused the request. Reload the page and try again."
          : "You are not allowed to do this.";
      case 404:
        return "This item is no longer available. Reload the page.";
      case 409:
        return `${what} is not possible right now. Reload the page and try again.`;
      case 429:
        return "Too many requests. Wait a moment and try again.";
      case 503:
        return SERVER_BUSY;
      default:
        return `${what} failed with HTTP ${String(reply.status)}.`;
    }
  })();
  return new ApiError(text, reply.status, code);
}

/** 422 `invalid_code` / `code_already_used`, 429, 409 `wrong_step`, 401; else null. */
function codeProblem(reply: Reply): CodeProblem | null {
  const code = errorCode(reply.body);
  if (reply.status === 422 && code === "invalid_code") return { kind: "invalid" };
  if (reply.status === 422 && code === "code_already_used") return { kind: "alreadyUsed" };
  if (reply.status === 429) return { kind: "throttled", retryAfterSeconds: retryAfter(reply) };
  if (reply.status === 409 && code === "wrong_step") return { kind: "wrongStep" };
  if (reply.status === 401) return { kind: "expired" };
  return null;
}

/**
 * The pending sign-in after the password (`/auth/two-step/*`, access class
 * PendingSignIn): its cookie is `SameSite=Strict`, its CSRF token came with the 202 and
 * is kept here in memory only. A 401 means it expired or was ended: sign in again.
 */
class HttpTwoStepClient implements TwoStepClient {
  private readonly http: Transport;

  constructor(http: Transport) {
    this.http = http;
  }

  private async post(path: string, body?: unknown): Promise<Reply> {
    const reply = await this.http.request("POST", `/auth/two-step${path}`, "pending", body);
    if (reply.status === 401) this.http.forget("pending");
    return reply;
  }

  /** 200 `SessionResponse`: the session opened, the pending sign-in ended. */
  private session(reply: Reply): SessionUser {
    const user = parseSession(reply.body);
    if (!user) throw unexpected(reply, "Signing in");
    this.http.forget("pending");
    this.http.remember("session", reply.body);
    return user;
  }

  private stageProblem(reply: Reply, what: string): { kind: "wrongStep" } | { kind: "expired" } {
    const problem = codeProblem(reply);
    if (problem?.kind === "wrongStep" || problem?.kind === "expired") return problem;
    throw unexpected(reply, what);
  }

  /** GET /auth/two-step → 200 `PendingSignInResponse` (refreshes the token); 401 none. */
  async getPending(): Promise<PendingSignIn | null> {
    const reply = await this.http.request("GET", "/auth/two-step", "none");
    if (reply.status === 401) {
      this.http.forget("pending");
      return null;
    }
    const pending = reply.status === 200 ? parsePending(reply.body) : null;
    if (!pending) throw unexpected(reply, "Checking the sign-in");
    this.http.remember("pending", reply.body);
    return pending;
  }

  /** POST /auth/two-step/code { code, trustBrowser? } → 200 `SessionResponse`. */
  async submitCode(code: string, trustBrowser: boolean): Promise<PendingCodeResult> {
    const reply = await this.post("/code", trustBrowser ? { code, trustBrowser } : { code });
    if (reply.status === 200) return { kind: "ok", user: this.session(reply) };
    const problem = codeProblem(reply);
    if (problem) return problem;
    throw unexpected(reply, "Checking the code");
  }

  /**
   * POST /auth/two-step/recovery-code { code } → 200 `RecoveryCodeSignInResponse`. A null
   * session means that was the last code: the pending sign-in is now at stage `codes`.
   */
  async submitRecoveryCode(code: string): Promise<RecoveryCodeResult> {
    const reply = await this.post("/recovery-code", { code });
    if (reply.status === 200 && isObject(reply.body)) {
      const left = reply.body.recoveryCodesLeft;
      const recoveryCodesLeft = typeof left === "number" ? left : 0;
      const user =
        reply.body.session === null ? null : this.session({ ...reply, body: reply.body.session });
      return { kind: "ok", recoveryCodesLeft, user };
    }
    const problem = codeProblem(reply);
    if (problem) return problem;
    throw unexpected(reply, "Checking the recovery code");
  }

  /** POST /auth/two-step/setup {} → 200 `TwoStepSetupResponse` (stage `set_up` only). */
  async startSetup(): Promise<PendingResult<{ setup: TwoStepSetup }>> {
    const reply = await this.post("/setup", {});
    const setup = reply.status === 200 ? parseSetup(reply.body) : null;
    if (setup) return { kind: "ok", setup };
    return this.stageProblem(reply, "Starting the set-up");
  }

  /** POST /auth/two-step/setup/confirm { code } → 200 `RecoveryCodesResponse`. */
  async confirmSetup(code: string): Promise<SetupConfirmResult> {
    const reply = await this.post("/setup/confirm", { code });
    const codes =
      reply.status === 200 && isObject(reply.body) ? stringList(reply.body.codes) : null;
    if (codes) return { kind: "ok", recoveryCodes: codes };
    const problem = codeProblem(reply);
    if (problem) return problem;
    throw unexpected(reply, "Checking the code");
  }

  /** POST /auth/two-step/recovery-codes {} → 200 `RecoveryCodesResponse` (stage `codes`). */
  async newRecoveryCodes(): Promise<PendingResult<{ codes: string[] }>> {
    const reply = await this.post("/recovery-codes", {});
    const codes =
      reply.status === 200 && isObject(reply.body) ? stringList(reply.body.codes) : null;
    if (codes) return { kind: "ok", codes };
    return this.stageProblem(reply, "Making recovery codes");
  }

  /** POST /auth/two-step/finish { savedCodes: true } → 200 `SessionResponse`. */
  async finish(): Promise<PendingResult<{ user: SessionUser }>> {
    const reply = await this.post("/finish", { savedCodes: true });
    if (reply.status === 200) return { kind: "ok", user: this.session(reply) };
    return this.stageProblem(reply, "Finishing the sign-in");
  }

  /** POST /auth/two-step/cancel → 204 (401: already ended, also fine). */
  async cancel(): Promise<void> {
    const reply = await this.post("/cancel");
    this.http.forget("pending");
    if (reply.status !== 204 && reply.status !== 401) throw unexpected(reply, "Signing out");
  }
}

function parseSecurity(body: unknown): AccountSecurity {
  if (
    !isObject(body) ||
    !isObject(body.user) ||
    !isObject(body.twoStep) ||
    !isObject(body.password) ||
    !isObject(body.confirm) ||
    !Array.isArray(body.sessions) ||
    !Array.isArray(body.twoStep.trustedBrowsers)
  )
    throw new ApiError("Unexpected account security from the server", 200);
  return body as unknown as AccountSecurity;
}

/** The signed-in person's security settings (`/account/*`, access class SignedIn). */
class HttpAccountClient implements AccountClient {
  private readonly http: Transport;

  constructor(http: Transport) {
    this.http = http;
  }

  /** 403 `confirm_required` or `confirm_code_required`: "Confirm It Is You" is needed first. */
  private needsProof(reply: Reply): { kind: "confirmRequired"; code?: boolean } | null {
    if (reply.status !== 403) return null;
    const code = errorCode(reply.body);
    if (code === "confirm_required") return { kind: "confirmRequired" };
    return code === "confirm_code_required" ? { kind: "confirmRequired", code: true } : null;
  }

  /** GET /account/security → 200 `AccountSecurityResponse`. */
  async security(): Promise<AccountSecurity> {
    const reply = await this.http.request("GET", "/account/security", "none");
    if (reply.status !== 200) throw accountFailure(reply, "Loading Account Security");
    return parseSecurity(reply.body);
  }

  /**
   * POST /account/confirm { password } or { code } → 200 { confirmedUntil }; 422
   * `validation_failed` (wrong password) / `invalid_code` / `code_already_used`; 429; 409.
   */
  async confirm(proof: { password: string } | { code: string }): Promise<ConfirmResult> {
    const reply = await this.http.request("POST", "/account/confirm", "session", proof);
    if (
      reply.status === 200 &&
      isObject(reply.body) &&
      typeof reply.body.confirmedUntil === "number"
    )
      return { kind: "ok", confirmedUntil: reply.body.confirmedUntil };
    if (reply.status === 422 && errorCode(reply.body) === "validation_failed")
      return { kind: "incorrect" };
    if (reply.status === 409 && errorCode(reply.body) === "conflict")
      return { kind: "unavailable" };
    const problem = codeProblem(reply);
    if (problem && problem.kind !== "wrongStep" && problem.kind !== "expired") return problem;
    throw accountFailure(reply, "Confirming it is you");
  }

  /** POST /account/confirm/provider {} → 200 { url }; 429; 409 and 502 with a message. */
  async confirmAtProvider(): Promise<ConfirmAtProviderResult> {
    const reply = await this.http.request("POST", "/account/confirm/provider", "session", {});
    if (reply.status === 200 && isObject(reply.body) && typeof reply.body.url === "string")
      return { kind: "ok", url: reply.body.url };
    const problem = codeProblem(reply);
    if (problem?.kind === "throttled") return problem;
    throw accountFailure(reply, "Confirming it is you");
  }

  /** POST /account/two-step/setup {} → 200 `TwoStepSetupResponse` [needs proof]. */
  async startSetup(): Promise<ProofResult<{ setup: TwoStepSetup }>> {
    const reply = await this.http.request("POST", "/account/two-step/setup", "session", {});
    const wanted = this.needsProof(reply);
    if (wanted) return wanted;
    const setup = reply.status === 200 ? parseSetup(reply.body) : null;
    if (!setup) throw accountFailure(reply, "Starting the set-up");
    return { kind: "ok", setup };
  }

  /** POST /account/two-step/setup/confirm { code } → 200 { recoveryCodes: string[] | null }. */
  async confirmSetup(code: string): Promise<AccountSetupConfirmResult> {
    const reply = await this.http.request("POST", "/account/two-step/setup/confirm", "session", {
      code,
    });
    if (reply.status === 200 && isObject(reply.body)) {
      const codes = reply.body.recoveryCodes;
      if (codes === null) return { kind: "ok", recoveryCodes: null };
      const list = stringList(codes);
      if (list) return { kind: "ok", recoveryCodes: list };
    }
    const problem = codeProblem(reply);
    if (problem && problem.kind !== "expired") return problem;
    throw accountFailure(reply, "Checking the code");
  }

  /** POST /account/two-step/recovery-codes {} → 200 `RecoveryCodesResponse` [needs proof]. */
  async newRecoveryCodes(): Promise<ProofResult<{ codes: string[] }>> {
    const reply = await this.http.request(
      "POST",
      "/account/two-step/recovery-codes",
      "session",
      {},
    );
    const wanted = this.needsProof(reply);
    if (wanted) return wanted;
    const codes =
      reply.status === 200 && isObject(reply.body) ? stringList(reply.body.codes) : null;
    if (!codes) throw accountFailure(reply, "Making new recovery codes");
    return { kind: "ok", codes };
  }

  /**
   * POST /account/two-step/disable { alsoRemovePasskeys? } → 204 [needs proof]; 403
   * `two_step_required`.
   */
  async disable(alsoRemovePasskeys = false): Promise<ProofResult<object> | { kind: "required" }> {
    const reply = await this.http.request(
      "POST",
      "/account/two-step/disable",
      "session",
      alsoRemovePasskeys ? { alsoRemovePasskeys: true } : {},
    );
    if (reply.status === 204) return { kind: "ok" };
    const wanted = this.needsProof(reply);
    if (wanted) return wanted;
    if (reply.status === 403 && errorCode(reply.body) === "two_step_required")
      return { kind: "required" };
    throw accountFailure(reply, "Turning off two-step verification");
  }

  /** DELETE /account/trusted-browsers/{id} → 204. */
  async forgetTrustedBrowser(id: string): Promise<void> {
    const reply = await this.http.request(
      "DELETE",
      `/account/trusted-browsers/${encodeURIComponent(id)}`,
      "session",
    );
    if (reply.status !== 204) throw accountFailure(reply, "Forgetting the browser");
  }

  /** DELETE /account/trusted-browsers → 200 { forgotten }. */
  async forgetTrustedBrowsers(): Promise<number> {
    const reply = await this.http.request("DELETE", "/account/trusted-browsers", "session");
    if (reply.status !== 200 || !isObject(reply.body) || typeof reply.body.forgotten !== "number")
      throw accountFailure(reply, "Forgetting trusted browsers");
    return reply.body.forgotten;
  }

  /**
   * DELETE /account/sessions/{id} → 204; 409 for the current session [needs proof in a
   * Mailbox Login session of someone with a WeMailIt password].
   */
  async signOutSession(id: string): Promise<void> {
    const reply = await this.http.request(
      "DELETE",
      `/account/sessions/${encodeURIComponent(id)}`,
      "session",
    );
    if (reply.status !== 204) throw accountFailure(reply, "Signing out that session");
  }

  /** DELETE /account/sessions → 200 { signedOut } (every session but this one). */
  async signOutOtherSessions(): Promise<number> {
    const reply = await this.http.request("DELETE", "/account/sessions", "session");
    if (reply.status !== 200 || !isObject(reply.body) || typeof reply.body.signedOut !== "number")
      throw accountFailure(reply, "Signing out the other sessions");
    return reply.body.signedOut;
  }
}

function parseAdmin(body: unknown): TwoStepAdmin {
  if (!isObject(body) || typeof body.policy !== "string" || objects(body.people) === null)
    throw new ApiError("Unexpected two-step settings from the server", 200);
  return body as unknown as TwoStepAdmin;
}

/** Administration of two-step verification (`/admin/two-step*`, administrators only). */
function isGeneral(v: unknown): v is GeneralSettingsWire {
  return (
    typeof v === "object" &&
    v !== null &&
    typeof (v as { sendWhileAway?: unknown }).sendWhileAway === "boolean" &&
    typeof (v as { language?: unknown }).language === "string" &&
    typeof (v as { theme?: unknown }).theme === "string"
  );
}

class HttpAdminClient implements AdminClient {
  private readonly http: Transport;

  constructor(http: Transport) {
    this.http = http;
  }

  /** GET /admin/settings/general: 200 `GeneralSettings`. */
  async general(): Promise<GeneralSettingsWire> {
    const reply = await this.http.request("GET", "/admin/settings/general", "none");
    if (reply.status !== 200 || !isGeneral(reply.body))
      throw accountFailure(reply, "Loading the general settings");
    return reply.body;
  }

  /** PUT /admin/settings/general `GeneralSettings`: 200 `GeneralSettings`. */
  async saveGeneral(settings: GeneralSettingsWire): Promise<GeneralSettingsWire> {
    const reply = await this.http.request("PUT", "/admin/settings/general", "session", settings);
    if (reply.status !== 200 || !isGeneral(reply.body))
      throw accountFailure(reply, "Saving the general settings");
    return reply.body;
  }

  /** GET /admin/two-step → 200 `TwoStepAdminResponse`. */
  async twoStep(): Promise<TwoStepAdmin> {
    const reply = await this.http.request("GET", "/admin/two-step", "none");
    if (reply.status !== 200) throw accountFailure(reply, "Loading the two-step settings");
    return parseAdmin(reply.body);
  }

  /** PUT /admin/two-step `TwoStepSettings` → 200 `TwoStepAdminResponse` [needs proof]. */
  async saveTwoStep(settings: TwoStepSettings): Promise<ProofResult<{ admin: TwoStepAdmin }>> {
    const body: TwoStepSettings = {
      policy: settings.policy,
      askAfterMailboxLogin: settings.askAfterMailboxLogin,
      allowTrustedBrowsers: settings.allowTrustedBrowsers,
    };
    const reply = await this.http.request("PUT", "/admin/two-step", "session", body);
    if (reply.status === 403 && errorCode(reply.body) === "confirm_required")
      return { kind: "confirmRequired" };
    if (reply.status !== 200) throw accountFailure(reply, "Saving the two-step settings");
    return { kind: "ok", admin: parseAdmin(reply.body) };
  }

  /** POST /admin/two-step/people/{id}/reset { reason } → 204 [needs proof]; 409 self; 404. */
  async resetTwoStep(userId: string, reason: string | null): Promise<ResetTwoStepResult> {
    const reply = await this.http.request(
      "POST",
      `/admin/two-step/people/${encodeURIComponent(userId)}/reset`,
      "session",
      { reason },
    );
    if (reply.status === 204) return { kind: "ok" };
    if (reply.status === 403 && errorCode(reply.body) === "confirm_required")
      return { kind: "confirmRequired" };
    if (reply.status === 409) return { kind: "self" };
    if (reply.status === 404) return { kind: "notFound" };
    throw accountFailure(reply, "Resetting two-step verification");
  }

  /** GET /admin/single-sign-on → 200 `SingleSignOnAdminResponse` (never a client secret). */
  async singleSignOn(): Promise<SingleSignOnAdmin> {
    const reply = await this.http.request("GET", "/admin/single-sign-on", "none");
    if (reply.status !== 200) throw accountFailure(reply, "Loading single sign-on");
    return parseSingleSignOn(reply.body);
  }

  /**
   * POST /admin/single-sign-on/providers/{p}/people/{u}/allow-relink → 200 the page [needs
   * proof]; 409 refused (the message says why); 404.
   */
  async allowRelink(providerId: string, userId: string): Promise<RelinkResult> {
    return this.relink(providerId, userId, "allow-relink", "Allowing the re-link");
  }

  /** POST …/people/{u}/cancel-relink → 200 the page; 409 nothing to cancel; 404. */
  async cancelRelink(providerId: string, userId: string): Promise<RelinkResult> {
    return this.relink(providerId, userId, "cancel-relink", "Cancelling the re-link");
  }

  private async relink(
    providerId: string,
    userId: string,
    action: "allow-relink" | "cancel-relink",
    what: string,
  ): Promise<RelinkResult> {
    const reply = await this.http.request(
      "POST",
      `/admin/single-sign-on/providers/${encodeURIComponent(providerId)}/people/${encodeURIComponent(userId)}/${action}`,
      "session",
    );
    if (reply.status === 200) return { kind: "ok", page: parseSingleSignOn(reply.body) };
    if (reply.status === 403 && errorCode(reply.body) === "confirm_required")
      return { kind: "confirmRequired" };
    if (reply.status === 409) return { kind: "refused", message: errorMessage(reply.body) };
    if (reply.status === 404) return { kind: "notFound" };
    throw accountFailure(reply, what);
  }

  /** POST /admin/single-sign-on/providers/{p}/allow-relink-all → 200 counts and the page [needs proof]. */
  async allowRelinkAll(providerId: string): Promise<RelinkAllResult> {
    const reply = await this.http.request(
      "POST",
      `/admin/single-sign-on/providers/${encodeURIComponent(providerId)}/allow-relink-all`,
      "session",
    );
    if (reply.status === 403 && errorCode(reply.body) === "confirm_required")
      return { kind: "confirmRequired" };
    if (reply.status === 404) return { kind: "notFound" };
    if (
      reply.status !== 200 ||
      !isObject(reply.body) ||
      typeof reply.body.allowed !== "number" ||
      typeof reply.body.leftOut !== "number"
    )
      throw accountFailure(reply, "Allowing the re-links");
    return {
      kind: "ok",
      allowed: reply.body.allowed,
      leftOut: reply.body.leftOut,
      page: parseSingleSignOn(reply.body.singleSignOn),
    };
  }

  /**
   * PUT /admin/single-sign-on/providers/{p} `ProviderChangeInput` → 200 the page [proof
   * for identity and who-gets-in changes]; 409 links would be removed; 422 fields; 404.
   */
  async changeProvider(providerId: string, change: ProviderChange): Promise<ChangeProviderResult> {
    const reply = await this.http.request(
      "PUT",
      `/admin/single-sign-on/providers/${encodeURIComponent(providerId)}`,
      "session",
      providerBody(change, true),
    );
    if (reply.status === 200) return { kind: "ok", page: parseSingleSignOn(reply.body) };
    if (reply.status === 403 && errorCode(reply.body) === "confirm_required")
      return { kind: "confirmRequired" };
    if (reply.status === 409)
      return linksAtRisk(reply.body)
        ? { kind: "linksAtRisk" }
        : { kind: "stale", message: errorMessage(reply.body) };
    if (reply.status === 422) return { kind: "invalid", fields: errorFields(reply.body) };
    if (reply.status === 404) return { kind: "notFound" };
    throw accountFailure(reply, "Saving the provider");
  }

  /** POST …/providers/{p}/check `ProviderChangeInput` (no secret) → 200 effects; 422; 404. */
  async checkProvider(providerId: string, change: ProviderChange): Promise<CheckProviderResult> {
    const reply = await this.http.request(
      "POST",
      `/admin/single-sign-on/providers/${encodeURIComponent(providerId)}/check`,
      "session",
      providerBody(change, false),
    );
    if (reply.status === 200) {
      if (!isObject(reply.body) || typeof reply.body.linksRemoved !== "number")
        throw new ApiError("Unexpected provider check from the server", 200);
      return { kind: "ok", effects: reply.body as unknown as ProviderChangeEffects };
    }
    if (reply.status === 422) return { kind: "invalid", fields: errorFields(reply.body) };
    if (reply.status === 404) return { kind: "notFound" };
    throw accountFailure(reply, "Checking the provider");
  }

  /** POST …/providers/{p}/test → 200 `TestSsoResponse`; 429 busy or too many; 404. */
  async testProvider(providerId: string): Promise<TestProviderResult> {
    const reply = await this.http.request(
      "POST",
      `/admin/single-sign-on/providers/${encodeURIComponent(providerId)}/test`,
      "session",
    );
    const answer = ssoTestAnswer(reply);
    if (answer) return answer;
    if (reply.status === 404) return { kind: "notFound" };
    throw accountFailure(reply, "Testing the provider");
  }

  /**
   * POST …/providers/{p}/remove { removeIdentityLinks, expectedLinkedPeople? } → 200 the
   * page [needs proof]; 409 `links_at_risk` it has links and they were not agreed to, or
   * the people linked now are not exactly `expectedLinkedPeople`; other 409 refused; 404.
   */
  async removeProvider(
    providerId: string,
    removeIdentityLinks: boolean,
    expectedLinkedPeople?: string[],
  ): Promise<RemoveProviderResult> {
    const reply = await this.http.request(
      "POST",
      `/admin/single-sign-on/providers/${encodeURIComponent(providerId)}/remove`,
      "session",
      expectedLinkedPeople === undefined
        ? { removeIdentityLinks }
        : { removeIdentityLinks, expectedLinkedPeople },
    );
    if (reply.status === 409 && linksAtRisk(reply.body)) return { kind: "linksAtRisk" };
    return this.pageResult(reply, "Removing the provider");
  }

  /** POST …/people/{u}/remove-link → 200 the page [needs proof]; 409 not linked; 404. */
  async removeLink(providerId: string, userId: string): Promise<RelinkResult> {
    return this.pageAction(
      `/admin/single-sign-on/providers/${encodeURIComponent(providerId)}/people/${encodeURIComponent(userId)}/remove-link`,
      undefined,
      "Removing the link",
    );
  }

  async connectMailbox(providerId: string, userId: string): Promise<RelinkResult> {
    return this.mailboxAction(providerId, userId, "connect", "Connecting the mailbox");
  }

  async disconnectMailbox(providerId: string, userId: string): Promise<RelinkResult> {
    return this.mailboxAction(providerId, userId, "disconnect", "Disconnecting the mailbox");
  }

  /**
   * POST …/people/{u}/mailbox/connect and /disconnect → 200 the page [needs proof]. Mailcow
   * and the mail server have answers of their own, whose messages say what to do.
   */
  private async mailboxAction(
    providerId: string,
    userId: string,
    action: "connect" | "disconnect",
    what: string,
  ): Promise<RelinkResult> {
    const reply = await this.http.request(
      "POST",
      `/admin/single-sign-on/providers/${encodeURIComponent(providerId)}/people/${encodeURIComponent(userId)}/mailbox/${action}`,
      "session",
    );
    if (reply.status !== 403 && [409, 422, 429, 502, 504].includes(reply.status))
      return { kind: "refused", message: errorMessage(reply.body) };
    return this.pageResult(reply, what);
  }

  /** POST …/providers/{p}/invitations { name, email } → 200 the page [needs proof]; 422; 409. */
  async addPerson(providerId: string, name: string, email: string): Promise<AddPersonResult> {
    const reply = await this.http.request(
      "POST",
      `/admin/single-sign-on/providers/${encodeURIComponent(providerId)}/invitations`,
      "session",
      { name, email },
    );
    if (reply.status === 200) return { kind: "ok", page: parseSingleSignOn(reply.body) };
    if (reply.status === 403 && errorCode(reply.body) === "confirm_required")
      return { kind: "confirmRequired" };
    if (reply.status === 422) return { kind: "invalid", fields: errorFields(reply.body) };
    if (reply.status === 409) return { kind: "refused", message: errorMessage(reply.body) };
    if (reply.status === 404) return { kind: "notFound" };
    throw accountFailure(reply, "Adding the person");
  }

  /** POST …/invitations/{i}/cancel → 200 the page; 409 nothing to cancel; 404. */
  async cancelPerson(providerId: string, invitationId: string): Promise<RelinkResult> {
    return this.pageAction(
      `/admin/single-sign-on/providers/${encodeURIComponent(providerId)}/invitations/${encodeURIComponent(invitationId)}/cancel`,
      undefined,
      "Cancelling",
    );
  }

  private async pageAction(path: string, body: unknown, what: string): Promise<RelinkResult> {
    return this.pageResult(await this.http.request("POST", path, "session", body), what);
  }

  private pageResult(reply: Reply, what: string): RelinkResult {
    if (reply.status === 200) return { kind: "ok", page: parseSingleSignOn(reply.body) };
    if (reply.status === 403 && errorCode(reply.body) === "confirm_required")
      return { kind: "confirmRequired" };
    if (reply.status === 409) return { kind: "refused", message: errorMessage(reply.body) };
    if (reply.status === 404) return { kind: "notFound" };
    throw accountFailure(reply, what);
  }
}

// ---------------------------------------------------------------- people and devices

function peoplePage(body: unknown): PeoplePage {
  if (!isObject(body) || !Array.isArray(body.people) || !isObject(body.mailcow))
    throw new ApiError("Unexpected people list from the server", 200);
  return body as unknown as PeoplePage;
}

function personPanel(body: unknown): PersonPanel {
  if (!isObject(body) || !isObject(body.detail) || !isObject(body.mailcow))
    throw new ApiError("Unexpected person from the server", 200);
  return { mailcow: body.mailcow, detail: body.detail } as unknown as PersonPanel;
}

function devicesPage(body: unknown): DevicesPage {
  if (!isObject(body) || !Array.isArray(body.devices))
    throw new ApiError("Unexpected device list from the server", 200);
  return body as unknown as DevicesPage;
}

function linkRequestBody(body: unknown): LinkRequest {
  if (!isObject(body) || typeof body.requestId !== "string")
    throw new ApiError("Unexpected link request from the server", 200);
  return body as unknown as LinkRequest;
}

/** The message of the `code` field error of a 422, else the general message. */
function codeFieldMessage(body: unknown): string {
  if (isObject(body) && Array.isArray(body.fields)) {
    const f: unknown = body.fields.find((x: unknown) => isObject(x) && x.field === "code");
    if (isObject(f) && typeof f.message === "string") return f.message;
  }
  return errorMessage(body);
}

/** The answers every people action shares: proof, refusal (409), gone (404). */
function peopleFailure(reply: Reply, what: string): PeopleResult<never> {
  if (reply.status === 403 && errorCode(reply.body) === "confirm_required")
    return { kind: "confirmRequired" };
  if (reply.status === 409 || reply.status === 422)
    return { kind: "refused", message: errorMessage(reply.body) };
  if (reply.status === 404) return { kind: "notFound" };
  throw accountFailure(reply, what);
}

/** A refusal of one of your own links: proof, reason (403/409/422/429), gone (404). */
function ownLinkFailure(reply: Reply, what: string): PeopleResult<never> {
  if (reply.status === 403 && errorCode(reply.body) === "confirm_required")
    return { kind: "confirmRequired" };
  if ([403, 409, 422, 429].includes(reply.status))
    return { kind: "refused", message: errorMessage(reply.body) };
  if (reply.status === 404) return { kind: "notFound" };
  throw accountFailure(reply, what);
}

/** The answer of Link Mailbox or Replace Password. */
function mailboxLinkResult(reply: Reply, what: string): MailboxLinkResult {
  if (reply.status === 200 || reply.status === 204) {
    const body = isObject(reply.body) ? reply.body : {};
    return {
      kind: "ok",
      mailbox: isObject(body.mailbox) ? (body.mailbox as unknown as LinkedMailbox) : null,
      shownAgain: body.shownAgain === true,
    };
  }
  const code = errorCode(reply.body);
  if (reply.status === 422 && code === "mail_authentication_failed")
    return { kind: "wrongPassword", message: errorMessage(reply.body) };
  if (reply.status === 422 && isObject(reply.body) && Array.isArray(reply.body.fields)) {
    const f: unknown = reply.body.fields[0];
    if (isObject(f) && (f.field === "email" || f.field === "password"))
      return {
        kind: "invalid",
        field: f.field,
        message: typeof f.message === "string" ? f.message : errorMessage(reply.body),
      };
  }
  if (reply.status === 502 || reply.status === 504)
    return { kind: "unreachable", message: errorMessage(reply.body) };
  if (reply.status === 404) return { kind: "notFound" };
  if (reply.status === 403 && code === "confirm_required") return { kind: "confirmRequired" };
  if ([403, 409, 422, 429].includes(reply.status))
    return { kind: "refused", message: errorMessage(reply.body) };
  throw accountFailure(reply, what);
}

/** The answer of POST /account/sso/{id}/link. */
function ssoLinkResult(reply: Reply): SsoLinkResult {
  if (reply.status === 200 && isObject(reply.body) && typeof reply.body.url === "string")
    return { kind: "ok", url: reply.body.url };
  if (reply.status === 422) {
    if (isObject(reply.body) && Array.isArray(reply.body.fields)) {
      const f: unknown = reply.body.fields[0];
      if (isObject(f) && (f.field === "password" || f.field === "code"))
        return {
          kind: "invalid",
          field: f.field,
          message: typeof f.message === "string" ? f.message : errorMessage(reply.body),
        };
    }
    // `invalid_code` or `code_already_used`.
    return { kind: "invalid", field: "code", message: errorMessage(reply.body) };
  }
  if (reply.status === 404) return { kind: "notFound" };
  if ([403, 409, 429].includes(reply.status))
    return { kind: "refused", message: errorMessage(reply.body) };
  throw accountFailure(reply, "Linking single sign-on");
}

class HttpPeopleClient implements PeopleClient {
  private readonly http: Transport;

  constructor(http: Transport) {
    this.http = http;
  }

  async mailbox(): Promise<MailboxLink> {
    const reply = await this.http.request("GET", "/account/mailbox", "none");
    if (reply.status !== 200 || !isObject(reply.body) || !Array.isArray(reply.body.mailboxes))
      throw accountFailure(reply, "Loading your mailbox");
    return reply.body as unknown as MailboxLink;
  }

  async linkMailbox(email: string, password: string): Promise<MailboxLinkResult> {
    const reply = await this.http.request("POST", "/account/mailbox", "session", {
      email,
      password,
    });
    return mailboxLinkResult(reply, "Linking your mailbox");
  }

  async replaceMailboxPassword(accountId: string, password: string): Promise<MailboxLinkResult> {
    const reply = await this.http.request(
      "PUT",
      `/account/mailbox/${encodeURIComponent(accountId)}/password`,
      "session",
      { password },
    );
    return mailboxLinkResult(reply, "Replacing the password");
  }

  async unlinkMailbox(accountId: string): Promise<PeopleResult<object>> {
    const reply = await this.http.request(
      "POST",
      `/account/mailbox/${encodeURIComponent(accountId)}/unlink`,
      "session",
    );
    if (reply.status === 204) return { kind: "ok" };
    return ownLinkFailure(reply, "Unlinking your mailbox");
  }

  async ssoMailbox(): Promise<OwnSsoMailbox> {
    return this.ssoMailboxRequest("GET", "");
  }

  async checkSsoMailbox(): Promise<OwnSsoMailbox> {
    return this.ssoMailboxRequest("POST", "/check");
  }

  async connectSsoMailbox(): Promise<OwnSsoMailbox> {
    return this.ssoMailboxRequest("POST", "/connect");
  }

  async disconnectSsoMailbox(): Promise<OwnSsoMailbox> {
    return this.ssoMailboxRequest("POST", "/disconnect");
  }

  private async ssoMailboxRequest(method: "GET" | "POST", path: string): Promise<OwnSsoMailbox> {
    const reply = await this.http.request(
      method,
      `/account/single-sign-on-mailbox${path}`,
      method === "GET" ? "none" : "session",
    );
    if (reply.status !== 200 || !isObject(reply.body) || typeof reply.body.state !== "string")
      throw accountFailure(reply, "Reading your mailbox connection");
    return reply.body as unknown as OwnSsoMailbox;
  }

  async signInMethods(): Promise<OwnSignInMethods> {
    const reply = await this.http.request("GET", "/account/sign-in-methods", "none");
    if (reply.status !== 200 || !isObject(reply.body) || !Array.isArray(reply.body.providers))
      throw accountFailure(reply, "Loading your sign-in methods");
    return reply.body as unknown as OwnSignInMethods;
  }

  async linkSso(providerId: string, proof: SsoLinkProof): Promise<SsoLinkResult> {
    const reply = await this.http.request(
      "POST",
      `/account/sso/${encodeURIComponent(providerId)}/link`,
      "session",
      proof.code ? { password: proof.password, code: proof.code } : { password: proof.password },
    );
    return ssoLinkResult(reply);
  }

  async unlinkSso(providerId: string): Promise<PeopleResult<object>> {
    const reply = await this.http.request(
      "POST",
      `/account/sso/${encodeURIComponent(providerId)}/unlink`,
      "session",
    );
    if (reply.status === 204) return { kind: "ok" };
    return ownLinkFailure(reply, "Unlinking single sign-on");
  }

  async people(): Promise<PeoplePage> {
    const reply = await this.http.request("GET", "/admin/people", "none");
    if (reply.status !== 200) throw accountFailure(reply, "Loading people");
    return peoplePage(reply.body);
  }

  async person(id: string): Promise<PeopleResult<{ panel: PersonPanel }>> {
    const reply = await this.http.request("GET", `/admin/people/${encodeURIComponent(id)}`, "none");
    if (reply.status === 200) return { kind: "ok", panel: personPanel(reply.body) };
    return peopleFailure(reply, "Loading the person");
  }

  async addPerson(email: string, name: string): Promise<PeopleResult<{ panel: PersonPanel }>> {
    const reply = await this.http.request("POST", "/admin/people", "session", { email, name });
    if (reply.status === 201) return { kind: "ok", panel: personPanel(reply.body) };
    return peopleFailure(reply, "Adding the person");
  }

  async block(
    id: string,
    blockSignIn: boolean,
    blockMailcow: boolean,
  ): Promise<PeopleResult<{ outcome: BlockOutcome; panel: PersonPanel }>> {
    return this.outcome(`/admin/people/${encodeURIComponent(id)}/block`, "Blocking", {
      blockSignIn,
      blockMailcow,
    });
  }

  async unblock(id: string): Promise<PeopleResult<{ panel: PersonPanel }>> {
    const reply = await this.http.request(
      "POST",
      `/admin/people/${encodeURIComponent(id)}/unblock`,
      "session",
    );
    if (reply.status === 200) return { kind: "ok", panel: personPanel(reply.body) };
    return peopleFailure(reply, "Unblocking");
  }

  async mailcowBlock(
    id: string,
  ): Promise<PeopleResult<{ outcome: BlockOutcome; panel: PersonPanel }>> {
    return this.outcome(
      `/admin/people/${encodeURIComponent(id)}/mailcow/block`,
      "Blocking in Mailcow",
      undefined,
    );
  }

  async mailcowAllow(
    id: string,
  ): Promise<PeopleResult<{ outcome: BlockOutcome; panel: PersonPanel }>> {
    return this.outcome(
      `/admin/people/${encodeURIComponent(id)}/mailcow/allow`,
      "Allowing sign-in in Mailcow",
      undefined,
    );
  }

  private async outcome(
    path: string,
    what: string,
    body: unknown,
  ): Promise<PeopleResult<{ outcome: BlockOutcome; panel: PersonPanel }>> {
    const reply = await this.http.request("POST", path, "session", body);
    if (reply.status === 200) {
      if (!isObject(reply.body) || !isObject(reply.body.outcome))
        throw new ApiError("Unexpected answer from the server", 200);
      return {
        kind: "ok",
        outcome: reply.body.outcome as unknown as BlockOutcome,
        panel: personPanel(reply.body),
      };
    }
    return peopleFailure(reply, what);
  }

  async devices(): Promise<DevicesPage> {
    const reply = await this.http.request("GET", "/admin/devices", "none");
    if (reply.status !== 200) throw accountFailure(reply, "Loading devices");
    return devicesPage(reply.body);
  }

  async deviceAction(
    id: string,
    action: "lock" | "unlock" | "unlink",
  ): Promise<PeopleResult<{ page: DevicesPage }>> {
    const reply = await this.http.request(
      "POST",
      `/admin/devices/${encodeURIComponent(id)}/${action}`,
      "session",
    );
    if (reply.status === 200) return { kind: "ok", page: devicesPage(reply.body) };
    return peopleFailure(reply, "Changing the device");
  }

  async ownDevices(): Promise<OwnDevice[]> {
    const reply = await this.http.request("GET", "/account/devices", "none");
    if (reply.status !== 200 || !isObject(reply.body) || !Array.isArray(reply.body.devices))
      throw accountFailure(reply, "Loading your devices");
    return reply.body.devices as OwnDevice[];
  }

  async linkRequest(id: string): Promise<LinkRequestResult> {
    const reply = await this.http.request("GET", `/device-links/${encodeURIComponent(id)}`, "none");
    return this.linkResult(reply, "Loading the request");
  }

  async approveLink(id: string, code: string): Promise<LinkRequestResult> {
    const reply = await this.http.request(
      "POST",
      `/device-links/${encodeURIComponent(id)}/approve`,
      "session",
      { code },
    );
    return this.linkResult(reply, "Linking the app");
  }

  async denyLink(id: string): Promise<LinkRequestResult> {
    const reply = await this.http.request(
      "POST",
      `/device-links/${encodeURIComponent(id)}/deny`,
      "session",
    );
    return this.linkResult(reply, "Cancelling");
  }

  private linkResult(reply: Reply, what: string): LinkRequestResult {
    if (reply.status === 200) return { kind: "ok", request: linkRequestBody(reply.body) };
    if (reply.status === 422) return { kind: "wrongCode", message: codeFieldMessage(reply.body) };
    if (reply.status === 409) return { kind: "refused", message: errorMessage(reply.body) };
    if (reply.status === 404) return { kind: "notFound" };
    throw accountFailure(reply, what);
  }
}

/** The wire body of a provider change; the secret only when saving. */
function providerBody(change: ProviderChange, withSecret: boolean): ProviderChange {
  const body: ProviderChange = {
    type: change.type,
    buttonName: change.buttonName,
    issuer: change.issuer,
    clientId: change.clientId,
    scopes: change.scopes,
    emailClaim: change.emailClaim,
    newPeople: change.newPeople,
    requireVerifiedEmail: change.requireVerifiedEmail,
    privateNetwork: change.privateNetwork,
    allowAdministrators: change.allowAdministrators,
  };
  if (change.mailAccess !== undefined) body.mailAccess = change.mailAccess;
  if (change.adminGroup !== undefined) body.adminGroup = change.adminGroup;
  if (change.usersGroup !== undefined) body.usersGroup = change.usersGroup;
  if (withSecret && change.clientSecret !== undefined) body.clientSecret = change.clientSecret;
  if (withSecret && change.mailAddressesTrusted === true) body.mailAddressesTrusted = true;
  if (withSecret && change.removeIdentityLinks === true) body.removeIdentityLinks = true;
  if (withSecret && change.version !== undefined) body.version = change.version;
  return body;
}

/** A `409` that says identity links would be removed (`fields[].code` `links_at_risk`). */
function linksAtRisk(body: unknown): boolean {
  return errorFields(body).some((f) => f.code === "links_at_risk");
}

function parseSingleSignOn(body: unknown): SingleSignOnAdmin {
  if (
    !isObject(body) ||
    typeof body.enabled !== "boolean" ||
    typeof body.relinkDays !== "number" ||
    typeof body.mailcow !== "string" ||
    objects(body.providers) === null ||
    !(body.providers as Json[]).every((p) => objects(p.people) !== null)
  )
    throw new ApiError("Unexpected single sign-on page from the server", 200);
  return body as unknown as SingleSignOnAdmin;
}

/**
 * A failed mail request as an `ApiError` with a message that can be shown as it is. The
 * server's own texts are not shown: they are fixed, but the client keeps its wording in
 * one place.
 */
/**
 * The texts that differ between the server and the desktop app (which has no sign-in:
 * a refused password is fixed in the account settings, not by signing in again).
 */
export interface MailTexts {
  /** A read, sync or action refused with `mail_authentication_failed`. */
  authenticationFailed: string;
  /** A send refused with `mail_authentication_failed`. */
  sendAuthenticationFailed: string;
  /** Load Images refused because the engine is busy (`mail_busy`). */
  imagesBusy: string;
}

export const SERVER_MAIL_TEXTS: MailTexts = {
  authenticationFailed:
    "The mail server no longer accepts the saved password. Sign out and sign in with your Mail Account again.",
  sendAuthenticationFailed:
    "No password is saved for this mailbox: the mail server refused it, or the administrator changed the mail server. Nothing was sent.",
  imagesBusy: "Images were not loaded: the server is busy.",
};

/** What someone without a connected mailbox can do (single sign-on; web only). */
const NO_MAILBOX_HELP =
  "If you have a WeMailIt password, sign in with it and add your mailbox in Settings, Mail Accounts. Otherwise ask your administrator for help.";

/**
 * `403 forbidden` on the mail routes. The recovery sign-in and a single sign-on session
 * without a mailbox get the same status and code; only the server's text (tested on both
 * sides) tells them apart. Anything unknown gets the words for a missing mailbox.
 */
export function mailForbidden(body: unknown): string {
  return errorMessage(body).startsWith("The recovery sign-in ")
    ? "The recovery sign-in cannot open mail. Sign out and sign in normally to read your mail."
    : `No mailbox is connected to your account yet. ${NO_MAILBOX_HELP}`;
}

/** A failed mail reply as an `ApiError` whose message can be shown as it is. */
export function mailFailure(
  reply: Reply,
  what: string,
  texts: MailTexts = SERVER_MAIL_TEXTS,
): ApiError {
  const code = errorCode(reply.body);
  const text = ((): string => {
    switch (reply.status) {
      case 401:
        return "Your session has ended. Sign in again.";
      case 403:
        return code === "csrf_rejected"
          ? "The server refused the request. Reload the page and try again."
          : mailForbidden(reply.body);
      case 404:
        return "This item is no longer available. Sync to bring the list up to date.";
      case 413:
        return "This message is too large to show.";
      case 422:
        return code === "mail_authentication_failed"
          ? texts.authenticationFailed
          : `${what} failed: the server refused the request.`;
      case 429:
        return "Too many requests. Wait a moment and try again.";
      case 502:
        return "The mail server cannot be reached right now. Try again later.";
      case 503:
        return SERVER_BUSY;
      case 504:
        return "The mail server did not answer in time. Try again later.";
      default:
        return `${what} failed with HTTP ${String(reply.status)}.`;
    }
  })();
  return new ApiError(text, reply.status, code);
}

/** `body` when it is an array of objects (their fields are the contract's), else null. */
function objects(body: unknown): Json[] | null {
  return Array.isArray(body) && body.every(isObject) ? body : null;
}

const FREE_BUSY_OUTCOMES: readonly string[] = [
  "answered",
  "not_offered",
  "sign_in_refused",
  "unavailable",
];
const PERSON_STATES: readonly string[] = ["known", "outside", "not_known"];
const BUSY_KINDS: readonly string[] = ["busy", "tentative", "away"];

/**
 * The Scheduling Assistant's answer, rebuilt from only the fields of the contract (when,
 * how busy, who), or null when it is not one.
 */
function freeBusyOf(body: unknown): FreeBusyWire | null {
  if (
    !isObject(body) ||
    !FREE_BUSY_OUTCOMES.includes(body.outcome as string) ||
    typeof body.from !== "number" ||
    typeof body.to !== "number"
  )
    return null;
  const rows = objects(body.people);
  if (!rows) return null;
  const people: PersonBusyWire[] = [];
  for (const p of rows) {
    const busy = objects(p.busy);
    if (
      typeof p.address !== "string" ||
      typeof p.you !== "boolean" ||
      !PERSON_STATES.includes(p.state as string) ||
      typeof p.truncated !== "boolean" ||
      !busy
    )
      return null;
    const periods: BusyPeriodWire[] = [];
    for (const b of busy) {
      if (
        typeof b.start !== "number" ||
        typeof b.end !== "number" ||
        !BUSY_KINDS.includes(b.kind as string)
      )
        return null;
      periods.push({ start: b.start, end: b.end, kind: b.kind as BusyPeriodWire["kind"] });
    }
    people.push({
      address: p.address,
      you: p.you,
      state: p.state as PersonBusyWire["state"],
      busy: periods,
      truncated: p.truncated,
    });
  }
  return {
    outcome: body.outcome as FreeBusyWire["outcome"],
    from: body.from,
    to: body.to,
    people,
  };
}

const SENT_COPY_STATUSES: readonly SentCopyStatus[] = [
  "saved",
  "no_sent_folder",
  "failed",
  "pending",
  "unknown",
];

function sentCopyOf(body: unknown): SentCopyWire | null {
  if (!isObject(body)) return null;
  const status = SENT_COPY_STATUSES.find((s) => s === body.status);
  if (!status) return null;
  return {
    status,
    folderId: str(body.folderId) ?? null,
    messageId: str(body.messageId) ?? null,
    draftRemoval: DRAFT_REMOVALS.find((r) => r === body.draftRemoval) ?? null,
  };
}

const DRAFT_REMOVALS: readonly DraftRemovalWire[] = [
  "removed",
  "kept_here",
  "removing",
  "not_removed",
];

/** The answer to a send request, by status and error code (see `send`). */
function sendResult(reply: Reply, texts: MailTexts): SendResult {
  const code = errorCode(reply.body);
  const body = isObject(reply.body) ? reply.body : null;
  if (reply.status === 200 && body) {
    const sentCopy = sentCopyOf(body.sentCopy);
    const accepted = Array.isArray(body.accepted)
      ? body.accepted.filter((a): a is string => typeof a === "string")
      : [];
    const rejected = (objects(body.rejected) ?? []).flatMap((r) => {
      const address = str(r.address);
      return address !== undefined && typeof r.code === "number"
        ? [{ address, code: r.code, reason: str(r.reason) ?? "" }]
        : [];
    });
    return {
      kind: "sent",
      messageId: str(body.messageId) ?? "",
      accepted,
      rejected,
      sentCopy: sentCopy ?? { status: "unknown", folderId: null, messageId: null },
      replayed: body.replayed === true,
    };
  }
  switch (reply.status) {
    case 400:
      return { kind: "invalid", fields: errorFields(reply.body) };
    case 401:
      return {
        kind: "failed",
        message: "Your session has ended. Sign in again. Nothing was sent.",
      };
    case 403:
      return {
        kind: "failed",
        message: "The server refused the request. Reload the page and try again. Nothing was sent.",
      };
    case 404:
      return {
        kind: "failed",
        message: "This account is no longer available. Nothing was sent.",
      };
    case 413:
      if (code === "payload_too_large" || code === "message_too_large") return { kind: "tooLarge" };
      return { kind: "ambiguous" };
    case 422:
      if (code === "recipients_refused")
        return {
          kind: "refused",
          recipients: errorFields(reply.body).map((f) => ({
            field: f.field,
            code: f.code,
            reason: f.message,
          })),
        };
      if (code === "send_sign_in_rejected") return { kind: "signInRejected" };
      if (code === "mail_authentication_failed")
        return { kind: "failed", message: texts.sendAuthenticationFailed };
      return { kind: "invalid", fields: errorFields(reply.body) };
    case 429:
      return code === "mail_busy"
        ? { kind: "busy", retryAfterSeconds: retryAfter(reply) }
        : code === "rate_limited"
          ? { kind: "throttled", retryAfterSeconds: retryAfter(reply) }
          : { kind: "ambiguous" };
    case 502:
      if (code === "send_outcome_unknown") return { kind: "unknown" };
      if (code === "mail_server_unavailable")
        return { kind: "unavailable", message: mailFailure(reply, "Sending", texts).message };
      return { kind: "ambiguous" };
    case 504:
      if (code === "mail_server_timeout")
        return { kind: "unavailable", message: mailFailure(reply, "Sending", texts).message };
      return { kind: "ambiguous" };
    default:
      // 408, other 5xx and proxy pages: the request may have been carried out.
      if (reply.status === 408 || reply.status >= 500) return { kind: "ambiguous" };
      return {
        kind: "failed",
        message: `Sending failed with HTTP ${String(reply.status)}. Nothing was sent.`,
      };
  }
}

/** `MailAttachmentView[]`, dropping entries that are not one. */
function attachmentsOf(value: unknown): MailAttachmentWire[] {
  return (objects(value) ?? []).flatMap((a) =>
    typeof a.index === "number" && typeof a.size === "number"
      ? [
          {
            index: a.index,
            filename: str(a.filename) ?? null,
            contentType: str(a.contentType) ?? "application/octet-stream",
            size: a.size,
            inline: a.inline === true,
            forwardable: a.forwardable === true,
            contentId: a.inline === true ? (str(a.contentId) ?? null) : null,
          },
        ]
      : [],
  );
}

/** `MailAddressView[]`, dropping entries without an address. */
function addressesOf(value: unknown): { name: string | null; address: string }[] {
  return (objects(value) ?? []).flatMap((a) => {
    const address = str(a.address);
    return address === undefined ? [] : [{ name: str(a.name) ?? null, address }];
  });
}

/** A `DraftsFolderView`, or null when it is not one. */
function draftsFolderOf(body: unknown): DraftsFolderWire | null {
  if (!isObject(body)) return null;
  const accountId = str(body.accountId);
  if (accountId === undefined) return null;
  const folder = isObject(body.folder) && str(body.folder.id) !== undefined ? body.folder : null;
  return {
    accountId,
    folder: folder as MailFolderWire | null,
    chosen: body.chosen === true,
  };
}

const DRAFT_NOTES: readonly DraftNoteWire[] = ["newer_copy_elsewhere", "removed_elsewhere"];
const OLD_COPIES: readonly OldCopyWire[] = [
  "none",
  "replaced",
  "removed",
  "moved_to_trash",
  "kept",
  "pending",
];

/** A `DraftSavedView`, or null when it is not one. Unknown notes read as the careful one. */
export function draftSavedOf(body: unknown): DraftSavedWire | null {
  if (!isObject(body)) return null;
  const draftId = str(body.draftId);
  const folderId = str(body.folderId);
  const messageId = str(body.messageId);
  if (
    draftId === undefined ||
    folderId === undefined ||
    messageId === undefined ||
    typeof body.savedAt !== "number"
  )
    return null;
  const note =
    body.note === null || body.note === undefined
      ? null
      : (DRAFT_NOTES.find((n) => n === body.note) ?? "newer_copy_elsewhere");
  return {
    draftId,
    revision: typeof body.revision === "number" ? body.revision : 0,
    folderId,
    messageId,
    savedAt: body.savedAt,
    note,
    otherCopyId: str(body.otherCopyId) ?? null,
    oldCopy: OLD_COPIES.find((c) => c === body.oldCopy) ?? "kept",
    attachments: attachmentsOf(body.attachments),
  };
}

/** An `OpenedDraftView`, or null when it is not one. The HTML is passed on unchanged. */
function openedDraftOf(body: unknown): OpenedDraftWire | null {
  if (!isObject(body)) return null;
  const messageId = str(body.messageId);
  const accountId = str(body.accountId);
  if (messageId === undefined || accountId === undefined) return null;
  const link = isObject(body.link) ? body.link : null;
  const kind = link?.kind === "reply" || link?.kind === "forward" ? link.kind : null;
  return {
    messageId,
    accountId,
    draftId: str(body.draftId) ?? null,
    revision: typeof body.revision === "number" ? body.revision : null,
    to: addressesOf(body.to),
    cc: addressesOf(body.cc),
    bcc: addressesOf(body.bcc),
    subject: str(body.subject) ?? "",
    text: str(body.text) ?? "",
    html: str(body.html) ?? null,
    attachments: attachmentsOf(body.attachments),
    link: link && kind ? { kind, messageId: str(link.messageId) ?? null } : null,
    editable: body.editable !== false,
    savedAt: typeof body.savedAt === "number" ? body.savedAt : null,
  };
}

/** A `DraftChosenView`, or null when it is not one. Unknown outcomes read as the careful one. */
export function draftChosenOf(body: unknown): DraftChosenWire | null {
  if (!isObject(body)) return null;
  const draftsFolderId = str(body.draftsFolderId);
  if (draftsFolderId === undefined || !Array.isArray(body.trashed)) return null;
  const trashed: TrashedCopyWire[] = [];
  for (const t of body.trashed) {
    const messageId = isObject(t) ? str(t.messageId) : undefined;
    if (!isObject(t) || messageId === undefined) return null;
    trashed.push({ messageId, trashMessageId: str(t.trashMessageId) ?? null });
  }
  return {
    outcome: body.outcome === "done" ? "done" : "changed_again",
    keptId: str(body.keptId) ?? null,
    draftsFolderId,
    trashFolderId: str(body.trashFolderId) ?? null,
    trashed,
    otherCopyId: str(body.otherCopyId) ?? null,
  };
}

/** A `SavedToSentView`, or null when it is not one. */
export function savedToSentOf(body: unknown): SavedToSentWire | null {
  if (!isObject(body)) return null;
  const sentFolderId = str(body.sentFolderId);
  if (sentFolderId === undefined) return null;
  const draft =
    body.draft === "removed" || body.draft === "removing" ? body.draft : ("not_removed" as const);
  return {
    sentFolderId,
    sentMessageId: str(body.sentMessageId) ?? null,
    alreadySaved: body.alreadySaved === true,
    draft,
    replayed: body.replayed === true,
  };
}

/** The answer to a Save To Sent, by status and error code (see `saveDraftToSent`). */
function saveToSentResult(reply: Reply, texts: MailTexts): SaveToSentResult {
  const code = errorCode(reply.body);
  if (reply.status === 200) {
    const saved = savedToSentOf(reply.body);
    return saved
      ? { kind: "saved", saved }
      : { kind: "failed", message: "Unexpected answer from the server.", status: 200 };
  }
  switch (reply.status) {
    case 404:
      return { kind: "failed", message: "This draft is no longer there.", status: 404 };
    case 422:
      if (code === "mail_authentication_failed")
        return { kind: "failed", message: texts.authenticationFailed, status: 422 };
      return {
        kind: "failed",
        message: errorMessage(reply.body) || "The copy could not be saved in Sent.",
        status: 422,
      };
    case 429:
      return {
        kind: "busy",
        retryAfterSeconds: retryAfter(reply),
        throttled: code !== "mail_busy",
      };
    case 507:
      return { kind: "mailboxFull" };
    default:
      if (reply.status === 408 || (reply.status >= 500 && code === undefined))
        return { kind: "network" };
  }
  return {
    kind: "failed",
    message: mailFailure(reply, "Saving the copy in Sent", texts).message,
    status: reply.status,
  };
}

/** The answer to a draft save, by status and error code (see `saveDraft`). */
function saveDraftResult(reply: Reply, texts: MailTexts): SaveDraftResult {
  const code = errorCode(reply.body);
  if (reply.status === 200) {
    const saved = draftSavedOf(reply.body);
    return saved
      ? { kind: "saved", saved }
      : { kind: "failed", message: "Unexpected answer from the server.", status: 200 };
  }
  switch (reply.status) {
    case 400:
      return { kind: "invalid", fields: errorFields(reply.body) };
    case 409:
      if (code === "drafts_folder_missing") return { kind: "folderMissing" };
      break;
    case 413:
      return { kind: "tooLarge" };
    case 422:
      if (code === "validation_failed") return { kind: "invalid", fields: errorFields(reply.body) };
      if (code === "mail_action_refused")
        return {
          kind: "failed",
          message: errorMessage(reply.body) || "The mail server refused the draft.",
          status: 422,
        };
      if (code === "mail_authentication_failed")
        return { kind: "failed", message: texts.authenticationFailed, status: 422 };
      break;
    case 429:
      return {
        kind: "busy",
        retryAfterSeconds: retryAfter(reply),
        throttled: code !== "mail_busy",
      };
    case 507:
      return { kind: "mailboxFull" };
    case 404:
      return {
        kind: "failed",
        message: "This account is no longer available.",
        status: 404,
      };
    default:
      // A proxy's page, a timeout: the server did not answer as itself.
      if (reply.status === 408 || (reply.status >= 500 && code === undefined))
        return { kind: "network" };
  }
  return {
    kind: "failed",
    message: mailFailure(reply, "Saving the draft", texts).message,
    status: reply.status,
  };
}

/**
 * How each mail operation reaches the engine, as a `Reply`: over HTTP here
 * (`HttpMailExchange`), through Tauri's `invoke` in the desktop app (`api/tauri.ts`).
 * `ReplyMailClient` reads the replies, so both clients show the same texts.
 */
export interface MailExchange {
  accounts(options?: ReadOptions): Promise<Reply>;
  folders(accountId: string, options?: ReadOptions): Promise<Reply>;
  conversations(
    folderId: string,
    page: { offset: number; limit: number },
    options?: ReadOptions,
  ): Promise<Reply>;
  search(request: SearchParamsWire): Promise<Reply>;
  /** Search On The Mail Server and saved searches; exchanges without them answer `501`. */
  searchServer?(request: ServerSearchParamsWire): Promise<Reply>;
  openServerHit?(request: OpenServerHitParamsWire): Promise<Reply>;
  savedSearches?(): Promise<Reply>;
  createSavedSearch?(request: { name: string; query: SavedSearchQueryWire }): Promise<Reply>;
  changeSavedSearch?(
    savedSearchId: string,
    request: { name?: string; query?: SavedSearchQueryWire },
  ): Promise<Reply>;
  removeSavedSearch?(savedSearchId: string): Promise<Reply>;
  restoreSavedSearch?(savedSearchId: string): Promise<Reply>;
  conversation(conversationId: string, options?: ReadOptions): Promise<Reply>;
  body(messageId: string): Promise<Reply>;
  loadImages(messageId: string): Promise<Reply>;
  attachment(messageId: string, index: number): Promise<Reply & { file: Blob | null }>;
  /** Pictures in mail; exchanges without them answer `501`. */
  pictures?(messageId: string): Promise<Reply>;
  picture?(messageId: string, index: number): Promise<Reply & { file: Blob | null }>;
  pictureArchive?(messageId: string): Promise<Reply & { file: Blob | null }>;
  savePicture?(messageId: string, index: number): Promise<Reply>;
  savePictures?(messageId: string): Promise<Reply>;
  /** Save All for attachments: the server's ZIP (web), or the desktop app's folder. */
  attachmentArchive?(messageId: string): Promise<Reply & { file: Blob | null }>;
  saveAttachments?(messageId: string, again?: "same_folder" | "other_folder"): Promise<Reply>;
  saveAttachmentsProgress?(messageId: string): Promise<Reply>;
  stopSavingAttachments?(messageId: string): Promise<Reply>;
  trustSender?(messageId: string): Promise<Reply>;
  trustedSenders?(): Promise<Reply>;
  removeTrustedSender?(senderId: string): Promise<Reply>;
  setFlags(folderId: string, request: FlagsRequestWire): Promise<Reply>;
  moveMessages(folderId: string, request: MoveRequestWire): Promise<Reply>;
  /** Tags; exchanges without them answer `501`. */
  tags?(): Promise<Reply>;
  createTag?(request: { name: string; color?: TagColorWire }): Promise<Reply>;
  changeTag?(tagId: string, request: { name?: string; color?: TagColorWire }): Promise<Reply>;
  removeTag?(tagId: string): Promise<Reply>;
  restoreTag?(tagId: string): Promise<Reply>;
  adoptTag?(request: { keyword: string; color?: TagColorWire }): Promise<Reply>;
  addCommonTags?(): Promise<Reply>;
  tagMail?(folderId: string, request: TagMailRequestWire): Promise<Reply>;
  folderTagRules?(folderId: string): Promise<Reply>;
  tagConversations?(tagId: string, page: { offset: number; limit: number }): Promise<Reply>;
  tagPlaces?(tagId: string): Promise<Reply>;
  /** Signatures and templates (`api/signatures.ts`); exchanges without them have none. */
  signatures?(op: SignatureOp): Promise<Reply>;
  /** Send Later and Snooze (one operation: a route or a desktop command). */
  later?(op: LaterOp): Promise<Reply>;
  limits(): Promise<Reply>;
  /** Throws when the request may or may not have reached the engine. */
  send(accountId: string, request: SendRequestWire): Promise<Reply>;
  sentCopy(accountId: string, idempotencyKey: string): Promise<Reply>;
  draftsFolder(accountId: string): Promise<Reply>;
  setDraftsFolder(accountId: string, request: DraftsFolderRequestWire): Promise<Reply>;
  /** Throws when the server could not be reached. */
  saveDraft(accountId: string, request: SaveDraftRequestWire): Promise<Reply>;
  openDraft(messageId: string): Promise<Reply>;
  chooseDraftCopy(messageId: string, request: ChooseDraftCopyRequestWire): Promise<Reply>;
  /** Throws when the server could not be reached. */
  saveDraftToSent(messageId: string, idempotencyKey: string): Promise<Reply>;
  syncAccount(accountId: string): Promise<Reply>;
  syncSettings(): Promise<Reply>;
  setSyncSettings(choice: SyncChoice): Promise<Reply>;
  syncStatus(): Promise<Reply>;
  filters(accountId: string): Promise<Reply>;
  saveFilters(accountId: string, request: FiltersSaveRequestWire): Promise<Reply>;
  applyFilter(accountId: string, request: FilterApplyRequestWire): Promise<Reply>;
  vacation(accountId: string): Promise<Reply>;
  saveVacation(accountId: string, request: VacationSaveRequestWire): Promise<Reply>;
  addressBooks(options?: ReadOptions): Promise<Reply>;
  syncContacts(accountId: string): Promise<Reply>;
  contactsSyncStatus(accountId: string, options?: ReadOptions): Promise<Reply>;
  queryContacts(request: ContactQueryWire): Promise<Reply>;
  contact(contactId: string): Promise<Reply>;
  completeAddresses(request: { q: string; limit?: number }): Promise<Reply>;
  checkSenders(request: { senders: SenderQueryWire[] }, options?: ReadOptions): Promise<Reply>;
  forgetRecent(request: { address?: string; all?: boolean }): Promise<Reply>;
  contactRecipients(request: { ids: string[] }): Promise<Reply>;
  createContact(bookId: string, request: { fields: ContactFieldsWire }): Promise<Reply>;
  updateContact(
    contactId: string,
    request: { revision: string; base: ContactFieldsWire; fields: ContactFieldsWire },
  ): Promise<Reply>;
  deleteContacts(request: { ids: string[] }): Promise<Reply>;
  copyContact(contactId: string, request: { bookId: string }): Promise<Reply>;
  deletedContacts(options?: ReadOptions): Promise<Reply>;
  restoreContacts(request: { ids: string[] }): Promise<Reply>;
  exportContacts(request: ContactsExportTarget): Promise<Reply>;
  createList(
    bookId: string,
    request: { name: string; members: ListMemberRequestWire[] },
  ): Promise<Reply>;
  updateList(listId: string, request: ListChangeWire): Promise<Reply>;
  undoListChange(undoId: string): Promise<Reply>;
  copyList(listId: string, request: { bookId: string }): Promise<Reply>;
  contactLists(contactId: string, options?: ReadOptions): Promise<Reply>;
  contactDuplicates(
    accountId: string,
    hidden: boolean,
    options?: ReadOptions,
    contactId?: string,
  ): Promise<Reply>;
  hideDuplicates(request: { contactIds: string[]; hide: boolean }): Promise<Reply>;
  mergePreview(request: { contactIds: string[] }): Promise<Reply>;
  mergeContacts(request: MergeRequestWire): Promise<Reply>;
  finishMerge(mergeId: string): Promise<Reply>;
  undoMerge(mergeId: string): Promise<Reply>;
  calendars(options?: ReadOptions): Promise<Reply>;
  syncCalendars(accountId: string): Promise<Reply>;
  calendarSyncStatus(accountId: string, options?: ReadOptions): Promise<Reply>;
  setCalendarShown(calendarId: string, request: { shown: boolean }): Promise<Reply>;
  events(range: EventRangeRequest, options?: ReadOptions): Promise<Reply>;
  event(eventId: string, options?: ReadOptions): Promise<Reply>;
  searchEvents(request: EventSearchRequest, options?: ReadOptions): Promise<Reply>;
  eventEditor(eventId: string, occurrence: number | null): Promise<Reply>;
  createEvent(calendarId: string, request: { fields: EventFieldsWire }): Promise<Reply>;
  updateEvent(eventId: string, request: EventChangeWire): Promise<Reply>;
  deleteEvent(eventId: string, request: EventDeleteRequestWire): Promise<Reply>;
  transferEvent(eventId: string, request: EventTransferRequestWire): Promise<Reply>;
  splitSeries(eventId: string, request: SeriesSplitRequestWire): Promise<Reply>;
  openTransfers(): Promise<Reply>;
  resolveTransfer(transferId: string, request: { choice: TransferChoice }): Promise<Reply>;
  deletedEvents(): Promise<Reply>;
  restoreEvents(request: { ids: string[]; inviteAgain?: boolean }): Promise<Reply>;
  calendarSettings(): Promise<Reply>;
  setCalendarSettings(request: CalendarSettingsWire): Promise<Reply>;
  reminders(range: EventRangeRequest, options?: ReadOptions): Promise<Reply>;
  setReminderState(request: ReminderStateRequestWire): Promise<Reply>;
  subscribeCalendar(accountId: string, request: SubscribeRequestWire): Promise<Reply>;
  refreshSubscription(calendarId: string): Promise<Reply>;
  updateSubscription(
    calendarId: string,
    request: { name?: string | null; refresh?: SubscriptionRefresh | null },
  ): Promise<Reply>;
  removeSubscription(calendarId: string): Promise<Reply>;
  restoreSubscription(calendarId: string): Promise<Reply>;
  removedSubscriptions(): Promise<Reply>;
  readCalendarFile(calendarId: string, fileName: string, text: string): Promise<Reply>;
  previewImport(token: string, request: { calendarId: string }): Promise<Reply>;
  importEvents(token: string, request: { calendarId: string; uids: string[] }): Promise<Reply>;
  forgetImport(token: string): Promise<Reply>;
  exportCalendar(calendarId: string, request: CalendarExportRequestWire): Promise<Reply>;
  answerEvent(eventId: string, request: EventAnswerRequestWire): Promise<Reply>;
  freeBusy(calendarId: string, request: FreeBusyRequestWire, options?: ReadOptions): Promise<Reply>;
  messageInvitation(messageId: string, timeZone?: string): Promise<Reply>;
  answerInvitation(messageId: string, request: InvitationAnswerRequestWire): Promise<Reply>;
  updateInvitation(messageId: string, request: InvitationChangeRequestWire): Promise<Reply>;
  removeInvitation(messageId: string, request: InvitationChangeRequestWire): Promise<Reply>;
  addInvitation(messageId: string, request: InvitationAddRequestWire): Promise<Reply>;
}

/** The body of a reminder dismissed or snoozed. */
export interface ReminderStateRequestWire {
  eventId: string;
  occurrence: number;
  action: "dismiss" | "snooze";
  until?: number | null;
}

class HttpMailExchange implements MailExchange {
  constructor(private readonly http: Transport) {}

  accounts(options?: ReadOptions): Promise<Reply> {
    return this.http.request("GET", "/mail/accounts", "none", undefined, options);
  }

  folders(accountId: string, options?: ReadOptions): Promise<Reply> {
    return this.http.request(
      "GET",
      `/mail/accounts/${encodeURIComponent(accountId)}/folders`,
      "none",
      undefined,
      options,
    );
  }

  conversations(
    folderId: string,
    page: { offset: number; limit: number },
    options?: ReadOptions,
  ): Promise<Reply> {
    const query = `offset=${String(page.offset)}&limit=${String(page.limit)}`;
    return this.http.request(
      "GET",
      `/mail/folders/${encodeURIComponent(folderId)}/conversations?${query}`,
      "none",
      undefined,
      options,
    );
  }

  search(request: SearchParamsWire): Promise<Reply> {
    return this.http.request("POST", "/mail/search", "session", request);
  }

  searchServer(request: ServerSearchParamsWire): Promise<Reply> {
    return this.http.request("POST", "/mail/search/server", "session", request);
  }

  openServerHit(request: OpenServerHitParamsWire): Promise<Reply> {
    return this.http.request("POST", "/mail/search/server/open", "session", request);
  }

  savedSearches(): Promise<Reply> {
    return this.http.request("GET", "/mail/saved-searches", "session");
  }

  createSavedSearch(request: { name: string; query: SavedSearchQueryWire }): Promise<Reply> {
    return this.http.request("POST", "/mail/saved-searches", "session", request);
  }

  changeSavedSearch(
    savedSearchId: string,
    request: { name?: string; query?: SavedSearchQueryWire },
  ): Promise<Reply> {
    return this.http.request(
      "PUT",
      `/mail/saved-searches/${encodeURIComponent(savedSearchId)}`,
      "session",
      request,
    );
  }

  removeSavedSearch(savedSearchId: string): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/saved-searches/${encodeURIComponent(savedSearchId)}/remove`,
      "session",
    );
  }

  restoreSavedSearch(savedSearchId: string): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/saved-searches/${encodeURIComponent(savedSearchId)}/restore`,
      "session",
    );
  }

  conversation(conversationId: string, options?: ReadOptions): Promise<Reply> {
    return this.http.request(
      "GET",
      `/mail/conversations/${encodeURIComponent(conversationId)}`,
      "none",
      undefined,
      options,
    );
  }

  body(messageId: string): Promise<Reply> {
    return this.http.request("GET", `/mail/messages/${encodeURIComponent(messageId)}/body`, "none");
  }

  loadImages(messageId: string): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/messages/${encodeURIComponent(messageId)}/images`,
      "session",
    );
  }

  attachment(messageId: string, index: number): Promise<Reply & { file: Blob | null }> {
    return this.http.download(
      `/mail/messages/${encodeURIComponent(messageId)}/attachments/${String(index)}`,
    );
  }

  pictures(messageId: string): Promise<Reply> {
    return this.http.request(
      "GET",
      `/mail/messages/${encodeURIComponent(messageId)}/pictures`,
      "session",
    );
  }

  picture(messageId: string, index: number): Promise<Reply & { file: Blob | null }> {
    return this.http.download(
      `/mail/messages/${encodeURIComponent(messageId)}/pictures/${String(index)}`,
    );
  }

  pictureArchive(messageId: string): Promise<Reply & { file: Blob | null }> {
    return this.http.download(`/mail/messages/${encodeURIComponent(messageId)}/picture-archive`);
  }

  attachmentArchive(messageId: string): Promise<Reply & { file: Blob | null }> {
    return this.http.download(`/mail/messages/${encodeURIComponent(messageId)}/attachment-archive`);
  }

  trustSender(messageId: string): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/messages/${encodeURIComponent(messageId)}/trusted-sender`,
      "session",
    );
  }

  trustedSenders(): Promise<Reply> {
    return this.http.request("GET", "/mail/trusted-senders", "session");
  }

  removeTrustedSender(senderId: string): Promise<Reply> {
    return this.http.request(
      "DELETE",
      `/mail/trusted-senders/${encodeURIComponent(senderId)}`,
      "session",
    );
  }

  setFlags(folderId: string, request: FlagsRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/folders/${encodeURIComponent(folderId)}/flags`,
      "session",
      request,
    );
  }

  moveMessages(folderId: string, request: MoveRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/folders/${encodeURIComponent(folderId)}/move`,
      "session",
      request,
    );
  }

  tags(): Promise<Reply> {
    return this.http.request("GET", "/mail/tags", "session");
  }

  signatures(op: SignatureOp): Promise<Reply> {
    const route = signatureRoute(op);
    return this.http.request(route.method, route.path, "session", route.body);
  }

  later(op: LaterOp): Promise<Reply> {
    const route = laterRoute(op);
    return this.http.request(route.method, route.path, "session", route.body);
  }

  createTag(request: { name: string; color?: TagColorWire }): Promise<Reply> {
    return this.http.request("POST", "/mail/tags", "session", request);
  }

  changeTag(tagId: string, request: { name?: string; color?: TagColorWire }): Promise<Reply> {
    return this.http.request("PUT", `/mail/tags/${encodeURIComponent(tagId)}`, "session", request);
  }

  removeTag(tagId: string): Promise<Reply> {
    return this.http.request("POST", `/mail/tags/${encodeURIComponent(tagId)}/remove`, "session");
  }

  restoreTag(tagId: string): Promise<Reply> {
    return this.http.request("POST", `/mail/tags/${encodeURIComponent(tagId)}/restore`, "session");
  }

  adoptTag(request: { keyword: string; color?: TagColorWire }): Promise<Reply> {
    return this.http.request("POST", "/mail/tags/adopt", "session", request);
  }

  addCommonTags(): Promise<Reply> {
    return this.http.request("POST", "/mail/tags/common", "session");
  }

  tagMail(folderId: string, request: TagMailRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/folders/${encodeURIComponent(folderId)}/tags`,
      "session",
      request,
    );
  }

  folderTagRules(folderId: string): Promise<Reply> {
    return this.http.request(
      "GET",
      `/mail/folders/${encodeURIComponent(folderId)}/tag-rules`,
      "session",
    );
  }

  tagConversations(tagId: string, page: { offset: number; limit: number }): Promise<Reply> {
    const query = `offset=${String(page.offset)}&limit=${String(page.limit)}`;
    return this.http.request(
      "GET",
      `/mail/tags/${encodeURIComponent(tagId)}/conversations?${query}`,
      "session",
    );
  }

  tagPlaces(tagId: string): Promise<Reply> {
    return this.http.request("GET", `/mail/tags/${encodeURIComponent(tagId)}/places`, "session");
  }

  limits(): Promise<Reply> {
    return this.http.request("GET", "/mail/limits", "none");
  }

  send(accountId: string, request: SendRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/accounts/${encodeURIComponent(accountId)}/send`,
      "session",
      request,
    );
  }

  sentCopy(accountId: string, idempotencyKey: string): Promise<Reply> {
    return this.http.request(
      "GET",
      `/mail/accounts/${encodeURIComponent(accountId)}/sent-copies/${encodeURIComponent(idempotencyKey)}`,
      "none",
    );
  }

  draftsFolder(accountId: string): Promise<Reply> {
    return this.http.request(
      "GET",
      `/mail/accounts/${encodeURIComponent(accountId)}/drafts-folder`,
      "none",
    );
  }

  setDraftsFolder(accountId: string, request: DraftsFolderRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/accounts/${encodeURIComponent(accountId)}/drafts-folder`,
      "session",
      request,
    );
  }

  saveDraft(accountId: string, request: SaveDraftRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/accounts/${encodeURIComponent(accountId)}/drafts`,
      "session",
      request,
    );
  }

  openDraft(messageId: string): Promise<Reply> {
    return this.http.request(
      "GET",
      `/mail/messages/${encodeURIComponent(messageId)}/draft`,
      "none",
    );
  }

  chooseDraftCopy(messageId: string, request: ChooseDraftCopyRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/messages/${encodeURIComponent(messageId)}/draft/choose`,
      "session",
      request,
    );
  }

  saveDraftToSent(messageId: string, idempotencyKey: string): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/messages/${encodeURIComponent(messageId)}/draft/save-to-sent`,
      "session",
      { idempotencyKey },
    );
  }

  syncAccount(accountId: string): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/accounts/${encodeURIComponent(accountId)}/sync`,
      "session",
    );
  }

  syncSettings(): Promise<Reply> {
    return this.http.request("GET", "/mail/sync-settings", "none");
  }

  setSyncSettings(choice: SyncChoice): Promise<Reply> {
    return this.http.request("PUT", "/mail/sync-settings", "session", { choice });
  }

  syncStatus(): Promise<Reply> {
    return this.http.request("GET", "/mail/sync-status", "none");
  }

  filters(accountId: string): Promise<Reply> {
    return this.http.request(
      "GET",
      `/mail/accounts/${encodeURIComponent(accountId)}/filters`,
      "none",
    );
  }

  saveFilters(accountId: string, request: FiltersSaveRequestWire): Promise<Reply> {
    return this.http.request(
      "PUT",
      `/mail/accounts/${encodeURIComponent(accountId)}/filters`,
      "session",
      request,
    );
  }

  applyFilter(accountId: string, request: FilterApplyRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/accounts/${encodeURIComponent(accountId)}/filters/apply`,
      "session",
      request,
    );
  }

  vacation(accountId: string): Promise<Reply> {
    return this.http.request(
      "GET",
      `/mail/accounts/${encodeURIComponent(accountId)}/vacation`,
      "none",
    );
  }

  saveVacation(accountId: string, request: VacationSaveRequestWire): Promise<Reply> {
    return this.http.request(
      "PUT",
      `/mail/accounts/${encodeURIComponent(accountId)}/vacation`,
      "session",
      request,
    );
  }

  addressBooks(options?: ReadOptions): Promise<Reply> {
    return this.http.request("GET", "/mail/address-books", "none", undefined, options);
  }

  syncContacts(accountId: string): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/accounts/${encodeURIComponent(accountId)}/contacts/sync`,
      "session",
    );
  }

  contactsSyncStatus(accountId: string, options?: ReadOptions): Promise<Reply> {
    return this.http.request(
      "GET",
      `/mail/accounts/${encodeURIComponent(accountId)}/contacts/sync`,
      "none",
      undefined,
      options,
    );
  }

  queryContacts(request: ContactQueryWire): Promise<Reply> {
    return this.http.request("POST", "/mail/contacts/query", "session", request);
  }

  contact(contactId: string): Promise<Reply> {
    return this.http.request("GET", `/mail/contacts/${encodeURIComponent(contactId)}`, "none");
  }

  completeAddresses(request: { q: string; limit?: number }): Promise<Reply> {
    return this.http.request("POST", "/mail/contacts/complete", "session", request);
  }

  checkSenders(request: { senders: SenderQueryWire[] }, options?: ReadOptions): Promise<Reply> {
    return this.http.request("POST", "/mail/contacts/senders", "session", request, options);
  }

  forgetRecent(request: { address?: string; all?: boolean }): Promise<Reply> {
    return this.http.request("POST", "/mail/contacts/recent/forget", "session", request);
  }

  contactRecipients(request: { ids: string[] }): Promise<Reply> {
    return this.http.request("POST", "/mail/contacts/recipients", "session", request);
  }

  createContact(bookId: string, request: { fields: ContactFieldsWire }): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/address-books/${encodeURIComponent(bookId)}/contacts`,
      "session",
      request,
    );
  }

  updateContact(
    contactId: string,
    request: { revision: string; base: ContactFieldsWire; fields: ContactFieldsWire },
  ): Promise<Reply> {
    return this.http.request(
      "PUT",
      `/mail/contacts/${encodeURIComponent(contactId)}`,
      "session",
      request,
    );
  }

  deleteContacts(request: { ids: string[] }): Promise<Reply> {
    return this.http.request("POST", "/mail/contacts/delete", "session", request);
  }

  copyContact(contactId: string, request: { bookId: string }): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/contacts/${encodeURIComponent(contactId)}/copy`,
      "session",
      request,
    );
  }

  deletedContacts(options?: ReadOptions): Promise<Reply> {
    return this.http.request("GET", "/mail/contacts/deleted", "none", undefined, options);
  }

  restoreContacts(request: { ids: string[] }): Promise<Reply> {
    return this.http.request("POST", "/mail/contacts/deleted/restore", "session", request);
  }

  exportContacts(request: ContactsExportTarget): Promise<Reply> {
    return this.http.request("POST", "/mail/contacts/export", "session", request);
  }

  createList(
    bookId: string,
    request: { name: string; members: ListMemberRequestWire[] },
  ): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/address-books/${encodeURIComponent(bookId)}/lists`,
      "session",
      request,
    );
  }

  updateList(listId: string, request: ListChangeWire): Promise<Reply> {
    return this.http.request(
      "PUT",
      `/mail/lists/${encodeURIComponent(listId)}`,
      "session",
      request,
    );
  }

  undoListChange(undoId: string): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/list-changes/${encodeURIComponent(undoId)}/undo`,
      "session",
    );
  }

  copyList(listId: string, request: { bookId: string }): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/lists/${encodeURIComponent(listId)}/copy`,
      "session",
      request,
    );
  }

  contactLists(contactId: string, options?: ReadOptions): Promise<Reply> {
    return this.http.request(
      "GET",
      `/mail/contacts/${encodeURIComponent(contactId)}/lists`,
      "none",
      undefined,
      options,
    );
  }

  contactDuplicates(
    accountId: string,
    hidden: boolean,
    options?: ReadOptions,
    contactId?: string,
  ): Promise<Reply> {
    const query = new URLSearchParams();
    if (hidden) query.set("hidden", "true");
    if (contactId !== undefined) query.set("contactId", contactId);
    const q = query.toString();
    return this.http.request(
      "GET",
      `/mail/accounts/${encodeURIComponent(accountId)}/contact-duplicates${q ? `?${q}` : ""}`,
      "none",
      undefined,
      options,
    );
  }

  hideDuplicates(request: { contactIds: string[]; hide: boolean }): Promise<Reply> {
    return this.http.request("POST", "/mail/contact-duplicates/hidden", "session", request);
  }

  mergePreview(request: { contactIds: string[] }): Promise<Reply> {
    return this.http.request("POST", "/mail/contact-merges/preview", "session", request);
  }

  mergeContacts(request: MergeRequestWire): Promise<Reply> {
    return this.http.request("POST", "/mail/contact-merges", "session", request);
  }

  finishMerge(mergeId: string): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/contact-merges/${encodeURIComponent(mergeId)}/finish`,
      "session",
    );
  }

  undoMerge(mergeId: string): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/contact-merges/${encodeURIComponent(mergeId)}/undo`,
      "session",
    );
  }

  calendars(options?: ReadOptions): Promise<Reply> {
    return this.http.request("GET", "/mail/calendars", "none", undefined, options);
  }

  syncCalendars(accountId: string): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/accounts/${encodeURIComponent(accountId)}/calendars/sync`,
      "session",
    );
  }

  calendarSyncStatus(accountId: string, options?: ReadOptions): Promise<Reply> {
    return this.http.request(
      "GET",
      `/mail/accounts/${encodeURIComponent(accountId)}/calendars/sync`,
      "none",
      undefined,
      options,
    );
  }

  setCalendarShown(calendarId: string, request: { shown: boolean }): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/calendars/${encodeURIComponent(calendarId)}/shown`,
      "session",
      request,
    );
  }

  events(range: EventRangeRequest, options?: ReadOptions): Promise<Reply> {
    const query = new URLSearchParams({
      from: String(range.from),
      to: String(range.to),
      timeZone: range.timeZone,
    });
    // Sent only when asked: the server's default leaves declined meetings out.
    if (range.showDeclined === true) query.set("showDeclined", "true");
    return this.http.request(
      "GET",
      `/mail/calendars/events?${query.toString()}`,
      "none",
      undefined,
      options,
    );
  }

  event(eventId: string, options?: ReadOptions): Promise<Reply> {
    return this.http.request(
      "GET",
      `/mail/calendars/events/${encodeURIComponent(eventId)}`,
      "none",
      undefined,
      options,
    );
  }

  searchEvents(request: EventSearchRequest, options?: ReadOptions): Promise<Reply> {
    // A POST only so the words travel in the body, never in the URL; passive when the panel
    // searches again by itself (after a sync), and aborted when a newer search replaces it.
    return this.http.request(
      "POST",
      "/mail/calendars/search",
      "session",
      {
        q: request.q,
        timeZone: request.timeZone,
        ...(request.showDeclined === true ? { showDeclined: true } : {}),
      },
      options,
    );
  }

  eventEditor(eventId: string, occurrence: number | null): Promise<Reply> {
    const query = occurrence === null ? "" : `?occurrence=${String(occurrence)}`;
    return this.http.request(
      "GET",
      `/mail/calendars/events/${encodeURIComponent(eventId)}/editor${query}`,
      "none",
    );
  }

  createEvent(calendarId: string, request: { fields: EventFieldsWire }): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/calendars/${encodeURIComponent(calendarId)}/events`,
      "session",
      request,
    );
  }

  updateEvent(eventId: string, request: EventChangeWire): Promise<Reply> {
    return this.http.request(
      "PUT",
      `/mail/calendars/events/${encodeURIComponent(eventId)}`,
      "session",
      request,
    );
  }

  deleteEvent(eventId: string, request: EventDeleteRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/calendars/events/${encodeURIComponent(eventId)}/delete`,
      "session",
      request,
    );
  }

  transferEvent(eventId: string, request: EventTransferRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/calendars/events/${encodeURIComponent(eventId)}/transfer`,
      "session",
      request,
    );
  }

  splitSeries(eventId: string, request: SeriesSplitRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/calendars/events/${encodeURIComponent(eventId)}/split`,
      "session",
      request,
    );
  }

  openTransfers(): Promise<Reply> {
    return this.http.request("GET", "/mail/calendars/transfers", "none");
  }

  resolveTransfer(transferId: string, request: { choice: TransferChoice }): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/calendars/transfers/${encodeURIComponent(transferId)}`,
      "session",
      request,
    );
  }

  deletedEvents(): Promise<Reply> {
    return this.http.request("GET", "/mail/calendars/deleted", "none");
  }

  restoreEvents(request: { ids: string[]; inviteAgain?: boolean }): Promise<Reply> {
    return this.http.request("POST", "/mail/calendars/deleted/restore", "session", request);
  }

  calendarSettings(): Promise<Reply> {
    return this.http.request("GET", "/mail/calendar-settings", "none");
  }

  setCalendarSettings(request: CalendarSettingsWire): Promise<Reply> {
    return this.http.request("PUT", "/mail/calendar-settings", "session", request);
  }

  reminders(range: EventRangeRequest, options?: ReadOptions): Promise<Reply> {
    const query = new URLSearchParams({
      from: String(range.from),
      to: String(range.to),
      timeZone: range.timeZone,
    });
    return this.http.request(
      "GET",
      `/mail/calendars/reminders?${query.toString()}`,
      "none",
      undefined,
      options,
    );
  }

  setReminderState(request: ReminderStateRequestWire): Promise<Reply> {
    return this.http.request("POST", "/mail/calendars/reminders/state", "session", request);
  }

  subscribeCalendar(accountId: string, request: SubscribeRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/accounts/${encodeURIComponent(accountId)}/calendars/subscriptions`,
      "session",
      request,
    );
  }

  refreshSubscription(calendarId: string): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/calendars/${encodeURIComponent(calendarId)}/subscription/refresh`,
      "session",
    );
  }

  updateSubscription(
    calendarId: string,
    request: { name?: string | null; refresh?: SubscriptionRefresh | null },
  ): Promise<Reply> {
    return this.http.request(
      "PUT",
      `/mail/calendars/${encodeURIComponent(calendarId)}/subscription`,
      "session",
      request,
    );
  }

  removeSubscription(calendarId: string): Promise<Reply> {
    return this.http.request(
      "DELETE",
      `/mail/calendars/${encodeURIComponent(calendarId)}/subscription`,
      "session",
    );
  }

  restoreSubscription(calendarId: string): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/calendars/${encodeURIComponent(calendarId)}/subscription/restore`,
      "session",
    );
  }

  removedSubscriptions(): Promise<Reply> {
    return this.http.request("GET", "/mail/calendars/subscriptions/removed", "none");
  }

  readCalendarFile(calendarId: string, fileName: string, text: string): Promise<Reply> {
    // The name goes in a header, never the address (which access logs keep).
    return this.http.sendText(
      `/mail/calendars/${encodeURIComponent(calendarId)}/import`,
      "text/calendar; charset=utf-8",
      text,
      { [FILE_NAME_HEADER]: encodeURIComponent(fileName) },
    );
  }

  exportCalendar(calendarId: string, request: CalendarExportRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/calendars/${encodeURIComponent(calendarId)}/export`,
      "session",
      request,
    );
  }

  previewImport(token: string, request: { calendarId: string }): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/calendars/imports/${encodeURIComponent(token)}/preview`,
      "session",
      request,
    );
  }

  importEvents(token: string, request: { calendarId: string; uids: string[] }): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/calendars/imports/${encodeURIComponent(token)}/events`,
      "session",
      request,
    );
  }

  forgetImport(token: string): Promise<Reply> {
    return this.http.request(
      "DELETE",
      `/mail/calendars/imports/${encodeURIComponent(token)}`,
      "session",
    );
  }

  answerEvent(eventId: string, request: EventAnswerRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/calendars/events/${encodeURIComponent(eventId)}/answer`,
      "session",
      request,
    );
  }

  freeBusy(
    calendarId: string,
    request: FreeBusyRequestWire,
    options?: ReadOptions,
  ): Promise<Reply> {
    // A POST so the addresses travel in the body, never in the URL; aborted when the
    // meeting's time or people change before the answer.
    return this.http.request(
      "POST",
      `/mail/calendars/${encodeURIComponent(calendarId)}/free-busy`,
      "session",
      { people: request.people, from: request.from, to: request.to },
      options,
    );
  }

  messageInvitation(messageId: string, timeZone?: string): Promise<Reply> {
    const query = timeZone === undefined ? "" : `?${new URLSearchParams({ timeZone }).toString()}`;
    return this.http.request(
      "GET",
      `/mail/messages/${encodeURIComponent(messageId)}/invitation${query}`,
      "none",
    );
  }

  answerInvitation(messageId: string, request: InvitationAnswerRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/messages/${encodeURIComponent(messageId)}/invitation/answer`,
      "session",
      request,
    );
  }

  updateInvitation(messageId: string, request: InvitationChangeRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/messages/${encodeURIComponent(messageId)}/invitation/update`,
      "session",
      request,
    );
  }

  removeInvitation(messageId: string, request: InvitationChangeRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/messages/${encodeURIComponent(messageId)}/invitation/remove`,
      "session",
      request,
    );
  }

  addInvitation(messageId: string, request: InvitationAddRequestWire): Promise<Reply> {
    return this.http.request(
      "POST",
      `/mail/messages/${encodeURIComponent(messageId)}/invitation/add`,
      "session",
      request,
    );
  }
}

export interface ReplyMailClientOptions {
  /** The frame document's address; null when the client cannot serve one (text is shown). */
  htmlUrl: (messageId: string, withImages: boolean, options?: FrameOptions) => string | null;
  texts?: MailTexts;
  /** Where signatures and templates are kept (D24, D25): the server unless said. */
  keptOn?: "server" | "computer";
}

/**
 * The mail client over a `MailExchange`: reads every reply, and turns failures into an
 * `ApiError` (or a `SendResult` / `SyncResult`) whose message can be shown as it is.
 */
export class ReplyMailClient implements MailClient {
  private readonly texts: MailTexts;
  /** Signatures and templates, when the exchange has them. */
  readonly signatureStore?: SignatureStore;
  /** Send Later and Snooze, when the exchange has them. */
  readonly laterStore?: LaterStore;

  constructor(
    private readonly exchange: MailExchange,
    private readonly options: ReplyMailClientOptions,
  ) {
    this.texts = options.texts ?? SERVER_MAIL_TEXTS;
    const signatures = exchange.signatures?.bind(exchange);
    if (signatures)
      this.signatureStore = new SignatureStore(signatures, options.keptOn ?? "server");
    const later = exchange.later?.bind(exchange);
    if (later) this.laterStore = new LaterStore(later);
  }

  private async get(request: Promise<Reply>, what: string): Promise<unknown> {
    const reply = await request;
    if (reply.status !== 200 || reply.body === null) throw mailFailure(reply, what, this.texts);
    return reply.body;
  }

  /** GET /mail/accounts → 200 `MailAccountView[]`. */
  async accounts(options?: ReadOptions): Promise<MailAccountWire[]> {
    const list = objects(await this.get(this.exchange.accounts(options), "Loading accounts")) as
      MailAccountWire[] | null;
    if (!list) throw new ApiError("Unexpected accounts from the server", 200);
    return list;
  }

  /** GET /mail/accounts/{id}/folders → 200 `MailFolderView[]`; 404 not yours or gone. */
  async folders(accountId: string, options?: ReadOptions): Promise<MailFolderWire[]> {
    const body = await this.get(this.exchange.folders(accountId, options), "Loading folders");
    const list = objects(body) as MailFolderWire[] | null;
    if (!list) throw new ApiError("Unexpected folders from the server", 200);
    return list;
  }

  /** GET /mail/folders/{id}/conversations?offset&limit → 200 `ConversationPageView`. */
  async conversations(
    folderId: string,
    page: { offset: number; limit: number },
    options?: ReadOptions,
  ): Promise<ConversationPageWire> {
    const body = await this.get(
      this.exchange.conversations(folderId, page, options),
      "Loading conversations",
    );
    if (!isObject(body) || objects(body.items) === null)
      throw new ApiError("Unexpected conversations from the server", 200);
    return body as unknown as ConversationPageWire;
  }

  /**
   * POST /mail/search `SearchRequest` → 200 `SearchPageView`. The words travel in the
   * body, never the URL, so they stay out of proxy logs and browser history.
   */
  async search(params: SearchParamsWire): Promise<SearchPageWire> {
    // Only the known fields, and only those set: nothing else reaches the server.
    const request: SearchParamsWire = { offset: params.offset, limit: params.limit };
    const keys = [
      "q",
      "accountId",
      "folderId",
      "includeJunkAndTrash",
      "from",
      "sentTo",
      "subject",
      "after",
      "before",
      "hasAttachment",
      "unread",
      "flagged",
      "keywords",
      "folderIds",
      "sort",
    ] as const;
    for (const key of keys) {
      const value = params[key];
      if (value !== undefined && value !== false)
        (request as unknown as Record<string, unknown>)[key] = value;
    }
    const reply = await this.exchange.search(request);
    if (reply.status === 422) {
      const problem = errorFields(reply.body)[0];
      const code = problem?.code;
      const text =
        code === "too_long"
          ? "Use at most 200 characters and 10 words."
          : code === "too_broad"
            ? "This search takes too long. Add more words, or longer ones."
            : code === "required"
              ? "Enter something to search for."
              : code === "too_far"
                ? "Only the first 1,000 results can be shown. Add words or filters."
                : code === "too_many"
                  ? "This filter names too many things."
                  : problem?.field === "after"
                    ? "The first day must come before the last day."
                    : "Searching failed: the server refused the request.";
      throw new ApiError(text, 422, errorCode(reply.body));
    }
    // Busy is either this person's own searches or the whole server's; the server
    // says which.
    if (reply.status === 429 && errorCode(reply.body) === "mail_busy")
      throw new ApiError(
        /^The server is running many searches/.test(errorMessage(reply.body))
          ? "The server is running many searches right now. Wait a moment and try again."
          : "Other searches of yours are still running. Wait a moment and try again.",
        429,
        "mail_busy",
      );
    if (reply.status === 404)
      throw new ApiError(
        "This folder is no longer available. Sync to bring the list up to date.",
        404,
        errorCode(reply.body),
      );
    if (reply.status !== 200 || reply.body === null)
      throw mailFailure(reply, "Searching", this.texts);
    const body = reply.body;
    if (!isObject(body) || objects(body.items) === null || typeof body.total !== "number")
      throw new ApiError("Unexpected search results from the server", 200);
    return body as unknown as SearchPageWire;
  }

  /**
   * POST /mail/search/server `ServerSearchRequest` → 200 `ServerSearchView`: one account
   * searched on its mail server (design/mockups/search.html D22). Only when the person
   * presses the button; read-only on the mail server.
   */
  async searchServer(params: ServerSearchParamsWire): Promise<ServerSearchWire> {
    const reply = await (this.exchange.searchServer?.(params) ?? notAvailable());
    if (reply.status === 422) {
      const problem = errorFields(reply.body)[0];
      throw new ApiError(
        problem?.code === "required" && problem.field === "q"
          ? "Enter something to search for."
          : problem?.field === "since" || problem?.field === "before"
            ? "Use a day as YYYY-MM-DD."
            : problem?.code === "too_long"
              ? "Use at most 200 characters and 10 words."
              : (problem?.message ?? "The mail server search was refused."),
        422,
        errorCode(reply.body),
      );
    }
    if (reply.status === 429 && errorCode(reply.body) === "mail_busy")
      throw new ApiError(
        "Another search on the mail server of yours is running. Wait for it to finish.",
        429,
        "mail_busy",
      );
    if (reply.status === 404)
      throw new ApiError(
        "This account or folder is no longer available. Sync to bring the list up to date.",
        404,
        errorCode(reply.body),
      );
    if (reply.status !== 200 || reply.body === null)
      throw mailFailure(reply, "Searching on the mail server", this.texts);
    const body = reply.body;
    if (
      !isObject(body) ||
      objects(body.hits) === null ||
      objects(body.folders) === null ||
      typeof body.matched !== "number"
    )
      throw new ApiError("Unexpected answer from the mail server search", 200);
    return body as unknown as ServerSearchWire;
  }

  /**
   * POST /mail/search/server/open `OpenServerHitRequest` → 200 `OpenedServerHitView`: a hit
   * that is not downloaded is fetched from the mail server and stored, so it opens (D22).
   */
  async openServerHit(params: OpenServerHitParamsWire): Promise<OpenedServerHitWire> {
    const reply = await (this.exchange.openServerHit?.(params) ?? notAvailable());
    if (reply.status === 404)
      throw new ApiError(
        "This folder is no longer available. Sync to bring the list up to date.",
        404,
        errorCode(reply.body),
      );
    if (reply.status !== 200 || reply.body === null)
      throw mailFailure(reply, "Opening this message from the mail server", this.texts);
    const body = reply.body;
    if (
      !isObject(body) ||
      typeof body.messageId !== "string" ||
      typeof body.conversationId !== "string"
    )
      throw new ApiError("Unexpected answer from the mail server", 200);
    return { messageId: body.messageId, conversationId: body.conversationId };
  }

  /** GET /mail/saved-searches → 200 `SavedSearchListView`. */
  async savedSearches(): Promise<SavedSearchListWire> {
    const body = await this.get(
      this.exchange.savedSearches?.() ?? notAvailable(),
      "Loading your saved searches",
    );
    if (!isObject(body) || objects(body.items) === null || objects(body.removed) === null)
      throw new ApiError("Unexpected saved searches from the server", 200);
    return body as unknown as SavedSearchListWire;
  }

  /** POST /mail/saved-searches → 200 `SavedSearchView`; 422 is a `FieldsError`. */
  async createSavedSearch(name: string, query: SavedSearchQueryWire): Promise<SavedSearchWire> {
    return this.savedChange(
      this.exchange.createSavedSearch?.({ name, query }),
      "Saving the search",
    );
  }

  /** PUT /mail/saved-searches/{id} → 200; 404 not (or no longer) listed. */
  async changeSavedSearch(
    savedSearchId: string,
    change: { name?: string; query?: SavedSearchQueryWire },
  ): Promise<SavedSearchWire> {
    return this.savedChange(
      this.exchange.changeSavedSearch?.(savedSearchId, change),
      "Changing the saved search",
    );
  }

  /** POST /mail/saved-searches/{id}/remove → 200 (kept for Undo, never deleted). */
  async removeSavedSearch(savedSearchId: string): Promise<SavedSearchWire> {
    return this.savedChange(
      this.exchange.removeSavedSearch?.(savedSearchId),
      "Removing the saved search",
    );
  }

  /** POST /mail/saved-searches/{id}/restore → 200 (Undo). */
  async restoreSavedSearch(savedSearchId: string): Promise<SavedSearchWire> {
    return this.savedChange(
      this.exchange.restoreSavedSearch?.(savedSearchId),
      "Putting the saved search back",
    );
  }

  private async savedChange(
    request: Promise<Reply> | undefined,
    what: string,
  ): Promise<SavedSearchWire> {
    const reply = await (request ?? notAvailable());
    if (reply.status === 200) {
      const body = reply.body;
      if (!isObject(body) || typeof body.id !== "string" || !isObject(body.query))
        throw new ApiError("Unexpected answer from the server", 200);
      return body as unknown as SavedSearchWire;
    }
    if (reply.status === 422 && errorCode(reply.body) === "validation_failed") {
      const fields = errorFields(reply.body);
      throw new FieldsError(
        fields[0]?.message ?? `${what} failed: the server refused the request.`,
        422,
        "validation_failed",
        fields,
      );
    }
    if (reply.status === 404)
      throw new ApiError(
        "This saved search, or an account or folder it names, is no longer available.",
        404,
        errorCode(reply.body),
      );
    throw mailFailure(reply, what, this.texts);
  }

  /** GET /mail/conversations/{id} → 200 `ConversationView`. */
  async conversation(conversationId: string, options?: ReadOptions): Promise<ConversationWire> {
    const body = await this.get(
      this.exchange.conversation(conversationId, options),
      "Loading the conversation",
    );
    if (!isObject(body) || objects(body.messages) === null)
      throw new ApiError("Unexpected conversation from the server", 200);
    return body as unknown as ConversationWire;
  }

  /**
   * GET /mail/messages/{id}/body → 200 `MessageBodyView` (text and the HTML status, never
   * HTML). An `html` field that is not as described is dropped, so the text is shown.
   */
  async body(messageId: string): Promise<MessageBodyWire> {
    const body = await this.get(this.exchange.body(messageId), "Loading the message");
    if (!isObject(body) || typeof body.hasHtml !== "boolean")
      throw new ApiError("Unexpected message from the server", 200);
    return { ...(body as unknown as MessageBodyWire), html: parseHtmlStatus(body.html) };
  }

  /**
   * GET /mail/messages/{id}/html (or `.../html/with-images`): the frame document,
   * loaded only by the sandboxed frame.
   */
  htmlUrl(messageId: string, withImages = false, options?: FrameOptions): string | null {
    return this.options.htmlUrl(messageId, withImages, options);
  }

  /**
   * POST /mail/messages/{id}/images → 200 `RemoteImagesView`; 409 `conflict` in Junk;
   * 429 `mail_busy` (another load, or the server is busy) or `rate_limited`; 404 gone or
   * not yours. The request names the message only.
   */
  async loadImages(messageId: string): Promise<RemoteImagesWire> {
    const reply = await this.exchange.loadImages(messageId);
    const code = errorCode(reply.body);
    if (reply.status === 409) throw new ApiError("Images are never loaded in Junk.", 409, code);
    if (reply.status === 429 && code === "mail_busy")
      throw new ApiError(this.texts.imagesBusy, 429, "mail_busy");
    if (reply.status !== 200) throw mailFailure(reply, "Loading images", this.texts);
    const report = parseRemoteImages(reply.body);
    if (!report) throw new ApiError("Unexpected answer from the server", 200);
    return report;
  }

  /**
   * GET /mail/messages/{id}/attachments/{index} → 200 the bytes (always a download of
   * type `application/octet-stream`); 413 larger than the server downloads; 429 too many
   * downloads at once; 404 gone or not yours.
   */
  async attachment(messageId: string, index: number): Promise<Blob> {
    const reply = await this.exchange.attachment(messageId, index);
    if (reply.file) return reply.file;
    if (reply.status === 413)
      throw new ApiError(
        "This attachment is larger than the server allows for downloads.",
        413,
        errorCode(reply.body),
      );
    if (reply.status === 429 && errorCode(reply.body) === "mail_busy")
      throw new ApiError(
        "Other downloads are still running. Wait for them to finish and try again.",
        429,
        "mail_busy",
      );
    throw mailFailure(reply, "Downloading the attachment", this.texts);
  }

  /**
   * GET /mail/messages/{id}/pictures → 200 `PictureListView`; 404 gone or not yours. The
   * pictures sent inside a message, with what Always Load From This Sender can do.
   */
  async pictures(messageId: string): Promise<PictureListWire> {
    const reply = await (this.exchange.pictures?.(messageId) ?? notAvailable());
    if (reply.status !== 200) throw mailFailure(reply, "Loading the pictures", this.texts);
    const list = parsePictureList(reply.body);
    if (!list) throw new ApiError("Unexpected answer from the server", 200);
    return list;
  }

  /**
   * GET /mail/messages/{id}/pictures/{index} → 200 the bytes (a download; the type is
   * decided again by the page from the bytes); 413, 429 and 404 like `attachment`.
   */
  async picture(messageId: string, index: number): Promise<Blob> {
    const reply = await (this.exchange.picture?.(messageId, index) ?? notAvailableFile());
    if (reply.file) return reply.file;
    throw this.fileFailure(reply, "This picture is larger than the server allows for downloads.");
  }

  /** GET /mail/messages/{id}/picture-archive → 200 a ZIP of every picture (Save All). */
  async pictureArchive(messageId: string): Promise<Blob> {
    const reply = await (this.exchange.pictureArchive?.(messageId) ?? notAvailableFile());
    if (reply.file) return reply.file;
    throw this.fileFailure(
      reply,
      "These pictures are larger together than the server hands out at once. Save them one at a time.",
    );
  }

  private fileFailure(reply: Reply, tooLarge: string): ApiError {
    const code = errorCode(reply.body);
    if (reply.status === 413) return new ApiError(tooLarge, 413, code);
    if (reply.status === 429 && code === "mail_busy")
      return new ApiError(
        "Other downloads are still running. Wait for them to finish and try again.",
        429,
        "mail_busy",
      );
    return mailFailure(reply, "Downloading the picture", this.texts);
  }

  /** The desktop app's Save dialog for one picture (see `TauriMailClient`). */
  async savePicture(messageId: string, index: number): Promise<SaveOutcome> {
    const reply = await (this.exchange.savePicture?.(messageId, index) ?? notAvailable());
    const status = isObject(reply.body) ? reply.body.status : undefined;
    if (reply.status === 200 && (status === "saved" || status === "cancelled")) return status;
    throw this.saveFailure(reply, "Saving the picture");
  }

  /** The desktop app's folder choice for Save All (see `TauriMailClient`). */
  async savePictures(messageId: string): Promise<SaveAllOutcome> {
    const reply = await (this.exchange.savePictures?.(messageId) ?? notAvailable());
    const body = reply.body;
    if (reply.status === 200 && isObject(body)) {
      if (body.status === "cancelled") return { outcome: "cancelled" };
      const folder = str(body.folder);
      if (body.status === "saved" && folder)
        return { outcome: "saved", folder, saved: count(body.saved) };
    }
    throw this.saveFailure(reply, "Saving the pictures");
  }

  /**
   * GET /mail/messages/{id}/attachment-archive → 200 `attachments.zip` of the listed
   * attachments (Save All). `x-attachments-left-out` names, by index, the ones that could
   * not be read and are not in it. 413 above the limits; 404 none, gone or not yours.
   */
  async attachmentArchive(messageId: string): Promise<AttachmentArchive> {
    const reply = await (this.exchange.attachmentArchive?.(messageId) ?? notAvailableFile());
    if (reply.file) return { file: reply.file, leftOut: leftOutHeader(reply.headers) };
    const code = errorCode(reply.body);
    if (reply.status === 413)
      throw new ApiError(
        "These attachments are larger together than one ZIP file holds. Download them one at a time.",
        413,
        code,
      );
    if (reply.status === 429 && code === "mail_busy")
      throw new ApiError(
        "Other downloads are still running. Wait for them to finish and try again.",
        429,
        "mail_busy",
      );
    throw mailFailure(reply, "Preparing the ZIP file", this.texts);
  }

  /**
   * The desktop app's Save All for attachments (see `TauriMailClient`): `again` tries the
   * files not saved last time, into the same folder or another one.
   */
  async saveAttachments(messageId: string, again?: SaveAgain): Promise<SaveAttachmentsWire> {
    const reply = await (this.exchange.saveAttachments?.(messageId, again) ?? notAvailable());
    if (reply.status === 200) {
      const result = saveAttachmentsResult(reply.body);
      if (result) return result;
    }
    const code = errorCode(reply.body);
    if (reply.status === 413)
      throw new ApiError(
        errorMessage(reply.body) || "This message has too many attachments to save at once.",
        413,
        code,
      );
    // Try Again with nothing waiting (another window saved, or the app locked meanwhile).
    if (reply.status === 409)
      throw new ApiError(
        errorMessage(reply.body) || "Nothing is waiting to be saved again. Press Save All.",
        409,
        code,
      );
    if (reply.status === 429 && code === "mail_busy")
      throw new ApiError(
        errorMessage(reply.body) ||
          "Other files are still being saved. Wait for them to finish and try again.",
        429,
        code,
      );
    throw this.saveFailure(reply, "Saving the attachments");
  }

  /** How the desktop app's Save All is going (polled while it runs). */
  async saveAttachmentsProgress(messageId: string): Promise<SaveAttachmentsProgressWire> {
    const reply = await (this.exchange.saveAttachmentsProgress?.(messageId) ?? notAvailable());
    const body = reply.body;
    const files = isObject(body) ? savedFiles(body.files) : null;
    if (reply.status === 200 && isObject(body) && files) {
      const folder = str(body.folder);
      const result = body.running === true ? null : saveAttachmentsResult(body.result);
      return {
        running: body.running === true,
        files,
        ...(folder ? { folder } : {}),
        ...(result ? { result } : {}),
      };
    }
    throw mailFailure(reply, "Checking the saving", this.texts);
  }

  /** Stop: true when a Save All was running and will stop after the file being written. */
  async stopSavingAttachments(messageId: string): Promise<boolean> {
    const reply = await (this.exchange.stopSavingAttachments?.(messageId) ?? notAvailable());
    if (reply.status === 200 && isObject(reply.body)) return reply.body.stopping === true;
    throw mailFailure(reply, "Stopping the saving", this.texts);
  }

  private saveFailure(reply: Reply, what: string): ApiError {
    const code = errorCode(reply.body);
    if (reply.status === 413)
      return new ApiError("These pictures are larger than WeMailIt saves at once.", 413, code);
    if (reply.status === 429 && code === "mail_busy")
      return new ApiError(
        "Other files are still being saved. Wait for them to finish and try again.",
        429,
        code,
      );
    // The app's own fixed texts ("could not be saved there…").
    if (reply.status === 500 || reply.status === 504) {
      const message = errorMessage(reply.body);
      if (message) return new ApiError(message, reply.status, code);
    }
    return mailFailure(reply, what, this.texts);
  }

  /**
   * POST /mail/messages/{id}/trusted-sender → 200 `TrustedSenderView`; 409 `conflict` in
   * Junk or for a sender that is not verified (nothing added).
   */
  async trustSender(messageId: string): Promise<TrustedSenderWire> {
    const reply = await (this.exchange.trustSender?.(messageId) ?? notAvailable());
    if (reply.status === 409)
      throw new ApiError(
        errorMessage(reply.body) || "Images cannot always be loaded from this sender.",
        409,
        errorCode(reply.body),
      );
    if (reply.status !== 200) throw mailFailure(reply, "Trusting the sender", this.texts);
    const sender = parseTrustedSender(reply.body);
    if (!sender) throw new ApiError("Unexpected answer from the server", 200);
    return sender;
  }

  /** GET /mail/trusted-senders → 200 `{ senders }`, newest first. */
  async trustedSenders(): Promise<TrustedSenderWire[]> {
    const reply = await (this.exchange.trustedSenders?.() ?? notAvailable());
    if (reply.status !== 200 || !isObject(reply.body) || !Array.isArray(reply.body.senders))
      throw mailFailure(reply, "Loading the senders", this.texts);
    return reply.body.senders
      .map(parseTrustedSender)
      .filter((s): s is TrustedSenderWire => s !== null);
  }

  /** DELETE /mail/trusted-senders/{id} → 204; 404 when it is not (or no longer) yours. */
  async removeTrustedSender(senderId: string): Promise<void> {
    const reply = await (this.exchange.removeTrustedSender?.(senderId) ?? notAvailable());
    if (reply.status === 204 || reply.status === 200 || reply.status === 404) return;
    throw mailFailure(reply, "Removing the sender", this.texts);
  }

  /**
   * POST /mail/folders/{id}/flags `FlagsRequest` → 200 `ActionReportView`.
   * Throws an `ApiError` whose message can be shown as it is.
   */
  async setFlags(folderId: string, request: FlagsRequestWire): Promise<ActionReportWire> {
    return this.action(this.exchange.setFlags(folderId, request), "Changing the messages");
  }

  /**
   * POST /mail/folders/{id}/move `MoveRequest` → 200 `ActionReportView`. Nothing is
   * ever deleted permanently: "Delete" is a move to Trash.
   */
  async moveMessages(folderId: string, request: MoveRequestWire): Promise<ActionReportWire> {
    return this.action(this.exchange.moveMessages(folderId, request), "Moving the messages");
  }

  /** GET /mail/tags → 200 `TagListView`. */
  async tags(): Promise<TagListWire> {
    const body = await this.get(this.exchange.tags?.() ?? notAvailable(), "Loading your tags");
    const list = tagListOf(body);
    if (!list) throw new ApiError("Unexpected tags from the server", 200);
    return list;
  }

  /** POST /mail/tags `NewTagRequest` → 200 `TagListChangeView`; 422 is a `FieldsError`. */
  async createTag(name: string, color?: TagColorWire): Promise<TagListChangeWire> {
    const request: { name: string; color?: TagColorWire } = { name };
    if (color !== undefined) request.color = color;
    return this.tagChange(this.exchange.createTag?.(request), "Creating the tag");
  }

  /** PUT /mail/tags/{id} `ChangeTagRequest` → 200; 404 not (or no longer) yours. */
  async changeTag(
    tagId: string,
    change: { name?: string; color?: TagColorWire },
  ): Promise<TagListChangeWire> {
    const request: { name?: string; color?: TagColorWire } = {};
    if (change.name !== undefined) request.name = change.name;
    if (change.color !== undefined) request.color = change.color;
    return this.tagChange(this.exchange.changeTag?.(tagId, request), "Changing the tag");
  }

  /** POST /mail/tags/{id}/remove → 200 (kept 30 days under Recently Removed). */
  async removeTag(tagId: string): Promise<TagListChangeWire> {
    return this.tagChange(this.exchange.removeTag?.(tagId), "Removing the tag");
  }

  /** POST /mail/tags/{id}/restore → 200. */
  async restoreTag(tagId: string): Promise<TagListChangeWire> {
    return this.tagChange(this.exchange.restoreTag?.(tagId), "Restoring the tag");
  }

  /** POST /mail/tags/adopt `AdoptTagRequest` → 200. */
  async adoptTag(keyword: string, color?: TagColorWire): Promise<TagListChangeWire> {
    const request: { keyword: string; color?: TagColorWire } = { keyword };
    if (color !== undefined) request.color = color;
    return this.tagChange(this.exchange.adoptTag?.(request), "Adding the tag");
  }

  /** POST /mail/tags/common → 200 (`added` says how many of the five were new). */
  async addCommonTags(): Promise<TagListChangeWire> {
    return this.tagChange(this.exchange.addCommonTags?.(), "Adding the common tags");
  }

  /**
   * POST /mail/folders/{id}/tags `TagMailRequest` → 200 `ActionReportView`, read like a
   * flag change. A folder that keeps no new tags is `422 mail_action_refused`; one the
   * mail server opens read-only is `422 folder_read_only` (its error says
   * `FOLDER_READ_ONLY`).
   */
  async tagMail(folderId: string, request: TagMailRequestWire): Promise<ActionReportWire> {
    return this.action(
      this.exchange.tagMail?.(folderId, request) ?? notAvailable(),
      "Changing the tags",
    );
  }

  /** GET /mail/folders/{id}/tag-rules → 200 `FolderTagRulesView`. */
  async folderTagRules(folderId: string): Promise<FolderTagRulesWire> {
    const body = await this.get(
      this.exchange.folderTagRules?.(folderId) ?? notAvailable(),
      "Loading the folder",
    );
    if (
      !isObject(body) ||
      typeof body.known !== "boolean" ||
      typeof body.readOnly !== "boolean" ||
      typeof body.anyNew !== "boolean" ||
      !Array.isArray(body.notAcceptedTagIds)
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return {
      known: body.known,
      readOnly: body.readOnly,
      anyNew: body.anyNew,
      notAcceptedTagIds: body.notAcceptedTagIds.filter((s): s is string => typeof s === "string"),
    };
  }

  /** GET /mail/tags/{id}/conversations?offset&limit → 200 `SearchPageView`. */
  async tagConversations(
    tagId: string,
    page: { offset: number; limit: number },
  ): Promise<SearchPageWire> {
    const body = await this.get(
      this.exchange.tagConversations?.(tagId, page) ?? notAvailable(),
      "Loading the tag",
    );
    if (!isObject(body) || objects(body.items) === null)
      throw new ApiError("Unexpected conversations from the server", 200);
    return body as unknown as SearchPageWire;
  }

  /** GET /mail/tags/{id}/places → 200 `TagPlacesView`. */
  async tagPlaces(tagId: string): Promise<TagPlacesWire> {
    const body = await this.get(
      this.exchange.tagPlaces?.(tagId) ?? notAvailable(),
      "Finding the tag",
    );
    if (!isObject(body) || objects(body.folders) === null || typeof body.more !== "boolean")
      throw new ApiError("Unexpected answer from the server", 200);
    return body as unknown as TagPlacesWire;
  }

  /** A change to the tag list: 422 a `FieldsError` with the server's own text. */
  private async tagChange(
    request: Promise<Reply> | undefined,
    what: string,
  ): Promise<TagListChangeWire> {
    const reply = await (request ?? notAvailable());
    if (reply.status === 200) {
      const body = reply.body;
      const list = isObject(body) ? tagListOf(body.list) : null;
      if (!isObject(body) || !list || typeof body.added !== "number")
        throw new ApiError("Unexpected answer from the server", 200);
      const change: TagListChangeWire = { added: body.added, list };
      if (typeof body.tagId === "string") change.tagId = body.tagId;
      return change;
    }
    if (reply.status === 422 && errorCode(reply.body) === "validation_failed") {
      const fields = errorFields(reply.body);
      throw new FieldsError(
        fields[0]?.message ?? `${what} failed: the server refused the request.`,
        422,
        "validation_failed",
        fields,
      );
    }
    if (reply.status === 404)
      throw new ApiError(
        "This tag is no longer on your list. Reload the page to see the list as it is now.",
        404,
        errorCode(reply.body),
      );
    if (reply.status === 429)
      throw new ApiError("Too many changes in a short time. Wait a moment and try again.", 429);
    throw mailFailure(reply, what, this.texts);
  }

  /**
   * A flag change or move. 404: the folder or a message is gone (or not yours); 422
   * `validation_failed` / `mail_action_refused` carry fixed texts from the server (no
   * archive folder, a read-only folder, a server that cannot move safely), shown as
   * they are; 429 busy or too many.
   */
  private async action(request: Promise<Reply>, what: string): Promise<ActionReportWire> {
    const reply = await request;
    const code = errorCode(reply.body);
    if (reply.status === 200) {
      const body = reply.body;
      if (
        !isObject(body) ||
        objects(body.results) === null ||
        typeof body.done !== "number" ||
        typeof body.failed !== "number" ||
        typeof body.unknown !== "number"
      )
        throw new ApiError("Unexpected answer from the server", 200);
      return body as unknown as ActionReportWire;
    }
    if (reply.status === 404)
      throw new ApiError(
        "These messages are no longer here. Sync to bring the list up to date.",
        404,
        code,
      );
    if (reply.status === 422 && code === "mail_action_refused")
      throw new ApiError(errorMessage(reply.body) || `${what} was refused.`, 422, code);
    // Tags in a folder the mail server opens read-only (the Read-Only Folder state).
    if (reply.status === 422 && code === "folder_read_only")
      throw new ApiError(FOLDER_READ_ONLY, 422, code);
    if (reply.status === 422 && code === "validation_failed")
      throw new ApiError(
        errorFields(reply.body)[0]?.message ?? `${what} failed: the server refused the request.`,
        422,
        code,
      );
    if (reply.status === 429)
      throw new ApiError(
        code === "mail_busy"
          ? "Other changes are still running. Wait a moment and try again."
          : "Too many changes in a short time. Wait a moment and try again.",
        429,
        code,
      );
    throw mailFailure(reply, what, this.texts);
  }

  /** GET /mail/limits → 200 `MailLimitsView`. */
  async limits(): Promise<MailLimits> {
    const body = await this.get(this.exchange.limits(), "Loading the message limits");
    const keys = [
      "maxMessageBytes",
      "maxAttachmentBytes",
      "maxAttachments",
      "maxRecipients",
      "maxRequestBytes",
      "maxActionMessages",
    ] as const;
    if (!isObject(body) || !keys.every((k) => typeof body[k] === "number"))
      throw new ApiError("Unexpected limits from the server", 200);
    return body as unknown as MailLimits;
  }

  /**
   * POST /mail/accounts/{id}/send `SendMessageRequest` → 200 `SendResultView`.
   * 502 `send_outcome_unknown` may have been sent; every other error means nothing was
   * sent. An answer that may not come from the server at all (no connection, a proxy's
   * error page, 408, a 5xx without a WeMailIt error code) is `ambiguous`: the caller may
   * retry with the same idempotency key, which never sends twice.
   */
  async send(accountId: string, request: SendRequestWire): Promise<SendResult> {
    let reply: Reply;
    try {
      reply = await this.exchange.send(accountId, request);
    } catch {
      return { kind: "ambiguous" };
    }
    return sendResult(reply, this.texts);
  }

  /** GET /mail/accounts/{id}/sent-copies/{key} → 200 `SentCopyView`; 404 unknown. */
  async sentCopy(accountId: string, idempotencyKey: string): Promise<SentCopyWire | null> {
    const reply = await this.exchange.sentCopy(accountId, idempotencyKey);
    if (reply.status === 404) return null;
    const copy = reply.status === 200 ? sentCopyOf(reply.body) : null;
    if (!copy) throw mailFailure(reply, "Checking the Sent copy", this.texts);
    return copy;
  }

  /** GET /mail/accounts/{id}/drafts-folder → 200 `DraftsFolderView`; 404 not yours. */
  async draftsFolder(accountId: string): Promise<DraftsFolderWire> {
    const body = await this.get(this.exchange.draftsFolder(accountId), "Finding the Drafts folder");
    const view = draftsFolderOf(body);
    if (!view) throw new ApiError("Unexpected answer from the server", 200);
    return view;
  }

  /**
   * POST /mail/accounts/{id}/drafts-folder `DraftsFolderRequest` → 200 `DraftsFolderView`;
   * 422 `validation_failed` on `folderId` (a `FieldsError`) or `mail_action_refused`
   * (the mail server's refusal in WeMailIt's words); 429 busy or too many.
   */
  async setDraftsFolder(
    accountId: string,
    request: DraftsFolderRequestWire,
  ): Promise<DraftsFolderWire> {
    const reply = await this.exchange.setDraftsFolder(accountId, request);
    const code = errorCode(reply.body);
    if (reply.status === 200) {
      const view = draftsFolderOf(reply.body);
      if (!view) throw new ApiError("Unexpected answer from the server", 200);
      return view;
    }
    if (reply.status === 422 && code === "validation_failed") {
      const fields = errorFields(reply.body);
      throw new FieldsError(
        fields[0]?.message ?? "Drafts cannot be saved in that folder.",
        422,
        code,
        fields,
      );
    }
    if (reply.status === 422 && code === "mail_action_refused")
      throw new ApiError(
        errorMessage(reply.body) || "The mail server did not make the folder.",
        422,
        code,
      );
    if (reply.status === 429)
      throw new ApiError(
        code === "mail_busy"
          ? "Your mail is being synced. Wait a moment and try again."
          : "Too many changes in a short time. Wait a moment and try again.",
        429,
        code,
      );
    throw mailFailure(reply, "Setting the Drafts folder", this.texts);
  }

  /**
   * POST /mail/accounts/{id}/drafts `SaveDraftRequest` → 200 `DraftSavedView`. Never
   * throws: every answer is a `SaveDraftResult` (no connection is `network`).
   */
  async saveDraft(accountId: string, request: SaveDraftRequestWire): Promise<SaveDraftResult> {
    let reply: Reply;
    try {
      reply = await this.exchange.saveDraft(accountId, request);
    } catch {
      return { kind: "network" };
    }
    return saveDraftResult(reply, this.texts);
  }

  /** GET /mail/messages/{id}/draft → 200 `OpenedDraftView`; 404 no such draft of yours. */
  async openDraft(messageId: string): Promise<OpenedDraftWire> {
    const reply = await this.exchange.openDraft(messageId);
    if (reply.status === 404)
      throw new ApiError(
        "This draft is no longer in Drafts. It may have been sent or deleted elsewhere.",
        404,
        errorCode(reply.body),
      );
    if (reply.status === 413)
      throw new ApiError("This draft is larger than the server opens.", 413, errorCode(reply.body));
    if (reply.status !== 200 || reply.body === null)
      throw mailFailure(reply, "Opening the draft", this.texts);
    const draft = openedDraftOf(reply.body);
    if (!draft) throw new ApiError("Unexpected draft from the server", 200);
    return draft;
  }

  /**
   * POST /mail/messages/{id}/draft/choose `ChooseDraftCopyRequest` → 200 `DraftChosenView`
   * (`done`, or `changed_again` with nothing moved). Throws an `ApiError` that can be shown
   * otherwise; nothing was moved then either.
   */
  async chooseDraftCopy(
    messageId: string,
    request: ChooseDraftCopyRequestWire,
  ): Promise<DraftChosenWire> {
    const reply = await this.exchange.chooseDraftCopy(messageId, request);
    const code = errorCode(reply.body);
    if (reply.status === 200) {
      const chosen = draftChosenOf(reply.body);
      if (!chosen) throw new ApiError("Unexpected answer from the server.", 200);
      return chosen;
    }
    if (reply.status === 404)
      throw new ApiError("This copy is no longer in Drafts. Both copies were kept.", 404, code);
    if (reply.status === 429)
      throw new ApiError(
        code === "mail_busy"
          ? "This draft is being saved, or your mail is being synced. Try again in a moment."
          : "Too many draft changes in a short time. Wait a moment and try again.",
        429,
        code,
      );
    if (reply.status === 409 && code === "drafts_folder_missing")
      throw new ApiError(
        "This account no longer has a Drafts folder. Both copies were kept.",
        409,
        code,
      );
    if (reply.status === 422 && code === "mail_action_refused")
      throw new ApiError(
        errorMessage(reply.body) || "The mail server refused. Both copies were kept.",
        422,
        code,
      );
    throw mailFailure(reply, "Keeping a copy", this.texts);
  }

  /**
   * POST /mail/messages/{id}/draft/save-to-sent `{ idempotencyKey }` → 200
   * `SavedToSentView`. Never throws: every answer is a `SaveToSentResult`.
   */
  async saveDraftToSent(messageId: string, idempotencyKey: string): Promise<SaveToSentResult> {
    let reply: Reply;
    try {
      reply = await this.exchange.saveDraftToSent(messageId, idempotencyKey);
    } catch {
      return { kind: "network" };
    }
    return saveToSentResult(reply, this.texts);
  }

  /**
   * POST /mail/accounts/{id}/sync → 200 `SyncResultView` (completed) or 202 (still
   * running); 409 `sync_in_progress`; 429; 422/502/504 the mail server's answer.
   */
  async syncAccount(accountId: string): Promise<SyncResult> {
    const reply = await this.exchange.syncAccount(accountId);
    const body = isObject(reply.body) ? reply.body : {};
    if (reply.status === 202 || (reply.status === 200 && body.status === "running"))
      return { kind: "running" };
    if (reply.status === 200)
      return {
        kind: "completed",
        newMessages: typeof body.newMessages === "number" ? body.newMessages : 0,
        failedFolders: typeof body.failedFolders === "number" ? body.failedFolders : 0,
        partial: body.partial === true,
      };
    if (reply.status === 409 && errorCode(reply.body) === "sync_in_progress")
      return { kind: "busy" };
    if (reply.status === 429) return { kind: "throttled", retryAfterSeconds: retryAfter(reply) };
    if ([422, 502, 504].includes(reply.status))
      return {
        kind: "failed",
        message: mailFailure(reply, "Syncing", this.texts).message,
        ...(reply.status === 422 && errorCode(reply.body) === "mail_authentication_failed"
          ? { passwordRefused: true }
          : {}),
      };
    throw mailFailure(reply, "Syncing", this.texts);
  }

  /** GET /mail/sync-settings → 200 `SyncSettingsView`. */
  async syncSettings(): Promise<SyncSettingsWire> {
    return syncSettingsOf(
      await this.get(this.exchange.syncSettings(), "Loading the sync settings"),
    );
  }

  /**
   * PUT /mail/sync-settings `SyncSettingsRequest` → 200 `SyncSettingsView`; 422
   * `not_offered` (more often than the server syncs) with its own text; 429.
   */
  async setSyncSettings(choice: SyncChoice): Promise<SyncSettingsWire> {
    const reply = await this.exchange.setSyncSettings(choice);
    if (reply.status === 200) return syncSettingsOf(reply.body);
    if (reply.status === 422 && errorCode(reply.body) === "validation_failed")
      throw new ApiError(
        errorFields(reply.body)[0]?.message ?? "This choice cannot be saved.",
        422,
        "validation_failed",
      );
    if (reply.status === 403 && errorCode(reply.body) === "partial_mail_access")
      throw new ApiError(PARTIAL_MAIL_ACCESS, 403, "partial_mail_access");
    throw mailFailure(reply, "Saving the sync setting", this.texts);
  }

  /** GET /mail/sync-status → 200 `SyncStatusView`. */
  async syncStatus(): Promise<SyncStatusWire> {
    const body = await this.get(this.exchange.syncStatus(), "Checking for new mail");
    const time = (v: unknown) => v === null || (typeof v === "number" && Number.isFinite(v));
    if (
      !isObject(body) ||
      typeof body.running !== "boolean" ||
      !time(body.nextSyncAt) ||
      !time(body.lastSyncedAt) ||
      !(body.intervalMinutes === null || typeof body.intervalMinutes === "number") ||
      typeof body.changeMarker !== "string" ||
      !(objects(body.problems)?.every(isSyncProblem) ?? false)
    )
      throw new ApiError("Unexpected sync status from the server", 200);
    return body as unknown as SyncStatusWire;
  }

  /**
   * GET /mail/accounts/{id}/filters → 200 `FiltersView` (also for a server without a
   * filter service, or one that refuses the sign-in: see `status`).
   */
  async filters(accountId: string): Promise<FiltersWire> {
    const reply = await this.exchange.filters(accountId);
    if (reply.status === 200) return filtersOf(reply.body);
    throw filtersFailure(reply, "Loading the filters", this.texts, false);
  }

  /**
   * PUT /mail/accounts/{id}/filters `FiltersSaveRequest` → 200 `FiltersSaveResult` (every
   * refusal by the mail server is an `outcome`); 422 `validation_failed` is a
   * `FieldsError` with the paths of the rules' problems.
   */
  async saveFilters(
    accountId: string,
    request: FiltersSaveRequestWire,
  ): Promise<FiltersSaveResultWire> {
    const reply = await this.exchange.saveFilters(accountId, {
      version: request.version,
      rules: request.rules,
    });
    if (reply.status === 200) {
      const body = reply.body;
      if (
        !isObject(body) ||
        typeof body.outcome !== "string" ||
        !FILTER_OUTCOMES.includes(body.outcome as FiltersSaveResultWire["outcome"]) ||
        typeof body.warnings !== "boolean" ||
        typeof body.overQuota !== "boolean" ||
        !Array.isArray(body.missingExtensions)
      )
        throw new ApiError("Unexpected answer from the server", 200);
      const filters =
        body.filters === null || body.filters === undefined ? null : filtersOf(body.filters);
      if (body.outcome === "saved" && filters === null)
        throw new ApiError("Unexpected answer from the server", 200);
      return {
        outcome: body.outcome as FiltersSaveResultWire["outcome"],
        filters,
        warnings: body.warnings,
        missingExtensions: body.missingExtensions.filter((e): e is string => typeof e === "string"),
        overQuota: body.overQuota,
        scriptName: str(body.scriptName) ?? null,
      };
    }
    if (reply.status === 422 && errorCode(reply.body) === "validation_failed")
      throw new FieldsError(
        "Some rules need attention. Nothing was saved.",
        422,
        "validation_failed",
        errorFields(reply.body),
      );
    if (reply.status === 400)
      throw new ApiError(
        "The server could not read these rules. Nothing was saved.",
        400,
        errorCode(reply.body),
      );
    throw filtersFailure(reply, "Saving the filters", this.texts, true);
  }

  /**
   * POST /mail/accounts/{id}/filters/apply `FilterApplyRequest` → 200 `FilterApplyResult`
   * (what cannot be done is an `outcome`); 422 `validation_failed` is a `FieldsError`.
   */
  async applyFilter(
    accountId: string,
    request: FilterApplyRequestWire,
  ): Promise<FilterApplyResultWire> {
    const reply = await this.exchange.applyFilter(accountId, {
      mode: request.mode,
      rule: request.rule,
    });
    if (reply.status === 200) return applyResultOf(reply.body);
    if (reply.status === 422 && errorCode(reply.body) === "validation_failed")
      throw new FieldsError(
        errorFields(reply.body).some((f) => f.code === "no_inbox")
          ? "This account has no Inbox WeMailIt knows of yet. Sync the account, then try again."
          : "This rule needs attention first. Nothing was changed.",
        422,
        "validation_failed",
        errorFields(reply.body),
      );
    if (reply.status === 429 && errorCode(reply.body) === "rate_limited")
      throw new ApiError(
        "Too many requests to apply rules. Wait a moment and try again.",
        429,
        "rate_limited",
      );
    if (reply.status === 429 && errorCode(reply.body) === "mail_busy")
      throw new ApiError(
        "Other changes to your mail are still being made. Wait a moment and try again.",
        429,
        "mail_busy",
      );
    if (reply.status === 400)
      throw new ApiError(
        "The server could not read this rule. Nothing was changed.",
        400,
        errorCode(reply.body),
      );
    throw filtersFailure(reply, "Applying the rule", this.texts, true);
  }

  /**
   * GET /mail/accounts/{id}/vacation → 200 `VacationView` (also for a server without a
   * filter service, or one that refuses the sign-in: see `status`).
   */
  async vacation(accountId: string): Promise<VacationWire> {
    const reply = await this.exchange.vacation(accountId);
    if (reply.status === 200) return vacationOf(reply.body);
    throw vacationFailure(reply, "Loading the vacation reply", this.texts, false);
  }

  /**
   * PUT /mail/accounts/{id}/vacation `VacationSaveRequest` → 200 `VacationSaveResult`
   * (every refusal by the mail server is an `outcome`); 422 `validation_failed` is a
   * `FieldsError` with the fields' paths.
   */
  async saveVacation(
    accountId: string,
    request: VacationSaveRequestWire,
  ): Promise<VacationSaveResultWire> {
    const reply = await this.exchange.saveVacation(accountId, {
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
    });
    if (reply.status === 200) {
      const body = reply.body;
      if (
        !isObject(body) ||
        typeof body.outcome !== "string" ||
        !FILTER_OUTCOMES.includes(body.outcome as VacationSaveResultWire["outcome"]) ||
        typeof body.warnings !== "boolean" ||
        typeof body.overQuota !== "boolean" ||
        !Array.isArray(body.missingExtensions)
      )
        throw new ApiError("Unexpected answer from the server", 200);
      const vacation =
        body.vacation === null || body.vacation === undefined ? null : vacationOf(body.vacation);
      if (body.outcome === "saved" && vacation === null)
        throw new ApiError("Unexpected answer from the server", 200);
      return {
        outcome: body.outcome as VacationSaveResultWire["outcome"],
        vacation,
        warnings: body.warnings,
        missingExtensions: body.missingExtensions.filter((e): e is string => typeof e === "string"),
        overQuota: body.overQuota,
        scriptName: str(body.scriptName) ?? null,
      };
    }
    if (reply.status === 422 && errorCode(reply.body) === "validation_failed")
      throw new FieldsError(
        "Some fields need attention. Nothing was saved.",
        422,
        "validation_failed",
        errorFields(reply.body),
      );
    if (reply.status === 400)
      throw new ApiError(
        "The server could not read this vacation reply. Nothing was saved.",
        400,
        errorCode(reply.body),
      );
    throw vacationFailure(reply, "Saving the vacation reply", this.texts, true);
  }

  /** GET /mail/address-books → 200 `AddressBooksView`. */
  async addressBooks(options?: ReadOptions): Promise<AddressBooksWire> {
    const reply = await this.exchange.addressBooks(options);
    if (reply.status !== 200) throw contactsFailure(reply, "Loading the address books", this.texts);
    const body = reply.body;
    const accounts = objects(isObject(body) ? body.accounts : null);
    if (
      !accounts?.every(
        (a) =>
          typeof a.accountId === "string" &&
          (objects(a.books)?.every(isAddressBook) ?? false) &&
          isContactsSync(a.sync),
      )
    )
      throw new ApiError("Unexpected address books from the server", 200);
    return {
      accounts: (body as AddressBooksWire).accounts.map((a) => ({
        ...a,
        books: personalOnce(a.books),
        sync: contactsSyncOf(a.sync),
      })),
    };
  }

  /** POST /mail/accounts/{id}/contacts/sync → 200 `ContactsSyncView`. */
  async syncContacts(accountId: string): Promise<ContactsSyncWire> {
    const reply = await this.exchange.syncContacts(accountId);
    if (reply.status === 429 && errorCode(reply.body) === "rate_limited")
      throw new ApiError(
        "Contacts were synced many times in a short while. Wait a few minutes and try again.",
        429,
        "rate_limited",
      );
    if (reply.status !== 200) throw contactsFailure(reply, "Syncing contacts", this.texts);
    return contactsSyncOf(reply.body);
  }

  /** GET /mail/accounts/{id}/contacts/sync → 200 `ContactsSyncView`. */
  async contactsSyncStatus(accountId: string, options?: ReadOptions): Promise<ContactsSyncWire> {
    const reply = await this.exchange.contactsSyncStatus(accountId, options);
    if (reply.status !== 200)
      throw contactsFailure(reply, "Checking the contacts sync", this.texts);
    return contactsSyncOf(reply.body);
  }

  /** POST /mail/contacts/query `ContactQueryRequest` → 200 `ContactPageView`. */
  async queryContacts(query: ContactQueryWire): Promise<ContactPageWire> {
    const request: ContactQueryWire = {};
    if (query.show !== undefined && query.show !== "all") request.show = query.show;
    if (query.q !== undefined) request.q = query.q;
    if (query.accountId !== undefined) request.accountId = query.accountId;
    if (query.bookId !== undefined) request.bookId = query.bookId;
    if (query.sort !== undefined) request.sort = query.sort;
    if (query.offset !== undefined) request.offset = query.offset;
    if (query.limit !== undefined) request.limit = query.limit;
    const reply = await this.exchange.queryContacts(request);
    if (reply.status === 422)
      throw new ApiError("Use at most 200 characters and 10 words.", 422, errorCode(reply.body));
    if (reply.status === 404)
      throw new ApiError(
        "This address book is no longer available. Sync contacts to bring the list up to date.",
        404,
        errorCode(reply.body),
      );
    if (reply.status !== 200) throw contactsFailure(reply, "Loading contacts", this.texts);
    const body = reply.body;
    if (
      !isObject(body) ||
      !(objects(body.items)?.every(isContactSummary) ?? false) ||
      typeof body.total !== "number" ||
      typeof body.offset !== "number"
    )
      throw new ApiError("Unexpected contacts from the server", 200);
    const page = body as unknown as ContactPageWire;
    return { ...page, items: page.items.map(summaryOf) };
  }

  /** GET /mail/contacts/{id} → 200 `ContactView`. */
  async contact(contactId: string): Promise<ContactWire> {
    const reply = await this.exchange.contact(contactId);
    if (reply.status === 404)
      throw new ApiError(
        "This contact is no longer available. Sync contacts to bring the list up to date.",
        404,
        errorCode(reply.body),
      );
    if (reply.status !== 200) throw contactsFailure(reply, "Loading the contact", this.texts);
    return contactOf(reply.body);
  }

  /** POST /mail/contacts/complete `CompleteRequest` → 200 `CompletionView`. */
  async completeAddresses(q: string, limit?: number): Promise<CompletionWire> {
    const request: { q: string; limit?: number } = { q };
    if (limit !== undefined) request.limit = limit;
    const reply = await this.exchange.completeAddresses(request);
    if (reply.status !== 200) throw contactsFailure(reply, "Suggesting addresses", this.texts);
    const body = reply.body;
    if (
      !isObject(body) ||
      !(
        objects(body.contacts)?.every(
          (c) =>
            typeof c.contactId === "string" &&
            typeof c.name === "string" &&
            typeof c.address === "string" &&
            typeof c.bookName === "string",
        ) ?? false
      ) ||
      !(
        objects(body.recent)?.every(
          (r) => typeof r.address === "string" && typeof r.lastSentAt === "number",
        ) ?? false
      )
    )
      throw new ApiError("Unexpected suggestions from the server", 200);
    // An older server has no lists group: none.
    const lists = body.lists === undefined ? [] : objects(body.lists);
    if (
      !lists?.every(
        (l) =>
          typeof l.contactId === "string" &&
          typeof l.name === "string" &&
          typeof l.members === "number" &&
          typeof l.bookName === "string",
      )
    )
      throw new ApiError("Unexpected suggestions from the server", 200);
    return {
      ...(body as unknown as CompletionWire),
      lists: lists as unknown as CompletionListWire[],
    };
  }

  /**
   * POST /mail/contacts/recipients `{ ids }` → 200 `RecipientsView`: each person's first
   * address and every member of each list, each address once. 404: a contact or list is gone.
   */
  async contactRecipients(ids: string[]): Promise<RecipientsWire> {
    const reply = await this.exchange.contactRecipients({ ids });
    if (reply.status === 404)
      throw new ApiError(
        "A contact or list is no longer available. Sync contacts to bring the list up to date.",
        404,
        errorCode(reply.body),
      );
    if (reply.status === 422)
      throw new ApiError("Choose 1 to 500 contacts and lists.", 422, errorCode(reply.body));
    if (reply.status !== 200) throw contactsFailure(reply, "Adding the recipients", this.texts);
    const body = reply.body;
    if (
      !isObject(body) ||
      !(
        objects(body.recipients)?.every(
          (r) => typeof r.name === "string" && typeof r.address === "string",
        ) ?? false
      ) ||
      typeof body.withoutAddress !== "number" ||
      typeof body.notFound !== "number" ||
      !(body.nested === undefined || typeof body.nested === "number") ||
      !(body.more === undefined || typeof body.more === "number") ||
      typeof body.truncated !== "boolean"
    )
      throw new ApiError("Unexpected recipients from the server", 200);
    // An older server sends neither `nested` nor `more`: none.
    return {
      ...(body as unknown as RecipientsWire),
      nested: typeof body.nested === "number" ? body.nested : 0,
      more: typeof body.more === "number" ? body.more : 0,
    };
  }

  /** POST /mail/contacts/senders `SendersRequest` → 200 `SendersView`. */
  async checkSenders(
    senders: SenderQueryWire[],
    options?: ReadOptions,
  ): Promise<SenderMatchWire[]> {
    const reply = await this.exchange.checkSenders(
      {
        senders: senders.map((s) =>
          s.name ? { address: s.address, name: s.name } : { address: s.address },
        ),
      },
      options,
    );
    if (reply.status !== 200) throw contactsFailure(reply, "Checking senders", this.texts);
    const list = objects(isObject(reply.body) ? reply.body.senders : null);
    if (!list?.every((m) => typeof m.address === "string"))
      throw new ApiError("Unexpected sender check from the server", 200);
    return list as unknown as SenderMatchWire[];
  }

  /** POST /mail/contacts/recent/forget → 200 `ForgottenView`. */
  async forgetRecent(address: string | null): Promise<number> {
    const reply = await this.exchange.forgetRecent(address === null ? { all: true } : { address });
    if (reply.status !== 200) throw contactsFailure(reply, "Forgetting the address", this.texts);
    const body = reply.body;
    if (!isObject(body) || typeof body.forgotten !== "number")
      throw new ApiError("Unexpected answer from the server", 200);
    return body.forgotten;
  }

  /**
   * POST /mail/address-books/{id}/contacts `{ fields }` → 200 `ContactSaveView`; 422
   * `validation_failed` is a `FieldsError` with the fields' paths (`emails.0.value`), 422
   * `mail_action_refused` a read-only book; 404 a book that is gone.
   */
  async createContact(bookId: string, fields: ContactFieldsWire): Promise<ContactSaveWire> {
    const reply = await this.exchange.createContact(bookId, { fields });
    if (reply.status === 200) return contactSaveOf(reply.body);
    throw contactWriteFailure(reply, "Saving the contact", this.texts, "book");
  }

  /** PUT /mail/contacts/{id} `{ revision, base, fields }` → 200 `ContactSaveView`. */
  async updateContact(
    contactId: string,
    revision: string,
    base: ContactFieldsWire,
    fields: ContactFieldsWire,
  ): Promise<ContactSaveWire> {
    const reply = await this.exchange.updateContact(contactId, { revision, base, fields });
    if (reply.status === 200) return contactSaveOf(reply.body);
    throw contactWriteFailure(reply, "Saving the contact", this.texts, "contact");
  }

  /** POST /mail/contacts/delete `{ ids }` → 200 `{ results }` (one per contact). */
  async deleteContacts(ids: string[]): Promise<ContactDeleteResultWire[]> {
    const reply = await this.exchange.deleteContacts({ ids });
    if (reply.status !== 200)
      throw contactWriteFailure(reply, "Deleting contacts", this.texts, "contact");
    const list = objects(isObject(reply.body) ? reply.body.results : null);
    if (
      !list?.every(
        (r) =>
          typeof r.id === "string" &&
          DELETE_OUTCOMES.includes(r.outcome as string) &&
          (r.deletedId === undefined || r.deletedId === null || typeof r.deletedId === "string"),
      )
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return list.map((r) => ({
      id: r.id as string,
      outcome: r.outcome as ContactDeleteResultWire["outcome"],
      deletedId: typeof r.deletedId === "string" ? r.deletedId : null,
    }));
  }

  /** POST /mail/contacts/{id}/copy `{ bookId }` → 200 `ContactSaveView`. */
  async copyContact(contactId: string, bookId: string): Promise<ContactSaveWire> {
    const reply = await this.exchange.copyContact(contactId, { bookId });
    if (reply.status === 200) return contactSaveOf(reply.body);
    throw contactWriteFailure(reply, "Copying the contact", this.texts, "contact");
  }

  /** GET /mail/contacts/deleted → 200 `{ items }` (Recently Deleted). */
  async deletedContacts(options?: ReadOptions): Promise<DeletedContactWire[]> {
    const reply = await this.exchange.deletedContacts(options);
    if (reply.status !== 200) throw contactsFailure(reply, "Loading Recently Deleted", this.texts);
    const list = objects(isObject(reply.body) ? reply.body.items : null);
    if (
      !list?.every(
        (d) =>
          typeof d.id === "string" &&
          typeof d.name === "string" &&
          typeof d.bookId === "string" &&
          typeof d.bookName === "string" &&
          typeof d.deletedAt === "number" &&
          (d.email === undefined || d.email === null || typeof d.email === "string"),
      )
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return list.map((d) => ({
      id: d.id as string,
      name: d.name as string,
      email: typeof d.email === "string" ? d.email : null,
      bookId: d.bookId as string,
      bookName: d.bookName as string,
      account: typeof d.account === "string" ? d.account : "",
      deletedAt: d.deletedAt as number,
      list: d.list === true,
      mergeId: typeof d.mergeId === "string" ? d.mergeId : null,
      mergeKept: typeof d.mergeId === "string" && d.mergeKept === true,
      mergeUnfinished: typeof d.mergeId === "string" && d.mergeUnfinished === true,
    }));
  }

  /** POST /mail/contacts/deleted/restore `{ ids }` → 200 `{ results }`. */
  async restoreContacts(ids: string[]): Promise<ContactRestoreResultWire[]> {
    const reply = await this.exchange.restoreContacts({ ids });
    if (reply.status !== 200)
      throw contactWriteFailure(reply, "Restoring contacts", this.texts, "deleted");
    const list = objects(isObject(reply.body) ? reply.body.results : null);
    if (
      !list?.every(
        (r) =>
          typeof r.id === "string" &&
          RESTORE_OUTCOMES.includes(r.outcome as string) &&
          (r.contactId === undefined || r.contactId === null || typeof r.contactId === "string"),
      )
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return list.map((r) => ({
      id: r.id as string,
      outcome: r.outcome as ContactRestoreResultWire["outcome"],
      contactId: typeof r.contactId === "string" ? r.contactId : null,
    }));
  }

  /**
   * POST /mail/contacts/export `{ ids }` or `{ bookId }` → 200 `{ fileName, vcard, count }`
   * (the desktop app saves the file itself and answers `{ saved, count }`).
   */
  async exportContacts(target: ContactsExportTarget): Promise<ContactsExportWire> {
    const reply = await this.exchange.exportContacts(
      "ids" in target ? { ids: target.ids } : { bookId: target.bookId },
    );
    if (reply.status === 413)
      throw new ApiError(
        "These contacts are more than WeMailIt exports at once. Export fewer.",
        413,
        errorCode(reply.body),
      );
    if (reply.status !== 200)
      throw contactWriteFailure(reply, "Exporting contacts", this.texts, "contact");
    const body = reply.body;
    const skipped = isObject(body) && typeof body.skipped === "number" ? body.skipped : 0;
    if (isObject(body) && typeof body.count === "number" && typeof body.saved === "boolean")
      return { kind: "saved", saved: body.saved, count: body.count, skipped };
    if (
      !isObject(body) ||
      typeof body.vcard !== "string" ||
      typeof body.count !== "number" ||
      typeof body.fileName !== "string"
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return {
      kind: "file",
      fileName: vcfName(body.fileName),
      vcard: body.vcard,
      count: body.count,
      skipped,
    };
  }

  /**
   * POST /mail/address-books/{id}/lists `{ name, members }` → 200 `ListSaveView`; 422
   * `validation_failed` is a `FieldsError` (`name`, `add.0`), `mail_action_refused` a
   * read-only book.
   */
  async createList(
    bookId: string,
    name: string,
    members: ListMemberRequestWire[],
  ): Promise<ListSaveWire> {
    const reply = await this.exchange.createList(bookId, { name, members });
    if (reply.status === 200) return listSaveOf(reply.body);
    throw listWriteFailure(reply, "Saving the list", this.texts, "book");
  }

  /** PUT /mail/lists/{id} `{ revision?, name?, add?, remove? }` → 200 `ListSaveView`. */
  async updateList(listId: string, change: ListChangeWire): Promise<ListSaveWire> {
    const reply = await this.exchange.updateList(listId, change);
    if (reply.status === 200) return listSaveOf(reply.body);
    throw listWriteFailure(reply, "Saving the list", this.texts, "list");
  }

  /** POST /mail/list-changes/{id}/undo → 200 `ListSaveView`. */
  async undoListChange(undoId: string): Promise<ListSaveWire> {
    const reply = await this.exchange.undoListChange(undoId);
    if (reply.status === 200) return listSaveOf(reply.body);
    throw listWriteFailure(reply, "Undoing the change", this.texts, "undo");
  }

  /** POST /mail/lists/{id}/copy `{ bookId }` → 200 `ListSaveView`. */
  async copyList(listId: string, bookId: string): Promise<ListSaveWire> {
    const reply = await this.exchange.copyList(listId, { bookId });
    if (reply.status === 200) return listSaveOf(reply.body);
    throw listWriteFailure(reply, "Copying the list", this.texts, "list");
  }

  /** GET /mail/contacts/{id}/lists → 200 `{ lists }`. */
  async contactLists(contactId: string, options?: ReadOptions): Promise<ContactListEntryWire[]> {
    const reply = await this.exchange.contactLists(contactId, options);
    if (reply.status !== 200) throw contactsFailure(reply, "Loading the lists", this.texts);
    const list = objects(isObject(reply.body) ? reply.body.lists : null);
    if (
      !list?.every(
        (l) =>
          isObject(l.list) &&
          isContactSummary(l.list) &&
          (l.memberKey === null || l.memberKey === undefined || typeof l.memberKey === "string"),
      )
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return list.map((l) => ({
      list: summaryOf(l.list as ContactSummaryWire),
      memberKey: typeof l.memberKey === "string" ? l.memberKey : null,
    }));
  }

  /** GET /mail/accounts/{id}/contact-duplicates[?hidden=true][&contactId=] → 200 `DuplicatesView`. */
  async contactDuplicates(
    accountId: string,
    hidden: boolean,
    options?: ReadOptions,
    contactId?: string,
  ): Promise<DuplicatesWire> {
    const reply = await this.exchange.contactDuplicates(accountId, hidden, options, contactId);
    if (reply.status !== 200) throw contactsFailure(reply, "Finding duplicates", this.texts);
    return duplicatesOf(reply.body);
  }

  /** POST /mail/contact-duplicates/hidden `{ contactIds, hide }` → 200 `{ changed }`. */
  async hideDuplicates(contactIds: string[], hide: boolean): Promise<number> {
    const reply = await this.exchange.hideDuplicates({ contactIds, hide });
    if (reply.status !== 200)
      throw mergeFailure(reply, hide ? "Hiding the group" : "Showing the group", this.texts);
    const body = reply.body;
    if (!isObject(body) || typeof body.changed !== "number")
      throw new ApiError("Unexpected answer from the server", 200);
    return body.changed;
  }

  /** POST /mail/contact-merges/preview `{ contactIds }` → 200 `MergePreviewView`. */
  async mergePreview(contactIds: string[]): Promise<MergePreviewWire> {
    const reply = await this.exchange.mergePreview({ contactIds });
    if (reply.status !== 200) throw mergeFailure(reply, "Opening the merge", this.texts);
    return mergePreviewOf(reply.body);
  }

  /** POST /mail/contact-merges `MergeContactsRequest` → 200 `MergeResultView`. */
  async mergeContacts(request: MergeRequestWire): Promise<MergeResultWire> {
    const reply = await this.exchange.mergeContacts(request);
    if (reply.status !== 200) throw mergeFailure(reply, "Merging the contacts", this.texts);
    return mergeResultOf(reply.body);
  }

  /** POST /mail/contact-merges/{id}/finish → 200 `MergeResultView`. */
  async finishMerge(mergeId: string): Promise<MergeResultWire> {
    const reply = await this.exchange.finishMerge(mergeId);
    if (reply.status !== 200) throw mergeFailure(reply, "Finishing the merge", this.texts);
    return mergeResultOf(reply.body);
  }

  /** POST /mail/contact-merges/{id}/undo → 200 `{ parts }`. */
  async undoMerge(mergeId: string): Promise<MergeUndoPartWire[]> {
    const reply = await this.exchange.undoMerge(mergeId);
    if (reply.status !== 200) throw mergeFailure(reply, "Undoing the merge", this.texts);
    const parts = objects(isObject(reply.body) ? reply.body.parts : null);
    if (
      !parts?.every(
        (p) =>
          STEP_KINDS.includes(p.kind as string) &&
          typeof p.name === "string" &&
          UNDO_STATES.includes(p.state as string),
      )
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return parts as unknown as MergeUndoPartWire[];
  }

  /** GET /mail/calendars → 200 `CalendarsView`. */
  async calendars(options?: ReadOptions): Promise<CalendarsWire> {
    const reply = await this.exchange.calendars(options);
    if (reply.status !== 200) throw calendarFailure(reply, "Loading the calendars", this.texts);
    const body = reply.body;
    const accounts = objects(isObject(body) ? body.accounts : null);
    if (
      !isObject(body) ||
      typeof body.found !== "boolean" ||
      !accounts?.every(
        (a) =>
          typeof a.accountId === "string" &&
          (objects(a.calendars)?.every(isCalendar) ?? false) &&
          isCalendarSync(a.sync),
      )
    )
      throw new ApiError("Unexpected calendars from the server", 200);
    return {
      found: body.found,
      accounts: (body as unknown as CalendarsWire).accounts.map((a) => ({
        ...a,
        sync: calendarSyncOf(a.sync),
      })),
    };
  }

  /** POST /mail/accounts/{id}/calendars/sync → 200 `CalendarSyncView`. */
  async syncCalendars(accountId: string): Promise<CalendarSyncWire> {
    const reply = await this.exchange.syncCalendars(accountId);
    if (reply.status === 429 && errorCode(reply.body) === "rate_limited")
      throw new ApiError(
        "Calendars were synced many times in a short while. Wait a few minutes and try again.",
        429,
        "rate_limited",
      );
    if (reply.status !== 200) throw calendarFailure(reply, "Syncing calendars", this.texts);
    return calendarSyncOf(reply.body);
  }

  /** GET /mail/accounts/{id}/calendars/sync → 200 `CalendarSyncView`. */
  async calendarSyncStatus(accountId: string, options?: ReadOptions): Promise<CalendarSyncWire> {
    const reply = await this.exchange.calendarSyncStatus(accountId, options);
    if (reply.status !== 200)
      throw calendarFailure(reply, "Checking the calendar sync", this.texts);
    return calendarSyncOf(reply.body);
  }

  /** POST /mail/calendars/{id}/shown `{shown}` → 200 `CalendarView`. */
  async setCalendarShown(calendarId: string, shown: boolean): Promise<CalendarWire> {
    const reply = await this.exchange.setCalendarShown(calendarId, { shown });
    if (reply.status === 404)
      throw new ApiError(
        "This calendar is no longer available. Sync calendars to bring the list up to date.",
        404,
        errorCode(reply.body),
      );
    if (reply.status !== 200)
      throw calendarFailure(
        reply,
        shown ? "Showing the calendar" : "Hiding the calendar",
        this.texts,
      );
    if (!isObject(reply.body) || !isCalendar(reply.body))
      throw new ApiError("Unexpected calendar from the server", 200);
    return reply.body as unknown as CalendarWire;
  }

  /** GET /mail/calendars/events?from&to&timeZone → 200 `EventRangeView`. */
  async events(range: EventRangeRequest, options?: ReadOptions): Promise<EventRangeWire> {
    const reply = await this.exchange.events(range, options);
    if (reply.status !== 200) throw calendarFailure(reply, "Loading the events", this.texts);
    const body = reply.body;
    if (
      !isObject(body) ||
      typeof body.truncated !== "boolean" ||
      !(objects(body.occurrences)?.every(isOccurrence) ?? false)
    )
      throw new ApiError("Unexpected events from the server", 200);
    return body as unknown as EventRangeWire;
  }

  /** POST /mail/calendars/search `{ q, timeZone, showDeclined? }` → 200 `EventSearchView`. */
  async searchEvents(request: EventSearchRequest, options?: ReadOptions): Promise<EventSearchWire> {
    const reply = await this.exchange.searchEvents(request, options);
    if (reply.status === 422) {
      // The words were refused (too long, too many): the server's own words.
      const first = isObject(reply.body) ? objects(reply.body.fields)?.[0] : undefined;
      const message =
        typeof first?.message === "string" ? first.message : "This search cannot be run.";
      throw new ApiError(message, 422, errorCode(reply.body));
    }
    if (reply.status === 429) {
      // Too many searches at once: asked again by itself after the delay the server states.
      const wait = isObject(reply.body) ? reply.body.retryAfterSeconds : undefined;
      throw new ApiError(
        "Searching is busy. Wait a moment and try again.",
        429,
        errorCode(reply.body),
        typeof wait === "number" && wait > 0 ? wait : undefined,
      );
    }
    if (reply.status !== 200) throw calendarFailure(reply, "Searching the events", this.texts);
    const body = reply.body;
    if (
      !isObject(body) ||
      typeof body.truncated !== "boolean" ||
      typeof body.from !== "number" ||
      typeof body.to !== "number" ||
      typeof body.now !== "number" ||
      !(
        objects(body.results)?.every(
          (h) =>
            typeof h.upcoming === "boolean" &&
            Array.isArray(h.matched) &&
            (h.excerpt === undefined || h.excerpt === null || typeof h.excerpt === "string") &&
            (h.rule === undefined || h.rule === null || isObject(h.rule)) &&
            isObject(h.occurrence) &&
            isOccurrence(h.occurrence),
        ) ?? false
      )
    )
      throw new ApiError("Unexpected search results from the server", 200);
    return body as unknown as EventSearchWire;
  }

  /** GET /mail/calendars/events/{id} → 200 `EventView`. */
  async event(eventId: string, options?: ReadOptions): Promise<EventWire> {
    const reply = await this.exchange.event(eventId, options);
    if (reply.status === 404)
      throw new ApiError(
        "This event is no longer in the calendar. It may have been changed or removed on the server.",
        404,
        errorCode(reply.body),
      );
    if (reply.status !== 200) throw calendarFailure(reply, "Loading the event", this.texts);
    const body = reply.body;
    if (
      !isObject(body) ||
      typeof body.id !== "string" ||
      typeof body.summary !== "string" ||
      typeof body.description !== "string" ||
      typeof body.calendarName !== "string" ||
      !EVENT_STATUSES.includes(body.status as string) ||
      !(objects(body.attendees)?.every(isPerson) ?? false) ||
      !(body.organizer === undefined || body.organizer === null || isPerson(body.organizer))
    )
      throw new ApiError("Unexpected event from the server", 200);
    return body as unknown as EventWire;
  }

  /** GET /mail/calendars/events/{id}/editor?occurrence → 200 `EventEditorView`. */
  async eventEditor(eventId: string, occurrence?: number | null): Promise<EventEditorWire> {
    const reply = await this.exchange.eventEditor(eventId, occurrence ?? null);
    if (reply.status !== 200)
      throw eventWriteFailure(reply, "Opening the event", this.texts, "event");
    return editorOf(reply.body);
  }

  /** POST /mail/calendars/{id}/events `{ fields }` → 200 `EventSaveView`. */
  async createEvent(calendarId: string, fields: EventFieldsWire): Promise<EventSaveWire> {
    const reply = await this.exchange.createEvent(calendarId, { fields });
    if (reply.status === 200) return eventSaveOf(reply.body);
    throw eventWriteFailure(reply, "Saving the event", this.texts, "calendar");
  }

  /** PUT /mail/calendars/events/{id} `{ occurrence, revision, base, fields }` → 200. */
  async updateEvent(eventId: string, change: EventChangeWire): Promise<EventSaveWire> {
    const reply = await this.exchange.updateEvent(eventId, change);
    if (reply.status === 200) return eventSaveOf(reply.body);
    throw eventWriteFailure(reply, "Saving the event", this.texts, "event");
  }

  /** POST /mail/calendars/events/{id}/delete `{ occurrence, series, revision }` → 200. */
  async deleteEvent(eventId: string, request: EventDeleteRequestWire): Promise<EventDeleteWire> {
    const reply = await this.exchange.deleteEvent(eventId, request);
    if (reply.status !== 200)
      throw eventWriteFailure(reply, "Deleting the event", this.texts, "event");
    const body = reply.body;
    if (
      !isObject(body) ||
      !EVENT_DELETE_OUTCOMES.includes(body.outcome as string) ||
      !isOptionalString(body.deletedId)
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return {
      outcome: body.outcome as EventDeleteWire["outcome"],
      deletedId: typeof body.deletedId === "string" ? body.deletedId : null,
      current: isObject(body.current) ? editorOf(body.current) : null,
    };
  }

  /** POST /mail/calendars/events/{id}/transfer `{ calendarId, mode, revision }` → 200. */
  async transferEvent(
    eventId: string,
    request: EventTransferRequestWire,
  ): Promise<EventTransferWire> {
    const reply = await this.exchange.transferEvent(eventId, request);
    if (reply.status !== 200)
      throw eventWriteFailure(
        reply,
        request.mode === "copy" ? "Copying the event" : "Moving the event",
        this.texts,
        "event",
      );
    const body = reply.body;
    const transfer =
      isObject(body) && isObject(body.transfer) ? openTransferOf(body.transfer) : null;
    if (
      !isObject(body) ||
      !EVENT_TRANSFER_OUTCOMES.includes(body.outcome as string) ||
      !isOptionalString(body.eventId) ||
      !(
        body.way === undefined ||
        body.way === null ||
        EVENT_MOVE_WAYS.includes(body.way as string)
      ) ||
      (body.outcome === "half_done" && !transfer)
    )
      throw new ApiError("Unexpected answer from the server", 200);
    const text = (v: unknown) => (typeof v === "string" ? v : null);
    return {
      outcome: body.outcome as EventTransferWire["outcome"],
      eventId: text(body.eventId),
      way: text(body.way) as NonNullable<EventTransferWire["way"]> | null,
      withoutPeople: body.withoutPeople === true,
      transfer,
      current: isObject(body.current) ? editorOf(body.current) : null,
    };
  }

  /** POST /mail/calendars/events/{id}/split `{ occurrence, revision, base, fields }` → 200. */
  async splitSeries(eventId: string, request: SeriesSplitRequestWire): Promise<SeriesSplitWire> {
    const reply = await this.exchange.splitSeries(eventId, request);
    if (reply.status !== 200)
      throw eventWriteFailure(reply, "Changing the event", this.texts, "event");
    const body = reply.body;
    const transfer =
      isObject(body) && isObject(body.transfer) ? openTransferOf(body.transfer) : null;
    if (
      !isObject(body) ||
      !SERIES_SPLIT_OUTCOMES.includes(body.outcome as string) ||
      !isOptionalString(body.eventId) ||
      (body.outcome === "half_done" && !transfer)
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return {
      outcome: body.outcome as SeriesSplitWire["outcome"],
      eventId: typeof body.eventId === "string" ? body.eventId : null,
      transfer,
      current: isObject(body.current) ? editorOf(body.current) : null,
    };
  }

  /** GET /mail/calendars/transfers → 200 `{ transfers }`. */
  async openTransfers(): Promise<OpenTransferWire[]> {
    const reply = await this.exchange.openTransfers();
    if (reply.status !== 200) throw calendarFailure(reply, "Loading unfinished moves", this.texts);
    const body = reply.body;
    if (!isObject(body) || !Array.isArray(body.transfers))
      throw new ApiError("Unexpected answer from the server", 200);
    const out: OpenTransferWire[] = [];
    for (const item of body.transfers) {
      const t = isObject(item) ? openTransferOf(item) : null;
      if (!t) throw new ApiError("Unexpected answer from the server", 200);
      out.push(t);
    }
    return out;
  }

  /** POST /mail/calendars/transfers/{id} `{ choice }` → 200. */
  async resolveTransfer(transferId: string, choice: TransferChoice): Promise<TransferResolvedWire> {
    const reply = await this.exchange.resolveTransfer(transferId, { choice });
    if (reply.status !== 200)
      throw eventWriteFailure(reply, "Finishing the move", this.texts, "event");
    const body = reply.body;
    const transfer =
      isObject(body) && isObject(body.transfer) ? openTransferOf(body.transfer) : null;
    if (
      !isObject(body) ||
      !["moved", "closed", "open"].includes(body.outcome as string) ||
      (body.outcome === "open" && !transfer)
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return { outcome: body.outcome as TransferResolvedWire["outcome"], transfer };
  }

  /** GET /mail/calendars/deleted → 200 `{ items }`. */
  async deletedEvents(): Promise<DeletedEventWire[]> {
    const reply = await this.exchange.deletedEvents();
    if (reply.status !== 200) throw calendarFailure(reply, "Loading Recently Deleted", this.texts);
    const list = objects(isObject(reply.body) ? reply.body.items : null);
    if (
      !list?.every(
        (d) =>
          typeof d.id === "string" &&
          typeof d.summary === "string" &&
          typeof d.start === "number" &&
          typeof d.allDay === "boolean" &&
          typeof d.calendarId === "string" &&
          typeof d.calendarName === "string" &&
          typeof d.deletedAt === "number" &&
          isOptionalString(d.startDate),
      )
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return list.map((d) => {
      const people = typeof d.people === "number" && d.people > 0 ? d.people : 0;
      const invited = d.invited === true;
      return {
        ...(d as unknown as DeletedEventWire),
        people,
        invited,
        yourAnswer:
          invited && MY_ANSWERS.includes(d.yourAnswer as string)
            ? (d.yourAnswer as MyAnswer)
            : null,
        answersByWemailit: invited && d.answersByWemailit === true,
      };
    });
  }

  /**
   * POST /mail/calendars/deleted/restore `{ ids, inviteAgain }` → 200 `{ results }`;
   * `inviteAgain` only when the person chose Put Back And Invite Again (Meetings D6).
   */
  async restoreEvents(ids: string[], inviteAgain = false): Promise<EventRestoreWire[]> {
    const reply = await this.exchange.restoreEvents(inviteAgain ? { ids, inviteAgain } : { ids });
    if (reply.status !== 200)
      throw eventWriteFailure(reply, "Restoring events", this.texts, "deleted");
    const list = objects(isObject(reply.body) ? reply.body.results : null);
    if (
      !list?.every(
        (r) =>
          typeof r.id === "string" &&
          EVENT_RESTORE_OUTCOMES.includes(r.outcome as string) &&
          isOptionalString(r.eventId),
      )
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return list.map((r) => ({
      id: r.id as string,
      outcome: r.outcome as EventRestoreWire["outcome"],
      eventId: typeof r.eventId === "string" ? r.eventId : null,
    }));
  }

  /** GET /mail/calendar-settings → 200 `CalendarSettingsView`. */
  async calendarSettings(): Promise<CalendarSettingsWire> {
    const reply = await this.exchange.calendarSettings();
    if (reply.status !== 200)
      throw calendarFailure(reply, "Loading Settings → Calendar", this.texts);
    return calendarSettingsOf(reply.body);
  }

  /** PUT /mail/calendar-settings → 200 `CalendarSettingsView`. */
  async setCalendarSettings(settings: CalendarSettingsWire): Promise<CalendarSettingsWire> {
    const reply = await this.exchange.setCalendarSettings(settings);
    if (reply.status !== 200)
      throw eventWriteFailure(reply, "Saving Settings → Calendar", this.texts, "settings");
    return calendarSettingsOf(reply.body);
  }

  /** GET /mail/calendars/reminders?from&to&timeZone → 200 `{ items }`. */
  async reminders(range: EventRangeRequest, options?: ReadOptions): Promise<ReminderWire[]> {
    const reply = await this.exchange.reminders(range, options);
    if (reply.status !== 200) throw calendarFailure(reply, "Loading reminders", this.texts);
    const list = objects(isObject(reply.body) ? reply.body.items : null);
    if (
      !list?.every(
        (r) =>
          typeof r.key === "string" &&
          typeof r.eventId === "string" &&
          typeof r.occurrence === "number" &&
          typeof r.summary === "string" &&
          typeof r.location === "string" &&
          typeof r.calendarName === "string" &&
          typeof r.start === "number" &&
          typeof r.end === "number" &&
          typeof r.alarmAt === "number" &&
          typeof r.allDay === "boolean" &&
          typeof r.snoozed === "boolean",
      )
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return list as unknown as ReminderWire[];
  }

  /** POST /mail/calendars/reminders/state → 204. */
  async setReminderState(
    eventId: string,
    occurrence: number,
    action: "dismiss" | "snooze",
    until?: number | null,
  ): Promise<void> {
    const reply = await this.exchange.setReminderState({
      eventId,
      occurrence,
      action,
      ...(action === "snooze" ? { until: until ?? null } : {}),
    });
    if (reply.status !== 204 && reply.status !== 200)
      throw eventWriteFailure(reply, "Saving the reminder", this.texts, "event");
  }

  /** POST /mail/accounts/{id}/calendars/subscriptions → 200 `SubscribeView`. */
  async subscribeCalendar(
    accountId: string,
    request: SubscribeRequestWire,
  ): Promise<SubscribeWire> {
    const reply = await this.exchange.subscribeCalendar(accountId, request);
    if (reply.status !== 200)
      throw eventWriteFailure(reply, "Subscribing to the calendar", this.texts, "calendar");
    const body = reply.body;
    if (
      !isObject(body) ||
      !["subscribed", "refused"].includes(body.outcome as string) ||
      (body.outcome === "subscribed" && !(isObject(body.calendar) && isCalendar(body.calendar))) ||
      !isOptionalString(body.problem) ||
      !isOptionalString(body.message)
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return body as unknown as SubscribeWire;
  }

  /** POST /mail/calendars/{id}/subscription/refresh → 200 `RefreshView`. */
  async refreshSubscription(calendarId: string): Promise<SubscriptionRefreshWire> {
    const reply = await this.exchange.refreshSubscription(calendarId);
    if (reply.status !== 200)
      throw eventWriteFailure(reply, "Refreshing the calendar", this.texts, "calendar");
    const body = reply.body;
    if (
      !isObject(body) ||
      !isObject(body.calendar) ||
      !isCalendar(body.calendar) ||
      !isOptionalString(body.problem) ||
      !isOptionalString(body.message)
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return body as unknown as SubscriptionRefreshWire;
  }

  /** PUT /mail/calendars/{id}/subscription → 200 `CalendarView`. */
  async updateSubscription(
    calendarId: string,
    request: { name?: string | null; refresh?: SubscriptionRefresh | null },
  ): Promise<CalendarWire> {
    const reply = await this.exchange.updateSubscription(calendarId, request);
    if (reply.status !== 200)
      throw eventWriteFailure(reply, "Saving the calendar", this.texts, "calendar");
    if (!isObject(reply.body) || !isCalendar(reply.body))
      throw new ApiError("Unexpected calendar from the server", 200);
    return reply.body as unknown as CalendarWire;
  }

  /** DELETE /mail/calendars/{id}/subscription → 204 (kept under Recently Deleted). */
  async removeSubscription(calendarId: string): Promise<void> {
    const reply = await this.exchange.removeSubscription(calendarId);
    if (reply.status !== 204 && reply.status !== 200)
      throw eventWriteFailure(reply, "Removing the calendar", this.texts, "calendar");
  }

  /** POST /mail/calendars/{id}/subscription/restore → 200 `CalendarView`. */
  async restoreSubscription(calendarId: string): Promise<CalendarWire> {
    const reply = await this.exchange.restoreSubscription(calendarId);
    if (reply.status !== 200)
      throw eventWriteFailure(reply, "Putting the calendar back", this.texts, "deleted");
    if (!isObject(reply.body) || !isCalendar(reply.body))
      throw new ApiError("Unexpected calendar from the server", 200);
    return reply.body as unknown as CalendarWire;
  }

  /** GET /mail/calendars/subscriptions/removed → 200 `{ subscriptions }`. */
  async removedSubscriptions(): Promise<RemovedSubscriptionWire[]> {
    const reply = await this.exchange.removedSubscriptions();
    if (reply.status !== 200) throw calendarFailure(reply, "Loading removed calendars", this.texts);
    const list = objects(isObject(reply.body) ? reply.body.subscriptions : null);
    if (
      !list?.every(
        (s) =>
          typeof s.id === "string" &&
          typeof s.accountId === "string" &&
          typeof s.name === "string" &&
          typeof s.host === "string" &&
          typeof s.events === "number" &&
          typeof s.removedAt === "number",
      )
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return list as unknown as RemovedSubscriptionWire[];
  }

  /** POST /mail/calendars/{id}/import (`text/calendar`) → 200 `ImportPreviewView`. */
  async readCalendarFile(
    calendarId: string,
    fileName: string,
    text: string,
  ): Promise<ImportPreviewWire> {
    const reply = await this.exchange.readCalendarFile(calendarId, fileName, text);
    if (reply.status === 413)
      throw new ApiError(
        "This file is larger than 5 MB. Split it into smaller files and import each.",
        413,
        errorCode(reply.body),
      );
    if (reply.status !== 200)
      throw eventWriteFailure(reply, "Reading the file", this.texts, "calendar");
    return importPreviewOf(reply.body);
  }

  /**
   * POST /mail/calendars/{id}/export → 200 `{ fileName, ics, count, skipped }` (the desktop
   * app saves the file itself and answers `{ saved, fileName, count, skipped }`).
   */
  async exportCalendar(
    calendarId: string,
    request: CalendarExportRequestWire,
  ): Promise<CalendarExportWire> {
    const reply = await this.exchange.exportCalendar(calendarId, request);
    if (reply.status === 413)
      throw new ApiError(
        "These events are more than WeMailIt exports at once (16 MB). Choose fewer dates and export again; you can export the rest as a second file.",
        413,
        errorCode(reply.body),
      );
    if (reply.status !== 200)
      throw eventWriteFailure(reply, "Exporting the calendar", this.texts, "calendar");
    const body = reply.body;
    if (!isObject(body) || typeof body.count !== "number" || typeof body.fileName !== "string")
      throw new ApiError("Unexpected answer from the server", 200);
    const skipped = typeof body.skipped === "number" ? body.skipped : 0;
    const fileName = icsName(body.fileName);
    if (typeof body.saved === "boolean") {
      const folder = typeof body.folder === "string" && body.folder ? body.folder : null;
      return { kind: "saved", saved: body.saved, fileName, count: body.count, skipped, folder };
    }
    if (typeof body.ics !== "string") throw new ApiError("Unexpected answer from the server", 200);
    return { kind: "file", fileName, ics: body.ics, count: body.count, skipped };
  }

  /** POST /mail/calendars/imports/{token}/preview → 200 `ImportPreviewView`. */
  async previewImport(token: string, calendarId: string): Promise<ImportPreviewWire> {
    const reply = await this.exchange.previewImport(token, { calendarId });
    if (reply.status === 404) throw importGone(reply);
    if (reply.status !== 200)
      throw eventWriteFailure(reply, "Reading the file", this.texts, "calendar");
    return importPreviewOf(reply.body);
  }

  /** POST /mail/calendars/imports/{token}/events → 200 `ImportAddedView`. */
  async importEvents(token: string, calendarId: string, uids: string[]): Promise<ImportAddedWire> {
    const reply = await this.exchange.importEvents(token, { calendarId, uids });
    if (reply.status === 404) throw importGone(reply);
    if (reply.status !== 200)
      throw eventWriteFailure(reply, "Importing the events", this.texts, "calendar");
    const body = reply.body;
    const results = objects(isObject(body) ? body.results : null);
    if (
      !isObject(body) ||
      !results?.every(
        (r) =>
          typeof r.uid === "string" &&
          ["added", "already_there", "unreadable", "failed", "not_tried"].includes(
            r.result as string,
          ),
      ) ||
      !isOptionalString(body.problem)
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return body as unknown as ImportAddedWire;
  }

  /** DELETE /mail/calendars/imports/{token} → 204 (404: already forgotten, which is fine). */
  async forgetImport(token: string): Promise<void> {
    const reply = await this.exchange.forgetImport(token);
    if (reply.status !== 204 && reply.status !== 200 && reply.status !== 404)
      throw calendarFailure(reply, "Closing the file", this.texts);
  }

  /** POST /mail/calendars/events/{id}/answer `{ answer, revision, sendReply }` → 200. */
  async answerEvent(eventId: string, request: EventAnswerRequestWire): Promise<EventAnswerWire> {
    const reply = await this.exchange.answerEvent(eventId, request);
    if (reply.status !== 200)
      throw eventWriteFailure(reply, "Saving your answer", this.texts, "event");
    const body = reply.body;
    if (
      !isObject(body) ||
      !["saved", "changed", "gone"].includes(body.outcome as string) ||
      typeof body.sent !== "boolean" ||
      !isOptionalString(body.eventId) ||
      !isOptionalReply(body.reply) ||
      !isOptionalString(body.replyError)
    )
      throw new ApiError("Unexpected answer from the server", 200);
    return {
      outcome: body.outcome as EventAnswerWire["outcome"],
      ...(isReplyState(body.reply) ? { reply: body.reply } : {}),
      replyError: strOrNull(body.replyError),
      sent: body.sent,
      eventId: typeof body.eventId === "string" ? body.eventId : null,
    };
  }

  /**
   * POST /mail/calendars/{calendarId}/free-busy `{ people, from, to }` → 200 `FreeBusyView`.
   * Only when, how busy and who are kept from the answer: anything else a server might add
   * is dropped here too.
   */
  async freeBusy(
    calendarId: string,
    request: FreeBusyRequestWire,
    options?: ReadOptions,
  ): Promise<FreeBusyWire> {
    const reply = await this.exchange.freeBusy(calendarId, request, options);
    if (reply.status === 404)
      throw new ApiError(
        "This calendar is no longer available. Sync calendars to bring the list up to date.",
        404,
        errorCode(reply.body),
      );
    if (reply.status === 422) {
      const first = isObject(reply.body) ? objects(reply.body.fields)?.[0] : undefined;
      const message =
        typeof first?.message === "string" ? first.message : "These busy times cannot be asked.";
      throw new ApiError(message, 422, errorCode(reply.body));
    }
    if (reply.status === 429) {
      const wait = isObject(reply.body) ? reply.body.retryAfterSeconds : undefined;
      throw new ApiError(
        "Too many busy-time questions at once. Wait a moment and try again.",
        429,
        errorCode(reply.body),
        typeof wait === "number" && wait > 0 ? wait : undefined,
      );
    }
    if (reply.status !== 200) throw calendarFailure(reply, "Finding busy times", this.texts);
    const found = freeBusyOf(reply.body);
    if (!found) throw new ApiError("Unexpected busy times from the server", 200);
    return found;
  }

  /**
   * GET /mail/messages/{id}/invitation?timeZone → 200 `{ invitation }` (null: none).
   * `timeZone`: the viewer's zone (all-day conflicts are the viewer's own days).
   */
  async messageInvitation(messageId: string, timeZone?: string): Promise<InvitationWire | null> {
    const reply = await this.exchange.messageInvitation(messageId, timeZone);
    if (reply.status !== 200) throw invitationFailure(reply, "Reading the invitation", this.texts);
    if (!isObject(reply.body)) throw new ApiError("Unexpected invitation from the server", 200);
    const inv = reply.body.invitation;
    if (inv === null || inv === undefined) return null;
    return invitationOf(inv);
  }

  /** POST /mail/messages/{id}/invitation/answer → 200 `InvitationActionView`. */
  async answerInvitation(
    messageId: string,
    request: InvitationAnswerRequestWire,
  ): Promise<InvitationActionWire> {
    const reply = await this.exchange.answerInvitation(messageId, request);
    if (reply.status !== 200) throw invitationFailure(reply, "Sending your answer", this.texts);
    return invitationActionOf(reply.body);
  }

  /** POST /mail/messages/{id}/invitation/update `{ revision }` → 200. */
  async updateInvitation(
    messageId: string,
    request: InvitationChangeRequestWire,
  ): Promise<InvitationActionWire> {
    const reply = await this.exchange.updateInvitation(messageId, request);
    if (reply.status !== 200) throw invitationFailure(reply, "Updating your calendar", this.texts);
    return invitationActionOf(reply.body);
  }

  /** POST /mail/messages/{id}/invitation/remove `{ revision }` → 200. */
  async removeInvitation(
    messageId: string,
    request: InvitationChangeRequestWire,
  ): Promise<InvitationActionWire> {
    const reply = await this.exchange.removeInvitation(messageId, request);
    if (reply.status !== 200)
      throw invitationFailure(reply, "Removing the event from your calendar", this.texts);
    return invitationActionOf(reply.body);
  }

  /** POST /mail/messages/{id}/invitation/add `{ calendarId }` → 200 (Add To My Calendar Only). */
  async addInvitation(
    messageId: string,
    request: InvitationAddRequestWire,
  ): Promise<InvitationActionWire> {
    const reply = await this.exchange.addInvitation(messageId, request);
    if (reply.status !== 200)
      throw invitationFailure(reply, "Adding the event to your calendar", this.texts);
    return invitationActionOf(reply.body);
  }
}

const INVITATION_KINDS = ["new", "current", "update", "cancel", "reply"];
const INVITATION_METHODS = ["request", "cancel", "reply"];
const MY_ANSWERS = ["accepted", "tentative", "declined", "needs_action"];
const INVITATION_OUTCOMES = [
  "saved",
  "sent",
  "changed",
  "gone",
  "deleted",
  "unavailable",
  "copy_not_kept",
  "not_added",
];
const REPLY_STATES = ["sent", "not_sent", "failed", "by_server"];

const isReplyState = (v: unknown): v is ReplyState => REPLY_STATES.includes(v as string);
const isOptionalReply = (v: unknown) => v === undefined || v === null || isReplyState(v);
const optionalNumber = (v: unknown) => v === undefined || v === null || typeof v === "number";
const str0 = (v: unknown): string => (typeof v === "string" ? v : "");
const strOrNull = (v: unknown): string | null => (typeof v === "string" ? v : null);

/** An `InvitationView`, checked on its shape (optional parts filled in); throws otherwise. */
export function invitationOf(body: unknown): InvitationWire {
  const bad = () => new ApiError("Unexpected invitation from the server", 200);
  if (
    !isObject(body) ||
    typeof body.messageId !== "string" ||
    !INVITATION_METHODS.includes(body.method as string) ||
    !INVITATION_KINDS.includes(body.kind as string) ||
    typeof body.junk !== "boolean" ||
    typeof body.start !== "number" ||
    typeof body.end !== "number" ||
    typeof body.allDay !== "boolean" ||
    typeof body.senderMatches !== "boolean" ||
    !isObject(body.organizer) ||
    !isObject(body.actions) ||
    typeof body.actions.answer !== "boolean" ||
    typeof body.actions.update !== "boolean" ||
    typeof body.actions.remove !== "boolean"
  )
    throw bad();
  const ev = body.event;
  if (ev !== undefined && ev !== null && (!isObject(ev) || typeof ev.eventId !== "string"))
    throw bad();
  const ch = body.changes;
  if (
    ch !== undefined &&
    ch !== null &&
    (!isObject(ch) || !optionalNumber(ch.start) || !optionalNumber(ch.end))
  )
    throw bad();
  const rp = body.reply;
  if (
    rp !== undefined &&
    rp !== null &&
    (!isObject(rp) ||
      typeof rp.address !== "string" ||
      !MY_ANSWERS.includes(rp.answer as string) ||
      !isObject(rp.tally))
  )
    throw bad();
  const conflicts = objects(body.conflicts ?? []);
  const calendars = objects(body.calendars ?? []);
  if (
    !conflicts?.every((c) => typeof c.eventId === "string" && typeof c.start === "number") ||
    !calendars?.every((c) => typeof c.id === "string" && typeof c.name === "string")
  )
    throw bad();
  const count = (v: unknown) => (typeof v === "number" && v >= 0 ? v : 0);
  const answer = (v: unknown): MyAnswer | null =>
    MY_ANSWERS.includes(v as string) ? (v as MyAnswer) : null;
  return {
    messageId: body.messageId,
    accountId: str0(body.accountId),
    method: body.method as InvitationWire["method"],
    kind: body.kind as InvitationWire["kind"],
    junk: body.junk,
    summary: str0(body.summary),
    location: str0(body.location),
    start: body.start,
    end: body.end,
    allDay: body.allDay,
    startDate: strOrNull(body.startDate),
    endDate: strOrNull(body.endDate),
    timeZone: strOrNull(body.timeZone),
    repeats: body.repeats === true,
    occurrence: body.occurrence === true,
    organizer: { name: strOrNull(body.organizer.name), address: strOrNull(body.organizer.address) },
    senderAddress: strOrNull(body.senderAddress),
    senderMatches: body.senderMatches,
    // Missing (an older server): verified, as before.
    senderVerified: body.senderVerified !== false,
    outdated: body.outdated === true,
    timesKnown: body.timesKnown !== false,
    attendeeCount: count(body.attendeeCount),
    youAnswerAs: strOrNull(body.youAnswerAs),
    via: strOrNull(body.via),
    addressedToYou: body.addressedToYou !== false,
    yourAnswer: answer(body.yourAnswer),
    event:
      isObject(ev) && typeof ev.eventId === "string"
        ? {
            eventId: ev.eventId,
            calendarId: str0(ev.calendarId),
            calendarName: str0(ev.calendarName),
            revision: strOrNull(ev.revision),
            cancelled: ev.cancelled === true,
            readOnly: ev.readOnly === true,
          }
        : null,
    changes: isObject(ch)
      ? {
          summary: str0(ch.summary),
          location: str0(ch.location),
          start: typeof ch.start === "number" ? ch.start : 0,
          end: typeof ch.end === "number" ? ch.end : 0,
          allDay: ch.allDay === true,
          startDate: strOrNull(ch.startDate),
          endDate: strOrNull(ch.endDate),
          timeChanged: ch.timeChanged === true,
        }
      : null,
    conflicts: conflicts.map((c) => ({
      eventId: c.eventId as string,
      summary: str0(c.summary),
      start: c.start as number,
      end: typeof c.end === "number" ? c.end : (c.start as number),
      allDay: c.allDay === true,
      startDate: strOrNull(c.startDate),
      endDate: strOrNull(c.endDate),
    })),
    reply:
      isObject(rp) && isObject(rp.tally)
        ? {
            name: strOrNull(rp.name),
            address: rp.address as string,
            answer: rp.answer as NonNullable<InvitationWire["reply"]>["answer"],
            recorded: rp.recorded === true,
            tally: {
              accepted: count(rp.tally.accepted),
              tentative: count(rp.tally.tentative),
              declined: count(rp.tally.declined),
              waiting: count(rp.tally.waiting),
            },
          }
        : null,
    calendars: calendars.map((c) => ({ id: c.id as string, name: c.name as string })),
    replyBy: body.replyBy === "server" || body.replyBy === "wemailit" ? body.replyBy : null,
    actions: {
      answer: body.actions.answer,
      update: body.actions.update,
      remove: body.actions.remove,
      addOnly: body.actions.addOnly === true,
    },
    reason: strOrNull(body.reason),
  };
}

function invitationActionOf(body: unknown): InvitationActionWire {
  if (
    !isObject(body) ||
    !INVITATION_OUTCOMES.includes(body.outcome as string) ||
    typeof body.sent !== "boolean" ||
    !isOptionalString(body.eventId) ||
    !isOptionalString(body.deletedId) ||
    !isOptionalReply(body.reply) ||
    !isOptionalString(body.replyError)
  )
    throw new ApiError("Unexpected answer from the server", 200);
  return {
    outcome: body.outcome as InvitationActionWire["outcome"],
    ...(isReplyState(body.reply) ? { reply: body.reply } : {}),
    replyError: strOrNull(body.replyError),
    ...(typeof body.added === "boolean" ? { added: body.added } : {}),
    sent: body.sent,
    eventId: strOrNull(body.eventId),
    deletedId: strOrNull(body.deletedId),
    invitation: isObject(body.invitation) ? invitationOf(body.invitation) : null,
  };
}

/** A failed invitation reply as an `ApiError` whose message can be shown as it is. */
function invitationFailure(reply: Reply, action: string, texts: MailTexts): ApiError {
  const code = errorCode(reply.body);
  if (reply.status === 422 && code === "validation_failed")
    return new FieldsError(
      "Some fields need attention. Nothing was sent.",
      422,
      code,
      errorFields(reply.body),
    );
  if (reply.status === 422 && code === "mail_action_refused") {
    // WeMailIt's own fixed text (never the sender's).
    const message =
      isObject(reply.body) && typeof reply.body.message === "string"
        ? reply.body.message
        : "WeMailIt cannot answer this invitation safely. Nothing was sent.";
    return new ApiError(message, 422, code);
  }
  if (reply.status === 404)
    return new ApiError(
      "This message or its calendar is no longer here. Sync your mail and calendars, then try again.",
      404,
      code,
    );
  if (reply.status === 429 && code === "rate_limited")
    return new ApiError(
      "Many answers or calendar changes were made in a short while. Wait a moment and try again.",
      429,
      code,
    );
  if (reply.status === 429)
    return new ApiError("The calendar is being synced. Wait a moment and try again.", 429, code);
  return calendarFailure(reply, action, texts);
}

const EVENT_DELETE_OUTCOMES = ["deleted", "changed", "gone", "unavailable", "copy_not_kept"];
const EVENT_TRANSFER_OUTCOMES = [
  "moved",
  "copied",
  "half_done",
  "changed",
  "gone",
  "copy_not_kept",
];
const EVENT_MOVE_WAYS = ["server_move", "copy_then_remove"];
const EVENT_HALF_DONE = [
  "not_removed",
  "original_changed",
  "removal_unanswered",
  "not_checked",
  "copy_differs",
  "copy_unanswered",
  "move_unanswered",
  "interrupted",
  "original_gone",
];
const TRANSFER_PLACES = ["both", "target_only", "source_only", "neither", "unknown"];

/** An `OpenTransferView`, checked (`null` when it is not one). */
function openTransferOf(t: Record<string, unknown>): OpenTransferWire | null {
  const ids = ["id", "account", "fromCalendarId", "toCalendarId", "summary"] as const;
  if (
    !ids.every((k) => typeof t[k] === "string") ||
    !EVENT_HALF_DONE.includes(t.why as string) ||
    !TRANSFER_PLACES.includes(t.place as string) ||
    !isOptionalString(t.originalEventId) ||
    !isOptionalString(t.eventId) ||
    !isOptionalString(t.deletedId) ||
    typeof t.canRemove !== "boolean" ||
    typeof t.startedAt !== "number"
  )
    return null;
  const text = (v: unknown) => (typeof v === "string" ? v : null);
  return {
    id: t.id as string,
    account: t.account as string,
    fromCalendarId: t.fromCalendarId as string,
    toCalendarId: t.toCalendarId as string,
    summary: t.summary as string,
    why: t.why as EventHalfDone,
    place: t.place as TransferPlace,
    originalEventId: text(t.originalEventId),
    eventId: text(t.eventId),
    canRemove: t.canRemove,
    deletedId: text(t.deletedId),
    startedAt: t.startedAt,
    splitAt: typeof t.splitAt === "number" ? t.splitAt : null,
  };
}
const SERIES_SPLIT_OUTCOMES = ["split", "half_done", "changed", "gone", "copy_not_kept"];
const EVENT_RESTORE_OUTCOMES = ["restored", "exists", "calendar_gone", "unavailable", "not_tried"];
const EDITOR_SCOPES = ["single", "series", "occurrence"];

function isOptionalString(v: unknown): boolean {
  return v === undefined || v === null || typeof v === "string";
}

function isEventFields(f: unknown): boolean {
  return (
    isObject(f) &&
    typeof f.summary === "string" &&
    typeof f.location === "string" &&
    typeof f.description === "string" &&
    typeof f.allDay === "boolean" &&
    typeof f.startDate === "string" &&
    typeof f.startTime === "string" &&
    typeof f.endDate === "string" &&
    typeof f.endTime === "string" &&
    isOptionalString(f.startZone) &&
    isOptionalString(f.endZone) &&
    isObject(f.repeat) &&
    ["none", "kept", "rule"].includes(f.repeat.kind as string) &&
    (f.reminder === null || f.reminder === undefined || typeof f.reminder === "number") &&
    typeof f.free === "boolean" &&
    (f.attendees === undefined ||
      (Array.isArray(f.attendees) && f.attendees.every((a) => typeof a === "string")))
  );
}

/** An `EventEditorView`, checked on its shape (fields filled to the full shape). */
function editorOf(body: unknown): EventEditorWire {
  if (
    !isObject(body) ||
    typeof body.eventId !== "string" ||
    typeof body.calendarId !== "string" ||
    typeof body.calendarName !== "string" ||
    !EDITOR_SCOPES.includes(body.scope as string) ||
    typeof body.editable !== "boolean" ||
    !Array.isArray(body.locked) ||
    !(body.fields === undefined || body.fields === null || isEventFields(body.fields))
  )
    throw new ApiError("Unexpected event from the server", 200);
  const e = body as unknown as EventEditorWire;
  return {
    ...e,
    fields: e.fields
      ? {
          ...e.fields,
          startZone: e.fields.startZone ?? null,
          endZone: e.fields.endZone ?? null,
          reminder: e.fields.reminder ?? null,
          attendees: Array.isArray(e.fields.attendees) ? e.fields.attendees : [],
        }
      : null,
    occurrence: typeof e.occurrence === "number" ? e.occurrence : null,
    revision: typeof e.revision === "string" ? e.revision : null,
    changedDays: Array.isArray(e.changedDays) ? e.changedDays : [],
    removedDays: typeof e.removedDays === "number" ? e.removedDays : 0,
  };
}

function eventSaveOf(body: unknown): EventSaveWire {
  if (
    !isObject(body) ||
    !["saved", "changed", "gone"].includes(body.outcome as string) ||
    typeof body.kept !== "boolean" ||
    !isOptionalString(body.eventId)
  )
    throw new ApiError("Unexpected answer from the server", 200);
  return {
    outcome: body.outcome as EventSaveWire["outcome"],
    eventId: typeof body.eventId === "string" ? body.eventId : null,
    kept: body.kept,
    current: isObject(body.current) ? editorOf(body.current) : null,
  };
}

function calendarSettingsOf(body: unknown): CalendarSettingsWire {
  if (
    !isObject(body) ||
    !["none", "day_before", "on_the_day"].includes(body.allDayReminder as string) ||
    !["auto", "monday", "sunday", "saturday"].includes(body.weekStart as string) ||
    !["last", "day", "work_week", "week", "month", "agenda"].includes(body.openIn as string) ||
    typeof body.systemNotifications !== "boolean" ||
    typeof body.sound !== "boolean" ||
    !Array.isArray(body.workDays) ||
    typeof body.workStart !== "string" ||
    typeof body.workEnd !== "string"
  )
    throw new ApiError("Unexpected settings from the server", 200);
  const s = body as unknown as CalendarSettingsWire;
  return {
    ...s,
    timedReminder: typeof s.timedReminder === "number" ? s.timedReminder : null,
    timeZone: typeof s.timeZone === "string" ? s.timeZone : null,
  };
}

/** A failed calendar change as an `ApiError` whose message can be shown as it is. */
function eventWriteFailure(
  reply: Reply,
  action: string,
  texts: MailTexts,
  what: "calendar" | "event" | "deleted" | "settings",
): ApiError {
  const code = errorCode(reply.body);
  if (reply.status === 422 && code === "validation_failed")
    return new FieldsError(
      "Some fields need attention. Nothing was saved.",
      422,
      code,
      errorFields(reply.body),
    );
  if (reply.status === 422 && code === "mail_action_refused") {
    // WeMailIt's own fixed text (never the mail server's).
    const message =
      isObject(reply.body) && typeof reply.body.message === "string"
        ? reply.body.message
        : "WeMailIt cannot change this event safely. Nothing was changed.";
    return new ApiError(message, 422, code);
  }
  if (reply.status === 404)
    return new ApiError(
      what === "calendar"
        ? "This calendar is no longer available. Sync calendars to bring the list up to date."
        : what === "deleted"
          ? "This copy is no longer under Recently Deleted."
          : "This event is no longer in the calendar. It may have been changed or removed on the server.",
      404,
      code,
    );
  if (reply.status === 413)
    return new ApiError("This event is larger than WeMailIt saves.", 413, code);
  if (reply.status === 429 && code === "rate_limited")
    return new ApiError(
      "Many events were changed in a short while. Wait a moment and try again.",
      429,
      code,
    );
  if (reply.status === 429)
    return new ApiError("The calendar is being synced. Wait a moment and try again.", 429, code);
  return calendarFailure(reply, action, texts);
}

/** `403 forbidden` on the calendars: the recovery sign-in, or no mailbox is connected. */
export const CALENDAR_FORBIDDEN = `Calendars come from your mailbox, and this sign-in has none. ${NO_MAILBOX_HELP}`;

/** A failed calendar reply as an `ApiError` whose message can be shown as it is. */
function calendarFailure(reply: Reply, what: string, texts: MailTexts): ApiError {
  const code = errorCode(reply.body);
  if (reply.status === 403 && code === "forbidden")
    return new ApiError(CALENDAR_FORBIDDEN, 403, code);
  if (reply.status === 403 && code === "csrf_rejected")
    return new ApiError(
      "The server refused the request. Reload the page and try again.",
      403,
      code,
    );
  if (reply.status === 404) return new ApiError("This account is no longer available.", 404, code);
  if (reply.status === 429)
    return new ApiError("Too many calendar requests. Wait a moment and try again.", 429, code);
  return mailFailure(reply, what, texts);
}

const EVENT_STATUSES = ["confirmed", "tentative", "cancelled"];

function isCalendar(c: Json): boolean {
  return (
    typeof c.id === "string" &&
    typeof c.accountId === "string" &&
    typeof c.name === "string" &&
    typeof c.colorIndex === "number" &&
    typeof c.readOnly === "boolean" &&
    typeof c.shown === "boolean" &&
    typeof c.events === "number" &&
    isTime(c.lastSyncedAt) &&
    (c.subscription === undefined || c.subscription === null || isSubscription(c.subscription))
  );
}

const SUBSCRIPTION_REFRESHES = ["six_hours", "daily", "weekly"];

function isSubscription(s: unknown): boolean {
  return (
    isObject(s) &&
    typeof s.host === "string" &&
    SUBSCRIPTION_REFRESHES.includes(s.refresh as string) &&
    isTime(s.fetchedAt) &&
    isTime(s.failingSince) &&
    isOptionalString(s.problem) &&
    isOptionalString(s.problemMessage) &&
    typeof s.leftOut === "number"
  );
}

const IMPORT_STATES = ["new", "already_there", "unreadable"];

/** A checked `ImportPreviewView`. */
function importPreviewOf(body: unknown): ImportPreviewWire {
  const events = objects(isObject(body) ? body.events : null);
  if (
    !isObject(body) ||
    typeof body.token !== "string" ||
    typeof body.fileName !== "string" ||
    typeof body.calendarId !== "string" ||
    typeof body.leftOut !== "number" ||
    !events?.every(
      (e) =>
        typeof e.uid === "string" &&
        typeof e.summary === "string" &&
        typeof e.location === "string" &&
        typeof e.start === "number" &&
        typeof e.end === "number" &&
        typeof e.allDay === "boolean" &&
        isOptionalString(e.startDate) &&
        typeof e.repeats === "boolean" &&
        typeof e.people === "number" &&
        IMPORT_STATES.includes(e.state as string),
    )
  )
    throw new ApiError("Unexpected answer from the server", 200);
  return body as unknown as ImportPreviewWire;
}

/** A file read for an import that is no longer kept (30 minutes) or was forgotten. */
function importGone(reply: Reply): ApiError {
  return new ApiError(
    "The file is no longer open for an import (it is kept for 30 minutes). Choose it again.",
    404,
    errorCode(reply.body),
  );
}

function isCalendarSync(s: unknown): boolean {
  return (
    isObject(s) &&
    CONTACTS_STATES.includes(s.state as string) &&
    typeof s.events === "number" &&
    typeof s.finding === "boolean" &&
    typeof s.calendarsDone === "number" &&
    typeof s.calendarsTotal === "number" &&
    isTime(s.lastSyncedAt) &&
    (s.outcome === undefined ||
      s.outcome === null ||
      CONTACTS_OUTCOMES.includes(s.outcome as string)) &&
    objects(s.tried) !== null
  );
}

/** A `CalendarSyncView`, checked on its shape; throws on anything else. */
function calendarSyncOf(body: unknown): CalendarSyncWire {
  if (!isCalendarSync(body)) throw new ApiError("Unexpected calendar sync from the server", 200);
  const sync = body as CalendarSyncWire;
  const failed = (sync as { failedCalendars?: unknown }).failedCalendars;
  return {
    ...sync,
    running: typeof sync.running === "boolean" ? sync.running : sync.state === "running",
    background: (sync as { background?: unknown }).background === true,
    failedCalendars: Array.isArray(failed)
      ? failed.filter((id): id is string => typeof id === "string")
      : [],
  };
}

function isOccurrence(o: Json): boolean {
  return (
    typeof o.key === "string" &&
    typeof o.eventId === "string" &&
    typeof o.calendarId === "string" &&
    typeof o.summary === "string" &&
    typeof o.location === "string" &&
    typeof o.start === "number" &&
    Number.isFinite(o.start) &&
    typeof o.end === "number" &&
    Number.isFinite(o.end) &&
    typeof o.allDay === "boolean" &&
    EVENT_STATUSES.includes(o.status as string)
  );
}

function isPerson(p: unknown): boolean {
  return (
    isObject(p) &&
    typeof p.you === "boolean" &&
    (p.name === undefined || p.name === null || typeof p.name === "string") &&
    (p.address === undefined || p.address === null || typeof p.address === "string")
  );
}

/** `403 forbidden` on the contacts: the recovery sign-in, or no mailbox is connected. */
export const CONTACTS_FORBIDDEN = `Contacts come from your mailbox, and this sign-in has none. ${NO_MAILBOX_HELP}`;

/** A failed contacts reply as an `ApiError` whose message can be shown as it is. */
function contactsFailure(reply: Reply, what: string, texts: MailTexts): ApiError {
  const code = errorCode(reply.body);
  if (reply.status === 403 && code === "forbidden")
    return new ApiError(CONTACTS_FORBIDDEN, 403, code);
  if (reply.status === 403 && code === "csrf_rejected")
    return new ApiError(
      "The server refused the request. Reload the page and try again.",
      403,
      code,
    );
  if (reply.status === 404) return new ApiError("This account is no longer available.", 404, code);
  if (reply.status === 429)
    return new ApiError("Too many contacts requests. Wait a moment and try again.", 429, code);
  return mailFailure(reply, what, texts);
}

const CONTACTS_STATES = ["idle", "running", "finished"];
const CONTACTS_OUTCOMES = [
  "synced",
  "none_found",
  "sign_in_refused",
  "unavailable",
  "too_large_to_keep",
  "failed",
];

const isTime = (v: unknown): boolean =>
  v === undefined || v === null || (typeof v === "number" && Number.isFinite(v));

function isAddressBook(b: Json): boolean {
  return (
    typeof b.id === "string" &&
    typeof b.accountId === "string" &&
    typeof b.name === "string" &&
    typeof b.readOnly === "boolean" &&
    (b.personal === undefined || typeof b.personal === "boolean") &&
    typeof b.contacts === "number" &&
    isTime(b.lastSyncedAt)
  );
}

/**
 * An account's books with `personal` on at most one (the first marked, as the server keeps
 * it); a server that does not say is read as "cannot be told" (false for every book).
 */
function personalOnce(books: AddressBookWire[]): AddressBookWire[] {
  let seen = false;
  return books.map((b) => {
    const personal = !seen && (b.personal as unknown) === true;
    if (personal) seen = true;
    return { ...b, personal };
  });
}

function isContactsSync(s: unknown): boolean {
  return (
    isObject(s) &&
    CONTACTS_STATES.includes(s.state as string) &&
    typeof s.contacts === "number" &&
    typeof s.finding === "boolean" &&
    typeof s.booksDone === "number" &&
    typeof s.booksTotal === "number" &&
    isTime(s.lastSyncedAt) &&
    (s.outcome === undefined ||
      s.outcome === null ||
      CONTACTS_OUTCOMES.includes(s.outcome as string)) &&
    objects(s.tried) !== null
  );
}

/** A `ContactsSyncView`, checked on its shape; throws on anything else. */
function contactsSyncOf(body: unknown): ContactsSyncWire {
  if (!isContactsSync(body)) throw new ApiError("Unexpected contacts sync from the server", 200);
  const sync = body as ContactsSyncWire;
  // `running` and `background` are always there on a current server; an older one
  // has only `state`.
  return {
    ...sync,
    running: typeof sync.running === "boolean" ? sync.running : sync.state === "running",
    background: (sync as { background?: unknown }).background === true,
  };
}

function isContactSummary(c: Json): boolean {
  return (
    typeof c.id === "string" &&
    typeof c.bookId === "string" &&
    typeof c.accountId === "string" &&
    typeof c.name === "string" &&
    typeof c.listedName === "string" &&
    typeof c.letter === "string" &&
    typeof c.company === "string" &&
    typeof c.readOnly === "boolean" &&
    // Round three: an older server sends neither (people only).
    (c.list === undefined || typeof c.list === "boolean") &&
    (c.members === undefined || typeof c.members === "number")
  );
}

/** Only a `data:` URL of a raster picture is kept as the photo; anything else is dropped. */
const PHOTO_URL = /^data:image\/(png|jpeg|gif|webp);base64,[A-Za-z0-9+/]+=*$/;

/** Only http and https websites are kept. */
function safeWebsite(url: unknown): url is string {
  if (typeof url !== "string") return false;
  try {
    const parsed = new URL(url);
    return (
      (parsed.protocol === "https:" || parsed.protocol === "http:") &&
      parsed.username === "" &&
      parsed.password === ""
    );
  } catch {
    return false;
  }
}

/** A `ContactView`, checked on its shape; unsafe photos and websites are dropped. */
function contactOf(body: unknown): ContactWire {
  const view = contactShapeOf(body);
  // Editable only when the server says so (an older server says nothing: read-only).
  const b = body as Record<string, unknown>;
  const fields = fieldsOf(b.fields);
  const hasRevision = typeof b.revision === "string" && b.revision !== "";
  const list = listOf(b.list);
  const summary = summaryOf(view.summary);
  return {
    ...view,
    revision: hasRevision ? (b.revision as string) : null,
    // The editor starts from the server's `fields` and sends them back as `base`: no
    // fields, no editing. A list has no fields: Edit List changes it by member keys.
    editable:
      b.editable === true && hasRevision && (summary.list ? list !== null : fields !== null),
    notEditable: typeof b.notEditable === "string" ? b.notEditable : null,
    fields,
    lockedFields: Array.isArray(b.lockedFields)
      ? b.lockedFields.filter((f): f is string => typeof f === "string")
      : [],
    summary,
    list,
  };
}

const LABEL_KINDS = ["work", "home", "mobile", "fax", "other", "custom"];

/** `ContactFields` (the editor's values), checked on its shape; null when absent or not one. */
function fieldsOf(v: unknown): ContactFieldsWire | null {
  if (!isObject(v)) return null;
  const texts = [
    "given",
    "family",
    "additional",
    "nickname",
    "company",
    "title",
    "website",
    "note",
  ];
  if (!texts.every((k) => typeof v[k] === "string")) return null;
  const label = (l: unknown): ContactLabelWire | null => {
    if (!isObject(l) || typeof l.kind !== "string" || !LABEL_KINDS.includes(l.kind)) return null;
    if (l.kind === "custom")
      return { kind: "custom", custom: typeof l.custom === "string" ? l.custom : "" };
    return { kind: l.kind };
  };
  const rows = (list: unknown, keys: string[]) => {
    const all = objects(list);
    if (!all?.every((r) => label(r.label) !== null && keys.every((k) => typeof r[k] === "string")))
      return null;
    return all.map((r) => {
      const out: Record<string, unknown> = { label: label(r.label) };
      for (const k of keys) out[k] = r[k];
      return out;
    });
  };
  const emails = rows(v.emails, ["value"]);
  const phones = rows(v.phones, ["value"]);
  const addresses = rows(v.addresses, ["street", "locality", "region", "code", "country"]);
  if (!emails || !phones || !addresses) return null;
  const b = v.birthday;
  let birthday: ContactFieldsWire["birthday"] = null;
  if (b !== null && b !== undefined) {
    if (
      !isObject(b) ||
      !Number.isInteger(b.month) ||
      !Number.isInteger(b.day) ||
      !(b.year === null || b.year === undefined || Number.isInteger(b.year))
    )
      return null;
    birthday = {
      year: typeof b.year === "number" ? b.year : null,
      month: b.month as number,
      day: b.day as number,
    };
  }
  return {
    given: v.given as string,
    family: v.family as string,
    additional: v.additional as string,
    nickname: v.nickname as string,
    company: v.company as string,
    title: v.title as string,
    emails: emails as unknown as ContactFieldsWire["emails"],
    phones: phones as unknown as ContactFieldsWire["phones"],
    addresses: addresses as unknown as ContactFieldsWire["addresses"],
    birthday,
    website: v.website as string,
    note: v.note as string,
  };
}

const DELETE_OUTCOMES = ["deleted", "changed", "gone", "unavailable", "not_tried", "copy_not_kept"];
const RESTORE_OUTCOMES = ["restored", "exists", "book_gone", "unavailable", "not_tried"];

/** A `ContactSaveView`, checked on its shape; throws on anything else. */
function contactSaveOf(body: unknown): ContactSaveWire {
  if (!isObject(body)) throw new ApiError("Unexpected answer from the server", 200);
  if (body.outcome === "saved") {
    const contact = contactOf(body.contact);
    if (body.kept === false)
      // Saved on the mail server, not kept here: shown as written, never edited (or saved
      // again) before the next sync brings it in.
      return {
        outcome: "saved",
        kept: false,
        contact: {
          ...contact,
          editable: false,
          notEditable: "not_kept",
          revision: null,
          fields: null,
          lockedFields: [],
        },
      };
    return { outcome: "saved", contact, kept: true };
  }
  if (body.outcome === "changed")
    return {
      outcome: "changed",
      contact: body.contact === null || body.contact === undefined ? null : contactOf(body.contact),
      merged: fieldsOf(body.merged),
    };
  if (body.outcome === "gone") return { outcome: "gone" };
  throw new ApiError("Unexpected answer from the server", 200);
}

/** A `ListSaveView`, checked on its shape; throws on anything else. */
function listSaveOf(body: unknown): ListSaveWire {
  if (!isObject(body)) throw new ApiError("Unexpected answer from the server", 200);
  const undoId = typeof body.undoId === "string" ? body.undoId : null;
  if (body.outcome === "saved") {
    const contact = contactOf(body.contact);
    if (body.kept === false)
      return {
        outcome: "saved",
        kept: false,
        undoId,
        contact: { ...contact, editable: false, notEditable: "not_kept", revision: null },
      };
    return { outcome: "saved", contact, kept: true, undoId };
  }
  if (body.outcome === "changed")
    return {
      outcome: "changed",
      contact: body.contact === null || body.contact === undefined ? null : contactOf(body.contact),
    };
  if (body.outcome === "gone") return { outcome: "gone" };
  throw new ApiError("Unexpected answer from the server", 200);
}

/** A failed change of a list as an `ApiError` whose message can be shown as it is. */
function listWriteFailure(
  reply: Reply,
  action: string,
  texts: MailTexts,
  what: "book" | "list" | "undo",
): ApiError {
  const code = errorCode(reply.body);
  if (reply.status === 422 && code === "validation_failed")
    return new FieldsError(
      "Some members or the name need attention. Nothing was saved.",
      422,
      code,
      errorFields(reply.body),
    );
  if (reply.status === 422 && code === "mail_action_refused")
    return new ApiError(
      "This address book is read-only, or WeMailIt cannot change this list safely. Nothing was changed.",
      422,
      code,
    );
  if (reply.status === 404)
    return new ApiError(
      what === "book"
        ? "This address book, or a contact you chose, is no longer available. Sync contacts to bring the list up to date."
        : what === "undo"
          ? "This change can no longer be undone."
          : "This list, or a contact you chose, is no longer available. Sync contacts to bring the list up to date.",
      404,
      code,
    );
  if (reply.status === 413)
    return new ApiError("This list is larger than WeMailIt saves.", 413, code);
  return contactWriteFailure(reply, action, texts, "contact");
}

const STEP_KINDS = ["copies", "save", "list", "delete"];
const STEP_STATES = ["done", "changed", "gone", "unavailable", "not_tried", "skipped"];
const UNDO_STATES = ["restored", "untouched", "changed", "gone", "exists", "unavailable"];
const MATCH_REASONS = ["email", "phone", "name"];

const isTextOrNull = (v: unknown): boolean =>
  v === undefined || v === null || typeof v === "string";

/** A `DuplicatesView`, checked on its shape; throws on anything else. */
function duplicatesOf(body: unknown): DuplicatesWire {
  const groups = objects(isObject(body) ? body.groups : null);
  if (
    !isObject(body) ||
    !groups?.every(
      (g) =>
        MATCH_REASONS.includes(g.reason as string) &&
        typeof g.likely === "boolean" &&
        typeof g.value === "string" &&
        typeof g.more === "number" &&
        typeof g.hidden === "boolean" &&
        objects(g.contacts)?.every(
          (c) =>
            isObject(c.contact) &&
            isContactSummary(c.contact) &&
            typeof c.bookName === "string" &&
            isTextOrNull(c.phone) &&
            isTextOrNull(c.changed),
        ) === true,
    ) ||
    typeof body.hidden !== "number" ||
    typeof body.compared !== "number" ||
    typeof body.notCompared !== "number" ||
    typeof body.books !== "number" ||
    !isTime(body.syncedAt)
  )
    throw new ApiError("Unexpected answer from the server", 200);
  return {
    groups: groups.map((g) => ({
      reason: g.reason as DuplicateGroupWire["reason"],
      likely: g.likely as boolean,
      value: g.value as string,
      more: g.more as number,
      hidden: g.hidden as boolean,
      contacts: (objects(g.contacts) ?? []).map((c) => ({
        contact: summaryOf(c.contact as ContactSummaryWire),
        bookName: c.bookName as string,
        phone: typeof c.phone === "string" ? c.phone : null,
        changed: typeof c.changed === "string" ? c.changed : null,
      })),
    })),
    hidden: body.hidden,
    compared: body.compared,
    notCompared: body.notCompared,
    books: body.books,
    syncedAt: typeof body.syncedAt === "number" ? body.syncedAt : null,
  };
}

/** A `MergePreviewView`, checked on its shape; throws on anything else. */
function mergePreviewOf(body: unknown): MergePreviewWire {
  const sides = objects(isObject(body) ? body.sides : null);
  if (
    !isObject(body) ||
    !sides ||
    typeof body.keepId !== "string" ||
    !(body.blocked === null || body.blocked === "accounts" || body.blocked === "read_only") ||
    !sides.every(
      (s) =>
        typeof s.personal === "boolean" &&
        isTextOrNull(s.changed) &&
        objects(s.lists)?.every((l) => isContactSummary(l)) === true,
    )
  )
    throw new ApiError("Unexpected answer from the server", 200);
  return {
    sides: sides.map((s) => ({
      contact: contactOf(s.contact),
      lists: (objects(s.lists) ?? []).map((l) => summaryOf(l as unknown as ContactSummaryWire)),
      personal: s.personal as boolean,
      changed: typeof s.changed === "string" ? s.changed : null,
    })),
    keepId: body.keepId,
    blocked: body.blocked,
  };
}

/** A `MergeResultView`, checked on its shape; throws on anything else. */
function mergeResultOf(body: unknown): MergeResultWire {
  if (!isObject(body)) throw new ApiError("Unexpected answer from the server", 200);
  if (body.outcome === "changed") {
    const changed = objects(body.changed);
    if (!changed) throw new ApiError("Unexpected answer from the server", 200);
    return { outcome: "changed", changed: changed.map((c) => contactOf(c)) };
  }
  const steps = objects(body.steps);
  if (
    body.outcome !== "merged" ||
    typeof body.mergeId !== "string" ||
    typeof body.finished !== "boolean" ||
    !steps?.every(
      (s) =>
        STEP_KINDS.includes(s.kind as string) &&
        typeof s.name === "string" &&
        STEP_STATES.includes(s.state as string),
    )
  )
    throw new ApiError("Unexpected answer from the server", 200);
  return {
    outcome: "merged",
    mergeId: body.mergeId,
    contact: body.contact === null || body.contact === undefined ? null : contactOf(body.contact),
    steps: steps as unknown as MergeStepWire[],
    finished: body.finished,
    unknownAdded: typeof body.unknownAdded === "number" ? body.unknownAdded : 0,
  };
}

/** A failed merge request as an `ApiError` whose message can be shown as it is. */
function mergeFailure(reply: Reply, action: string, texts: MailTexts): ApiError {
  const code = errorCode(reply.body);
  if (reply.status === 422 && code === "mail_action_refused")
    return new ApiError(
      errorMessage(reply.body) ||
        "WeMailIt cannot merge these contacts safely. Nothing was changed.",
      422,
      code,
    );
  if (reply.status === 404)
    return new ApiError(
      "A contact, or this merge, is no longer available. Sync contacts to bring the list up to date.",
      404,
      code,
    );
  return contactWriteFailure(reply, action, texts, "contact");
}

/** A file name for the browser's download: plain characters only, ending in `.vcf`. */
function vcfName(name: string): string {
  const plain = name
    .replace(/\.vcf$/i, "")
    .replace(/[^\p{L}\p{N} ._-]/gu, "")
    .replace(/^[ .]+|[ .]+$/g, "")
    .slice(0, 80);
  return `${plain || "contacts"}.vcf`;
}

/**
 * A calendar file's name as the server made it (already safe by the shared rule; the
 * browser's download makes it safe again), always ending in `.ics`.
 */
function icsName(name: string): string {
  const stem = name.replace(/\.ics$/i, "").slice(0, 200);
  return `${stem || "calendar"}.ics`;
}

/**
 * A failed change of an address book as an `ApiError` whose message can be shown as it
 * is. `what` names the id that may be gone (404).
 */
function contactWriteFailure(
  reply: Reply,
  action: string,
  texts: MailTexts,
  what: "book" | "contact" | "deleted",
): ApiError {
  const code = errorCode(reply.body);
  if (reply.status === 422 && code === "validation_failed")
    return new FieldsError(
      "Some fields need attention. Nothing was saved.",
      422,
      code,
      errorFields(reply.body),
    );
  if (reply.status === 422 && code === "mail_action_refused")
    return new ApiError(
      "This address book is read-only, or WeMailIt cannot change this card safely. Nothing was changed.",
      422,
      code,
    );
  if (reply.status === 404)
    return new ApiError(
      what === "book"
        ? "This address book is no longer available. Sync contacts to bring the list up to date."
        : what === "deleted"
          ? "This copy is no longer under Recently Deleted."
          : "This contact is no longer available. Sync contacts to bring the list up to date.",
      404,
      code,
    );
  if (reply.status === 413)
    return new ApiError("This contact is larger than WeMailIt saves.", 413, code);
  if (reply.status === 429 && code === "rate_limited")
    return new ApiError(
      "Many contacts were changed in a short while. Wait a moment and try again.",
      429,
      code,
    );
  if (reply.status === 429)
    return new ApiError(
      "The address book is being synced. Wait a moment and try again.",
      429,
      code,
    );
  return contactsFailure(reply, action, texts);
}

/** The shape of a `ContactView` (without what round two added). */
function contactShapeOf(body: unknown): ContactWire {
  if (!isObject(body) || !isObject(body.summary) || !isContactSummary(body.summary))
    throw new ApiError("Unexpected contact from the server", 200);
  const card = body.card;
  if (card !== null && card !== undefined) {
    if (
      !isObject(card) ||
      objects(card.emails) === null ||
      objects(card.phones) === null ||
      objects(card.addresses) === null ||
      !Array.isArray(card.websites) ||
      typeof card.unknownCount !== "number"
    )
      throw new ApiError("Unexpected contact from the server", 200);
    const photo = typeof card.photo === "string" && PHOTO_URL.test(card.photo) ? card.photo : null;
    return {
      ...(body as unknown as ContactWire),
      card: {
        ...(card as unknown as ContactCardWire),
        photo,
        websites: card.websites.filter(safeWebsite),
        unknown: Array.isArray(card.unknown)
          ? card.unknown.filter((u): u is string => typeof u === "string")
          : [],
      },
    };
  }
  return { ...(body as unknown as ContactWire), card: null };
}

/** A checked `ContactSummaryView`: an older server's (people only) as a person. */
function summaryOf(
  c: Omit<ContactSummaryWire, "list" | "members"> & { list?: unknown; members?: unknown },
): ContactSummaryWire {
  return { ...c, list: c.list === true, members: typeof c.members === "number" ? c.members : 0 };
}

/** A `ListView`; null when absent or not one (then no members are shown). */
function listOf(v: unknown): ContactListWire | null {
  if (!isObject(v) || typeof v.notFound !== "number" || typeof v.more !== "number") return null;
  const members = objects(v.members);
  if (
    !members?.every(
      (m) =>
        (m.contactId === null || typeof m.contactId === "string") &&
        typeof m.name === "string" &&
        (m.address === null || typeof m.address === "string"),
    )
  )
    return null;
  return {
    members: members.map((m) => ({
      contactId: m.contactId as string | null,
      name: m.name as string,
      address: m.address as string | null,
      // An older server sent no keys: its lists cannot be changed member by member.
      key: typeof m.key === "string" ? m.key : null,
    })),
    notFound: v.notFound,
    // An older server counted lists inside a list as not found and sent no `nested`.
    nested: typeof v.nested === "number" ? v.nested : 0,
    more: v.more,
  };
}

const APPLY_OUTCOMES: readonly FilterApplyResultWire["outcome"][] = [
  "counted",
  "applied",
  "cannot_check",
  "nothing_to_apply",
  "folder_missing",
];

const isCount = (v: unknown): v is number => typeof v === "number" && Number.isInteger(v) && v >= 0;

/** A `FilterApplyResult`, checked on its shape; throws on anything else. */
function applyResultOf(body: unknown): FilterApplyResultWire {
  if (
    !isObject(body) ||
    !APPLY_OUTCOMES.includes(body.outcome as FilterApplyResultWire["outcome"]) ||
    typeof body.folderId !== "string" ||
    typeof body.folderName !== "string" ||
    ![
      body.total,
      body.scanned,
      body.matched,
      body.changed,
      body.failed,
      body.remaining,
      body.cap,
    ].every(isCount) ||
    !Array.isArray(body.notApplied)
  )
    throw new ApiError("Unexpected answer from the server", 200);
  return {
    outcome: body.outcome as FilterApplyResultWire["outcome"],
    folderId: body.folderId,
    folderName: body.folderName,
    total: body.total as number,
    scanned: body.scanned as number,
    matched: body.matched as number,
    changed: body.changed as number,
    failed: body.failed as number,
    remaining: body.remaining as number,
    partlyChanged: isCount(body.partlyChanged) ? body.partlyChanged : 0,
    cap: body.cap as number,
    notApplied: body.notApplied.filter(
      (n): n is FilterApplyResultWire["notApplied"][number] =>
        n === "forward_to" || n === "copy_to",
    ),
    header: str(body.header) ?? null,
    missingFolder: str(body.missingFolder) ?? null,
  };
}

const FILTER_OUTCOMES: readonly FiltersSaveResultWire["outcome"][] = [
  "saved",
  "changed_elsewhere",
  "read_only",
  "missing_extensions",
  "not_accepted",
  "no_space",
  "name_taken",
  "unavailable",
  "sign_in_refused",
];

/** `403 forbidden` on the filters: a recovery or single sign-on session cannot open mail. */
export const FILTERS_FORBIDDEN =
  "This sign-in cannot open your mail, so it cannot read or change your filters either.";

/** A failed filters reply as an `ApiError` whose message can be shown as it is. */
function filtersFailure(reply: Reply, what: string, texts: MailTexts, saving: boolean): ApiError {
  const code = errorCode(reply.body);
  // WeMailIt's own wording for the filter service's trouble (never the server's text).
  if ((reply.status === 502 || reply.status === 504) && code === "filter_service_failed") {
    const message = errorMessage(reply.body);
    return new ApiError(
      message || "The filter service of the mail server could not be used. Try again later.",
      reply.status,
      code,
    );
  }
  if (reply.status === 403 && code === "forbidden")
    return new ApiError(FILTERS_FORBIDDEN, 403, code);
  if (reply.status === 403 && code === "csrf_rejected")
    return new ApiError(
      "The server refused the request. Reload the page and try again.",
      403,
      code,
    );
  if (reply.status === 404) return new ApiError("This account is no longer available.", 404, code);
  if (reply.status === 429 && code === "mail_busy")
    return new ApiError(
      saving
        ? "These rules are being saved already. Wait a moment and try again."
        : "The mail server is busy with these filters. Try again in a moment.",
      429,
      code,
    );
  if (reply.status === 429)
    return new ApiError("Too many filter requests. Wait a moment and try again.", 429, code);
  return mailFailure(reply, what, texts);
}

const FILTERS_STATUSES = ["ready", "unavailable", "sign_in_refused"];

/** A `FiltersView`, checked on its shape; throws on anything else. */
function filtersOf(body: unknown): FiltersWire {
  if (
    !isObject(body) ||
    typeof body.accountId !== "string" ||
    typeof body.host !== "string" ||
    !FILTERS_STATUSES.includes(body.status as string) ||
    typeof body.editable !== "boolean" ||
    objects(body.rules) === null ||
    objects(body.scripts) === null ||
    typeof body.attachments !== "boolean" ||
    !isObject(body.limits)
  )
    throw new ApiError("Unexpected filters from the server", 200);
  const rules = body.rules as unknown[];
  // Show Sieve Code is text: anything that is not a string is shown as nothing.
  const code = Array.isArray(body.code) ? body.code : [];
  return {
    ...(body as unknown as FiltersWire),
    port: typeof body.port === "number" ? body.port : 4190,
    customServer: body.customServer === true,
    code: rules.map((_, i) => (typeof code[i] === "string" ? code[i] : "")),
  };
}

/** `403 forbidden` on the vacation reply: a recovery or single sign-on session. */
export const VACATION_FORBIDDEN =
  "This sign-in cannot open your mail, so it cannot read or change your vacation reply either.";

/** A failed vacation reply as an `ApiError` whose message can be shown as it is. */
function vacationFailure(reply: Reply, what: string, texts: MailTexts, saving: boolean): ApiError {
  const code = errorCode(reply.body);
  if (reply.status === 403 && code === "forbidden")
    return new ApiError(VACATION_FORBIDDEN, 403, code);
  if (reply.status === 429 && code === "mail_busy")
    return new ApiError(
      saving
        ? "The vacation reply or the filters are being saved already. Wait a moment and try again."
        : "The mail server is busy with this account's filters. Try again in a moment.",
      429,
      code,
    );
  if (reply.status === 429 && code === "rate_limited")
    return new ApiError(
      "Too many vacation reply and filter requests. Wait a moment and try again.",
      429,
      code,
    );
  return filtersFailure(reply, what, texts, saving);
}

/** A `VacationReplyView`, checked on its shape; null when it is not one. */
function vacationReplyOf(body: unknown): VacationReplyWire | null {
  if (
    !isObject(body) ||
    typeof body.enabled !== "boolean" ||
    typeof body.subject !== "string" ||
    typeof body.message !== "string" ||
    typeof body.days !== "number" ||
    !Array.isArray(body.addresses)
  )
    return null;
  return {
    enabled: body.enabled,
    startDate: str(body.startDate) ?? null,
    endDate: str(body.endDate) ?? null,
    timeZone: str(body.timeZone) ?? null,
    timeZoneKnown: body.timeZoneKnown !== false,
    subject: body.subject,
    message: body.message,
    days: body.days,
    addresses: body.addresses.filter((a): a is string => typeof a === "string"),
  };
}

/** A `VacationView`, checked on its shape; throws on anything else. */
function vacationOf(body: unknown): VacationWire {
  if (
    !isObject(body) ||
    typeof body.accountId !== "string" ||
    typeof body.host !== "string" ||
    !FILTERS_STATUSES.includes(body.status as string) ||
    typeof body.editable !== "boolean" ||
    typeof body.supported !== "boolean" ||
    typeof body.dates !== "boolean" ||
    typeof body.mainAddress !== "string" ||
    !Array.isArray(body.addresses) ||
    !isObject(body.limits)
  )
    throw new ApiError("Unexpected vacation reply from the server", 200);
  const vacation =
    body.vacation === null || body.vacation === undefined ? null : vacationReplyOf(body.vacation);
  if (body.vacation !== null && body.vacation !== undefined && vacation === null)
    throw new ApiError("Unexpected vacation reply from the server", 200);
  const found = isObject(body.found) ? (body.found as unknown as ForeignVacationWire) : null;
  return {
    ...(body as unknown as VacationWire),
    port: typeof body.port === "number" ? body.port : 4190,
    customServer: body.customServer === true,
    vacation,
    // Show Sieve Code is text: anything that is not a string is shown as nothing.
    code: typeof body.code === "string" ? body.code : null,
    madeElsewhere: isObject(body.madeElsewhere)
      ? (body.madeElsewhere as unknown as MadeElsewhereWire)
      : null,
    found: found && {
      ...found,
      addresses: Array.isArray(found.addresses)
        ? found.addresses.filter((a): a is string => typeof a === "string")
        : [],
    },
    addresses: body.addresses.filter((a): a is string => typeof a === "string"),
  };
}

/** `403 partial_mail_access`: the choice applies to every account; this sign-in opens some. */
export const PARTIAL_MAIL_ACCESS =
  "This sign-in opens only some of your mail accounts, so it cannot change how often all of them sync. Sign in with your WeMailIt password to change it.";

function isSyncProblem(p: Record<string, unknown>): boolean {
  return (
    typeof p.accountId === "string" &&
    (p.problem === "not_synced" || p.problem === "password_refused") &&
    (p.nextTryAt === null || (typeof p.nextTryAt === "number" && Number.isFinite(p.nextTryAt)))
  );
}

const SYNC_CHOICES: readonly SyncChoice[] = ["every5", "every15", "every30", "manual"];

function isSyncChoice(v: unknown): v is SyncChoice {
  return typeof v === "string" && (SYNC_CHOICES as readonly string[]).includes(v);
}

/** A `SyncSettingsView`, checked; throws on anything else. */
function syncSettingsOf(body: unknown): SyncSettingsWire {
  const choices = objects(isObject(body) ? body.choices : null);
  if (
    !isObject(body) ||
    !isSyncChoice(body.choice) ||
    !choices ||
    !choices.every(
      (c) => isSyncChoice(c.choice) && (c.minutes === null || typeof c.minutes === "number"),
    ) ||
    !(body.serverMinutes === null || typeof body.serverMinutes === "number")
  )
    throw new ApiError("Unexpected sync settings from the server", 200);
  return body as unknown as SyncSettingsWire;
}

// ---------------------------------------------------------------- passkeys

/** `RequestOptions`, checked; null for anything else. */
function requestOptionsOf(body: unknown): RequestOptionsJSON | null {
  if (
    !isObject(body) ||
    typeof body.challenge !== "string" ||
    typeof body.rpId !== "string" ||
    typeof body.timeout !== "number" ||
    typeof body.userVerification !== "string" ||
    objects(body.allowCredentials) === null
  )
    return null;
  return body as unknown as RequestOptionsJSON;
}

/** `CreationOptions`, checked; null for anything else. */
function creationOptionsOf(body: unknown): CreationOptionsJSON | null {
  if (
    !isObject(body) ||
    typeof body.challenge !== "string" ||
    !isObject(body.rp) ||
    !isObject(body.user) ||
    typeof body.user.id !== "string" ||
    !isObject(body.authenticatorSelection) ||
    objects(body.pubKeyCredParams) === null ||
    objects(body.excludeCredentials) === null
  )
    return null;
  return body as unknown as CreationOptionsJSON;
}

const KEY_STATES = ["usable", "paused", "old_address", "removed"] as const;

/** `KeyView`, checked; null for anything else. */
function keyViewOf(value: unknown): PasskeyView | null {
  if (
    !isObject(value) ||
    typeof value.id !== "string" ||
    typeof value.name !== "string" ||
    (value.label !== "passkey" && value.label !== "security_key") ||
    (value.use !== "sign_in" && value.use !== "second_step") ||
    typeof value.synced !== "boolean" ||
    typeof value.createdAt !== "number" ||
    !(value.lastUsedAt === null || typeof value.lastUsedAt === "number") ||
    !KEY_STATES.some((s) => s === value.state)
  )
    return null;
  return value as unknown as PasskeyView;
}

function keyListOf(value: unknown): PasskeyView[] | null {
  const list = objects(value);
  if (!list) return null;
  const keys = list.map(keyViewOf);
  return keys.every((k): k is PasskeyView => k !== null) ? keys : null;
}

function passkeyAdminOf(body: unknown): PasskeyAdmin {
  if (
    !isObject(body) ||
    typeof body.available !== "boolean" ||
    typeof body.signIn !== "boolean" ||
    typeof body.secondStep !== "boolean" ||
    typeof body.keysOnlyPeople !== "number"
  )
    throw new ApiError("Unexpected passkey settings from the server", 200);
  return body as unknown as PasskeyAdmin;
}

/**
 * Passkeys and security keys (passkeyTypes.ts). Every `…/begin` answer also sets the
 * `__Host-wemailit_webauthn` challenge cookie, which the browser sends back with the
 * matching `…/finish`. The options and answers are passed through and never kept.
 */
class HttpPasskeysClient implements PasskeysClient {
  private readonly http: Transport;

  constructor(http: Transport) {
    this.http = http;
  }

  private code(reply: Reply): string | undefined {
    return errorCode(reply.body);
  }

  private throttled(reply: Reply): { kind: "throttled"; retryAfterSeconds: number } | null {
    return reply.status === 429
      ? { kind: "throttled", retryAfterSeconds: retryAfter(reply) }
      : null;
  }

  private unavailable(reply: Reply): boolean {
    return reply.status === 409 && this.code(reply) === "passkeys_unavailable";
  }

  private challengeExpired(reply: Reply): boolean {
    return reply.status === 409 && this.code(reply) === "challenge_expired";
  }

  /** The pending sign-in's stage problems: `409 wrong_step`, `401` (it ended). */
  private stage(reply: Reply): { kind: "wrongStep" } | { kind: "expired" } | null {
    if (reply.status === 401) {
      this.http.forget("pending");
      return { kind: "expired" };
    }
    if (reply.status === 409 && this.code(reply) === "wrong_step") return { kind: "wrongStep" };
    return null;
  }

  /** POST /auth/passkey/begin {} → 200 `RequestOptions`; 409 `passkeys_unavailable`; 429. */
  async signInBegin(): Promise<SignInBegin> {
    const reply = await this.http.request("POST", "/auth/passkey/begin", "none", {});
    const options = reply.status === 200 ? requestOptionsOf(reply.body) : null;
    if (options) return { kind: "ok", options };
    if (this.unavailable(reply)) return { kind: "unavailable" };
    const busy = this.throttled(reply);
    if (busy) return busy;
    throw unexpected(reply, "Starting a passkey sign-in");
  }

  /**
   * POST /auth/passkey/finish { credential } → 200 `SessionResponse`, 202
   * `PendingSignInResponse` (stage `codes`); 401 the uniform refusal; 409
   * `challenge_expired` / `passkeys_unavailable`; 429.
   */
  async signInFinish(credential: AssertionJSON): Promise<PasskeySignInResult> {
    const reply = await this.http.request("POST", "/auth/passkey/finish", "none", { credential });
    const signedIn = this.http.signedIn(reply);
    if (signedIn) return signedIn;
    if (reply.status === 401) return { kind: "refused" };
    if (this.challengeExpired(reply)) return { kind: "challengeExpired" };
    if (this.unavailable(reply)) return { kind: "unavailable" };
    const busy = this.throttled(reply);
    if (busy) return busy;
    throw unexpected(reply, "Signing in with a passkey");
  }

  /** POST /auth/two-step/security-key/begin {} → 200 `RequestOptions` (stage `code`). */
  async secondStepBegin(): Promise<KeyStepBegin> {
    const reply = await this.http.request(
      "POST",
      "/auth/two-step/security-key/begin",
      "pending",
      {},
    );
    const options = reply.status === 200 ? requestOptionsOf(reply.body) : null;
    if (options) return { kind: "ok", options };
    if (this.unavailable(reply)) return { kind: "unavailable" };
    const problem = this.stage(reply) ?? this.throttled(reply);
    if (problem) return problem;
    throw unexpected(reply, "Starting the security key");
  }

  /**
   * POST /auth/two-step/security-key/finish { credential, trustBrowser } → 200 `{ session }`
   * (null: save recovery codes first); 422 `key_refused`; 409; 429; 401.
   */
  async secondStepFinish(credential: AssertionJSON, trustBrowser: boolean): Promise<KeyStepResult> {
    const reply = await this.http.request(
      "POST",
      "/auth/two-step/security-key/finish",
      "pending",
      trustBrowser ? { credential, trustBrowser } : { credential },
    );
    if (reply.status === 200 && isObject(reply.body)) {
      if (reply.body.session === null) return { kind: "ok", user: null };
      const user = parseSession(reply.body.session);
      if (!user) throw unexpected(reply, "Checking the security key");
      this.http.forget("pending");
      this.http.remember("session", reply.body.session);
      return { kind: "ok", user };
    }
    if (reply.status === 422 && this.code(reply) === "key_refused") return { kind: "refused" };
    if (this.challengeExpired(reply)) return { kind: "challengeExpired" };
    if (this.unavailable(reply)) return { kind: "unavailable" };
    const problem = this.stage(reply) ?? this.throttled(reply);
    if (problem) return problem;
    throw unexpected(reply, "Checking the security key");
  }

  /** POST /auth/two-step/setup/security-key/begin { name } → 200 `CreationOptions` (D30). */
  async setUpBegin(name: string): Promise<SetUpKeyBegin> {
    const reply = await this.http.request(
      "POST",
      "/auth/two-step/setup/security-key/begin",
      "pending",
      { name },
    );
    const options = reply.status === 200 ? creationOptionsOf(reply.body) : null;
    if (options) return { kind: "ok", options };
    if (reply.status === 422)
      return { kind: "invalid", message: errorFields(reply.body)[0]?.message ?? "Check the name." };
    if (this.unavailable(reply)) return { kind: "unavailable" };
    const problem = this.stage(reply) ?? this.throttled(reply);
    if (problem) return problem;
    throw unexpected(reply, "Starting the security key");
  }

  /** POST /auth/two-step/setup/security-key/finish { credential } → 204 (stage `codes`). */
  async setUpFinish(credential: RegistrationJSON): Promise<SetUpKeyResult> {
    const reply = await this.http.request(
      "POST",
      "/auth/two-step/setup/security-key/finish",
      "pending",
      { credential },
    );
    if (reply.status === 204) return { kind: "ok" };
    if (reply.status === 422 && this.code(reply) === "key_refused") return { kind: "refused" };
    if (this.challengeExpired(reply)) return { kind: "challengeExpired" };
    if (this.unavailable(reply)) return { kind: "unavailable" };
    const problem = this.stage(reply) ?? this.throttled(reply);
    if (problem) return problem;
    throw unexpected(reply, "Adding the security key");
  }

  /** GET /account/passkeys → 200 `PasskeysResponse`. */
  async list(): Promise<PasskeyList> {
    const reply = await this.http.request("GET", "/account/passkeys", "none");
    if (reply.status !== 200 || !isObject(reply.body))
      throw accountFailure(reply, "Loading your passkeys");
    const keys = keyListOf(reply.body.keys);
    if (!keys || typeof reply.body.maxKeys !== "number")
      throw new ApiError("Unexpected passkeys from the server", 200);
    return { ...(reply.body as unknown as PasskeyList), keys };
  }

  /**
   * POST /account/passkeys/register/begin { name, replaces? } → 200 `CreationOptions` [uses
   * up the proof]; 403 `confirm_required` / `forbidden`; 404; 409; 422 `name`; 429.
   */
  async registerBegin(name: string, replaces?: string): Promise<RegisterBegin> {
    const reply = await this.http.request(
      "POST",
      "/account/passkeys/register/begin",
      "session",
      replaces === undefined ? { name } : { name, replaces },
    );
    const options = reply.status === 200 ? creationOptionsOf(reply.body) : null;
    if (options) return { kind: "ok", options };
    const code = this.code(reply);
    if (reply.status === 403 && code === "confirm_required") return { kind: "confirmRequired" };
    if (reply.status === 403 && code === "forbidden") return { kind: "recoverySession" };
    if (reply.status === 404) return { kind: "notFound" };
    if (this.unavailable(reply)) return { kind: "unavailable" };
    if (reply.status === 409) return { kind: "limit", message: errorMessage(reply.body) };
    if (reply.status === 422)
      return { kind: "invalid", message: errorFields(reply.body)[0]?.message ?? "Check the name." };
    const busy = this.throttled(reply);
    if (busy) return busy;
    throw accountFailure(reply, "Adding a key");
  }

  /** POST /account/passkeys/register/finish { credential } → 200 `{ key, recoveryCodes }`. */
  async registerFinish(credential: RegistrationJSON): Promise<RegisterResult> {
    const reply = await this.http.request("POST", "/account/passkeys/register/finish", "session", {
      credential,
    });
    if (reply.status === 200 && isObject(reply.body)) {
      const key = keyViewOf(reply.body.key);
      const codes = reply.body.recoveryCodes;
      const recoveryCodes = codes === null ? null : stringList(codes);
      if (key && (codes === null || recoveryCodes)) return { kind: "ok", key, recoveryCodes };
      throw new ApiError("Unexpected key from the server", 200);
    }
    if (reply.status === 422 && this.code(reply) === "key_refused") return { kind: "refused" };
    if (this.challengeExpired(reply)) return { kind: "challengeExpired" };
    if (this.unavailable(reply)) return { kind: "unavailable" };
    throw accountFailure(reply, "Adding a key");
  }

  /** PUT /account/passkeys/{id} { name } → 204; 404; 422 `name`; 429. */
  async rename(id: string, name: string): Promise<RenameResult> {
    const reply = await this.http.request(
      "PUT",
      `/account/passkeys/${encodeURIComponent(id)}`,
      "session",
      { name },
    );
    if (reply.status === 204) return { kind: "ok" };
    if (reply.status === 404) return { kind: "notFound" };
    if (reply.status === 422)
      return { kind: "invalid", message: errorFields(reply.body)[0]?.message ?? "Check the name." };
    const busy = this.throttled(reply);
    if (busy) return busy;
    throw accountFailure(reply, "Renaming the key");
  }

  /** POST /account/passkeys/{id}/remove {} → 200 [needs proof]; 404; 409 last second step. */
  async remove(id: string): Promise<RemoveResult> {
    const reply = await this.http.request(
      "POST",
      `/account/passkeys/${encodeURIComponent(id)}/remove`,
      "session",
      {},
    );
    if (
      reply.status === 200 &&
      isObject(reply.body) &&
      typeof reply.body.recoveryCodesLeft === "number" &&
      typeof reply.body.sessionsEnded === "number"
    )
      return {
        kind: "ok",
        recoveryCodesLeft: reply.body.recoveryCodesLeft,
        sessionsEnded: reply.body.sessionsEnded,
      };
    if (reply.status === 403 && this.code(reply) === "confirm_required")
      return { kind: "confirmRequired" };
    if (reply.status === 404) return { kind: "notFound" };
    if (reply.status === 409) return { kind: "lastSecondStep" };
    const busy = this.throttled(reply);
    if (busy) return busy;
    throw accountFailure(reply, "Removing the key");
  }

  /** POST /account/passkeys/password-change-review { remove } | { removeAll } → 200. */
  async passwordReview(remove: string[] | "all"): Promise<ReviewResult> {
    const reply = await this.http.request(
      "POST",
      "/account/passkeys/password-change-review",
      "session",
      remove === "all" ? { removeAll: true } : { remove },
    );
    if (
      reply.status === 200 &&
      isObject(reply.body) &&
      typeof reply.body.kept === "number" &&
      typeof reply.body.removed === "number"
    )
      return { kind: "ok", kept: reply.body.kept, removed: reply.body.removed };
    if (reply.status === 403 && this.code(reply) === "confirm_required")
      return { kind: "confirmRequired" };
    if (reply.status === 404) return { kind: "notFound" };
    if (reply.status === 409) return { kind: "lastSecondStep" };
    throw accountFailure(reply, "Checking your keys");
  }

  /** POST /account/confirm/passkey/begin {} → 200 `RequestOptions`; 409; 429. */
  async confirmBegin(): Promise<KeyConfirmBegin> {
    const reply = await this.http.request("POST", "/account/confirm/passkey/begin", "session", {});
    const options = reply.status === 200 ? requestOptionsOf(reply.body) : null;
    if (options) return { kind: "ok", options };
    if (this.unavailable(reply)) return { kind: "unavailable" };
    const busy = this.throttled(reply);
    if (busy) return busy;
    throw accountFailure(reply, "Confirming it is you");
  }

  /** POST /account/confirm/passkey/finish { credential } → 200 { confirmedUntil }; 422. */
  async confirmFinish(credential: AssertionJSON): Promise<KeyConfirmResult> {
    const reply = await this.http.request("POST", "/account/confirm/passkey/finish", "session", {
      credential,
    });
    if (
      reply.status === 200 &&
      isObject(reply.body) &&
      typeof reply.body.confirmedUntil === "number"
    )
      return { kind: "ok", confirmedUntil: reply.body.confirmedUntil };
    if (reply.status === 422 && this.code(reply) === "key_refused") return { kind: "refused" };
    if (this.challengeExpired(reply)) return { kind: "challengeExpired" };
    if (this.unavailable(reply)) return { kind: "unavailable" };
    const busy = this.throttled(reply);
    if (busy) return busy;
    throw accountFailure(reply, "Confirming it is you");
  }

  /** GET /admin/passkeys → 200 `PasskeyAdminResponse`. */
  async adminSettings(): Promise<PasskeyAdmin> {
    const reply = await this.http.request("GET", "/admin/passkeys", "none");
    if (reply.status !== 200) throw accountFailure(reply, "Loading the passkey settings");
    return passkeyAdminOf(reply.body);
  }

  /** PUT /admin/passkeys → 200 [needs proof]; 422 `acknowledgeKeysOnly`. */
  async saveAdminSettings(input: PasskeySettingsInput): Promise<SavePasskeySettingsResult> {
    const body: PasskeySettingsInput = {
      ...(input.signIn === undefined ? {} : { signIn: input.signIn }),
      ...(input.secondStep === undefined ? {} : { secondStep: input.secondStep }),
      ...(input.acknowledgeKeysOnly === true ? { acknowledgeKeysOnly: true } : {}),
    };
    const reply = await this.http.request("PUT", "/admin/passkeys", "session", body);
    if (reply.status === 200) return { kind: "ok", admin: passkeyAdminOf(reply.body) };
    if (reply.status === 403 && this.code(reply) === "confirm_required")
      return { kind: "confirmRequired" };
    if (reply.status === 422) return { kind: "needsAcknowledge" };
    throw accountFailure(reply, "Saving the passkey settings");
  }

  /** GET /admin/people/{id}/passkeys → 200 `{ keys }` (removed ones too); 404. */
  async personKeys(userId: string): Promise<PasskeyView[] | null> {
    const reply = await this.http.request(
      "GET",
      `/admin/people/${encodeURIComponent(userId)}/passkeys`,
      "none",
    );
    if (reply.status === 404) return null;
    const keys = reply.status === 200 && isObject(reply.body) ? keyListOf(reply.body.keys) : null;
    if (!keys) throw accountFailure(reply, "Loading their passkeys");
    return keys;
  }

  /** POST /admin/people/{id}/passkeys/{key}/remove { reason } → 204 [needs proof]. */
  async removeForPerson(userId: string, keyId: string, reason: string): Promise<AdminRemoveResult> {
    const reply = await this.http.request(
      "POST",
      `/admin/people/${encodeURIComponent(userId)}/passkeys/${encodeURIComponent(keyId)}/remove`,
      "session",
      { reason },
    );
    if (reply.status === 204) return { kind: "ok" };
    if (reply.status === 403 && this.code(reply) === "confirm_required")
      return { kind: "confirmRequired" };
    if (reply.status === 404) return { kind: "notFound" };
    if (reply.status === 422)
      return {
        kind: "invalid",
        message: errorFields(reply.body)[0]?.message ?? "Check the reason.",
      };
    throw accountFailure(reply, "Removing the key");
  }
}

export function createHttpClients(options: HttpOptions = {}): ApiClients {
  const transport = new Transport(options.fetch ?? ((input, init) => fetch(input, init)));
  return {
    setup: new HttpSetupClient(transport, options.origin ?? window.location.origin),
    auth: new HttpAuthClient(
      transport,
      options.navigate ??
        ((url) => {
          window.location.assign(url);
        }),
    ),
    mail: new ReplyMailClient(new HttpMailExchange(transport), {
      htmlUrl: (messageId, withImages, options) =>
        `${API_BASE}/mail/messages/${encodeURIComponent(messageId)}/html${withImages ? "/with-images" : ""}${frameQuery(options)}`,
    }),
    twoStep: new HttpTwoStepClient(transport),
    account: new HttpAccountClient(transport),
    admin: new HttpAdminClient(transport),
    mailcow: new HttpMailcowClient((method, path, csrf, body) =>
      transport.request(method, path, csrf, body),
    ),
    people: new HttpPeopleClient(transport),
    passkeys: new HttpPasskeysClient(transport),
    passwordLinks: new HttpPasswordLinksClient((method, path, csrf, body) =>
      transport.request(method, path, csrf, body),
    ),
  };
}
