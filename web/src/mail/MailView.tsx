import {
  useCallback,
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";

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
  ActionOutcome,
  Conversation,
  Folder,
  ListFilter,
  ListSort,
  MailboxOverview,
  MailboxView,
  MoveDestination,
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
  /** The reload it came from (see `reloads`). */
  reload: number;
}

const plural = (n: number, one: string, many: string) => `${String(n)} ${n === 1 ? one : many}`;

/** How long a conversation the person opened must stay open before it is marked read. */
export const READ_DWELL_MS = 1000;

/**
 * Changes shown before the source confirms them (removed conversations, read and flag
 * states), for one listing: a new listing comes from the source and replaces them.
 */
interface Pending {
  listing: Listing | undefined;
  removed: ReadonlySet<string>;
  patches: ReadonlyMap<string, Partial<Pick<Conversation, "unread" | "flagged">>>;
}

const NOTHING_PENDING: Omit<Pending, "listing"> = { removed: new Set(), patches: new Map() };

/** Whether a key press belongs to a text field (shortcuts leave those alone). */
function isTyping(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  return (
    target.isContentEditable ||
    ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName) ||
    target.closest('[contenteditable="true"]') !== null
  );
}

const DESTINATION_NAME: Record<MoveDestination, string> = { archive: "Archive", trash: "Trash" };

/** The honest sentence after an action that changed some messages but not all. */
function partly(outcome: ActionOutcome, what: string): string {
  const total = outcome.done + outcome.failed + outcome.unknown;
  const of = plural(total, "message", "messages");
  if (outcome.unknown === 0)
    return `${String(outcome.failed)} of ${of} could not be ${what}. The list shows them as they are now.`;
  const failed =
    outcome.failed > 0 ? ` ${String(outcome.failed)} could not be ${what} at all.` : "";
  return `The connection to the mail server was lost while ${String(outcome.unknown)} of ${of} were being ${what}: they may still be here.${failed} The next sync shows where they are.`;
}

