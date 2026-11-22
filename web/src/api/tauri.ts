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
 * - There is no HTML frame yet (`htmlUrl` is null: the text is shown) and attachments
 *   cannot be saved yet.
 * - A refused password is not fixed by signing in again (`DESKTOP_MAIL_TEXTS`).
 */

import { ReplyMailClient, type MailExchange, type MailTexts, type Reply } from "./http.ts";
import {
  ApiError,
  type FlagsRequestWire,
  type MoveRequestWire,
  type SearchParamsWire,
  type SendRequestWire,
} from "./types.ts";
import { TauriAccountsClient, type DesktopAccountsClient } from "./tauriAccounts.ts";

/** Calls one command; resolves with its result, rejects with its error. */
export type Invoke = (command: string, args: Record<string, unknown>) => Promise<unknown>;

/** Wire: `startup_status`. `message` is a fixed text that can be shown as it is. */
export type StartupStatusWire =
  | { status: "ok"; dataDir: string }
  | { status: "error"; kind: string; message: string; dataDir: string | null };

export const DESKTOP_MAIL_TEXTS: MailTexts = {
  authenticationFailed:
    "The mail server no longer accepts the password saved on this computer for this account.",
  sendAuthenticationFailed:
    "The mail server no longer accepts the password saved on this computer for this account. Nothing was sent.",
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

  search(request: SearchParamsWire): Promise<Reply> {
    return this.call("mail_search", () => ({
      request: {
        q: request.q,
        offset: request.offset,
        limit: request.limit,
        ...(request.accountId === undefined ? {} : { accountId: id(request.accountId) }),
        ...(request.folderId === undefined ? {} : { folderId: id(request.folderId) }),
      },
    }));
  }

  conversation(conversationId: string): Promise<Reply> {
    return this.call("mail_conversation", () => ({ conversationId: id(conversationId) }));
  }

  body(messageId: string): Promise<Reply> {
    return this.call("mail_body", () => ({ messageId: id(messageId) }));
  }

  /** Not offered by the desktop app yet. */
  attachment(): Promise<Reply & { file: Blob | null }> {
    return Promise.resolve({
      ...reply(501, {
        code: "not_available_yet",
        message: "Attachments cannot be saved in the desktop app yet.",
      }),
      file: null,
    });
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
        },
      }),
      true,
    );
  }

  sentCopy(accountId: string, idempotencyKey: string): Promise<Reply> {
    return this.call("mail_sent_copy", () => ({ accountId: id(accountId), idempotencyKey }));
  }

  syncAccount(accountId: string): Promise<Reply> {
    return this.call("mail_sync_account", () => ({ accountId: id(accountId) }));
  }
}

function linkId(value: string): number {
  try {
    return id(value);
  } catch {
    return 0;
  }
}

/** The mail client of the desktop app (see the module docs). */
export class TauriMailClient extends ReplyMailClient {
  constructor(invoke: Invoke = tauriInvoke) {
    super(new TauriMailExchange(invoke), { htmlUrl: () => null, texts: DESKTOP_MAIL_TEXTS });
  }

  override attachment(): Promise<Blob> {
    return Promise.reject(
      new ApiError("Attachments cannot be saved in the desktop app yet.", 501, "not_available_yet"),
    );
  }
}

/** The desktop app's engine: whether it started, its mail and its accounts. */
export interface DesktopHost {
  /** Never throws: an engine that cannot be asked is an error status. */
  startupStatus(): Promise<StartupStatusWire>;
  mail: TauriMailClient;
  /** Adding, changing and removing accounts (`tauriAccounts.ts`). */
  accounts: DesktopAccountsClient;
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
  };
}
