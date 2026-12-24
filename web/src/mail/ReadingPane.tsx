import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
  type RefObject,
} from "react";

import { newComposerKey, useCompose } from "../compose/composeApi.ts";
import { NEW_DRAFT, replyKey, withConversation } from "../compose/composeState.ts";
import { Composer } from "../compose/Composer.tsx";
import type { ReplyMode } from "../compose/replyDefaults.ts";
import { DraftToastView } from "../compose/DraftParts.tsx";
import { DraftCallout, DraftToolbar } from "./DraftPreview.tsx";
import { PartialResult, PopPlaceholder, SentToast } from "../compose/SendResults.tsx";
import { Avatar } from "../ui/Avatar.tsx";
import { Icon } from "../ui/Icon.tsx";
import { InertButton } from "../ui/Inert.tsx";
import { inertProps } from "../ui/inertProps.ts";
import { asyncValue, useAsync, useKeptValue } from "../ui/useAsync.ts";
import { bodyBlocks, fileBadge, fileSize, messageTime, spokenDay, threadTitle } from "./format.ts";
import { useMailSource } from "./mailSourceContext.ts";
import { BY_ITSELF } from "./source.ts";
import {
  frameTitle,
  HTML_FRAME_SANDBOX,
  HTML_PROBLEM_NOTES,
  imagesNote,
  imagesStrip,
  type ImagesState,
  type ImagesStripView,
} from "./htmlFrame.ts";
import { ApiError } from "../api/types.ts";
import type { ActionNotice } from "./actionNotice.ts";
import { keyName } from "./floating.ts";
import type { Attachment, Conversation, Message, MessageHtml, Person, Tag } from "./model.ts";
import { safeFileName, saveFile } from "./saveFile.ts";
import { InvitationCard } from "./InvitationCard.tsx";
import { PictureStrip, PictureViewer, PicturesList } from "./PicturesView.tsx";
import { useSaveAllAttachments } from "./useSaveAllAttachments.tsx";
import {
  failedStrip,
  hasThumbnail,
  isShown,
  junkStrip,
  largeStrip,
  showable,
  shownInsideNote,
  trustedStrip,
} from "./pictures.ts";
import { LookAlikeNote, SenderLine } from "./SenderCard.tsx";
import { useDarkTheme } from "../preferences/useDarkTheme.ts";
import { givenName, useSenderFacts } from "./senderFacts.ts";
import { useContactsNav } from "../contacts/contactsClient.ts";
import { senderLabel } from "../contacts/names.ts";

/**
 * Mail actions of the chosen conversations (the open one, or every chosen one while
 * several are chosen); a missing one stays "Not Available Yet".
 */
export interface ReaderActions {
  onArchive?: (() => void) | undefined;
  onDelete?: (() => void) | undefined;
  /** Junk, or Not Junk inside the Junk folder (`notJunk`). */
  onJunk?: (() => void) | undefined;
  notJunk: boolean;
  /** Mark Read when any chosen conversation is unread (`markRead`), else Mark Unread. */
  onToggleRead?: (() => void) | undefined;
  markRead: boolean;
  onToggleFlag?: (() => void) | undefined;
  /** Every chosen conversation is flagged: Flag is pressed, and removes the flags. */
  flagged: boolean;
  /** Opens or closes the Move To picker. */
  onMoveTo?: (() => void) | undefined;
  moveToOpen: boolean;
  /** Why Move To cannot be used now (conversations from two accounts), or null. */
  moveToBlocked: string | null;
  /** The Move To button, where the picker opens. */
  moveToRef: RefObject<HTMLButtonElement | null>;
  /** Opens or closes the tag list (tags.html, view 1); without it Tag is not available. */
  onTag?: (() => void) | undefined;
  tagOpen?: boolean;
  /** The Tag button, where the tag list opens. */
  tagRef?: RefObject<HTMLButtonElement | null>;
  /**
   * The Read-Only Folder state (tags.html, view 1): why tags cannot change here (the
   * mail server opens the folder read-only), or null. Tag is greyed with it as its reason,
   * and it shows in a muted strip under the toolbar.
   */
  tagBlocked?: string | null;
  /** The chips under the subject: × takes one tag off the open conversation. */
  onRemoveTag?: ((tagId: string) => void) | undefined;
  /** Add Tag under the subject: the tag list for the open conversation. */
  onAddTag?: ((from: HTMLElement) => void) | undefined;
  /** The last action that failed (or partly failed), in words that can be shown. */
  notice: ActionNotice | null;
  onDismissNotice: () => void;
  /** Undo of a partly done change, from the strip (D15). */
  onUndoNotice?: (() => void) | undefined;
  /** The note after a change, with Undo (UndoNote), shown where the draft note shows. */
  note?: ReactNode;
}

/** Several conversations chosen: the reading pane says how many and which. */
export interface SeveralChosen {
  conversations: Conversation[];
  /** "Inbox · dana@example.com", or "Several Folders · 2 Accounts". */
  where: string;
  onClear: () => void;
}

/** The phone layout's reading screen (design/mockups/phone-layout.html, view 3). */
export interface PhoneReader {
  /** Back to the list. */
  onBack: () => void;
  /** Opens the More sheet (Flag, Move To, Junk, Contact Details, Tag). */
  onMore: () => void;
  moreOpen: boolean;
  /** Reply, Reply All or Forward from the bottom bar: the full-screen composer. */
  onReply: (mode: ReplyMode) => void;
}

/**
 * The two-pane layout (720 to 1099 px): More is a working menu, with Contact Details, Tag
 * and Open In New Window, and Junk and Flag when they do not fit (decision 38).
 */
export interface NarrowReader {
  onMore: () => void;
  moreOpen: boolean;
  /** Junk (or Not Junk) is in More instead of the toolbar. */
  junkInMore: boolean;
  /** Flag is in More instead of the toolbar. */
  flagInMore: boolean;
}

interface ReadingPaneProps {
  /** A search's "Result 1 Of 12" with Previous and Next (design/mockups/search.html D16). */
  resultNav?: ReactNode;
  conversation: Conversation | null;
  owner: Person;
  tags: Tag[];
  actions?: ReaderActions | undefined;
  /** While conversations are chosen: shown instead of a conversation. */
  several?: SeveralChosen | null | undefined;
  phone?: PhoneReader | undefined;
  narrow?: NarrowReader | undefined;
  /**
   * The wide layout: More is a working menu (Create Rule From This Message) when the mail
   * has filters; without it More is not available yet.
   */
  wideMore?: { onMore: () => void; moreOpen: boolean } | undefined;
  /** The More button of the phone or two-pane toolbar (the focus comes back to it). */
  moreRef?: RefObject<HTMLButtonElement | null> | undefined;
  /**
   * The conversation was moved or deleted in another mail program while it was open: it
   * stays here, with a note, until the person leaves it.
   */
  movedAway?: boolean | undefined;
  /**
   * The list the conversation comes from was loaded by itself after a sync by itself: when
   * the conversation changed, its messages load again by itself too (`ReadOptions.byItself`).
   */
  listedByItself?: boolean | undefined;
}

const MOVED_AWAY = "This conversation was moved or deleted in another mail program.";

function MovedAwayNote() {
  return (
    <p className="reader-note" role="status">
      <Icon name="info" size="sm" />
      {MOVED_AWAY}
    </p>
  );
}

