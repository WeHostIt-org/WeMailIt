import {
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type MouseEvent,
} from "react";

import { type LookAlike, lookAlikeText, senderLabel } from "../contacts/names.ts";

import { Avatar } from "../ui/Avatar.tsx";
import { Icon } from "../ui/Icon.tsx";
import { insideRow, type Point } from "./floating.ts";
import { groupByDate, listTime, newMessagesLabel } from "./format.ts";
import { anchorRow } from "./listAnchor.ts";
import type { Account, Conversation, DraftEntry, Person, Tag } from "./model.ts";
import { highlight as split, type SearchTerms } from "./searchText.ts";
import { givenName, useSenderFacts } from "./senderFacts.ts";

/** Choosing several conversations in the list (design/mockups/mail-actions.html, view 2). */
export interface ListChoice {
  /** The chosen conversations while two or more are chosen; empty otherwise. */
  chosen: ReadonlySet<string>;
  /** Ctrl+click, a click on a row's checkbox, or X: adds or removes one row. */
  onToggle: (id: string) => void;
  /** Shift+click: every row from the one clicked last. */
  onRange: (id: string) => void;
  /** Shift+Up, Shift+Down from the focused row: the range from the anchor to the next row. */
  onExtend: (from: string, to: string) => void;
  /** Ctrl+A: every listed row. */
  onChooseAll: () => void;
  /** Escape while several are chosen: back to the conversation clicked last. */
  onEnd: () => void;
  /** Right-click, the Menu key or Shift+F10 on a row. */
  onMenu: (id: string, at: Point) => void;
  /** The row the right-click menu is open for (outlined meanwhile). */
  menuRowId: string | null;
}

/**
 * Choosing by touch (design/mockups/phone-layout.html, view 4): press and hold a row, or
 * tap its avatar, to start; then a tap adds or removes a row and never opens one.
 */
export interface TouchChoice {
  /** Choosing has started: the checkboxes show, taps add or remove. */
  choosing: boolean;
  /** Press and hold, a tap on the avatar, or the long press's `contextmenu` (Android). */
  onStart: (id: string) => void;
  /** A tap while choosing. */
  onTap: (id: string) => void;
  /**
   * The phone layout: every `contextmenu` starts choosing (the right-click menu is
   * replaced there). Otherwise only one from a finger does; a mouse gets the menu.
   */
  phone: boolean;
}

/** How long a finger must stay on a row to start choosing. */
export const LONG_PRESS_MS = 500;
/** A finger that moves this far is scrolling, not pressing. */
const LONG_PRESS_SLOP_PX = 10;

interface MessageListProps {
  conversations: Conversation[];
  selectedId: string | null;
  onOpen: (id: string) => void;
  accounts: Account[];
  tags: Tag[];
  now: Date;
  /** Search results: the searched words are marked in sender, subject and snippet. */
  highlight?: SearchTerms;
  /** Without it, one conversation at a time (no checkboxes, no right-click menu). */
  choice?: ListChoice;
  /** Choosing by touch: press and hold, the avatar, taps while choosing. */
  touch?: TouchChoice | undefined;
  /**
   * Which list this is (folder, filter, sort, search). A new one starts afresh; the same
   * one loaded again (after a sync) keeps the rows on screen where they are and counts
   * the conversations that arrived above them.
   */
  listId?: string | undefined;
  /**
   * A saved draft's row (Drafts folder): Enter and double-click open it in the composer
   * (drafts.html, view 3); its row shows the recipients with a Draft tag.
   */
  onEditDraft?: ((id: string) => void) | undefined;
  /** Tag chips a row shows before "+N" (tags.html: 2, the phone 1). */
  tagsShown?: number | undefined;
  /**
   * A tag's own list (tags.html, view 3): folder names by id, so each row says which
   * folder it is in before its snippet.
   */
  folderNames?: ReadonlyMap<string, string> | undefined;
}

/** A row's tags: the first `max` as chips, the rest as "+N" (named in its tooltip). */
function RowTags({ tags, max }: { tags: Tag[]; max: number }) {
  if (tags.length === 0) return null;
  const rest = tags.slice(max);
  return (
    <>
      {tags.slice(0, max).map((t) => (
        <span key={t.id} className={`tag tag-${t.color}`} title={t.name}>
          <bdi className="nm">{t.name}</bdi>
        </span>
      ))}
      {rest.length > 0 && (
        <span
          className="tag tag-more"
          title={rest.map((t) => t.name).join(", ")}
          aria-label={`And ${rest.map((t) => t.name).join(", ")}`}
        >
          +{rest.length}
        </span>
      )}
    </>
  );
}

