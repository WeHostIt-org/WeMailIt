import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";

import { useCompose } from "../compose/composeApi.ts";
import { replyKey } from "../compose/composeState.ts";
import { Icon } from "../ui/Icon.tsx";
import { InertButton } from "../ui/Inert.tsx";
import { asyncValue, useAsync } from "../ui/useAsync.ts";
import { ContactSidebar } from "./ContactSidebar.tsx";
import { FolderPane } from "./FolderPane.tsx";
import { useMailSource } from "./mailSourceContext.ts";
import { MessageList } from "./MessageList.tsx";
import type {
  Conversation,
  Folder,
  ListFilter,
  ListSort,
  MailboxOverview,
  MailboxView,
} from "./model.ts";
import { ReadingPane } from "./ReadingPane.tsx";
import { parseSearch } from "./searchText.ts";

/** Below this window width the contact sidebar starts collapsed, as in the mockup. */
const SIDEBAR_MIN_WINDOW = 1280;

const FILTERS: { value: ListFilter; label: string; icon?: "flag" | "clip" }[] = [
  { value: "all", label: "All" },
  { value: "unread", label: "Unread" },
  { value: "flagged", label: "Flagged", icon: "flag" },
  { value: "attachments", label: "Files", icon: "clip" },
];

interface MailViewProps {
  overview: MailboxOverview;
  /** Reports list size and selection for the status bar. */
  onListInfo: (info: { total: number; selected: number } | null) => void;
  /** Override the starting sidebar state (tests); defaults to open on wide windows. */
  initialSidebarOpen?: boolean;
  /** The search from the search box; empty: show the folder. */
  search?: string;
  /** Ends the search (choosing another folder does). */
  onClearSearch?: () => void;
}

/** What the list shows: a folder's conversations or search results. */
interface Listing {
  conversations: Conversation[];
  /** Search results only: every match, and how many of them the source returned. */
  found?: { total: number; returned: number };
}

const plural = (n: number, one: string, many: string) => `${String(n)} ${n === 1 ? one : many}`;

/** The heading of search results: what was searched, how many matched, and where. */
function searchTitle(
  text: string,
  found: Listing["found"],
  scope: string,
): { title: string; meta: string } {
  if (found === undefined) return { title: `Results For “${text}”`, meta: `Searching · ${scope}` };
  if (found.total === 0) return { title: "No Results", meta: `For “${text}” · ${scope}` };
  const count =
    found.returned < found.total
      ? `Newest ${String(found.returned)} Of ${plural(found.total, "Conversation", "Conversations")}`
      : plural(found.total, "Conversation", "Conversations");
  return { title: `Results For “${text}”`, meta: `${count} · ${scope}` };
}

function viewTitle(view: MailboxView, overview: MailboxOverview): { title: string; meta: string } {
  switch (view.kind) {
    case "unified-inbox": {
      const unread = overview.folders
        .filter((f) => f.role === "inbox")
        .reduce((s, f) => s + f.unreadCount, 0);
      return {
        title: "All Inboxes",
        meta: `${String(overview.accounts.length)} Accounts · ${String(unread)} Unread`,
      };
    }
    case "flagged":
      return { title: "Flagged", meta: "All Accounts" };
    case "folder": {
      const folder = overview.folders.find((f) => f.id === view.folderId);
      const account = overview.accounts.find((a) => a.id === folder?.accountId);
      return {
        title: folder?.name ?? "Folder",
        meta: `${account?.address ?? ""} · ${String(folder?.unreadCount ?? 0)} Unread`,
      };
    }
    case "tag":
      return {
        title: overview.tags.find((t) => t.id === view.tagId)?.name ?? "Tag",
        meta: "Tag · All Accounts",
      };
    case "quarantine": {
      const account = overview.accounts.find((a) => a.id === view.accountId);
      return { title: "Quarantine", meta: account?.address ?? "" };
    }
  }
}

/**
 * The folder a search covers alone: Junk and Trash are searched only from inside them;
 * from anywhere else a search covers every other folder (undefined).
 */
function searchFolderOf(view: MailboxView, folders: Folder[]): string | undefined {
  if (view.kind !== "folder") return undefined;
  const role = folders.find((f) => f.id === view.folderId)?.role;
  return role === "junk" || role === "trash" ? view.folderId : undefined;
}