/** A toolbar button that runs `run`, or the "Not Available Yet" one without it. */
function ActionButton({
  label,
  shortcut,
  title,
  className,
  run,
  enabled,
  pressed,
  blocked,
  children,
  ...rest
}: {
  label: string;
  shortcut?: string;
  /** The tooltip when it is not "Label (Shortcut)". */
  title?: string;
  className: string;
  run: (() => void) | undefined;
  enabled: boolean;
  pressed?: boolean;
  /** Why it cannot be used now: greyed but focusable, and it says why. */
  blocked?: string | null;
  children: ReactNode;
  "aria-haspopup"?: "dialog";
  "aria-expanded"?: boolean;
  buttonRef?: RefObject<HTMLButtonElement | null>;
}) {
  const { buttonRef, ...aria } = rest;
  const blockedId = useId();
  if (!run)
    return (
      <InertButton
        label={label}
        className={className}
        {...(shortcut === undefined ? {} : { shortcut })}
        {...(pressed === undefined ? {} : { pressed })}
      >
        {children}
      </InertButton>
    );
  if (blocked && enabled)
    return (
      <button
        ref={buttonRef}
        type="button"
        className={`${className} is-blocked`}
        aria-label={label}
        title={blocked}
        aria-disabled="true"
        aria-describedby={blockedId}
        onClick={(e) => {
          e.preventDefault();
        }}
      >
        {children}
        <span id={blockedId} hidden>
          {blocked}
        </span>
      </button>
    );
  return (
    <button
      ref={buttonRef}
      type="button"
      className={className}
      aria-label={label}
      title={title ?? (shortcut ? `${label} (${shortcut})` : label)}
      {...(shortcut ? { "aria-keyshortcuts": keyName(shortcut) } : {})}
      {...(pressed === undefined ? {} : { "aria-pressed": pressed })}
      {...aria}
      disabled={!enabled}
      onClick={run}
    >
      {children}
    </button>
  );
}

/** The strip under the toolbar after an action that failed or partly failed. */
export function NoticeStrip({
  notice,
  onDismiss,
  onUndo,
}: {
  notice: ActionNotice;
  onDismiss: () => void;
  /** Undo of the partly done change (D15), while it can still be undone. */
  onUndo?: (() => void) | undefined;
}) {
  return (
    <div className="reader-error action-error" role="alert">
      <div className="msgs">
        <p>{notice.text}</p>
        {notice.items && notice.items.length > 0 && (
          <ul>
            {notice.items.map((item, i) => (
              <li key={i}>{item}</li>
            ))}
          </ul>
        )}
        {notice.tail && <p>{notice.tail}</p>}
        {notice.undo && onUndo && (
          <div className="strip-acts">
            <button
              type="button"
              className="btn btn-ghost btn-sm"
              aria-label={notice.undo.label}
              aria-keyshortcuts="Z Control+Z"
              title="Undo (Z)"
              onClick={onUndo}
            >
              <Icon name="undo" size="sm" />
              {notice.undo.text}
            </button>
          </div>
        )}
      </div>
      <button
        type="button"
        className="icon-btn"
        aria-label="Dismiss"
        title="Dismiss"
        onClick={onDismiss}
      >
        <Icon name="x" size="sm" />
      </button>
    </div>
  );
}

/**
 * The tag list's Read-Only Folder state (tags.html, view 1): the reason in a muted strip
 * under the toolbar, with a lock and nothing to dismiss.
 */
function ReadOnlyFolderStrip({ reason }: { reason: string }) {
  return (
    <div className="reader-error action-error is-muted" role="note">
      <Icon name="lock" />
      <div className="msgs">
        <p>{reason}</p>
      </div>
    </div>
  );
}

/** At most this many chosen conversations are named in the reading pane. */
const SUMMARY_ROWS = 5;

/** The reading pane while several conversations are chosen (mockup view 2). */
function SeveralSummary({ several }: { several: SeveralChosen }) {
  const list = several.conversations;
  const messages = list.reduce((sum, c) => sum + c.messageCount, 0);
  return (
    <div className="reader-scroll">
      <div className="summary">
        <div className="summary-icon" aria-hidden="true">
          <Icon name="stack" size="lg" />
        </div>
        <h1 id="summary-title">
          {list.length} {list.length === 1 ? "Conversation" : "Conversations"} Selected
        </h1>
        <p className="summary-meta">
          {messages} {messages === 1 ? "Message" : "Messages"} · {several.where}
        </p>
        <ul className="summary-list card">
          {list.slice(0, SUMMARY_ROWS).map((c) => {
            const first = c.participants[0];
            return (
              <li key={c.id}>
                {first ? (
                  <Avatar name={first.name} color={first.avatarColor} size="sm" />
                ) : (
                  <span />
                )}
                <span className="s">{c.subject}</span>
                <span className="f">{c.participants.map((p) => p.name).join(", ")}</span>
              </li>
            );
          })}
          {list.length > SUMMARY_ROWS && (
            <li className="more">And {list.length - SUMMARY_ROWS} More</li>
          )}
        </ul>
        <p className="summary-hint">
          The toolbar above and the right-click menu change all {list.length}. Ctrl+click or
          Shift+click rows to change the choice.
        </p>
        <button type="button" className="btn btn-secondary" onClick={several.onClear}>
          Clear Selection
        </button>
      </div>
    </div>
  );
}

const names = (people: Person[], owner: Person) =>
  people.map((p) => (p.address === owner.address ? owner.name : p.name)).join(", ");

const REPLY_BUTTONS: { mode: ReplyMode; label: string; icon: "reply" | "replyAll" | "forward" }[] =
  [
    { mode: "reply", label: "Reply", icon: "reply" },
    { mode: "replyAll", label: "Reply All", icon: "replyAll" },
    { mode: "forward", label: "Forward", icon: "forward" },
  ];