/** A row in view, and how far down the scrolled box it starts. */
interface Placed {
  id: string;
  /** Its top, from the top of the scrolled box (negative when partly above it). */
  offset: number;
}

/** Where the list is scrolled: the rows in view, top first. */
interface ListAnchor {
  rows: Placed[];
  /** Scrolled to the very top: new rows simply appear there. */
  top: boolean;
}

/** `text` with the searched words marked, as text nodes (never parsed as HTML). */
function Marked({ text, terms }: { text: string; terms: SearchTerms | undefined }) {
  if (!terms) return text;
  return split(text, terms).map((part, i) =>
    part.hit ? <mark key={i}>{part.text}</mark> : part.text,
  );
}

/** How a row names its people: saved names, or the real address with a warning. */
interface RowSenders {
  text: string;
  /** The first person's label alone (the row's picture is theirs). */
  first: string;
  warning: LookAlike | null;
}

/** Spoken summary of a row, used as the option's accessible name. */
function rowLabel(
  c: Conversation,
  time: string,
  senders: RowSenders,
  tagNames: string[] = [],
): string {
  const sent = c.draft?.sent ? sentTag(c.draft.sent) : null;
  const parts = c.draft
    ? ["Draft", ...(sent ? [sent] : []), draftWho(c.draft.to), c.subject || "(No Subject)", time]
    : [senders.text, c.subject, time];
  if (senders.warning) parts.unshift(`Warning, ${lookAlikeText(senders.warning)}`);
  if (c.messageCount > 1) parts.push(`${String(c.messageCount)} Messages`);
  if (c.matchedMessages !== undefined && c.matchedMessages < c.messageCount)
    parts.push(`${String(c.matchedMessages)} of ${String(c.messageCount)} match`);
  if (c.unread) parts.push("Unread");
  if (c.flagged) parts.push("Flagged");
  if (c.answered) parts.push("Replied");
  if (c.forwarded) parts.push("Forwarded");
  if (c.hasAttachments) parts.push("Has Attachments");
  if (tagNames.length > 0) parts.push(`Tags: ${tagNames.join(", ")}`);
  return parts.join(", ");
}

/** A draft that was sent already (drafts.html, view 7). */
function sentTag(sent: NonNullable<DraftEntry["sent"]>): string {
  switch (sent) {
    case "kept_here":
      return "Sent · Kept Here";
    case "removing":
      return "Sent · Removing";
    case "in_sent":
      return "Sent · Now In Sent";
  }
}

/** Who a draft is to, as its row says it. */
function draftWho(to: Person[]): string {
  return to.length > 0
    ? `To: ${to.map((p) => p.name || p.address).join(", ")}`
    : "No Recipients Yet";
}

/**
 * Conversations grouped by date, as a listbox. Arrow keys or J/K move the focus,
 * Home/End jump, Enter or Space opens the focused conversation in the reading pane.
 * With `choice`, several can be chosen: a row's avatar turns into a checkbox on
 * pointing (on every row while two or more are chosen); Ctrl+click, Shift+click, X,
 * Shift+Up/Down and Ctrl+A choose; Escape ends the choice; right-click, the Menu key or
 * Shift+F10 opens the row's menu.
 */
