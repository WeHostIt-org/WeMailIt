/**
 * What a draft holds and the pure changes to it. Drafts live in memory only (see
 * `ComposeProvider`): nothing here is written to storage.
 */

import type {
  DraftRemovalWire,
  RejectedRecipientWire,
  SavedToSentWire,
  SentCopyStatus,
  SentCopyWire,
} from "../api/types.ts";
import type { Account, Conversation, Message, MessageBody } from "../mail/model.ts";
import { type Recipient, sameAddress } from "./addresses.ts";
import type { Block } from "./editorModel.ts";
import type { DraftPicture } from "./inlinePictures.ts";
import type { AttachedFile } from "./limits.ts";
import { defaultRecipients, replySubject, type ReplyMode, targetMessage } from "./replyDefaults.ts";
import type { ComposerSignature } from "./signatureModel.ts";

export type DraftKey = string;
export const NEW_DRAFT: DraftKey = "new";
export const replyKey = (conversationId: string): DraftKey => `reply:${conversationId}`;

export type Field = "to" | "cc" | "bcc";

/** What the composer shows above the fields after a press of Send that did not send. */
export type Banner =
  | { kind: "tooLarge" }
  | { kind: "signIn" }
  | { kind: "unavailable" }
  | { kind: "throttled"; seconds: number }
  | { kind: "busy" }
  | { kind: "refused"; recipients: { address: string; code: string; reason: string }[] }
  | { kind: "invalid"; messages: string[] }
  | { kind: "failed"; message: string }
  /** It may have been sent: `server` the server said so, `network` no answer came. */
  | { kind: "maybe"; cause: "server" | "network" };

/** The reply's context, worked out once the conversation's messages are known. */
export interface ReplyContext {
  messages: Message[];
  target: Message;
  /** The original's subject (for the forward header). */
  subject: string;
  /** The original's body for the quote; null while it loads. */
  body: MessageBody | null;
  bodyError: string | null;
}

export interface Draft {
  key: DraftKey;
  /**
   * This draft's own id for the life of the tab. The key names a composer slot (New
   * Message, a conversation's reply) that another draft can take over; a save's answer
   * applies only to the draft that sent it (`draftSaver.ts`).
   */
  uid: string;
  /**
   * Closed with Save Draft while offline: kept on this device, not shown, and saved to
   * Drafts (then closed) once the connection is back.
   */
  parked?: boolean;
  kind: "new" | "reply";
  /** Reply drafts: the conversation they belong to. */
  conversation: Conversation | null;
  mode: ReplyMode;
  context: ReplyContext | null;
  /**
   * Reply drafts: why there is no context (the conversation could not be loaded, or it
   * has no message to reply to). Send is then not held for the quote.
   */
  contextError: string | null;
  accountId: string;
  to: Recipient[];
  cc: Recipient[];
  bcc: Recipient[];
  showCc: boolean;
  showBcc: boolean;
  subject: string;
  format: "rich" | "plain";
  body: Block[];
  /**
   * The signature under the text (signatureModel.ts): held apart from the text, sent and
   * saved with it in its marked wrapper (D7, D10). Absent or null: none.
   */
  signature?: ComposerSignature | null;
  /** Put "-- " above the signature in plain text (Settings → Signatures, D7). */
  dashLine?: boolean;
  /**
   * The pictures put in the text, by Content-ID (decisions 7 to 18). Their places and
   * descriptions are in `body`; a picture no longer in the text is not saved or sent.
   */
  pictures: DraftPicture[];
  files: AttachedFile[];
  /**
   * Forward drafts: the original's attachments (by id) the person unticked. Every other one
   * goes along; the server takes it from the original, nothing is uploaded again.
   */
  forwardLeftOut: string[];
  /**
   * Forward drafts: pictures of the original's text under 50 KB (logos, signatures) start
   * unticked (decision 17); these are the ones the person ticked.
   */
  forwardPicked: string[];
  status: "editing" | "sending" | "maybe";
  banner: Banner | null;
  /** Field errors from the server (`to[0].address` …) shown on the rows. */
  serverErrors: Partial<Record<Field, string>>;
  /** When the draft last changed (shown by the draft indicator). */
  editedAt: Date | null;
  /** Bytes being handed over while sending (for the banner). */
  sendingBytes: number;
  /**
   * A question the composer is asking (Send Without A Subject?, Discard?, Insert Link,
   * Save This Draft? on close).
   */
  question?: "subject" | "attach" | "discard" | "link" | "close" | "closeFailed" | null;
  /** A draft opened from the Drafts folder (Edit Draft); null for one started here. */
  opened: OpenedFrom | null;
  /** Where the draft is saved on the server (drafts round one). */
  server: DraftServer;
  /**
   * Keep My Copy or Use The Other Copy is running (drafts round two): nothing is saved and
   * the composer cannot be changed until it is done, so the copies chosen between stay
   * the ones compared.
   */
  choosing?: boolean;
}