export function ReadingPane({
  conversation,
  owner,
  tags,
  actions,
  several,
  phone,
  narrow,
  wideMore,
  moreRef,
  movedAway = false,
  listedByItself = false,
  resultNav,
}: ReadingPaneProps) {
  const compose = useCompose();
  const notice = compose.notice;
  const toast = (
    <>
      {notice?.kind === "sent" && <SentToast notice={notice} />}
      <DraftToastView />
      {actions?.note}
    </>
  );

  // The phone's reading screen: Back, Archive, Delete, Mark Read or Unread and More on
  // top; Reply, Reply All and Forward at the bottom (view 3).
  if (phone)
    return (
      <article
        className="reader reader--phone"
        data-mail-reader="true"
        aria-labelledby={conversation ? "conv-title" : undefined}
        aria-label={conversation ? undefined : "Conversation"}
      >
        <div className="appbar reader-bar" role="toolbar" aria-label="Message Actions">
          <button
            type="button"
            className="icon-btn tap"
            aria-label="Back"
            title="Back"
            onClick={phone.onBack}
          >
            <Icon name="arrowLeft" size="lg" />
          </button>
          <span className="spacer" />
          <ActionButton
            label="Archive"
            shortcut="E"
            className="icon-btn tap"
            run={actions?.onArchive}
            enabled={conversation !== null}
          >
            <Icon name="archive" size="lg" />
          </ActionButton>
          <ActionButton
            label="Delete"
            shortcut="Del"
            className="icon-btn tap btn-danger"
            run={actions?.onDelete}
            enabled={conversation !== null}
          >
            <Icon name="trash" size="lg" />
          </ActionButton>
          {actions?.markRead === false ? (
            <ActionButton
              label="Mark Unread"
              shortcut="Shift+U"
              className="icon-btn tap"
              run={actions.onToggleRead}
              enabled={conversation !== null}
            >
              <Icon name="mailDot" size="lg" />
            </ActionButton>
          ) : (
            <ActionButton
              label="Mark Read"
              shortcut="Shift+I"
              className="icon-btn tap"
              run={actions?.onToggleRead}
              enabled={conversation !== null}
            >
              <Icon name="mailOpen" size="lg" />
            </ActionButton>
          )}
          <button
            ref={moreRef}
            type="button"
            className="icon-btn tap"
            aria-label="More"
            title="More"
            aria-haspopup="dialog"
            aria-expanded={phone.moreOpen}
            disabled={conversation === null}
            onClick={phone.onMore}
          >
            <Icon name="moreV" size="lg" />
          </button>
        </div>
        {actions?.notice && (
          <NoticeStrip
            notice={actions.notice}
            onDismiss={actions.onDismissNotice}
            onUndo={actions.onUndoNotice}
          />
        )}
        {actions?.tagBlocked && <ReadOnlyFolderStrip reason={actions.tagBlocked} />}
        {conversation && movedAway && <MovedAwayNote />}
        {conversation && (
          <Thread
            key={conversation.id}
            conversation={conversation}
            owner={owner}
            tags={tags}
            phone={phone}
            listedByItself={listedByItself}
            inJunk={actions?.notJunk ?? false}
            onNotJunk={actions?.notJunk ? actions.onJunk : undefined}
            onRemoveTag={actions?.onRemoveTag}
            onAddTag={actions?.onAddTag}
          />
        )}
        {toast}
      </article>
    );

  // New Message is docked here (or shows where it went while popped out).
  if (compose.newOpen && compose.drafts.has(NEW_DRAFT))
    return (
      <article className="reader" aria-label="New Message">
        <div className="dock-slot">
          {compose.popped === NEW_DRAFT ? (
            <PopPlaceholder />
          ) : (
            <Composer key={newComposerKey(compose)} draftKey={NEW_DRAFT} layout="docked" />
          )}
        </div>
      </article>
    );

  if (notice?.kind === "partial")
    return (
      <article className="reader" aria-label="Send Result">
        <div className="dock-slot">
          <PartialResult notice={notice} />
        </div>
      </article>
    );

  // (One chosen conversation is a choice too while choosing by touch.)
  const multi = (several?.conversations.length ?? 0) > 0;
  const shown = multi ? null : conversation;
  const draft = shown ? compose.drafts.get(replyKey(shown.id)) : undefined;
  const enabled = multi || shown !== null;

  // A saved draft: Edit Draft and Discard Draft instead of Reply and Forward (view 3).
  if (shown?.draft && compose.savesDrafts)
    return (
      <article className="reader" data-mail-reader="true" aria-labelledby="conv-title">
        <DraftToolbar conversation={shown} onDiscard={actions?.onDelete} />
        {actions?.notice && (
          <NoticeStrip
            notice={actions.notice}
            onDismiss={actions.onDismissNotice}
            onUndo={actions.onUndoNotice}
          />
        )}
        {movedAway && <MovedAwayNote />}
        <DraftCallout conversation={shown} />
        <Thread
          key={shown.id}
          conversation={shown}
          owner={owner}
          tags={tags}
          listedByItself={listedByItself}
        />
        {toast}
      </article>
    );

  return (
    <article
      className="reader"
      data-mail-reader="true"
      aria-labelledby={multi ? "summary-title" : shown ? "conv-title" : "reader-empty"}
    >
      <div className="reader-toolbar" role="toolbar" aria-label="Message Actions">
        {REPLY_BUTTONS.map((b) =>
          multi && compose.available ? (
            <button
              key={b.mode}
              type="button"
              className="btn btn-ghost"
              aria-label={b.label}
              title={`${b.label} Works On One Conversation`}
              disabled
            >
              <Icon name={b.icon} />
              <span className="lbl-core">{b.label}</span>
            </button>
          ) : compose.available && shown ? (
            <button
              key={b.mode}
              type="button"
              className="btn btn-ghost"
              aria-label={b.label}
              aria-pressed={draft?.mode === b.mode}
              onClick={() => {
                compose.openReply(shown, b.mode);
              }}
            >
              <Icon name={b.icon} />
              <span className="lbl-core">{b.label}</span>
            </button>
          ) : (
            <InertButton key={b.mode} label={b.label} className="btn btn-ghost">
              <Icon name={b.icon} />
              <span className="lbl-core">{b.label}</span>
            </InertButton>
          ),
        )}
        <span className="sep" aria-hidden="true" />
        <ActionButton
          label="Archive"
          shortcut="E"
          className="btn btn-ghost"
          run={actions?.onArchive}
          enabled={enabled}
        >
          <Icon name="archive" />
          <span className="lbl-opt">Archive</span>
        </ActionButton>
        <ActionButton
          label="Delete"
          shortcut="Del"
          className="btn btn-ghost btn-danger"
          run={actions?.onDelete}
          enabled={enabled}
        >
          <Icon name="trash" />
          <span className="lbl-opt">Delete</span>
        </ActionButton>
        {narrow?.junkInMore ? null : actions?.notJunk ? (
          <ActionButton
            label="Not Junk"
            shortcut="Ctrl+Alt+J"
            title="Not Junk: Move To Inbox (Ctrl+Alt+J)"
            className="btn btn-ghost"
            run={actions.onJunk}
            enabled={enabled}
          >
            <Icon name="notJunk" />
            <span className="lbl-opt">Not Junk</span>
          </ActionButton>
        ) : (
          <ActionButton
            label="Junk"
            shortcut="Ctrl+Alt+J"
            className="btn btn-ghost"
            run={actions?.onJunk}
            enabled={enabled}
          >
            <Icon name="spam" />
            <span className="lbl-opt">Junk</span>
          </ActionButton>
        )}
        <ActionButton
          label="Move To"
          shortcut="V"
          className="btn btn-ghost"
          run={actions?.onMoveTo}
          enabled={enabled}
          blocked={actions?.moveToBlocked ?? null}
          aria-haspopup="dialog"
          aria-expanded={actions?.moveToOpen ?? false}
          {...(actions ? { buttonRef: actions.moveToRef } : {})}
        >
          <Icon name="folderMove" />
          <span className="lbl-opt">Move To</span>
          <Icon name="chevronDown" size="sm" />
        </ActionButton>
        {!narrow && (
          <ActionButton
            label="Tag"
            shortcut="T"
            className="btn btn-ghost opt-narrow"
            run={actions?.onTag}
            enabled={enabled}
            blocked={actions?.tagBlocked ?? null}
            aria-haspopup="dialog"
            aria-expanded={actions?.tagOpen ?? false}
            {...(actions?.tagRef ? { buttonRef: actions.tagRef } : {})}
          >
            <Icon name="tag" />
            <span className="lbl-opt">Tag</span>
          </ActionButton>
        )}
        <span className="spacer" />
        {!multi && resultNav}
        {actions?.markRead === false ? (
          <ActionButton
            label="Mark Unread"
            shortcut="Shift+U"
            className="icon-btn"
            run={actions.onToggleRead}
            enabled={enabled}
          >
            <Icon name="mailDot" />
          </ActionButton>
        ) : (
          <ActionButton
            label="Mark Read"
            shortcut="Shift+I"
            className="icon-btn"
            run={actions?.onToggleRead}
            enabled={enabled}
          >
            <Icon name="mailOpen" />
          </ActionButton>
        )}
        {!narrow?.flagInMore && (
          <ActionButton
            label="Flag"
            title={actions?.flagged ? "Remove Flag" : "Flag"}
            className="icon-btn"
            run={actions?.onToggleFlag}
            enabled={enabled}
            pressed={actions?.flagged ?? false}
          >
            <Icon name="flag" />
          </ActionButton>
        )}
        {narrow ? (
          <button
            ref={moreRef}
            type="button"
            className="btn btn-ghost"
            aria-label="More"
            title="More"
            aria-haspopup="menu"
            aria-expanded={narrow.moreOpen}
            disabled={!enabled}
            onClick={narrow.onMore}
          >
            <Icon name="more" />
            <span className="lbl-core">More</span>
          </button>
        ) : (
          <>
            <InertButton label="Open in New Window" className="icon-btn opt-narrow">
              <Icon name="expand" />
            </InertButton>
            {wideMore ? (
              <button
                ref={moreRef}
                type="button"
                className="btn btn-ghost"
                aria-label="More Actions"
                title="More Actions"
                aria-haspopup="menu"
                aria-expanded={wideMore.moreOpen}
                disabled={!enabled}
                onClick={wideMore.onMore}
              >
                <Icon name="more" />
                <span className="lbl-core">More</span>
              </button>
            ) : (
              <InertButton label="More Actions" className="btn btn-ghost">
                <Icon name="more" />
                <span className="lbl-core">More</span>
              </InertButton>
            )}
          </>
        )}
      </div>
      {actions?.notice && (
        <NoticeStrip
          notice={actions.notice}
          onDismiss={actions.onDismissNotice}
          onUndo={actions.onUndoNotice}
        />
      )}
      {actions?.tagBlocked && <ReadOnlyFolderStrip reason={actions.tagBlocked} />}

      {!multi && shown && movedAway && <MovedAwayNote />}
      {multi && several ? (
        <SeveralSummary several={several} />
      ) : shown ? (
        <Thread
          key={shown.id}
          conversation={shown}
          owner={owner}
          tags={tags}
          listedByItself={listedByItself}
          inJunk={actions?.notJunk ?? false}
          onNotJunk={actions?.notJunk ? actions.onJunk : undefined}
          onRemoveTag={actions?.onRemoveTag}
          onAddTag={actions?.onAddTag}
        />
      ) : (
        <div className="reader-scroll">
          <div className="pane-empty">
            <Icon name="mail" size="lg" />
            <h1 id="reader-empty" className="pane-empty__title">
              No Conversation Selected
            </h1>
            <p className="pane-empty__text">Choose a conversation in the list to read it here.</p>
          </div>
        </div>
      )}
      {toast}
    </article>
  );
}

