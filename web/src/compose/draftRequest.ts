/**
 * The request that saves a draft to the server (`SaveDraftRequest`), and how the saved
 * copy's files map back to the composer's. Never logs anything: a draft holds whatever a
 * person typed.
 */

import type {
  AttachmentInputWire,
  MailAttachmentWire,
  MailFolderWire,
  OpenedDraftWire,
  SaveDraftRequestWire,
  SentDraftWire,
} from "../api/types.ts";
import type { Account } from "../mail/model.ts";
import { safeFileName } from "../mail/saveFile.ts";
import { isCompleteAddress, type Recipient } from "./addresses.ts";
import {
  type Draft,
  type DraftKey,
  emptyDraft,
  NO_SERVER,
  type SavedFile,
} from "./composeState.ts";
import {
  type Block,
  blocksFromHtml,
  blocksFromText,
  normaliseText,
  toHtml,
  toText,
} from "./editorModel.ts";
import { base64Of, contentTypeOf, fileNameOf, utf8Bytes } from "./limits.ts";
import { quoteBlocks } from "./replyDefaults.ts";

/** The mail server's name as the person knows it (the part of the address after @). */
export function hostOf(account: Account | undefined): string {
  const at = account?.address.lastIndexOf("@") ?? -1;
  return account && at >= 0 ? account.address.slice(at + 1) : "the mail server";
}

/** A kept file as the answer lists it (its place is counted again). */
function withoutIndex(file: SavedFile): Omit<SavedFile, "index"> {
  const copy: Partial<SavedFile> = { ...file };
  delete copy.index;
  return copy as Omit<SavedFile, "index">;
}

/** The message as sent (and saved): the body plus, for replies and forwards, the quote. */
export function messageBlocks(draft: Draft, now: Date): Block[] {
  const ctx = draft.context;
  if (draft.kind !== "reply" || !ctx?.body) return draft.body;
  return [...draft.body, ...quoteBlocks(draft.mode, ctx.target, ctx.subject, ctx.body, now)];
}

/** The subject as it goes on the wire: one line, trimmed. */
export function wireSubject(subject: string): string {
  return normaliseText(subject)
    .replace(/[\n\t]+/g, " ")
    .trim();
}

export const wireAddress = (r: Recipient) =>
  r.name ? { name: r.name, address: r.address } : { address: r.address };

/** The original a draft replies to or forwards, as the request's `link`. */
export function draftLink(draft: Draft): {
  kind: "reply" | "forward";
  messageId: string;
} | null {
  if (draft.server.linkDropped) return null;
  if (draft.kind === "reply" && draft.context)
    return {
      kind: draft.mode === "forward" ? "forward" : "reply",
      messageId: draft.context.target.id,
    };
  const link = draft.opened?.link;
  return link?.messageId ? { kind: link.kind, messageId: link.messageId } : null;
}

/** The original's attachments a forward sends along (ticked, named by number). */
export function forwardedIds(draft: Draft): string[] {
  if (draft.kind !== "reply" || draft.mode !== "forward") return [];
  return (draft.context?.body?.attachments ?? [])
    .filter((a) => /^\d{1,9}$/.test(a.id) && !draft.forwardLeftOut.includes(a.id))
    .map((a) => a.id);
}

/** The saved files a save (or a send) keeps from the saved copy, in order. */
export function keptFiles(draft: Draft): SavedFile[] {
  if (draft.server.savedCopyId === null) return [];
  const local = new Set(draft.files.map((f) => f.id));
  const forwarded = new Set(forwardedIds(draft));
  return draft.server.files.filter((f) =>
    f.origin === "local"
      ? f.localId !== undefined && local.has(f.localId)
      : f.origin === "forward"
        ? f.forwardId !== undefined && forwarded.has(f.forwardId)
        : f.lost !== true,
  );
}

/**
 * Files the composer lists that only a saved copy can give (a draft opened from Drafts)
 * but that no saved copy can give now: marked lost, or listed while there is no saved
 * copy to take them from. A save or a send would leave them out, so neither is made
 * until the person attaches them again or removes them.
 */
export function missingFiles(draft: Draft): SavedFile[] {
  return draft.server.files.filter(
    (f) => f.origin === "remote" && (f.lost === true || draft.server.savedCopyId === null),
  );
}

/** Thrown by `savePlan` when files the composer lists cannot be carried (`missingFiles`). */
export class FilesMissingError extends Error {
  readonly files: SavedFile[];
  constructor(files: SavedFile[]) {
    super(missingFilesText(files));
    this.name = "FilesMissingError";
    this.files = files;
  }
}

