import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";

import { useCompose } from "../compose/composeApi.ts";
import { NEW_DRAFT, replyKey, withConversation } from "../compose/composeState.ts";
import { Composer } from "../compose/Composer.tsx";
import type { ReplyMode } from "../compose/replyDefaults.ts";
import { PartialResult, PopPlaceholder, SentToast } from "../compose/SendResults.tsx";
import { Avatar } from "../ui/Avatar.tsx";
import { Icon } from "../ui/Icon.tsx";
import { InertButton } from "../ui/Inert.tsx";
import { inertProps } from "../ui/inertProps.ts";
import { asyncValue, useAsync } from "../ui/useAsync.ts";
import { bodyBlocks, fileBadge, fileSize, messageTime, spokenDay, threadTitle } from "./format.ts";
import { useMailSource } from "./mailSourceContext.ts";
import { frameTitle, HTML_FRAME_SANDBOX, HTML_PROBLEM_NOTES, imagesNote } from "./htmlFrame.ts";
import type { Attachment, Conversation, Message, Person, Tag } from "./model.ts";
import { safeFileName, saveFile } from "./saveFile.ts";

/** Mail actions of the open conversation; a missing one stays "Not Available Yet". */
export interface ReaderActions {
  onArchive?: (() => void) | undefined;
  onDelete?: (() => void) | undefined;
  onToggleFlag?: (() => void) | undefined;
  /** The last action that failed (or partly failed), in words that can be shown. */
  error: string | null;
  onDismissError: () => void;
}

interface ReadingPaneProps {
  conversation: Conversation | null;
  owner: Person;
  tags: Tag[];
  actions?: ReaderActions | undefined;
}