/** Why the list is empty, in the words that are true for this source. */
function EmptyList({
  overview,
  filtered,
  sample,
  searching,
}: {
  overview: MailboxOverview;
  filtered: boolean;
  sample: boolean;
  searching: boolean;
}) {
  let title = "No Conversations";
  let text = "This folder is empty.";
  if (searching) {
    title = "Nothing Found";
    text = filtered
      ? "None of the results match this filter."
      : sample
        ? "Nothing in the sample data matches these words."
        : "Nothing in your synced mail matches these words. Mail that is not synced yet is not searched.";
  } else if (filtered) text = "Nothing here matches this filter.";
  else if (sample) text = "The sample data has nothing in this folder.";
  else if (overview.accounts.length === 0) {
    title = "No Mailbox Yet";
    text =
      "No mailbox is connected to your WeMailIt account. A mailbox is added when you sign in with your Mail Account, if your administrator allows it.";
  } else if (overview.status.lastSync === null) {
    title = "Not Synced Yet";
    text = "Press Sync at the top to fetch your mail from the mail server.";
  }
  return (
    <div className="pane-empty">
      <Icon name="inbox" size="lg" />
      <h3 className="pane-empty__title">{title}</h3>
      <p className="pane-empty__text">{text}</p>
    </div>
  );
}