/** A draft opened from the Drafts folder. */
export interface OpenedFrom {
  /** The saved copy it was opened from. */
  messageId: string;
  /** The original it replies to or forwards; `messageId` null when not in this account. */
  link: { kind: "reply" | "forward"; messageId: string | null } | null;
  /** false: an encrypted or signed draft WeMailIt cannot rebuild; shown read-only. */
  editable: boolean;
}

/**
 * A file of the saved copy on the server, by its `index` there. `local`: one of the
 * draft's own files (`localId`), uploaded by an earlier save; `remote`: a file of a
 * draft opened from Drafts, kept on the server only; `forward`: one of the original's
 * files copied in by a forward's first save (`forwardId`: the original's attachment id).
 */
export interface SavedFile {
  index: number;
  name: string;
  size: number;
  contentType: string;
  origin: "local" | "remote" | "forward";
  localId?: string;
  forwardId?: string;
  /**
   * A `remote` file the composer still lists that no saved copy holds any more (the copy
   * was sent or removed elsewhere, or the server could not keep it). Nothing is saved or
   * sent until the person attaches it again or removes it.
   */
  lost?: boolean;
}

/**
 * The indicator's state: `idle` nothing saved yet, `saved` in Drafts, `failed` Could
 * Not Save, `full` the mailbox is full, `local` kept on this device only (no Drafts
 * folder, offline, or a client that cannot save drafts).
 */
export type SaveState = "idle" | "saved" | "failed" | "full" | "local";

export interface DraftServer {
  /** The draft's id from the last save. */
  draftId: string | null;
  /** The saved copy the next save replaces (and a send names). */
  savedCopyId: string | null;
  /** The Drafts folder it was saved in. */
  folderId: string | null;
  /** When the server confirmed the last save. */
  savedAt: Date | null;
  /** `editedAt` (ms) of the version the last save carried; null: never saved. */
  savedEdit: number | null;
  /** The saved copy's files. */
  files: SavedFile[];
  /**
   * The pictures in the saved copy's text, by Content-ID and their `index` there: the next
   * save (and the send) keeps them from the copy (`keptPictures`), so each picture is
   * uploaded once.
   */
  pictures: { id: string; index: number }[];
  /** A forward's original files were copied into the saved draft. */
  forwardCopied: boolean;
  /** Every copy this composer saved or opened (to tell a draft already open). */
  copies: string[];
  state: SaveState;
  /** A save is running and has taken longer than half a second ("Saving…"). */
  slow: boolean;
  /** Why the last save failed, for the details. */
  reason: string | null;
  /** When the last save failed. */
  failedAt: Date | null;
  /** Something the last save found (round one keeps both copies and says so). */
  note: "newer" | "removed" | null;
  /** With `note: "newer"`: the other copy, kept in Drafts (Open The Other Copy), when known. */
  otherCopyId: string | null;
  /**
   * A save the person asked for was told to wait (`429`, the real seconds): it is saved
   * then, by itself. null: no such wait.
   */
  waitSeconds: number | null;
  /** The account has no Drafts folder (`409`): ask to create or choose one. */
  folderMissing: boolean;
  /** Save Draft from the close question: close once this save worked. */
  closing: boolean;
  /** What screen readers are told; `n` changes so the same words are said again. */
  announce: { text: string; n: number } | null;
  /** The saved link was not found: saved and sent without it. */
  linkDropped: boolean;
  /** The draft is over 5 MB (saved at most every 2 minutes). */
  big: boolean;
}

