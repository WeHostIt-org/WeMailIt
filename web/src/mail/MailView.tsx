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
import {
  addOutcomes,
  flagNotice,
  incomplete,
  joinNotices,
  moveNotice,
  refusedNotice,
  tooManyNotice,
  type ActionNotice,
} from "./actionNotice.ts";
import { ContactSidebar } from "./ContactSidebar.tsx";
import { ConversationMenu, type MenuAction } from "./ConversationMenu.tsx";
import { below, type Point } from "./floating.ts";
import { ROLE_ICON } from "./folderIcons.ts";
import { FolderPane } from "./FolderPane.tsx";
import { useMailSource } from "./mailSourceContext.ts";
import { MessageList, type ListChoice } from "./MessageList.tsx";
import {
  NO_OUTCOME,
  type ActionOutcome,
  type Conversation,
  type Folder,
  type ListFilter,
  type ListSort,
  type MailboxOverview,
  type MailboxView,
  type MoveRole,
} from "./model.ts";
import { MoveToPicker, type PickerFolder } from "./MoveToPicker.tsx";
import { ReadingPane, type ReaderActions, type SeveralChosen } from "./ReadingPane.tsx";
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
  /** Which load it came from: counted up each time the list is asked for (`loads`). */
  loadedAt: number;
}

const plural = (n: number, one: string, many: string) => `${String(n)} ${n === 1 ? one : many}`;

/** How long a conversation the person opened must stay open before it is marked read. */
export const READ_DWELL_MS = 1000;

/** The engine's limit for one change when the source does not say its own. */
const DEFAULT_ACTION_LIMIT = 1000;

/** Why Move To cannot be used for conversations of two accounts. */
export const MOVE_TWO_ACCOUNTS = "Choose conversations from one account to move them to a folder.";

type Patch = Partial<Pick<Conversation, "unread" | "flagged">>;

/**
 * One action's change, shown before the source confirms it: conversations removed from
 * the list, and read and flag states, by conversation id. Every pending change is
 * applied, in order, over whatever listing is current. When its request settles, the
 * conversations it could not change are taken out of it (the listing shows them as they
 * are), and it stays only for listings asked for before that (`settledAt`): a listing
 * asked for later comes from the source after the change and shows it itself.
 */
interface PendingChange {
  id: number;
  removed: ReadonlySet<string>;
  patches: ReadonlyMap<string, Patch>;
  /** `loads` when its request settled; null while it is under way. */
  settledAt: number | null;
}

/** Whether a pending change still applies to a listing. */
const appliesTo = (change: PendingChange, listing: Listing | undefined) =>
  change.settledAt === null || listing === undefined || listing.loadedAt <= change.settledAt;

/** Whether a key press belongs to a text field (shortcuts leave those alone). */
function isTyping(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  return (
    target.isContentEditable ||
    ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName) ||
    target.closest('[contenteditable="true"]') !== null
  );
}

/** The folder names the window uses for a move by purpose. */
const ROLE_NAME: Record<MoveRole, string> = {
  archive: "Archive",
  trash: "Trash",
  junk: "Junk",
  inbox: "Inbox",
};

const reasonOf = (err: unknown) => (err instanceof Error ? err.message : String(err));

/** Conversations grouped by the folder they are listed from: one change per folder. */
function byFolder(list: Conversation[]): { folderId: string; ids: string[] }[] {
  const groups = new Map<string, string[]>();
  for (const c of list) groups.set(c.folderId, [...(groups.get(c.folderId) ?? []), c.id]);
  return [...groups].map(([folderId, ids]) => ({ folderId, ids }));
}

/** Messages a change of these conversations covers. */
const messagesIn = (list: Conversation[]) => list.reduce((sum, c) => sum + c.messageCount, 0);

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

/** The right-click menu, open for one row. */
interface MenuState {
  rowId: string;
  at: Point;
}

/** The Move To picker, open for these conversations. */
interface PickerState {
  ids: string[];
  at: Point;
  /** Where the focus goes back to: the toolbar's Move To, or the row of the menu. */
  from: "toolbar" | "menu";
  rowId?: string;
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
  // The conversation opened for the person after a move (or kept unread by Mark Unread):
  // shown, but not marked read until they choose it themselves (click, Enter).
  const [autoOpenedId, setAutoOpenedId] = useState<string | null>(null);
  // Two or more chosen conversations (empty while one at a time), and the row clicked
  // last (Shift+click ranges start there; Clear goes back to it).
  const [chosenIds, setChosenIds] = useState<readonly string[]>([]);
  const [anchorId, setAnchorId] = useState<string | null>(null);
  const [menu, setMenu] = useState<MenuState | null>(null);
  const [picker, setPicker] = useState<PickerState | null>(null);
  const [limit, setLimit] = useState(DEFAULT_ACTION_LIMIT);
  const [sidebarOpen, setSidebarOpen] = useState(
    () => initialSidebarOpen ?? window.innerWidth >= SIDEBAR_MIN_WINDOW,
  );
  const moveToRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    let live = true;
    source.actionLimit?.().then(
      (n) => {
        if (live) setLimit(n);
      },
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [source]);

