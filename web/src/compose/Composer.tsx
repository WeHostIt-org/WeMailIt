/**
 * The message composer (design/mockups/composer.html): docked in the reading pane for a
 * new message, inline under the conversation for Reply / Reply All / Forward, or in the
 * in-page pop-out window. Sending goes through `sendFlow.ts` (one idempotency key per
 * press of Send); the result shows here (refusals, "May Have Been Sent") or in the
 * reading pane (`SendResults.tsx`).
 */

import { useCallback, useEffect, useId, useRef, useState, type KeyboardEvent } from "react";

import { problemText, type ScheduledWire, unix, whenText } from "../api/later.ts";
import type { PictureInputWire, SendRequestWire } from "../api/types.ts";
import { isTauri } from "../engine.ts";
import { ChooseTimeDialog, SendLaterMenu } from "../later/LaterParts.tsx";
import { clock, fileBadge } from "../mail/format.ts";
import { useContactsClient } from "../contacts/contactsClient.ts";
import { useMailSource } from "../mail/mailSourceContext.ts";
import { safeFileName } from "../mail/saveFile.ts";
import { useOnline } from "../shell/useOnline.ts";
import { Icon } from "../ui/Icon.tsx";
import { InertButton } from "../ui/Inert.tsx";
import { Sheet, SheetItem } from "../ui/Sheet.tsx";
import type { Recipient } from "./addresses.ts";
import { type ChooseResult, type OtherCopy, useCompose } from "./composeApi.ts";
import {
  type Banner,
  composerTitle,
  type Draft,
  draftRemovalOf,
  type Field,
  hasContent,
  NEW_DRAFT,
  type Notice,
  recipientCount,
  type SavedFile,
  unsaved,
  withConversation,
  withMode,
} from "./composeState.ts";
import { ConfirmDialog, LinkDialog } from "./Dialogs.tsx";
import {
  ChangedElsewhereBanner,
  CompareCopiesDialog,
  type CompareState,
  type CopyChoice,
  DraftAnnouncer,
  DraftIndicator,
  DraftToastView,
  ElsewhereNote,
  FolderMissingNote,
  LinkLine,
  MailboxFullNote,
  OriginalDialog,
} from "./DraftParts.tsx";
import {
  draftLink,
  forwardIncluded,
  forwardOffer,
  hostOf,
  messageBlocks,
  messageHtml,
  missingFiles,
  missingFilesText,
  missingPicturesText,
  NO_PICTURE_PLAN,
  pictureInputs,
  picturePlan,
  savePlan,
  sentDraft,
  toggleForward,
  widthOf,
  wireAddress,
  wireSubject,
} from "./draftRequest.ts";
import { runCommand } from "./editingEngine.ts";
import { Editor, type EditorHandle, FormatToolbar } from "./Editor.tsx";
import {
  DescriptionDialog,
  DropTargets,
  LargePhotoDialog,
  PictureBar,
  PictureList,
  PictureNoteBar,
} from "./PictureParts.tsx";
import { useComposerPictures } from "./composerPictures.ts";
import { useComposerSignatures } from "./ComposerSignatures.tsx";
import { normaliseText, toText, withoutFormatting } from "./editorModel.ts";
import {
  type AttachedFile,
  base64Of,
  checkAttachments,
  contentTypeOf,
  fileNameOf,
  type ForwardedFile,
  requestFits,
  sizeLabel,
  utf8Bytes,
} from "./limits.ts";
import { RecipientField, type RecipientFieldHandle } from "./RecipientField.tsx";
import { forwardRows, previewText, quoteHead, type ReplyMode } from "./replyDefaults.ts";
import { mayHaveBeenSent, newIdempotencyKey, sendWithRetries } from "./sendFlow.ts";

/**
 * Where the composer is: docked in the reading pane, inline under a conversation, in the
 * pop-out window, or full screen on a phone (design/mockups/phone-layout.html, view 6).
 */
export type ComposerLayout = "docked" | "inline" | "popout" | "phone";

type Dialog = NonNullable<Draft["question"]> | null;

const MENTION = /\b(attached|attaching|attachments?|enclosed)\b/i;

let nextFileId = 1;

const MODES: { mode: ReplyMode; label: string }[] = [
  { mode: "reply", label: "Reply" },
  { mode: "replyAll", label: "Reply All" },
  { mode: "forward", label: "Forward" },
];

/** The close question's first line: "“Subject” to Name." (drafts.html, view 4). */
function closeText(draft: Draft): string {
  const subject = draft.subject.trim() || "(No Subject)";
  const first = draft.to[0];
  if (!first) return `“${subject}”.`;
  const name = first.name?.trim() || first.address;
  const more = draft.to.length > 1 ? ` and ${String(draft.to.length - 1)} more` : "";
  return `“${subject}” to ${name}${more}.`;
}

function rowError(list: Recipient[]): string | null {
  const bad = list.filter((r) => r.bad);
  const first = bad[0];
  if (bad.length === 1 && first)
    return `“${first.address}” is not a complete email address. Select it to fix it, or remove it.`;
  if (bad.length > 1)
    return `${String(bad.length)} addresses are not complete. Fix or remove them before sending.`;
  return null;
}

/**
 * What to say about a refused `forwardAttachments` field. Only `not_found` on one entry
 * (`forwardAttachments[i]`) names the file: it is the request's i-th forwarded file.
 */
function forwardProblem(
  problem: { field: string; code: string },
  request: SendRequestWire,
  current: Draft,
): string {
  switch (problem.code) {
    case "not_found": {
      const m = /^forwardAttachments\[(\d+)\]$/.exec(problem.field);
      const index = m ? request.forwardAttachments?.[Number(m[1])] : undefined;
      const file =
        index === undefined ? undefined : forwardOffer(current).find((a) => a.id === String(index));
      const what = file
        ? `${safeFileName(file.fileName)} is no longer available from the original.`
        : "An attachment of the original is no longer available.";
      return `${what} Untick it under Include Attachments From The Original and send again.`;
    }
    case "duplicate":
      return "The same attachment of the original was included twice. Nothing was sent.";
    case "too_many":
      return "Too many attachments of the original were included. Untick some and send again.";
    case "not_allowed":
      return "Attachments of the original can only be sent with a forward. Nothing was sent.";
    default:
      return "The attachments of the original could not be included. Nothing was sent.";
  }
}

/** Now, in milliseconds (read when a scheduled message is settled, not while drawing). */
function nowMs(): number {
  return Date.now();
}

/** The states of a scheduled message that can be edited in the composer (D6). */
const EDITABLE_STATES = new Set<ScheduledWire["state"]>(["waiting", "paused", "held", "not_sent"]);
/** A draft's committed recipient lists. */
type Recipients = Pick<Draft, "to" | "cc" | "bcc">;