export function MessageList({
  conversations,
  selectedId,
  onOpen,
  accounts,
  tags,
  now,
  highlight,
  choice,
  touch,
  listId,
  onEditDraft,
  tagsShown = 2,
  folderNames,
}: MessageListProps) {
  const [focusedId, setFocusedId] = useState<string | null>(null);
  const rowRefs = useRef(new Map<string, HTMLDivElement>());
  const scrollRef = useRef<HTMLDivElement>(null);
  // Where the list was scrolled, kept up to date on every scroll and after every change
  // of its rows.
  const anchor = useRef<ListAnchor>({ rows: [], top: true });
  // The rows in view and whether the list is at the top, as last measured.
  const [inView, setInView] = useState<{ ids: readonly string[]; top: boolean }>({
    ids: [],
    top: true,
  });
  // Conversations that arrived above the rows in view, not seen yet.
  const [fresh, setFresh] = useState(0);
  // Saved names and the look-alike check: a sender's own name never hides the address.
  const senders = useMemo(
    () =>
      conversations.flatMap((c) =>
        c.participants.map((p) => ({ address: p.address, name: givenName(p) })),
      ),
    [conversations],
  );
  const factsOf = useSenderFacts(senders);
  const sendersOf = (c: Conversation): RowSenders => {
    let warning: LookAlike | null = null;
    const labels = c.participants.map((p) => {
      const name = givenName(p);
      const label = senderLabel(p.address, name, factsOf(p.address, name));
      warning ??= label.warning;
      return label.text;
    });
    return { text: labels.join(", "), first: labels[0] ?? "", warning };
  };
  // Press and hold: the timer, where the finger went down, and whether the press was
  // long (the click that follows it is then not a tap).
  const press = useRef<{ id: string; x: number; y: number; timer: number } | null>(null);
  const held = useRef(false);
  const lastPointer = useRef<string>("mouse");
  const cancelPress = () => {
    if (press.current) window.clearTimeout(press.current.timer);
    press.current = null;
  };
  const longPress = (id: string) => {
    held.current = true;
    // Not every phone can vibrate (iOS Safari has no vibrate).
    if ("vibrate" in navigator) navigator.vibrate(10);
    if (touch?.choosing) touch.onTap(id);
    else touch?.onStart(id);
  };

  const ids = conversations.map((c) => c.id);
  const idsKey = ids.join("\u0000");

  // The list was loaded again: count what arrived above the row that keeps its place
  // (one per conversation, also an older one that a new reply moved up). Another list
  // starts afresh, at the top, with nothing counted.
  const [shown, setShown] = useState({ ids, listId });
  if (shown.listId !== listId) {
    setShown({ ids, listId });
    setFresh(0);
  } else if (shown.ids.join("\u0000") !== idsKey) {
    setShown({ ids, listId });
    const kept = inView.top ? null : anchorRow(shown.ids, ids, inView.ids);
    if (kept !== null) {
      const above = new Set(shown.ids.slice(0, shown.ids.indexOf(kept)));
      const arrived = ids.slice(0, ids.indexOf(kept)).filter((id) => !above.has(id)).length;
      if (arrived > 0) setFresh((n) => n + arrived);
    }
  }

  /**
   * Reads where the list is scrolled now: the rows in view, found by a binary search for
   * the first row whose bottom is below the top of the box (rows are laid out in `ids`
   * order), so a scroll reads the layout of a few rows, not of every row above.
   */
  const measure = (): ListAnchor => {
    const box = scrollRef.current;
    if (!box) return { rows: [], top: true };
    const frame = box.getBoundingClientRect();
    const top = box.scrollTop <= 0;
    const rectOf = (id: string | undefined) =>
      id === undefined ? undefined : rowRefs.current.get(id)?.getBoundingClientRect();
    let lo = 0;
    let hi = ids.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      const rect = rectOf(ids[mid]);
      if (rect && rect.bottom > frame.top) hi = mid;
      else lo = mid + 1;
    }
    const rows: Placed[] = [];
    for (let i = lo; i < ids.length; i++) {
      const id = ids[i];
      const rect = rectOf(id);
      if (id === undefined || !rect) continue;
      if (rect.top >= frame.bottom) break;
      rows.push({ id, offset: rect.top - frame.top });
    }
    return { rows, top };
  };
  /** Keeps `measured` as where the list is, also for the next render's count. */
  const record = (measured: ListAnchor) => {
    anchor.current = measured;
    const seen = measured.rows.map((r) => r.id);
    if (seen.join("\u0000") !== inView.ids.join("\u0000") || measured.top !== inView.top)
      setInView({ ids: seen, top: measured.top });
  };
  const remember = () => {
    const measured = measure();
    record(measured);
    if (measured.top && fresh > 0) setFresh(0);
  };

  // When the rows changed (another order, rows added or gone): the row that keeps its
  // place stays where it was (new rows above it push nothing down), unless the list is
  // at the top. Another list starts at the top. Nothing else moves the scroll: a render
  // with the same rows (focus moved by the keyboard, a smooth scroll still going, the
  // focus put back after a move) leaves it alone.
  const placed = useRef({ listId, ids, key: idsKey });
  useLayoutEffect(() => {
    const box = scrollRef.current;
    const was = placed.current;
    placed.current = { listId, ids, key: idsKey };
    if (!box) return;
    if (was.listId !== listId) {
      box.scrollTop = 0;
      record(measure());
      return;
    }
    if (was.key === idsKey) {
      // Only read: where the list is now (a scroll whose event has not come yet).
      record(measure());
      return;
    }
    const before = anchor.current;
    if (!before.top) {
      const kept = anchorRow(
        was.ids,
        ids,
        before.rows.map((r) => r.id),
      );
      const place = before.rows.find((r) => r.id === kept);
      const row = kept === null ? undefined : rowRefs.current.get(kept);
      if (place && row) {
        const moved =
          row.getBoundingClientRect().top - box.getBoundingClientRect().top - place.offset;
        if (moved !== 0) box.scrollTop += moved;
      }
    }
    record(measure());
  });

  const showFresh = () => {
    setFresh(0);
    const box = scrollRef.current;
    if (box) box.scrollTop = 0;
    anchor.current = { rows: [], top: true };
    focusRow(ids[0]);
  };
  // The roving tab stop: the focused row if it is still listed, else the open one, else the first.
  const tabStop =
    (focusedId && ids.includes(focusedId) ? focusedId : null) ??
    (selectedId && ids.includes(selectedId) ? selectedId : null) ??
    ids[0] ??
    null;
  const checking = (touch?.choosing ?? false) || (choice?.chosen.size ?? 0) >= 2;
  const isChosen = (id: string) =>
    checking ? (choice?.chosen.has(id) ?? false) : id === selectedId;

  const accountColor = new Map(accounts.map((a) => [a.id, a.color]));
  const tagById = new Map(tags.map((t) => [t.id, t]));
  const groups = groupByDate(conversations, (c) => c.lastDate, now);

  const focusRow = (id: string | undefined) => {
    if (!id) return;
    setFocusedId(id);
    rowRefs.current.get(id)?.focus();
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    // The Menu key or Shift+F10 opens the menu, also right after a tap.
    lastPointer.current = "keyboard";
    if (e.altKey || e.metaKey) return;
    const index = tabStop ? ids.indexOf(tabStop) : -1;
    // Letters are matched by the key's place (`code`), so they work on every layout.
    if (e.ctrlKey) {
      if (choice && e.code === "KeyA" && !e.shiftKey) {
        e.preventDefault();
        choice.onChooseAll();
      }
      return;
    }
    if (choice && tabStop && e.shiftKey && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
      e.preventDefault();
      const next =
        ids[Math.max(0, Math.min(ids.length - 1, index + (e.key === "ArrowDown" ? 1 : -1)))];
      if (next) {
        choice.onExtend(tabStop, next);
        focusRow(next);
      }
      return;
    }
    if (choice && tabStop && (e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey))) {
      e.preventDefault();
      choice.onMenu(tabStop, insideRow(rowRefs.current.get(tabStop) ?? null));
      return;
    }
    // J and K move like Down and Up, X chooses: by place, like the window's shortcuts.
    const key =
      e.code === "KeyX"
        ? "Choose"
        : !e.shiftKey && e.code === "KeyJ"
          ? "ArrowDown"
          : !e.shiftKey && e.code === "KeyK"
            ? "ArrowUp"
            : e.key;
    switch (key) {
      case "ArrowDown":
        e.preventDefault();
        focusRow(ids[Math.min(ids.length - 1, index + 1)]);
        break;
      case "ArrowUp":
        e.preventDefault();
        focusRow(ids[Math.max(0, index - 1)]);
        break;
      case "Home":
        e.preventDefault();
        focusRow(ids[0]);
        break;
      case "End":
        e.preventDefault();
        focusRow(ids[ids.length - 1]);
        break;
      case "Enter":
      case " ":
        if (tabStop) {
          e.preventDefault();
          if (touch?.choosing) touch.onTap(tabStop);
          else {
            onOpen(tabStop);
            if (
              onEditDraft &&
              e.key === "Enter" &&
              conversations.find((c) => c.id === tabStop)?.draft
            )
              onEditDraft(tabStop);
          }
        }
        break;
      case "Choose":
        if (choice && tabStop) {
          e.preventDefault();
          choice.onToggle(tabStop);
        }
        break;
      case "Escape":
        if (choice && checking) {
          e.preventDefault();
          choice.onEnd();
        }
        break;
    }
  };

  const onRowClick = (e: MouseEvent<HTMLDivElement>, id: string) => {
    setFocusedId(id);
    // The click after a long press is not a tap.
    if (held.current) {
      held.current = false;
      return;
    }
    const onBox = e.target instanceof Element && e.target.closest(".row-check") !== null;
    const onAvatar = e.target instanceof Element && e.target.closest(".avatar") !== null;
    if (touch?.choosing && !(e.shiftKey && choice)) {
      touch.onTap(id);
      return;
    }
    if (touch && (onBox || onAvatar) && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
      touch.onStart(id);
      return;
    }
    if (choice && (e.ctrlKey || e.metaKey || onBox)) choice.onToggle(id);
    else if (choice && e.shiftKey) choice.onRange(id);
    else onOpen(id);
  };

  return (
    <>
      {fresh > 0 && (
        <div className="new-pill-wrap">
          <button type="button" className="new-pill" onClick={showFresh}>
            <Icon name="arrowUp" size="sm" />
            {newMessagesLabel(fresh)}
          </button>
        </div>
      )}
      {/* Only the hint's words are announced, when they change. */}
      <span className="visually-hidden" role="status">
        {fresh > 0 ? `${newMessagesLabel(fresh)} above` : ""}
      </span>
      <div
        ref={scrollRef}
        className="msg-scroll"
        role="listbox"
        aria-label="Conversations"
        aria-orientation="vertical"
        aria-multiselectable={choice ? true : undefined}
        data-checking={checking ? "true" : undefined}
        onKeyDown={onKeyDown}
        onScroll={remember}
      >
        {groups.map((group) => {
          const headingId = `group-${group.label.replace(/\W+/g, "-").toLowerCase()}`;
          return (
            <div key={group.label} role="group" aria-labelledby={headingId}>
              <div className="date-group" role="presentation">
                <span id={headingId}>{group.label}</span>
                <span className="n" aria-hidden="true">
                  {group.items.length}
                </span>
              </div>
              {group.items.map((c) => {
                const time = listTime(c.lastDate, now);
                const first = c.draft ? c.draft.to[0] : c.participants[0];
                const named = sendersOf(c);
                const who = c.draft ? draftWho(c.draft.to) : null;
                const chosen = isChosen(c.id);
                const classes = [
                  "msg",
                  `acct-${String(accountColor.get(c.accountId) ?? 1)}`,
                  c.unread ? "unread" : "",
                  choice ? "choosable" : "",
                  touch ? "touchable" : "",
                  choice?.menuRowId === c.id && !chosen ? "menu-target" : "",
                ]
                  .filter(Boolean)
                  .join(" ");
                return (
                  <div
                    key={c.id}
                    ref={(el) => {
                      if (el) rowRefs.current.set(c.id, el);
                      else rowRefs.current.delete(c.id);
                    }}
                    role="option"
                    data-conversation-id={c.id}
                    className={classes}
                    aria-selected={chosen}
                    aria-label={rowLabel(
                      c,
                      time,
                      named,
                      c.tagIds.flatMap((id) => {
                        const tag = tagById.get(id);
                        return tag ? [tag.name] : [];
                      }),
                    )}
                    tabIndex={c.id === tabStop ? 0 : -1}
                    onMouseDown={(e) => {
                      // Shift+click chooses rows; it does not select their text.
                      if (choice && e.shiftKey) e.preventDefault();
                    }}
                    onClick={(e) => {
                      onRowClick(e, c.id);
                    }}
                    {...(c.draft && onEditDraft
                      ? {
                          onDoubleClick: () => {
                            if (!touch?.choosing) onEditDraft(c.id);
                          },
                        }
                      : {})}
                    onPointerDown={(e) => {
                      // Only a finger counts: a pen's barrel button is a right-click.
                      lastPointer.current = e.pointerType === "touch" ? "touch" : "other";
                      held.current = false;
                      cancelPress();
                      if (!touch || e.button !== 0 || e.pointerType === "mouse") return;
                      const id = c.id;
                      press.current = {
                        id,
                        x: e.clientX,
                        y: e.clientY,
                        timer: window.setTimeout(() => {
                          press.current = null;
                          longPress(id);
                        }, LONG_PRESS_MS),
                      };
                    }}
                    onPointerMove={(e) => {
                      const p = press.current;
                      if (p && Math.hypot(e.clientX - p.x, e.clientY - p.y) > LONG_PRESS_SLOP_PX)
                        cancelPress();
                    }}
                    onPointerUp={cancelPress}
                    onPointerCancel={cancelPress}
                    onPointerLeave={cancelPress}
                    onContextMenu={
                      choice
                        ? (e) => {
                            e.preventDefault();
                            setFocusedId(c.id);
                            const fromFinger = lastPointer.current === "touch";
                            if (touch && fromFinger) {
                              // Android fires this for a long press (iOS does not): it starts
                              // choosing, unless the timer did already.
                              const pending = press.current !== null;
                              cancelPress();
                              if (pending || !held.current) longPress(c.id);
                              return;
                            }
                            if (fromFinger) {
                              // A long press at desktop width chooses; it opens no menu.
                              held.current = true;
                              choice.onToggle(c.id);
                              return;
                            }
                            // The menu gives the focus back here when it closes.
                            e.currentTarget.focus();
                            choice.onMenu(c.id, { x: e.clientX, y: e.clientY });
                          }
                        : undefined
                    }
                    onFocus={() => {
                      setFocusedId(c.id);
                    }}
                  >
                    {choice && (
                      // Pointer only: X chooses with the keyboard, and the row says whether
                      // it is chosen (aria-selected).
                      <span
                        className="row-check"
                        aria-hidden="true"
                        title={chosen ? "Unchoose (X)" : "Choose (X)"}
                      >
                        <span className={chosen ? "box on" : "box"}>
                          <Icon name="check" />
                        </span>
                      </span>
                    )}
                    {first ? (
                      <Avatar
                        name={c.draft ? first.name || first.address : named.first}
                        color={first.avatarColor}
                      />
                    ) : (
                      c.draft && (
                        <span className="avatar av-6" aria-hidden="true">
                          <Icon name="draft" size="sm" />
                        </span>
                      )
                    )}
                    <span className="msg-line">
                      <span className="unread-dot" aria-hidden="true" />
                      {who !== null ? (
                        <span className="sender">
                          <span className="tag tag-draft">Draft</span>
                          {c.draft?.sent && (
                            <span
                              className={
                                c.draft.sent === "kept_here"
                                  ? "tag tag-warn tag-sent"
                                  : "tag tag-sent"
                              }
                            >
                              {sentTag(c.draft.sent)}
                            </span>
                          )}
                          <span className={c.draft?.to.length ? "draft-to" : "draft-to none"}>
                            <Marked text={who} terms={highlight} />
                          </span>
                        </span>
                      ) : (
                        <span
                          className={named.warning ? "sender warn" : "sender"}
                          {...(named.warning ? { title: lookAlikeText(named.warning) } : {})}
                        >
                          {named.warning && <Icon name="alert" size="sm" className="warn-i" />}
                          <Marked text={named.text} terms={highlight} />
                        </span>
                      )}
                      {c.messageCount > 1 && (
                        <span className="thread-count" aria-hidden="true">
                          {c.messageCount}
                        </span>
                      )}
                      <span className="time">{time}</span>
                    </span>
                    <span className="msg-line">
                      <span className="subject">
                        <Marked
                          text={c.draft && !c.subject ? "(No Subject)" : c.subject}
                          terms={highlight}
                        />
                      </span>
                      {(c.hasAttachments || c.flagged || c.answered || c.forwarded) && (
                        <span className="ind">
                          {c.answered && (
                            <span className="mark" title="Replied">
                              <Icon name="reply" size="sm" />
                            </span>
                          )}
                          {c.forwarded && (
                            <span className="mark" title="Forwarded">
                              <Icon name="forward" size="sm" />
                            </span>
                          )}
                          {c.hasAttachments && <Icon name="clip" size="sm" />}
                          {c.flagged && <Icon name="flag" size="sm" className="flag" />}
                        </span>
                      )}
                    </span>
                    <span className="msg-line line-snippet">
                      <span className="snippet">
                        {folderNames?.has(c.folderId) && (
                          <span className="where">
                            {folderNames.get(c.folderId)}
                            {/* Search results: "+1 folder" and "2 of 5 match" (search D12, D14). */}
                            {(c.folderCount ?? 1) > 1 &&
                              ` +${String((c.folderCount ?? 1) - 1)} ${(c.folderCount ?? 1) - 1 === 1 ? "folder" : "folders"}`}
                            {c.matchedMessages !== undefined &&
                              c.matchedMessages < c.messageCount &&
                              ` · ${String(c.matchedMessages)} of ${String(c.messageCount)} match`}
                            {" · "}
                          </span>
                        )}
                        <Marked text={c.snippet} terms={highlight} />
                      </span>
                      <RowTags
                        tags={c.tagIds.flatMap((id) => {
                          const tag = tagById.get(id);
                          return tag ? [tag] : [];
                        })}
                        max={tagsShown}
                      />
                    </span>
                  </div>
                );
              })}
            </div>
          );
        })}
      </div>
    </>
  );
}