/** "Plan.pdf could not be included …": which files, and what to do. */
export function missingFilesText(files: SavedFile[]): string {
  const names = files.map((f) => f.name);
  const list =
    names.length <= 1
      ? (names[0] ?? "A file")
      : `${names.slice(0, -1).join(", ")} and ${names[names.length - 1] ?? ""}`;
  const many = names.length > 1;
  return `${list} could not be included: ${many ? "they were" : "it was"} only in the saved draft on the server, and WeMailIt cannot take ${many ? "them" : "it"} from there any more. Attach ${many ? "them" : "it"} again, or remove ${many ? "them" : "it"} from this message. Nothing is saved or sent until then.`;
}

/** What one save sends, and what its answer's files will be, in the engine's order. */
export interface SavePlan {
  request: SaveDraftRequestWire;
  /** The saved copy's files: kept, then the original's forwarded along, then uploaded. */
  expect: Omit<SavedFile, "index">[];
  /** Subject, text, HTML and every file: over 5 MB is a large draft. */
  bytes: number;
}

/**
 * The request as sent: a save the person asked for (Ctrl+S, close, Try Again, the page
 * hidden, closing the window) says so, and the server does not hold it back by the
 * large-draft pace. An older server ignores the field.
 */
export function withManual(request: SaveDraftRequestWire, manual: boolean): SaveDraftRequestWire {
  return manual ? { ...request, manual: true } : request;
}

/**
 * A send's `draft`: the saved copy it is sent from, that draft's id from the same save
 * (the server answers a mismatch like a missing draft; null for a draft of another program
 * never saved by WeMailIt) and the files only the copy holds.
 */
export function sentDraft(
  messageId: string,
  draftId: string | null,
  keptAttachments: number[],
): SentDraftWire {
  return { messageId, draftId, keptAttachments };
}

/** Builds the save of `draft` (reads the attached files; rejects when one cannot be read). */
export async function savePlan(
  draft: Draft,
  account: Account | undefined,
  now: Date,
): Promise<SavePlan> {
  const missing = missingFiles(draft);
  if (missing.length > 0) throw new FilesMissingError(missing);
  const blocks = messageBlocks(draft, now);
  const text = normaliseText(toText(blocks));
  const html = draft.format === "rich" ? toHtml(blocks) : null;
  const kept = keptFiles(draft);
  const keptLocal = new Set(kept.flatMap((f) => (f.localId === undefined ? [] : [f.localId])));
  const upload = draft.files.filter((f) => !keptLocal.has(f.id));
  // A forward's original files are copied into the draft once, on its first save.
  const forwarding =
    draft.server.savedCopyId === null || !draft.server.forwardCopied ? forwardedIds(draft) : [];
  const keptForward = new Set(
    kept.flatMap((f) => (f.forwardId === undefined ? [] : [f.forwardId])),
  );
  const forwardNow = forwarding.filter((id) => !keptForward.has(id));
  const original = draft.context?.body?.attachments ?? [];
  const attachments: AttachmentInputWire[] = await Promise.all(
    upload.map(async (f) => ({
      filename: fileNameOf(f.file),
      contentType: contentTypeOf(f.file),
      contentBase64: await base64Of(f.file),
    })),
  );
  const valid = (list: Recipient[]) => list.filter((r) => !r.bad).map(wireAddress);
  const link = draftLink(draft);
  const request: SaveDraftRequestWire = {
    ...(draft.server.draftId === null ? {} : { draftId: draft.server.draftId }),
    ...(draft.server.savedCopyId === null ? {} : { savedCopyId: draft.server.savedCopyId }),
    keptAttachments: kept.map((f) => f.index),
    from: account ? { name: account.name, address: account.address } : null,
    to: valid(draft.to),
    cc: valid(draft.cc),
    bcc: valid(draft.bcc),
    subject: wireSubject(draft.subject),
    text,
    html,
    attachments,
    link,
    ...(link?.kind === "forward" && forwardNow.length > 0
      ? { forwardAttachments: forwardNow.map(Number) }
      : {}),
  };
  const expect: Omit<SavedFile, "index">[] = [
    ...kept.map((f) => withoutIndex(f)),
    ...(request.forwardAttachments ?? []).map((n) => {
      const a = original.find((x) => x.id === String(n));
      return {
        name: safeFileName(a?.fileName ?? "attachment"),
        size: a?.sizeBytes ?? 0,
        contentType: a?.mimeType ?? "application/octet-stream",
        origin: "forward" as const,
        forwardId: String(n),
      };
    }),
    ...upload.map((f) => ({
      name: f.file.name,
      size: f.file.size,
      contentType: contentTypeOf(f.file),
      origin: "local" as const,
      localId: f.id,
    })),
  ];
  const bytes =
    utf8Bytes(request.subject) +
    utf8Bytes(text) +
    (html ? utf8Bytes(html) : 0) +
    expect.reduce((n, f) => n + f.size, 0);
  return { request, expect, bytes };
}

