import { useState, type CSSProperties, type ReactNode } from "react";

import { useAccountMarks } from "../shell/accountMarks.ts";
import { Icon } from "../ui/Icon.tsx";
import { ROLE_ICON } from "./folderIcons.ts";
import { folderPath, MAX_INDENT } from "./folderTree.ts";
import { sameView, type Folder, type MailboxOverview, type MailboxView } from "./model.ts";

interface FolderPaneProps {
  overview: MailboxOverview;
  view: MailboxView;
  onSelect: (view: MailboxView) => void;
  /** Manage Tags… under the tags (Settings → Tags); without it the row is not shown. */
  onManageTags?: (() => void) | undefined;
  /**
   * Scheduled and Snoozed (send-later-snooze.html D5, D21), under Flagged: how many wait,
   * how many were Not Sent (the count turns red) and how many are snoozed. Without it the
   * rows are not shown.
   */
  later?: { waiting: number; problems: number; snoozed: number } | undefined;
  /** Saved Searches (design/mockups/search.html D24), after the accounts. */
  savedSearches?: ReactNode;
}

const SERVER_LABEL = { mailcow: "Mailcow", imap: "IMAP" } as const;

/** Count shown next to a folder: unread in accent, or a muted total for drafts and junk. */
function folderCount(folder: Folder): { value: number; unread: boolean } | null {
  if (folder.role === "drafts" || folder.role === "junk") {
    return folder.totalCount > 0 ? { value: folder.totalCount, unread: false } : null;
  }
  return folder.unreadCount > 0 ? { value: folder.unreadCount, unread: true } : null;
}

interface RowProps {
  label: string;
  icon?: ReactNode;
  count?: { value: number; unread: boolean } | null;
  current: boolean;
  className?: string | undefined;
  /** Extra badge, with the text it adds to the accessible name. */
  extra?: { node: ReactNode; label: string };
  title?: string | undefined;
  style?: CSSProperties | undefined;
  /** A folder inside another: its level (2 for a folder inside a top-level one). */
  level?: number | undefined;
  onClick: () => void;
  /** Beside the row's button, in the same item (a saved search's Remove). */
  after?: ReactNode;
}

export function FolderRow({
  label,
  icon,
  count,
  current,
  className,
  extra,
  title,
  style,
  level,
  onClick,
  after,
}: RowProps) {
  let name = count ? `${label}, ${String(count.value)}${count.unread ? " Unread" : ""}` : label;
  if (extra) name = `${name}, ${extra.label}`;
  // "Renewals, level 4": the depth a screen reader hears (the list is not a tree, so it is
  // said in the name rather than by aria-level).
  if (level !== undefined) name = `${name}, level ${String(level)}`;
  return (
    <li>
      <button
        type="button"
        className={["folder", className ?? ""].filter(Boolean).join(" ")}
        style={style}
        aria-label={name}
        title={title}
        {...(current ? { "aria-current": "page" as const } : {})}
        onClick={onClick}
      >
        {icon}
        <span className="label">{label}</span>
        {count && (
          <span className={count.unread ? "count unread" : "count"} aria-hidden="true">
            {count.value}
          </span>
        )}
        {extra?.node}
      </button>
      {after}
    </li>
  );
}

export function Section({
  heading,
  children,
}: {
  heading: (expanded: boolean, toggle: () => void) => ReactNode;
  children: ReactNode;
}) {
  const [expanded, setExpanded] = useState(true);
  return (
    <div className="folder-section">
      {heading(expanded, () => {
        setExpanded((e) => !e);
      })}
      {expanded && children}
    </div>
  );
}

