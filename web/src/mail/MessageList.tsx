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
}: MessageListProps) {
  const [focusedId, setFocusedId] = useState<string | null>(null);
  const rowRefs = useRef(new Map<string, HTMLDivElement>());

  const ids = conversations.map((c) => c.id);
  // The roving tab stop: the focused row if it is still listed, else the open one, else the first.
  const tabStop =
    (focusedId && ids.includes(focusedId) ? focusedId : null) ??
    (selectedId && ids.includes(selectedId) ? selectedId : null) ??
    ids[0] ??
    null;
  const checking = (choice?.chosen.size ?? 0) >= 2;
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
          onOpen(tabStop);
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
    const onBox = e.target instanceof Element && e.target.closest(".row-check") !== null;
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
                  onContextMenu={
                    choice
                      ? (e) => {
                          e.preventDefault();
                          setFocusedId(c.id);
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
