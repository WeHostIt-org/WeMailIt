import { useRef, useState, type KeyboardEvent, type MouseEvent } from "react";

import { Avatar } from "../ui/Avatar.tsx";
import { Icon } from "../ui/Icon.tsx";
import { insideRow, type Point } from "./floating.ts";
import { groupByDate, listTime } from "./format.ts";
import type { Account, Conversation, Tag } from "./model.ts";
import { highlight as split, type SearchTerms } from "./searchText.ts";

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
}

/** `text` with the searched words marked, as text nodes (never parsed as HTML). */
function Marked({ text, terms }: { text: string; terms: SearchTerms | undefined }) {
  if (!terms) return text;
  return split(text, terms).map((part, i) =>
    part.hit ? <mark key={i}>{part.text}</mark> : part.text,
  );
}

/** Spoken summary of a row, used as the option's accessible name. */
function rowLabel(c: Conversation, time: string): string {
  const parts = [c.participants.map((p) => p.name).join(", "), c.subject, time];
  if (c.messageCount > 1) parts.push(`${String(c.messageCount)} Messages`);
  if (c.unread) parts.push("Unread");
  if (c.flagged) parts.push("Flagged");
  if (c.hasAttachments) parts.push("Has Attachments");
  return parts.join(", ");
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
}: MessageListProps) {
  const [focusedId, setFocusedId] = useState<string | null>(null);
  const rowRefs = useRef(new Map<string, HTMLDivElement>());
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
          else onOpen(tabStop);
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
    <div
      className="msg-scroll"
      role="listbox"
      aria-label="Conversations"
      aria-orientation="vertical"
      aria-multiselectable={choice ? true : undefined}
      data-checking={checking ? "true" : undefined}
      onKeyDown={onKeyDown}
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
              const first = c.participants[0];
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
                  aria-label={rowLabel(c, time)}
                  tabIndex={c.id === tabStop ? 0 : -1}
                  onMouseDown={(e) => {
                    // Shift+click chooses rows; it does not select their text.
                    if (choice && e.shiftKey) e.preventDefault();
                  }}
                  onClick={(e) => {
                    onRowClick(e, c.id);
                  }}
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
                  {first && <Avatar name={first.name} color={first.avatarColor} />}
                  <span className="msg-line">
                    <span className="unread-dot" aria-hidden="true" />
                    <span className="sender">
                      <Marked
                        text={c.participants.map((p) => p.name).join(", ")}
                        terms={highlight}
                      />
                    </span>
                    {c.messageCount > 1 && (
                      <span className="thread-count" aria-hidden="true">
                        {c.messageCount}
                      </span>
                    )}
                    <span className="time">{time}</span>
                  </span>
                  <span className="msg-line">
                    <span className="subject">
                      <Marked text={c.subject} terms={highlight} />
                    </span>
                    {(c.hasAttachments || c.flagged) && (
                      <span className="ind">
                        {c.hasAttachments && <Icon name="clip" size="sm" />}
                        {c.flagged && <Icon name="flag" size="sm" className="flag" />}
                      </span>
                    )}
                  </span>
                  <span className="msg-line line-snippet">
                    <span className="snippet">
                      <Marked text={c.snippet} terms={highlight} />
                    </span>
                    {c.tagIds.slice(0, 1).map((id) => {
                      const tag = tagById.get(id);
                      return tag ? (
                        <span key={id} className={`tag tag-${tag.color}`}>
                          {tag.name}
                        </span>
                      ) : null;
                    })}
                  </span>
                </div>
              );
            })}
          </div>
        );
      })}
    </div>
  );
}
