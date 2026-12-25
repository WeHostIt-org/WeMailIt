import {
  useCallback,
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";

import { createPortal } from "react-dom";

import { newComposerKey, useCompose } from "../compose/composeApi.ts";
import { NEW_DRAFT, replyKey } from "../compose/composeState.ts";
import { Composer } from "../compose/Composer.tsx";
import type { ReplyMode } from "../compose/replyDefaults.ts";
import { DraftToastView } from "../compose/DraftParts.tsx";
import { PartialResult, SentToast } from "../compose/SendResults.tsx";
import { useBackStep, useMediaQuery } from "../layout/hooks.ts";
import { FLAG_IN_MORE_QUERY, JUNK_IN_MORE_QUERY, useLayout } from "../layout/layout.ts";
import { PhoneAppBar, PhoneSearchBar, StatusLine, type PhoneChrome } from "../shell/PhoneBars.tsx";
import { DROP, useLayoutPendingFocus } from "../ui/focusRequest.ts";
import { Icon } from "../ui/Icon.tsx";
import { InertButton } from "../ui/Inert.tsx";
import { NOT_AVAILABLE } from "../ui/inertProps.ts";
import { Sheet, SheetItem } from "../ui/Sheet.tsx";
import { useAsync, useKeptValue } from "../ui/useAsync.ts";
import {
  addOutcomes,
  counted as countedOf,
  flagNotice,
  incomplete,
  joinNotices,
  moveNotice,
  refusedNotice,
  tagRefusedNotice,
  tooManyNotice,
  type ActionNotice,
} from "./actionNotice.ts";
import { TagFilter } from "./TagFilter.tsx";
import { TagPicker, TagSheet } from "./TagPicker.tsx";
import { tagStates } from "./tagStates.ts";
import { ContactPage } from "./ContactPage.tsx";
import { ContactSidebar } from "./ContactSidebar.tsx";
import { ConversationMenu, type MenuAction } from "./ConversationMenu.tsx";
import { actionQueue, type ActionQueue } from "./actionQueue.ts";
import { below, type Point } from "./floating.ts";
import { ROLE_ICON } from "./folderIcons.ts";
import { FolderPane } from "./FolderPane.tsx";
import { useMailSource } from "./mailSourceContext.ts";
import { CreateRuleDialog, type RuleSource } from "../settings/CreateRuleDialog.tsx";
import { SnoozeDialog } from "../later/LaterParts.tsx";
import { laterCounts, useLaterLists, useLaterView } from "../later/useLaterView.tsx";
import { useFiltersClient } from "../settings/filtersClientContext.ts";
import { MessageList, type ListChoice, type TouchChoice } from "./MessageList.tsx";
import {
  NO_OUTCOME,
  type ActionOutcome,
  type Conversation,
  type Folder,
  type FolderTagRules,
  type ListFilter,
  type ListSort,
  type MailboxOverview,
  type MailboxView,
  type MoveRole,
  type Tag,
} from "./model.ts";
import { MoveToPicker, type PickerFolder } from "./MoveToPicker.tsx";
import { MoveToSheet } from "./MoveToSheet.tsx";
import { PullToRefresh } from "./PullToRefresh.tsx";
import {
  NoticeStrip,
  ReadingPane,
  type ReaderActions,
  type SeveralChosen,
} from "./ReadingPane.tsx";
import { parseSearch } from "./searchText.ts";
import {
  MoreFilters,
  NoResults,
  ResultNav,
  SaveSearchDialog,
  SearchChips,
  SearchNotes,
  ServerSearch,
} from "./MailSearch.tsx";
import {
  endLine,
  filterContextOf,
  MAX_RESULTS,
  scopeLabel,
  useMailSearch,
  type SearchPerson,
} from "./mailSearchContext.ts";
import {
  type FilterContext,
  filtersSet,
  NO_FILTERS,
  searchParams,
  type ScopeChoice,
  type SearchFilters,
} from "./searchFilters.ts";
import type { SearchedAccount } from "./model.ts";
import { SavedSearches } from "./SavedSearches.tsx";
import { BY_ITSELF, type MailSource } from "./source.ts";
import { FOLDER_READ_ONLY } from "../api/http.ts";
import { folderPath, fullPath } from "./folderTree.ts";
import { keepRecentFoldersOf, recentFolders, rememberFolder } from "./recentFolders.ts";
import {
  flagTitle,
  JUNK_TEXT,
  movedTitle,
  movingTitle,
  noUndoText,
  partlyUndoLabel,
  planFlagUndo,
  planMoveUndo,
  planTagUndo,
  taggingTitle,
  tagTitle,
  undoingTitle,
  undoneTitle,
  undoPartlyText,
  undoRefused,
  type ChangedGroup,
  type RowState,
  type UndoPlan,
  type UndoRequest,
} from "./undo.ts";
import { NOTE_MS, UNDONE_MS, UndoNote, type MailNote } from "./UndoNote.tsx";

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
  /**
   * Counted up after a sync by itself changed the mail: the list is loaded again in
   * place (rows in view keep their place, the open conversation stays open, and a
   * failed load keeps the list as it is, silently).
   */
  listReload?: number;
  /** Reports list size and selection for the status bar. */
  onListInfo: (info: { total: number; selected: number } | null) => void;
  /** Override the starting sidebar state (tests); defaults to open on wide windows. */
  initialSidebarOpen?: boolean;
  /** The search from the search box; empty: show the folder. */
  search?: string;
  /** Ends the search (choosing another folder does). */
  onClearSearch?: () => void;
  /**
   * Below 1100 px: the drawer's place for the folder pane (it is put there instead of
   * its own column), and what to do once a folder is chosen there (close the drawer).
   */
  folderSlot?: HTMLElement | null | undefined;
  onFolderChosen?: (() => void) | undefined;
  /** Below 720 px: the phone layout's own bars (app bar, search screen, Sync). */
  phone?: PhoneChrome | undefined;
  /**
   * The vacation reply's bar, for the account whose mail is shown (undefined in the unified
   * views: every account's): wide windows across the list and the reading pane, the phone
   * above the list.
   */
  vacationBar?: ((accountId: string | undefined) => ReactNode) | undefined;
  /** Manage Tags… (folder pane, tag list): Settings → Tags; without it the link is not shown. */
  onManageTags?: (() => void) | undefined;
}

/** What the list shows: a folder's conversations or search results. */
interface Listing {
  conversations: Conversation[];
  /** Search results only: every match, how many the source returned, each account's copy. */
  found?: { total: number; returned: number; accounts?: SearchedAccount[] };
  /** The reload it came from (see `reloads`). */
  reload: number;
  /** Which load it came from: counted up each time the list is asked for (`loads`). */
  loadedAt: number;
  /**
   * Which list its rows are (folder, filter, sort, search): while another list loads,
   * the rows shown are still this one's, so the list keeps its place and counts nothing
   * until the new rows are there; then it starts at the top.
   */
  listId: string;
  /** The `listReload` it was loaded for: a new one is a load after a sync by itself. */
  background: number;
  /**
   * It was loaded by itself after a sync by itself (marked `ReadOptions.byItself`): the open
   * conversation, if its row changed, then loads again by itself too.
   */
  byItself: boolean;
}

const plural = (n: number, one: string, many: string) => `${String(n)} ${n === 1 ? one : many}`;

/** How long a conversation the person opened must stay open before it is marked read. */
export const READ_DWELL_MS = 1000;

/** The engine's limit for one change when the source does not say its own. */
const DEFAULT_ACTION_LIMIT = 1000;

/** Why Move To cannot be used for conversations of two accounts. */
export const MOVE_TWO_ACCOUNTS = "Choose conversations from one account to move them to a folder.";

type Patch = Partial<Pick<Conversation, "unread" | "flagged" | "tagIds">>;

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
  // A search of filters alone has no words to name.
  const heading = text.trim() === "" ? "Filtered Results" : `Results For “${text}”`;
  const forText = text.trim() === "" ? "For These Filters" : `For “${text}”`;
  if (found === undefined) return { title: heading, meta: `Searching · ${scope}` };
  if (found.total === 0) return { title: "No Results", meta: `${forText} · ${scope}` };
  const count =
    found.returned < found.total
      ? `Newest ${found.returned.toLocaleString()} Of ${found.total.toLocaleString()} ${found.total === 1 ? "Conversation" : "Conversations"}${found.returned >= 1000 ? ": Add Words Or Filters" : ""}`
      : plural(found.total, "Conversation", "Conversations");
  return { title: heading, meta: `${count} · ${scope}` };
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
    case "tag": {
      const tag = overview.tags.find((t) => t.id === view.tagId);
      const n = tag?.conversationCount;
      return {
        title: tag?.name ?? "Tag",
        meta:
          n === undefined
            ? "Tag · All Accounts"
            : `Tag · All Accounts · ${String(n)} ${n === 1 ? "conversation" : "conversations"}`,
      };
    }
    case "quarantine": {
      const account = overview.accounts.find((a) => a.id === view.accountId);
      return { title: "Quarantine", meta: account?.address ?? "" };
    }
    case "scheduled":
      return { title: "Scheduled", meta: "All Accounts" };
    case "snoozed":
      return { title: "Snoozed", meta: "All Accounts" };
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
  onSync,
  tagName,
}: {
  overview: MailboxOverview;
  filtered: boolean;
  sample: boolean;
  searching: boolean;
  /** The phone's search: "Sync Now" under No Results (decision 34). */
  onSync?: { run: () => void; busy: boolean } | undefined;
  /** A tag's own list (tags.html, view 3): the tag's name. */
  tagName?: string | undefined;
}) {
  let title = "No Conversations";
  let text = "This folder is empty.";
  if (tagName !== undefined && !searching && !filtered) {
    return (
      <div className="pane-empty">
        <Icon name="tag" size="lg" />
        <h3 className="pane-empty__title">No Mail With This Tag</h3>
        <p className="pane-empty__text">
          Tag a conversation with {tagName} and it shows here. Junk and Trash are not included.
        </p>
      </div>
    );
  }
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
    text = "Press Send And Receive at the top to fetch your mail from the mail server.";
  }
  return (
    <div className="pane-empty">
      <Icon name="inbox" size="lg" />
      <h3 className="pane-empty__title">{title}</h3>
      <p className="pane-empty__text">{text}</p>
      {onSync && searching && !filtered && (
        <button
          type="button"
          className="btn btn-secondary"
          disabled={onSync.busy}
          onClick={onSync.run}
        >
          {onSync.busy ? "Syncing…" : "Sync Now"}
        </button>
      )}
    </div>
  );
}