export function FolderPane({
  overview,
  view,
  onSelect,
  onManageTags,
  later,
  savedSearches,
}: FolderPaneProps) {
  // Accounts that are not syncing (background-sync.html, view 3): a key or alert mark.
  const marks = useAccountMarks();
  const inboxUnread = overview.folders
    .filter((f) => f.role === "inbox")
    .reduce((sum, f) => sum + f.unreadCount, 0);

  const row = (v: MailboxView) => ({
    current: sameView(v, view),
    onClick: () => {
      onSelect(v);
    },
  });

  return (
    <nav className="folders side-pane on-dark" aria-label="Folders">
      <div className="folder-section">
        <ul>
          <FolderRow
            label="All Inboxes"
            icon={<Icon name="inboxes" />}
            count={inboxUnread > 0 ? { value: inboxUnread, unread: true } : null}
            {...row({ kind: "unified-inbox" })}
          />
          <FolderRow
            label="Flagged"
            icon={<Icon name="flag" />}
            count={
              overview.flaggedCount > 0 ? { value: overview.flaggedCount, unread: false } : null
            }
            {...row({ kind: "flagged" })}
          />
          {later && (
            <>
              <FolderRow
                label="Scheduled"
                icon={<Icon name="clock" />}
                count={later.waiting > 0 ? { value: later.waiting, unread: false } : null}
                className={later.problems > 0 ? "later-problems" : undefined}
                {...(later.problems > 0
                  ? {
                      extra: {
                        node: <span className="badge-bad">Not Sent</span>,
                        label: `${String(later.problems)} Not Sent`,
                      },
                    }
                  : {})}
                {...row({ kind: "scheduled" })}
              />
              <FolderRow
                label="Snoozed"
                icon={<Icon name="away" />}
                count={later.snoozed > 0 ? { value: later.snoozed, unread: false } : null}
                {...row({ kind: "snoozed" })}
              />
            </>
          )}
        </ul>
      </div>

      {overview.accounts.map((account) => {
        const folders = overview.folders.filter((f) => f.accountId === account.id);
        const held = overview.quarantine.find((q) => q.accountId === account.id);
        // Quarantine sits after Trash, before the account's own folders.
        const trashIndex = folders.findIndex((f) => f.role === "trash");
        const listId = `folders-${account.id}`;
        return (
          <Section
            key={account.id}
            heading={(expanded, toggle) => (
              <button
                type="button"
                className="folder-heading"
                aria-expanded={expanded}
                aria-controls={listId}
                aria-label={`${account.address}, ${SERVER_LABEL[account.serverKind]}${marks.get(account.id) ? `. ${marks.get(account.id)?.text ?? ""}` : ""}`}
                title={marks.get(account.id)?.text}
                onClick={toggle}
              >
                <span className={`acct-dot acct-${String(account.color)}`} />
                <span className="acct-addr">{account.address}</span>
                {marks.get(account.id) && (
                  <span className="acct-mark" aria-hidden="true">
                    <Icon name={marks.get(account.id)?.icon ?? "alert"} size="sm" />
                  </span>
                )}
                <span className="server-badge">{SERVER_LABEL[account.serverKind]}</span>
              </button>
            )}
          >
            <ul id={listId}>
              {folders.map((folder, i) => (
                <FolderEntry
                  key={folder.id}
                  folder={folder}
                  folders={folders}
                  row={row({ kind: "folder", folderId: folder.id })}
                  after={
                    i === trashIndex && held ? (
                      <FolderRow
                        label="Quarantine"
                        className="quarantine"
                        title="Messages held by the Mailcow server's spam filter"
                        icon={<Icon name="shield" />}
                        extra={{
                          node: (
                            <span className="pill-warn" aria-hidden="true">
                              {`${String(held.heldCount)} Held`}
                            </span>
                          ),
                          label: `${String(held.heldCount)} Held`,
                        }}
                        {...row({ kind: "quarantine", accountId: account.id })}
                      />
                    ) : null
                  }
                />
              ))}
            </ul>
          </Section>
        );
      })}

      {savedSearches}

      {/* No Tags heading without tags (the server's mail has none yet). */}
      {overview.tags.length > 0 && (
        <Section
          heading={(expanded, toggle) => (
            <button
              type="button"
              className="folder-heading"
              aria-expanded={expanded}
              aria-controls="folders-tags"
              onClick={toggle}
            >
              <Icon name="tag" size="sm" />
              <span className="acct-addr">Tags</span>
            </button>
          )}
        >
          <ul id="folders-tags">
            {overview.tags.map((tag) => (
              <FolderRow
                key={tag.id}
                label={tag.name}
                icon={<span className={`tag-swatch sw-${tag.color}`} />}
                count={
                  tag.conversationCount > 0 ? { value: tag.conversationCount, unread: false } : null
                }
                {...row({ kind: "tag", tagId: tag.id })}
              />
            ))}
            {onManageTags && (
              <FolderRow
                label="Manage Tags…"
                icon={<Icon name="settings" size="sm" />}
                className="manage"
                current={false}
                onClick={onManageTags}
              />
            )}
          </ul>
        </Section>
      )}
    </nav>
  );
}

function FolderEntry({
  folder,
  folders,
  row,
  after,
}: {
  folder: Folder;
  /** The account's folders, for the folder's depth. */
  folders: readonly Folder[];
  row: { current: boolean; onClick: () => void };
  after: ReactNode;
}) {
  // Folders inside folders are indented one step per level, up to four (D10).
  const level = folderPath(folder, folders).length;
  const depth = Math.min(level, MAX_INDENT);
  const style = depth > 0 ? ({ "--depth": depth } as CSSProperties) : undefined;
  if (folder.cannotHoldMail)
    // A folder only for folders (D11): greyed, so the folders inside it read right.
    return (
      <>
        <li>
          <span
            className={["folder", "no-mail", depth > 0 ? "lvl" : ""].filter(Boolean).join(" ")}
            style={style}
            title="Cannot Hold Mail"
          >
            <Icon name="folder" />
            <span className="label">{folder.name}</span>
            <span className="visually-hidden">
              , cannot hold mail{level > 0 ? `, level ${String(level + 1)}` : ""}
            </span>
          </span>
        </li>
        {after}
      </>
    );
  return (
    <>
      <FolderRow
        label={folder.name}
        icon={<Icon name={ROLE_ICON[folder.role]} />}
        count={folderCount(folder)}
        className={depth > 0 ? "lvl" : undefined}
        style={style}
        level={level > 0 ? level + 1 : undefined}
        {...row}
      />
      {after}
    </>
  );
}
