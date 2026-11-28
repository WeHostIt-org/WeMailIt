import { useState, type ReactNode } from "react";

import { useAccountMarks } from "../shell/accountMarks.ts";
import { Icon } from "../ui/Icon.tsx";
import { ROLE_ICON } from "./folderIcons.ts";
import { sameView, type Folder, type MailboxOverview, type MailboxView } from "./model.ts";

interface FolderPaneProps {
  overview: MailboxOverview;
  view: MailboxView;
  onSelect: (view: MailboxView) => void;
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
  onClick: () => void;
}

function FolderRow({ label, icon, count, current, className, extra, title, onClick }: RowProps) {
  let name = count ? `${label}, ${String(count.value)}${count.unread ? " Unread" : ""}` : label;
  if (extra) name = `${name}, ${extra.label}`;
  return (
    <li>
      <button
        type="button"
        className={["folder", className ?? ""].filter(Boolean).join(" ")}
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
    </li>
  );
}

function Section({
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

export function FolderPane({ overview, view, onSelect }: FolderPaneProps) {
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
    <nav className="folders" aria-label="Folders">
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
          </ul>
        </Section>
      )}
    </nav>
  );
}

function FolderEntry({
  folder,
  row,
  after,
}: {
  folder: Folder;
  row: { current: boolean; onClick: () => void };
  after: ReactNode;
}) {
  return (
    <>
      <FolderRow
        label={folder.name}
        icon={<Icon name={ROLE_ICON[folder.role]} />}
        count={folderCount(folder)}
        className={folder.parentId ? "indent" : undefined}
        {...row}
      />
      {after}
    </>
  );
}