/** A toolbar button that runs `run`, or the "Not Available Yet" one without it. */
function ActionButton({
  label,
  shortcut,
  className,
  run,
  enabled,
  pressed,
  children,
}: {
  label: string;
  shortcut?: string;
  className: string;
  run: (() => void) | undefined;
  enabled: boolean;
  pressed?: boolean;
  children: ReactNode;
}) {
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
  return (
    <button
      type="button"
      className={className}
      aria-label={label}
      title={shortcut ? `${label} (${shortcut})` : label}
      {...(shortcut ? { "aria-keyshortcuts": shortcut === "Del" ? "Delete" : shortcut } : {})}
      {...(pressed === undefined ? {} : { "aria-pressed": pressed })}
      disabled={!enabled}
      onClick={run}
    >
      {children}
    </button>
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

export function ReadingPane({ conversation, owner, tags, actions }: ReadingPaneProps) {
  const compose = useCompose();
  const notice = compose.notice;
  const toast = notice?.kind === "sent" ? <SentToast notice={notice} /> : null;

  // New Message is docked here (or shows where it went while popped out).
  if (compose.newOpen && compose.drafts.has(NEW_DRAFT))
    return (
      <article className="reader" aria-label="New Message">
        <div className="dock-slot">
          {compose.popped === NEW_DRAFT ? (
            <PopPlaceholder />
          ) : (
            <Composer key={NEW_DRAFT} draftKey={NEW_DRAFT} layout="docked" />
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

  const draft = conversation ? compose.drafts.get(replyKey(conversation.id)) : undefined;

  return (
    <article className="reader" aria-labelledby={conversation ? "conv-title" : "reader-empty"}>
      <div className="reader-toolbar" role="toolbar" aria-label="Message Actions">
        {REPLY_BUTTONS.map((b) =>
          compose.available && conversation ? (
            <button
              key={b.mode}
              type="button"
              className="btn btn-ghost"
              aria-label={b.label}
              aria-pressed={draft?.mode === b.mode}
              onClick={() => {
                compose.openReply(conversation, b.mode);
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
          enabled={conversation !== null}
        >
          <Icon name="archive" />
          <span className="lbl-opt">Archive</span>
        </ActionButton>
        <ActionButton
          label="Delete"
          shortcut="Del"
          className="btn btn-ghost btn-danger"
          run={actions?.onDelete}
          enabled={conversation !== null}
        >
          <Icon name="trash" />
          <span className="lbl-opt">Delete</span>
        </ActionButton>
        <InertButton label="Tag" className="btn btn-ghost opt-narrow">
          <Icon name="tag" />
          <span className="lbl-opt">Tag</span>
        </InertButton>
        <span className="spacer" />
        <ActionButton
          label="Flag"
          className="icon-btn"
          run={actions?.onToggleFlag}
          enabled={conversation !== null}
          pressed={conversation?.flagged ?? false}
        >
          <Icon name="flag" />
        </ActionButton>
        <InertButton label="Open in New Window" className="icon-btn opt-narrow">
          <Icon name="expand" />
        </InertButton>
        <InertButton label="More Actions" className="btn btn-ghost">
          <Icon name="more" />
          <span className="lbl-core">More</span>
        </InertButton>
      </div>
      {actions?.error && (
        <div className="reader-error action-error" role="alert">
          <p>{actions.error}</p>
          <button
            type="button"
            className="icon-btn"
            aria-label="Dismiss"
            title="Dismiss"
            onClick={actions.onDismissError}
          >
            <Icon name="x" size="sm" />
          </button>
        </div>
      )}

      {conversation ? (
        <Thread key={conversation.id} conversation={conversation} owner={owner} tags={tags} />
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
}: {
  conversation: Conversation;
  owner: Person;
  tags: Tag[];
}) {
  const source = useMailSource();
  const compose = useCompose();
  const draftKey = replyKey(conversation.id);
  const hasDraft = compose.drafts.has(draftKey);
  const load = useCallback(() => source.getMessages(conversation.id), [source, conversation.id]);
  const messages = useAsync(load);
  // A reply's defaults and quote once the conversation has loaded, or why there are
  // none when it failed or is empty, so Send is never held for good. Here rather than
  // in the composer, so a reply that was popped out is settled too.
  const { update, mine } = compose;
  const settled = messages.status === "loading" ? null : messages;
  useEffect(() => {
    if (!hasDraft || !settled) return;
    update(draftKey, (d) =>
      withConversation(
        d,
        settled.status === "ready" ? { messages: settled.value } : { error: settled.error },
        mine,
      ),
    );
  }, [hasDraft, settled, update, draftKey, mine]);
  // Messages the user expanded or collapsed, relative to the default (the newest two open).
  const [toggled, setToggled] = useState<ReadonlySet<string>>(new Set());
  const now = source.now();

  const list = messages.status === "ready" ? messages.value : [];
  const isExpanded = (m: Message, index: number) => index >= list.length - 2 !== toggled.has(m.id);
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
            <h1 id="conv-title">{threadTitle(conversation.subject)}</h1>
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
              {convTags.map((t) => (
                <span key={t.id} className={`tag tag-${t.color}`}>
                  {t.name}
                </span>
              ))}
            </div>
          </div>

          {messages.status === "error" && (
            <p className="reader-error" role="alert">
              Cannot load this conversation: {messages.error}
            </p>
          )}
          <div className="thread">
            {list.map((m, i) => (
              <MessageCard
                key={m.id}
                message={m}
                owner={owner}
                now={now}
                expanded={isExpanded(m, i)}
                onToggle={() => {
                  toggle(m.id);
                }}
              />
            ))}
            {hasDraft && (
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

      {!hasDraft && (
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
  owner: Person;
  now: Date;
  expanded: boolean;
  onToggle: () => void;
}

function firstLineOf(text: string): string {
  const blocks = bodyBlocks(text);
  return blocks[0]?.kind === "paragraph" ? blocks[0].lines.join(" ") : text;
}

function MessageCard({ message: m, owner, now, expanded, onToggle }: MessageCardProps) {
  const bodyId = `body-${m.id}`;
  const firstLine = m.bodyText === null ? (m.snippet ?? "") : firstLineOf(m.bodyText);
  const recipients = [
    m.to.length > 0 ? `To ${names(m.to, owner)}` : "",
    m.cc.length > 0 ? `Cc ${names(m.cc, owner)}` : "",
  ]
    .filter(Boolean)
    .join(" · ");

  return (
    <section
      className={expanded ? "card mail" : "card mail collapsed"}
      aria-label={`Message from ${m.from.name}, ${spokenDay(m.date, now)}`}
    >
      <button
        type="button"
        className="mail-head toggle"
        aria-expanded={expanded}
        aria-controls={expanded ? bodyId : undefined}
        onClick={onToggle}
      >
        <Avatar name={m.from.name} color={m.from.avatarColor} />
        <span className="who">
          <span className="name">
            {m.from.name}
            {expanded && <span className="addr"> &lt;{m.from.address}&gt;</span>}
          </span>
          {expanded ? (
            recipients && <span className="to">{recipients}</span>
          ) : (
            <span className="preview">{firstLine}</span>
          )}
        </span>
        <span className="when">{messageTime(m.date, now)}</span>
      </button>

      {expanded &&
        (m.bodyText === null ? (
          <LoadedContent messageId={m.id} bodyId={bodyId} sender={m.from.name} />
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
  frame,
}: {
  messageId?: string;
  bodyId: string;
  text: string;
  signature?: string | undefined;
  attachments: Attachment[];
  note?: string | undefined;
  frame?: { src: string; title: string } | undefined;
}) {
  // Text is rendered as React text nodes, never as HTML; HTML only ever reaches the
  // sandboxed frame, as the server's sanitised document. The attachments' names are the
  // sender's and are text too.
  const { download, downloading, failure } = useAttachmentDownload(messageId);
  const blocks = bodyBlocks(text);
  const totalSize = attachments.reduce((sum, a) => sum + a.sizeBytes, 0);
  return (
    <>
      <div className="mail-body" id={bodyId}>
        {note && <p className="sig">{note}</p>}
        {frame && <HtmlFrame src={frame.src} title={frame.title} />}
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

      {attachments.length > 0 && (
        <div className="attachments">
          <div className="attachments-head">
            <Icon name="clip" size="sm" />
            <span>
              {attachments.length} {attachments.length === 1 ? "Attachment" : "Attachments"} ·{" "}
              {fileSize(totalSize)}
            </span>
            <span className="spacer" />
            <InertButton label="Save All" className="btn btn-ghost">
              <Icon name="download" size="sm" />
              Save All
            </InertButton>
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
 * The server's sanitised HTML document in a sandboxed frame. Its size is fixed by the
 * style sheet (no script measures the content): it scrolls inside, and can be made taller
 * by dragging its corner. Keyboard users reach its links after the message header, in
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
 * A body loaded on its own (the server's mail). A message with HTML that the server could
 * sanitise is shown in the sandboxed frame, with a note when images were left out;
 * otherwise its plain text is shown, with a note saying why the formatting is not.
 */
function LoadedContent({
  messageId,
  bodyId,
  sender,
}: {
  messageId: string;
  bodyId: string;
  sender: string;
}) {
  const source = useMailSource();
  const load = useCallback(() => source.getBody(messageId), [source, messageId]);
  const state = useAsync(load);
  const body = asyncValue(state);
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
  if (html?.status === "ready" && html.src !== null)
    return (
      <MessageContent
        messageId={messageId}
        bodyId={bodyId}
        text=""
        attachments={body.attachments}
        note={imagesNote(html)}
        frame={{ src: html.src, title: frameTitle(sender) }}
      />
    );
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