export function MailView({
  overview,
  onListInfo,
  initialSidebarOpen,
  search = "",
  onClearSearch,
}: MailViewProps) {
  const source = useMailSource();
  const compose = useCompose();
  const [view, setView] = useState<MailboxView>({ kind: "unified-inbox" });
  const [filter, setFilter] = useState<ListFilter>("all");
  const [sort, setSort] = useState<ListSort>("newest");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [sidebarOpen, setSidebarOpen] = useState(
    () => initialSidebarOpen ?? window.innerWidth >= SIDEBAR_MIN_WINDOW,
  );

  const searching = search !== "" && source.search !== undefined;
  const searchFolderId = searchFolderOf(view, overview.folders);
  const load = useCallback(async (): Promise<Listing> => {
    if (searching && source.search) {
      const found = await source.search({
        text: search,
        ...(searchFolderId === undefined ? {} : { folderId: searchFolderId }),
        filter,
        sort,
      });
      return {
        conversations: found.conversations,
        found: { total: found.total, returned: found.returned },
      };
    }
    return { conversations: await source.listConversations({ view, filter, sort }) };
  }, [source, view, filter, sort, searching, search, searchFolderId]);
  const listState = useAsync(load);
  const listing = asyncValue(listState);
  const conversations = listing?.conversations ?? [];
  const terms = useMemo(() => (searching ? parseSearch(search) : undefined), [searching, search]);

  // Focus inside the list stays there when its rows are replaced (new results, or the
  // folder back after a search): a removed row would leave focus on the page body.
  const listRef = useRef<HTMLElement>(null);
  const listHadFocus = useRef(false);
  useLayoutEffect(() => {
    const active = document.activeElement;
    if (!listHadFocus.current || (active !== null && active !== document.body)) return;
    listRef.current?.querySelector<HTMLElement>('[role="option"][tabindex="0"]')?.focus();
  }, [listing]);
  // Keep the open conversation while it is listed; otherwise open the first one.
  const selected = conversations.find((c) => c.id === selectedId) ?? conversations[0] ?? null;

  const ready = listState.status === "ready";
  const total = conversations.length;
  const hasSelection = selected !== null;
  useEffect(() => {
    if (ready) onListInfo({ total, selected: hasSelection ? 1 : 0 });
  }, [ready, total, hasSelection, onListInfo]);
  useEffect(
    () => () => {
      onListInfo(null);
    },
    [onListInfo],
  );

  // "Open Sent Folder" after a send: show that account's Sent folder (state adjusted
  // during render, once per request).
  const sentFolder = compose.sentFolder;
  const [sentSeen, setSentSeen] = useState(sentFolder?.n ?? 0);
  if (sentFolder && sentFolder.n !== sentSeen) {
    setSentSeen(sentFolder.n);
    const folder = overview.folders.find(
      (f) => f.accountId === sentFolder.accountId && f.role === "sent",
    );
    if (folder) {
      setView({ kind: "folder", folderId: folder.id });
      setSelectedId(null);
    }
  }

  const composing =
    compose.newOpen || (selected !== null && compose.drafts.has(replyKey(selected.id)));

  const { title, meta } = searching
    ? searchTitle(
        search,
        listState.status === "ready" ? listing?.found : undefined,
        searchFolderId === undefined
          ? "Except Junk And Trash"
          : `In ${overview.folders.find((f) => f.id === searchFolderId)?.name ?? "This Folder"}`,
      )
    : viewTitle(view, overview);
  const now = source.now();

  return (
    <main
      className="workspace"
      id="main"
      data-sidebar={sidebarOpen ? "open" : "closed"}
      data-composing={composing ? "true" : undefined}
    >
      <FolderPane
        overview={overview}
        view={view}
        onSelect={(v) => {
          setView(v);
          setSelectedId(null);
          onClearSearch?.();
        }}
      />

      <section
        className="list-pane"
        aria-labelledby="list-title"
        aria-busy={listState.status === "loading" ? true : undefined}
        ref={listRef}
        onFocus={() => {
          listHadFocus.current = true;
        }}
        onBlur={(e) => {
          if (e.relatedTarget !== null) listHadFocus.current = false;
        }}
      >
        <div className="list-header">
          <h2 id="list-title">{title}</h2>
          <span className="meta" title={meta}>
            {meta}
          </span>
        </div>
        {view.kind === "quarantine" && !searching ? (
          <div className="pane-empty">
            <Icon name="shield" size="lg" />
            <h3 className="pane-empty__title">Not Available Yet</h3>
            <p className="pane-empty__text">
              The Mailcow server is holding{" "}
              {overview.quarantine.find((q) => q.accountId === view.accountId)?.heldCount ?? 0}{" "}
              messages in quarantine. Reviewing and releasing them from WeMailIt is planned.
            </p>
          </div>
        ) : (
          <>
            <div className="list-toolbar" role="toolbar" aria-label="Message List Tools">
              {FILTERS.map((f) => (
                <button
                  key={f.value}
                  type="button"
                  className="chip-filter"
                  aria-pressed={filter === f.value}
                  onClick={() => {
                    setFilter(f.value);
                  }}
                >
                  {f.icon && <Icon name={f.icon} size="sm" />}
                  {f.label}
                </button>
              ))}
              <span className="spacer" />
              <button
                type="button"
                className="btn btn-ghost sort-btn"
                aria-label={sort === "newest" ? "Sort: Newest First" : "Sort: Oldest First"}
                title={sort === "newest" ? "Sort: Newest First" : "Sort: Oldest First"}
                onClick={() => {
                  setSort((s) => (s === "newest" ? "oldest" : "newest"));
                }}
              >
                <Icon name="sort" size="sm" />
                <span className="sort-lbl">{sort === "newest" ? "Newest" : "Oldest"}</span>
              </button>
              <InertButton label="More Filters" className="icon-btn">
                <Icon name="filter" />
              </InertButton>
            </div>

            {listState.status === "error" ? (
              <div className="pane-empty" role="alert">
                <h3 className="pane-empty__title">
                  {searching ? "Cannot Search" : "Cannot Load Conversations"}
                </h3>
                <p className="pane-empty__text">{listState.error}</p>
              </div>
            ) : !ready && conversations.length === 0 ? (
              <div className="msg-scroll" aria-busy="true" />
            ) : conversations.length === 0 ? (
              <EmptyList
                overview={overview}
                filtered={filter !== "all"}
                sample={source.kind === "sample"}
                searching={searching}
              />
            ) : (
              <MessageList
                conversations={conversations}
                selectedId={selected?.id ?? null}
                onOpen={(id) => {
                  setSelectedId(id);
                  compose.hideNew();
                }}
                accounts={overview.accounts}
                tags={overview.tags}
                now={now}
                {...(terms ? { highlight: terms } : {})}
              />
            )}
          </>
        )}
      </section>

      <ReadingPane
        conversation={view.kind === "quarantine" && !searching ? null : selected}
        owner={overview.owner}
        tags={overview.tags}
      />

      <ContactSidebar
        conversation={view.kind === "quarantine" && !searching ? null : selected}
        accounts={overview.accounts}
        open={sidebarOpen}
        onToggle={() => {
          setSidebarOpen((o) => !o);
        }}
      />
    </main>
  );
}