/** Whether an action left messages that did not change, or may not have. */
const incomplete = (outcome: ActionOutcome) => outcome.failed > 0 || outcome.unknown > 0;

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
  // The conversation opened for the person after Archive or Delete: shown, but not marked
  // read until they choose it themselves (click, Enter).
  const [autoOpenedId, setAutoOpenedId] = useState<string | null>(null);
  const [sidebarOpen, setSidebarOpen] = useState(
    () => initialSidebarOpen ?? window.innerWidth >= SIDEBAR_MIN_WINDOW,
  );

  const searching = search !== "" && source.search !== undefined;
  const searchFolderId = searchFolderOf(view, overview.folders);
  // Bumped to load the list again after an action that only partly worked.
  const [reloads, setReloads] = useState(0);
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
        reload: reloads,
      };
    }
    return {
      conversations: await source.listConversations({ view, filter, sort }),
      reload: reloads,
    };
  }, [source, view, filter, sort, searching, search, searchFolderId, reloads]);
  const listState = useAsync(load);
  const listing = asyncValue(listState);

  // Actions show at once and are taken back if the source refuses them.
  const [pendingState, setPending] = useState<Pending>({ listing: undefined, ...NOTHING_PENDING });
  const pending = pendingState.listing === listing ? pendingState : NOTHING_PENDING;
  const conversations = useMemo(
    () =>
      (listing?.conversations ?? [])
        .filter((c) => !pending.removed.has(c.id))
        .map((c) => {
          const patch = pending.patches.get(c.id);
          return patch ? { ...c, ...patch } : c;
        }),
    [listing, pending],
  );
  const terms = useMemo(() => (searching ? parseSearch(search) : undefined), [searching, search]);

  // Folder counts after an action: the source's own, loaded again (until the next
  // overview replaces them).
  const [counted, setCounted] = useState<{ base: MailboxOverview; value: MailboxOverview } | null>(
    null,
  );
  const shown = counted?.base === overview ? counted.value : overview;

  // Focus inside the list stays there when its rows are replaced (new results, the
  // folder back after a search, or a row archived): a removed row would leave focus on
  // the page body. After Archive or Delete, focus moves to the conversation opened next.
  const listRef = useRef<HTMLElement>(null);
  const listHadFocus = useRef(false);
  const focusOpened = useRef(false);
  useLayoutEffect(() => {
    if (focusOpened.current) {
      focusOpened.current = false;
      const row = listRef.current?.querySelector<HTMLElement>(
        '[role="option"][aria-selected="true"]',
      );
      if (row) {
        row.focus();
        return;
      }
    }
    const active = document.activeElement;
    if (!listHadFocus.current || (active !== null && active !== document.body)) return;
    listRef.current?.querySelector<HTMLElement>('[role="option"][tabindex="0"]')?.focus();
  }, [conversations]);
  // Keep the open conversation while it is listed; otherwise open the first one.
  const selected = conversations.find((c) => c.id === selectedId) ?? conversations[0] ?? null;

  const [actionError, setActionError] = useState<string | null>(null);
  const changePending = useCallback(
    (change: (p: Omit<Pending, "listing">) => Omit<Pending, "listing">) => {
      setPending((p) => ({
        listing,
        ...change(p.listing === listing ? p : NOTHING_PENDING),
      }));
    },
    [listing],
  );
  const recount = useCallback(() => {
    source.getOverview().then(
      (value) => {
        setCounted({ base: overview, value });
      },
      () => undefined,
    );
  }, [source, overview]);
  const patch = useCallback(
    (id: string, values: Partial<Pick<Conversation, "unread" | "flagged">> | null) => {
      changePending((p) => {
        const patches = new Map(p.patches);
        if (values) patches.set(id, { ...patches.get(id), ...values });
        else patches.delete(id);
        return { ...p, patches };
      });
    },
    [changePending],
  );

  /**
   * Flags or read state of one conversation (its messages in its folder). `quiet` (the
   * automatic mark-read): a failure only takes the change back, without a message, since
   * the person did not ask for it.
   */
  const setFlags = useCallback(
    (
      conv: Conversation,
      change: { seen?: boolean; flagged?: boolean },
      what: string,
      quiet = false,
    ) => {
      if (!source.setFlags) return;
      const before = { unread: conv.unread, flagged: conv.flagged };
      patch(conv.id, {
        ...(change.seen === undefined ? {} : { unread: !change.seen }),
        ...(change.flagged === undefined ? {} : { flagged: change.flagged }),
      });
      if (!quiet) setActionError(null);
      source.setFlags({ folderId: conv.folderId, conversationIds: [conv.id] }, change).then(
        (outcome) => {
          recount();
          if (incomplete(outcome)) {
            if (!quiet) setActionError(partly(outcome, what));
            setReloads((n) => n + 1);
          }
        },
        (err: unknown) => {
          patch(conv.id, before);
          if (quiet) return;
          setActionError(
            `Cannot change this conversation: ${err instanceof Error ? err.message : String(err)}`,
          );
        },
      );
    },
    [source, patch, recount],
  );

  /** Archive or Delete (a move to Trash): the next conversation opens at once. */
  const move = useCallback(
    (conv: Conversation, destination: MoveDestination) => {
      if (!source.moveConversations) return;
      const name = DESTINATION_NAME[destination];
      const from = overview.folders.find((f) => f.id === conv.folderId);
      const to = overview.folders.find(
        (f) => f.accountId === conv.accountId && f.role === destination,
      );
      // Refused here when the answer is known, without a request.
      if (destination === "trash" && from?.role === "trash") {
        setActionError(
          "These messages are already in Trash. WeMailIt does not delete mail permanently.",
        );
        return;
      }
      if (destination === "archive" && !to) {
        setActionError("This account has no Archive folder.");
        return;
      }
      const index = conversations.findIndex((c) => c.id === conv.id);
      const next = conversations[index + 1] ?? conversations[index - 1] ?? null;
      changePending((p) => ({ ...p, removed: new Set([...p.removed, conv.id]) }));
      // The open conversation moved: the next one opens. Another one (a focused row)
      // moved: the open one stays open.
      const wasOpen = conv.id === selected?.id;
      if (wasOpen) {
        setSelectedId(next?.id ?? null);
        setAutoOpenedId(next?.id ?? null);
        focusOpened.current = true;
      }
      setActionError(null);
      const restore = () => {
        changePending((p) => {
          const removed = new Set(p.removed);
          removed.delete(conv.id);
          return { ...p, removed };
        });
      };
      source
        .moveConversations({ folderId: conv.folderId, conversationIds: [conv.id] }, destination)
        .then(
          (outcome) => {
            recount();
            if (incomplete(outcome)) {
              restore();
              setActionError(partly(outcome, `moved to ${name}`));
              setReloads((n) => n + 1);
            }
          },
          (err: unknown) => {
            restore();
            if (wasOpen) {
              setSelectedId(conv.id);
              setAutoOpenedId(null);
            }
            setActionError(
              `Cannot move this conversation to ${name}: ${err instanceof Error ? err.message : String(err)}`,
            );
          },
        );
    },
    [source, overview, conversations, selected, changePending, recount],
  );

  // A conversation the person opened is marked read once it stayed open a moment.
  // Opening alone never changes anything: the first one, and the next one after Archive
  // or Delete, opened for them, stay unread until they choose them.
  const readCandidate =
    selected !== null &&
    selected.id === selectedId &&
    selected.id !== autoOpenedId &&
    selected.unread &&
    source.setFlags
      ? selected
      : null;
  const markRead = useEffectEvent((id: string) => {
    if (readCandidate?.id === id) setFlags(readCandidate, { seen: true }, "marked read", true);
  });
  const readId = readCandidate?.id ?? null;
  useEffect(() => {
    if (readId === null) return;
    const timer = window.setTimeout(() => {
      markRead(readId);
    }, READ_DWELL_MS);
    return () => {
      window.clearTimeout(timer);
    };
  }, [readId]);

  const actionsOn = view.kind === "quarantine" && !searching ? null : selected;
  const archive =
    source.moveConversations && actionsOn
      ? () => {
          move(actionsOn, "archive");
        }
      : undefined;
  const remove =
    source.moveConversations && actionsOn
      ? () => {
          move(actionsOn, "trash");
        }
      : undefined;
  const toggleFlag =
    source.setFlags && actionsOn
      ? () => {
          setFlags(
            actionsOn,
            { flagged: !actionsOn.flagged },
            actionsOn.flagged ? "unflagged" : "flagged",
          );
        }
      : undefined;

  const composing =
    compose.newOpen || (selected !== null && compose.drafts.has(replyKey(selected.id)));

  /**
   * The conversation a shortcut acts on, from where the key was pressed: the focused row
   * of the list, or the conversation open in the reading pane if the person chose it (or
   * it opened after Archive or Delete). Nothing elsewhere, and never the first
   * conversation shown only because nothing was chosen.
   */
  const shortcutTarget = (target: EventTarget | null): Conversation | null => {
    if (!(target instanceof Element) || actionsOn === null) return null;
    const list = listRef.current;
    if (list?.contains(target)) {
      const row = target.closest<HTMLElement>('[role="option"][data-conversation-id]');
      if (!row || !list.contains(row)) return null;
      return conversations.find((c) => c.id === row.dataset.conversationId) ?? null;
    }
    if (target.closest('article.reader[aria-labelledby="conv-title"]') === null) return null;
    return actionsOn.id === selectedId ? actionsOn : null;
  };

  // E archives, Delete moves to Trash: only from the list or the reading pane, not while
  // typing, and not while a dialog or the composer is open.
  const onShortcut = useEffectEvent((e: KeyboardEvent) => {
    if (e.defaultPrevented || e.repeat || e.ctrlKey || e.metaKey || e.altKey) return;
    if (isTyping(e.target)) return;
    const destination: MoveDestination | undefined =
      e.key === "e" || e.key === "E" ? "archive" : e.key === "Delete" ? "trash" : undefined;
    if (!destination || !source.moveConversations) return;
    if (composing || document.querySelector('[aria-modal="true"]') !== null) return;
    const conv = shortcutTarget(e.target);
    if (!conv) return;
    e.preventDefault();
    move(conv, destination);
  });
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      onShortcut(e);
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onKey);
    };
  }, []);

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

  const { title, meta } = searching
    ? searchTitle(
        search,
        listState.status === "ready" ? listing?.found : undefined,
        searchFolderId === undefined
          ? "Except Junk And Trash"
          : `In ${overview.folders.find((f) => f.id === searchFolderId)?.name ?? "This Folder"}`,
      )
    : viewTitle(view, shown);
  const now = source.now();

  return (
    <main
      className="workspace"
      id="main"
      data-sidebar={sidebarOpen ? "open" : "closed"}
      data-composing={composing ? "true" : undefined}
    >
      <FolderPane
        overview={shown}
        view={view}
        onSelect={(v) => {
          setView(v);
          setSelectedId(null);
          setAutoOpenedId(null);
          setActionError(null);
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
                  setAutoOpenedId(null);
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
        conversation={actionsOn}
        owner={overview.owner}
        tags={overview.tags}
        actions={{
          onArchive: archive,
          onDelete: remove,
          onToggleFlag: toggleFlag,
          error: actionError,
          onDismissError: () => {
            setActionError(null);
          },
        }}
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