export function Composer({
  draftKey,
  layout,
  autoFocus = true,
  onBack,
}: {
  draftKey: string;
  layout: ComposerLayout;
  autoFocus?: boolean;
  /** The phone's Back: leaves the composer and keeps the draft in this tab. */
  onBack?: () => void;
}) {
  const compose = useCompose();
  // Contacts and Recently Written To replace the suggestions from loaded mail.
  const completion = useContactsClient();
  const source = useMailSource();
  const draft = compose.drafts.get(draftKey);
  const { update, mine } = compose;
  const id = useId();
  const editor = useRef<EditorHandle>(null);
  const toField = useRef<RecipientFieldHandle>(null);
  const ccField = useRef<RecipientFieldHandle>(null);
  const bccField = useRef<RecipientFieldHandle>(null);
  const fields = { to: toField, cc: ccField, bcc: bccField };
  const fileInput = useRef<HTMLInputElement>(null);
  const attachError = useRef<HTMLDivElement>(null);
  const root = useRef<HTMLElement>(null);
  // The question being asked lives in the draft, so it survives the composer being
  // shown in another layout (a phone turned on its side).
  const dialog: Dialog = draft?.question ?? null;
  const setDialog = useCallback(
    (question: Dialog) => {
      update(draftKey, (d) => ({ ...d, question }));
    },
    [update, draftKey],
  );
  const [mention, setMention] = useState("attached");
  const [required, setRequired] = useState(false);
  const [tooMany, setTooMany] = useState<Field | null>(null);
  const [fromOpen, setFromOpen] = useState(false);
  const [quoteOpen, setQuoteOpen] = useState(false);
  const [dragging, setDragging] = useState(0);
  const [linkText, setLinkText] = useState("");
  /** Open Original on the link line of a reopened reply or forward. */
  const [originalOpen, setOriginalOpen] = useState(false);
  const phone = layout === "phone";
  /** The phone's sheets: the reply mode (from the title) and More. */
  const [sheet, setSheet] = useState<"mode" | "more" | null>(null);
  /** The phone shows the formatting row only while the message text has the focus. */
  const [writing, setWriting] = useState(false);
  const moreRef = useRef<HTMLButtonElement>(null);
  const online = useOnline();
  /** Round two: Compare Copies, the choice running, and why the last one moved nothing. */
  const [compare, setCompare] = useState<CompareState | null>(null);
  const [choosing, setChoosing] = useState<CopyChoice>(null);
  const [choiceError, setChoiceError] = useState<string | null>(null);
  const compareRef = useRef<HTMLButtonElement>(null);
  /** Counts Compare Copies reads, so an older read never replaces a newer one. */
  const compareRead = useRef(0);
  /** Bumped when a choice is done: the banner is gone, so the focus goes to the text. */
  const [refocus, setRefocus] = useState(0);
  useEffect(() => {
    if (refocus > 0) root.current?.querySelector<HTMLElement>(".editor")?.focus();
  }, [refocus]);

  const openCompare = useCallback(
    async (again: boolean) => {
      const n = ++compareRead.current;
      setCompare({ status: "loading", again });
      try {
        const other = await compose.loadOtherCopy(draftKey);
        if (compareRead.current === n) setCompare({ status: "ready", other, again });
      } catch (err) {
        if (compareRead.current === n)
          setCompare({
            status: "error",
            message: err instanceof Error ? err.message : String(err),
            again,
          });
      }
    },
    [compose, draftKey],
  );

  /** A choice runs (set in the handler itself, so a second press at once does nothing). */
  const choosingRef = useRef(false);
  /** Bumped to put the focus on Compare Copies' title again (the copies changed again). */
  const [compareFocus, setCompareFocus] = useState(0);
  const chooseCopy = useCallback(
    async (keep: "mine" | "other", other: OtherCopy | undefined) => {
      if (choosingRef.current) return;
      choosingRef.current = true;
      setChoosing(keep);
      setChoiceError(null);
      let result: ChooseResult;
      try {
        result = await compose.chooseCopy(draftKey, keep, other);
      } finally {
        choosingRef.current = false;
      }
      // Another press is running this choice already (this one did nothing).
      if (result.kind === "running") return;
      setChoosing(null);
      switch (result.kind) {
        case "done":
          compareRead.current += 1;
          setCompare(null);
          setRefocus((n) => n + 1);
          break;
        case "changedAgain":
          if (result.otherCopyId !== null) {
            // Compared again from the top: the title has the focus, inside the dialog.
            setCompareFocus((n) => n + 1);
            void openCompare(true);
          } else {
            // No other copy is left: there is nothing to choose (a note says so).
            compareRead.current += 1;
            setCompare(null);
            setRefocus((n) => n + 1);
          }
          break;
        case "failed":
          setChoiceError(result.message);
          break;
      }
    },
    [compose, draftKey, openCompare],
  );

  const change = useCallback(
    (fn: (d: Draft) => Draft) => {
      update(draftKey, (d) => ({ ...fn(d), editedAt: new Date() }));
    },
    [update, draftKey],
  );

  // The original's text for the quote.
  const target = draft?.context?.target;
  const bodyMissing =
    draft?.context !== null && draft?.context?.body === null && draft.context.bodyError === null;
  /**
   * A reply or forward whose original has neither loaded nor failed yet: Send waits. A
   * conversation that failed to load or has no messages settles it (`contextError`).
   */
  const quotePending =
    draft?.kind === "reply" && ((!draft.context && draft.contextError === null) || bodyMissing);
  // The reading pane settles a reply once its conversation has loaded, but only while
  // that conversation is open there. A popped-out reply may outlive it (another
  // conversation chosen before this one loaded): it loads the conversation itself, so
  // Send is never held for good. Settling twice is harmless (`withConversation` keeps
  // the first).
  const unsettledConversation =
    (layout === "popout" || layout === "phone") &&
    draft?.kind === "reply" &&
    !draft.context &&
    draft.contextError === null
      ? (draft.conversation?.id ?? null)
      : null;
  useEffect(() => {
    if (unsettledConversation === null) return;
    let cancelled = false;
    source.getMessages(unsettledConversation).then(
      (messages) => {
        if (!cancelled) update(draftKey, (d) => withConversation(d, { messages }, mine));
      },
      (err: unknown) => {
        if (!cancelled)
          update(draftKey, (d) =>
            withConversation(d, { error: err instanceof Error ? err.message : String(err) }, mine),
          );
      },
    );
    return () => {
      cancelled = true;
    };
  }, [unsettledConversation, source, update, draftKey, mine]);
  useEffect(() => {
    if (!target || !bodyMissing) return;
    let cancelled = false;
    source.getBody(target.id).then(
      (body) => {
        if (!cancelled)
          update(draftKey, (d) => (d.context ? { ...d, context: { ...d.context, body } } : d));
      },
      (err: unknown) => {
        if (!cancelled)
          update(draftKey, (d) =>
            d.context
              ? {
                  ...d,
                  context: {
                    ...d.context,
                    bodyError: err instanceof Error ? err.message : String(err),
                  },
                }
              : d,
          );
      },
    );
    return () => {
      cancelled = true;
    };
  }, [target, bodyMissing, source, update, draftKey]);

  useEffect(() => {
    if (!autoFocus) return;
    // Through the DOM: the field handles are attached by ref callbacks, which React's
    // development double-mount may not have re-attached yet when this runs.
    const target =
      draftKey === NEW_DRAFT && (draft?.to.length ?? 0) === 0
        ? root.current?.querySelector<HTMLElement>(".chipbox input")
        : root.current?.querySelector<HTMLElement>(".editor");
    target?.focus();
    // Only when the composer appears.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  /** Files to attach (the picking, the Attach drop target, pictures sent as files). */
  const attachFiles = useCallback(
    (files: File[]) => {
      if (files.length === 0) return;
      change((d) => ({
        ...d,
        files: [...d.files, ...files.map((file) => ({ id: `f${String(nextFileId++)}`, file }))],
      }));
    },
    [change],
  );
  /** A change the person did not make (a picture of a draft opened from Drafts loaded). */
  const quiet = useCallback(
    (fn: (d: Draft) => Draft) => {
      update(draftKey, fn);
    },
    [update, draftKey],
  );
  const pics = useComposerPictures({
    draft,
    editor,
    change,
    quiet,
    addFiles: attachFiles,
    client: compose.client,
    busy:
      !draft ||
      draft.status !== "editing" ||
      draft.opened?.editable === false ||
      draft.choosing === true,
  });
  const sigs = useComposerSignatures({
    draftKey,
    draft,
    change,
    quiet,
    editor,
    accounts: compose.accounts,
    busy:
      !draft ||
      draft.status !== "editing" ||
      draft.opened?.editable === false ||
      draft.choosing === true,
    phone: layout === "phone",
    attachFiles,
    pictures: pics.editorPictures,
  });
  const pictureInput = useRef<HTMLInputElement>(null);
  /** After the description dialog: back to the button that opened it, else the text. */
  const backToDescribe = () => {
    window.setTimeout(() => {
      const button = root.current?.querySelector<HTMLElement>(".pic-bar [data-describe]");
      if (button) button.focus();
      else editor.current?.focus();
    }, 0);
  };

  // Send Later (send-later-snooze.html D1): only where drafts are saved on the server, and
  // not while the administrator has switched it off (D31).
  const laterClient = compose.savesDrafts ? compose.client?.laterStore : undefined;
  const [laterOffered, setLaterOffered] = useState(false);
  useEffect(() => {
    let live = true;
    laterClient?.isOffered().then(
      (on) => {
        if (live) setLaterOffered(on);
      },
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [laterClient]);
  const [laterOpen, setLaterOpen] = useState(false);
  // The Send Later menu of the arrow beside Send (D1, D2).
  const [laterMenu, setLaterMenu] = useState(false);
  // A quick choice that could not be scheduled: said under the buttons.
  const [laterError, setLaterError] = useState<string | null>(null);
  const laterArrow = useRef<HTMLButtonElement>(null);
  // Editing a scheduled message (D6): it is paused while it is open here, so it never goes
  // out half-edited; Keep Schedule saves it and puts it back on its time.
  const schedDraftId = laterClient ? (draft?.server.draftId ?? null) : null;
  const schedAccount = draft?.accountId ?? null;
  const [sched, setSched] = useState<ScheduledWire | null>(null);
  // Its time passed while it was being edited: closing asks what to do (nothing was sent).
  const [timePassed, setTimePassed] = useState(false);
  // Closing while it is paused asks first (E2): it never stays paused without the person
  // knowing.
  const [leavePaused, setLeavePaused] = useState(false);
  useEffect(() => {
    if (!laterClient || schedDraftId === null) return;
    const run = { live: true };
    laterClient.scheduled().then(
      (list) => {
        const item = list.items.find(
          (i) =>
            i.draftId === schedDraftId &&
            i.accountId === schedAccount &&
            EDITABLE_STATES.has(i.state),
        );
        if (!item || !run.live) return;
        const pausing =
          item.state === "waiting" ? laterClient.pause(item.id) : Promise.resolve(item);
        return pausing.then(
          (paused) => {
            if (run.live) setSched(paused);
          },
          // Not paused (it may be going out right now): shown as it is, never hidden.
          () => {
            if (run.live) setSched(item);
          },
        );
      },
      () => undefined,
    );
    return () => {
      run.live = false;
    };
  }, [laterClient, schedDraftId, schedAccount]);
  const editing = sched !== null && sched.draftId === schedDraftId ? sched : null;

  // A draft closed with Save Draft while offline is kept on this device, out of sight.
  if (!draft || draft.parked) return null;

  const now = source.now();
  /** A draft WeMailIt cannot rebuild (encrypted or signed): shown to read only. */
  const readOnly = draft.opened?.editable === false;
  const busy = draft.status !== "editing" || readOnly || draft.choosing === true;
  const saves = compose.savesDrafts;
  /** Files of a draft opened from Drafts: kept on the server, sent from the saved copy. */
  const remoteFiles = draft.server.files.filter((f) => f.origin === "remote");
  /** Of those, the ones no saved copy can give any more: nothing goes without them. */
  const missing = saves ? missingFiles(draft) : [];
  const account = compose.accounts.find((a) => a.id === draft.accountId) ?? compose.accounts[0];
  const limits = compose.limits.status === "ready" ? compose.limits.limits : null;
  const blocks = messageBlocks(draft, now);
  const text = normaliseText(toText(blocks));
  const html = draft.format === "rich" ? messageHtml(draft, now, widthOf(draft)) : null;
  // The pictures in the text count in the message's size (decision 13).
  const plannedPictures = html === null ? NO_PICTURE_PLAN : picturePlan(draft, blocks);
  const pictureBytes = plannedPictures.bytes;
  const textBytes =
    utf8Bytes(draft.subject) + utf8Bytes(text) + (html ? utf8Bytes(html) : 0) + pictureBytes;
  // A forward sends the original's attachments along (ticked by default); the server
  // takes them from the original, so they count here but are never uploaded.
  const forwarding = draft.kind === "reply" && draft.mode === "forward";
  // Only attachments the server can name by number (its attachment index) are offered;
  // the pictures of the original's text too, as files (decision 17).
  const origAttachments = forwardOffer(draft);
  /** Of those, the pictures the original's text shows (labelled as pictures). */
  const pictureIds = new Set((draft.context?.body?.pictureFiles ?? []).map((p) => p.id));
  const forwardedFiles: ForwardedFile[] = forwarding
    ? origAttachments
        .filter((a) => forwardIncluded(draft, a.id))
        .map((a) => ({ id: a.id, name: safeFileName(a.fileName), size: a.sizeBytes }))
    : [];
  const check = limits ? checkAttachments(draft.files, textBytes, limits, forwardedFiles) : null;
  const total = recipientCount(draft);
  const room = (limits?.maxRecipients ?? Number.POSITIVE_INFINITY) - total;
  const present = (address: string) =>
    [...draft.to, ...draft.cc, ...draft.bcc].some(
      (r) => r.address.toLowerCase() === address.toLowerCase(),
    );
  const suggest = (q: string, exclude: (a: string) => boolean) =>
    compose.people?.search(q, (a) => exclude(a) || mine(a)) ?? [];
  const leaveOut = (address: string) => present(address) || mine(address);
  const tooManyText = `A message can go to at most ${String(limits?.maxRecipients ?? 0)} recipients.`;
  const errorFor = (field: Field): string | null =>
    rowError(draft[field]) ??
    draft.serverErrors[field] ??
    (tooMany === field ? tooManyText : null) ??
    (field === "to" && required ? "Add at least one recipient in To, Cc or Bcc." : null);

  const setList = (field: Field) => (list: Recipient[]) => {
    setRequired(false);
    setTooMany(null);
    change((d) => ({
      ...d,
      [field]: list,
      serverErrors: { ...d.serverErrors, [field]: undefined },
    }));
  };

  const addFiles = (files: File[]) => {
    if (busy || files.length === 0) return;
    attachFiles(files);
  };

  const removeFile = (file: AttachedFile) => {
    change((d) => ({ ...d, files: d.files.filter((f) => f.id !== file.id) }));
  };

  /** Ticks or unticks one of the original's attachments (or pictures, decision 17). */
  const toggleForwarded = (attachmentId: string) => {
    if (busy) return;
    change((d) => toggleForward(d, attachmentId));
  };

  const close = () => {
    compose.close(draftKey);
  };

  const requestClose = () => {
    if (draft.status === "sending") return;
    if (editing?.state === "paused") setLeavePaused(true);
    else closeNow();
  };
  /** Closes as Close does once nothing about a schedule is left to ask. */
  const closeNow = () => {
    if (draft.status === "maybe" || !hasContent(draft)) close();
    // With drafts on the server: ask only when something changed since the last save
    // (drafts.html, view 4); a draft already in Drafts closes at once.
    else if (saves) {
      if (readOnly || !unsaved(draft)) close();
      else setDialog("close");
    } else setDialog("discard");
  };

  /** Discard: to Trash with Undo (never final) when drafts are saved; else asks first. */
  const discard = () => {
    if (saves) compose.discardDraft(draftKey);
    else setDialog("discard");
  };

  /** From changed: the draft moves to that account's Drafts at once. */
  const setFrom = (accountId: string) => {
    const moved = accountId !== draft.accountId;
    change((d) => ({ ...d, accountId }));
    if (moved) sigs.fromChanged(accountId);
    if (moved && saves) compose.saveDraft(draftKey);
  };

  const tryAgain = () => {
    compose.saveDraft(draftKey);
  };

  /** The phone's Back: the close question when drafts are saved, else back (draft kept). */
  const back = () => {
    if (saves) requestClose();
    else onBack?.();
  };

  const togglePop = () => {
    compose.setPopped(layout === "popout" ? null : draftKey);
  };

  const setMode = (mode: ReplyMode) => {
    if (busy) return;
    change((d) => withMode(d, mode, mine));
  };

  const setFormat = (format: "rich" | "plain") => {
    if (format === draft.format) return;
    // Plain text cannot show pictures: asked first (decision 16).
    if (format === "plain" && pics.inText.length > 0) {
      pics.askPlain();
      return;
    }
    if (format === "plain") editor.current?.replace(withoutFormatting(draft.body));
    change((d) => ({ ...d, format }));
  };

  const finish = (key: string, notice: Notice) => {
    compose.sent(key, notice);
  };

  const send = async (current: Draft, request: SendRequestWire) => {
    const outcome = await sendWithRetries(
      compose.client ?? (null as never),
      current.accountId,
      request,
    );
    const result = outcome.result;
    const set = (banner: Banner | null, extra: Partial<Draft> = {}) => {
      update(draftKey, (d) => ({ ...d, status: "editing", banner, ...extra }));
    };
    if (mayHaveBeenSent(outcome)) {
      update(draftKey, (d) => ({
        ...d,
        status: "maybe",
        banner: { kind: "maybe", cause: result.kind === "unknown" ? "server" : "network" },
      }));
      return;
    }
    switch (result.kind) {
      case "sent": {
        const base = {
          copy: result.sentCopy.status,
          accountId: current.accountId,
          idempotencyKey: request.idempotencyKey,
          draftRemoval: draftRemovalOf(result.sentCopy),
        };
        if (result.rejected.length === 0)
          finish(draftKey, {
            kind: "sent",
            reply: current.kind === "reply",
            accepted: result.accepted.length,
            ...base,
          });
        else
          finish(draftKey, {
            kind: "partial",
            subject: current.subject,
            accepted: result.accepted,
            rejected: result.rejected,
            recipients: [...current.to, ...current.cc, ...current.bcc],
            ...base,
          });
        return;
      }
      case "refused": {
        const lists: Record<string, Recipient[]> = {
          to: current.to,
          cc: current.cc,
          bcc: current.bcc,
        };
        set({
          kind: "refused",
          recipients: result.recipients.map((r) => {
            const m = /^(to|cc|bcc)\[(\d+)\]$/.exec(r.field);
            const address = m ? (lists[m[1] ?? ""]?.[Number(m[2])]?.address ?? r.field) : r.field;
            return { address, code: r.code, reason: r.reason };
          }),
        });
        return;
      }
      case "invalid": {
        const serverErrors: Partial<Record<Field, string>> = {};
        const messages: string[] = [];
        for (const f of result.fields) {
          const m = /^(to|cc|bcc)\[\d+\]/.exec(f.field);
          if (m)
            serverErrors[m[1] as Field] = `The server did not accept an address here: ${f.message}`;
          else if (f.field === "link.messageId")
            messages.push("The message you are replying to or forwarding is no longer available.");
          else if (/^(draft\.keptPictures|pictures)(\[|$)/.test(f.field)) {
            // A picture of the text was refused: say which and why; the files are fine.
            const keptAt = /^draft\.keptPictures\[(\d+)\]/.exec(f.field);
            const keptIndex = keptAt
              ? request.draft?.keptPictures?.[Number(keptAt[1])]?.index
              : undefined;
            const picId =
              keptIndex !== undefined
                ? current.server.pictures.find((s) => s.index === keptIndex)?.id
                : (() => {
                    const at = /^pictures\[(\d+)\]/.exec(f.field);
                    return at ? request.pictures?.[Number(at[1])]?.contentId : undefined;
                  })();
            const p = current.pictures.find((x) => x.id === picId);
            messages.push(
              `Nothing was sent. ${p ? `The picture ${p.name}` : "A picture in the text"}: ${f.message}`,
            );
            // A kept picture the saved copy no longer has goes with its bytes next time.
            if (keptIndex !== undefined && f.code === "kept_file_missing")
              update(draftKey, (d) => ({
                ...d,
                server: {
                  ...d.server,
                  pictures: d.server.pictures.filter((s) => s.index !== keptIndex),
                },
              }));
          } else if (f.field.startsWith("draft.")) {
            // The saved draft (or one of its files) is gone: nothing was sent. Files only
            // it held stay listed, marked, until attached again or removed; the text is
            // saved as a new draft from now on.
            const kept = request.draft?.keptAttachments ?? [];
            const m = /^draft\.keptAttachments\[(\d+)\]/.exec(f.field);
            const one = m ? kept[Number(m[1])] : undefined;
            // A draft id that no longer matches is answered like a missing draft.
            const copyGone = f.field === "draft.messageId" || f.field === "draft.draftId";
            const gone = (s: SavedFile) =>
              s.origin === "remote" &&
              (copyGone || (one !== undefined ? s.index === one : kept.includes(s.index)));
            const lost = current.server.files.filter(gone);
            messages.push(
              lost.length > 0
                ? `Nothing was sent. ${missingFilesText(lost)}`
                : "Nothing was sent: the saved draft is no longer in Drafts (it may have been sent or discarded on another device). Send again to send this message.",
            );
            update(draftKey, (d) => ({
              ...d,
              server: {
                ...d.server,
                ...(copyGone ? { savedCopyId: null, draftId: null } : {}),
                files: d.server.files.map((s) => (gone(s) ? { ...s, lost: true } : s)),
              },
            }));
          } else if (f.field.startsWith("forwardAttachments"))
            messages.push(forwardProblem(f, request, current));
          else messages.push(f.message);
        }
        set(
          messages.length > 0 || Object.keys(serverErrors).length === 0
            ? { kind: "invalid", messages }
            : null,
          {
            serverErrors,
          },
        );
        return;
      }
      case "tooLarge":
        set({ kind: "tooLarge" });
        return;
      case "signInRejected":
        set({ kind: "signIn" });
        return;
      case "unavailable":
        set({ kind: "unavailable" });
        return;
      case "throttled":
        set({ kind: "throttled", seconds: result.retryAfterSeconds });
        return;
      case "busy":
        set({ kind: "busy" });
        return;
      case "failed":
        set({ kind: "failed", message: result.message });
        return;
      case "unknown":
      case "ambiguous":
        return;
    }
  };

  const trySend = async (
    opts: { skipSubject?: boolean; skipAttach?: boolean; skipPlaceholders?: boolean } = {},
  ) => {
    // A reply or forward waits for its original (or for it to fail): sending earlier would
    // leave out the quote without saying so. A picture being read or made smaller is not
    // in the text yet: Send waits for it too.
    if (busy || quotePending || pics.working) return;
    const to = fields.to.current?.commit() ?? draft.to;
    const cc = fields.cc.current?.commit() ?? draft.cc;
    const bcc = fields.bcc.current?.commit() ?? draft.bcc;
    const all = [...to, ...cc, ...bcc];
    if (all.length === 0) {
      setRequired(true);
      fields.to.current?.focus();
      return;
    }
    const badField = (["to", "cc", "bcc"] as const).find((f) =>
      (f === "to" ? to : f === "cc" ? cc : bcc).some((r) => r.bad),
    );
    if (badField) {
      fields[badField].current?.focusBad();
      return;
    }
    if (editing) {
      sendEditedNow().catch(laterFailed);
      return;
    }
    if (!limits) {
      if (compose.limits.status === "error") compose.reloadLimits();
      update(draftKey, (d) => ({
        ...d,
        banner: {
          kind: "failed",
          message:
            "The message limits could not be loaded from the server yet. Try again in a moment.",
        },
      }));
      return;
    }
    if (all.length > limits.maxRecipients) {
      setTooMany("to");
      return;
    }
    if (check && check.problems.length > 0) {
      attachError.current?.scrollIntoView({ block: "nearest" });
      return;
    }
    // Files only a saved copy held, which it can no longer give: never sent without them.
    if (missing.length > 0) {
      update(draftKey, (d) => ({
        ...d,
        banner: { kind: "invalid", messages: [`Nothing was sent. ${missingFilesText(missing)}`] },
      }));
      return;
    }
    // Pictures of the text that can be neither kept nor sent: never sent without them.
    if (plannedPictures.missing.length > 0) {
      update(draftKey, (d) => ({
        ...d,
        banner: {
          kind: "invalid",
          messages: [`Nothing was sent. ${missingPicturesText(plannedPictures.missing)}`],
        },
      }));
      return;
    }
    // Placeholders of a template still in the text: asked first (D18).
    if (
      !opts.skipPlaceholders &&
      !sigs.checkBeforeSend(() => {
        void trySend({ ...opts, skipPlaceholders: true });
      })
    )
      return;
    if (!opts.skipSubject && draft.subject.trim() === "") {
      setDialog("subject");
      return;
    }
    const said = MENTION.exec(toText(draft.body));
    if (!opts.skipAttach && draft.files.length === 0 && said && draft.mode !== "forward") {
      setMention(said[0]);
      setDialog("attach");
      return;
    }
    const current: Draft = { ...draft, to, cc, bcc };
    const sendingBytes = textBytes + (check?.attachmentBytes ?? 0);
    update(draftKey, (d) => ({
      ...d,
      status: "sending",
      banner: null,
      serverErrors: {},
      sendingBytes,
    }));
    // A save of this draft still running finishes first (no new one starts while it is
    // sent); the send then names the copy it saved, which the server removes from Drafts
    // once the copy in Sent is saved.
    const server = saves ? await compose.whenSaved(draftKey) : null;
    const savedCopyId = server?.savedCopyId ?? null;
    const keptRemote = (server?.files ?? []).filter((f) => f.origin === "remote");
    // The save that ran meanwhile may have found files it can no longer carry.
    const missingNow = keptRemote.filter((f) => f.lost === true || savedCopyId === null);
    if (missingNow.length > 0) {
      update(draftKey, (d) => ({
        ...d,
        status: "editing",
        banner: {
          kind: "invalid",
          messages: [`Nothing was sent. ${missingFilesText(missingNow)}`],
        },
      }));
      return;
    }
    let attachments: SendRequestWire["attachments"];
    // The text's pictures: those in the saved copy are taken from it by index, the rest
    // go with their bytes (decision 18: the server sends them as multipart/related).
    const sentPictures =
      html === null
        ? NO_PICTURE_PLAN
        : picturePlan(
            { ...current, server: { ...current.server, ...(server ?? {}), savedCopyId } },
            blocks,
          );
    // The save that ran meanwhile may have left a picture that only its copy held.
    if (sentPictures.missing.length > 0) {
      update(draftKey, (d) => ({
        ...d,
        status: "editing",
        banner: {
          kind: "invalid",
          messages: [`Nothing was sent. ${missingPicturesText(sentPictures.missing)}`],
        },
      }));
      return;
    }
    let pictures: PictureInputWire[];
    try {
      pictures = await pictureInputs(sentPictures.upload);
      attachments = await Promise.all(
        current.files.map(async (f) => ({
          filename: fileNameOf(f.file),
          contentType: contentTypeOf(f.file),
          contentBase64: await base64Of(f.file),
        })),
      );
    } catch {
      update(draftKey, (d) => ({
        ...d,
        status: "editing",
        banner: {
          kind: "failed",
          message:
            "An attached file or a picture could not be read. Remove it and add it again. Nothing was sent.",
        },
      }));
      return;
    }
    const request: SendRequestWire = {
      // One key per press of Send, reused only for this press's automatic retries.
      idempotencyKey: newIdempotencyKey(),
      from: account ? { name: account.name, address: account.address } : null,
      to: to.map(wireAddress),
      cc: cc.map(wireAddress),
      bcc: bcc.map(wireAddress),
      subject: wireSubject(current.subject),
      text,
      html,
      attachments,
      link: draftLink(current),
      // By reference: the server takes these from the original.
      ...(forwarding && current.context && forwardedFiles.length > 0
        ? { forwardAttachments: forwardedFiles.map((f) => Number(f.id)) }
        : {}),
      ...(pictures.length > 0 ? { pictures } : {}),
      // The saved draft, and the files only it holds (a draft opened from Drafts).
      ...(savedCopyId !== null
        ? {
            draft: sentDraft(
              savedCopyId,
              server?.draftId ?? null,
              keptRemote.map((f) => f.index),
              sentPictures.kept,
            ),
          }
        : {}),
    };
    if (!requestFits(JSON.stringify(request), limits)) {
      update(draftKey, (d) => ({ ...d, status: "editing", banner: { kind: "tooLarge" } }));
      return;
    }
    await send(current, request);
  };

  const onKeyDown = (e: KeyboardEvent<HTMLElement>) => {
    const mod = e.ctrlKey || e.metaKey;
    if (e.key === "Enter" && mod && e.shiftKey) {
      // Ctrl+Shift+Enter opens Send Later (D28).
      e.preventDefault();
      if (laterStore) openSendLater("menu");
    } else if (e.key === "Enter" && mod) {
      e.preventDefault();
      void trySend();
    } else if (mod && !e.shiftKey && !e.altKey && e.code === "KeyS") {
      // Ctrl+S saves the draft now (and says so), never the browser's Save Page.
      e.preventDefault();
      if (saves && !busy) compose.saveDraft(draftKey, true);
    } else if (e.key === "Escape" && !e.defaultPrevented) {
      e.preventDefault();
      if (fromOpen) setFromOpen(false);
      // On a phone Escape (a hardware keyboard) is Back.
      else if (phone) back();
      else requestClose();
    } else if (mod && e.shiftKey && e.key.toLowerCase() === "o" && !phone) {
      e.preventDefault();
      togglePop();
    }
  };

  const laterStore = laterOffered ? laterClient : undefined;
  /** Checks the recipients as Send does, then opens the menu or Choose Date And Time. */
  const openSendLater = (what: "menu" | "dialog") => {
    if (!recipientsReady()) return;
    if (what === "menu") setLaterMenu(true);
    else setLaterOpen(true);
  };
  /**
   * As Send checks them: someone to send to, and no address that cannot be used. The
   * committed lists, for a save in this same render (E3), or `null`.
   */
  const recipientsReady = (): Recipients | null => {
    if (busy || quotePending || pics.working) return null;
    const to = fields.to.current?.commit() ?? draft.to;
    const cc = fields.cc.current?.commit() ?? draft.cc;
    const bcc = fields.bcc.current?.commit() ?? draft.bcc;
    if ([...to, ...cc, ...bcc].length === 0) {
      setRequired(true);
      fields.to.current?.focus();
      return null;
    }
    const badField = (["to", "cc", "bcc"] as const).find((f) =>
      (f === "to" ? to : f === "cc" ? cc : bcc).some((r) => r.bad),
    );
    if (badField) {
      fields[badField].current?.focusBad();
      return null;
    }
    update(draftKey, (d) => ({ ...d, to, cc, bcc }));
    return { to, cc, bcc };
  };
  const closeLaterMenu = () => {
    setLaterMenu(false);
    setLaterError(null);
    laterArrow.current?.focus();
  };
  /** Saves the draft with its time: it then waits in Scheduled (the draft stays in Drafts). */
  const scheduleAt = async (at: Date, zone?: string, lists?: Recipients) => {
    const store = laterClient;
    if (!store) return;
    const answer = await saveWithTime(store, at, zone, lists);
    setLaterOpen(false);
    const item = answer.item;
    compose.scheduled(draftKey, whenText(item.sendAt), () => {
      // Undo: it stays a draft and opens again in the composer.
      store.keepAsDraft(item.id).then(
        (kept) => {
          void compose.openDraft(kept.messageId, answer.saved.folderId);
        },
        () => undefined,
      );
    });
  };
  /**
   * Saves the draft as it is now with its time `at` (a scheduled one keeps its item);
   * `lists`: the recipients just committed, which this render's draft does not have yet.
   */
  const saveWithTime = async (
    store: NonNullable<typeof laterClient>,
    at: Date,
    zone?: string,
    lists?: Recipients,
  ) => {
    const server = await compose.whenSaved(draftKey);
    const current: Draft = {
      ...draft,
      ...(lists ?? {}),
      server: { ...draft.server, ...(server ?? {}) },
    };
    const plan = await savePlan(current, account, new Date());
    return store.schedule(draft.accountId, plan.request, unix(at), zone);
  };
  const failureText = (e: unknown) =>
    e instanceof Error && e.message ? e.message : "That did not work. Try again.";
  const laterFailed = (e: unknown) => {
    setLaterError(failureText(e));
  };
  /** Keep Schedule (D6): saved, and back on its time; a time gone by asks first. */
  const keepSchedule = () => {
    if (!editing) return;
    const lists = recipientsReady();
    if (!lists) return;
    if (editing.sendAt * 1000 <= nowMs() + 120_000) {
      setTimePassed(true);
      return;
    }
    setLaterError(null);
    scheduleAt(new Date(editing.sendAt * 1000), editing.timeZone, lists).catch(laterFailed);
  };
  /**
   * Send for a scheduled message being edited: its copy is saved as it is now, then sent
   * at once through its schedule (so it is sent once, and leaves Drafts after its Sent copy).
   */
  const sendEditedNow = async () => {
    if (!editing || !laterClient) return;
    const lists = recipientsReady();
    if (!lists) return;
    const store = laterClient;
    setLaterError(null);
    // Saved with a time 10 minutes ahead, so the copy is the one sent; then sent at once.
    const answer = await saveWithTime(store, new Date(nowMs() + 600_000), editing.timeZone, lists);
    let r: Awaited<ReturnType<typeof store.sendNow>>;
    try {
      r = await store.sendNow(answer.item.id);
    } catch (e) {
      await pauseAgain(store, answer.item, failureText(e));
      return;
    }
    if (r.outcome === "sent") compose.laterDone(draftKey, "Sent.");
    // Not sent and back to waiting (to be tried again): paused, never sent later unseen.
    else if (r.item.state === "waiting")
      await pauseAgain(store, r.item, problemText(r.item.problem));
    else {
      setSched(r.item);
      setLaterError(problemText(r.item.problem));
    }
  };
  /**
   * Send failed after the save put it on a time 10 minutes ahead (E1): it is paused again
   * and the person is told, so it never goes out later without them knowing. When even the
   * pause fails, they are told when it would go and how to stop it.
   */
  const pauseAgain = async (
    store: NonNullable<typeof laterClient>,
    item: ScheduledWire,
    why: string,
  ) => {
    try {
      setSched(await store.pause(item.id));
      setLaterError(`${why} It was not sent, and it is paused: nothing goes out until you choose.`);
    } catch {
      setSched(item);
      setLaterError(
        `${why} It was not sent, and it could not be paused: it goes out ${whenText(item.sendAt)} unless you choose Keep As Draft or pause it in Scheduled.`,
      );
    }
  };
  /** Keep As Draft for a scheduled message being edited: off the schedule, kept in Drafts. */
  const keepEditedAsDraft = async () => {
    if (!editing || !laterClient) return;
    setLaterError(null);
    await compose.whenSaved(draftKey);
    await laterClient.keepAsDraft(editing.id);
    compose.laterDone(draftKey, "Kept as a draft. It stays in Drafts.");
  };
  const scheduledNote = editing && (
    <div className="callout later-edit-note">
      <Icon name="clock" />
      <div>
        <p>
          <strong>Scheduled for {whenText(editing.sendAt)}.</strong>{" "}
          {editing.state === "waiting"
            ? "It is not paused: it goes out at that time. Keep Schedule saves your changes first."
            : "It is not sent while you edit. Keep Schedule saves it and keeps the time."}
        </p>
        <div className="acts">
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            disabled={busy}
            onClick={keepSchedule}
          >
            Keep Schedule
          </button>
        </div>
      </div>
    </div>
  );
  const leavePausedDialog = leavePaused && editing && (
    <ConfirmDialog
      title="Keep It Scheduled?"
      sheet={phone}
      text={
        <>
          This message is <strong>paused</strong>: it is not sent at {whenText(editing.sendAt)}{" "}
          unless you choose Keep Schedule.
        </>
      }
      onCancel={() => {
        setLeavePaused(false);
      }}
    >
      <button
        type="button"
        className="btn btn-primary"
        data-autofocus
        onClick={() => {
          setLeavePaused(false);
          keepSchedule();
        }}
      >
        Keep Schedule
      </button>
      <button
        type="button"
        className="btn btn-secondary"
        onClick={() => {
          setLeavePaused(false);
          closeNow();
        }}
      >
        Leave It Paused
      </button>
    </ConfirmDialog>
  );
  const timePassedDialog = timePassed && editing && (
    <ConfirmDialog
      title="Its Time Passed While You Edited"
      sheet={phone}
      text={
        <>
          This message was due {whenText(editing.sendAt)}, while you were editing it. It was{" "}
          <strong>not sent</strong>. Your changes are saved in Drafts.
        </>
      }
      onCancel={() => {
        setTimePassed(false);
      }}
    >
      <button
        type="button"
        className="btn btn-primary"
        data-autofocus
        onClick={() => {
          setTimePassed(false);
          sendEditedNow().catch(laterFailed);
        }}
      >
        Send Now
      </button>
      <button
        type="button"
        className="btn btn-secondary"
        onClick={() => {
          setTimePassed(false);
          setLaterOpen(true);
        }}
      >
        Choose A New Time
      </button>
      <button
        type="button"
        className="btn btn-secondary"
        onClick={() => {
          setTimePassed(false);
          keepEditedAsDraft().catch(laterFailed);
        }}
      >
        Keep As Draft
      </button>
    </ConfirmDialog>
  );
  const laterBlocked = busy || quotePending || pics.working;
  const sendLaterArrow = laterStore ? (
    <>
      <button
        ref={laterArrow}
        type="button"
        className="btn btn-primary split-arrow"
        aria-label="Send Later"
        title="Send Later (Ctrl+Shift+Enter)"
        aria-haspopup="menu"
        aria-expanded={laterMenu}
        aria-disabled={laterBlocked || undefined}
        onClick={() => {
          if (laterMenu) closeLaterMenu();
          else openSendLater("menu");
        }}
      >
        <Icon name="chevronDown" size="sm" />
      </button>
      {laterMenu && (
        <SendLaterMenu
          note={
            isTauri()
              ? "This computer has to be on, with WeMailIt running, at that time."
              : undefined
          }
          onClose={closeLaterMenu}
          onPick={(at) => {
            setLaterMenu(false);
            scheduleAt(at).catch((e: unknown) => {
              setLaterError(
                e instanceof Error && e.message ? e.message : "That did not work. Try again.",
              );
            });
          }}
          onCustom={() => {
            setLaterMenu(false);
            setLaterOpen(true);
          }}
        />
      )}
    </>
  ) : null;
  const sendLaterDialog = laterOpen ? (
    <ChooseTimeDialog
      title="Send Later"
      action="Schedule"
      minSeconds={120}
      split={phone}
      onChoose={scheduleAt}
      onClose={() => {
        setLaterOpen(false);
      }}
    />
  ) : null;

  const recipientsText = `${String(total)} ${total === 1 ? "Recipient" : "Recipients"}`;
  const inline = layout === "inline";
  const classes = [
    "composer",
    inline ? "inline" : "",
    layout === "popout" ? "popped" : "",
    phone ? "composer--phone" : "",
  ]
    .filter(Boolean)
    .join(" ");
  const ctx = draft.context;
  const quoteName = ctx ? `${ctx.target.from.name}, ${clock(ctx.target.date)}` : "";
  const chosenPicture = pics.inText.find((p) => p.id === pics.chosen) ?? null;
  /** Over-the-limit problems: shown with the attached files, or with the original's. */
  const attachErrorBlock = (
    <div className="att-error" id={`${id}-atterr`} ref={attachError} role="alert">
      {check && check.problems.length > 0 && (
        <div className="callout bad">
          <Icon name="alert" />
          <div>
            <strong>Attachments Over The Limit</strong>
            {check.problems.map((p) => (
              <p key={p}>{p}</p>
            ))}
          </div>
        </div>
      )}
    </div>
  );
  /** Why the original is not quoted, when it could not be loaded. */
  const quoteFailed = draft.kind === "reply" ? (ctx ? ctx.bodyError : draft.contextError) : null;

  const sendButton = (
    <button
      type="button"
      className={laterStore && !phone ? "btn btn-primary send split-main" : "btn btn-primary send"}
      title={
        // On a phone a tap on a greyed Send shows why it waits (the title is the reason).
        pics.working
          ? "Send is available once the pictures being prepared are in the text."
          : phone
            ? quotePending
              ? "Send is available once the original message has loaded for the quote."
              : check && check.problems.length > 0
                ? "Remove the attachments over the limit first."
                : "Send"
            : "Send (Ctrl+Enter)"
      }
      aria-disabled={
        busy || quotePending || pics.working || (check?.problems.length ?? 0) > 0 || undefined
      }
      {...(quotePending
        ? { "aria-describedby": `${id}-quotewait` }
        : check && check.problems.length > 0
          ? { "aria-describedby": `${id}-atterr` }
          : {})}
      onClick={() => {
        void trySend();
      }}
    >
      <Icon
        name={draft.status === "sending" ? "loader" : "send"}
        size="sm"
        className={draft.status === "sending" ? "spin" : ""}
      />
      <span>{draft.status === "sending" ? "Sending…" : "Send"}</span>
    </button>
  );
  const quoteWait = quotePending && (
    <span className="visually-hidden" id={`${id}-quotewait`}>
      Send is available once the original message has loaded for the quote.
    </span>
  );

  return (
    <section
      ref={root}
      className={classes}
      role="region"
      aria-labelledby={`${id}-title`}
      data-format={draft.format}
      data-status={draft.status}
      data-drag={dragging > 0 ? "true" : "false"}
      onKeyDown={onKeyDown}
      onFocus={(e) => {
        if (!phone) return;
        const t = e.target;
        if (t.closest(".editor")) setWriting(true);
        else if (!t.closest(".fmt")) setWriting(false);
      }}
      onDragEnter={(e) => {
        if (!e.dataTransfer.types.includes("Files") || busy) return;
        e.preventDefault();
        setDragging((n) => n + 1);
      }}
      onDragOver={(e) => {
        if (e.dataTransfer.types.includes("Files")) e.preventDefault();
      }}
      onDragLeave={() => {
        setDragging((n) => Math.max(0, n - 1));
      }}
      onDrop={(e) => {
        if (!e.dataTransfer.types.includes("Files")) return;
        e.preventDefault();
        setDragging(0);
        addFiles(Array.from(e.dataTransfer.files));
      }}
    >
      {dragging > 0 && draft.format === "rich" && !busy && (
        <DropTargets
          onText={(files, at) => {
            // Where it was dropped is where the pictures go (decision 8).
            editor.current?.markDrop(at);
            setDragging(0);
            pics.addPictureFiles(files, true);
          }}
          onAttach={(files) => {
            setDragging(0);
            addFiles(files);
          }}
        />
      )}
      {phone ? (
        <header className="appbar cmp-appbar">
          <button
            type="button"
            className="icon-btn tap"
            aria-label="Back"
            title={saves ? "Back" : "Back (Keeps The Draft)"}
            onClick={back}
          >
            <Icon name="arrowLeft" size="lg" />
          </button>
          <div className="cmp-title-stack">
            <h2 className="appbar-title cmp-title" id={`${id}-title`}>
              {draft.kind === "reply" ? (
                <button
                  type="button"
                  className="cmp-mode-btn"
                  aria-haspopup="dialog"
                  aria-expanded={sheet === "mode"}
                  aria-label={`${composerTitle(draft)}, Change Reply Mode`}
                  disabled={busy}
                  onClick={() => {
                    setSheet("mode");
                  }}
                >
                  <span className="appbar-name">{composerTitle(draft)}</span>
                  <Icon name="chevronDown" size="sm" />
                </button>
              ) : (
                <span className="appbar-name">{composerTitle(draft)}</span>
              )}
            </h2>
            {/* The indicator is the app bar's second line (drafts.html, view 8). */}
            <DraftIndicator
              draft={draft}
              account={account}
              online={online}
              phone
              onTryAgain={tryAgain}
            />
          </div>
          <button
            type="button"
            className="icon-btn tap"
            aria-label="Attach Files"
            title="Attach Files"
            disabled={busy}
            onClick={() => fileInput.current?.click()}
          >
            <Icon name="clip" size="lg" />
          </button>
          <button
            ref={moreRef}
            type="button"
            className="icon-btn tap"
            aria-label="More"
            title="More"
            aria-haspopup="dialog"
            aria-expanded={sheet === "more"}
            onClick={() => {
              setSheet("more");
            }}
          >
            <Icon name="moreV" size="lg" />
          </button>
          {draft.status !== "maybe" && sendButton}
        </header>
      ) : (
        <header className="cmp-head">
          <h2 className={inline ? "cmp-title visually-hidden" : "cmp-title"} id={`${id}-title`}>
            {composerTitle(draft)}
          </h2>
          {draft.kind === "reply" && (
            <>
              <div className="segmented" role="group" aria-label="Reply Mode">
                {MODES.map((m) => (
                  <button
                    key={m.mode}
                    type="button"
                    aria-pressed={draft.mode === m.mode}
                    disabled={busy}
                    onClick={() => {
                      setMode(m.mode);
                    }}
                  >
                    {m.label}
                  </button>
                ))}
              </div>
              <span className="ctx-note">In This Conversation</span>
            </>
          )}
          {draft.opened && <span className="ctx-note">Draft · Opened From Drafts</span>}
          <span className="spacer" />
          <button
            type="button"
            className="icon-btn"
            aria-label={layout === "popout" ? "Dock In Main Window" : "Open In Separate Window"}
            title={
              layout === "popout" ? "Dock In Main Window" : "Open In Separate Window (Shift+Ctrl+O)"
            }
            onClick={togglePop}
          >
            <Icon name={layout === "popout" ? "dock" : "popout"} />
          </button>
          <button
            type="button"
            className="icon-btn"
            aria-label="Close"
            title="Close (Escape)"
            disabled={draft.status === "sending"}
            onClick={requestClose}
          >
            <Icon name="x" />
          </button>
        </header>
      )}

      {draft.status === "sending" ? (
        <div className="cmp-banners">
          <div className="callout busy" role="status">
            <Icon name="loader" />
            <div>
              <strong>Sending To {recipientsText}…</strong>
              <p>
                Handing over {sizeLabel(draft.sendingBytes)} to your mail server. The message cannot
                be edited while it is being sent.
              </p>
            </div>
          </div>
        </div>
      ) : (
        (draft.banner ?? quoteFailed) && (
          <div className="cmp-banners">
            {quoteFailed && (
              <div className="callout warn" role="status">
                <Icon name="alert" />
                <div>
                  <strong>
                    {draft.mode === "forward"
                      ? "The Original Message Is Not Included"
                      : "The Quoted Message Is Not Included"}
                  </strong>
                  <p>The original could not be loaded: {quoteFailed}</p>
                  <p>You can still send this message. It goes out without the original.</p>
                </div>
              </div>
            )}
            {draft.banner && <BannerView banner={draft.banner} address={account?.address ?? ""} />}
          </div>
        )
      )}
      {readOnly && (
        <div className="cmp-readonly">
          <div className="callout warn" role="note">
            <Icon name="alert" />
            <div>
              <strong>This Draft Opens To Read Only</strong>
              <p>
                It is encrypted or signed in a way WeMailIt cannot rebuild, so it cannot be edited
                or sent here. It stays in Drafts as it is.
              </p>
            </div>
          </div>
        </div>
      )}
      {saves &&
        draft.status === "editing" &&
        (draft.server.folderMissing ||
          draft.server.state === "full" ||
          draft.server.note ||
          missing.length > 0) && (
          <div className="cmp-banners">
            {missing.length > 0 && (
              <div className="callout bad" role="alert">
                <Icon name="alert" />
                <div>
                  <strong>
                    {missing.length === 1
                      ? "A File Could Not Be Included"
                      : "Some Files Could Not Be Included"}
                  </strong>
                  <p>{missingFilesText(missing)}</p>
                </div>
              </div>
            )}
            {draft.server.folderMissing && (
              <FolderMissingNote draft={draft} host={hostOf(account)} />
            )}
            {draft.server.state === "full" && !draft.server.folderMissing && (
              <MailboxFullNote
                host={hostOf(account)}
                bytes={textBytes + (check?.attachmentBytes ?? 0)}
                onTryAgain={tryAgain}
              />
            )}
            {draft.server.note === "newer" &&
            draft.server.otherCopyId !== null &&
            compose.choosesCopies ? (
              <ChangedElsewhereBanner
                choosing={choosing}
                error={compare === null ? choiceError : null}
                compareRef={compareRef}
                onKeepBoth={() => {
                  setChoiceError(null);
                  compose.keepBoth(draftKey);
                  setRefocus((n) => n + 1);
                }}
                onKeepMine={() => {
                  void chooseCopy("mine", undefined);
                }}
                onUseOther={() => {
                  void chooseCopy("other", undefined);
                }}
                onCompare={() => {
                  setChoiceError(null);
                  void openCompare(false);
                }}
              />
            ) : draft.server.note ? (
              <ElsewhereNote
                note={draft.server.note}
                onOpenOther={
                  draft.server.note === "newer" && draft.server.otherCopyId !== null
                    ? () => {
                        compose.openDraftsFolder(
                          draft.accountId,
                          draft.server.folderId,
                          draft.server.otherCopyId,
                        );
                      }
                    : null
                }
                onDismiss={() => {
                  update(draftKey, (d) => ({
                    ...d,
                    server: { ...d.server, note: null, otherCopyId: null },
                  }));
                }}
              />
            ) : null}
          </div>
        )}
      {compare !== null && draft.server.otherCopyId !== null && (
        <CompareCopiesDialog
          draft={draft}
          state={compare}
          choosing={choosing}
          error={choiceError}
          sheet={phone}
          focusTitle={compareFocus}
          onKeepBoth={() => {
            compareRead.current += 1;
            setCompare(null);
            setChoiceError(null);
            compose.keepBoth(draftKey);
            setRefocus((n) => n + 1);
          }}
          onKeepMine={() => {
            void chooseCopy("mine", compare.status === "ready" ? compare.other : undefined);
          }}
          onUseOther={() => {
            if (compare.status === "ready") void chooseCopy("other", compare.other);
          }}
          onCancel={() => {
            if (choosing !== null) return;
            compareRead.current += 1;
            setCompare(null);
            setChoiceError(null);
            // Not Now: back to Compare Copies in the banner.
            compareRef.current?.focus();
          }}
        />
      )}

      <fieldset className="cmp-fields" disabled={busy}>
        <legend className="visually-hidden">Sender, Recipients And Subject</legend>
        <div className="frow">
          <label htmlFor={`${id}-from`}>From</label>
          <div className="from-wrap">
            <button
              type="button"
              className="acct-pick"
              id={`${id}-from`}
              data-acct={account?.color === 2 ? "2" : "1"}
              aria-haspopup="listbox"
              aria-expanded={fromOpen}
              aria-controls={`${id}-fromlist`}
              title="Choose The Account To Send From"
              onClick={() => {
                setFromOpen((o) => !o);
              }}
            >
              <span className="nm">{account?.name}</span>
              <span className="ad">{account?.address}</span>
              <span className="server-badge">IMAP</span>
              <Icon name="chevronDown" size="sm" />
            </button>
            {fromOpen && phone && (
              <Sheet
                title="Send From"
                onClose={() => {
                  setFromOpen(false);
                }}
              >
                {compose.accounts.map((a) => (
                  <SheetItem
                    key={a.id}
                    icon={a.id === draft.accountId ? "check" : "mail"}
                    label={`${a.name} · ${a.address}`}
                    hint={a.id === draft.accountId ? "Current" : undefined}
                    onClick={() => {
                      setFrom(a.id);
                      setFromOpen(false);
                    }}
                  />
                ))}
              </Sheet>
            )}
            {fromOpen && !phone && (
              <div className="menu cmp-menu">
                <div className="menu-cap" aria-hidden="true">
                  Send From
                </div>
                <ul role="listbox" id={`${id}-fromlist`} aria-label="Send From">
                  {compose.accounts.map((a) => (
                    <li
                      key={a.id}
                      className="opt acct"
                      data-acct={a.color === 2 ? "2" : "1"}
                      role="option"
                      aria-selected={a.id === draft.accountId}
                      tabIndex={-1}
                      ref={(el) => {
                        if (el && a.id === draft.accountId) el.focus();
                      }}
                      onClick={() => {
                        setFrom(a.id);
                        setFromOpen(false);
                      }}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          setFrom(a.id);
                          setFromOpen(false);
                        } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                          e.preventDefault();
                          const li = e.currentTarget;
                          const next =
                            e.key === "ArrowDown"
                              ? (li.nextElementSibling ?? li.parentElement?.firstElementChild)
                              : (li.previousElementSibling ?? li.parentElement?.lastElementChild);
                          (next as HTMLElement | null | undefined)?.focus();
                        } else if (e.key === "Escape") {
                          e.preventDefault();
                          e.stopPropagation();
                          setFromOpen(false);
                        }
                      }}
                    >
                      <Icon name="check" size="sm" className="chk" />
                      <span>
                        {a.name}
                        <span className="sub2">{a.address}</span>
                      </span>
                      <span className="server-badge">IMAP</span>
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </div>
        </div>
        <RecipientField
          ref={toField}
          id={`${id}-to`}
          label="To"
          recipients={draft.to}
          onChange={setList("to")}
          disabled={busy}
          room={room}
          onTooMany={() => {
            setTooMany("to");
          }}
          error={errorFor("to")}
          placeholder="Add Recipients"
          suggest={suggest}
          present={leaveOut}
          mine={mine}
          completion={completion}
          tools={
            <span className="row-tools">
              {!draft.showCc && (
                <button
                  type="button"
                  className="btn btn-ghost btn-sm"
                  title="Add Cc Recipients"
                  onClick={() => {
                    change((d) => ({ ...d, showCc: true }));
                    setTimeout(() => fields.cc.current?.focus(), 0);
                  }}
                >
                  Cc
                </button>
              )}
              {!draft.showBcc && (
                <button
                  type="button"
                  className="btn btn-ghost btn-sm"
                  title="Add Bcc Recipients"
                  onClick={() => {
                    change((d) => ({ ...d, showBcc: true }));
                    setTimeout(() => fields.bcc.current?.focus(), 0);
                  }}
                >
                  Bcc
                </button>
              )}
            </span>
          }
        />
        <LinkLine
          draft={draft}
          onOpenOriginal={() => {
            setOriginalOpen(true);
          }}
        />
        {(draft.showCc || draft.cc.length > 0) && (
          <RecipientField
            ref={ccField}
            id={`${id}-cc`}
            label="Cc"
            recipients={draft.cc}
            onChange={setList("cc")}
            disabled={busy}
            room={room}
            onTooMany={() => {
              setTooMany("cc");
            }}
            error={errorFor("cc")}
            suggest={suggest}
            present={leaveOut}
            mine={mine}
            completion={completion}
            help={
              draft.kind === "reply" && draft.mode === "replyAll" && account ? (
                <p className="help">Everyone on the original except you ({account.address}).</p>
              ) : undefined
            }
          />
        )}
        {(draft.showBcc || draft.bcc.length > 0) && (
          <RecipientField
            ref={bccField}
            id={`${id}-bcc`}
            label="Bcc"
            recipients={draft.bcc}
            onChange={setList("bcc")}
            disabled={busy}
            room={room}
            onTooMany={() => {
              setTooMany("bcc");
            }}
            error={errorFor("bcc")}
            suggest={suggest}
            present={leaveOut}
            mine={mine}
            completion={completion}
            help={
              <p className="help">
                Bcc recipients get the message without the other recipients seeing them.
              </p>
            }
          />
        )}
        <div className="frow subj-row">
          <label htmlFor={`${id}-subj`}>Subject</label>
          <input
            className="subj"
            id={`${id}-subj`}
            type="text"
            placeholder="Add A Subject"
            maxLength={998}
            value={draft.subject}
            onChange={(e) => {
              const subject = e.target.value;
              change((d) => ({ ...d, subject }));
            }}
          />
        </div>
      </fieldset>

      {!busy && !phone && (
        <FormatToolbar
          format={draft.format}
          disabled={busy}
          onFormat={setFormat}
          onCommand={(command) => {
            editor.current?.focus();
            if (command === "link") {
              setLinkText(editor.current?.selectedText() ?? "");
              setDialog("link");
              return;
            }
            runCommand(command);
            change((d) => d);
          }}
          onInsertPicture={() => {
            pictureInput.current?.click();
          }}
          onPastePicture={() => {
            void pics.pastePicture();
          }}
          extra={sigs.toolbarExtra}
        />
      )}
      {sigs.noteBar}

      <div className="cmp-scroll">
        <span className="visually-hidden" id={`${id}-bodylbl`}>
          Message Body
        </span>
        {pics.note && (
          <PictureNoteBar
            note={pics.note}
            onUndo={pics.undoRemove}
            onAttach={pics.attachOffered}
            onRetry={pics.retryLoad}
            onClose={() => {
              pics.setNote(null);
            }}
          />
        )}
        {check?.overTotal && pics.inText.length > 0 && !busy && (
          <div className="callout bad pic-note" role="alert">
            <Icon name="alert" />
            <div>
              <strong>Message Over The Limit</strong>
              <p>
                The pictures in the text count towards the {sizeLabel(limits?.maxMessageBytes ?? 0)}{" "}
                a message can be. Make them smaller, or remove some. Send is off until it fits.
              </p>
            </div>
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              disabled={pics.working}
              onClick={() => {
                void pics.makeAllSmaller();
              }}
            >
              {pics.working ? "Making Them Smaller…" : "Make All Pictures Smaller"}
            </button>
          </div>
        )}
        {draft.format === "rich" && !busy && (
          <PictureList
            pictures={pics.inText}
            chosen={pics.chosen}
            onChoose={(picture) => {
              editor.current?.choosePicture(picture);
            }}
          />
        )}
        {chosenPicture && !busy && (
          <PictureBar
            picture={chosenPicture}
            loaded={draft.pictures.some((p) => p.id === chosenPicture.id && p.blob !== null)}
            keepDetails={pics.pictureOf(chosenPicture.id)?.keepDetails === true}
            onKeepDetails={(keep) => {
              pics.setKeepDetails(chosenPicture.id, keep);
            }}
            onSize={(size) => {
              pics.setSize(chosenPicture.id, size);
            }}
            onDescribe={() => {
              pics.setDescribing(chosenPicture);
            }}
            onAttach={() => {
              pics.attachInstead(chosenPicture.id);
            }}
            onRemove={() => {
              pics.remove(chosenPicture.id);
            }}
            onDone={() => {
              editor.current?.choosePicture(null);
              editor.current?.focus();
            }}
          />
        )}
        <Editor
          // A new draft in this composer (Use The Other Copy) starts a new editor.
          key={draft.uid}
          ref={editor}
          id={`${id}-body`}
          labelId={`${id}-bodylbl`}
          initial={draft.body}
          format={draft.format}
          disabled={busy}
          onChange={(body) => {
            change((d) => ({ ...d, body }));
          }}
          onLinkRequest={() => {
            setLinkText(editor.current?.selectedText() ?? "");
            setDialog("link");
          }}
          onFiles={addFiles}
          pictures={pics.editorPictures}
          onPictureFiles={pics.addPictureFiles}
          onLeftOut={(remote, other) => {
            pics.setNote({ kind: "leftOut", remote, other });
          }}
          onPictureSelect={pics.setChosen}
          onPictureRemoved={pics.removedByKey}
        />
        {sigs.region}

        {draft.kind === "reply" && ctx && (
          <div className="quoted-wrap">
            <button
              type="button"
              className="quote-toggle"
              aria-expanded={quoteOpen}
              aria-controls={`${id}-quoted`}
              onClick={() => {
                setQuoteOpen((o) => !o);
              }}
            >
              <Icon name="chevronDown" size="sm" />
              <span>
                {quoteOpen
                  ? draft.mode === "forward"
                    ? "Hide Forwarded Message"
                    : "Hide Quoted Message"
                  : draft.mode === "forward"
                    ? "Show Forwarded Message"
                    : "Show Quoted Message"}
              </span>
              <span aria-hidden="true">· {quoteName}</span>
            </button>
            <blockquote className="quoted" id={`${id}-quoted`} hidden={!quoteOpen}>
              {draft.mode === "forward" ? (
                <>
                  <p className="qhead">Forwarded Message</p>
                  <dl>
                    {forwardRows(ctx.target, ctx.subject, now).map(([k, v]) => (
                      <div key={k} className="qrow">
                        <dt>{k}</dt>
                        <dd>{v}</dd>
                      </div>
                    ))}
                  </dl>
                </>
              ) : (
                <p className="qhead">{quoteHead(draft.mode, ctx.target, now)[0]}</p>
              )}
              {ctx.body ? (
                previewText(ctx.body)
                  .split("\n")
                  .map((line, i) => <p key={i}>{line === "" ? " " : line}</p>)
              ) : ctx.bodyError ? (
                <p className="error">
                  The original could not be loaded, so it is not included: {ctx.bodyError}
                </p>
              ) : (
                <p>Loading the original…</p>
              )}
            </blockquote>
          </div>
        )}

        {(draft.files.length > 0 || remoteFiles.length > 0) && (
          <section className="cmp-attach" aria-labelledby={`${id}-atth`}>
            <div className="att-head">
              <Icon name="clip" size="sm" />
              <h3 id={`${id}-atth`}>Attachments</h3>
              {limits && check ? (
                <>
                  <span className={check.overTotal ? "att-total over" : "att-total"}>
                    {draft.files.length + remoteFiles.length}{" "}
                    {draft.files.length + remoteFiles.length === 1 ? "file" : "files"} ·{" "}
                    {sizeLabel(check.totalBytes)} of {sizeLabel(limits.maxMessageBytes)}
                  </span>
                  <Meter
                    value={check.totalBytes}
                    max={limits.maxMessageBytes}
                    over={check.overTotal || check.tooLarge.length > 0}
                  />
                </>
              ) : (
                <span className="att-total">
                  {compose.limits.status === "error"
                    ? "Limits could not be loaded"
                    : "Checking limits…"}
                </span>
              )}
            </div>
            <ul className="attach-strip" aria-label="Attached Files">
              {remoteFiles.map((f) => {
                const badge = fileBadge(f.name);
                const gone = missing.includes(f);
                return (
                  <li key={`saved-${String(f.index)}`} className={gone ? "attach bad" : "attach"}>
                    <span className={`file-badge file-${badge.tone}`} aria-hidden="true">
                      {badge.label}
                    </span>
                    <span className="finfo">
                      <span className="fname" title={f.name}>
                        {f.name}
                      </span>
                      <span className="fsize">
                        {sizeLabel(f.size)} · {gone ? "Not In Drafts Any More" : "In Drafts"}
                      </span>
                    </span>
                    {!busy && (
                      <button
                        type="button"
                        className="icon-btn"
                        aria-label={`Remove ${f.name}`}
                        title="Remove"
                        onClick={() => {
                          change((d) => ({
                            ...d,
                            server: {
                              ...d.server,
                              files: d.server.files.filter(
                                (x) => !(x.origin === "remote" && x.index === f.index),
                              ),
                            },
                          }));
                        }}
                      >
                        <Icon name="x" size="sm" />
                      </button>
                    )}
                  </li>
                );
              })}
              {draft.files.map((f) => {
                const badge = fileBadge(f.file.name);
                const over = check?.tooLarge.includes(f) ?? false;
                return (
                  <li key={f.id} className={over ? "attach bad" : "attach"}>
                    <span className={`file-badge file-${badge.tone}`} aria-hidden="true">
                      {badge.label}
                    </span>
                    <span className="finfo">
                      <span className="fname" title={f.file.name}>
                        {f.file.name}
                      </span>
                      <span className="fsize">
                        {sizeLabel(f.file.size)}
                        {over ? " · Too Large" : ""}
                      </span>
                    </span>
                    {!busy && (
                      <button
                        type="button"
                        className="icon-btn"
                        aria-label={`Remove ${f.file.name}`}
                        title="Remove"
                        onClick={() => {
                          removeFile(f);
                        }}
                      >
                        <Icon name="x" size="sm" />
                      </button>
                    )}
                  </li>
                );
              })}
            </ul>
            {attachErrorBlock}
          </section>
        )}

        {forwarding && origAttachments.length > 0 && (
          <fieldset className="fwd-att" disabled={busy}>
            <legend>Include Attachments From The Original</legend>
            <div className="fwd-list">
              {origAttachments.map((a, i) => {
                const name = safeFileName(a.fileName);
                const badge = fileBadge(name);
                const over = check?.forwardedTooLarge.some((f) => f.id === a.id) ?? false;
                return (
                  <div key={a.id} className={over ? "fwd-check bad" : "fwd-check"}>
                    <input
                      type="checkbox"
                      id={`${id}-of${String(i)}`}
                      // Named by the file, plus "Too Large" when it blocks Send.
                      aria-labelledby={
                        over
                          ? `${id}-of${String(i)}-name ${id}-of${String(i)}-big`
                          : `${id}-of${String(i)}-name`
                      }
                      checked={forwardIncluded(draft, a.id)}
                      onChange={() => {
                        toggleForwarded(a.id);
                      }}
                    />
                    <span className={`file-badge file-${badge.tone}`} aria-hidden="true">
                      {badge.label}
                    </span>
                    <label htmlFor={`${id}-of${String(i)}`} id={`${id}-of${String(i)}-name`}>
                      {name}
                    </label>
                    <span className="fsize">
                      {sizeLabel(a.sizeBytes)}
                      {pictureIds.has(a.id) && " · Picture Shown In The Text"}
                      {over && <span id={`${id}-of${String(i)}-big`}> · Too Large</span>}
                    </span>
                  </div>
                );
              })}
            </div>
            {pictureIds.size > 0 && (
              <p className="fwd-total">
                The original&apos;s pictures are sent as files. Small pictures such as logos start
                unticked.
              </p>
            )}
            <p className="fwd-total">
              {forwardedFiles.length} of {origAttachments.length} included
              {check
                ? ` · All files ${sizeLabel(check.attachmentBytes)} of ${sizeLabel(limits?.maxMessageBytes ?? 0)}`
                : ""}
            </p>
            {draft.files.length === 0 && attachErrorBlock}
          </fieldset>
        )}
      </div>

      {!busy && phone && writing && (
        <FormatToolbar
          phone
          format={draft.format}
          disabled={busy}
          onFormat={setFormat}
          onCommand={(command) => {
            editor.current?.focus();
            if (command === "link") {
              setLinkText(editor.current?.selectedText() ?? "");
              setDialog("link");
              return;
            }
            runCommand(command);
            change((d) => d);
          }}
          onInsertPicture={() => {
            pictureInput.current?.click();
          }}
          onPastePicture={() => {
            void pics.pastePicture();
          }}
        />
      )}

      <input
        ref={fileInput}
        type="file"
        multiple
        hidden
        tabIndex={-1}
        aria-hidden="true"
        onChange={(e) => {
          addFiles(Array.from(e.target.files ?? []));
          e.target.value = "";
        }}
      />
      <input
        ref={pictureInput}
        type="file"
        accept="image/png,image/jpeg,image/gif,image/webp"
        multiple
        hidden
        tabIndex={-1}
        aria-hidden="true"
        onChange={(e) => {
          pics.addPictureFiles(Array.from(e.target.files ?? []));
          e.target.value = "";
        }}
      />
      {pics.waiting.length > 0 && (
        <LargePhotoDialog waiting={pics.waiting} onAnswer={pics.answerLarge} />
      )}
      {pics.describing && (
        <DescriptionDialog
          picture={pics.describing}
          onSave={(alt) => {
            const p = pics.describing;
            pics.setDescribing(null);
            if (p) pics.setDescription(p.id, alt);
            backToDescribe();
          }}
          onCancel={() => {
            pics.setDescribing(null);
            backToDescribe();
          }}
        />
      )}
      {pics.plainAsked && (
        <ConfirmDialog
          title="Switch To Plain Text?"
          sheet={phone}
          text={`Plain text cannot show pictures. ${
            pics.inText.length === 1
              ? "The picture becomes an attachment"
              : `The ${String(pics.inText.length)} pictures become attachments`
          }, and ${pics.inText.length === 1 ? "its description stays" : "their descriptions stay"} in the text. Formatting is removed too.${
            pics.plainKeepsDetails
              ? ` Attachments are sent as they are: location and camera details are not removed from ${pics.inText.length === 1 ? "it" : "them"}.`
              : ""
          }`}
          onCancel={() => {
            pics.answerPlain(false);
          }}
        >
          <button
            type="button"
            className="btn btn-ghost"
            data-autofocus
            onClick={() => {
              pics.answerPlain(false);
            }}
          >
            Keep Formatting
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => {
              pics.answerPlain(true);
            }}
          >
            Switch To Plain Text
          </button>
        </ConfirmDialog>
      )}
      {pics.attachAsking && (
        <ConfirmDialog
          title="Attach As A File?"
          sheet={phone}
          text={`${pics.attachAsking.name} is taken out of the text and attached as a file. Attachments are sent as they are: its location and camera details are not removed.`}
          onCancel={() => {
            pics.answerAttach(false);
          }}
        >
          <button
            type="button"
            className="btn btn-ghost"
            data-autofocus
            onClick={() => {
              pics.answerAttach(false);
            }}
          >
            Keep It In The Text
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => {
              pics.answerAttach(true);
            }}
          >
            Attach As File
          </button>
        </ConfirmDialog>
      )}
      {phone && quoteWait}

      {scheduledNote}
      {leavePausedDialog}
      {timePassedDialog}
      {phone && sendLaterDialog}
      {phone && laterError !== null && (
        <p className="later-problem" role="alert">
          {laterError}
        </p>
      )}
      <footer className="cmp-actions">
        {draft.status === "maybe" ? (
          <>
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                compose.openSentFolder(draft.accountId);
                close();
              }}
            >
              <Icon name="send" size="sm" />
              Open Sent Folder
            </button>
            <button type="button" className="btn btn-ghost" onClick={close}>
              Close
            </button>
          </>
        ) : phone ? null : (
          <>
            {laterStore ? (
              <span className="split">
                {sendButton}
                {sendLaterArrow}
              </span>
            ) : (
              sendButton
            )}
            {sendLaterDialog}
            {laterError !== null && (
              <span className="later-problem" role="alert">
                {laterError}
              </span>
            )}
            {quoteWait}
            <button
              type="button"
              className="btn btn-secondary"
              disabled={busy}
              title={
                limits
                  ? `Attach Files: up to ${String(limits.maxAttachments)} files, ${sizeLabel(limits.maxAttachmentBytes)} each, ${sizeLabel(limits.maxMessageBytes)} in total. You can also drag files into the message.`
                  : "Attach Files. You can also drag files into the message."
              }
              onClick={() => fileInput.current?.click()}
            >
              <Icon name="clip" size="sm" />
              Attach
            </button>
          </>
        )}
        <span className="spacer" />
        {pics.inText.length > 0 && draft.format === "rich" && limits && check && (
          // Pictures count towards the message limit with the attachments (decision 13).
          <span className={check.overTotal ? "size-line over" : "size-line"}>
            {pics.inText.length === 1
              ? "1 picture in the text"
              : `${String(pics.inText.length)} pictures in the text`}{" "}
            · Message {sizeLabel(check.totalBytes)} of {sizeLabel(limits.maxMessageBytes)}
          </span>
        )}
        {draft.status === "editing" && !phone && (
          <span className="hint" aria-hidden="true">
            <span className="kbd">Ctrl+Enter</span>Send{" "}
            {saves && (
              <>
                <span className="kbd">Ctrl+S</span>Save Draft{" "}
              </>
            )}
            <span className="kbd">Esc</span>Close
          </span>
        )}
        {!phone && (
          <DraftIndicator
            draft={draft}
            account={account}
            online={online}
            phone={false}
            onTryAgain={tryAgain}
          />
        )}
        <DraftAnnouncer draft={draft} />
        {draft.status !== "maybe" && !phone && (
          <button
            type="button"
            className="btn btn-ghost btn-danger"
            aria-label="Discard"
            title={saves ? "Move This Draft To Trash" : "Discard This Message"}
            disabled={draft.status !== "editing"}
            onClick={discard}
          >
            <Icon name="trash" size="sm" />
            <span className="lbl-opt">Discard</span>
          </button>
        )}
      </footer>

      {phone && sheet === "mode" && draft.kind === "reply" && (
        <Sheet
          title="Reply Mode"
          onClose={() => {
            setSheet(null);
          }}
        >
          {MODES.map((m) => (
            <SheetItem
              key={m.mode}
              icon={m.mode}
              label={m.label}
              hint={draft.mode === m.mode ? "Current" : undefined}
              onClick={() => {
                setMode(m.mode);
                setSheet(null);
              }}
            />
          ))}
        </Sheet>
      )}
      {phone && sheet === "more" && (
        <Sheet
          title="Message Options"
          returnFocusTo={moreRef}
          onClose={() => {
            setSheet(null);
          }}
        >
          {laterStore && (
            // Send Later is the first item of More on a phone (D30).
            <SheetItem
              icon="clock"
              label="Send Later"
              disabled={laterBlocked}
              onClick={() => {
                setSheet(null);
                openSendLater("dialog");
              }}
            />
          )}
          <SheetItem
            icon="bold"
            label="Formatted"
            hint={draft.format === "rich" ? "Current" : undefined}
            disabled={busy}
            onClick={() => {
              setFormat("rich");
              setSheet(null);
            }}
          />
          <SheetItem
            icon="notes"
            label="Plain Text"
            hint={draft.format === "plain" ? "Current" : undefined}
            disabled={busy}
            onClick={() => {
              setFormat("plain");
              setSheet(null);
            }}
          />
          {sigs.moreItems(() => {
            setSheet(null);
          })}
          <div className="sheet-sep" role="separator" />
          {saves && (
            <SheetItem
              icon="draft"
              label="Save Draft"
              disabled={busy}
              onClick={() => {
                setSheet(null);
                compose.saveDraft(draftKey, true);
              }}
            />
          )}
          <SheetItem
            icon="trash"
            label={saves ? "Discard Draft" : "Discard"}
            danger
            disabled={draft.status !== "editing"}
            onClick={() => {
              setSheet(null);
              discard();
            }}
          />
        </Sheet>
      )}

      {!phone && (
        <div className="dropzone" aria-hidden="true">
          <div>
            <Icon name="upload" />
            <strong>Drop Files To Attach</strong>
            <span>
              {limits
                ? `Up to ${sizeLabel(limits.maxAttachmentBytes)} per file and ${sizeLabel(limits.maxMessageBytes)} per message.`
                : "Drop the files anywhere in the message."}
            </span>
          </div>
        </div>
      )}

      {sigs.phoneSheets}
      {sigs.dialogs}
      {/* What Keep My Copy or Use The Other Copy came to, with Undo (round two). */}
      <DraftToastView draftKey={draftKey} />
      {dialog === "subject" && (
        <ConfirmDialog
          sheet={phone}
          title="Send Without A Subject?"
          text="Recipients will see “(No Subject)”. Messages without a subject are easy to miss."
          onCancel={() => {
            setDialog(null);
          }}
        >
          <button
            type="button"
            className="btn btn-ghost"
            onClick={() => {
              setDialog(null);
              void trySend({ skipSubject: true });
            }}
          >
            Send Anyway
          </button>
          <button
            type="button"
            className="btn btn-primary"
            data-autofocus
            onClick={() => {
              setDialog(null);
              root.current?.querySelector<HTMLInputElement>(".subj")?.focus();
            }}
          >
            Add A Subject
          </button>
        </ConfirmDialog>
      )}
      {dialog === "attach" && (
        <ConfirmDialog
          sheet={phone}
          title="Send Without An Attachment?"
          text={`Your message says “${mention}”, but no files are attached.`}
          onCancel={() => {
            setDialog(null);
          }}
        >
          <button
            type="button"
            className="btn btn-ghost"
            onClick={() => {
              setDialog(null);
              void trySend({ skipSubject: true, skipAttach: true });
            }}
          >
            Send Anyway
          </button>
          <button
            type="button"
            className="btn btn-primary"
            data-autofocus
            onClick={() => {
              setDialog(null);
              fileInput.current?.click();
            }}
          >
            <Icon name="clip" size="sm" />
            Attach Files
          </button>
        </ConfirmDialog>
      )}
      {dialog === "discard" && (
        <ConfirmDialog
          sheet={phone}
          title="Discard This Message?"
          text="It is removed from this tab. This cannot be undone."
          onCancel={() => {
            setDialog(null);
          }}
        >
          <button type="button" className="btn btn-danger-solid" onClick={close}>
            Discard
          </button>
          <button
            type="button"
            className="btn btn-primary"
            data-autofocus
            onClick={() => {
              setDialog(null);
              editor.current?.focus();
            }}
          >
            Keep Editing
          </button>
        </ConfirmDialog>
      )}
      {dialog === "close" && (
        <ConfirmDialog
          sheet={phone}
          title="Save This Draft?"
          text={
            <>
              {closeText(draft)}{" "}
              {online
                ? "Your latest changes are not in Drafts yet."
                : "You are offline. Save Draft keeps it on this device and puts it in Drafts when the connection is back."}
              <span className="close-lines">
                <span>
                  {online ? (
                    <>
                      <b>Save Draft</b> keeps it in Drafts on {hostOf(account)}, for every device.
                    </>
                  ) : (
                    <>
                      <b>Save Draft</b> keeps it in Drafts (on this device until you are online).
                    </>
                  )}
                </span>
                <span>
                  {online || draft.server.savedCopyId !== null ? (
                    <>
                      <b>Discard Draft</b> moves it to Trash. You can get it back from there.
                    </>
                  ) : (
                    <>
                      <b>Discard Draft</b> throws it away; Undo brings it back for a few seconds.
                    </>
                  )}
                </span>
              </span>
            </>
          }
          onCancel={() => {
            setDialog(null);
          }}
        >
          {phone ? (
            <>
              <button
                type="button"
                className="btn btn-primary"
                data-autofocus
                onClick={() => {
                  compose.saveAndClose(draftKey);
                }}
              >
                Save Draft
              </button>
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => {
                  setDialog(null);
                }}
              >
                Keep Writing
              </button>
              <button
                type="button"
                className="btn btn-danger-solid"
                onClick={() => {
                  setDialog(null);
                  compose.discardDraft(draftKey);
                }}
              >
                Discard Draft
              </button>
            </>
          ) : (
            <>
              <button
                type="button"
                className="btn btn-danger-solid"
                onClick={() => {
                  setDialog(null);
                  compose.discardDraft(draftKey);
                }}
              >
                Discard Draft
              </button>
              <span className="spacer" />
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => {
                  setDialog(null);
                  editor.current?.focus();
                }}
              >
                Keep Writing
              </button>
              <button
                type="button"
                className="btn btn-primary"
                data-autofocus
                onClick={() => {
                  compose.saveAndClose(draftKey);
                }}
              >
                Save Draft
              </button>
            </>
          )}
        </ConfirmDialog>
      )}
      {dialog === "closeFailed" && (
        <ConfirmDialog
          sheet={phone}
          title="Could Not Save This Draft"
          text={
            <>
              {draft.server.reason ?? `${hostOf(account)} did not answer.`} Your text is still here,
              on this device.
            </>
          }
          onCancel={() => {
            setDialog(null);
          }}
        >
          <button
            type="button"
            className="btn btn-danger-solid"
            onClick={() => {
              setDialog(null);
              compose.discardDraft(draftKey);
            }}
          >
            Discard Draft
          </button>
          {!phone && <span className="spacer" />}
          <button
            type="button"
            className="btn btn-ghost"
            data-autofocus={missing.length > 0 || draft.server.folderMissing || undefined}
            onClick={() => {
              setDialog(null);
              editor.current?.focus();
            }}
          >
            Keep Writing
          </button>
          {missing.length === 0 && !draft.server.folderMissing && (
            <button
              type="button"
              className="btn btn-primary"
              data-autofocus
              onClick={() => {
                compose.saveAndClose(draftKey);
              }}
            >
              Try Again
            </button>
          )}
        </ConfirmDialog>
      )}
      {originalOpen && draft.opened?.link?.messageId && (
        <OriginalDialog
          messageId={draft.opened.link.messageId}
          phone={phone}
          onClose={() => {
            setOriginalOpen(false);
          }}
        />
      )}
      {dialog === "link" && (
        <LinkDialog
          sheet={phone}
          initialText={linkText}
          onCancel={() => {
            setDialog(null);
            editor.current?.focus();
          }}
          onInsert={(linkLabel, href) => {
            setDialog(null);
            editor.current?.insertLink(linkLabel, href);
          }}
        />
      )}
    </section>
  );
}