export const NO_SERVER: DraftServer = {
  draftId: null,
  savedCopyId: null,
  folderId: null,
  savedAt: null,
  savedEdit: null,
  files: [],
  pictures: [],
  forwardCopied: false,
  copies: [],
  state: "idle",
  slow: false,
  reason: null,
  failedAt: null,
  note: null,
  otherCopyId: null,
  waitSeconds: null,
  folderMissing: false,
  closing: false,
  announce: null,
  linkDropped: false,
  big: false,
};

/** Changes since the last save to Drafts (or never saved). */
export function unsaved(draft: Draft): boolean {
  const edited = draft.editedAt?.getTime() ?? null;
  if (edited === null) return draft.server.savedEdit === null && draft.opened === null;
  return draft.server.savedEdit === null || edited > draft.server.savedEdit;
}

let uidSeq = 0;
/** A new draft's own id (see `Draft.uid`). */
export function newDraftUid(): string {
  uidSeq += 1;
  return `d${String(uidSeq)}`;
}

/** Files the composer lists that cannot go with the next save or send (see `SavedFile.lost`). */
export function lostFiles(draft: Draft): SavedFile[] {
  return draft.server.files.filter((f) => f.origin === "remote" && f.lost === true);
}

export function emptyDraft(key: DraftKey, accountId: string): Draft {
  return {
    key,
    uid: newDraftUid(),
    kind: key === NEW_DRAFT ? "new" : "reply",
    conversation: null,
    mode: "reply",
    context: null,
    contextError: null,
    accountId,
    to: [],
    cc: [],
    bcc: [],
    showCc: false,
    showBcc: false,
    subject: "",
    format: "rich",
    body: [],
    pictures: [],
    files: [],
    forwardLeftOut: [],
    forwardPicked: [],
    status: "editing",
    banner: null,
    serverErrors: {},
    editedAt: null,
    sendingBytes: 0,
    opened: null,
    server: NO_SERVER,
  };
}

export function replyDraft(
  conversation: Conversation,
  mode: ReplyMode,
  accounts: Account[],
): Draft {
  const account = accounts.find((a) => a.id === conversation.accountId) ?? accounts[0];
  return {
    ...emptyDraft(replyKey(conversation.id), account?.id ?? ""),
    conversation,
    mode,
    subject: replySubject(mode, conversation.subject),
  };
}

/** Recipients, subject and quote for a mode, keeping what the person wrote. */
export function withMode(draft: Draft, mode: ReplyMode, mine: (address: string) => boolean): Draft {
  const subjectSource = draft.context?.subject ?? draft.conversation?.subject ?? "";
  const next: Draft = { ...draft, mode, subject: replySubject(mode, subjectSource), banner: null };
  if (!draft.context) return next;
  const { to, cc } = defaultRecipients(mode, draft.context.target, mine);
  return { ...next, to, cc, bcc: [], showCc: cc.length > 0, showBcc: false, serverErrors: {} };
}

/**
 * Settles a reply's context once its conversation has loaded or failed: the context
 * from the messages, or why there is none.
 */
