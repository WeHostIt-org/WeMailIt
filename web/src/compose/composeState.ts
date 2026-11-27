/**
 * What a draft holds and the pure changes to it. Drafts live in memory only (see
 * `ComposeProvider`): nothing here is written to storage.
 */

import type { RejectedRecipientWire, SentCopyStatus } from "../api/types.ts";
import type { Account, Conversation, Message, MessageBody } from "../mail/model.ts";
import { type Recipient, sameAddress } from "./addresses.ts";
import type { Block } from "./editorModel.ts";
import type { AttachedFile } from "./limits.ts";
import { defaultRecipients, replySubject, type ReplyMode, targetMessage } from "./replyDefaults.ts";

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
  files: AttachedFile[];
  /**
   * Forward drafts: the original's attachments (by id) the person unticked. Every other one
   * goes along; the server takes it from the original, nothing is uploaded again.
   */
  forwardLeftOut: string[];
  status: "editing" | "sending" | "maybe";
  banner: Banner | null;
  /** Field errors from the server (`to[0].address` …) shown on the rows. */
  serverErrors: Partial<Record<Field, string>>;
  /** When the draft last changed (shown by the draft indicator). */
  editedAt: Date | null;
  /** Bytes being handed over while sending (for the banner). */
  sendingBytes: number;
  /** A question the composer is asking (Send Without A Subject?, Discard?, Insert Link). */
  question?: "subject" | "attach" | "discard" | "link" | null;
}

export function emptyDraft(key: DraftKey, accountId: string): Draft {
  return {
    key,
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
    files: [],
    forwardLeftOut: [],
    status: "editing",
    banner: null,
    serverErrors: {},
    editedAt: null,
    sendingBytes: 0,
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
    draft.files.length > 0
  );
}

export function recipientCount(draft: Draft): number {
  return draft.to.length + draft.cc.length + draft.bcc.length;
}

export const isMine = (accounts: Account[]) => (address: string) =>
  accounts.some((a) => sameAddress(a.address, address));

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
    };

/** The composer's heading (and the pop-out window's title). */
export function composerTitle(draft: Draft): string {
  if (draft.kind === "new") return "New Message";
  if (draft.mode === "forward") return "Forward Message";
  if (draft.mode === "replyAll") return "Reply To All";
  const to = draft.to[0];
  return to ? `Reply To ${to.name ?? to.address}` : "Reply";
}
