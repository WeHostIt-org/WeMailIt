import { useRef, useState, type KeyboardEvent } from "react";

import { Avatar } from "../ui/Avatar.tsx";
import { Icon } from "../ui/Icon.tsx";
import { groupByDate, listTime } from "./format.ts";
import type { Account, Conversation, Tag } from "./model.ts";
import { highlight as split, type SearchTerms } from "./searchText.ts";

interface MessageListProps {
  conversations: Conversation[];
  selectedId: string | null;
  onOpen: (id: string) => void;
  accounts: Account[];
  tags: Tag[];
  now: Date;
  /** Search results: the searched words are marked in sender, subject and snippet. */
  highlight?: SearchTerms;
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
 */
export function MessageList({
  conversations,
  selectedId,
  onOpen,
  accounts,
  tags,
  now,
  highlight,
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

  const accountColor = new Map(accounts.map((a) => [a.id, a.color]));
  const tagById = new Map(tags.map((t) => [t.id, t]));
  const groups = groupByDate(conversations, (c) => c.lastDate, now);

  const focusRow = (id: string | undefined) => {
    if (!id) return;
    setFocusedId(id);
    rowRefs.current.get(id)?.focus();
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.altKey || e.ctrlKey || e.metaKey) return;
    const index = tabStop ? ids.indexOf(tabStop) : -1;
    switch (e.key) {
      case "ArrowDown":
      case "j":
        e.preventDefault();
        focusRow(ids[Math.min(ids.length - 1, index + 1)]);
        break;
      case "ArrowUp":
      case "k":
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
    }
  };

  return (
    <div
      className="msg-scroll"
      role="listbox"
      aria-label="Conversations"
      aria-orientation="vertical"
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
              const classes = [
                "msg",
                `acct-${String(accountColor.get(c.accountId) ?? 1)}`,
                c.unread ? "unread" : "",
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
                  aria-selected={c.id === selectedId}
                  aria-label={rowLabel(c, time)}
                  tabIndex={c.id === tabStop ? 0 : -1}
                  onClick={() => {
                    setFocusedId(c.id);
                    onOpen(c.id);
                  }}
                  onFocus={() => {
                    setFocusedId(c.id);
                  }}
                >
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