  const searching = search !== "" && source.search !== undefined;
  const searchFolderId = searchFolderOf(view, overview.folders);

  // A new filter, sort or search ends the choice (and closes the menu and the picker):
  // a choice the new list hides must not come back when it shows those rows again, nor
  // be changed by the next action. Adjusted during render, once per change.
  const listKey = [filter, sort, searching ? search : "", searchFolderId ?? ""].join("\u0000");
  const [choiceKey, setChoiceKey] = useState(listKey);
  if (choiceKey !== listKey) {
    setChoiceKey(listKey);
    setChosenIds([]);
    setAnchorId(null);
    setMenu(null);
    setPicker(null);
  }
  // Bumped to load the list again after an action that only partly worked.
  const [reloads, setReloads] = useState(0);
  // Counted up each time the list is asked for (see `PendingChange.settledAt`).
  const loads = useRef(0);
  const load = useCallback(async (): Promise<Listing> => {
    const loadedAt = ++loads.current;
    const reload = reloads;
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
        reload,
        loadedAt,
      };
    }
    return {
      conversations: await source.listConversations({ view, filter, sort }),
      reload,
      loadedAt,
    };
  }, [source, view, filter, sort, searching, search, searchFolderId, reloads]);
  const listState = useAsync(load);
  const listing = asyncValue(listState);

  // Actions show at once and are taken back if the source refuses them.
  const [changes, setChanges] = useState<readonly PendingChange[]>([]);
  const conversations = useMemo(() => {
    const shownChanges = changes.filter((c) => appliesTo(c, listing));
    return (listing?.conversations ?? [])
      .filter((c) => !shownChanges.some((p) => p.removed.has(c.id)))
      .map((c) => {
        let shown = c;
        for (const p of shownChanges) {
          const patch = p.patches.get(c.id);
          if (patch) shown = { ...shown, ...patch };
        }
        return shown;
      });
  }, [listing, changes]);
  // The current listing, for dropping changes no listing needs any more.
  const listingRef = useRef(listing);
  useLayoutEffect(() => {
    listingRef.current = listing;
  });
  const terms = useMemo(() => (searching ? parseSearch(search) : undefined), [searching, search]);

  // Folder counts after an action: the source's own, loaded again (until the next
  // overview replaces them).
  const [counted, setCounted] = useState<{ base: MailboxOverview; value: MailboxOverview } | null>(
    null,
  );
  const shown = counted?.base === overview ? counted.value : overview;

  // Focus inside the list stays there when its rows are replaced (new results, the
  // folder back after a search, or a row archived): a removed row would leave focus on
  // the page body. After a move of the open conversation, focus moves to the one opened
  // next ("opened"); after a move from the right-click menu or the picker, to the list.
  const listRef = useRef<HTMLElement>(null);
  const listHadFocus = useRef(false);
  const focusAfter = useRef<"opened" | "list" | null>(null);
  useLayoutEffect(() => {
    const want = focusAfter.current;
    const list = listRef.current;
    if (want) {
      focusAfter.current = null;
      const opened =
        want === "opened"
          ? list?.querySelector<HTMLElement>('[role="option"][aria-selected="true"]')
          : null;
      const active = document.activeElement;
      const lost = active === null || active === document.body;
      const row =
        opened ?? (lost ? list?.querySelector<HTMLElement>('[role="option"][tabindex="0"]') : null);
      if (row) {
        row.focus();
        return;
      }
    }
    const active = document.activeElement;
    if (!listHadFocus.current || (active !== null && active !== document.body)) return;
    list?.querySelector<HTMLElement>('[role="option"][tabindex="0"]')?.focus();
  }, [conversations]);
  // Keep the open conversation while it is listed; otherwise open the first one.
  const selected = conversations.find((c) => c.id === selectedId) ?? conversations[0] ?? null;

  const chosenSet = useMemo(() => new Set(chosenIds), [chosenIds]);
  const chosenList = conversations.filter((c) => chosenSet.has(c.id));
  const multi = chosenList.length >= 2;
  const actionsAllowed = !(view.kind === "quarantine" && !searching);
  const actionsOn = actionsAllowed ? selected : null;
  /** What the toolbar and the keys change: every chosen conversation, or the open one. */
  const targets: Conversation[] = !actionsAllowed
    ? []
    : multi
      ? chosenList
      : actionsOn
        ? [actionsOn]
        : [];
  const inJunk =
    view.kind === "folder" && overview.folders.find((f) => f.id === view.folderId)?.role === "junk";

  const [notice, setNotice] = useState<ActionNotice | null>(null);
  const recount = useCallback(() => {
    source.getOverview().then(
      (value) => {
        setCounted({ base: overview, value });
      },
      () => undefined,
    );
  }, [source, overview]);

  // Actions whose requests are under way, and whether one of them wants the list loaded
  // again: it is, once, when the last of them has settled.
  const nextChange = useRef(0);
  const inFlight = useRef(0);
  const reloadWanted = useRef(false);
  /** Shows a change at once; returns what to call when its request has settled. */
  const startChange = useCallback((change: Pick<PendingChange, "removed" | "patches">) => {
    const id = ++nextChange.current;
    inFlight.current += 1;
    setChanges((cs) => [...cs, { id, ...change, settledAt: null }]);
    /** `undone`: the conversations it did not change; `reload`: load the list again. */
    return (undone: Iterable<string>, reload: boolean) => {
      const back = new Set(undone);
      const settledAt = loads.current;
      setChanges((cs) =>
        cs
          .map((c) =>
            c.id === id
              ? {
                  ...c,
                  removed: new Set([...c.removed].filter((x) => !back.has(x))),
                  patches: new Map([...c.patches].filter(([x]) => !back.has(x))),
                  settledAt,
                }
              : c,
          )
          // Changes the current listing already shows are dropped.
          .filter((c) => appliesTo(c, listingRef.current)),
      );
      inFlight.current -= 1;
      reloadWanted.current ||= reload;
      if (inFlight.current === 0 && reloadWanted.current) {
        reloadWanted.current = false;
        setReloads((n) => n + 1);
      }
    };
  }, []);

  // What the window shows now, for an action that settles later.
  const latest = useRef({ view, filter, sort, search, selectedId, chosenIds });
  useLayoutEffect(() => {
    latest.current = { view, filter, sort, search, selectedId, chosenIds };
  });

  /**
   * Flags or read state of conversations (their messages in their folder), one change
   * per folder. `quiet` (the automatic mark-read): a failure only takes the change back,
   * without a message, since the person did not ask for it.
   */
  const setFlags = useCallback(
    (
      list: Conversation[],
      change: { seen?: boolean; flagged?: boolean },
      what: string,
      quiet = false,
    ) => {
      const setFlagsOf = source.setFlags?.bind(source);
      if (!setFlagsOf || list.length === 0) return;
      if (!quiet) {
        const messages = messagesIn(list);
        if (messages > limit) {
          setNotice(tooManyNotice(limit, messages));
          return;
        }
        setNotice(null);
      }
      const patch: Patch = {
        ...(change.seen === undefined ? {} : { unread: !change.seen }),
        ...(change.flagged === undefined ? {} : { flagged: change.flagged }),
      };
      const settle = startChange({
        removed: new Set(),
        patches: new Map(list.map((c) => [c.id, patch])),
      });
      const groups = byFolder(list);
      void Promise.allSettled(
        groups.map((g) => setFlagsOf({ folderId: g.folderId, conversationIds: g.ids }, change)),
      ).then((results) => {
        recount();
        let outcome: ActionOutcome = NO_OUTCOME;
        let refused = 0;
        let reason = "";
        // A refused folder's conversations show as the listing has them again.
        const restore: string[] = [];
        results.forEach((r, i) => {
          const g = groups[i];
          if (!g) return;
          if (r.status === "fulfilled") {
            outcome = addOutcomes(outcome, r.value);
            return;
          }
          refused += g.ids.length;
          reason ||= reasonOf(r.reason);
          restore.push(...g.ids);
        });
        settle(restore, incomplete(outcome));
        if (quiet) return;
        const shownNotice = joinNotices(
          refused > 0 ? refusedNotice("change", refused, reason) : null,
          flagNotice(outcome, what),
        );
        if (shownNotice) setNotice(shownNotice);
      });
    },
    [source, startChange, recount, limit, setNotice],
  );

  /**
   * Moves conversations: Archive, Delete (to Trash), Junk, Not Junk (to the Inbox) or Move
   * To a folder, one change per folder they are listed from. The rows leave the list at
   * once; if the open conversation (or the choice of several) moved, the choice ends and
   * the conversation below the last one moved opens, not marked read.
   */
  const move = useCallback(
    (list: Conversation[], destination: MoveRole | Folder) => {
      const moveOf = source.moveConversations?.bind(source);
      if (!moveOf || list.length === 0) return;
      const role = typeof destination === "string" ? destination : null;
      const to = typeof destination === "string" ? ROLE_NAME[destination] : destination.name;
      const folderOf = (id: string) => overview.folders.find((f) => f.id === id);

      // Refused here when the answer is known, without a request.
      if (role === "trash" && list.some((c) => folderOf(c.folderId)?.role === "trash")) {
        setNotice({
          text: "These messages are already in Trash. WeMailIt does not delete mail permanently.",
        });
        return;
      }
      if (role) {
        const accounts = [...new Set(list.map((c) => c.accountId))];
        const without = accounts.find(
          (a) => !overview.folders.some((f) => f.accountId === a && f.role === role),
        );
        if (without !== undefined) {
          const who =
            accounts.length === 1
              ? "This account"
              : (overview.accounts.find((a) => a.id === without)?.address ?? "One account");
          setNotice({ text: `${who} has no ${to} folder.` });
          return;
        }
      }
      // Conversations already where they would go stay; if that is all of them, nothing
      // is sent (Archive inside Archive, a Move To the current folder).
      const moving = list.filter((c) =>
        typeof destination === "string"
          ? folderOf(c.folderId)?.role !== destination
          : c.folderId !== destination.id,
      );
      if (moving.length === 0) {
        setNotice({
          text: role
            ? `These messages are already in ${to}.`
            : "These messages are already in this folder.",
        });
        return;
      }
      const messages = messagesIn(moving);
      if (messages > limit) {
        setNotice(tooManyNotice(limit, messages));
        return;
      }

      const ids = new Set(moving.map((c) => c.id));
      const endsChoice = multi && moving.some((c) => chosenSet.has(c.id));
      const wasOpen = endsChoice || (!multi && selected !== null && ids.has(selected.id));
      const last = conversations.reduce((at, c, i) => (ids.has(c.id) ? i : at), -1);
      const next =
        conversations.slice(last + 1).find((c) => !ids.has(c.id)) ??
        conversations
          .slice(0, Math.max(0, last))
          .filter((c) => !ids.has(c.id))
          .pop() ??
        null;
      const before = { selectedId, autoOpenedId, chosenIds, anchorId };
      // What the move leaves on screen: the choice comes back only if it still is.
      const left = { view, filter, sort, search, selectedId: wasOpen ? (next?.id ?? null) : null };
      const settle = startChange({ removed: ids, patches: new Map() });
      if (wasOpen) {
        setSelectedId(next?.id ?? null);
        setAutoOpenedId(next?.id ?? null);
        setChosenIds([]);
        setAnchorId(next?.id ?? null);
        focusAfter.current = "opened";
      } else focusAfter.current = "list";
      setNotice(null);

      const groups = byFolder(moving);
      const where = role ?? { folderId: (destination as Folder).id };
      void Promise.allSettled(
        groups.map((g) => moveOf({ folderId: g.folderId, conversationIds: g.ids }, where)),
      ).then((results) => {
        recount();
        let outcome: ActionOutcome = NO_OUTCOME;
        let refused = 0;
        let reason = "";
        // Rows that did not leave (refused, or not every message moved) come back.
        const restore: string[] = [];
        // The folders the copies stayed in, for each kind of outcome that names them.
        const copiedFrom = new Set<string>();
        const markedFrom = new Set<string>();
        results.forEach((r, i) => {
          const g = groups[i];
          if (!g) return;
          if (r.status === "fulfilled") {
            outcome = addOutcomes(outcome, r.value);
            if (incomplete(r.value)) restore.push(...g.ids);
            const name = folderOf(g.folderId)?.name ?? "this folder";
            if (r.value.copiedNotRemoved > 0) copiedFrom.add(name);
            if (r.value.copiedMarkedDeleted > 0) markedFrom.add(name);
            return;
          }
          refused += g.ids.length;
          reason ||= reasonOf(r.reason);
          restore.push(...g.ids);
        });
        settle(restore, incomplete(outcome));
        // Refused as a whole: the choice comes back as it was, if the window still shows
        // what the move left (otherwise only the rows come back).
        const current = latest.current;
        if (
          refused === moving.length &&
          wasOpen &&
          current.view === left.view &&
          current.filter === left.filter &&
          current.sort === left.sort &&
          current.search === left.search &&
          current.selectedId === left.selectedId &&
          current.chosenIds.length === 0
        ) {
          setSelectedId(before.selectedId);
          setAutoOpenedId(before.autoOpenedId);
          setChosenIds(before.chosenIds);
          setAnchorId(before.anchorId);
        }
        const shownNotice = joinNotices(
          refused > 0 ? refusedNotice("move", refused, reason, to) : null,
          moveNotice(outcome, { to, from: { copied: [...copiedFrom], marked: [...markedFrom] } }),
        );
        if (shownNotice) setNotice(shownNotice);
      });
    },
    [
      source,
      overview,
      conversations,
      selected,
      selectedId,
      autoOpenedId,
      chosenIds,
      chosenSet,
      anchorId,
      multi,
      limit,
      view,
      filter,
      sort,
      search,
      startChange,
      recount,
      setNotice,
    ],
  );

  /** Mark Unread keeps the open conversation unread until the person chooses it again. */
  const markUnread = (list: Conversation[]) => {
    setFlags(list, { seen: false }, "marked unread");
    if (!multi && selected && list.some((c) => c.id === selected.id)) setAutoOpenedId(selected.id);
  };
  const toggleRead = (list: Conversation[]) => {
    if (list.some((c) => c.unread)) setFlags(list, { seen: true }, "marked read");
    else markUnread(list);
  };
  const toggleFlag = (list: Conversation[]) => {
    const all = list.length > 0 && list.every((c) => c.flagged);
    setFlags(list, { flagged: !all }, all ? "unflagged" : "flagged");
  };
  const junk = (list: Conversation[]) => {
    move(list, inJunk ? "inbox" : "junk");
  };

  // ---- Choosing several conversations ----

  const focusRow = (id: string) => {
    const rows = listRef.current?.querySelectorAll<HTMLElement>("[data-conversation-id]") ?? [];
    for (const row of rows) if (row.dataset.conversationId === id) row.focus();
  };
  const listedIds = conversations.map((c) => c.id);
  /** The choice the next Ctrl+click changes: the chosen ones, or the open one if chosen. */
  const choiceBase = (): string[] =>
    multi
      ? chosenList.map((c) => c.id)
      : actionsOn && actionsOn.id === selectedId
        ? [actionsOn.id]
        : [];
  const applyChoice = (ids: string[], anchor: string | null) => {
    const next = listedIds.filter((id) => ids.includes(id));
    setMenu(null);
    setPicker(null);
    if (next.length <= 1) {
      const one = next[0];
      if (one) {
        setSelectedId(one);
        setAutoOpenedId(one);
      }
      setChosenIds([]);
    } else setChosenIds(next);
    setAnchorId(anchor);
  };
  /** Clear (or Escape in the list): back to the conversation clicked last. */
  const endChoice = () => {
    const back =
      anchorId !== null && listedIds.includes(anchorId) ? anchorId : (chosenList[0]?.id ?? null);
    setChosenIds([]);
    setMenu(null);
    setPicker(null);
    if (back) {
      setSelectedId(back);
      setAutoOpenedId(back);
      focusRow(back);
    }
  };
  const chooseAll = () => {
    applyChoice(listedIds, anchorId ?? selected?.id ?? null);
  };
  const choice: ListChoice = {
    chosen: multi ? chosenSet : new Set(),
    onToggle: (id) => {
      const base = choiceBase();
      const next = base.includes(id)
        ? base.length > 1
          ? base.filter((x) => x !== id)
          : base
        : [...base, id];
      applyChoice(next, id);
    },
    onRange: (id) => {
      const start =
        anchorId !== null && listedIds.includes(anchorId)
          ? anchorId
          : selectedId !== null && listedIds.includes(selectedId)
            ? selectedId
            : id;
      const a = listedIds.indexOf(start);
      const b = listedIds.indexOf(id);
      applyChoice(listedIds.slice(Math.min(a, b), Math.max(a, b) + 1), start);
    },
    // As in any list: the choice is the range from the anchor to the row moved to, so
    // moving back towards the anchor shrinks it again. From a row outside the choice, a
    // new range starts there.
    onExtend: (from, to) => {
      const start =
        anchorId !== null && listedIds.includes(anchorId) && choiceBase().includes(from)
          ? anchorId
          : from;
      const a = listedIds.indexOf(start);
      const b = listedIds.indexOf(to);
      applyChoice(listedIds.slice(Math.min(a, b), Math.max(a, b) + 1), start);
    },
    onChooseAll: chooseAll,
    onEnd: endChoice,
    onMenu: (id, at) => {
      setPicker(null);
      setMenu({ rowId: id, at });
    },
    menuRowId: menu?.rowId ?? null,
  };

  // ---- Move To picker and the right-click menu ----

  const openPicker = (
    list: Conversation[],
    at: Point,
    from: PickerState["from"],
    rowId?: string,
  ) => {
    if (list.length === 0) return;
    if (new Set(list.map((c) => c.accountId)).size > 1) {
      setNotice({ text: MOVE_TWO_ACCOUNTS });
      return;
    }
    setMenu(null);
    setPicker({ ids: list.map((c) => c.id), at, from, ...(rowId ? { rowId } : {}) });
  };
  const closePicker = (restoreFocus: boolean) => {
    const was = picker;
    setPicker(null);
    if (!restoreFocus || !was) return;
    if (was.from === "toolbar") moveToRef.current?.focus();
    else if (was.rowId) focusRow(was.rowId);
  };
  const pickerList = picker ? conversations.filter((c) => picker.ids.includes(c.id)) : [];
  const pickerAccount = pickerList[0]?.accountId;
  const pickerFrom = new Set(pickerList.map((c) => c.folderId));
  const pickerFolders: PickerFolder[] = shown.folders
    .filter((f) => f.accountId === pickerAccount)
    .map((f) => ({
      folder: f,
      icon: ROLE_ICON[f.role],
      parentName: f.parentId ? shown.folders.find((p) => p.id === f.parentId)?.name : undefined,
      current: pickerFrom.size === 1 && pickerFrom.has(f.id),
      hint:
        f.role === "junk"
          ? "Same As Junk"
          : f.role === "trash"
            ? "Same As Delete"
            : inJunk && f.role === "inbox"
              ? "Same As Not Junk"
              : undefined,
    }));
  /** Junk, Trash and the Inbox from Junk do what Junk, Delete and Not Junk do. */
  const chooseFolder = (folder: Folder) => {
    setPicker(null);
    if (folder.role === "junk") move(pickerList, "junk");
    else if (folder.role === "trash") move(pickerList, "trash");
    else if (inJunk && folder.role === "inbox") move(pickerList, "inbox");
    else move(pickerList, folder);
  };

  const closeMenu = () => {
    setMenu(null);
  };
  /** A right-click on a chosen row changes every chosen one; on any other row, that row. */
  const menuList = menu
    ? multi && chosenSet.has(menu.rowId)
      ? chosenList
      : conversations.filter((c) => c.id === menu.rowId)
    : [];
  // The menu and the picker close when their conversations are no longer listed (moved
  // by another action, or gone after a reload): nothing would be drawn, but the keys
  // would stay blocked and Move To would still say it is open.
  if (menu && menuList.length === 0) setMenu(null);
  if (picker && pickerList.length === 0) setPicker(null);
  /** The right-click menu: the toolbar's actions, in its order, each with its key. */
  const menuGroups = (list: Conversation[]): MenuAction[][] => {
    const flags = source.setFlags !== undefined;
    const moves = source.moveConversations !== undefined;
    const replies = list.length === 1 && compose.available;
    const unread = list.some((c) => c.unread);
    const flagged = list.length > 0 && list.every((c) => c.flagged);
    const twoAccounts = new Set(list.map((c) => c.accountId)).size > 1;
    return [
      [
        { key: "reply", label: "Reply", icon: "reply", enabled: replies },
        { key: "replyAll", label: "Reply All", icon: "replyAll", enabled: replies },
        { key: "forward", label: "Forward", icon: "forward", enabled: replies },
      ],
      [
        unread
          ? {
              key: "read",
              label: "Mark Read",
              icon: "mailOpen",
              shortcut: "Shift+I",
              enabled: flags,
              returnFocus: true,
            }
          : {
              key: "unread",
              label: "Mark Unread",
              icon: "mailDot",
              shortcut: "Shift+U",
              enabled: flags,
              returnFocus: true,
            },
        {
          key: "flag",
          label: flagged ? "Remove Flag" : "Flag",
          icon: "flag",
          enabled: flags,
          returnFocus: true,
        },
      ],
      [
        { key: "archive", label: "Archive", icon: "archive", shortcut: "E", enabled: moves },
        {
          key: "delete",
          label: "Delete",
          icon: "trash",
          shortcut: "Del",
          danger: true,
          enabled: moves,
        },
        {
          key: "junk",
          label: inJunk ? "Not Junk" : "Junk",
          icon: inJunk ? "notJunk" : "spam",
          shortcut: "Ctrl+Alt+J",
          enabled: moves,
        },
        {
          key: "move",
          label: "Move To…",
          icon: "folderMove",
          shortcut: "V",
          enabled: moves && !twoAccounts,
        },
      ],
    ];
  };
  /** An item of the right-click menu chosen: the menu closes, then it acts. */
  const onMenuAction = (key: string) => {
    const list = menuList;
    const at = menu?.at ?? { x: 0, y: 0 };
    const rowId = menu?.rowId;
    closeMenu();
    const one = list[0];
    switch (key) {
      case "reply":
      case "replyAll":
      case "forward":
        if (list.length !== 1 || !one) return;
        setSelectedId(one.id);
        setAutoOpenedId(null);
        setChosenIds([]);
        compose.openReply(one, key);
        return;
      case "read":
        setFlags(list, { seen: true }, "marked read");
        return;
      case "unread":
        markUnread(list);
        return;
      case "flag":
        toggleFlag(list);
        return;
      case "archive":
        move(list, "archive");
        return;
      case "delete":
        move(list, "trash");
        return;
      case "junk":
        junk(list);
        return;
      case "move":
        openPicker(list, at, "menu", rowId);
        return;
    }
  };

  // A conversation the person opened is marked read once it stayed open a moment.
  // Opening alone never changes anything: the first one, and the next one after a move,
  // opened for them, stay unread until they choose them.
  const readCandidate =
    !multi &&
    selected !== null &&
    selected.id === selectedId &&
    selected.id !== autoOpenedId &&
    selected.unread &&
    source.setFlags
      ? selected
      : null;
  const markRead = useEffectEvent((id: string) => {
    if (readCandidate?.id === id) setFlags([readCandidate], { seen: true }, "marked read", true);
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

  const can = targets.length > 0;
  const allFlagged = can && targets.every((c) => c.flagged);
  const twoAccounts = new Set(targets.map((c) => c.accountId)).size > 1;
  const toggleMoveTo = () => {
    if (picker?.from === "toolbar") closePicker(true);
    else openPicker(targets, below(moveToRef.current), "toolbar");
  };
  const readerActions: ReaderActions = {
    onArchive:
      source.moveConversations && can
        ? () => {
            move(targets, "archive");
          }
        : undefined,
    onDelete:
      source.moveConversations && can
        ? () => {
            move(targets, "trash");
          }
        : undefined,
    onJunk:
      source.moveConversations && can
        ? () => {
            junk(targets);
          }
        : undefined,
    notJunk: inJunk,
    onToggleRead:
      source.setFlags && can
        ? () => {
            toggleRead(targets);
          }
        : undefined,
    markRead: !can || targets.some((c) => c.unread),
    onToggleFlag:
      source.setFlags && can
        ? () => {
            toggleFlag(targets);
          }
        : undefined,
    flagged: allFlagged,
    onMoveTo: source.moveConversations && can ? toggleMoveTo : undefined,
    moveToOpen: picker?.from === "toolbar",
    moveToBlocked: twoAccounts ? MOVE_TWO_ACCOUNTS : null,
    moveToRef,
    notice,
    onDismissNotice: () => {
      setNotice(null);
    },
  };

  const composing =
    compose.newOpen || (selected !== null && compose.drafts.has(replyKey(selected.id)));

  /**
   * The conversations a shortcut changes, from where the key was pressed (a row of the
   * list, or the reading pane): every chosen conversation while several are chosen,
   * otherwise the open one if the person chose it (or it opened after a move). Nothing
   * elsewhere, and never the first conversation shown only because nothing was chosen.
   */
  const shortcutTargets = (target: EventTarget | null): Conversation[] => {
    if (!(target instanceof Element) || !actionsAllowed) return [];
    const list = listRef.current;
    if (list?.contains(target)) {
      const row = target.closest<HTMLElement>('[role="option"][data-conversation-id]');
      if (!row || !list.contains(row)) return [];
    } else if (target.closest("article.reader[data-mail-reader]") === null) return [];
    if (multi) return chosenList;
    return actionsOn && actionsOn.id === selectedId ? [actionsOn] : [];
  };

  // E archives, Delete moves to Trash, Shift+U and Shift+I mark unread and read, V opens
  // Move To, Ctrl+Alt+J is Junk (Not Junk inside Junk): only from the list or the reading
  // pane, not while typing, and not while a menu, a dialog or the composer is open.
  // Letters are matched by the key's place (`code`), so they work on every keyboard
  // layout, also where the key types another letter (Cyrillic, Greek).
  const onShortcut = useEffectEvent((e: KeyboardEvent) => {
    if (e.defaultPrevented || e.repeat || e.metaKey) return;
    if (isTyping(e.target) || menu !== null || picker !== null) return;
    const code = e.code;
    // AltGr arrives as Ctrl+Alt on Windows: AltGr+J types a character, it is not Junk.
    const altGraph = e.getModifierState("AltGraph");
    const junkKey = e.ctrlKey && e.altKey && !e.shiftKey && !altGraph && code === "KeyJ";
    if ((e.ctrlKey || e.altKey) && !junkKey) return;
    if (composing || document.querySelector('[aria-modal="true"]') !== null) return;
    const moves = source.moveConversations !== undefined;
    const flags = source.setFlags !== undefined;
    let run: ((list: Conversation[]) => void) | null = null;
    if (junkKey && moves) run = junk;
    else if (code === "KeyE" && moves)
      run = (list) => {
        move(list, "archive");
      };
    else if (e.key === "Delete" && moves)
      run = (list) => {
        move(list, "trash");
      };
    else if (e.shiftKey && code === "KeyU" && flags) run = markUnread;
    else if (e.shiftKey && code === "KeyI" && flags)
      run = (list) => {
        setFlags(list, { seen: true }, "marked read");
      };
    else if (!e.shiftKey && code === "KeyV" && moves)
      run = (list) => {
        openPicker(list, below(moveToRef.current), "toolbar");
      };
    if (!run) return;
    const list = shortcutTargets(e.target);
    if (list.length === 0) return;
    e.preventDefault();
    run(list);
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
  const selectedCount = multi ? chosenList.length : selected !== null ? 1 : 0;
  useEffect(() => {
    if (ready) onListInfo({ total, selected: selectedCount });
  }, [ready, total, selectedCount, onListInfo]);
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
      setChosenIds([]);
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

  const several: SeveralChosen | null = multi
    ? {
        conversations: chosenList,
        where: whereOf(chosenList, shown),
        onClear: endChoice,
      }
    : null;
  const allChosen = multi && chosenList.length === conversations.length;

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
          setChosenIds([]);
          setAnchorId(null);
          setMenu(null);
          setPicker(null);
          setNotice(null);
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
            {multi ? (
              <div
                className="list-toolbar sel-bar"
                role="toolbar"
                aria-label="Chosen Conversations"
              >
                <button
                  type="button"
                  className="sel-box"
                  aria-label={allChosen ? "Unchoose All" : "Choose All"}
                  title={allChosen ? "Unchoose All" : "Choose All (Ctrl+A)"}
                  onClick={allChosen ? endChoice : chooseAll}
                >
                  <span className={allChosen ? "box on" : "box mixed"}>
                    <Icon name={allChosen ? "check" : "minus"} />
                  </span>
                </button>
                <span className="sel-count" role="status">
                  {chosenList.length} Selected
                </span>
                <span className="spacer" />
                {!allChosen && (
                  <button type="button" className="btn btn-ghost" onClick={chooseAll}>
                    Select All {conversations.length}
                  </button>
                )}
                <button
                  type="button"
                  className="btn btn-ghost"
                  title="Clear (Escape)"
                  onClick={endChoice}
                >
                  Clear
                </button>
              </div>
            ) : (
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
            )}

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
                  setChosenIds([]);
                  setAnchorId(id);
                  setMenu(null);
                  compose.hideNew();
                }}
                accounts={overview.accounts}
                tags={overview.tags}
                now={now}
                choice={choice}
                {...(terms ? { highlight: terms } : {})}
              />
            )}
            {menu && menuList.length > 0 && (
              <ConversationMenu
                groups={menuGroups(menuList)}
                onAction={onMenuAction}
                heading={
                  menuList.length > 1 ? `${String(menuList.length)} Conversations` : undefined
                }
                at={menu.at}
                onClose={closeMenu}
              />
            )}
          </>
        )}
      </section>

      <ReadingPane
        conversation={actionsOn}
        owner={overview.owner}
        tags={overview.tags}
        actions={readerActions}
        several={several}
      />

      {picker && pickerList.length > 0 && (
        <MoveToPicker
          folders={pickerFolders}
          count={pickerList.length}
          account={overview.accounts.find((a) => a.id === pickerAccount)?.address ?? ""}
          at={picker.at}
          {...(picker.from === "toolbar" ? { keep: moveToRef } : {})}
          onChoose={chooseFolder}
          onClose={closePicker}
        />
      )}

      <ContactSidebar
        conversation={!actionsAllowed || multi ? null : selected}
        accounts={overview.accounts}
        open={sidebarOpen}
        onToggle={() => {
          setSidebarOpen((o) => !o);
        }}
      />
    </main>
  );
}

/** "Inbox · dana@example.com", or "Several Folders · 2 Accounts". */
function whereOf(list: Conversation[], overview: MailboxOverview): string {
  const folders = [...new Set(list.map((c) => c.folderId))];
  const accounts = [...new Set(list.map((c) => c.accountId))];
  const folder =
    folders.length === 1
      ? (overview.folders.find((f) => f.id === folders[0])?.name ?? "One Folder")
      : "Several Folders";
  const account =
    accounts.length === 1
      ? (overview.accounts.find((a) => a.id === accounts[0])?.address ?? "One Account")
      : `${String(accounts.length)} Accounts`;
  return `${folder} · ${account}`;
}