function Meter({ value, max, over }: { value: number; max: number; over: boolean }) {
  const fill = useRef<HTMLSpanElement>(null);
  const percent = max > 0 ? Math.min(100, (value / max) * 100) : 0;
  // Dynamic sizes go through the CSSOM (the CSP allows no inline styles).
  useEffect(() => {
    fill.current?.style.setProperty("width", `${percent.toFixed(1)}%`);
  }, [percent]);
  return (
    <span
      className={over ? "meter over" : "meter"}
      role="meter"
      aria-label="Message Size Used"
      aria-valuemin={0}
      aria-valuemax={Math.round(max / 1024)}
      aria-valuenow={Math.round(value / 1024)}
      aria-valuetext={`${sizeLabel(value)} of ${sizeLabel(max)}`}
    >
      <span ref={fill} />
    </span>
  );
}

function BannerView({ banner, address }: { banner: Banner; address: string }) {
  switch (banner.kind) {
    case "maybe":
      return (
        <div className="callout warn" role="alert">
          <Icon name="alert" />
          <div>
            <strong>May Have Been Sent</strong>
            <p>
              {banner.cause === "server"
                ? "The connection dropped after the message was handed to your mail server, so WeMailIt cannot tell whether it was delivered."
                : "The connection to the WeMailIt server was lost while sending, so WeMailIt cannot tell whether the message went out."}
            </p>
            <p>
              Before sending anything again, look for it in the Sent folder. If it is not there it
              may still have been delivered, because the copy is saved only after sending finishes —
              check with a recipient first. Your text stays here until you close this message.
            </p>
          </div>
        </div>
      );
    case "tooLarge":
      return (
        <div className="callout bad" role="alert">
          <Icon name="alert" />
          <div>
            <strong>Not Sent: The Message Is Too Large</strong>
            <p>
              The mail server refused it because of its size. Nothing was sent to anyone. Remove or
              replace large attachments, then send again.
            </p>
          </div>
        </div>
      );
    case "signIn":
      return (
        <div className="callout bad" role="alert">
          <Icon name="key" />
          <div>
            <strong>Not Sent: Sign-In Failed</strong>
            <p>
              The server did not accept the sign-in for {address}. Nothing was sent. Your message is
              still here.
            </p>
            <div className="acts">
              <InertButton label="Open Account Settings" className="btn btn-secondary btn-sm">
                Open Account Settings
              </InertButton>
            </div>
          </div>
        </div>
      );
    case "unavailable":
      return (
        <div className="callout bad" role="alert">
          <Icon name="plug" />
          <div>
            <strong>Not Sent: Could Not Connect</strong>
            <p>
              WeMailIt could not reach the mail server. Nothing was sent. Check your connection,
              then send again.
            </p>
          </div>
        </div>
      );
    case "throttled": {
      const minutes = Math.max(1, Math.ceil(banner.seconds / 60));
      return (
        <div className="callout bad" role="alert">
          <Icon name="alert" />
          <div>
            <strong>Not Sent: Too Many Messages</strong>
            <p>
              You have sent many messages or recipients in a short time. Nothing was sent. Wait{" "}
              {minutes} {minutes === 1 ? "minute" : "minutes"}, then send again.
            </p>
          </div>
        </div>
      );
    }
    case "busy":
      return (
        <div className="callout bad" role="alert">
          <Icon name="alert" />
          <div>
            <strong>Not Sent: The Server Is Busy</strong>
            <p>The server is sending other messages. Nothing was sent. Send again in a moment.</p>
          </div>
        </div>
      );
    case "refused":
      return (
        <div className="callout bad" role="alert">
          <Icon name="xCircle" />
          <div>
            <strong>Not Sent: Every Recipient Was Refused</strong>
            <p>The mail server refused all recipients, so nothing was sent.</p>
            <ul className="refused-list">
              {banner.recipients.map((r) => (
                <li key={`${r.address}-${r.code}`}>
                  {r.address}: {r.reason} <span className="mono">{r.code}</span>
                </li>
              ))}
            </ul>
          </div>
        </div>
      );
    case "invalid":
      return (
        <div className="callout bad" role="alert">
          <Icon name="alert" />
          <div>
            <strong>Not Sent: Some Values Need Attention</strong>
            {banner.messages.length === 0 ? (
              <p>The server did not accept the marked fields. Nothing was sent.</p>
            ) : (
              banner.messages.map((m) => <p key={m}>{m}</p>)
            )}
          </div>
        </div>
      );
    case "failed":
      return (
        <div className="callout bad" role="alert">
          <Icon name="alert" />
          <div>
            <strong>Not Sent</strong>
            <p>{banner.message}</p>
          </div>
        </div>
      );
  }
}