function Thread({
  conversation,
  owner,
  tags,
  phone,
  listedByItself = false,
  inJunk = false,
  onNotJunk,
  onRemoveTag,
  onAddTag,
}: {
  conversation: Conversation;
  owner: Person;
  tags: Tag[];
  /** × on a tag chip under the subject (tags.html, view 1). */
  onRemoveTag?: ((tagId: string) => void) | undefined;
  /** Add Tag under the subject. */
  onAddTag?: ((from: HTMLElement) => void) | undefined;
  /** The conversation is in Junk: remote images are never loaded (Load Images). */
  inJunk?: boolean | undefined;
  /** Not Junk (in Junk only): an invitation card offers it too. */
  onNotJunk?: (() => void) | undefined;
  /** The phone: only the newest message open, and the Reply bar (decisions 13, 14). */
  phone?: PhoneReader | undefined;
  /** The row comes from a list loaded by itself (see `ReadingPaneProps`). */
  listedByItself?: boolean | undefined;
}) {
  const source = useMailSource();
  const compose = useCompose();
  const draftKey = replyKey(conversation.id);
  const hasDraft = compose.drafts.has(draftKey);
  // A reply closed with Save Draft while offline stays on this device, not shown.
  const showsDraft = hasDraft && compose.drafts.get(draftKey)?.parked !== true;
  // The conversation's messages load again only when the conversation itself changed (a
  // background sync brought a reply): the list row's count or date moved. Meanwhile, and
  // when such a reload fails, the messages shown stay (design/mockups/background-sync.html,
  // view 2).
  const revision = `${String(conversation.messageCount)}:${String(conversation.lastDate.getTime())}`;
  // A reload because the row changed in a list that was loaded by itself is made by itself
  // too, and marked so (ReadOptions.byItself); the first load, a new source (a pressed Sync)
  // and a change the person made load as usual. Read by the load, set before it runs.
  const latest = useRef({ revision, listedByItself });
  useLayoutEffect(() => {
    latest.current = { revision, listedByItself };
  });
  const loaded = useRef<{ source: unknown; revision: string } | null>(null);
  const load = useCallback(() => {
    const now = latest.current;
    const before = loaded.current;
    loaded.current = { source, revision: now.revision };
    const byItself =
      now.listedByItself && before?.source === source && before.revision !== now.revision;
    return source.getMessages(conversation.id, byItself ? BY_ITSELF : undefined);
  }, [source, conversation.id]);
  const messages = useAsync(load, revision);
  const kept = useKeptValue(messages, [source, conversation.id]);
  // A reply's defaults and quote once the conversation has loaded, or why there are
  // none when it failed or is empty, so Send is never held for good. Here rather than
  // in the composer, so a reply that was popped out is settled too. A reply that has its
  // context already is left as it is (withConversation), so typing goes on undisturbed.
  const { update, mine } = compose;
  const settled = useMemo(
    () =>
      kept.value !== undefined
        ? { messages: kept.value }
        : kept.error !== null
          ? { error: kept.error }
          : null,
    [kept.value, kept.error],
  );
  useEffect(() => {
    if (!hasDraft || !settled) return;
    update(draftKey, (d) => withConversation(d, settled, mine));
  }, [hasDraft, settled, update, draftKey, mine]);
  // Messages the user expanded or collapsed, relative to the default (the newest two
  // open; on a phone only the newest).
  const [toggled, setToggled] = useState<ReadonlySet<string>>(new Set());
  const now = source.now();

  const list = kept.value ?? [];
  const openByDefault = phone ? 1 : 2;
  // The messages of the first load, and which of them were open by default. Messages that
  // arrive later are added collapsed and marked New; the ones open stay open.
  const [first, setFirst] = useState<{
    ids: ReadonlySet<string>;
    open: ReadonlySet<string>;
  } | null>(null);
  if (first === null && kept.value !== undefined)
    setFirst({
      ids: new Set(list.map((m) => m.id)),
      open: new Set(list.slice(Math.max(0, list.length - openByDefault)).map((m) => m.id)),
    });
  const arrived = first ? list.filter((m) => !first.ids.has(m.id)) : [];
  // How many arrived messages "New Message Below" already pointed to.
  const [pointed, setPointed] = useState(0);
  const isExpanded = (m: Message) => (first ? first.open.has(m.id) : false) !== toggled.has(m.id);
  const isNew = (m: Message) => first !== null && !first.ids.has(m.id);
  const threadRef = useRef<HTMLDivElement>(null);
  const showArrived = () => {
    setPointed(arrived.length);
    const firstNew = arrived[0];
    if (!firstNew) return;
    const card = threadRef.current?.querySelector<HTMLElement>(
      `[data-message-id="${CSS.escape(firstNew.id)}"]`,
    );
    card?.scrollIntoView({ block: "start" });
    card?.querySelector<HTMLElement>(".mail-head .head-toggle")?.focus();
  };
  const below = arrived.length - pointed;
  const toggle = (id: string) => {
    setToggled((current) => {
      const next = new Set(current);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const others = conversation.participants;
  const convTags = conversation.tagIds
    .map((id) => tags.find((t) => t.id === id))
    .filter((t): t is Tag => t !== undefined);

  return (
    <>
      <div className="reader-scroll">
        <div className="reader-inner">
          <div className="conv-head">
            <h1 id="conv-title" {...(phone ? { tabIndex: -1 } : {})}>
              {threadTitle(conversation.subject)}
            </h1>
            <div className="conv-meta">
              <span className="participants" aria-hidden="true">
                {others.map((p) => (
                  <Avatar key={p.address} name={p.name} color={p.avatarColor} size="sm" />
                ))}
                <Avatar name={owner.name} color={6} size="sm" />
              </span>
              <span>{[...others.map((p) => p.name), "You"].join(", ")}</span>
              <span aria-hidden="true">·</span>
              <span>
                {conversation.messageCount}{" "}
                {conversation.messageCount === 1 ? "Message" : "Messages"}
              </span>
              {phone && conversation.flagged && (
                <span className="conv-flagged">
                  <Icon name="flag" size="sm" />
                  Flagged
                </span>
              )}
            </div>
            {(convTags.length > 0 || onAddTag) && (
              <div className="conv-tags" role="list" aria-label="Tags">
                {convTags.map((t) => (
                  <span key={t.id} className={`tag tag-${t.color}`} role="listitem">
                    <bdi className="nm">{t.name}</bdi>
                    {onRemoveTag && (
                      <button
                        type="button"
                        className="tag-x"
                        aria-label={`Remove Tag ${t.name}`}
                        title="Remove Tag"
                        onClick={() => {
                          onRemoveTag(t.id);
                        }}
                      >
                        <Icon name="x" size="sm" />
                      </button>
                    )}
                  </span>
                ))}
                {onAddTag && (
                  <button
                    type="button"
                    className="add-tag"
                    onClick={(e) => {
                      onAddTag(e.currentTarget);
                    }}
                  >
                    <Icon name="plus" size="sm" />
                    Add Tag
                  </button>
                )}
              </div>
            )}
          </div>

          {kept.error !== null && (
            <p className="reader-error" role="alert">
              Cannot load this conversation: {kept.error}
            </p>
          )}
          <div className="thread" ref={threadRef}>
            {list.map((m) => (
              <MessageCard
                key={m.id}
                message={m}
                accountId={conversation.accountId}
                owner={owner}
                now={now}
                isNew={isNew(m)}
                expanded={isExpanded(m)}
                inJunk={inJunk}
                onNotJunk={onNotJunk}
                onToggle={() => {
                  toggle(m.id);
                }}
              />
            ))}
            {showsDraft && !phone && (
              <div className="inline-reply">
                {compose.popped === draftKey ? (
                  <PopPlaceholder />
                ) : (
                  <Composer key={draftKey} draftKey={draftKey} layout="inline" />
                )}
              </div>
            )}
          </div>
        </div>
      </div>

      {below > 0 && (
        <div className="new-below-wrap">
          <button type="button" className="new-pill is-new" onClick={showArrived}>
            <Icon name="arrowDown" size="sm" />
            {below === 1 ? "1 New Message Below" : `${String(below)} New Messages Below`}
          </button>
        </div>
      )}
      {phone && (
        <div className="reply-bar" role="toolbar" aria-label="Reply">
          {REPLY_BUTTONS.map((b) =>
            compose.available ? (
              <button
                key={b.mode}
                type="button"
                className="reply-bar__btn"
                onClick={() => {
                  phone.onReply(b.mode);
                }}
              >
                <Icon name={b.icon} size="lg" />
                {b.label}
              </button>
            ) : (
              <InertButton key={b.mode} label={b.label} className="reply-bar__btn">
                <Icon name={b.icon} size="lg" />
                {b.label}
              </InertButton>
            ),
          )}
        </div>
      )}
      {/* Reply and Forward are not offered for a saved draft (drafts.html, view 3). */}
      {!showsDraft && !phone && !(conversation.draft && compose.savesDrafts) && (
        <form
          className="quick-reply"
          aria-label="Quick Reply"
          onSubmit={(e) => {
            e.preventDefault();
          }}
        >
          <div className="inner">
            <div className="qr-box">
              <div className="qr-to">Reply to {others.map((p) => p.name).join(", ")}</div>
              <label className="visually-hidden" htmlFor="quick-reply">
                Quick Reply
              </label>
              {compose.available ? (
                <textarea
                  id="quick-reply"
                  placeholder="Write a reply…"
                  title="Opens the reply below the conversation"
                  onFocus={() => {
                    compose.openReply(conversation, "reply");
                  }}
                />
              ) : (
                <textarea
                  id="quick-reply"
                  placeholder="Write a quick reply…"
                  readOnly
                  {...inertProps("Quick Reply")}
                />
              )}
              {compose.available ? (
                <div className="qr-tools">
                  <span className="spacer" />
                  <button
                    type="button"
                    className="btn btn-secondary"
                    onClick={() => {
                      compose.openReply(conversation, "reply");
                    }}
                  >
                    <Icon name="reply" size="sm" />
                    Reply
                  </button>
                </div>
              ) : (
                <div className="qr-tools">
                  <InertButton label="Formatting" className="icon-btn">
                    <Icon name="bold" size="sm" />
                  </InertButton>
                  <InertButton label="Attach File" className="icon-btn">
                    <Icon name="clip" size="sm" />
                  </InertButton>
                  <InertButton label="Open Full Composer" className="icon-btn">
                    <Icon name="expand" size="sm" />
                  </InertButton>
                  <span className="spacer" />
                  <span className="hint">Ctrl+Enter to Send</span>
                  <InertButton label="Send" className="btn btn-primary">
                    <Icon name="send" size="sm" />
                    Send
                  </InertButton>
                </div>
              )}
            </div>
          </div>
        </form>
      )}
    </>
  );
}

interface MessageCardProps {
  message: Message;
  /** The account the message came to (Add To Contacts saves in its address book). */
  accountId: string;
  owner: Person;
  now: Date;
  /** Arrived by a background sync while the conversation was open. */
  isNew?: boolean;
  expanded: boolean;
  onToggle: () => void;
  /** In Junk: remote images are never loaded. */
  inJunk?: boolean;
  /** Not Junk (in Junk only), offered on an invitation card too. */
  onNotJunk?: (() => void) | undefined;
}

function firstLineOf(text: string): string {
  const blocks = bodyBlocks(text);
  return blocks[0]?.kind === "paragraph" ? blocks[0].lines.join(" ") : text;
}

function MessageCard({
  message: m,
  accountId,
  owner,
  now,
  isNew = false,
  expanded,
  onToggle,
  inJunk = false,
  onNotJunk,
}: MessageCardProps) {
  const bodyId = `body-${m.id}`;
  const firstLine = m.bodyText === null ? (m.snippet ?? "") : firstLineOf(m.bodyText);
  const recipients = [
    m.to.length > 0 ? `To ${names(m.to, owner)}` : "",
    m.cc.length > 0 ? `Cc ${names(m.cc, owner)}` : "",
  ]
    .filter(Boolean)
    .join(" · ");
  // Saved names and the look-alike check: the name never hides the address.
  const given = givenName(m.from);
  const asked = useMemo(() => [{ address: m.from.address, name: given }], [m.from.address, given]);
  const facts = useSenderFacts(asked)(m.from.address, given);
  const label = senderLabel(m.from.address, given, facts);
  const nav = useContactsNav();
  const clash = facts?.nameClash ?? null;
  const clashId = clash?.contactId ?? null;
  const when = messageTime(m.date, now);

  return (
    <section
      className={expanded ? "card mail" : "card mail collapsed"}
      data-message-id={m.id}
      aria-label={`${isNew ? "New message" : "Message"} from ${label.text}, ${spokenDay(m.date, now)}`}
    >
      {/* The whole header expands and collapses (its button stretches over it); the
          sender's name inside is a button of its own, above it. */}
      <div className="mail-head toggle">
        <button
          type="button"
          className="head-toggle"
          aria-expanded={expanded}
          aria-controls={expanded ? bodyId : undefined}
          aria-label={`${label.text}${label.text === m.from.address ? "" : `, ${m.from.address}`}, ${when}${m.answered ? ", Replied" : ""}${m.forwarded ? ", Forwarded" : ""}${expanded ? "" : `, ${firstLine}`}`}
          onClick={onToggle}
        />
        <Avatar name={label.text} color={m.from.avatarColor} />
        <span className="who">
          <span className="name">
            {expanded ? (
              <SenderLine
                address={m.from.address}
                given={given}
                facts={facts}
                label={label}
                accountId={accountId}
              />
            ) : (
              // Collapsed too: a display name never hides the real address.
              <>
                {label.warning && <Icon name="alert" size="sm" className="warn-i" />}
                <bdi>{label.text}</bdi>
                {label.text !== m.from.address && (
                  <span className="addr">
                    {" "}
                    &lt;<bdi>{m.from.address}</bdi>&gt;
                  </span>
                )}
              </>
            )}
            {isNew && <span className="msg-new-badge">New</span>}
          </span>
          {expanded ? (
            recipients && <span className="to">{recipients}</span>
          ) : (
            <span className="preview">{firstLine}</span>
          )}
        </span>
        <span className="when">
          {(m.answered || m.forwarded) && (
            // Named in the header button's label; the titles are for pointing.
            <span className="msg-marks">
              {m.answered && (
                <span title="Replied">
                  <Icon name="reply" size="sm" />
                </span>
              )}
              {m.forwarded && (
                <span title="Forwarded">
                  <Icon name="forward" size="sm" />
                </span>
              )}
            </span>
          )}
          {when}
        </span>
      </div>
      {expanded && label.warning && (
        <LookAlikeNote
          warning={label.warning}
          given={given}
          address={m.from.address}
          clashAddresses={clash?.addresses ?? []}
          onOpenContact={
            clashId !== null && nav
              ? () => {
                  nav.openContact(clashId);
                }
              : null
          }
        />
      )}

      {/* Round three: an invitation in the message (read only; answers on a press). */}
      {expanded && (
        <InvitationCard
          key={m.id}
          messageId={m.id}
          inJunk={inJunk}
          hasInvitation={m.hasInvitation}
          onNotJunk={onNotJunk}
        />
      )}

      {expanded &&
        (m.bodyText === null ? (
          <LoadedContent
            messageId={m.id}
            bodyId={bodyId}
            sender={m.from.name}
            inJunk={inJunk}
            onNotJunk={onNotJunk}
          />
        ) : (
          <MessageContent
            messageId={m.id}
            bodyId={bodyId}
            text={m.bodyText}
            signature={m.signature}
            attachments={m.attachments}
          />
        ))}
    </section>
  );
}

/**
 * A body with its signature and attachments: plain text, or, with `frame`, the server's
 * sanitised HTML document in a sandboxed frame.
 */
function MessageContent({
  messageId,
  bodyId,
  text,
  signature,
  attachments,
  note,
  strip,
  frame,
  after,
}: {
  messageId?: string;
  bodyId: string;
  text: string;
  signature?: string | undefined;
  attachments: Attachment[];
  note?: string | undefined;
  /** The Load Images strip, shown where the note would be. */
  strip?: ReactNode;
  /** `key`: a new one shows the document again (after Load Images). */
  frame?: { src: string; title: string; key?: string } | undefined;
  /** Shown under the body, before the attachments (Pictures In This Message). */
  after?: ReactNode;
}) {
  // Text is rendered as React text nodes, never as HTML; HTML only ever reaches the
  // sandboxed frame, as the server's sanitised document. The attachments' names are the
  // sender's and are text too.
  const { download, downloading, failure } = useAttachmentDownload(messageId);
  const saveAll = useSaveAllAttachments(messageId, attachments);
  // On a phone Save All is a full-width button under the attachments (D25).
  const [attachPhone, setAttachPhone] = useState(false);
  const placeAttachments = useCallback((el: HTMLDivElement | null) => {
    if (el) setAttachPhone(el.closest(".reader")?.classList.contains("reader--phone") === true);
  }, []);
  const blocks = bodyBlocks(text);
  const totalSize = attachments.reduce((sum, a) => sum + a.sizeBytes, 0);
  return (
    <>
      <div className="mail-body" id={bodyId}>
        {strip}
        {note && <p className="sig">{note}</p>}
        {frame && <HtmlFrame key={frame.key ?? frame.src} src={frame.src} title={frame.title} />}
        {!frame &&
          blocks.map((block, i) =>
            block.kind === "list" ? (
              <ul key={i}>
                {block.items.map((item, j) => (
                  <li key={j}>{item}</li>
                ))}
              </ul>
            ) : (
              <p key={i}>
                {block.lines.map((line, j) => (
                  <span key={j}>
                    {j > 0 && <br />}
                    {line}
                  </span>
                ))}
              </p>
            ),
          )}
        {signature && (
          <p className="sig">
            {signature.split("\n").map((line, j) => (
              <span key={j}>
                {j > 0 && <br />}
                {line}
              </span>
            ))}
          </p>
        )}
      </div>

      {after}

      {attachments.length > 0 && (
        <div className="attachments" ref={placeAttachments}>
          <div className="attachments-head">
            <Icon name="clip" size="sm" />
            <span>
              {attachments.length} {attachments.length === 1 ? "Attachment" : "Attachments"} ·{" "}
              {fileSize(totalSize)}
            </span>
            <span className="spacer" />
            {!attachPhone && saveAll.button}
          </div>
          <div className="attach-strip">
            {attachments.map((a) => {
              // The sender's name is shown, labelled and saved only as made safe.
              const name = safeFileName(a.fileName);
              const badge = fileBadge(name);
              const face = (
                <>
                  <span className={`file-badge file-${badge.tone}`}>{badge.label}</span>
                  <span className="finfo">
                    <span className="fname">{name}</span>
                    <span className="fsize">
                      {downloading === a.id ? "Downloading…" : fileSize(a.sizeBytes)}
                    </span>
                  </span>
                </>
              );
              return download ? (
                <button
                  key={a.id}
                  type="button"
                  className="attach"
                  aria-label={`Download ${name}, ${fileSize(a.sizeBytes)}`}
                  aria-busy={downloading === a.id}
                  onClick={() => {
                    void download(a);
                  }}
                >
                  {face}
                </button>
              ) : (
                <InertButton
                  key={a.id}
                  label={`Open ${name}, ${fileSize(a.sizeBytes)}`}
                  className="attach"
                >
                  {face}
                </InertButton>
              );
            })}
          </div>
          {attachPhone && saveAll.button && <div className="save-all-row">{saveAll.button}</div>}
          {saveAll.status}
          {failure && (
            <p className="reader-error attach-error" role="alert">
              Cannot download {failure.fileName}: {failure.message}
            </p>
          )}
        </div>
      )}
    </>
  );
}

/**
 * Downloading attachments of one message, when the source can: one download at a time
 * from here, never opened. The server's mail hands the file to the browser to save; the
 * desktop app saves it itself, asking where with its own Save dialog (closing the dialog
 * is not a failure). Sample data cannot: its attachments stay "Not Available Yet".
 */
function useAttachmentDownload(messageId: string | undefined) {
  const source = useMailSource();
  const [downloading, setDownloading] = useState<string | null>(null);
  const [failure, setFailure] = useState<{ fileName: string; message: string } | null>(null);
  const busy = useRef(false);
  const fetchFile = source.downloadAttachment?.bind(source);
  const saveToFile = source.saveAttachment?.bind(source);
  const download =
    (saveToFile || fetchFile) && messageId !== undefined
      ? async (a: Attachment) => {
          if (busy.current) return;
          busy.current = true;
          setDownloading(a.id);
          setFailure(null);
          try {
            if (saveToFile) await saveToFile(messageId, a.id);
            else if (fetchFile) saveFile(await fetchFile(messageId, a.id), a.fileName);
          } catch (error) {
            const message =
              error instanceof Error && error.message
                ? error.message
                : "The download failed. Try again.";
            setFailure({ fileName: safeFileName(a.fileName), message });
          } finally {
            busy.current = false;
            setDownloading(null);
          }
        }
      : null;
  return { download, downloading, failure };
}

/**
 * The server's sanitised HTML document in a sandboxed frame. Its size comes from the
 * style sheet only (no script measures the content): it fills the reading pane's free
 * room, scrolls inside, and can be made taller by dragging its corner. Keyboard users reach its links after the message header, in
 * document order.
 */
function HtmlFrame({ src, title }: { src: string; title: string }) {
  return (
    <iframe
      className="mail-frame"
      src={src}
      title={title}
      sandbox={HTML_FRAME_SANDBOX}
      referrerPolicy="no-referrer"
    />
  );
}

/**
 * Load Images (design/mockups/load-images.html): a shown HTML message with remote images,
 * blocked as it opens, with the strip that loads them for this message only. The engine
 * fetches them (the server, or the desktop app's own) and makes the document again with
 * them embedded; the page never contacts the sender's sites and never sees their
 * addresses. Nothing is remembered: collapsing the message or opening it again shows it
 * blocked. In Junk nothing is offered (and the engine refuses anyway).
 */
function WithRemoteImages({
  messageId,
  bodyId,
  sender,
  inJunk,
  html,
  attachments,
}: {
  messageId: string;
  bodyId: string;
  sender: string;
  inJunk: boolean;
  html: MessageHtml & { src: string };
  attachments: Attachment[];
}) {
  const source = useMailSource();
  const { state, shown, load } = useRemoteImages(messageId, inJunk, html.src);
  const dark = useDarkTheme();
  const src = source.frameSrc?.(messageId, { withImages: shown.loads > 0, dark }) ?? shown.src;
  return (
    <MessageContent
      messageId={messageId}
      bodyId={bodyId}
      text=""
      attachments={attachments}
      strip={
        <ImagesStrip
          view={imagesStrip(
            state,
            { remote: html.remoteImagesBlocked, removed: html.imagesRemoved },
            source.imagesFetchedBy ?? "server",
          )}
          onLoad={() => {
            void load();
          }}
        />
      }
      frame={{
        src,
        title: frameTitle(sender),
        key: `${src}#${String(shown.loads)}`,
      }}
    />
  );
}

/**
 * Load Images for one message: where it stands, the document to show (`loads` counts the
 * answers with new pictures, so the frame shows the document again), and the load itself.
 */
function useRemoteImages(messageId: string, inJunk: boolean, src: string) {
  const source = useMailSource();
  const [state, setState] = useState<ImagesState>(inJunk ? { kind: "junk" } : { kind: "blocked" });
  // The frame shows the document again once per answer with new pictures.
  const [shown, setShown] = useState<{ src: string; loads: number }>({ src, loads: 0 });
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const loadImages = source.loadImages?.bind(source);
  const load = useCallback(async () => {
    if (!loadImages) return;
    setState({ kind: "loading" });
    try {
      const result = await loadImages(messageId);
      if (!mounted.current) return;
      setState({ kind: "done", result });
      if (result.loaded > 0 && result.src !== null) {
        const src = result.src;
        setShown((s) => ({ src, loads: s.loads + 1 }));
      }
    } catch (error) {
      if (!mounted.current) return;
      const code = error instanceof ApiError ? error.code : undefined;
      const text =
        error instanceof Error && error.message ? error.message : "Something went wrong.";
      setState(
        code === "conflict"
          ? { kind: "junk" }
          : code === "mail_busy"
            ? { kind: "busy", text }
            : { kind: "failed", text },
      );
    }
  }, [loadImages, messageId]);
  return { state, shown, load };
}

/**
 * Pictures in mail (design/mockups/pictures-in-mail.html): a shown HTML message with the
 * strips about its pictures (large ones not shown yet, ones that cannot be shown, Junk,
 * a trusted sender), Load Images as before with Always Load From … for a verified sender,
 * the list "Pictures In This Message" under it and the viewer. The frame stays sandboxed:
 * Show Large Pictures and Show Pictures Sent Inside only ask for its document again.
 */
function PicturedContent({
  messageId,
  bodyId,
  sender,
  inJunk,
  html,
  attachments,
  onNotJunk,
}: {
  messageId: string;
  bodyId: string;
  sender: string;
  inJunk: boolean;
  html: MessageHtml & { src: string };
  attachments: Attachment[];
  onNotJunk?: (() => void) | undefined;
}) {
  const source = useMailSource();
  // Bumped to load the list again: after Always Load or Stop Loading, and by Try Again.
  const [revision, setRevision] = useState(0);
  const loadList = useCallback(
    () => (source.getPictures ? source.getPictures(messageId) : Promise.resolve(null)),
    [source, messageId],
  );
  const listState = useAsync(loadList, revision);
  const list = asyncValue(listState) ?? null;
  const listFailed = listState.status === "error";
  const listLoading = listState.status === "loading" && list === null;
  const [large, setLarge] = useState(false);
  const [inside, setInside] = useState(false);
  const remote = html.remoteImagesBlocked > 0 && source.loadImages !== undefined;
  const { state, shown, load } = useRemoteImages(messageId, inJunk, html.src);
  const [trustProblem, setTrustProblem] = useState<string | null>(null);
  const fetchedBy = source.imagesFetchedBy ?? "server";

  // A sender the person trusted: the remote images load by themselves (never in Junk).
  const autoLoaded = useRef(false);
  const alwaysLoad = list?.sender.alwaysLoad === true && !inJunk;
  useEffect(() => {
    if (alwaysLoad && remote && state.kind === "blocked" && !autoLoaded.current) {
      autoLoaded.current = true;
      void load();
    }
  }, [alwaysLoad, remote, state.kind, load]);

  // A reload of the list (after Always Load or Stop Loading) restarts the tiles' effect, but
  // a picture already asked for is not asked again: `loadPicture` hands back the same request.
  const pictures = useMemo(() => list?.pictures ?? [], [list]);
  const held = inJunk && !inside;
  const shownInside = pictures.filter((p) => isShown(p, large)).length;
  const loads = shown.loads;
  const dark = useDarkTheme();
  const src =
    source.frameSrc?.(messageId, { withImages: loads > 0, large, inside, dark }) ?? shown.src;

  // Each picture is asked for once, for its tile and the viewer alike (each request takes one
  // of the person's two download slots). A failed one is forgotten, so it can be asked again.
  const fetched = useRef(new Map<number, Promise<string>>());
  const loadPicture = useCallback(
    (p: { index: number }) => {
      if (!source.pictureData)
        return Promise.reject(new Error("This picture cannot be shown here."));
      const known = fetched.current.get(p.index);
      if (known) return known;
      const asked = source.pictureData(messageId, p.index);
      fetched.current.set(p.index, asked);
      asked.catch(() => {
        if (fetched.current.get(p.index) === asked) fetched.current.delete(p.index);
      });
      return asked;
    },
    [source, messageId],
  );

  // The small pictures of the tiles: the shown ones within the page's limits (`hasThumbnail`),
  // one at a time, once the list is open.
  const [thumbs, setThumbs] = useState<ReadonlyMap<number, string>>(new Map());
  const [listOpen, setListOpen] = useState(false);
  useEffect(() => {
    if (!listOpen || held || !source.pictureData) return;
    const wanted = pictures.filter(
      (p) => isShown(p, large) && hasThumbnail(p) && !thumbs.has(p.index),
    );
    const next = wanted[0];
    if (!next) return;
    let live = true;
    loadPicture(next).then(
      (url) => {
        if (live) setThumbs((t) => new Map(t).set(next.index, url));
      },
      () => {
        // A thumbnail that cannot be had stays an icon; the viewer says why.
        if (live) setThumbs((t) => new Map(t).set(next.index, ""));
      },
    );
    return () => {
      live = false;
    };
  }, [listOpen, held, pictures, large, thumbs, source, loadPicture]);

  const [viewing, setViewing] = useState<{ start: number; tile: HTMLElement } | null>(null);
  // The reading pane the viewer is drawn over (found from the list once it is there).
  const [container, setContainer] = useState<Element | null>(null);
  const placeSection = useCallback((el: HTMLDivElement | null) => {
    if (el) setContainer(el.closest(".reader"));
  }, []);
  const phone = container?.classList.contains("reader--phone") === true;
  const [savingAll, setSavingAll] = useState(false);
  const [said, setSaid] = useState<string | null>(null);
  // Always Load From or Stop Loading while its request runs (pressed once only).
  const [trustBusy, setTrustBusy] = useState(false);

  const trust = async () => {
    if (!source.trustSender || trustBusy) return;
    setTrustProblem(null);
    setTrustBusy(true);
    try {
      await source.trustSender(messageId);
      setRevision((r) => r + 1);
      autoLoaded.current = true;
      await load();
    } catch (error) {
      setTrustProblem(
        error instanceof Error && error.message ? error.message : "The sender was not added.",
      );
    } finally {
      setTrustBusy(false);
    }
  };
  const stopTrusting = async () => {
    if (!list || trustBusy) return;
    const id = list.sender.trustedId;
    if (!id || !source.removeTrustedSender) return;
    setTrustBusy(true);
    try {
      await source.removeTrustedSender(id);
      setRevision((r) => r + 1);
      setSaid(
        `Remote images from ${list.sender.address ?? "this sender"} will be blocked again from now on.`,
      );
    } catch (error) {
      setTrustProblem(
        error instanceof Error && error.message ? error.message : "The sender was not removed.",
      );
    } finally {
      setTrustBusy(false);
    }
  };
  const saveAll = source.saveAllPictures
    ? async () => {
        if (!source.saveAllPictures) return;
        setSavingAll(true);
        setSaid(null);
        try {
          const outcome = await source.saveAllPictures(messageId);
          if (outcome.outcome === "saved")
            setSaid(
              `${String(outcome.saved)} ${outcome.saved === 1 ? "picture" : "pictures"} saved to ${outcome.folder}.`,
            );
          else if (outcome.outcome === "downloaded")
            setSaid("The pictures were downloaded as pictures.zip.");
        } catch (error) {
          setSaid(
            error instanceof Error && error.message
              ? error.message
              : "The pictures were not saved.",
          );
        } finally {
          setSavingAll(false);
        }
      }
    : null;

  const strips: ReactNode[] = [];
  // In Junk the frame holds the pictures back whatever the list says, so when the list could
  // not be had Show Pictures Sent Inside is still offered (the frame decides what it shows).
  const junkInside = listFailed ? null : showable(pictures);
  if (inJunk && !inside && (junkInside === null || junkInside > 0)) {
    strips.push(
      <PictureStrip key="junk" view={junkStrip(junkInside)}>
        <button
          type="button"
          className="btn btn-secondary"
          onClick={() => {
            setInside(true);
          }}
        >
          <Icon name="image" size="sm" />
          Show Pictures Sent Inside
        </button>
        {onNotJunk && (
          <button type="button" className="btn btn-ghost" onClick={onNotJunk}>
            <Icon name="notJunk" size="sm" />
            Not Junk
          </button>
        )}
      </PictureStrip>,
    );
  } else if (remote) {
    // A trusted sender whose images were loaded by themselves; the loaded strip only when some
    // came, but Stop Loading From This Sender whenever the load has finished.
    const trusted = alwaysLoad && state.kind === "done" ? list.sender.address : null;
    const stop = (
      <button
        type="button"
        className="btn btn-ghost"
        disabled={trustBusy}
        aria-busy={trustBusy}
        onClick={() => {
          void stopTrusting();
        }}
      >
        Stop Loading From This Sender
      </button>
    );
    if (trusted && state.kind === "done" && state.result.loaded > 0) {
      strips.push(
        <PictureStrip key="remote" view={trustedStrip(trusted, fetchedBy)}>
          {stop}
        </PictureStrip>,
      );
    } else if (trusted) {
      strips.push(
        <ImagesStrip
          key="remote"
          view={imagesStrip(
            state,
            { remote: html.remoteImagesBlocked, removed: html.imagesRemoved },
            fetchedBy,
          )}
          onLoad={() => {
            void load();
          }}
          trailing={stop}
        />,
      );
    } else {
      const view = imagesStrip(
        state,
        { remote: html.remoteImagesBlocked, removed: html.imagesRemoved },
        fetchedBy,
      );
      const faint =
        state.kind === "blocked" && shownInside > 0 && !held ? shownInsideNote(shownInside) : null;
      const address = list?.sender.canAlwaysLoad === true ? list.sender.address : null;
      strips.push(
        <ImagesStrip
          key="remote"
          view={faint ? { ...view, faint } : view}
          onLoad={() => {
            void load();
          }}
          extra={
            address && source.trustSender ? (
              <button
                type="button"
                className="link-btn"
                disabled={trustBusy}
                aria-busy={trustBusy}
                onClick={() => {
                  void trust();
                }}
              >
                Always Load From {address}
              </button>
            ) : undefined
          }
        />,
      );
    }
  }
  if (!held) {
    const largeView = large ? null : largeStrip(pictures);
    if (largeView)
      strips.push(
        <PictureStrip key="large" view={largeView}>
          <button
            type="button"
            className="btn btn-secondary"
            onClick={() => {
              setLarge(true);
            }}
          >
            <Icon name="image" size="sm" />
            Show Large Pictures
          </button>
        </PictureStrip>,
      );
    const failedView = failedStrip(pictures);
    if (failedView) strips.push(<PictureStrip key="failed" view={failedView} />);
  }
  if (trustProblem)
    strips.push(
      <p key="trust" className="reader-error" role="alert">
        {trustProblem}
      </p>,
    );
  const note = strips.length === 0 ? imagesNote(html) : undefined;

  // Said once anything is done: Stop Loading also for a message without pictures inside.
  const saidLine = (
    <p className="pics-said" role="status">
      {said}
    </p>
  );
  const listProblem = listFailed ? (
    <p className="reader-error pics-problem" role="alert">
      The pictures in this message could not be listed.{" "}
      <button
        type="button"
        className="link-btn"
        onClick={() => {
          setRevision((r) => r + 1);
        }}
      >
        Try Again
      </button>
    </p>
  ) : listLoading && source.getPictures ? (
    <p className="pics-said" aria-busy="true">
      Looking for pictures in this message…
    </p>
  ) : null;

  const after =
    list && pictures.length > 0 && !held ? (
      <div ref={placeSection}>
        <PicturesList
          list={list}
          largeShown={large}
          thumbs={thumbs}
          saving={savingAll}
          onOpen={(start, tile) => {
            setViewing({ start, tile });
          }}
          onSaveAll={
            saveAll
              ? () => {
                  void saveAll();
                }
              : null
          }
          onExpanded={setListOpen}
        />
        {saidLine}
        {viewing && source.pictureData && (
          <PictureViewer
            pictures={pictures}
            start={viewing.start}
            from={sender}
            container={container}
            phone={phone}
            load={loadPicture}
            onSave={async (p) => {
              if (!source.savePicture) throw new Error("This picture cannot be saved here.");
              const outcome = await source.savePicture(messageId, p.index, p.filename);
              return outcome === "saved" ? `${p.filename} saved.` : null;
            }}
            onClose={() => {
              const tile = viewing.tile;
              setViewing(null);
              tile.focus();
            }}
          />
        )}
      </div>
    ) : listProblem || said ? (
      <>
        {listProblem}
        {saidLine}
      </>
    ) : null;

  return (
    <MessageContent
      messageId={messageId}
      bodyId={bodyId}
      text=""
      attachments={attachments}
      note={note}
      strip={strips.length > 0 ? <>{strips}</> : undefined}
      frame={{
        src,
        title: frameTitle(sender),
        key: `${src}#${String(loads)}`,
      }}
      after={after}
    />
  );
}

/** The Load Images strip above the frame (`role="status"`: its changes are announced). */
function ImagesStrip({
  view,
  onLoad,
  extra,
  trailing,
}: {
  view: ImagesStripView;
  onLoad: () => void;
  /** Another action next to Load Images (Always Load From …). */
  extra?: ReactNode;
  /** An action shown whatever the state (Stop Loading From This Sender). */
  trailing?: ReactNode;
}) {
  const tone = view.tone === "plain" ? "" : ` ${view.tone}`;
  return (
    <div className={`img-note${tone}`} role="status">
      <Icon name={view.icon} {...(view.icon === "loader" ? { className: "spin" } : {})} />
      <div className="txt">
        <p>{view.text}</p>
        <p className="faint">{view.faint}</p>
      </div>
      {(view.action || trailing) && (
        <div className="acts">
          {view.action === "load" && (
            <button type="button" className="btn btn-secondary" onClick={onLoad}>
              <Icon name="image" size="sm" />
              Load Images
            </button>
          )}
          {view.action === "load" && extra}
          {view.action === "loading" && (
            <button type="button" className="btn btn-secondary" disabled aria-busy="true">
              Loading…
            </button>
          )}
          {view.action === "retry" && (
            <button type="button" className="btn btn-secondary" onClick={onLoad}>
              <Icon name="refresh" size="sm" />
              Try Again
            </button>
          )}
          {trailing}
        </div>
      )}
    </div>
  );
}

/**
 * A body loaded on its own (the server's mail). A message with HTML that the server could
 * sanitise is shown in the sandboxed frame, with a note when images were left out;
 * otherwise its plain text is shown, with a note saying why the formatting is not.
 */
function LoadedContent({
  messageId,
  bodyId,
  sender,
  inJunk = false,
  onNotJunk,
}: {
  messageId: string;
  bodyId: string;
  sender: string;
  inJunk?: boolean;
  onNotJunk?: (() => void) | undefined;
}) {
  const source = useMailSource();
  const load = useCallback(() => source.getBody(messageId), [source, messageId]);
  const state = useAsync(load);
  const body = asyncValue(state);
  const dark = useDarkTheme();
  if (state.status === "error")
    return (
      <div className="mail-body" id={bodyId}>
        <p className="reader-error" role="alert">
          Cannot load this message: {state.error}
        </p>
      </div>
    );
  if (!body)
    return (
      <div className="mail-body" id={bodyId} aria-busy="true">
        <p className="sig">Loading Message…</p>
      </div>
    );
  const html = body.html;
  if (html?.status === "ready" && html.src !== null) {
    if (source.getPictures && source.frameSrc)
      return (
        <PicturedContent
          messageId={messageId}
          bodyId={bodyId}
          sender={sender}
          inJunk={inJunk}
          html={{ ...html, src: html.src }}
          attachments={body.attachments}
          onNotJunk={onNotJunk}
        />
      );
    if (html.remoteImagesBlocked > 0 && source.loadImages)
      return (
        <WithRemoteImages
          messageId={messageId}
          bodyId={bodyId}
          sender={sender}
          inJunk={inJunk}
          html={{ ...html, src: html.src }}
          attachments={body.attachments}
        />
      );
    return (
      <MessageContent
        messageId={messageId}
        bodyId={bodyId}
        text=""
        attachments={body.attachments}
        note={imagesNote(html)}
        frame={{
          src: source.frameSrc?.(messageId, { dark }) ?? html.src,
          title: frameTitle(sender),
        }}
      />
    );
  }
  const problem = html && html.status !== "ready" ? HTML_PROBLEM_NOTES[html.status] : undefined;
  const missing =
    body.text === null
      ? body.hasHtml
        ? "This message is formatted (HTML) only, and its formatting cannot be shown here."
        : "This message has no text."
      : undefined;
  return (
    <MessageContent
      messageId={messageId}
      bodyId={bodyId}
      text={body.text ?? ""}
      attachments={body.attachments}
      note={[problem, missing].filter(Boolean).join(" ") || undefined}
    />
  );
}