/** The Drafts folder with nothing in it (drafts.html, view 9). */
function DraftsEmpty({
  demo,
  onNew,
  host,
}: {
  /** No server to save to: drafts stay in this tab. */
  demo: boolean;
  onNew: (() => void) | undefined;
  host: string | undefined;
}) {
  if (demo)
    return (
      <div className="pane-empty">
        <Icon name="monitor" size="lg" />
        <h3 className="pane-empty__title">No Drafts Folder In The Demo</h3>
        <p className="pane-empty__text">
          The demo has no mail server. A message you start stays in this browser tab, marked Saved
          On This Device Only, and is gone when you close the tab.
        </p>
      </div>
    );
  const server = host?.includes("@") ? host.slice(host.lastIndexOf("@") + 1) : "the mail server";
  return (
    <div className="pane-empty">
      <Icon name="draft" size="lg" />
      <h3 className="pane-empty__title">No Drafts</h3>
      <p className="pane-empty__text">
        Messages you start and do not send are kept here, on {server}, so you can finish them on any
        device.
      </p>
      {onNew && (
        <button type="button" className="btn btn-secondary" onClick={onNew}>
          <Icon name="pen" size="sm" />
          New Message
        </button>
      )}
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
  /**
   * Where the focus goes back to: the toolbar's Move To, the row of the menu, or (on a
   * phone, where it is a sheet) the More it was opened from.
   */
  from: "toolbar" | "menu" | "reader-sheet" | "choice-sheet";
  rowId?: string;
}

/** The tag list, open for these conversations. */
interface TagPickerState {
  ids: string[];
  at: Point;
  /**
   * Where the focus goes back to: the toolbar's Tag, Add Tag under the subject, the row of
   * the menu, or (on a phone, where it is a sheet) the More it was opened from.
   */
  from: "toolbar" | "add" | "menu" | "reader-sheet" | "choice-sheet";
  rowId?: string;
  /** Add Tag's button (the focus goes back to it). */
  opener?: HTMLElement;
}

/** The phone's sheets of actions: the reading screen's More, the choice bar's More. */
type ActionSheet = "reader-more" | "choice-more" | null;

export function MailView({
  overview,
  listReload = 0,
  onListInfo,
  initialSidebarOpen,
  search = "",
  onClearSearch,
  folderSlot,
  onFolderChosen,
  phone,
  vacationBar,
  onManageTags,
}: MailViewProps) {
  const source = useMailSource();
  const compose = useCompose();
  const layout = useLayout();
  const isPhone = layout.mode === "phone";
  const twoPane = layout.mode === "two";
  /** Choosing by touch (press and hold): on a phone, and in two panes with a finger. */
  const touchMode = isPhone || (twoPane && layout.coarse);
  // Choosing by touch has started: taps add or remove rows, one chosen row stays a choice.
  const [choosing, setChoosing] = useState(false);
  // The conversation whose Contact Details page is open (below 1100 px).
  const [contactFor, setContactFor] = useState<string | null>(null);
  // The phone: the reply shown in the full-screen composer (Back keeps it as a draft).
  const [phoneDraft, setPhoneDraft] = useState<string | null>(null);
  const [actionSheet, setActionSheet] = useState<ActionSheet>(null);
  // Two panes: the reading pane's More menu.
  const [readerMenu, setReaderMenu] = useState<Point | null>(null);
  // Create Rule From This Message: the mail's filters (none for sample data), and the
  // message the open dialog was filled in from.
  const filtersOfMail = useFiltersClient();
  const ruleFilters = source.kind === "engine" ? filtersOfMail : null;
  const [ruleFrom, setRuleFrom] = useState<RuleSource | null>(null);
  // Send Later and Snooze (send-later-snooze.html): the list, and what is being snoozed.
  const laterClient = compose.client?.laterStore;
  const [laterOffered, setLaterOffered] = useState(false);
  useEffect(() => {
    let live = true;
    laterClient?.isOffered().then(
      (on) => {
        if (live) setLaterOffered(on);
      },
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [laterClient]);
  const laterStore = laterOffered ? laterClient : undefined;
  const [laterReloads, setLaterReloads] = useState(0);
  const laterLists = useLaterLists(laterClient, laterReloads);
  const [snoozing, setSnoozing] = useState<{
    accountId: string;
    folderId: string;
    conversationIds: string[];
  } | null>(null);
  const readerMoreRef = useRef<HTMLButtonElement>(null);
  const choiceMoreRef = useRef<HTMLButtonElement>(null);
  const junkInMore = useMediaQuery(JUNK_IN_MORE_QUERY) && twoPane;
  const flagInMore = useMediaQuery(FLAG_IN_MORE_QUERY) && twoPane;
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
  // The tag list (tags.html, view 1), open for these conversations, and what is known of
  // whether their folder keeps new tags (D8).
  const [tagPicker, setTagPicker] = useState<TagPickerState | null>(null);
  const [tagRules, setTagRules] = useState<{ folderId: string; rules: FolderTagRules } | null>(
    null,
  );
  // Show Only One Tag (view 3): the list shows only conversations with this tag.
  const [tagFilter, setTagFilter] = useState<string | null>(null);
  const [tagFilterOpen, setTagFilterOpen] = useState(false);
  const tagRef = useRef<HTMLButtonElement>(null);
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

  // The shared search (design/mockups/search.html): its filters and scope. Without it (the
  // mail view alone) only the words search, as before.
  const ms = useMailSearch();
  const searching = source.search !== undefined && (search !== "" || ms?.active === true);
  const searchFilters = ms?.filters ?? NO_FILTERS;
  // Inside Junk or Trash, a search covers that folder only: they are searched only from
  // inside them, or with Include Junk And Trash (D2).
  const junkOrTrash = searchFolderOf(view, overview.folders);
  const junkFolder =
    junkOrTrash === undefined ? undefined : overview.folders.find((f) => f.id === junkOrTrash);
  const searchScope: ScopeChoice =
    ms && ms.scope.scope !== "all"
      ? ms.scope
      : junkFolder
        ? { scope: "folder", folderId: junkFolder.id, accountId: junkFolder.accountId }
        : { scope: "all" };
  // Without the shared search: inside Junk or Trash, that folder (as built).
  const searchFolderId = ms
    ? searchScope.scope === "folder"
      ? searchScope.folderId
      : undefined
    : searchFolderOf(view, overview.folders);
  const searchAccountId = ms && searchScope.scope === "account" ? searchScope.accountId : undefined;
  // Show 100 More (D17): pages of 100 asked for, up to 10 (1,000).
  const [searchPages, setSearchPages] = useState(1);
  const searchKey = ms && searching ? JSON.stringify([searchFilters, searchScope]) : "";
  // The tags and folders the filters name, by value: a reload of the overview after a sync
  // by itself must not count as another search (it would load again, unmarked).
  const contextKey = searchKey === "" ? "" : JSON.stringify(filterContextOf(overview));
  // The request's filter fields (D7), the same for the same filters, scope and names.
  const searchParamsOf = useMemo(() => {
    if (searchKey === "") return null;
    const [f, s] = JSON.parse(searchKey) as [SearchFilters, ScopeChoice];
    const context = JSON.parse(contextKey) as FilterContext;
    return (text: string, now: Date) => searchParams(text, s, f, context, now);
  }, [searchKey, contextKey]);

  // A new filter, sort or search ends the choice (and closes the menu and the picker):
  // a choice the new list hides must not come back when it shows those rows again, nor
  // be changed by the next action. Adjusted during render, once per change.
  const listKey = [
    filter,
    sort,
    searching ? search : "",
    searchFolderId ?? "",
    searching ? searchKey : "",
  ].join("\u0000");
  // The tag filter ends the choice too, but filters the rows already loaded.
  const choiceListKey = `${listKey}\u0000${tagFilter ?? ""}`;
  const [choiceKey, setChoiceKey] = useState(choiceListKey);
  if (choiceKey !== choiceListKey) {
    setChoiceKey(choiceListKey);
    // Another search starts again at the newest 100.
    if (choiceKey.split("\u0000").slice(0, 5).join("\u0000") !== listKey) setSearchPages(1);
    setChosenIds([]);
    setChoosing(false);
    setAnchorId(null);
    setMenu(null);
    setPicker(null);
    setTagPicker(null);
  }
  // Another folder or view drops the tag filter (a tag's own list has none).
  const [tagFilterView, setTagFilterView] = useState(view);
  if (tagFilterView !== view) {
    setTagFilterView(view);
    setTagFilter(null);
    setTagFilterOpen(false);
  }
  // Bumped to load the list again after an action that only partly worked.
  const [reloads, setReloads] = useState(0);
  // Counted up each time the list is asked for (see `PendingChange.settledAt`).
  const loads = useRef(0);
  const listId = `${JSON.stringify(view)}\u0000${listKey}`;
  // What the last load was for: a load of the same list from the same source after only
  // `listReload` moved is made by itself (after a sync by itself) and marked so
  // (ReadOptions.byItself). A click, another folder, filter or search, an action's reload
  // and a pressed Sync (a new source) load as usual.
  const lastLoad = useRef<{
    source: unknown;
    listId: string;
    reloads: number;
    listReload: number;
  } | null>(null);
  const load = useCallback(async (): Promise<Listing> => {
    const loadedAt = ++loads.current;
    const reload = reloads;
    const background = listReload;
    const before = lastLoad.current;
    lastLoad.current = { source, listId, reloads, listReload };
    const byItself =
      before !== null &&
      before.source === source &&
      before.listId === listId &&
      before.reloads === reloads &&
      before.listReload !== listReload;
    if (searching && source.search) {
      const found = await source.search({
        text: search,
        ...(searchFolderId === undefined ? {} : { folderId: searchFolderId }),
        ...(searchAccountId === undefined ? {} : { accountId: searchAccountId }),
        filter,
        sort,
        ...(searchParamsOf
          ? { params: searchParamsOf(search, source.now()), pages: searchPages }
          : {}),
      });
      return {
        conversations: found.conversations,
        found: {
          total: found.total,
          returned: found.returned,
          ...(found.accounts ? { accounts: found.accounts } : {}),
        },
        reload,
        loadedAt,
        listId,
        background,
        byItself,
      };
    }
    return {
      conversations: await source.listConversations(
        { view, filter, sort },
        byItself ? BY_ITSELF : undefined,
      ),
      reload,
      loadedAt,
      listId,
      background,
      byItself,
    };
  }, [
    source,
    view,
    filter,
    sort,
    searching,
    search,
    searchFolderId,
    searchAccountId,
    searchParamsOf,
    searchPages,
    reloads,
    listReload,
    listId,
  ]);
  const listState = useAsync(load);
  // A failed load after a sync by itself keeps the rows (the next one tries again); a
  // failure is shown only for another list, another source (a pressed Sync) or the first.
  const keptList = useKeptValue(listState, [source, listId]);
  const listing = keptList.value;
  const listError = keptList.error;

  // Loaded again after a sync by itself (`listReload`), the open conversation may have
  // changed elsewhere: a new reply makes it unread, and it stays unread until the person
  // opens it again; moved or deleted in another mail program, it stays open with a note
  // until they leave it (design/mockups/background-sync.html, view 2).
  const [shownListing, setShownListing] = useState(listing);
  const [gone, setGone] = useState<Conversation | null>(null);
  if (listing !== shownListing) {
    setShownListing(listing);
    const before = shownListing;
    if (
      listing &&
      before &&
      listing.listId === before.listId &&
      listing.background !== before.background
    ) {
      const openId = selectedId ?? (isPhone ? null : (before.conversations[0]?.id ?? null));
      const was = openId === null ? undefined : before.conversations.find((c) => c.id === openId);
      const now = was && listing.conversations.find((c) => c.id === was.id);
      if (was && !now) {
        setGone(was);
        setSelectedId(was.id);
      } else if (was && now && now.unread && !was.unread) setAutoOpenedId(was.id);
    }
  }
  if (gone !== null && (selectedId !== gone.id || listing?.listId !== listId)) setGone(null);
  // A mail-server hit opened from Search On The Mail Server (D22): its conversation is not
  // in the results, so it is kept here while it is open.
  const [serverHit, setServerHit] = useState<Conversation | null>(null);
  if (serverHit !== null && (selectedId !== serverHit.id || listing?.listId !== listId))
    setServerHit(null);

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
      })
      .filter((c) => tagFilter === null || c.tagIds.includes(tagFilter));
  }, [listing, changes, tagFilter]);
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
  // An account removed or unlinked takes its Recent Folders with it (L6).
  useEffect(() => {
    keepRecentFoldersOf(overview.accounts.map((a) => a.id));
  }, [overview]);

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
  // Keep the open conversation while it is listed; otherwise open the first one. On a
  // phone nothing opens by itself (decision 1): the list is the home screen.
  const selected =
    conversations.find((c) => c.id === selectedId) ??
    (gone !== null && gone.id === selectedId ? gone : null) ??
    (serverHit !== null && serverHit.id === selectedId ? serverHit : null) ??
    (isPhone ? null : (conversations[0] ?? null));

  /**
   * The phone's reading screen is open: a conversation the person tapped. Its actions
   * change that conversation and nothing else, so a choice made before (in two panes, or
   * on the desktop, then the window narrowed) ends when it shows.
   */
  const readingOpen = isPhone && selected !== null;
  if (readingOpen && (chosenIds.length > 0 || choosing)) {
    setChosenIds([]);
    setChoosing(false);
  }
  // A change of layout closes the floating menus and sheets: they belong to the layout
  // they were opened in (a phone turned on its side becomes two panes).
  const [modeSeen, setModeSeen] = useState(layout.mode);
  if (modeSeen !== layout.mode) {
    setModeSeen(layout.mode);
    setPicker(null);
    setActionSheet(null);
    setMenu(null);
    setReaderMenu(null);
  }

  const chosenSet = useMemo(() => new Set(chosenIds), [chosenIds]);
  const chosenList = readingOpen ? [] : conversations.filter((c) => chosenSet.has(c.id));
  // Choosing by touch ends when nothing chosen is listed any more (the last one unchosen
  // or moved), or when the window leaves the touch layouts.
  if (choosing && (chosenList.length === 0 || !touchMode)) {
    setChoosing(false);
    if (chosenList.length === 0 && chosenIds.length > 0) setChosenIds([]);
  }
  const choosingNow = choosing && touchMode && chosenList.length > 0;
  // A More sheet whose screen has gone (the conversation left the list, the chosen rows
  // vanished) does not come back later by itself.
  if (
    (actionSheet === "reader-more" && !readingOpen) ||
    (actionSheet === "choice-more" && !choosingNow)
  )
    setActionSheet(null);
  // Several chosen; while choosing by touch, one chosen is a choice too (decision 20).
  const multi = choosingNow || chosenList.length >= 2;
  // Scheduled and Snoozed list their own items (send-later-snooze.html D5, D21).
  const laterView = (view.kind === "scheduled" || view.kind === "snoozed") && !searching;
  const actionsAllowed = !(view.kind === "quarantine" && !searching) && !laterView;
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

  // ---- The tag list's Read-Only Folder state (tags.html, view 1) ----
  /**
   * What the folders of the conversations an action would change allow, by folder id:
   * asked when those folders change, when the list is loaded again (after a sync) and
   * after each tag change. Forgotten with the source.
   */
  const [folderRules, setFolderRules] = useState<{
    source: MailSource;
    rules: ReadonlyMap<string, FolderTagRules>;
  }>(() => ({ source, rules: new Map() }));
  const knownRules = folderRules.source === source ? folderRules.rules : null;
  const [rulesAsked, setRulesAsked] = useState(0);
  const targetFolderKey = [...new Set(targets.map((c) => c.folderId))].sort().join("\n");
  useEffect(() => {
    const rulesOf = source.tagRules?.bind(source);
    if (!rulesOf || !source.setTag || targetFolderKey === "") return;
    let live = true;
    for (const folderId of targetFolderKey.split("\n"))
      rulesOf(folderId).then(
        (rules) => {
          if (!live) return;
          setFolderRules((was) => ({
            source,
            rules: new Map(was.source === source ? was.rules : []).set(folderId, rules),
          }));
        },
        () => undefined,
      );
    return () => {
      live = false;
    };
  }, [source, targetFolderKey, listing, rulesAsked]);
  /**
   * Tags cannot change on any of `list` (every folder it is in is read-only on the mail
   * server). A choice across writable and read-only folders is not blocked: each folder
   * is one change, and the read-only folders' part is refused with the reason (view 4).
   */
  const tagsReadOnly = (list: Conversation[]) =>
    list.length > 0 && list.every((c) => knownRules?.get(c.folderId)?.readOnly === true);
  const tagBlocked = tagsReadOnly(targets) ? FOLDER_READ_ONLY : null;

  const [notice, setNotice] = useState<ActionNotice | null>(null);

  // ---- Undo (design/mockups/mail-actions-more.html, views 2 and 5) ----
  /** The note at the bottom after a change made by hand. */
  const [note, setNote] = useState<MailNote | null>(null);
  /** The last change made by hand, while it can be undone (only the last one: D2). */
  const [undoable, setUndoable] = useState<{
    id: number;
    plan: UndoPlan;
    /** Several conversations were chosen: they are chosen again after Undo (D7). */
    several: boolean;
  } | null>(null);
  /** Counted up for each change made by hand and each Undo: a later one replaces the note. */
  const changeSeq = useRef(0);
  /**
   * After Undo: the conversations to choose again and focus once they are listed, in the
   * list the Undo was made in (`listId`), by the first listing loaded after it settled
   * (`loadedAfter`). Dropped on another folder or list, the next change, or when that
   * listing does not have them.
   */
  const restoreChoice = useRef<{
    ids: string[];
    several: boolean;
    listId: string;
    loadedAfter: number;
  } | null>(null);
  const dismissNote = useCallback(() => {
    setNote(null);
  }, []);
  /** A new change made by hand: the last one can no longer be undone. */
  const newChange = useCallback(() => {
    setUndoable(null);
    restoreChoice.current = null;
    return ++changeSeq.current;
  }, []);
  /** No later change (or Undo) has been made since `id`. */
  const isLatest = useCallback((id: number) => id === changeSeq.current, []);
  const chooseAfterUndo = useCallback(
    (want: { ids: string[]; several: boolean; listId: string }) => {
      restoreChoice.current = { ...want, loadedAfter: loads.current };
    },
    [],
  );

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
  /** Flag changes and moves, sent at most two at a time (the server's limit per person). */
  const [queue] = useState<ActionQueue>(() => actionQueue());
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
  const latest = useRef({ view, filter, sort, search, selectedId, chosenIds, listId });
  useLayoutEffect(() => {
    latest.current = { view, filter, sort, search, selectedId, chosenIds, listId };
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
      // A change made by hand can be undone; the automatic mark-read cannot (it gets no
      // note: Mark Unread undoes it).
      const id = quiet ? null : newChange();
      if (!quiet) setNote(null);
      const before = new Map<string, RowState>(
        list.map((c) => [c.id, { unread: c.unread, flagged: c.flagged }]),
      );
      const several = list.length > 1;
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
        groups.map((g) =>
          queue.run(() => setFlagsOf({ folderId: g.folderId, conversationIds: g.ids }, change)),
        ),
      ).then((results) => {
        recount();
        let outcome: ActionOutcome = NO_OUTCOME;
        let refused = 0;
        let reason = "";
        // A refused folder's conversations show as the listing has them again.
        const restore: string[] = [];
        const changed: ChangedGroup[] = [];
        results.forEach((r, i) => {
          const g = groups[i];
          if (!g) return;
          if (r.status === "fulfilled") {
            outcome = addOutcomes(outcome, r.value);
            changed.push({ folderId: g.folderId, conversationIds: g.ids, outcome: r.value });
            return;
          }
          refused += g.ids.length;
          reason ||= reasonOf(r.reason);
          restore.push(...g.ids);
          changed.push({ folderId: g.folderId, conversationIds: g.ids, outcome: null });
        });
        settle(restore, incomplete(outcome));
        if (id === null) return;
        const latestChange = id === changeSeq.current;
        const plan = latestChange ? planFlagUndo(changed, change, before) : null;
        if (plan) setUndoable({ id, plan, several });
        const shownNotice = joinNotices(
          refused > 0 ? refusedNotice("change", refused, reason) : null,
          flagNotice(outcome, what),
        );
        if (shownNotice) {
          // Partly done: Undo sits in the strip, not in a second note (D15).
          setNotice(plan ? { ...shownNotice, undo: partlyUndoLabel(plan) } : shownNotice);
          if (latestChange) setNote(null);
        } else if (plan)
          setNote({
            id,
            kind: "done",
            title: flagTitle(list.length, change),
            undo: plan.label,
            ms: NOTE_MS,
          });
      });
    },
    [source, queue, startChange, recount, limit, setNotice, newChange],
  );

  /**
   * One tag on or off for conversations (their messages in their folder), one change per
   * folder (tags.html, view 4). The chips change at once; the note says what changed, with
   * Undo; a folder that refused takes its rows back. `created`: the tag was just made.
   */
  // The last change of each tag still on its way (by tag id), so the next waits for it.
  const tagChains = useRef(new Map<string, Promise<unknown>>());
  // A tag's own list says which folder each row is in (view 3).
  const folderNames = useMemo(
    () => new Map(overview.folders.map((f) => [f.id, f.name])),
    [overview.folders],
  );
  // Search results (D14): the folder and, with two accounts or more, the account.
  const searchFolderNames = useMemo(() => {
    const several = overview.accounts.length > 1;
    return new Map(
      overview.folders.map((f) => {
        const address = overview.accounts.find((a) => a.id === f.accountId)?.address;
        return [f.id, several && address ? `${f.name} · ${address}` : f.name];
      }),
    );
  }, [overview.folders, overview.accounts]);
  const setTag = useCallback(
    (list: Conversation[], tag: Tag, add: boolean, created = false) => {
      const setTagOf = source.setTag?.bind(source);
      if (!setTagOf || list.length === 0) return;
      const messages = messagesIn(list);
      if (messages > limit) {
        setNotice(tooManyNotice(limit, messages));
        return;
      }
      setNotice(null);
      const id = newChange();
      const had = new Map(list.map((c) => [c.id, c.tagIds.includes(tag.id)]));
      const several = list.length > 1;
      const settle = startChange({
        removed: new Set(),
        patches: new Map(
          list.map((c) => [
            c.id,
            {
              tagIds: add
                ? c.tagIds.includes(tag.id)
                  ? c.tagIds
                  : [...c.tagIds, tag.id]
                : c.tagIds.filter((t) => t !== tag.id),
            },
          ]),
        ),
      });
      setNote({ id, kind: "busy", title: taggingTitle(tag.name, list.length, add), ms: null });
      const groups = byFolder(list);
      // Changes of one tag reach the server in the order they were made: on, then off
      // quickly must never arrive as off, then on.
      const chains = tagChains.current;
      const before = chains.get(tag.id) ?? Promise.resolve();
      const runs = groups.map((g) =>
        before.then(() =>
          queue.run(() => setTagOf({ folderId: g.folderId, conversationIds: g.ids }, tag.id, add)),
        ),
      );
      const last = Promise.allSettled(runs);
      chains.set(tag.id, last);
      const forget = () => {
        if (chains.get(tag.id) === last) chains.delete(tag.id);
      };
      void last.then(forget);
      void last.then((results) => {
        recount();
        // A refusal may have shown a folder read-only: what the folders allow is asked again.
        setRulesAsked((n) => n + 1);
        let outcome: ActionOutcome = NO_OUTCOME;
        let refused = 0;
        let reason = "";
        const restore: string[] = [];
        const changed: ChangedGroup[] = [];
        results.forEach((r, i) => {
          const g = groups[i];
          if (!g) return;
          if (r.status === "fulfilled") {
            outcome = addOutcomes(outcome, r.value);
            changed.push({ folderId: g.folderId, conversationIds: g.ids, outcome: r.value });
            return;
          }
          refused += g.ids.length;
          reason ||= reasonOf(r.reason);
          restore.push(...g.ids);
          changed.push({ folderId: g.folderId, conversationIds: g.ids, outcome: null });
        });
        settle(restore, incomplete(outcome) || refused > 0);
        const latestChange = id === changeSeq.current;
        const plan = latestChange ? planTagUndo(changed, tag.id, add, had) : null;
        if (plan) setUndoable({ id, plan, several });
        const shownNotice = joinNotices(
          refused > 0 ? tagRefusedNotice(tag.name, add, refused, reason) : null,
          flagNotice(outcome, add ? `given the tag ${tag.name}` : `cleared of the tag ${tag.name}`),
        );
        if (shownNotice) {
          setNotice(plan ? { ...shownNotice, undo: partlyUndoLabel(plan) } : shownNotice);
          if (latestChange) setNote(null);
          return;
        }
        if (!latestChange) return;
        setNote({
          id,
          kind: "done",
          title: tagTitle(tag.name, list.length, add, created),
          ...(created
            ? {
                text: `${tag.name} is now in your tags. Undo takes it off ${list.length === 1 ? "this conversation" : "these conversations"}; the tag stays in your list.`,
              }
            : {}),
          ...(plan ? { undo: plan.label } : {}),
          ms: NOTE_MS,
        });
      });
    },
    [source, queue, startChange, recount, limit, setNotice, newChange],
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
      const before = { selectedId, autoOpenedId, chosenIds, anchorId, choosing };
      // On a phone the next conversation is not opened: back to the list (decision 12).
      const opened = isPhone ? null : (next?.id ?? null);
      // What the move leaves on screen: the choice comes back only if it still is.
      const left = { view, filter, sort, search, selectedId: wasOpen ? opened : null };
      const settle = startChange({ removed: ids, patches: new Map() });
      // The note says where, with the folder's path (D8, D10): under way until the
      // server answers, then with Undo.
      const id = newChange();
      const toPath =
        typeof destination === "string"
          ? to
          : fullPath(folderPath(destination, overview.folders), destination.name);
      setNote({ id, kind: "busy", title: movingTitle(moving.length, toPath), ms: null });
      const several = moving.length > 1;
      if (wasOpen) {
        setSelectedId(opened);
        setAutoOpenedId(opened);
        setChosenIds([]);
        setChoosing(false);
        setAnchorId(opened);
        setContactFor(null);
        focusAfter.current = isPhone ? "list" : "opened";
      } else focusAfter.current = "list";
      setNotice(null);

      const groups = byFolder(moving);
      const where = role ?? { folderId: (destination as Folder).id };
      void Promise.allSettled(
        groups.map((g) =>
          queue.run(() => moveOf({ folderId: g.folderId, conversationIds: g.ids }, where)),
        ),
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
        const changed: ChangedGroup[] = [];
        results.forEach((r, i) => {
          const g = groups[i];
          if (!g) return;
          if (r.status === "fulfilled") {
            outcome = addOutcomes(outcome, r.value);
            changed.push({ folderId: g.folderId, conversationIds: g.ids, outcome: r.value });
            if (incomplete(r.value)) restore.push(...g.ids);
            const name = folderOf(g.folderId)?.name ?? "this folder";
            if (r.value.copiedNotRemoved > 0) copiedFrom.add(name);
            if (r.value.copiedMarkedDeleted > 0) markedFrom.add(name);
            return;
          }
          refused += g.ids.length;
          reason ||= reasonOf(r.reason);
          restore.push(...g.ids);
          changed.push({ folderId: g.folderId, conversationIds: g.ids, outcome: null });
        });
        settle(restore, incomplete(outcome));
        // The folder each group's mail went to: by its purpose in the group's account, or
        // the folder chosen in Move To.
        // The answer names it when the source says (M5); this is the fallback.
        const targetOf = (folderId: string) => {
          if (!role) return (destination as Folder).id;
          const account = folderOf(folderId)?.accountId;
          return overview.folders.find((f) => f.accountId === account && f.role === role)?.id;
        };
        const reported = new Set(
          changed.flatMap((g) => (g.outcome?.targetFolderId ? [g.outcome.targetFolderId] : [])),
        );
        // A folder the window does not list yet is the one the mail went to: "Archive".
        const nameOf = (folderId: string) =>
          folderOf(folderId)?.name ?? (reported.has(folderId) ? to : "this folder");
        const latestChange = id === changeSeq.current;
        const plan = latestChange ? planMoveUndo(changed, targetOf, nameOf) : null;
        if (plan) setUndoable({ id, plan, several });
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
          // On a phone the reading screen does not come back by itself (it could open
          // over the drawer or another screen): the list shows the refusal.
          if (!isPhone) {
            setSelectedId(before.selectedId);
            setAutoOpenedId(before.autoOpenedId);
          }
          setChosenIds(before.chosenIds);
          setChoosing(before.choosing);
          setAnchorId(before.anchorId);
        }
        const shownNotice = joinNotices(
          refused > 0 ? refusedNotice("move", refused, reason, to) : null,
          moveNotice(outcome, { to, from: { copied: [...copiedFrom], marked: [...markedFrom] } }),
        );
        if (shownNotice) {
          // Partly done: Undo of what moved sits in the strip (D15); refused as a whole,
          // nothing moved and nothing can be undone.
          setNotice(plan ? { ...shownNotice, undo: partlyUndoLabel(plan) } : shownNotice);
          if (latestChange) setNote(null);
          return;
        }
        if (!latestChange) return;
        const first = changed[0];
        const target = first
          ? (first.outcome?.targetFolderId ?? targetOf(first.folderId))
          : undefined;
        setNote(
          plan
            ? {
                id,
                kind: "done",
                title: movedTitle(moving.length, toPath),
                ...(role === "junk" ? { text: JUNK_TEXT } : {}),
                undo: plan.label,
                ms: NOTE_MS,
              }
            : {
                // The server did not say where they went (D3): no Undo; where they are.
                id,
                kind: "warn",
                title: movedTitle(moving.length, toPath),
                text: noUndoText(to),
                ...(target !== undefined ? { open: { name: to, folderId: target } } : {}),
                ms: NOTE_MS,
              },
        );
      });
    },
    [
      source,
      queue,
      newChange,
      overview,
      conversations,
      selected,
      selectedId,
      autoOpenedId,
      chosenIds,
      chosenSet,
      anchorId,
      multi,
      choosing,
      isPhone,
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

  /** Undo can be pressed (or Z) only while its note or the strip's Undo shows (D6). */
  const undoShown =
    undoable !== null &&
    ((note !== null && note.id === undoable.id && note.undo !== undefined) ||
      notice?.undo !== undefined);

  /**
   * Undo of the last change (D1 to D5, D7, D16): the messages go back to the folder each
   * came from, or to the read and flag state each had. Nothing is ever deleted: Undo of
   * Delete moves the mail out of Trash. After it the conversations are chosen again and
   * the first gets the focus; the open conversation stays as it is. No Undo of an Undo.
   */
  const runUndo = useCallback(() => {
    const last = undoable;
    const moveOf = source.moveConversations?.bind(source);
    const setFlagsOf = source.setFlags?.bind(source);
    const setTagOf = source.setTag?.bind(source);
    if (!last || !undoShown) return;
    const { plan, several } = last;
    const id = newChange();
    const undoneIn = listId;
    setNotice(null);
    setNote({ id, kind: "busy", title: undoingTitle(plan), ms: null });
    // An open conversation made unread again stays unread until it is chosen again, as
    // with Mark Unread: the automatic mark-read does not read it again (M4).
    const open = selectedId === null ? undefined : plan.rows?.get(selectedId);
    if (!multi && open && plan.field === "seen" && open.unread) setAutoOpenedId(selectedId);
    // Read and flag states go back at once (the key the change set, nothing else).
    const patches = new Map<string, Patch>();
    for (const [cid, row] of plan.rows ?? [])
      patches.set(
        cid,
        plan.field === "flagged" ? { flagged: row.flagged } : { unread: row.unread },
      );
    // A tag goes back on (or off) the rows at once.
    if (plan.tag) {
      const tagId = plan.tag.id;
      for (const [cid, had] of plan.tag.had) {
        const row = conversations.find((c) => c.id === cid);
        if (!row) continue;
        const without = row.tagIds.filter((t) => t !== tagId);
        patches.set(cid, { tagIds: had ? [...without, tagId] : without });
      }
    }
    const settle = startChange({ removed: new Set(), patches });
    const send = (r: UndoRequest) =>
      r.kind === "tags"
        ? setTagOf
          ? queue.run(() =>
              setTagOf(
                {
                  folderId: r.folderId,
                  conversationIds: r.conversationIds,
                  messageIds: r.messageIds,
                },
                r.tagId,
                r.add,
              ),
            )
          : Promise.reject(new Error("Tags cannot be changed here."))
        : r.kind === "move"
          ? moveOf
            ? queue.run(() =>
                moveOf(
                  {
                    folderId: r.from,
                    conversationIds: r.conversationIds,
                    messageIds: r.messageIds,
                  },
                  { folderId: r.to },
                ),
              )
            : Promise.reject(new Error("Mail cannot be moved here."))
          : setFlagsOf
            ? queue.run(() =>
                setFlagsOf(
                  {
                    folderId: r.folderId,
                    conversationIds: r.conversationIds,
                    messageIds: r.messageIds,
                  },
                  r.change,
                ),
              )
            : Promise.reject(new Error("Mail cannot be changed here."));
    void Promise.allSettled(plan.requests.map(send)).then((results) => {
      recount();
      let outcome: ActionOutcome = NO_OUTCOME;
      let refusedMessages = 0;
      let reason = "";
      results.forEach((r, i) => {
        if (r.status === "fulfilled") {
          outcome = addOutcomes(outcome, r.value);
          return;
        }
        // Counted in messages, as `plan.messages` (L3).
        refusedMessages += plan.requests[i]?.messageIds.length ?? 0;
        reason ||= reasonOf(r.reason);
      });
      const notBack = refusedMessages + countedOf(outcome) - outcome.done;
      const allBack = !results.some((r) => r.status === "rejected") && notBack === 0;
      // The list loads again either way, so it shows where everything is now.
      settle(allBack ? [] : plan.conversationIds, true);
      if (!isLatest(id)) return;
      if (!allBack && outcome.done === 0) {
        const said = undoRefused(plan, reason || "The mail server did not change them.");
        setNote({
          id,
          kind: "err",
          title: said.title,
          text: said.text,
          ...(plan.kind === "move" && plan.nowFolderId !== undefined
            ? { open: { name: plan.now, folderId: plan.nowFolderId } }
            : {}),
          ms: NOTE_MS,
        });
        return;
      }
      if (allBack) setNote({ id, kind: "done", title: undoneTitle(plan), ms: UNDONE_MS });
      else {
        // Partly put back: the strip says how many stayed and where (D16).
        setNote(null);
        setNotice({ text: undoPartlyText(plan, Math.max(1, notBack), reason) });
      }
      // Only in the list the Undo was made in (M3).
      if (latest.current.listId === undoneIn)
        chooseAfterUndo({ ids: plan.conversationIds, several, listId: undoneIn });
    });
  }, [
    undoable,
    undoShown,
    source,
    listId,
    selectedId,
    conversations,
    multi,
    newChange,
    startChange,
    queue,
    recount,
    isLatest,
    chooseAfterUndo,
    setNotice,
  ]);

  /** The note after a change (UndoNote); `phone`: full width above the list's bottom. */
  function noteView(phone: boolean): ReactNode {
    if (!note) return null;
    return (
      <UndoNote
        note={note}
        canUndo={undoShown}
        phone={phone}
        onUndo={() => {
          runUndo();
        }}
        onOpen={openFolderFromNote}
        onDismiss={dismissNote}
      />
    );
  }

  /** A folder (or another view) chosen in the folder pane, or Open from the note. */
  function showView(v: MailboxView) {
    restoreChoice.current = null;
    setView(v);
    setSelectedId(null);
    setAutoOpenedId(null);
    setChosenIds([]);
    setChoosing(false);
    setAnchorId(null);
    setMenu(null);
    setPicker(null);
    setNotice(null);
    setContactFor(null);
    onClearSearch?.();
    onFolderChosen?.();
  }
  /** Open a folder from the note ("Open Archive"): as a click on it in the folder pane. */
  const openFolderFromNote = (folderId: string) => {
    showView({ kind: "folder", folderId });
  };

  // ---- Choosing several conversations ----

  const focusRow = (id: string) => {
    const rows = listRef.current?.querySelectorAll<HTMLElement>("[data-conversation-id]") ?? [];
    for (const row of rows) if (row.dataset.conversationId === id) row.focus();
  };
  // After Undo: the conversations are chosen again once they are listed (D7), and the
  // first of them gets the focus.
  const chooseRestored = useEffectEvent(() => {
    const want = restoreChoice.current;
    if (!want) return;
    // Another folder or list: the choice is not made there (M3).
    if (want.listId !== listId) {
      restoreChoice.current = null;
      return;
    }
    const listed = conversations.filter((c) => want.ids.includes(c.id)).map((c) => c.id);
    if (listed.length === 0) {
      // The first listing loaded after the Undo does not have them (new ids, or moved
      // again elsewhere): nothing is chosen later by surprise.
      if (listing && listing.listId === listId && listing.loadedAt > want.loadedAfter)
        restoreChoice.current = null;
      return;
    }
    restoreChoice.current = null;
    if (want.several && listed.length > 1 && !readingOpen) {
      setChosenIds(listed);
      setChoosing(touchMode);
      setAnchorId(listed[0] ?? null);
    }
    const first = listed[0];
    if (first !== undefined) focusRow(first);
  });
  useLayoutEffect(() => {
    chooseRestored();
  }, [conversations]);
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
    if (touchMode) {
      // Choosing by touch: a choice of one stays a choice; it opens nothing.
      setChosenIds(next);
      setChoosing(next.length > 0);
    } else if (next.length <= 1) {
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
    setChoosing(false);
    setMenu(null);
    setPicker(null);
    setActionSheet(null);
    // On a phone the list stays: nothing opens.
    if (back && isPhone) focusRow(back);
    else if (back) {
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
  /** Choosing by touch: press and hold or the avatar starts, taps add or remove. */
  const touch: TouchChoice | undefined =
    touchMode && actionsAllowed
      ? {
          choosing: choosingNow,
          phone: isPhone,
          onStart: (id) => {
            setMenu(null);
            setPicker(null);
            setActionSheet(null);
            setChosenIds([id]);
            setChoosing(true);
            setAnchorId(id);
          },
          onTap: (id) => {
            const base = chosenList.map((c) => c.id);
            const next = base.includes(id) ? base.filter((x) => x !== id) : [...base, id];
            setChosenIds(listedIds.filter((x) => next.includes(x)));
            setChoosing(next.length > 0);
            setAnchorId(id);
          },
        }
      : undefined;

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
  // ---- The tag list (tags.html, views 1, 2 and 7) ----

  const openTagPicker = (
    list: Conversation[],
    at: Point,
    from: TagPickerState["from"],
    extra?: { rowId?: string; opener?: HTMLElement },
  ) => {
    // Read-only folders (the Read-Only Folder state): Tag is greyed, the list never opens.
    if (list.length === 0 || !source.setTag || tagsReadOnly(list)) return;
    setMenu(null);
    setPicker(null);
    setTagPicker({ ids: list.map((c) => c.id), at, from, ...extra });
    // What the folder keeps (D8), when the conversations are in one folder.
    const folders = [...new Set(list.map((c) => c.folderId))];
    const only = folders.length === 1 ? folders[0] : undefined;
    if (only === undefined || !source.tagRules) {
      setTagRules(null);
      return;
    }
    source.tagRules(only).then(
      (rules) => {
        setTagRules({ folderId: only, rules });
      },
      () => {
        setTagRules(null);
      },
    );
  };
  const closeTagPicker = (restoreFocus: boolean) => {
    const was = tagPicker;
    setTagPicker(null);
    if (!restoreFocus || !was) return;
    if (was.from === "toolbar") tagRef.current?.focus();
    else if (was.from === "add") was.opener?.focus();
    else if (was.rowId) focusRow(was.rowId);
  };
  const toggleTagPicker = () => {
    if (tagPicker?.from === "toolbar") closeTagPicker(true);
    else openTagPicker(targets, below(tagRef.current), "toolbar");
  };
  const tagList = tagPicker ? conversations.filter((c) => tagPicker.ids.includes(c.id)) : [];
  // The rows the list was opened for are gone (the Tag filter hides them, or a sync
  // dropped them): the list closes, so the shortcuts it holds off work again. Adjusted
  // during render; the effect below gives the focus back.
  // The same when their folders turn out read-only while the list is open (the answer
  // came after it opened, or a refusal showed it): Tag is greyed from then on.
  if (tagPicker !== null && (tagList.length === 0 || tagsReadOnly(tagList))) setTagPicker(null);
  // Once the list has closed, however it closed, the focus never stays nowhere: it goes
  // back where the list was opened from, or else to the list's current row.
  const tagPickerWasOpen = useRef<TagPickerState | null>(null);
  useLayoutEffect(() => {
    if (tagPicker !== null) {
      tagPickerWasOpen.current = tagPicker;
      return;
    }
    const was = tagPickerWasOpen.current;
    if (!was) return;
    tagPickerWasOpen.current = null;
    const lost = () => document.activeElement === null || document.activeElement === document.body;
    if (!lost()) return;
    if (was.from === "toolbar") tagRef.current?.focus();
    else if (was.from === "add") was.opener?.focus();
    else if (was.rowId) focusRow(was.rowId);
    if (!lost()) return;
    const list = listRef.current;
    (list?.querySelector<HTMLElement>('[role="option"][tabindex="0"]') ?? list)?.focus();
  }, [tagPicker]);
  const tagFolders = [...new Set(tagList.map((c) => c.folderId))];
  const tagWhere =
    tagFolders.length === 1
      ? `Messages in ${shown.folders.find((f) => f.id === tagFolders[0])?.name ?? "this folder"}`
      : `Messages in ${String(tagFolders.length)} Folders`;
  const rulesNow =
    tagRules && tagFolders.length === 1 && tagRules.folderId === tagFolders[0]
      ? tagRules.rules
      : null;
  const notAccepted = new Set(rulesNow?.known && !rulesNow.anyNew ? rulesNow.notAccepted : []);
  const tagNote =
    notAccepted.size > 0
      ? `${shown.folders.find((f) => f.id === tagFolders[0])?.name ?? "This folder"} does not accept new tags: the mail server keeps a limited number of different tags in each folder, and this one is full. Tags already used here still work.`
      : null;
  const chooseTag = (tag: Tag, add: boolean, keepOpen: boolean) => {
    const list = tagList;
    if (!keepOpen) closeTagPicker(true);
    setTag(list, tag, add);
  };
  const createAndTag = (name: string) => {
    const create = source.createTag?.bind(source);
    const list = tagList;
    closeTagPicker(true);
    if (!create) return;
    create(name).then(
      (tag) => {
        setTag(list, tag, true, true);
      },
      (e: unknown) => {
        setNotice({ text: `Cannot create the tag ${name}: ${reasonOf(e)}` });
      },
    );
  };
  const tagPickerProps = {
    tags: shown.tags,
    states: tagStates(shown.tags, tagList),
    count: tagList.length,
    where: tagWhere,
    notAccepted,
    note: tagNote,
    maxTags: 20,
    maxNameLength: 40,
    onToggle: chooseTag,
    onCreate: source.createTag ? createAndTag : undefined,
    onManage: onManageTags
      ? () => {
          setTagPicker(null);
          onManageTags();
        }
      : undefined,
    onClose: closeTagPicker,
  };

  const pickerList = picker ? conversations.filter((c) => picker.ids.includes(c.id)) : [];
  const pickerAccount = pickerList[0]?.accountId;
  const pickerFrom = new Set(pickerList.map((c) => c.folderId));
  const pickerFolders: PickerFolder[] = shown.folders
    .filter((f) => f.accountId === pickerAccount)
    .map((f) => ({
      folder: f,
      icon: f.cannotHoldMail ? "folder" : ROLE_ICON[f.role],
      path: folderPath(f, shown.folders),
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
  // Recent Folders (D9): the account's last three Move To folders that are still there,
  // can hold mail and are not the current one (left out of Recent, D9).
  const recentPicker: PickerFolder[] =
    pickerAccount === undefined
      ? []
      : recentFolders(pickerAccount)
          .map((id) => pickerFolders.find((p) => p.folder.id === id))
          .filter(
            (p): p is PickerFolder => p !== undefined && !p.current && !p.folder.cannotHoldMail,
          );
  /** Junk, Trash and the Inbox from Junk do what Junk, Delete and Not Junk do. */
  const chooseFolder = (folder: Folder) => {
    setPicker(null);
    if (folder.cannotHoldMail) return;
    if (folder.role === "junk") move(pickerList, "junk");
    else if (folder.role === "trash") move(pickerList, "trash");
    else if (inJunk && folder.role === "inbox") move(pickerList, "inbox");
    else {
      // Archive and the Inbox have buttons of their own: not kept as recent (D9).
      if (folder.role !== "archive" && folder.role !== "inbox")
        rememberFolder(folder.accountId, folder.id);
      move(pickerList, folder);
    }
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
  /** Create Rule From This Message…: one conversation only (its newest message). */
  const createRuleItem = (count: number): MenuAction => ({
    key: "createRule",
    label: "Create Rule From This Message…",
    icon: "filter",
    enabled: count === 1,
    ...(count > 1 ? { hint: "Works On One Message" } : {}),
  });
  /**
   * Opens Create Rule From This Message for one conversation: filled in from its newest
   * message from someone else (else its newest message).
   */
  const openCreateRule = (list: Conversation[]) => {
    const one = list.length === 1 ? list[0] : undefined;
    if (!one || !ruleFilters) return;
    const account = overview.accounts.find((a) => a.id === one.accountId);
    const own = account?.address.toLowerCase() ?? "";
    source.getMessages(one.id).then(
      (messages) => {
        const newest =
          [...messages].reverse().find((m) => m.from.address.toLowerCase() !== own) ??
          messages[messages.length - 1];
        if (!newest || !newest.from.address) {
          setNotice({
            text: "This message has no sender address, so no rule can be made from it.",
          });
          return;
        }
        setRuleFrom({
          accountId: one.accountId,
          accountEmail: account?.address ?? "",
          fromAddress: newest.from.address,
          fromName: newest.from.name === newest.from.address ? "" : newest.from.name,
          subject: one.subject,
        });
      },
      () => {
        setNotice({ text: "The message could not be read, so no rule was made. Try again." });
      },
    );
  };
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
        ...(source.setTag
          ? [
              tagsReadOnly(list)
                ? {
                    key: "tag",
                    label: "Tag…",
                    icon: "tag" as const,
                    shortcut: "T",
                    enabled: false,
                    reason: FOLDER_READ_ONLY,
                  }
                : { key: "tag", label: "Tag…", icon: "tag" as const, shortcut: "T", enabled: true },
            ]
          : []),
      ],
      ...(laterStore
        ? [
            [
              {
                key: "snooze",
                label: "Snooze…",
                icon: "clock" as const,
                // One folder of one account at a time (the mail moves to its Snoozed folder).
                enabled: moves && new Set(list.map((c) => c.folderId)).size === 1,
              },
            ],
          ]
        : []),
      ...(ruleFilters ? [[createRuleItem(list.length)]] : []),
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
        setChoosing(false);
        compose.openReply(one, key);
        if (isPhone) setPhoneDraft(replyKey(one.id));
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
        openPicker(list, at, isPhone ? "choice-sheet" : "menu", rowId);
        return;
      case "tag":
        openTagPicker(list, at, isPhone ? "choice-sheet" : "menu", rowId ? { rowId } : undefined);
        return;
      case "createRule":
        openCreateRule(list);
        return;
      case "snooze":
        if (!one) return;
        setSnoozing({
          accountId: one.accountId,
          folderId: one.folderId,
          conversationIds: list.map((c) => c.id),
        });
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
  /** Undo from the red strip after a partly done change (D15). */
  const undoNotice =
    undoShown && notice?.undo
      ? () => {
          runUndo();
        }
      : undefined;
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
    onTag: source.setTag && can ? toggleTagPicker : undefined,
    tagOpen: tagPicker?.from === "toolbar",
    tagRef,
    tagBlocked: source.setTag ? tagBlocked : null,
    // The chips under the subject change the open conversation only (not a choice); in
    // a read-only folder they show without × and Add Tag.
    onRemoveTag:
      source.setTag && actionsOn && !multi && !tagsReadOnly([actionsOn])
        ? (tagId) => {
            const tag = shown.tags.find((t) => t.id === tagId);
            if (tag) setTag([actionsOn], tag, false);
          }
        : undefined,
    onAddTag:
      source.setTag && actionsOn && !multi && !tagsReadOnly([actionsOn])
        ? (from) => {
            openTagPicker([actionsOn], below(from), "add", { opener: from });
          }
        : undefined,
    notice,
    onDismissNotice: () => {
      setNotice(null);
    },
    onUndoNotice: undoNotice,
    // On a phone's list the note sits above the list instead (D13).
    note: isPhone && !readingOpen ? null : noteView(false),
  };

  const composing =
    compose.newOpen ||
    (selected !== null &&
      compose.drafts.has(replyKey(selected.id)) &&
      compose.drafts.get(replyKey(selected.id))?.parked !== true);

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
    if (isTyping(e.target) || menu !== null || picker !== null || tagPicker !== null) return;
    const code = e.code;
    // AltGr arrives as Ctrl+Alt on Windows: AltGr+J types a character, it is not Junk.
    const altGraph = e.getModifierState("AltGraph");
    const junkKey = e.ctrlKey && e.altKey && !e.shiftKey && !altGraph && code === "KeyJ";
    // Z and Ctrl+Z undo the last change while its note (or the strip's Undo) shows (D6),
    // from anywhere in the window but a field (where Ctrl+Z keeps undoing typing).
    if (code === "KeyZ" && !e.altKey && !e.shiftKey && !altGraph) {
      if (!undoShown || composing || document.querySelector('[aria-modal="true"]') !== null) return;
      e.preventDefault();
      runUndo();
      return;
    }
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
    // T: the tag list for the same conversations (tags.html, view 2).
    else if (!e.shiftKey && code === "KeyT" && source.setTag)
      run = (list) => {
        if (tagRef.current && !isPhone) openTagPicker(list, below(tagRef.current), "toolbar");
        else {
          const row = listRef.current?.querySelector<HTMLElement>(
            `[data-conversation-id="${CSS.escape(list[0]?.id ?? "")}"]`,
          );
          openTagPicker(list, below(row ?? null), "menu", list[0] ? { rowId: list[0].id } : {});
        }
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

  // Ready also when an automatic reload failed and the last rows stay (`listError` null).
  const ready =
    listState.status === "ready" || (listState.status === "error" && listError === null);
  const total = conversations.length;

  // ---- Search (design/mockups/search.html) ----

  // This Folder and This Account name the place shown before searching (D1).
  const setSearchPlace = ms?.setPlace;
  const placeFolder =
    view.kind === "folder" ? overview.folders.find((f) => f.id === view.folderId) : undefined;
  const placeAccount = overview.accounts.find((a) => a.id === placeFolder?.accountId);
  useEffect(() => {
    if (searching) return;
    setSearchPlace?.({
      folderId: placeFolder?.id,
      folderName: placeFolder?.name,
      accountId: placeAccount?.id,
      accountAddress: placeAccount?.address,
    });
  }, [
    searching,
    setSearchPlace,
    placeFolder?.id,
    placeFolder?.name,
    placeAccount?.id,
    placeAccount?.address,
  ]);
  // People suggested while typing (D5): only from conversations the window has loaded.
  const setSearchPeople = ms?.setPeople;
  useEffect(() => {
    if (searching || !setSearchPeople) return;
    // People in a Sent folder conversation were written to: offered as Sent To too.
    const sentFolders = new Set(overview.folders.filter((f) => f.role === "sent").map((f) => f.id));
    const seen = new Map<string, SearchPerson>();
    for (const c of conversations)
      for (const p of c.participants) {
        const key = p.address.toLowerCase();
        const sentTo = sentFolders.has(c.folderId);
        const was = seen.get(key);
        if (!was) seen.set(key, { name: p.name, address: p.address, sentTo });
        else if (sentTo) was.sentTo = true;
      }
    if (seen.size > 0) setSearchPeople([...seen.values()].slice(0, 200));
  }, [searching, setSearchPeople, conversations, overview.folders]);
  // More Filters (D10) or the phone's Filters sheet (D30): the shell's, so the phone's
  // search bar opens it too.
  const moreFiltersOpen = ms?.filtersOpen ?? false;
  const setMoreFiltersOpen = (open: boolean) => {
    ms?.setFiltersOpen(open);
  };
  const [saveSearchOpen, setSaveSearchOpen] = useState(false);
  const openResult = (id: string) => {
    setSelectedId(id);
    setAutoOpenedId(null);
    setChosenIds([]);
    setChoosing(false);
    setAnchorId(id);
  };
  const openServerHit = (c: Conversation) => {
    setServerHit(conversations.some((x) => x.id === c.id) ? null : c);
    openResult(c.id);
  };
  // Ctrl+Shift+F: More Filters; Ctrl+. and Ctrl+,: the next and previous result (D26).
  const onSearchKey = useEffectEvent((e: KeyboardEvent) => {
    if (!ms || !(e.ctrlKey || e.metaKey) || e.altKey) return;
    if (e.shiftKey && e.key.toLowerCase() === "f") {
      e.preventDefault();
      setMoreFiltersOpen(true);
      return;
    }
    if (!searching || e.shiftKey || (e.key !== "." && e.key !== ",")) return;
    const i = conversations.findIndex((c) => c.id === selected?.id);
    const next = conversations[e.key === "." ? i + 1 : i - 1];
    if (i < 0 || !next) return;
    e.preventDefault();
    openResult(next.id);
  });
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      onSearchKey(e);
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onKey);
    };
  }, []);
  const searchedAccounts = listing?.found?.accounts;
  const offline = overview.status.state === "offline";
  const desktop = source.kind === "engine";
  const searchEnd =
    searching && ms && ready ? (
      <div className="list-foot">
        <span>{endLine(searchedAccounts, desktop, offline)}</span>
        <div className="acts-row">
          {listing?.found &&
            listing.found.returned < listing.found.total &&
            listing.found.returned < MAX_RESULTS && (
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => {
                  setSearchPages((n) => Math.min(n + 1, MAX_RESULTS / 100));
                }}
              >
                Show 100 More
              </button>
            )}
          {listing?.found && listing.found.returned >= MAX_RESULTS && (
            <span>Showing the newest 1,000: add words or filters to find older mail.</span>
          )}
        </div>
        <ServerSearch
          source={source}
          overview={overview}
          text={search}
          scope={searchScope}
          filters={searchFilters}
          offline={offline}
          listed={new Set(conversations.map((c) => c.id))}
          onOpen={openServerHit}
        />
      </div>
    ) : null;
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

  // "Open Drafts" (the note after Save Draft, the indicator's details): show that
  // account's Drafts folder, the same way.
  const draftsFolder = compose.draftsFolder;
  const [draftsSeen, setDraftsSeen] = useState(draftsFolder?.n ?? 0);
  const [wantedDraft, setWantedDraft] = useState<string | null>(null);
  if (draftsFolder && draftsFolder.n !== draftsSeen) {
    setDraftsSeen(draftsFolder.n);
    // The folder the draft was saved in (a chosen one has no Drafts role), else the one
    // known for the account, else the one marked as Drafts.
    const known = compose.draftsFolderIds.get(draftsFolder.accountId);
    const folder =
      overview.folders.find(
        (f) => draftsFolder.folderId !== null && f.id === draftsFolder.folderId,
      ) ??
      overview.folders.find((f) => known !== undefined && f.id === known) ??
      overview.folders.find((f) => f.accountId === draftsFolder.accountId && f.role === "drafts");
    if (folder) {
      setView({ kind: "folder", folderId: folder.id });
      setSelectedId(null);
      setChosenIds([]);
      setWantedDraft(draftsFolder.messageId);
    }
  }
  // Open The Other Copy: that draft's row is opened once the folder is listed (dropped
  // when the folder shows without it, or another list is shown).
  if (wantedDraft !== null && listing?.listId === listId) {
    const row = conversations.find((c) => c.draft?.messageId === wantedDraft);
    setWantedDraft(null);
    if (row) setSelectedId(row.id);
  }
  // The Drafts folder is shown: its own empty, loading and failed states (view 9). A
  // chosen Drafts folder has no Drafts role: it is known from the saves, the folder
  // question or a lookup, or from its rows.
  const shownFolder =
    view.kind === "folder" ? overview.folders.find((f) => f.id === view.folderId) : undefined;
  const shownFolderAccount = shownFolder?.accountId;
  const inDrafts =
    !searching &&
    shownFolder !== undefined &&
    (shownFolder.role === "drafts" ||
      compose.draftsFolderIds.get(shownFolder.accountId) === shownFolder.id ||
      conversations.some((c) => c.draft !== undefined));
  const lookUpDraftsFolder = compose.lookUpDraftsFolder;
  const unknownFolder =
    shownFolder !== undefined &&
    shownFolder.role === "custom" &&
    !compose.draftsFolderIds.has(shownFolder.accountId)
      ? shownFolder.accountId
      : null;
  useEffect(() => {
    if (unknownFolder !== null && compose.savesDrafts) lookUpDraftsFolder(unknownFolder);
  }, [unknownFolder, compose.savesDrafts, lookUpDraftsFolder]);

  const { title, meta } = searching
    ? searchTitle(
        search,
        ready ? listing?.found : undefined,
        ms
          ? `${scopeLabel(searchScope, overview)}${searchScope.scope !== "folder" && !searchFilters.includeJunkAndTrash ? " · Except Junk And Trash" : ""}`
          : searchFolderId === undefined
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

  // ---- The phone and two-pane layouts ----

  // Where the focus goes after a phone or two-pane screen change: the reading screen
  // heading when a conversation opens (the list behind it is inert), its row when it
  // closes, and More when Contact Details closes.
  const askFocus = useLayoutPendingFocus(
    (want: { kind: "heading" } | { kind: "row"; id: string } | { kind: "more" }) => {
      if (want.kind === "row") {
        // Tried once, as before.
        focusRow(want.id);
        return DROP;
      }
      // The heading takes the focus only on a phone; wider, the request is dropped.
      if (want.kind === "heading" && !isPhone) return DROP;
      // Kept until the heading or More is shown and focused (the conversation may still
      // be loading when it opens).
      return want.kind === "heading"
        ? document.getElementById("conv-title")
        : readerMoreRef.current;
    },
  );
  const closeContact = () => {
    setContactFor(null);
    askFocus({ kind: "more" });
  };
  const closeReading = () => {
    if (selectedId !== null) askFocus({ kind: "row", id: selectedId });
    setSelectedId(null);
    setAutoOpenedId(null);
    setContactFor(null);
    setActionSheet(null);
  };
  const endTouchChoice = () => {
    setChosenIds([]);
    setChoosing(false);
    setActionSheet(null);
  };
  const contactOpen =
    layout.mode !== "desktop" &&
    contactFor !== null &&
    actionsOn !== null &&
    actionsOn.id === contactFor &&
    !multi;
  // The phone's composer, full screen: New Message, or the reply last opened from the
  // Reply bar. Back keeps the draft (decision 27).
  // A draft in the pop-out window stays there: it is never shown twice.
  const phoneComposerKey = !isPhone
    ? null
    : compose.newOpen && compose.drafts.has(NEW_DRAFT) && compose.popped !== NEW_DRAFT
      ? NEW_DRAFT
      : phoneDraft !== null &&
          compose.drafts.has(phoneDraft) &&
          compose.drafts.get(phoneDraft)?.parked !== true &&
          compose.popped !== phoneDraft
        ? phoneDraft
        : null;
  const backFromComposer = () => {
    if (phoneComposerKey === NEW_DRAFT) compose.hideNew();
    else setPhoneDraft(null);
  };
  // Go To It for a reply already open (a tapped draft): the phone shows it full screen.
  const focusDraft = compose.focusDraft;
  const [focusSeen, setFocusSeen] = useState(focusDraft?.n ?? 0);
  if (focusDraft && focusDraft.n !== focusSeen) {
    setFocusSeen(focusDraft.n);
    if (isPhone && focusDraft.key !== NEW_DRAFT) setPhoneDraft(focusDraft.key);
  }
  const partial = isPhone && compose.notice?.kind === "partial" ? compose.notice : null;
  // Each phone screen is one step of the phone's Back button (decision 17).
  useBackStep(isPhone && ((phone?.searchOpen ?? false) || searching), () => {
    phone?.onCloseSearch();
  });
  useBackStep(readingOpen, closeReading);
  useBackStep(isPhone && choosingNow, endTouchChoice);
  useBackStep(contactOpen, closeContact);
  useBackStep(phoneComposerKey !== null, backFromComposer);
  useBackStep(partial !== null, compose.dismissNotice);

  const replyOnPhone = (mode: ReplyMode) => {
    if (!selected) return;
    compose.openReply(selected, mode);
    setPhoneDraft(replyKey(selected.id));
  };
  const contactName = actionsOn?.participants[0]?.name;
  const moves = source.moveConversations !== undefined;
  const flags = source.setFlags !== undefined;

  /** The phone's More sheets: the reading screen's, and the choice bar's (views 3, 4). */
  const sheetItems = (which: Exclude<ActionSheet, null>) => {
    const list = which === "reader-more" ? targets : chosenList;
    const flaggedAll = list.length > 0 && list.every((c) => c.flagged);
    const twoAccountsHere = new Set(list.map((c) => c.accountId)).size > 1;
    const after = () => {
      setActionSheet(null);
      if (which === "choice-more") endTouchChoice();
    };
    return (
      <>
        <SheetItem
          icon="flag"
          label={flaggedAll ? "Remove Flag" : "Flag"}
          disabled={!flags || list.length === 0}
          onClick={() => {
            toggleFlag(list);
            after();
          }}
        />
        <SheetItem
          icon="folderMove"
          label="Move To…"
          disabled={!moves || list.length === 0}
          blocked={twoAccountsHere ? MOVE_TWO_ACCOUNTS : null}
          onClick={() => {
            setActionSheet(null);
            openPicker(
              list,
              { x: 0, y: 0 },
              which === "reader-more" ? "reader-sheet" : "choice-sheet",
            );
          }}
        />
        <SheetItem
          icon={inJunk ? "notJunk" : "spam"}
          label={inJunk ? "Not Junk" : "Junk"}
          disabled={!moves || list.length === 0}
          onClick={() => {
            setActionSheet(null);
            junk(list);
          }}
        />
        {source.setTag ? (
          <SheetItem
            icon="tag"
            label="Tag"
            disabled={list.length === 0}
            blocked={tagsReadOnly(list) ? FOLDER_READ_ONLY : null}
            onClick={() => {
              setActionSheet(null);
              openTagPicker(
                list,
                { x: 0, y: 0 },
                which === "reader-more" ? "reader-sheet" : "choice-sheet",
              );
            }}
          />
        ) : (
          which === "reader-more" && (
            <SheetItem icon="tag" label="Tag" hint={NOT_AVAILABLE} data-inert="Tag" />
          )
        )}
        {which === "reader-more" ? (
          <>
            <div className="sheet-sep" role="separator" />
            <SheetItem
              icon="contacts"
              label={contactName ? `Contact Details: ${contactName}` : "Contact Details"}
              disabled={actionsOn === null}
              onClick={() => {
                setActionSheet(null);
                if (actionsOn) setContactFor(actionsOn.id);
              }}
            />
            {ruleFilters && (
              <SheetItem
                icon="filter"
                label="Create Rule From This Message…"
                disabled={list.length !== 1}
                onClick={() => {
                  setActionSheet(null);
                  openCreateRule(list);
                }}
              />
            )}
          </>
        ) : (
          !allChosen && (
            <SheetItem
              icon="check"
              label={`Select All ${String(conversations.length)}`}
              onClick={() => {
                setActionSheet(null);
                chooseAll();
              }}
            />
          )
        )}
      </>
    );
  };

  /** Two panes: the reading pane's More menu (decision 38). */
  const overflowed: MenuAction[] = [];
  if (junkInMore)
    overflowed.push({
      key: "junk",
      label: inJunk ? "Not Junk" : "Junk",
      icon: inJunk ? "notJunk" : "spam",
      shortcut: "Ctrl+Alt+J",
      enabled: moves && can,
    });
  if (flagInMore)
    overflowed.push({
      key: "flag",
      label: allFlagged ? "Remove Flag" : "Flag",
      icon: "flag",
      enabled: flags && can,
    });
  const readerMoreAll: MenuAction[][] = [
    overflowed,
    [
      source.setTag
        ? {
            key: "tag",
            label: "Tag…",
            icon: "tag",
            shortcut: "T",
            enabled: can && tagBlocked === null,
            ...(tagBlocked ? { reason: tagBlocked } : {}),
          }
        : { key: "tag", label: "Tag", icon: "tag", enabled: false, hint: NOT_AVAILABLE },
      {
        key: "window",
        label: "Open In New Window",
        icon: "expand",
        enabled: false,
        hint: NOT_AVAILABLE,
      },
    ],
    [
      {
        key: "contact",
        label: contactName ? `Contact Details: ${contactName}` : "Contact Details",
        icon: "contacts",
        enabled: actionsOn !== null && !multi,
      },
    ],
  ];
  if (ruleFilters) readerMoreAll.push([createRuleItem(multi ? targets.length : actionsOn ? 1 : 0)]);
  // The wide layout's More: only what is not in its toolbar or the contact sidebar.
  const wideMore = layout.mode === "desktop" && ruleFilters !== null;
  const readerMoreGroups = wideMore
    ? [[createRuleItem(multi ? targets.length : actionsOn ? 1 : 0)]]
    : readerMoreAll.filter((g) => g.length > 0);
  const onReaderMenuAction = (key: string) => {
    const at = readerMenu ?? { x: 0, y: 0 };
    setReaderMenu(null);
    if (key === "tag" && can && tagBlocked === null) {
      openTagPicker(targets, at, "menu");
      return;
    }
    if (key === "createRule") {
      openCreateRule(multi ? targets : actionsOn ? [actionsOn] : []);
      return;
    }
    if (key === "junk" && moves && can) junk(targets);
    else if (key === "flag" && flags && can) toggleFlag(targets);
    else if (key === "contact" && actionsOn) setContactFor(actionsOn.id);
  };

  const laterPanes = useLaterView({
    kind: view.kind === "snoozed" ? "snoozed" : "scheduled",
    store: laterClient,
    lists: laterLists,
    onChanged: () => {
      setReloads((n) => n + 1);
      recount();
    },
    onOpenSent: (accountId) => {
      const sent = overview.folders.find((f) => f.accountId === accountId && f.role === "sent");
      if (sent) showView({ kind: "folder", folderId: sent.id });
    },
    onNotice: (text) => {
      setNotice({ text });
    },
    onEdit: async (item) => {
      const drafts =
        overview.folders.find((f) => f.id === compose.draftsFolderIds.get(item.accountId)) ??
        overview.folders.find((f) => f.accountId === item.accountId && f.role === "drafts");
      if (!drafts) {
        setNotice({ text: "This account's Drafts folder is not known yet. Try again shortly." });
        return false;
      }
      const r = await compose.openDraft(item.messageId, drafts.id, { toast: isPhone });
      if (r.kind === "busy" || r.kind === "error") {
        if (!isPhone)
          setNotice({
            text:
              r.kind === "busy"
                ? "Another message is open. Send, close or discard it, then choose Edit again."
                : `Could not open it: ${r.message}`,
          });
        return false;
      }
      return true;
    },
  });
  const folderPane = (
    <FolderPane
      overview={shown}
      view={view}
      onSelect={showView}
      // Settings → Tags exists only where tags can be changed (the web client).
      onManageTags={source.setTag ? onManageTags : undefined}
      later={laterClient ? laterCounts(laterLists) : undefined}
      savedSearches={
        ms && source.savedSearches ? (
          <SavedSearches source={source} overview={overview} onChosen={onFolderChosen} />
        ) : undefined
      }
    />
  );
  const laterDialogs = laterClient ? (
    <>
      {snoozing && laterStore && (
        <SnoozeDialog
          store={laterStore}
          {...snoozing}
          onClose={() => {
            setSnoozing(null);
          }}
          onDone={(text) => {
            setSnoozing(null);
            setNotice({ text });
            setReloads((n) => n + 1);
            setLaterReloads((n) => n + 1);
            recount();
          }}
        />
      )}
    </>
  ) : null;
  const folderTitle = viewTitle(view, shown);
  const syncBusy = phone?.sync?.state.kind === "syncing";
  const phoneSync =
    phone?.sync && overview.status.state === "server" ? phone.sync.onSync : undefined;
  const unread = conversations.reduce((n, c) => n + (c.unread ? 1 : 0), 0);
  // A search on a phone is always its own screen, also one carried over from a wider
  // window (one list heading, never two).
  const searchScreen = isPhone && ((phone?.searchOpen ?? false) || searching);
  // Two panes: the status bar's words go to the list header (it is hidden there).
  const narrowMeta =
    twoPane && ready
      ? [
          `${String(total)} ${total === 1 ? "Conversation" : "Conversations"}`,
          overview.status.state === "sample" ? "Sample Data" : "",
          overview.status.state === "offline" ? "Offline" : "",
        ]
          .filter(Boolean)
          .join(" · ")
      : "";
  // The headline's second line is what waits here ("6 Unread"); the rest stays small.
  const metaParts = meta.split(" · ").filter(Boolean);
  const unreadPart =
    !searching && metaParts.at(-1)?.endsWith(" Unread") ? (metaParts.pop() ?? null) : null;
  const waiting = unreadPart === "0 Unread" ? "Nothing Unread" : unreadPart;
  if (!searching && view.kind === "unified-inbox") metaParts.length = 0;
  const listMeta = [...metaParts, narrowMeta].filter(Boolean).join(" · ");

  const listBody =
    listError !== null && inDrafts ? (
      <div className="pane-empty" role="alert">
        <Icon name="alert" size="lg" />
        <h3 className="pane-empty__title">Could Not Open Drafts</h3>
        <p className="pane-empty__text">
          {listError} Messages you have open keep saving on this device and are saved to Drafts when
          the server answers again.
        </p>
        <button
          type="button"
          className="btn btn-secondary"
          onClick={() => {
            setReloads((n) => n + 1);
          }}
        >
          <Icon name="refresh" size="sm" />
          Try Again
        </button>
      </div>
    ) : listError !== null ? (
      <div className="pane-empty" role="alert">
        <h3 className="pane-empty__title">
          {searching ? "Cannot Search" : "Cannot Load Conversations"}
        </h3>
        <p className="pane-empty__text">{listError}</p>
      </div>
    ) : !ready && conversations.length === 0 ? (
      inDrafts ? (
        <div className="msg-scroll" aria-busy="true">
          <span className="visually-hidden" role="status">
            Loading Drafts
          </span>
          {[0, 1, 2, 3, 4, 5].map((i) => (
            <div key={i} className="skel-row" aria-hidden="true">
              <span className="avatar" />
              <span className="skel">
                <span className="a" />
                <span className="b" />
              </span>
            </div>
          ))}
        </div>
      ) : (
        <div className="msg-scroll" aria-busy="true" />
      )
    ) : conversations.length === 0 && inDrafts && filter === "all" ? (
      <DraftsEmpty
        demo={!compose.savesDrafts}
        onNew={compose.available ? compose.openNew : undefined}
        host={overview.accounts.find((a) => a.id === shownFolderAccount)?.address}
      />
    ) : conversations.length === 0 && searching && ms ? (
      <div className="msg-scroll">
        <SearchNotes accounts={searchedAccounts} overview={overview} onSync={phoneSync} />
        <NoResults
          text={search}
          scopeText={scopeLabel(searchScope, overview)}
          filtered={filtersSet(searchFilters)}
          onClearFilters={() => {
            ms.run(search, searchScope, NO_FILTERS);
          }}
          onJunkAndTrash={
            searchScope.scope !== "folder" && !searchFilters.includeJunkAndTrash
              ? () => {
                  ms.setFilters({ ...searchFilters, includeJunkAndTrash: true });
                }
              : undefined
          }
          serverSearch={
            <ServerSearch
              source={source}
              overview={overview}
              text={search}
              scope={searchScope}
              filters={searchFilters}
              offline={offline}
              listed={new Set()}
              onOpen={openServerHit}
            />
          }
        />
      </div>
    ) : conversations.length === 0 ? (
      <EmptyList
        overview={overview}
        filtered={filter !== "all" || tagFilter !== null}
        sample={source.kind === "sample"}
        searching={searching}
        onSync={isPhone && phoneSync ? { run: phoneSync, busy: syncBusy } : undefined}
        tagName={
          view.kind === "tag"
            ? (shown.tags.find((t) => t.id === view.tagId)?.name ?? "this tag")
            : undefined
        }
      />
    ) : (
      <>
        {searching && ms && (
          <SearchNotes accounts={searchedAccounts} overview={overview} onSync={phoneSync} />
        )}
        <MessageList
          conversations={conversations}
          selectedId={selected?.id ?? null}
          onOpen={(id) => {
            // A phone has no reading pane beside the list: a tap on a draft opens it in the
            // composer at once (drafts.html, view 8).
            const tapped = isPhone ? conversations.find((c) => c.id === id) : undefined;
            if (tapped?.draft && compose.savesDrafts && !choosingNow) {
              setAnchorId(id);
              // A draft that cannot open says so in a note (no preview on a phone).
              void compose.openDraft(tapped.draft.messageId, tapped.folderId, { toast: true });
              return;
            }
            if (isPhone) askFocus({ kind: "heading" });
            setSelectedId(id);
            setAutoOpenedId(null);
            setChosenIds([]);
            setChoosing(false);
            setAnchorId(id);
            setMenu(null);
            setContactFor(null);
            setActionSheet(null);
            compose.hideNew();
          }}
          accounts={overview.accounts}
          tags={shown.tags}
          tagsShown={isPhone ? 1 : 2}
          folderNames={
            searching && ms ? searchFolderNames : view.kind === "tag" ? folderNames : undefined
          }
          now={now}
          choice={choice}
          touch={touch}
          listId={listing?.listId}
          {...(terms ? { highlight: terms } : {})}
          onEditDraft={
            compose.savesDrafts && !isPhone
              ? (id) => {
                  const c = conversations.find((x) => x.id === id);
                  if (c?.draft) void compose.openDraft(c.draft.messageId, c.folderId);
                }
              : undefined
          }
        />
        {searchEnd}
      </>
    );

  // While a search runs: its chips, Sort and More Filters (D7, D10, D15).
  const searchChips =
    searching && ms ? (
      <SearchChips
        overview={overview}
        sort={sort}
        onSort={() => {
          setSort((s) => (s === "newest" ? "oldest" : "newest"));
        }}
        onSave={
          source.createSavedSearch
            ? () => {
                setSaveSearchOpen(true);
              }
            : undefined
        }
      />
    ) : null;
  const searchDialogs = (
    <>
      {moreFiltersOpen && ms && (
        <MoreFilters
          overview={overview}
          phone={isPhone}
          onClose={() => {
            setMoreFiltersOpen(false);
          }}
        />
      )}
      {saveSearchOpen && ms && (
        <SaveSearchDialog
          overview={overview}
          source={source}
          onClose={() => {
            setSaveSearchOpen(false);
          }}
        />
      )}
    </>
  );

  const listTools = (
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
      {view.kind !== "tag" && shown.tags.length > 0 && (
        <TagFilter
          tags={shown.tags}
          chosen={tagFilter}
          open={tagFilterOpen}
          onOpen={() => {
            setTagFilterOpen(true);
          }}
          onClose={() => {
            setTagFilterOpen(false);
          }}
          onChoose={(id) => {
            setTagFilter(id);
            setTagFilterOpen(false);
          }}
        />
      )}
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
      {ms && source.search ? (
        <button
          type="button"
          className="icon-btn"
          aria-label="More Filters"
          title="More Filters (Ctrl+Shift+F)"
          aria-haspopup="dialog"
          aria-expanded={moreFiltersOpen}
          onClick={() => {
            setMoreFiltersOpen(true);
          }}
        >
          <Icon name="filter" />
        </button>
      ) : (
        <InertButton label="More Filters" className="icon-btn">
          <Icon name="filter" />
        </InertButton>
      )}
    </div>
  );
  const filterBar = (
    <>
      {searchChips ?? listTools}
      {searchDialogs}
    </>
  );

  const anyUnreadChosen = chosenList.some((c) => c.unread);
  /** The phone's choice bar, in the app bar's place while choosing (view 4). */
  const choiceBar = (
    <div className="appbar appbar--choice" role="toolbar" aria-label="Chosen Conversations">
      <button
        type="button"
        className="icon-btn tap"
        aria-label="Clear Choice"
        title="Clear Choice"
        onClick={endChoice}
      >
        <Icon name="x" size="lg" />
      </button>
      <span className="choice-count" role="status">
        {chosenList.length} Selected
      </span>
      <span className="spacer" />
      <button
        type="button"
        className="icon-btn tap"
        aria-label="Archive"
        disabled={!moves}
        onClick={() => {
          move(chosenList, "archive");
        }}
      >
        <Icon name="archive" size="lg" />
      </button>
      <button
        type="button"
        className="icon-btn tap btn-danger"
        aria-label="Delete"
        disabled={!moves}
        onClick={() => {
          move(chosenList, "trash");
        }}
      >
        <Icon name="trash" size="lg" />
      </button>
      <button
        type="button"
        className="icon-btn tap"
        aria-label={anyUnreadChosen ? "Mark Read" : "Mark Unread"}
        disabled={!flags}
        onClick={() => {
          toggleRead(chosenList);
          endTouchChoice();
        }}
      >
        <Icon name={anyUnreadChosen ? "mailOpen" : "mailDot"} size="lg" />
      </button>
      <button
        ref={choiceMoreRef}
        type="button"
        className="icon-btn tap"
        aria-label="More"
        aria-haspopup="dialog"
        aria-expanded={actionSheet === "choice-more"}
        onClick={() => {
          setActionSheet("choice-more");
        }}
      >
        <Icon name="moreV" size="lg" />
      </button>
    </div>
  );

  const quarantinePane = (
    <div className="pane-empty">
      <Icon name="shield" size="lg" />
      <h3 className="pane-empty__title">Not Available Yet</h3>
      <p className="pane-empty__text">
        The Mailcow server is holding{" "}
        {overview.quarantine.find(
          (q) => view.kind === "quarantine" && q.accountId === view.accountId,
        )?.heldCount ?? 0}{" "}
        messages in quarantine. Reviewing and releasing them from WeMailIt is planned.
      </p>
    </div>
  );

  const menuHeading = menuList.length > 1 ? `${String(menuList.length)} Conversations` : undefined;
  const conversationMenu =
    menu && menuList.length > 0 ? (
      isPhone ? (
        // A hardware keyboard's Shift+F10 on a phone: the menu as a sheet.
        <Sheet
          title={menuHeading ?? "Conversation Actions"}
          onClose={() => {
            const rowId = menu.rowId;
            closeMenu();
            focusRow(rowId);
          }}
          returnFocus={false}
        >
          {menuGroups(menuList).map((group, g) => (
            <div key={g} role="group">
              {g > 0 && <div className="sheet-sep" role="separator" />}
              {group.map((item) => (
                <SheetItem
                  key={item.key}
                  icon={item.icon}
                  label={item.label}
                  danger={item.danger ?? false}
                  disabled={!item.enabled}
                  onClick={() => {
                    onMenuAction(item.key);
                  }}
                />
              ))}
            </div>
          ))}
        </Sheet>
      ) : (
        <ConversationMenu
          groups={menuGroups(menuList)}
          onAction={onMenuAction}
          heading={menuHeading}
          at={menu.at}
          onClose={closeMenu}
        />
      )
    ) : null;

  const createRuleDialog =
    ruleFrom && ruleFilters ? (
      <CreateRuleDialog
        client={ruleFilters}
        from={ruleFrom}
        onClose={() => {
          setRuleFrom(null);
        }}
        onCreated={(rule, host, changed) => {
          setRuleFrom(null);
          setNotice({
            text: `The rule “${rule.name}” was saved on ${host}, switched on, as your last rule.${changed > 0 ? ` ${String(changed)} ${changed === 1 ? "message" : "messages"} already in Inbox changed.` : ""}`,
          });
          if (changed > 0) {
            setReloads((n) => n + 1);
            recount();
          }
        }}
      />
    ) : null;

  const pickerAccountAddress = overview.accounts.find((a) => a.id === pickerAccount)?.address ?? "";
  const movePicker =
    picker && pickerList.length > 0 ? (
      isPhone ? (
        <MoveToSheet
          folders={pickerFolders}
          recent={recentPicker}
          count={pickerList.length}
          account={pickerAccountAddress}
          onChoose={chooseFolder}
          onClose={() => {
            closePicker(false);
          }}
          returnFocusTo={
            picker.from === "reader-sheet"
              ? readerMoreRef
              : picker.from === "choice-sheet"
                ? choiceMoreRef
                : undefined
          }
        />
      ) : (
        <MoveToPicker
          folders={pickerFolders}
          recent={recentPicker}
          count={pickerList.length}
          account={pickerAccountAddress}
          at={picker.at}
          {...(picker.from === "toolbar" ? { keep: moveToRef } : {})}
          onChoose={chooseFolder}
          onClose={closePicker}
        />
      )
    ) : null;

  const tagPickerView =
    tagPicker && tagList.length > 0 ? (
      isPhone ? (
        <TagSheet
          {...tagPickerProps}
          returnFocusTo={
            tagPicker.from === "reader-sheet"
              ? readerMoreRef
              : tagPicker.from === "choice-sheet"
                ? choiceMoreRef
                : undefined
          }
        />
      ) : (
        <TagPicker
          {...tagPickerProps}
          at={tagPicker.at}
          keep={tagPicker.from === "toolbar" ? tagRef : undefined}
        />
      )
    ) : null;

  // ---- The phone: one screen at a time (views 1 to 7) ----
  if (isPhone && phone) {
    const sub = folderTitle.meta.split(" · ")[0] ?? "";
    return (
      <main
        className="workspace workspace--phone"
        id="main"
        data-composing={composing ? "true" : undefined}
      >
        {folderSlot ? createPortal(folderPane, folderSlot) : null}

        <section
          className="list-pane"
          aria-labelledby="list-title"
          aria-busy={listState.status === "loading" ? true : undefined}
          ref={listRef}
          inert={readingOpen || phoneComposerKey !== null || partial !== null ? true : undefined}
          onFocus={() => {
            listHadFocus.current = true;
          }}
          onBlur={(e) => {
            if (e.relatedTarget !== null) listHadFocus.current = false;
          }}
        >
          {choosingNow ? (
            choiceBar
          ) : searchScreen ? (
            <PhoneSearchBar chrome={phone} />
          ) : (
            <PhoneAppBar
              chrome={phone}
              title={folderTitle.title}
              sub={waiting ?? ""}
              note={view.kind === "unified-inbox" ? "" : sub}
              status={overview.status}
            />
          )}
          {!choosingNow && (
            <StatusLine
              status={overview.status}
              sync={phone.sync}
              password={phone.password}
              listed={ready ? total : null}
              unread={unread}
            />
          )}
          {!choosingNow && !searchScreen && vacationBar?.(shownFolderAccount)}
          {notice && !readingOpen && (
            <NoticeStrip
              notice={notice}
              onDismiss={() => {
                setNotice(null);
              }}
              onUndo={undoNotice}
            />
          )}
          {searching ? (
            <div className="list-header res-h">
              <h2 id="list-title">{title}</h2>
              <span className="meta">{meta}</span>
            </div>
          ) : (
            searchScreen && (
              <h2 id="list-title" className="visually-hidden">
                {folderTitle.title}
              </h2>
            )
          )}
          {view.kind === "quarantine" && !searching ? (
            quarantinePane
          ) : laterView ? (
            <div className="later-pane">
              {laterPanes.list}
              {laterPanes.detail}
            </div>
          ) : (
            <>
              {!choosingNow && filterBar}
              <PullToRefresh onRefresh={searchScreen ? undefined : phoneSync} busy={syncBusy}>
                {listBody}
              </PullToRefresh>
              {conversationMenu}
            </>
          )}
          {!readingOpen && compose.notice?.kind === "sent" && <SentToast notice={compose.notice} />}
          {!readingOpen && phoneComposerKey === null && <DraftToastView />}
        </section>

        {(() => {
          const fab =
            !choosingNow &&
            !searchScreen &&
            !readingOpen &&
            (compose.available ? (
              <button
                type="button"
                className="fab"
                aria-label="New Message"
                title="New Message"
                onClick={compose.openNew}
              >
                <Icon name="pen" size="lg" />
              </button>
            ) : (
              <InertButton label="New Message" className="fab">
                <Icon name="pen" size="lg" />
              </InertButton>
            ));
          // The note sits across the bottom and New Message moves up above it (D13).
          const phoneNote = !readingOpen && phoneComposerKey === null ? noteView(true) : null;
          return phoneNote ? (
            <div className="phone-dock">
              {fab}
              {phoneNote}
            </div>
          ) : (
            fab
          );
        })()}

        {readingOpen && (
          <div
            className="phone-screen"
            inert={contactOpen || phoneComposerKey !== null || partial !== null ? true : undefined}
          >
            <ReadingPane
              conversation={selected}
              owner={overview.owner}
              tags={shown.tags}
              movedAway={gone !== null && selected.id === gone.id}
              listedByItself={listing?.byItself === true}
              actions={readerActions}
              phone={{
                onBack: closeReading,
                onMore: () => {
                  setActionSheet("reader-more");
                },
                moreOpen: actionSheet === "reader-more",
                onReply: replyOnPhone,
              }}
              moreRef={readerMoreRef}
            />
          </div>
        )}
        {contactOpen && (
          <div className="phone-screen">
            <ContactPage
              conversation={actionsOn}
              accounts={overview.accounts}
              onBack={() => {
                closeContact();
              }}
            />
          </div>
        )}
        {phoneComposerKey && (
          <div className="phone-screen phone-composer" inert={partial !== null ? true : undefined}>
            <Composer
              key={phoneComposerKey === NEW_DRAFT ? newComposerKey(compose) : phoneComposerKey}
              draftKey={phoneComposerKey}
              layout="phone"
              onBack={backFromComposer}
            />
          </div>
        )}
        {partial && (
          <div className="phone-screen">
            <header className="appbar">
              <button
                type="button"
                className="icon-btn tap"
                aria-label="Back"
                title="Back"
                onClick={compose.dismissNotice}
              >
                <Icon name="arrowLeft" size="lg" />
              </button>
              <div className="appbar-title">
                <span className="appbar-name">Send Result</span>
              </div>
            </header>
            <div className="reader-scroll">
              <PartialResult notice={partial} />
            </div>
          </div>
        )}

        {actionSheet === "reader-more" && readingOpen && (
          <Sheet
            title={selected.subject}
            subtitle={whereOf([selected], shown)}
            onClose={() => {
              setActionSheet(null);
            }}
          >
            {sheetItems("reader-more")}
          </Sheet>
        )}
        {actionSheet === "choice-more" && choosingNow && (
          <Sheet
            title={plural(chosenList.length, "Conversation", "Conversations")}
            subtitle={`${plural(messagesIn(chosenList), "Message", "Messages")} · ${whereOf(chosenList, shown)}`}
            onClose={() => {
              setActionSheet(null);
            }}
          >
            {sheetItems("choice-more")}
          </Sheet>
        )}
        {movePicker}
        {tagPickerView}
        {createRuleDialog}
        {laterDialogs}
      </main>
    );
  }

  return (
    <main
      className="workspace"
      id="main"
      data-sidebar={sidebarOpen ? "open" : "closed"}
      data-composing={composing ? "true" : undefined}
    >
      {layout.mode === "desktop"
        ? folderPane
        : folderSlot
          ? createPortal(folderPane, folderSlot)
          : null}

      {/* Across the list and the reading pane (vacation.css places it). */}
      {vacationBar?.(shownFolderAccount)}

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
          <h2 id="list-title" title={title}>
            <span className="headline">{title}</span>
          </h2>
          {waiting !== null && <p className="waiting">{waiting}</p>}
          {listMeta !== "" && (
            <span className="meta" title={listMeta}>
              {listMeta}
            </span>
          )}
        </div>
        {view.kind === "quarantine" && !searching ? (
          quarantinePane
        ) : laterView ? (
          <div className="later-pane">{laterPanes.list}</div>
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
              filterBar
            )}

            {listBody}
            {conversationMenu}
          </>
        )}
      </section>

      {laterView ? (
        <article className="reader later-reader" aria-label={folderTitle.title}>
          {notice && (
            <NoticeStrip
              notice={notice}
              onDismiss={() => {
                setNotice(null);
              }}
              onUndo={undoNotice}
            />
          )}
          <div className="reader-scroll">{laterPanes.detail}</div>
        </article>
      ) : contactOpen ? (
        <ContactPage
          conversation={actionsOn}
          accounts={overview.accounts}
          onBack={() => {
            closeContact();
          }}
        />
      ) : (
        <ReadingPane
          resultNav={
            searching && ms ? (
              <ResultNav list={conversations} openId={actionsOn?.id ?? null} onOpen={openResult} />
            ) : undefined
          }
          conversation={actionsOn}
          owner={overview.owner}
          tags={shown.tags}
          movedAway={gone !== null && actionsOn?.id === gone.id}
          listedByItself={listing?.byItself === true}
          actions={readerActions}
          several={several}
          narrow={
            twoPane
              ? {
                  onMore: () => {
                    setReaderMenu((m) => (m ? null : below(readerMoreRef.current)));
                  },
                  moreOpen: readerMenu !== null,
                  junkInMore,
                  flagInMore,
                }
              : undefined
          }
          wideMore={
            wideMore
              ? {
                  onMore: () => {
                    setReaderMenu((m) => (m ? null : below(readerMoreRef.current)));
                  },
                  moreOpen: readerMenu !== null,
                }
              : undefined
          }
          moreRef={readerMoreRef}
        />
      )}

      {(twoPane || wideMore) && readerMenu && (
        <ConversationMenu
          groups={readerMoreGroups}
          onAction={onReaderMenuAction}
          at={readerMenu}
          label="More Actions"
          keep={readerMoreRef}
          onClose={() => {
            setReaderMenu(null);
          }}
        />
      )}

      {movePicker}
      {tagPickerView}
      {createRuleDialog}
      {laterDialogs}

      {layout.mode === "desktop" && (
        <ContactSidebar
          conversation={!actionsAllowed || multi ? null : selected}
          accounts={overview.accounts}
          open={sidebarOpen}
          onToggle={() => {
            setSidebarOpen((o) => !o);
          }}
        />
      )}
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