/**
 * The saved copy's files after a save: the expected files with the indexes the server
 * gave, matched by position (and checked by size). null when they do not match: the
 * files are not known by index in the copy (see `unmatchedFiles`).
 */
export function savedFiles(
  expect: Omit<SavedFile, "index">[],
  answer: MailAttachmentWire[],
): SavedFile[] | null {
  if (answer.length !== expect.length) return null;
  const out: SavedFile[] = [];
  for (const [i, f] of expect.entries()) {
    const a = answer[i];
    if (!a || (f.size > 0 && a.size !== f.size && f.origin === "local")) return null;
    out.push({ ...f, index: a.index });
  }
  return out;
}

/**
 * The saved files when an answer's files did not match: the draft's own files are
 * uploaded again by the next save and a forward's are copied again from the original,
 * but files only a saved copy held stay listed, marked lost, so they never vanish
 * without a word.
 */
export function unmatchedFiles(expect: Omit<SavedFile, "index">[]): SavedFile[] {
  return expect
    .filter((f) => f.origin === "remote")
    .map((f, i) => ({ ...f, index: -1 - i, lost: true }));
}

/**
 * A draft opened from Drafts (Edit Draft), as the New Message composer's draft. The HTML
 * is not sanitised by the server: it goes only through `blocksFromHtml`, the composer's
 * own allow-list (scripts, styles, handlers and remote pictures never get in).
 */
export function openedDraft(
  wire: OpenedDraftWire,
  key: DraftKey,
  folderId: string,
  accounts: Account[],
): Draft {
  // Never another account: the draft would be saved (and sent) from the wrong one.
  const account = accounts.find((a) => a.id === wire.accountId);
  if (!account) throw new Error("This draft belongs to an account that is not set up here.");
  const people = (list: OpenedDraftWire["to"]): Recipient[] =>
    list.map((a) => {
      // Line breaks never reach a header: such an address is shown as one to fix.
      const address = a.address.replace(/[\r\n]+/g, " ").trim();
      const name = (a.name ?? "").replace(/[\r\n]+/g, " ").trim();
      const r: Recipient = { address };
      if (name !== "") r.name = name;
      if (!isCompleteAddress(address)) r.bad = true;
      return r;
    });
  const html = wire.html ?? null;
  const body =
    html !== null && html.trim() !== "" ? blocksFromHtml(html) : blocksFromText(wire.text);
  const cc = people(wire.cc);
  const bcc = people(wire.bcc);
  return {
    ...emptyDraft(key, account.id),
    to: people(wire.to),
    cc,
    bcc,
    showCc: cc.length > 0,
    showBcc: bcc.length > 0,
    subject: wire.subject.replace(/[\r\n]+/g, " "),
    format: html !== null && html.trim() !== "" ? "rich" : "plain",
    body,
    opened: {
      messageId: wire.messageId,
      link: wire.link ? { kind: wire.link.kind, messageId: wire.link.messageId ?? null } : null,
      editable: wire.editable,
    },
    server: {
      ...NO_SERVER,
      draftId: wire.draftId ?? null,
      savedCopyId: wire.messageId,
      folderId,
      savedEdit: 0,
      files: openedFiles(wire.attachments),
      copies: [wire.messageId],
      state: "saved",
    },
  };
}

/** The saved files of a draft opened from Drafts: every file stays on the server. */
export function openedFiles(answer: MailAttachmentWire[]): SavedFile[] {
  return answer.map((a) => ({
    index: a.index,
    name: safeFileName(a.filename ?? "attachment"),
    size: a.size,
    contentType: a.contentType,
    origin: "remote" as const,
  }));
}

/**
 * Whether a folder can be chosen as the Drafts folder: never Inbox, Sent, Trash, Junk or
 * Archive (their mail would be treated as drafts), nor the server's All or Flagged views.
 */
export function canHoldDrafts(role: MailFolderWire["role"]): boolean {
  return (
    role !== "inbox" &&
    role !== "sent" &&
    role !== "trash" &&
    role !== "junk" &&
    role !== "archive" &&
    role !== "all" &&
    role !== "flagged"
  );
}