export function withConversation(
  draft: Draft,
  loaded: { messages: Message[] } | { error: string },
  mine: (address: string) => boolean,
): Draft {
  if (draft.kind !== "reply" || draft.context || draft.contextError !== null) return draft;
  if ("error" in loaded) return { ...draft, contextError: loaded.error };
  const next = withMessages(draft, loaded.messages, mine);
  return next.context ? next : { ...draft, contextError: "The conversation has no messages." };
}

/** Fills in a reply's context once its conversation's messages are loaded. */
export function withMessages(
  draft: Draft,
  messages: Message[],
  mine: (address: string) => boolean,
): Draft {
  const target = targetMessage(messages, mine);
  if (!target) return draft;
  const subject = draft.conversation?.subject ?? "";
  const context: ReplyContext = { messages, target, subject, body: null, bodyError: null };
  return withMode({ ...draft, context }, draft.mode, mine);
}

export function hasContent(draft: Draft): boolean {
  const bodyText = draft.body.some((b) =>
    b.kind === "paragraph" ? b.content.some((i) => i.text.trim() !== "") : true,
  );
  return (
    draft.to.length + draft.cc.length + draft.bcc.length > 0 ||
    (draft.kind === "new" && draft.subject.trim() !== "") ||
    bodyText ||
    draft.files.length > 0 ||
    draft.server.files.some((f) => f.origin === "remote")
  );
}

export function recipientCount(draft: Draft): number {
  return draft.to.length + draft.cc.length + draft.bcc.length;
}

export const isMine = (accounts: Account[]) => (address: string) =>
  accounts.some((a) => sameAddress(a.address, address));

/**
 * What became of the saved draft a message was sent from (drafts.html, view 7): `removed`
 * it left Drafts; `kept_here` the copy in Sent failed, so it stays as the person's copy;
 * `removing` it leaves Drafts at the next sync; `not_removed` nothing is removed (another save
 * replaced it meanwhile, or another program's draft could not be moved to Trash).
 */
export type DraftRemoval = DraftRemovalWire;

/**
 * What became of a draft after Save To Sent, as a sentence. Only `removing` is tried
 * again by itself; `not_removed` (the draft changed somewhere else meanwhile, so it is not
 * removed) stays until the person discards it.
 */
export function savedToSentText(draft: SavedToSentWire["draft"]): string {
  switch (draft) {
    case "removed":
      return "Its draft was removed from Drafts.";
    case "removing":
      return "Its draft could not be removed from Drafts yet; WeMailIt tries again at the next sync.";
    case "not_removed":
      return "Its draft stays in Drafts because it was changed somewhere else meanwhile. Discard it when you no longer need it.";
  }
}

/** The send answer's `draftRemoval`; null without a saved draft or while not known. */
export function draftRemovalOf(copy: SentCopyWire | null | undefined): DraftRemoval | null {
  return copy?.draftRemoval ?? null;
}

/** The result of a send that went out, shown in the reading pane. */
export type Notice =
  | {
      kind: "sent";
      reply: boolean;
      accepted: number;
      copy: SentCopyStatus;
      accountId: string;
      /** The send's key, to ask for a pending Sent copy again. */
      idempotencyKey: string;
      /** The saved draft it was sent from; null when it named none. */
      draftRemoval?: DraftRemoval | null;
    }
  | {
      kind: "partial";
      subject: string;
      accepted: string[];
      rejected: RejectedRecipientWire[];
      recipients: Recipient[];
      copy: SentCopyStatus;
      accountId: string;
      idempotencyKey: string;
      draftRemoval?: DraftRemoval | null;
    };

/** The composer's heading (and the pop-out window's title). */
export function composerTitle(draft: Draft): string {
  // An opened draft is named by its subject (drafts.html, view 2).
  if (draft.opened) return draft.subject.trim() || "New Message";
  if (draft.kind === "new") return "New Message";
  if (draft.mode === "forward") return "Forward Message";
  if (draft.mode === "replyAll") return "Reply To All";
  const to = draft.to[0];
  return to ? `Reply To ${to.name ?? to.address}` : "Reply";
}
