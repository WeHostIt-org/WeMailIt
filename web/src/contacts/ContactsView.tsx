import {
  useCallback,
  useEffect,
  useEffectEvent,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type MouseEvent,
  type PointerEvent,
  type ReactNode,
  type RefObject,
} from "react";
import { createPortal } from "react-dom";

import {
  ApiError,
  FieldsError,
  type AccountBooksWire,
  type AddressBookWire,
  type ContactDeleteResultWire,
  type ContactFieldsWire,
  type ContactPageWire,
  type ContactSaveWire,
  type ContactsExportTarget,
  type ContactsSyncWire,
  type ContactShow,
  type ContactSort,
  type ContactListEntryWire,
  type ContactSummaryWire,
  type ContactWire,
  type DeletedContactWire,
  type DuplicateGroupWire,
  type ListChangeWire,
  type ListSaveWire,
} from "../api/types.ts";
import {
  addedText,
  anyLeftOut,
  lookupFailure,
  type MergeCounts,
  recipientsOf,
} from "../compose/listRecipients.ts";
import { isTauri } from "../engine.ts";
import { useBackStep } from "../layout/hooks.ts";
import { forgetSenderFacts } from "../mail/senderFacts.ts";
import type { DrawerButton } from "../shell/TopBar.tsx";
import { Icon } from "../ui/Icon.tsx";
import { Sheet } from "../ui/Sheet.tsx";
import { ContactCard, ContactPicture, type Recipient } from "./ContactCard.tsx";
import { ConflictDialog, DeleteDialog, DiscardDialog, type DeleteItem } from "./ContactDialogs.tsx";
import {
  appliedText,
  blankFields,
  diffRows,
  fieldsOfDraft,
  nameOfFields,
  serverProblems,
  type DiffRow,
  type Draft,
  type Problem,
} from "./contactEdit.ts";
import { ContactEditor, type BookChoice } from "./ContactEditor.tsx";
import type { ContactPrefill, ContactsClient, ContactsDraft } from "./contactsClient.ts";
import { defaultBook, plural, syncedAt, syncProblem, triedText } from "./contactsModel.ts";
import { AddToListDialog, type ListRemoval } from "./AddToListDialog.tsx";
import { ListCard } from "./ListCard.tsx";
import {
  copyLeftOutText,
  LIST_MAX_ADD,
  LIST_UNDO_MS,
  listChangesText,
  listProblemText,
  type ListAddResult,
} from "./listEdit.ts";
import { ListEditor, type ListEditorSave, type ListEditorTrouble } from "./ListEditor.tsx";
import {
  DUPLICATES_BOOK,
  DuplicatesPage,
  MergeDialog,
  type MergeAsk,
  type MergeDone,
} from "./MergeFlow.tsx";
import {
  MERGE_MAX,
  MERGE_MIN,
  nameOf,
  reasonText,
  stepOk,
  stepText,
  undoText,
} from "./mergeModel.ts";
import { MoreMenu } from "./MoreMenu.tsx";
import "./contacts.css";

/** Contacts shown per page of the list (more with Show More). */
export const CONTACTS_PAGE = 200;
/** At most this many chosen contacts and lists start one new message (the server's limit). */
export const MAIL_MAX = 500;
const mailTooManyText = `A new message can be started from at most ${String(MAIL_MAX)} chosen contacts and lists. Choose fewer, or write to a list instead.`;
/** Opening Contacts starts a sync by itself only when the last one is older than this. */
export const SYNC_AFTER_MS = 15 * 60_000;
/** A running sync is asked about this often… */
const POLL_MS = 1000;
/** …for at most this long; then the window stops asking and says so. */
export const GIVE_UP_MS = 5 * 60_000;
const SEARCH_DELAY_MS = 250;
/** Press and hold on a phone: chooses the row. */
const HOLD_MS = 500;
/** Where the sort choice is remembered (a convenience of this browser only). */
export const SORT_KEY = "wemailit.contacts.sort";

export interface ContactsViewProps {
  client: ContactsClient;
  /** The phone layout: one screen at a time. */
  phone: boolean;
  /** The drawer's button (phone and two-pane layouts). */
  drawer?: DrawerButton | undefined;
  /** The drawer's slot for the address books (phone and two-pane layouts). */
  folderSlot?: HTMLElement | null | undefined;
  /** An address book was chosen in the drawer (it closes). */
  onBookChosen?: (() => void) | undefined;
  /** Show this contact (Open Contact from a message); `n` changes for each request. */
  show?: { contactId: string; n: number } | null | undefined;
  /** Start a new contact (Add To Contacts' Edit More Details…); `n` changes for each request. */
  create?: { prefill: ContactPrefill; n: number } | null | undefined;
  /** Search for these words (Search Contacts from the mail box); `n` changes per request. */
  searchFor?: { text: string; n: number } | null | undefined;
  /** New Message is possible (a mail account to send from). */
  canMail: boolean;
  /**
   * Adds to the New Message's To. Returns what it added and left out (already on the
   * message, the person's own address, past the recipient limit); undefined: all added.
   */
  onNewMessage: (to: Recipient[]) => MergeCounts | undefined;
  online: boolean;
  /** Shown (false: kept in the page while another module is shown). */
  visible?: boolean;
  /**
   * The person used the window lately (a pointer, keys or focus): only then does coming
   * back online start a sync, so an unattended window sends nothing in their name.
   */
  recentlyUsed?: () => boolean;
  /** Tests: how often a running sync is asked about, how long, and the search pause. */
  pollMs?: number;
  giveUpMs?: number;
  searchDelayMs?: number;
  syncAfterMs?: number;
  /** A contact being edited has unsaved changes (or null: none), for the shell's question. */
  onDraft?: ((draft: ContactsDraft | null) => void) | undefined;
  /** Changes when the shell discarded the draft (after its Discard Changes). */
  discard?: number | undefined;
}

interface AccountRow {
  accountId: string;
  email: string;
  books: AccountBooksWire["books"];
  sync: ContactsSyncWire;
}

type Load =
  | { kind: "loading" }
  | { kind: "ready"; accounts: AccountRow[] }
  | { kind: "failed"; error: ApiError | Error };

/** The editor in the card pane (a page of its own on a phone). */
type Editing =
  | {
      kind: "new";
      base: ContactFieldsWire;
      start?: ContactFieldsWire;
      bookId: string | null;
      n: number;
    }
  | { kind: "edit"; contact: ContactWire; base: ContactFieldsWire; n: number }
  /** Edit List (`list`) or New List (null), B2–B5. */
  | {
      kind: "list";
      list: ContactWire | null;
      bookId: string | null;
      start: ContactSummaryWire[];
      n: number;
    };

/** The question shown over the window. */
type Dialog =
  | { kind: "discard"; then: (() => void) | null }
  | { kind: "delete"; items: ContactSummaryWire[] }
  /** Add To List… (B6): people of one address book. */
  | { kind: "addToList"; people: ContactSummaryWire[] }
  /** Merge, or Copy Details Into (round five). */
  | { kind: "merge"; ask: MergeAsk }
  | {
      kind: "conflict";
      contactId: string;
      name: string;
      base: ContactFieldsWire;
      mine: ContactFieldsWire;
      server: ContactWire;
      /** Your change put on the server's version (the server's `merged`). */
      merged: ContactFieldsWire;
      rows: DiffRow[];
    };

/** The note at the bottom: what was just done, with Undo after a delete. */
interface Toast {
  text: string;
  /** Recently Deleted copies that Undo puts back. */
  undo: string[] | null;
  /** List changes that Undo takes back (B7); the note goes after 10 seconds. */
  listUndo: string[] | null;
  /** A merge that Undo takes back (decision 17); the note goes after 10 seconds. */
  mergeUndo?: string | null;
  n: number;
}

/** The address book value of Recently Deleted in the left pane. */
export const DELETED_BOOK = "deleted";

/** The most contacts one export asks for by id (the server's limit). */
export const EXPORT_MAX = 500;

/** A note without Undo goes after this long. */
const TOAST_MS = 6000;

/** The Personal Address Book of an account (its default writable book), or null. */
const personalBook = (books: AddressBookWire[]): AddressBookWire | null => defaultBook(books);

/** Downloads `text` as a file (web; the desktop app saves with its own dialog). */
function download(fileName: string, text: string): boolean {
  try {
    const url = URL.createObjectURL(new Blob([text], { type: "text/vcard;charset=utf-8" }));
    const a = document.createElement("a");
    a.href = url;
    a.download = fileName;
    a.rel = "noopener";
    document.body.append(a);
    a.click();
    a.remove();
    window.setTimeout(() => {
      URL.revokeObjectURL(url);
    }, 1000);
    return true;
  } catch {
    return false;
  }
}

/** A page of the list with the search it answers (Show More continues only that one). */
interface Listed {
  key: string;
  q: string;
  book: string;
  show: ContactShow;
  sort: ContactSort;
  page: ContactPageWire;
}

/** What survives the window being closed and opened again (Settings and back). */
interface Remembered {
  book: string;
  show: ContactShow;
  text: string;
  openId: string | null;
  shownN: number;
  createdN: number;
  scrollTop: number;
}

const remembered = new WeakMap<ContactsClient, Remembered>();

/** What the window of `client` keeps between openings (one object per client). */
function rememberedOf(client: ContactsClient): Remembered {
  let m = remembered.get(client);
  if (!m) {
    m = { book: "all", show: "all", text: "", openId: null, shownN: 0, createdN: 0, scrollTop: 0 };
    remembered.set(client, m);
  }
  return m;
}

const errorOf = (e: unknown): ApiError | Error => (e instanceof Error ? e : new Error(String(e)));

function storedSort(): ContactSort {
  try {
    return localStorage.getItem(SORT_KEY) === "last_name" ? "last_name" : "first_name";
  } catch {
    return "first_name";
  }
}

function storeSort(sort: ContactSort) {
  try {
    localStorage.setItem(SORT_KEY, sort);
  } catch {
    // Private windows and blocked storage: the sort is simply not remembered.
  }
}

/** When the account's contacts were last brought up to date (Unix seconds), or null. */
function lastSyncOf(a: AccountRow): number | null {
  const times = [a.sync.lastSyncedAt ?? 0, ...a.books.map((b) => b.lastSyncedAt ?? 0)];
  const at = Math.max(...times);
  return at > 0 ? at : null;
}

/** The last time anything was tried for the account (a failed sync counts too). */
function lastTryOf(a: AccountRow): number | null {
  const at = Math.max(lastSyncOf(a) ?? 0, a.sync.finishedAt ?? 0);
  return at > 0 ? at : null;
}

/** The name a row shows, and its second line without repeating it. */
function rowText(c: ContactSummaryWire): { name: string; sub: string } {
  const name = c.listedName || c.name || c.email || c.company || "No Name";
  // A list's second line is how many members it has (view 4).
  if (c.list) return { name, sub: plural(c.members, "Member", "Members") };
  const company = c.company.trim();
  const showCompany = company !== "" && company !== name.trim() && company !== c.name.trim();
  const sub = [c.email && c.email !== name ? c.email : "", showCompany ? company : ""]
    .filter(Boolean)
    .join(" · ");
  return { name, sub };
}

/**
 * The Contacts window, round one (design/mockups/contacts.html, views 1, 6 and 7): the
 * address books of every account, read-only. Contacts sync together with mail's
 * background sync; opening the window only reads where that stands and starts a sync by
 * itself when the contacts were never synced or not for `syncAfterMs` (one account after
 * another). Sync is the manual way. All text comes from the mail server and is shown as
 * text only.
 */
export function ContactsView({
  client,
  phone,
  drawer,
  folderSlot,
  onBookChosen,
  show,
  create,
  searchFor,
  canMail,
  onNewMessage,
  online,
  visible = true,
  recentlyUsed,
  pollMs = POLL_MS,
  giveUpMs = GIVE_UP_MS,
  searchDelayMs = SEARCH_DELAY_MS,
  syncAfterMs = SYNC_AFTER_MS,
  onDraft,
  discard = 0,
}: ContactsViewProps) {
  const memory = rememberedOf(client);
  const [load, setLoad] = useState<Load>({ kind: "loading" });
  const [syncs, setSyncs] = useState<Record<string, ContactsSyncWire>>({});
  const [syncError, setSyncError] = useState<string | null>(null);
  const [syncBusy, setSyncBusy] = useState(false);
  const [book, setBook] = useState<string>(memory.book);
  const [text, setText] = useState(memory.text);
  const [q, setQ] = useState(memory.text);
  // Search Contacts from the mail search box (design/mockups/search.html D6): the same
  // words in this window's own search, once per request.
  const [searchedN, setSearchedN] = useState(searchFor?.n ?? 0);
  if (searchFor && searchFor.n !== searchedN) {
    setSearchedN(searchFor.n);
    setText(searchFor.text);
    setQ(searchFor.text);
  }
  const [sort, setSortState] = useState<ContactSort>(storedSort);
  // Round three: people and lists, people only, or lists only.
  const [showKind, setShowKind] = useState<ContactShow>(memory.show);
  // New Message To List (or to chosen rows with lists) is asking for the members.
  const [mailBusy, setMailBusy] = useState(false);
  const [listRev, setListRev] = useState(0);
  const [listed, setListed] = useState<Listed | null>(null);
  const [listError, setListError] = useState<string | null>(null);
  const [moreBusy, setMoreBusy] = useState<string | null>(null);
  // Chosen rows (several: the card pane says how many), the contact shown, the row with
  // the list's Tab stop, and where Shift+click and Shift+arrows start.
  const [sel, setSel] = useState<ContactSummaryWire[]>([]);
  const [openId, setOpenId] = useState<string | null>(memory.openId);
  const [focusId, setFocusId] = useState<string | null>(memory.openId);
  const anchor = useRef<string | null>(null);
  // Phone: the card is shown as a page of its own.
  const [phoneCard, setPhoneCard] = useState(false);
  const [contact, setContact] = useState<ContactWire | null>(null);
  const [contactError, setContactError] = useState<{ id: string; message: string } | null>(null);
  const [live, setLive] = useState("");
  const [booksSheet, setBooksSheet] = useState(false);
  // A row to focus after the next render (keys, Back on a phone).
  const [focusAsk, setFocusAsk] = useState<{ id: string; n: number } | null>(null);
  const alive = useRef(true);
  const timers = useRef(new Set<number>());
  const searchRef = useRef<HTMLInputElement>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const restoreScroll = useRef(memory.scrollTop > 0);
  const listHeadingId = useId();
  const syncing = useRef(false);
  // Round two: the editor in the card pane, the questions, the note at the bottom, and
  // Recently Deleted.
  const [editing, setEditing] = useState<Editing | null>(null);
  const dirtyRef = useRef(false);
  const [dirty, setDirtyState] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saveProblems, setSaveProblems] = useState<Problem[] | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [toast, setToast] = useState<Toast | null>(null);
  const [deleted, setDeleted] = useState<DeletedContactWire[] | null>(null);
  const [deletedError, setDeletedError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [copyBusy, setCopyBusy] = useState(false);
  // Lists (B1–B7): why the list editor's last save did not go through, what it sent, the
  // newer version a conflict found, Add To List's error, and the shown person's lists.
  const [listTrouble, setListTrouble] = useState<ListEditorTrouble | null>(null);
  /** People the list editor saved as new contacts (named by Discard Your Changes?). */
  const [madeContacts, setMadeContacts] = useState<string[]>([]);
  const listLast = useRef<ListEditorSave | null>(null);
  const listNewer = useRef<ContactWire | null>(null);
  const [addError, setAddError] = useState<string | null>(null);
  const [cardLists, setCardLists] = useState<{
    id: string;
    entries: ContactListEntryWire[] | null;
    error: string | null;
  } | null>(null);

  useEffect(() => {
    alive.current = true;
    const pending = timers.current;
    return () => {
      alive.current = false;
      for (const t of pending) window.clearTimeout(t);
      pending.clear();
    };
  }, []);

  /** Resolves after `ms` (never, once the window is closed). */
  const pause = useCallback(
    (ms: number) =>
      new Promise<void>((resolve) => {
        const t = window.setTimeout(() => {
          timers.current.delete(t);
          if (alive.current) resolve();
        }, ms);
        timers.current.add(t);
      }),
    [],
  );

  // ---------------------------------------------------------------- books and sync

  // Accounts whose sync this window is following now (their state is not taken from a
  // reload of the books meanwhile).
  const following = useRef(new Set<string>());

  const loadBooks = useCallback(
    async (byItself: boolean): Promise<AccountRow[] | null> => {
      try {
        const [view, accounts] = await Promise.all([
          client.addressBooks(byItself ? { byItself: true } : undefined),
          client.accounts(byItself ? { byItself: true } : undefined).catch(() => []),
        ]);
        if (!alive.current) return null;
        const rows = view.accounts.map((a) => ({
          accountId: a.accountId,
          email: accounts.find((m) => m.id === a.accountId)?.email ?? "",
          books: a.books,
          sync: a.sync,
        }));
        setLoad({ kind: "ready", accounts: rows });
        setSyncs((s) => {
          const next = { ...s };
          for (const a of view.accounts)
            if (!following.current.has(a.accountId)) next[a.accountId] = a.sync;
          return next;
        });
        return rows;
      } catch (e) {
        if (alive.current) setLoad({ kind: "failed", error: errorOf(e) });
        return null;
      }
    },
    [client],
  );

  const reloadAll = useCallback(() => {
    // New saved names show in the message list at once, not after the facts expire.
    forgetSenderFacts(client);
    void loadBooks(true).then(() => {
      if (alive.current) setListRev((n) => n + 1);
    });
  }, [client, loadBooks]);

  /**
   * Follows the sync of one account until it ends: started now (`start`), or one that
   * already runs (background sync). Gives up after `giveUpMs` and says so.
   */
  const followSync = useCallback(
    async (a: AccountRow, start: boolean) => {
      following.current.add(a.accountId);
      try {
        let sync = start
          ? await client.syncContacts(a.accountId)
          : await client.contactsSyncStatus(a.accountId, { byItself: true });
        let polls = Math.max(1, Math.ceil(giveUpMs / Math.max(1, pollMs)));
        let seen = sync.contacts;
        for (;;) {
          if (!alive.current) return;
          const now = sync;
          setSyncs((s) => ({ ...s, [a.accountId]: now }));
          if (now.state !== "running") break;
          if (polls <= 0) {
            setSyncError(
              `The contacts sync of ${a.email || "an account"} is taking a long time, so WeMailIt stopped waiting for it. The contacts here are as of the last sync; press Send And Receive to ask again.`,
            );
            setSyncs((s) => ({ ...s, [a.accountId]: { ...now, state: "idle", running: false } }));
            return;
          }
          polls -= 1;
          await pause(pollMs);
          sync = await client.contactsSyncStatus(a.accountId, { byItself: true });
          // The first sync: contacts show as they arrive.
          if (sync.contacts !== seen) {
            seen = sync.contacts;
            void loadBooks(true).then(() => {
              if (alive.current) setListRev((n) => n + 1);
            });
          }
        }
        reloadAll();
      } catch (e) {
        if (!alive.current) return;
        setSyncError(errorOf(e).message);
        setSyncs((s) => {
          const was = s[a.accountId];
          return was?.state === "running"
            ? { ...s, [a.accountId]: { ...was, state: "idle", running: false } }
            : s;
        });
      } finally {
        following.current.delete(a.accountId);
      }
    },
    [client, pause, pollMs, giveUpMs, loadBooks, reloadAll],
  );

  /**
   * Syncs accounts one after another: every one (`force`, the Sync button), or only
   * those never synced or not tried for `syncAfterMs`. A sync that already runs (with
   * mail's background sync) is followed, not started again.
   */
  const syncAccounts = useCallback(
    async (rows: AccountRow[], force: boolean) => {
      if (syncing.current) return;
      syncing.current = true;
      setSyncBusy(true);
      if (force) setSyncError(null);
      try {
        const nowSec = Date.now() / 1000;
        for (const a of rows) {
          if (!alive.current) return;
          const tried = lastTryOf(a);
          const due = tried === null || nowSec - tried > syncAfterMs / 1000;
          if (force) await followSync(a, true);
          else if (a.sync.running || a.sync.state === "running") await followSync(a, false);
          else if (due) await followSync(a, true);
        }
      } finally {
        syncing.current = false;
        if (alive.current) setSyncBusy(false);
      }
    },
    [followSync, syncAfterMs],
  );

  // Opening the window (and showing it again): the books as stored, then a sync only
  // where one is due. Offline: when the connection is back.
  const waitingOnline = useRef(false);
  const onShown = useEffectEvent((rows: AccountRow[] | null) => {
    if (!rows) return;
    if (!online) {
      waitingOnline.current = true;
      return;
    }
    void syncAccounts(rows, false);
  });
  useEffect(() => {
    if (!visible) return;
    // Right after this render (an effect only starts the reads).
    const t = window.setTimeout(() => {
      void loadBooks(false).then((rows) => {
        onShown(rows);
      });
    }, 0);
    return () => {
      window.clearTimeout(t);
    };
  }, [visible, loadBooks]);

  // Back online: a sync that waited starts, only when the window is shown and the person
  // used it lately; otherwise only the stored books are read again (by itself).
  const onBackOnline = useEffectEvent(() => {
    const used = recentlyUsed ? recentlyUsed() : true;
    const waited = waitingOnline.current;
    void loadBooks(!(visible && used)).then((rows) => {
      if (!rows || !visible || !used) return;
      waitingOnline.current = false;
      if (waited || load.kind !== "ready") void syncAccounts(rows, false);
    });
  });
  const wasOnline = useRef(online);
  useEffect(() => {
    const was = wasOnline.current;
    wasOnline.current = online;
    if (online && !was) onBackOnline();
  }, [online]);

  const accounts = useMemo(() => (load.kind === "ready" ? load.accounts : []), [load]);
  const running = syncBusy || accounts.some((a) => syncs[a.accountId]?.state === "running");
  const syncNow = () => {
    if (load.kind === "ready") void syncAccounts(load.accounts, true);
    else
      void loadBooks(false).then((rows) => {
        if (rows && online) void syncAccounts(rows, true);
      });
  };

  // ---------------------------------------------------------------- the list

  useEffect(() => {
    if (text.trim() === q.trim()) return;
    const t = window.setTimeout(() => {
      setQ(text);
    }, searchDelayMs);
    return () => {
      window.clearTimeout(t);
    };
  }, [text, q, searchDelayMs]);

  const anyBooks = accounts.some((a) => a.books.length > 0);
  const listKey = `${q.trim()}\n${book}\n${showKind}\n${sort}\n${String(listRev)}`;
  useEffect(() => {
    if (!anyBooks || book === DELETED_BOOK || book === DUPLICATES_BOOK) return;
    let live = true;
    const query = { q: q.trim(), book, show: showKind, sort };
    client
      .queryContacts({
        ...(query.q === "" ? {} : { q: query.q }),
        ...(query.book === "all" ? {} : { bookId: query.book }),
        ...(query.show === "all" ? {} : { show: query.show }),
        sort: query.sort,
        offset: 0,
        limit: CONTACTS_PAGE,
      })
      .then(
        (p) => {
          if (!live) return;
          setListed({ key: listKey, ...query, page: p });
          setListError(null);
        },
        (e: unknown) => {
          if (live) setListError(errorOf(e).message);
        },
      );
    return () => {
      live = false;
    };
  }, [client, q, book, showKind, sort, listKey, anyBooks]);

  // Recently Deleted (its count in the left pane, its list when chosen).
  useEffect(() => {
    if (!anyBooks || !visible) return;
    let live = true;
    client.deletedContacts({ byItself: true }).then(
      (items) => {
        if (!live) return;
        setDeleted(items);
        setDeletedError(null);
      },
      (e: unknown) => {
        if (live) setDeletedError(errorOf(e).message);
      },
    );
    return () => {
      live = false;
    };
  }, [client, anyBooks, visible, listRev]);

  // The list the window opened with goes back to where it was scrolled.
  useLayoutEffect(() => {
    if (!listed || !restoreScroll.current || !scrollRef.current) return;
    restoreScroll.current = false;
    scrollRef.current.scrollTop = rememberedOf(client).scrollTop;
  }, [listed, client]);

  const showMore = () => {
    const from = listed;
    if (!from || moreBusy === from.key) return;
    const offset = from.page.items.length;
    setMoreBusy(from.key);
    client
      .queryContacts({
        ...(from.q === "" ? {} : { q: from.q }),
        ...(from.book === "all" ? {} : { bookId: from.book }),
        ...(from.show === "all" ? {} : { show: from.show }),
        sort: from.sort,
        offset,
        limit: CONTACTS_PAGE,
      })
      .then(
        (more) => {
          if (!alive.current) return;
          // Only onto the list it was asked for, and only where that list ended.
          setListed((l) =>
            l?.key === from.key && l.page.items.length === offset
              ? { ...l, page: { ...more, items: [...l.page.items, ...more.items], offset: 0 } }
              : l,
          );
        },
        (e: unknown) => {
          if (alive.current) setListError(errorOf(e).message);
        },
      )
      .finally(() => {
        if (alive.current) setMoreBusy((k) => (k === from.key ? null : k));
      });
  };

  const items = useMemo(() => listed?.page.items ?? [], [listed]);
  const setSort = (next: ContactSort) => {
    setSortState(next);
    storeSort(next);
  };

  // ---------------------------------------------------------------- one contact

  // Open Contact from a message: shown once per request (also when the window opens
  // with it).
  const [shownN, setShownN] = useState(memory.shownN);
  if (show && show.n !== shownN) {
    setShownN(show.n);
    const open = () => {
      setEditing(null);
      setOpenId(show.contactId);
      setFocusId(show.contactId);
      setSel([]);
      if (phone) setPhoneCard(true);
    };
    if (editing && dirty) setDialog({ kind: "discard", then: open });
    else open();
  }
  // New contact from a message (Add To Contacts' Edit More Details…).
  const [createdN, setCreatedN] = useState(memory.createdN);
  if (create && create.n !== createdN) {
    setCreatedN(create.n);
    const p = create.prefill;
    const start: ContactFieldsWire = {
      ...blankFields(),
      given: p.given,
      family: p.family,
      emails: p.email ? [{ label: { kind: "other" }, value: p.email }] : [],
    };
    const open = () => {
      setEditing({ kind: "new", base: blankFields(), start, bookId: p.bookId, n: create.n });
      setSaveProblems(null);
      setSaveError(null);
    };
    if (editing && dirty) setDialog({ kind: "discard", then: open });
    else open();
  }

  // Kept for the next time the window opens (it closes for Settings).
  useEffect(() => {
    const m = rememberedOf(client);
    m.book = book;
    m.show = showKind;
    m.text = text;
    // (A contact not kept here, "", cannot be shown again after the window closes.)
    m.openId = openId === "" ? null : openId;
    m.shownN = shownN;
    m.createdN = createdN;
  });

  useEffect(() => {
    // "": a contact saved on the mail server but not kept here (no id until the next sync).
    if (openId === null || openId === "") return;
    let live = true;
    client.contact(openId).then(
      (c) => {
        if (live) setContact(c);
      },
      (e: unknown) => {
        if (live) setContactError({ id: openId, message: errorOf(e).message });
      },
    );
    return () => {
      live = false;
    };
  }, [client, openId, listRev]);

  // The Lists section of a person's card: the lists of the book they are in (B6).
  const personId =
    contact && !contact.summary.list && contact.summary.id !== "" ? contact.summary.id : null;
  useEffect(() => {
    if (personId === null) return;
    let live = true;
    client.contactLists(personId, { byItself: true }).then(
      (entries) => {
        if (live) setCardLists({ id: personId, entries, error: null });
      },
      (e: unknown) => {
        if (live) setCardLists({ id: personId, entries: [], error: errorOf(e).message });
      },
    );
    return () => {
      live = false;
    };
  }, [client, personId, listRev]);

  // The "Possible Duplicate" line on a person's card (decision 10): the shown person's groups,
  // read from the stored copy by itself with a cheap per-contact lookup (never the whole
  // account's comparison, review M6), once per person and change.
  const dupAccount = personId !== null && contact ? contact.summary.accountId : null;
  const dupKey = `${dupAccount ?? ""}\n${personId ?? ""}\n${String(listRev)}`;
  const [dupGroups, setDupGroups] = useState<{ key: string; groups: DuplicateGroupWire[] } | null>(
    null,
  );
  useEffect(() => {
    if (dupAccount === null || personId === null || !visible) return;
    let live = true;
    client.contactDuplicates(dupAccount, false, { byItself: true }, personId).then(
      (view) => {
        if (live) setDupGroups({ key: dupKey, groups: view.groups });
      },
      () => {
        // Only a hint: nothing is said when it cannot be read.
        if (live) setDupGroups({ key: dupKey, groups: [] });
      },
    );
    return () => {
      live = false;
    };
  }, [client, dupAccount, dupKey, personId, visible]);
  const dupGroupOf = (id: string): DuplicateGroupWire | null =>
    dupGroups?.key === dupKey
      ? (dupGroups.groups.find((g) => g.contacts.some((c) => c.contact.id === id)) ?? null)
      : null;

  const closePhoneCard = () => {
    setPhoneCard(false);
    if (openId !== null) setFocusAsk((f) => ({ id: openId, n: (f?.n ?? 0) + 1 }));
  };
  useBackStep(visible && phone && phoneCard, closePhoneCard);

  // A row asked to have the focus gets it (and is scrolled into view).
  useLayoutEffect(() => {
    if (!focusAsk) return;
    const row = scrollRef.current?.querySelector<HTMLElement>(
      `[data-contact-id="${CSS.escape(focusAsk.id)}"]`,
    );
    row?.focus();
    // (Not every environment has it: the tests' document does not.)
    (row as { scrollIntoView?: (o: ScrollIntoViewOptions) => void } | null)?.scrollIntoView?.({
      block: "nearest",
    });
  }, [focusAsk]);

  // "Copied" is said again each time (a live region repeats only changed text).
  const copy = useCallback((value: string, what: string) => {
    const say = (s: string) => {
      setLive((was) => (was === s ? `${s}\u00a0` : s));
    };
    try {
      if (!("clipboard" in navigator)) {
        say(`Cannot copy here. Select the ${what.toLowerCase()} instead.`);
        return;
      }
      navigator.clipboard.writeText(value).then(
        () => {
          say(`${what} copied.`);
        },
        () => {
          say(`Cannot copy here. Select the ${what.toLowerCase()} instead.`);
        },
      );
    } catch {
      say(`Cannot copy here. Select the ${what.toLowerCase()} instead.`);
    }
  }, []);

  // ---------------------------------------------------------------- choosing rows

  const choosing = sel.length > 1;
  const indexOf = (id: string | null) => (id === null ? -1 : items.findIndex((c) => c.id === id));
  const focusRow = (id: string) => {
    setFocusId(id);
    setFocusAsk((f) => ({ id, n: (f?.n ?? 0) + 1 }));
  };
  /** Shows one contact (the card follows the focus). */
  const openOne = (c: ContactSummaryWire, focus: boolean) => {
    guard(() => {
      setSel([c]);
      setOpenId(c.id);
      anchor.current = c.id;
      if (focus) focusRow(c.id);
      else setFocusId(c.id);
    });
  };
  const toggle = (c: ContactSummaryWire) => {
    const base = sel.length > 0 ? sel : items.filter((x) => x.id === openId);
    const next = base.some((x) => x.id === c.id) ? base.filter((x) => x.id !== c.id) : [...base, c];
    setSel(next);
    anchor.current = c.id;
    setFocusId(c.id);
    if (next.length === 1 && next[0]) setOpenId(next[0].id);
  };
  const range = (c: ContactSummaryWire) => {
    const from = Math.max(0, indexOf(anchor.current ?? openId ?? c.id));
    const to = indexOf(c.id);
    if (to < 0) return;
    const next = items.slice(Math.min(from, to), Math.max(from, to) + 1);
    setSel(next);
    if (next.length === 1 && next[0]) setOpenId(next[0].id);
    focusRow(c.id);
  };
  const endChoosing = () => {
    const keep = items.find((c) => c.id === focusId) ?? items.find((c) => c.id === openId);
    if (keep) openOne(keep, true);
    else setSel([]);
  };

  const rowClick = (e: MouseEvent, c: ContactSummaryWire) => {
    const onBox = e.target instanceof Element && e.target.closest(".c-check") !== null;
    if (onBox || e.ctrlKey || e.metaKey || (phone && choosing)) toggle(c);
    else if (e.shiftKey) range(c);
    else {
      openOne(c, false);
      if (phone) setPhoneCard(true);
    }
  };

  const rowKey = (e: KeyboardEvent, c: ContactSummaryWire) => {
    const ctrl = e.ctrlKey || e.metaKey;
    const i = indexOf(c.id);
    const key = e.key;
    if (key === "ArrowDown" || key === "ArrowUp" || key === "Home" || key === "End") {
      e.preventDefault();
      const j =
        key === "Home"
          ? 0
          : key === "End"
            ? items.length - 1
            : Math.max(0, Math.min(items.length - 1, i + (key === "ArrowDown" ? 1 : -1)));
      const to = items[j];
      if (!to) return;
      if (e.shiftKey) range(to);
      else if (choosing) focusRow(to.id);
      else openOne(to, true);
      return;
    }
    if ((key === " " || key.toLowerCase() === "x") && !ctrl && !e.altKey) {
      e.preventDefault();
      toggle(c);
      return;
    }
    if (ctrl && key.toLowerCase() === "a") {
      e.preventDefault();
      setSel(items);
      setLive(`${plural(items.length, "contact", "contacts")} chosen.`);
      return;
    }
    if (key === "Escape" && choosing) {
      e.preventDefault();
      e.stopPropagation();
      endChoosing();
      return;
    }
    if (key === "Delete" && !ctrl && !e.altKey) {
      e.preventDefault();
      const list = choosing ? sel : [c];
      // A list too: the question names it and says its members stay (B4).
      if (!blocked && list.every((x) => !x.readOnly)) askDelete(list);
      return;
    }
    if (key === "Enter" && !phone && !choosing && contact?.summary.id === c.id) {
      e.preventDefault();
      if (contact.editable && !c.readOnly) {
        if (c.list) openEditList();
        else openEdit();
      }
      return;
    }
    if (key === "Enter" && phone) {
      e.preventDefault();
      openOne(c, false);
      setPhoneCard(true);
    }
  };

  /**
   * A new message to contacts and lists: lists become their members (asked of the server,
   * looked up in each list's own address book), each address once. What was left out is
   * said in the note at the bottom and to screen readers.
   */
  const mailTo = async (chosen: ContactSummaryWire[], label: string) => {
    // Stopped here, before any request: the server takes at most this many.
    if (chosen.length > MAIL_MAX) {
      say(mailTooManyText);
      return;
    }
    let to: Recipient[];
    let server = { withoutAddress: 0, notFound: 0, nested: 0, more: 0, truncated: false };
    if (!chosen.some((c) => c.list)) {
      to = chosen
        .filter((c) => c.email)
        .map((c) => ({ ...(c.name ? { name: c.name } : {}), address: c.email ?? "" }));
      if (to.length === 0) return;
      server = { ...server, withoutAddress: chosen.length - to.length };
    } else {
      if (mailBusy) return;
      setMailBusy(true);
      try {
        const r = await client.contactRecipients(chosen.map((c) => c.id));
        if (!alive.current) return;
        if (r.recipients.length === 0) {
          say(`${label}: no member has an email address, so there is no one to write to.`);
          return;
        }
        to = recipientsOf(r);
        server = r;
      } catch (e) {
        if (alive.current) say(`${label} could not be written to: ${lookupFailure(e)}`);
        return;
      } finally {
        if (alive.current) setMailBusy(false);
      }
    }
    // The New Message's own rules: not twice, never the person's own address, the limit.
    const merged = onNewMessage(to) ?? { added: to.length, present: 0, mine: 0, overLimit: 0 };
    const left = {
      ...merged,
      withoutAddress: server.withoutAddress,
      notFound: server.notFound,
      nested: server.nested,
      more: server.more,
      truncated: server.truncated,
    };
    const text = addedText(label, merged.added, left);
    setLive(text);
    if (anyLeftOut(left)) say(text);
  };
  const mailChosen = () => {
    void mailTo(sel, plural(sel.length, "chosen contact", "chosen contacts"));
  };

  // ---------------------------------------------------------------- round two: changes

  const editN = useRef(0);
  const toastN = useRef(0);
  const blocked = online ? null : "Needs A Connection";
  /** The address books a new contact may be saved in (your own), by account. */
  const choices: BookChoice[] = useMemo(
    () =>
      accounts
        .map((a) => ({
          accountId: a.accountId,
          email: a.email,
          books: a.books.filter((b) => !b.readOnly),
        }))
        .filter((c) => c.books.length > 0),
    [accounts],
  );
  const bookOf = useCallback(
    (bookId: string) => {
      for (const a of accounts) {
        const b = a.books.find((x) => x.id === bookId);
        if (b) return { book: b, account: a };
      }
      return null;
    },
    [accounts],
  );
  const newBlocked = blocked ?? (choices.length === 0 ? "No Address Book To Save In" : null);

  const [toastHeld, setToastHeld] = useState({ pointer: false, focus: false });
  const say = (text: string, undo: string[] | null = null, listUndo: string[] | null = null) => {
    toastN.current += 1;
    setToastHeld({ pointer: false, focus: false });
    setToast({
      text,
      undo,
      listUndo: listUndo && listUndo.length > 0 ? listUndo : null,
      n: toastN.current,
    });
  };

  const setDirty = useCallback((d: boolean) => {
    dirtyRef.current = d;
    setDirtyState(d);
  }, []);

  const closeEditor = () => {
    setEditing(null);
    setDirty(false);
    setSaveProblems(null);
    setSaveError(null);
    setListTrouble(null);
  };

  /** Runs `fn` once the editor is out of the way: asks first when it has changes. */
  const guard = (fn: () => void) => {
    if (editing && dirtyRef.current) {
      setDialog({ kind: "discard", then: fn });
      return;
    }
    if (editing) closeEditor();
    fn();
  };

  const openNew = () => {
    if (newBlocked) return;
    guard(() => {
      editN.current += 1;
      const inBook = choices.some((c) => c.books.some((b) => b.id === book));
      const first = choices[0];
      setEditing({
        kind: "new",
        base: blankFields(),
        // One empty email and phone row to start with (empty rows are not saved).
        start: {
          ...blankFields(),
          emails: [{ label: { kind: "work" }, value: "" }],
          phones: [{ label: { kind: "mobile" }, value: "" }],
        },
        bookId: inBook ? book : first ? (personalBook(first.books)?.id ?? null) : null,
        n: editN.current,
      });
    });
  };

  const openEdit = () => {
    if (blocked || !contact?.fields || !contact.editable) return;
    const c = contact;
    // `base` is the server's own reading of the stored card, sent back unchanged.
    const base = contact.fields;
    guard(() => {
      editN.current += 1;
      setEditing({ kind: "edit", contact: c, base, n: editN.current });
    });
  };

  // ---------------------------------------------------------------- lists (B1–B7)

  /** New List (with `start`: New List With These…, all of one book). */
  const openNewList = (start: ContactSummaryWire[] = []) => {
    if (newBlocked) return;
    guard(() => {
      editN.current += 1;
      setDialog(null);
      const inBook = choices.some((c) => c.books.some((b) => b.id === book));
      const first = choices[0];
      setEditing({
        kind: "list",
        list: null,
        bookId:
          start[0]?.bookId ??
          (inBook ? book : first ? (personalBook(first.books)?.id ?? null) : null),
        start,
        n: editN.current,
      });
    });
  };

  const openEditList = () => {
    if (blocked || !contact?.summary.list || !contact.editable) return;
    const c = contact;
    guard(() => {
      editN.current += 1;
      setEditing({ kind: "list", list: c, bookId: c.summary.bookId, start: [], n: editN.current });
    });
  };

  /** Save List: a new list, or the change as a diff (names by key, B2). */
  const saveList = async (save: ListEditorSave, revision?: string) => {
    const ed = editing;
    if (ed?.kind !== "list" || saving) return;
    listLast.current = save;
    const isNew = ed.list === null;
    if (!isNew && !save.nameChanged && save.add.length === 0 && save.remove.length === 0) {
      closeEditor();
      return;
    }
    setSaving(true);
    setListTrouble(null);
    try {
      let r: ListSaveWire;
      if (ed.list === null) {
        r = await client.createList(save.bookId, save.name, save.add);
      } else {
        const change: ListChangeWire = {
          revision: revision ?? ed.list.revision ?? null,
          ...(save.nameChanged ? { name: save.name } : {}),
          ...(save.add.length > 0 ? { add: save.add } : {}),
          ...(save.remove.length > 0 ? { remove: save.remove } : {}),
        };
        r = await client.updateList(ed.list.summary.id, change);
      }
      if (!alive.current) return;
      if (r.outcome === "saved") {
        listNewer.current = null;
        const where = r.contact.bookName || bookOf(save.bookId)?.book.name || "its address book";
        const text = isNew
          ? `List “${save.name}” saved to ${where} on the mail server.`
          : `List “${save.name}” saved.`;
        showSaved(r.contact, text, r.kept, r.undoId ? [r.undoId] : null);
      } else if (r.outcome === "changed") {
        listNewer.current = r.contact;
        setListTrouble({ kind: "changed", newer: r.contact });
      } else {
        setListTrouble({
          kind: "error",
          message: isNew
            ? "This address book is no longer on the mail server. Nothing was saved."
            : "This list is no longer on the mail server (deleted in SOGo or on a phone). Nothing was saved.",
        });
      }
    } catch (e) {
      if (!alive.current) return;
      if (e instanceof FieldsError)
        setListTrouble({
          kind: "error",
          message: e.message,
          problems: e.fields.map((p) => listProblemText(p.field, p.message)),
        });
      else setListTrouble({ kind: "error", message: errorOf(e).message });
    } finally {
      if (alive.current) setSaving(false);
    }
  };

  /** "This List Changed On The Server": the same change, against the newer version. */
  const applyNewerList = () => {
    const newer = listNewer.current;
    const last = listLast.current;
    if (!last) return;
    if (!newer?.revision) {
      setListTrouble({
        kind: "error",
        message:
          "WeMailIt could not read the new version of this list. Nothing was saved. Sync contacts, then try again.",
      });
      return;
    }
    void saveList(last, newer.revision);
  };

  const discardMyList = () => {
    const newer = listNewer.current;
    closeEditor();
    listNewer.current = null;
    if (newer) {
      setContact(newer);
      setOpenId(newer.summary.id);
      if (phone) setPhoneCard(true);
    }
    say("Your changes were discarded. This is the version on the server now.");
    setListRev((n) => n + 1);
  };

  /** Undo of list changes (B7), within 10 seconds of the note. */
  const undoListChanges = async (ids: string[]) => {
    if (blocked || ids.length === 0 || busy) return;
    setBusy(true);
    try {
      let undone = 0;
      let changed = 0;
      let gone = 0;
      let last: ContactWire | null = null;
      for (const id of ids) {
        const r = await client.undoListChange(id);
        if (r.outcome === "saved") {
          undone += 1;
          last = r.contact;
        } else if (r.outcome === "changed") changed += 1;
        else gone += 1;
      }
      if (!alive.current) return;
      const parts: string[] = [];
      if (undone > 0) parts.push(undone === ids.length ? "Undone." : `${String(undone)} undone.`);
      if (changed > 0)
        parts.push(
          changed === 1
            ? "This list changed since; Undo is no longer possible."
            : `${plural(changed, "list", "lists")} changed since; Undo is no longer possible for them.`,
        );
      if (gone > 0)
        parts.push(
          `${plural(gone, "change", "changes")} could not be undone: too late, or the list is no longer on the mail server.`,
        );
      say(parts.join(" "));
      if (last && contact?.summary.id === last.summary.id) setContact(last);
      forgetSenderFacts(client);
      void loadBooks(true).then(() => {
        if (alive.current) setListRev((n) => n + 1);
      });
    } catch (e) {
      if (alive.current) say(errorOf(e).message);
    } finally {
      if (alive.current) setBusy(false);
    }
  };

  /**
   * Add To List…: the people are added to each ticked list, and the one person taken out of
   * each list unticked (one change per list, each with Undo).
   */
  const addToLists = async (
    people: ContactSummaryWire[],
    lists: ContactSummaryWire[],
    removals: ListRemoval[] = [],
  ) => {
    if (blocked || busy || lists.length + removals.length === 0) return;
    setBusy(true);
    setAddError(null);
    const undo: string[] = [];
    const results: ListAddResult[] = [];
    const removedFrom: string[] = [];
    const failed: string[] = [];
    let firstError: string | null = null;
    const failedOn = (name: string, r: { outcome: string }) => {
      failed.push(name);
      firstError ??=
        r.outcome === "changed"
          ? "The list changed on the server meanwhile. Try again."
          : "The list is no longer on the mail server.";
    };
    try {
      for (const l of lists) {
        const name = l.name || "a list";
        try {
          const r = await client.updateList(l.id, {
            add: people.map((p) => ({ contactId: p.id })),
          });
          if (r.outcome === "saved") {
            // The server skips people who are in the list already: the count tells how many.
            const added = Math.min(
              people.length,
              Math.max(0, r.contact.summary.members - l.members),
            );
            results.push({ name, added, skipped: people.length - added });
            if (r.undoId) undo.push(r.undoId);
          } else failedOn(name, r);
        } catch (e) {
          failed.push(name);
          firstError ??= errorOf(e).message;
        }
      }
      for (const { list: l, key } of removals) {
        const name = l.name || "a list";
        try {
          const r = await client.updateList(l.id, { remove: [key] });
          if (r.outcome === "saved") {
            removedFrom.push(name);
            if (r.undoId) undo.push(r.undoId);
          } else failedOn(name, r);
        } catch (e) {
          failed.push(name);
          firstError ??= errorOf(e).message;
        }
      }
      if (!alive.current) return;
      if (results.length + removedFrom.length === 0) {
        setAddError(firstError ?? "Nothing was changed. Try again.");
        return;
      }
      setDialog(null);
      const done = listChangesText(results, removedFrom);
      const text =
        failed.length > 0 ? `${done} Not changed: ${failed.join(", ")}: ${firstError ?? ""}` : done;
      say(text, null, undo);
      setLive(text);
      void loadBooks(true).then(() => {
        if (alive.current) setListRev((n) => n + 1);
      });
    } finally {
      if (alive.current) setBusy(false);
    }
  };

  /** The card's Lists section: Remove From This List (B6), with Undo. */
  const removeFromList = async (entry: ContactListEntryWire) => {
    if (blocked || busy || entry.memberKey === null) return;
    setBusy(true);
    try {
      const r = await client.updateList(entry.list.id, { remove: [entry.memberKey] });
      if (!alive.current) return;
      const name = entry.list.name || "the list";
      if (r.outcome === "saved") say(`Removed from ${name}.`, null, r.undoId ? [r.undoId] : null);
      else if (r.outcome === "changed")
        say(`${name} changed on the server meanwhile, so nothing was removed. Try again.`);
      else say(`${name} is no longer on the mail server.`);
      void loadBooks(true).then(() => {
        if (alive.current) setListRev((n) => n + 1);
      });
    } catch (e) {
      if (alive.current) say(errorOf(e).message);
    } finally {
      if (alive.current) setBusy(false);
    }
  };

  /** Add To List… is offered for people of one writable address book, at most 500. */
  const addToListBlocked = (people: ContactSummaryWire[]): string | null => {
    if (people.length === 0 || people.some((c) => c.list)) return "Choose People Only";
    if (people.some((c) => c.readOnly)) return "Some Are In Read-Only Address Books";
    if (new Set(people.map((c) => c.bookId)).size > 1) return "Choose People Of One Address Book";
    if (people.length > LIST_MAX_ADD) return "At Most 500 At A Time";
    return blocked;
  };
  const askAddToList = (people: ContactSummaryWire[]) => {
    if (addToListBlocked(people) !== null) return;
    setAddError(null);
    setDialog({ kind: "addToList", people });
  };

  /**
   * After a save: the editor closes and the saved contact is shown. `kept: false`: saved
   * on the mail server but not kept here, so it is shown as written and not editable; the
   * list catches up at the next sync (nothing is offered that would save it twice).
   */
  const showSaved = (
    c: ContactWire,
    text: string,
    kept = true,
    listUndo: string[] | null = null,
  ) => {
    closeEditor();
    setDialog(null);
    setContact(c);
    setOpenId(c.summary.id);
    setFocusId(c.summary.id);
    setSel([]);
    anchor.current = c.summary.id;
    if (phone) setPhoneCard(true);
    say(kept ? text : `${text} It shows in the list after the next sync.`, null, listUndo);
    forgetSenderFacts(client);
    void loadBooks(true).then(() => {
      // Not kept: the stored copy is the old one (or none), so it is not read again.
      if (alive.current && kept) setListRev((n) => n + 1);
    });
  };

  const saveEditor = async (draft: Draft, bookId: string | null) => {
    const ed = editing;
    if (!ed || ed.kind === "list" || saving) return;
    const { fields, rows } = fieldsOfDraft(draft);
    setSaving(true);
    setSaveProblems(null);
    setSaveError(null);
    try {
      let r: ContactSaveWire;
      if (ed.kind === "new") {
        if (!bookId) return;
        r = await client.createContact(bookId, fields);
      } else {
        r = await client.updateContact(
          ed.contact.summary.id,
          ed.contact.revision ?? "",
          ed.base,
          fields,
        );
      }
      if (!alive.current) return;
      if (r.outcome === "saved") {
        const where = r.contact.bookName || bookOf(bookId ?? "")?.book.name || "its address book";
        showSaved(r.contact, `Saved to ${where} on the mail server.`, r.kept);
      } else if (
        r.outcome === "changed" &&
        ed.kind === "edit" &&
        r.contact?.fields &&
        r.contact.editable &&
        r.merged
      ) {
        setDialog({
          kind: "conflict",
          contactId: ed.contact.summary.id,
          name: nameOfFields(fields) || r.contact.summary.name,
          base: ed.base,
          mine: fields,
          server: r.contact,
          merged: r.merged,
          rows: diffRows(ed.base, fields, r.contact.fields),
        });
      } else if (r.outcome === "changed") {
        setSaveError(
          "This contact changed on the server, and WeMailIt could not read the new version. Nothing was saved. Sync contacts, then try again.",
        );
      } else {
        setSaveError(
          ed.kind === "new"
            ? "This address book is no longer on the mail server. Nothing was saved."
            : "This contact is no longer on the mail server (deleted in SOGo or on a phone). Nothing was saved.",
        );
      }
    } catch (e) {
      if (!alive.current) return;
      if (e instanceof FieldsError) setSaveProblems(serverProblems(e.fields, rows, draft));
      else setSaveError(errorOf(e).message);
    } finally {
      if (alive.current) setSaving(false);
    }
  };

  const applyConflict = async () => {
    const d = dialog;
    if (d?.kind !== "conflict" || busy) return;
    setBusy(true);
    try {
      // Your change put on the newer version (`merged`, as the server puts it), against
      // the newer version's own fields and revision.
      const r = await client.updateContact(
        d.contactId,
        d.server.revision ?? "",
        d.server.fields ?? d.base,
        d.merged,
      );
      if (!alive.current) return;
      if (r.outcome === "saved") showSaved(r.contact, appliedText(d.rows), r.kept);
      else if (r.outcome === "changed" && r.contact?.fields && r.contact.editable && r.merged)
        setDialog({
          ...d,
          server: r.contact,
          merged: r.merged,
          rows: diffRows(d.base, d.mine, r.contact.fields),
        });
      else {
        setDialog(null);
        setSaveError(
          r.outcome === "gone"
            ? "This contact is no longer on the mail server (deleted in SOGo or on a phone). Nothing was saved."
            : "This contact changed on the server again. Nothing was saved. Sync contacts, then try again.",
        );
      }
    } catch (e) {
      if (!alive.current) return;
      setDialog(null);
      setSaveError(errorOf(e).message);
    } finally {
      if (alive.current) setBusy(false);
    }
  };

  const discardConflict = () => {
    const d = dialog;
    if (d?.kind !== "conflict") return;
    closeEditor();
    setDialog(null);
    setContact(d.server);
    setOpenId(d.server.summary.id);
    if (phone) setPhoneCard(true);
    say("Your changes were discarded. This is the version on the server now.");
    setListRev((n) => n + 1);
  };

  const deleteItems = (list: ContactSummaryWire[]): DeleteItem[] =>
    list.map((c) => {
      const at = bookOf(c.bookId);
      return {
        name: rowText(c).name,
        bookId: c.bookId,
        bookName: at?.book.name ?? "its address book",
        accountEmail: at?.account.email ?? "",
        ...(c.list ? { list: true, members: c.members } : {}),
      };
    });

  const askDelete = (list: ContactSummaryWire[]) => {
    if (blocked || list.length === 0 || list.some((c) => c.readOnly)) return;
    setDialog({ kind: "delete", items: list.slice(0, 100) });
  };

  const doDelete = async () => {
    const d = dialog;
    if (d?.kind !== "delete" || busy) return;
    const list = d.items;
    setBusy(true);
    try {
      const results = await client.deleteContacts(list.map((c) => c.id));
      if (!alive.current) return;
      setDialog(null);
      const gone = new Set(
        results.filter((r) => r.outcome === "deleted" || r.outcome === "gone").map((r) => r.id),
      );
      // Every copy kept under Recently Deleted can be put back (also of a card that was
      // already gone, or whose delete the mail server did not confirm).
      const undo = results
        .map((r) => r.deletedId)
        .filter((x): x is string => typeof x === "string");
      if (editing?.kind === "edit" && gone.has(editing.contact.summary.id)) closeEditor();
      if (editing?.kind === "list" && editing.list && gone.has(editing.list.summary.id))
        closeEditor();
      const deletedCount = results.filter((r) => r.outcome === "deleted").length;
      const count = (o: ContactDeleteResultWire["outcome"]) =>
        results.filter((r) => r.outcome === o).length;
      const first = list[0];
      const parts: string[] = [];
      if (deletedCount > 0)
        parts.push(
          list.length === 1 && first?.list
            ? `List “${rowText(first).name}” deleted. Its members were not changed. A copy is kept in Recently Deleted for 30 days.`
            : list.length === 1 && first
              ? `${rowText(first).name} deleted from ${bookOf(first.bookId)?.book.name ?? "its address book"}. A copy is kept in Recently Deleted for 30 days.`
              : `${plural(deletedCount, "contact", "contacts")} deleted. A copy is kept in Recently Deleted for 30 days.`,
        );
      const sentences: [ContactDeleteResultWire["outcome"], (n: number) => string][] = [
        [
          "gone",
          (n) =>
            `${plural(n, "contact was", "contacts were")} already gone from the mail server (deleted in SOGo or on a phone). A copy is kept in Recently Deleted.`,
        ],
        [
          "changed",
          (n) =>
            `${plural(n, "contact was", "contacts were")} not deleted: changed on the server meanwhile. Look at ${n === 1 ? "it" : "them"} again, then delete.`,
        ],
        [
          "copy_not_kept",
          (n) =>
            `${plural(n, "contact was", "contacts were")} not deleted: WeMailIt could not keep a copy under Recently Deleted, which is full. Delete fewer at once, or wait until older copies there expire.`,
        ],
        [
          "unavailable",
          (n) =>
            `${plural(n, "contact", "contacts")} may not have been deleted: the mail server did not answer. A copy is kept in Recently Deleted; sync contacts to see where ${n === 1 ? "it stands" : "they stand"}.`,
        ],
        [
          "not_tried",
          (n) =>
            `${plural(n, "contact was", "contacts were")} not deleted: the mail server stopped answering first. Try again.`,
        ],
      ];
      for (const [outcome, sentence] of sentences) {
        const n = count(outcome);
        if (n > 0) parts.push(sentence(n));
      }
      const text = parts.join(" ");
      if (text) say(text, undo.length > 0 ? undo : null);
      // The next contact is shown in place of the deleted one.
      if (openId !== null && gone.has(openId)) {
        const at = indexOf(openId);
        const next =
          items.slice(at + 1).find((c) => !gone.has(c.id)) ??
          items
            .slice(0, Math.max(0, at))
            .reverse()
            .find((c) => !gone.has(c.id));
        if (next && !phone) openOne(next, true);
        else {
          setOpenId(null);
          setSel([]);
          setPhoneCard(false);
        }
      } else if (sel.length > 1) {
        setSel(sel.filter((c) => !gone.has(c.id)));
      }
      forgetSenderFacts(client);
      void loadBooks(true).then(() => {
        if (alive.current) setListRev((n) => n + 1);
      });
    } catch (e) {
      if (!alive.current) return;
      setDialog(null);
      say(errorOf(e).message);
    } finally {
      if (alive.current) setBusy(false);
    }
  };

  /** Undo of a delete, and Restore in Recently Deleted. */
  const restore = async (ids: string[]) => {
    if (blocked || ids.length === 0 || busy) return;
    setBusy(true);
    try {
      const results = await client.restoreContacts(ids);
      if (!alive.current) return;
      const back = results.filter((r) => r.outcome === "restored");
      const exists = results.filter((r) => r.outcome === "exists").length;
      const bookGone = results.filter((r) => r.outcome === "book_gone").length;
      const failed = results.length - back.length - exists - bookGone;
      const parts: string[] = [];
      if (back.length > 0)
        parts.push(
          back.length === 1 && results.length === 1
            ? "Restored on the mail server."
            : `${plural(back.length, "contact", "contacts")} restored on the mail server.`,
        );
      if (exists > 0)
        parts.push(
          `${plural(exists, "contact was", "contacts were")} not restored: a contact is at the same place on the mail server again. The copy stays in Recently Deleted.`,
        );
      if (bookGone > 0)
        parts.push(
          `${plural(bookGone, "contact", "contacts")} could not be restored: the address book is no longer on the mail server.`,
        );
      if (failed > 0)
        parts.push(
          `${plural(failed, "contact", "contacts")} could not be restored now. Try again.`,
        );
      say(parts.join(" "));
      const firstBack = back[0]?.contactId;
      if (back.length === 1 && firstBack && book !== DELETED_BOOK) {
        setOpenId(firstBack);
        setFocusId(firstBack);
        setSel([]);
      }
      forgetSenderFacts(client);
      void loadBooks(true).then(() => {
        if (alive.current) setListRev((n) => n + 1);
      });
    } catch (e) {
      if (alive.current) say(errorOf(e).message);
    } finally {
      if (alive.current) setBusy(false);
    }
  };

  /** A read-only card: a copy in the Personal Address Book of its account. */
  const copyTarget = (c: ContactWire): AddressBookWire | null => {
    const own = bookOf(c.summary.bookId)?.account;
    return (own ? personalBook(own.books) : null) ?? personalBook(choices[0]?.books ?? []);
  };
  const copyToMine = async (c: ContactWire) => {
    const to = copyTarget(c);
    if (!to || blocked || copyBusy) return;
    setCopyBusy(true);
    try {
      const r = await client.copyContact(c.summary.id, to.id);
      if (!alive.current) return;
      if (r.outcome === "saved")
        showSaved(
          r.contact,
          r.kept
            ? `Copied to ${r.contact.bookName || to.name}, where you can edit it.`
            : `Copied to ${r.contact.bookName || to.name} on the mail server.`,
          r.kept,
        );
      else say("The contact could not be copied: it is no longer on the mail server.");
    } catch (e) {
      if (alive.current) say(errorOf(e).message);
    } finally {
      if (alive.current) setCopyBusy(false);
    }
  };
  /** Copy List To My Contacts (B4): a new list of the members' addresses. */
  const copyListToMine = async (c: ContactWire) => {
    const to = copyTarget(c);
    if (!to || blocked || copyBusy) return;
    setCopyBusy(true);
    try {
      const r = await client.copyList(c.summary.id, to.id);
      if (!alive.current) return;
      if (r.outcome === "saved") {
        // Only members with an address are copied (as plain addresses); say who was not.
        const leftOut = copyLeftOutText(c.list);
        showSaved(
          r.contact,
          `Copied to ${r.contact.bookName || to.name}, where you can change it. The members were copied as addresses.${leftOut ? ` ${leftOut}` : ""}`,
          r.kept,
        );
      } else if (r.outcome === "changed")
        say("The list changed on the server meanwhile, so it was not copied. Try again.");
      else say("The list could not be copied: it is no longer on the mail server.");
    } catch (e) {
      if (alive.current) say(errorOf(e).message);
    } finally {
      if (alive.current) setCopyBusy(false);
    }
  };

  // ---------------------------------------------------------------- round five: merging

  /** Merge… is offered for 2 to 5 people (the server says when they cannot be merged). */
  const mergeBlocked = (people: ContactSummaryWire[]): string | null => {
    if (people.length === 0 || people.some((c) => c.list)) return "Choose People Only";
    if (people.length < MERGE_MIN || people.length > MERGE_MAX) return "Choose 2 To 5 Contacts";
    return blocked;
  };
  const askMerge = (ask: MergeAsk) => {
    if (blocked) return;
    guard(() => {
      setDialog({ kind: "merge", ask });
    });
  };
  /** After a merge: the kept contact is shown, and the note offers Undo (10 seconds). */
  const merged = (done: MergeDone) => {
    setDialog(null);
    const kept = done.contact;
    if (kept && book !== DUPLICATES_BOOK) {
      setContact(kept);
      setOpenId(kept.summary.id);
      setFocusId(kept.summary.id);
      setSel([]);
      anchor.current = kept.summary.id;
    }
    const gained =
      done.unknownAdded > 0
        ? ` It gained ${plural(done.unknownAdded, "field", "fields")} WeMailIt cannot show, kept as written.`
        : "";
    const text = done.copyOnly
      ? `Details copied into ${done.keptName}. The others were not changed.${gained}`
      : `Merged into ${done.keptName}. ${done.others.join(", ")} ${done.others.length === 1 ? "is" : "are"} under Recently Deleted.${gained}`;
    toastN.current += 1;
    setToastHeld({ pointer: false, focus: false });
    setToast({ text, undo: null, listUndo: null, mergeUndo: done.mergeId, n: toastN.current });
    forgetSenderFacts(client);
    void loadBooks(true).then(() => {
      if (alive.current) setListRev((n) => n + 1);
    });
  };
  /** Undo Merge (the note, and the kept contact under Recently Deleted). */
  const undoMergeOf = async (mergeId: string) => {
    if (blocked || busy) return;
    setBusy(true);
    try {
      const parts = await client.undoMerge(mergeId);
      if (!alive.current) return;
      say(undoText(parts));
      forgetSenderFacts(client);
      void loadBooks(true).then(() => {
        if (alive.current) setListRev((n) => n + 1);
      });
    } catch (e) {
      if (alive.current) say(errorOf(e).message);
    } finally {
      if (alive.current) setBusy(false);
    }
  };
  /** Try Again of a merge that did not finish (the kept contact under Recently Deleted, L1). */
  const finishMergeOf = async (mergeId: string) => {
    if (blocked || busy) return;
    setBusy(true);
    try {
      const r = await client.finishMerge(mergeId);
      if (!alive.current) return;
      if (r.outcome === "merged") {
        const left = r.steps.filter((s) => !stepOk(s));
        const keptName = r.contact ? nameOf(r.contact) : "";
        say(
          left.length === 0
            ? "The merge is finished."
            : `The merge is still not finished. ${left.map((s) => stepText(s, keptName)).join(" ")}`,
        );
      } else {
        say("A contact changed on the mail server meanwhile, so nothing more was done.");
      }
      forgetSenderFacts(client);
      void loadBooks(true).then(() => {
        if (alive.current) setListRev((n) => n + 1);
      });
    } catch (e) {
      if (alive.current) say(errorOf(e).message);
    } finally {
      if (alive.current) setBusy(false);
    }
  };
  /** The card's "Possible Duplicate" line and what its button opens. */
  const duplicateHint = (c: ContactWire) => {
    const group = dupGroupOf(c.summary.id);
    if (!group) return null;
    const others = group.contacts.filter((x) => x.contact.id !== c.summary.id);
    const names = others.map((x) => x.contact.name || x.contact.email || "No Name");
    // The open contact always comes first (review L10); writable ones are merged even when
    // the group also holds a read-only one, which Copy Details is only for when nothing else
    // can be merged.
    const writableOthers = others.filter((x) => !x.contact.readOnly);
    const mergeable = !c.summary.readOnly && writableOthers.length > 0;
    const ids = [
      c.summary.id,
      ...(mergeable ? writableOthers : others).map((x) => x.contact.id),
    ].slice(0, MERGE_MAX);
    const into = c.summary.readOnly ? (writableOthers[0]?.contact.id ?? null) : c.summary.id;
    if (!mergeable && into === null) return null;
    return {
      text: `Possible duplicate of ${names.slice(0, 3).join(", ")}${names.length > 3 ? ` and ${String(names.length - 3)} more` : ""} (${reasonText(group).toLowerCase()}).`,
      action: mergeable ? "Merge…" : "Copy Details…",
      onAct: () => {
        askMerge({ ids, copyInto: mergeable ? null : into });
      },
    };
  };

  /** Export; `of`: how many contacts were asked for when a limit left some out. */
  const doExport = async (target: ContactsExportTarget, of: number | null = null) => {
    try {
      const r = await client.exportContacts(target);
      if (!alive.current) return;
      const extra = [
        of !== null && of > r.count + r.skipped
          ? `WeMailIt exports at most ${String(EXPORT_MAX)} contacts at once, so ${plural(of - r.count - r.skipped, "contact was", "contacts were")} left out; export each address book for the rest.`
          : "",
        r.skipped > 0
          ? `${plural(r.skipped, "contact", "contacts")} could not be exported (stored in a text encoding WeMailIt cannot export as it is).`
          : "",
      ]
        .filter(Boolean)
        .join(" ");
      const counted =
        of !== null && of > r.count + r.skipped
          ? `${String(r.count)} of ${plural(of, "contact", "contacts")}`
          : plural(r.count, "contact", "contacts");
      const done = (text: string) => {
        say(extra ? `${text} ${extra}` : text);
      };
      if (r.kind === "saved") {
        // The desktop app asked where to save; false: the person cancelled there.
        if (r.saved) done(`${counted} exported as a vCard file.`);
      } else if (download(r.fileName, r.vcard)) done(`${counted} exported as ${r.fileName}.`);
      else say("This browser cannot save the file. Try another browser.");
    } catch (e) {
      if (alive.current) say(errorOf(e).message);
    }
  };
  /**
   * The list menu's Export: a whole address book, or every contact All Contacts lists (its
   * search too), asked of the server rather than only the rows loaded so far.
   */
  const exportList = async () => {
    if (book !== "all" && book !== DELETED_BOOK && book !== DUPLICATES_BOOK) {
      void doExport({ bookId: book });
      return;
    }
    const query = q.trim();
    try {
      const all = await client.queryContacts({
        ...(query === "" ? {} : { q: query }),
        ...(showKind === "all" ? {} : { show: showKind }),
        sort,
        offset: 0,
        limit: EXPORT_MAX,
      });
      if (!alive.current) return;
      if (all.items.length === 0) {
        say("There are no contacts to export.");
        return;
      }
      void doExport(
        { ids: all.items.map((c) => c.id) },
        all.total > all.items.length ? all.total : null,
      );
    } catch (e) {
      if (alive.current) say(errorOf(e).message);
    }
  };

  // A note without Undo goes by itself; one with a list change's Undo after 10 seconds,
  // counted again from the start once the pointer and the focus have left it.
  const held = toastHeld.pointer || toastHeld.focus;
  useEffect(() => {
    if (!toast || toast.undo) return;
    const timed = toast.listUndo !== null || !!toast.mergeUndo;
    if (timed && held) return;
    const n = toast.n;
    const t = window.setTimeout(
      () => {
        setToast((x) => (x?.n === n ? null : x));
      },
      timed ? LIST_UNDO_MS : TOAST_MS,
    );
    return () => {
      window.clearTimeout(t);
    };
  }, [toast, held]);

  // The shell asks before Settings, signing out or an account page close this window
  // with a draft in it.
  const draftName =
    editing && dirty
      ? editing.kind === "edit"
        ? editing.contact.summary.name || rowText(editing.contact.summary).name
        : editing.kind === "list"
          ? (editing.list?.summary.name ?? "")
          : ""
      : null;
  useEffect(() => {
    onDraft?.(draftName === null ? null : { name: draftName });
  }, [onDraft, draftName]);
  useEffect(
    () => () => {
      onDraft?.(null);
    },
    [onDraft],
  );
  // The shell's Discard Changes: the draft goes (the window may close right after).
  const [discardSeen, setDiscardSeen] = useState(discard);
  if (discard !== discardSeen) {
    setDiscardSeen(discard);
    if (editing) {
      // (The ref follows: a new editor reports its own state as it opens.)
      setEditing(null);
      setDirtyState(false);
      setSaveProblems(null);
      setSaveError(null);
      setListTrouble(null);
      if (dialog?.kind === "discard" || dialog?.kind === "conflict") setDialog(null);
    }
  }

  // Closing the browser tab with changes: the browser's own question.
  useEffect(() => {
    if (!editing || !dirty) return;
    const ask = (e: BeforeUnloadEvent) => {
      e.preventDefault();
    };
    window.addEventListener("beforeunload", ask);
    return () => {
      window.removeEventListener("beforeunload", ask);
    };
  }, [editing, dirty]);

  const chooseBook = (id: string) => {
    guard(() => {
      setBook(id);
      setSel([]);
      setBooksSheet(false);
      onBookChosen?.();
    });
  };

  // ---------------------------------------------------------------- what to show

  const bookInfo = useMemo(() => {
    for (const a of accounts) {
      const b = a.books.find((x) => x.id === book);
      if (b) return { book: b, email: a.email };
    }
    return null;
  }, [accounts, book]);
  const total = accounts.reduce((n, a) => n + a.books.reduce((m, b) => m + b.contacts, 0), 0);
  const inDeleted = book === DELETED_BOOK;
  const inDups = book === DUPLICATES_BOOK;
  const title = bookInfo
    ? bookInfo.book.name
    : inDeleted
      ? "Recently Deleted"
      : inDups
        ? "Possible Duplicates"
        : "All Contacts";
  const lastSynced = Math.max(0, ...accounts.map((a) => lastSyncOf(a) ?? 0));
  // The quiet sync line of the mockup ("Synced · 10:32", offline: "Contacts From 10:20").
  const syncLine = running
    ? "Syncing Contacts…"
    : !online
      ? lastSynced > 0
        ? `Offline · Contacts From ${syncedAt(lastSynced)}`
        : "Offline"
      : lastSynced > 0
        ? `Synced · ${syncedAt(lastSynced)}`
        : "";
  const page = listed?.page ?? null;
  const countLine = inDeleted
    ? deleted
      ? plural(deleted.length, "Contact", "Contacts")
      : ""
    : page
      ? plural(page.total, "Contact", "Contacts")
      : "";
  const meta = [countLine, syncLine].filter(Boolean).join(" · ");

  const syncButton = (
    <button
      type="button"
      className={phone ? "icon-btn tap" : "btn btn-secondary"}
      onClick={syncNow}
      disabled={running || !online}
      aria-label={phone ? (running ? "Syncing Contacts" : "Sync Contacts") : undefined}
      title={!online ? "Needs A Connection" : "Contacts sync together with your mail"}
    >
      <Icon name={running ? "loader" : "refresh"} size={phone ? "lg" : "sm"} />
      {!phone && (running ? "Syncing…" : "Sync")}
    </button>
  );

  const liveRegion = (
    <div className="visually-hidden" role="status" aria-live="polite">
      {live}
    </div>
  );

  const whole = load.kind !== "ready" || !accounts.some((a) => a.books.length > 0);

  const booksNav = (
    <BooksPane
      accounts={accounts}
      syncs={syncs}
      book={book}
      total={total}
      deletedCount={deleted?.length ?? null}
      onBook={chooseBook}
    />
  );
  const openFromDups = (id: string) => {
    guard(() => {
      setBook("all");
      setSel([]);
      setOpenId(id);
      setFocusId(id);
      anchor.current = id;
      if (phone) setPhoneCard(true);
    });
  };
  // Phone and two-pane layouts: the address books are in the drawer, as the mail folders.
  const inDrawer = !!folderSlot;
  const drawerBooks =
    folderSlot && visible && accounts.length > 0 ? createPortal(booksNav, folderSlot) : null;
  const handOff = phone && !isTauri();
  const mainId = visible ? "main" : undefined;
  const phoneDrawer = drawer
    ? { ...drawer, label: inDrawer ? "Address Books" : "Menu" }
    : undefined;

  if (whole) {
    return (
      <main
        className={phone ? "contacts contacts--phone" : "contacts"}
        id={mainId}
        hidden={!visible}
      >
        {phone && (
          <PhoneBar
            drawer={phoneDrawer}
            title="Contacts"
            sub=""
            note={syncLine}
            right={load.kind === "ready" ? syncButton : null}
          />
        )}
        {!phone && !inDrawer && accounts.length > 0 && booksNav}
        {drawerBooks}
        <section className="c-wide" aria-label="Contacts">
          {syncError && !running && (
            <div className="c-banners">
              <div className="c-banner bad" role="alert">
                <Icon name="alert" size="sm" />
                <div>{syncError}</div>
              </div>
            </div>
          )}
          <WholeWindow
            load={load}
            accounts={accounts}
            syncs={syncs}
            online={online}
            onAgain={syncNow}
            running={running}
          />
        </section>
        {liveRegion}
      </main>
    );
  }

  const banners = (
    <SyncBanners accounts={accounts} syncs={syncs} online={online} error={syncError} />
  );

  // A list counts as one: its members are added when the message opens (view 4).
  const withMail = sel.filter((c) => c.email || c.list).length;
  const deleteBlocked = sel.some((c) => c.readOnly)
    ? "Some Are In Read-Only Address Books"
    : sel.length > 100
      ? "At Most 100 At A Time"
      : blocked;
  const addBlocked = addToListBlocked(sel);
  const listMenu = (
    <MoreMenu
      label="More List Actions"
      phone={phone}
      items={[
        {
          icon: "list",
          label: "New List…",
          disabled: newBlocked,
          onSelect: () => {
            openNewList();
          },
        },
        {
          icon: "merge",
          label: "Find Duplicates",
          onSelect: () => {
            chooseBook(DUPLICATES_BOOK);
          },
        },
        {
          icon: "download",
          label: "Export As vCard File…",
          disabled: inDeleted || items.length === 0 ? "No Contacts To Export" : null,
          onSelect: () => {
            void exportList();
          },
        },
      ]}
    />
  );
  const newButton = !phone && (
    <button
      type="button"
      className="btn btn-primary"
      disabled={newBlocked !== null}
      title={newBlocked ?? undefined}
      onClick={openNew}
    >
      <Icon name="plus" size="sm" />
      New Contact
    </button>
  );
  const newListButton = !phone && (
    <button
      type="button"
      className="btn btn-secondary"
      disabled={newBlocked !== null}
      title={newBlocked ?? undefined}
      onClick={() => {
        openNewList();
      }}
    >
      <Icon name="list" size="sm" />
      New List
    </button>
  );
  const addToListButton = (cls: string) =>
    addBlocked !== "Choose People Only" && (
      <button
        type="button"
        className={cls}
        disabled={addBlocked !== null}
        title={addBlocked ?? undefined}
        onClick={() => {
          askAddToList(sel);
        }}
      >
        <Icon name="list" size="sm" />
        Add To List…
      </button>
    );
  const mergeChosenBlocked = mergeBlocked(sel);
  const mergeButton = (cls: string) =>
    mergeChosenBlocked !== "Choose People Only" && (
      <button
        type="button"
        className={cls}
        disabled={mergeChosenBlocked !== null}
        title={mergeChosenBlocked ?? "Merge the chosen contacts into one"}
        onClick={() => {
          askMerge({ ids: sel.map((c) => c.id), copyInto: null });
        }}
      >
        <Icon name="merge" size="sm" />
        Merge…
      </button>
    );
  const chooseBar = choosing && (
    <div className="c-choose" role="region" aria-label="Chosen Contacts">
      <span className="c-choose-count">{sel.length} Chosen</span>
      {canMail && withMail > 0 && (
        <button type="button" className="btn btn-ghost" disabled={mailBusy} onClick={mailChosen}>
          <Icon name={mailBusy ? "loader" : "mail"} size="sm" />
          New Message
        </button>
      )}
      {addToListButton("btn btn-ghost")}
      {mergeButton("btn btn-ghost")}
      <button
        type="button"
        className="btn btn-ghost c-danger"
        disabled={deleteBlocked !== null}
        title={deleteBlocked ?? undefined}
        onClick={() => {
          askDelete(sel);
        }}
      >
        <Icon name="trash" size="sm" />
        Delete
      </button>
      <span className="spacer" />
      <button
        type="button"
        className="icon-btn"
        aria-label="End Choosing"
        title="End Choosing (Escape)"
        onClick={endChoosing}
      >
        <Icon name="x" />
      </button>
    </div>
  );

  const tabStop =
    indexOf(focusId) >= 0
      ? focusId
      : indexOf(openId) >= 0
        ? openId
        : (sel.find((c) => indexOf(c.id) >= 0)?.id ?? items[0]?.id ?? null);

  const list = (
    <section className="c-list" aria-labelledby={listHeadingId} hidden={phone && phoneCard}>
      {phone ? (
        <PhoneBar
          drawer={phoneDrawer}
          title={title}
          titleId={listHeadingId}
          sub={countLine}
          note={syncLine}
          left={
            inDrawer ? null : (
              <button
                type="button"
                className="icon-btn tap"
                aria-label="Address Books"
                aria-haspopup="dialog"
                onClick={() => {
                  setBooksSheet(true);
                }}
              >
                <Icon name="contacts" size="lg" />
              </button>
            )
          }
          right={
            <>
              {syncButton}
              {listMenu}
            </>
          }
        />
      ) : (
        <div className="c-list-head">
          <h2 id={listHeadingId} tabIndex={-1}>
            {title}
          </h2>
          <span className="c-meta" title="Contacts sync together with your mail">
            {meta}
            {bookInfo && bookInfo.email ? ` · ${bookInfo.email}` : ""}
          </span>
        </div>
      )}
      <div className="c-tools">
        <label className="visually-hidden" htmlFor={`${listHeadingId}-q`}>
          Search Contacts
        </label>
        <span className="c-search">
          <Icon name="search" size="sm" />
          <input
            ref={searchRef}
            id={`${listHeadingId}-q`}
            type="search"
            className="c-search-input"
            placeholder="Search Contacts"
            autoComplete="off"
            maxLength={200}
            value={text}
            onChange={(e) => {
              setText(e.target.value);
              if (e.target.value.trim() === "") setQ("");
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter") setQ(text);
              if (e.key === "ArrowDown" && tabStop !== null) {
                e.preventDefault();
                focusRow(tabStop);
              }
              if (e.key === "Escape" && text !== "") {
                e.stopPropagation();
                setText("");
                setQ("");
              }
            }}
          />
        </span>
        {newButton}
        {newListButton}
        {!phone && syncButton}
        {!phone && listMenu}
        <button
          type="button"
          className="btn btn-ghost"
          title="Change The Sort"
          onClick={() => {
            setSort(sort === "first_name" ? "last_name" : "first_name");
          }}
        >
          <Icon name="sort" size="sm" />
          Sort: {sort === "first_name" ? "First Name" : "Last Name"}
        </button>
        <div className="segmented c-show" role="group" aria-label="Show">
          {(
            [
              ["all", "All"],
              ["people", "People"],
              ["lists", "Lists"],
            ] as const
          ).map(([value, label]) => (
            <button
              key={value}
              type="button"
              aria-pressed={showKind === value}
              onClick={() => {
                guard(() => {
                  setShowKind(value);
                  setSel([]);
                });
              }}
            >
              {label}
            </button>
          ))}
        </div>
      </div>
      {banners}
      {chooseBar}
      {inDeleted ? (
        <DeletedList
          items={deleted}
          error={deletedError}
          blocked={blocked}
          busy={busy}
          emailOf={(account) =>
            accounts.find((a) => a.accountId === account)?.email ??
            (account.includes("@") ? account : "")
          }
          onRestore={(id) => {
            void restore([id]);
          }}
          onUndoMerge={(mergeId) => {
            void undoMergeOf(mergeId);
          }}
          onFinishMerge={(mergeId) => {
            void finishMergeOf(mergeId);
          }}
        />
      ) : (
        <ContactList
          page={page}
          error={listError}
          q={listed?.q ?? q.trim()}
          show={listed?.show ?? showKind}
          title={title}
          inBook={bookInfo !== null}
          openId={openId}
          sel={sel}
          tabStop={tabStop}
          phone={phone}
          moreBusy={listed !== null && moreBusy === listed.key}
          labelledBy={listHeadingId}
          scrollRef={scrollRef}
          onScroll={(top) => {
            rememberedOf(client).scrollTop = top;
          }}
          onRowClick={rowClick}
          onRowKey={rowKey}
          onHold={toggle}
          onFocusRow={setFocusId}
          onMore={showMore}
          onClear={() => {
            setText("");
            setQ("");
            searchRef.current?.focus();
          }}
          onSearchAll={() => {
            chooseBook("all");
          }}
          canNew={newBlocked === null && (bookInfo === null || !bookInfo.book.readOnly)}
          onNew={openNew}
        />
      )}
      {phone && !choosing && (
        <button
          type="button"
          className="fab"
          aria-label="New Contact"
          title={newBlocked ?? "New Contact"}
          aria-disabled={newBlocked !== null ? true : undefined}
          onClick={openNew}
        >
          <Icon name="plus" size="lg" />
        </button>
      )}
    </section>
  );

  const openBook = contact
    ? accounts
        .flatMap((a) => a.books.map((b) => ({ b, email: a.email })))
        .find((x) => x.b.id === contact.summary.bookId)
    : undefined;

  const editBook = editing?.kind === "edit" ? bookOf(editing.contact.summary.bookId) : null;
  const listEditBook =
    editing?.kind === "list" && editing.list ? bookOf(editing.list.summary.bookId) : null;
  const editor =
    editing?.kind === "list" ? (
      <ListEditor
        key={`list-${String(editing.n)}`}
        client={client}
        list={editing.list}
        choices={choices}
        bookId={editing.bookId}
        bookLine={[
          listEditBook?.book.name ?? editing.list?.bookName ?? "",
          listEditBook?.account.email ?? "",
        ]
          .filter(Boolean)
          .join(" · ")}
        start={editing.start}
        phone={phone}
        online={online}
        busy={saving}
        trouble={listTrouble}
        onDirty={setDirty}
        onMadeContacts={setMadeContacts}
        onSave={(save) => {
          void saveList(save);
        }}
        onCancel={() => {
          if (dirtyRef.current) setDialog({ kind: "discard", then: null });
          else closeEditor();
        }}
        onDelete={
          editing.list
            ? () => {
                if (editing.list) askDelete([editing.list.summary]);
              }
            : undefined
        }
        onApplyNewer={applyNewerList}
        onDiscardMine={discardMyList}
        paused={dialog !== null}
      />
    ) : (
      editing && (
        <ContactEditor
          key={`${editing.kind}-${String(editing.n)}-${editing.kind === "new" && editing.start ? "m" : ""}`}
          isNew={editing.kind === "new"}
          base={editing.base}
          start={editing.kind === "new" ? editing.start : undefined}
          fromCard={editing.kind === "edit"}
          choices={choices}
          bookId={editing.kind === "new" ? editing.bookId : null}
          bookLine={
            editing.kind === "edit" ? (editBook?.book.name ?? editing.contact.bookName) : ""
          }
          accountEmail={editing.kind === "edit" ? (editBook?.account.email ?? "") : ""}
          photo={editing.kind === "edit" ? editing.contact.card?.photo : null}
          keptCount={editing.kind === "edit" ? (editing.contact.card?.unknownCount ?? 0) : 0}
          phone={phone}
          online={online}
          busy={saving}
          problems={saveProblems}
          error={saveError}
          onDirty={setDirty}
          onSave={(draft, bookId) => {
            void saveEditor(draft, bookId);
          }}
          onCancel={() => {
            if (dirtyRef.current) setDialog({ kind: "discard", then: null });
            else closeEditor();
          }}
          onDelete={
            editing.kind === "edit"
              ? () => {
                  askDelete([editing.contact.summary]);
                }
              : undefined
          }
          paused={dialog !== null}
          locked={editing.kind === "edit" ? (editing.contact.lockedFields ?? []) : []}
        />
      )
    );

  const cardPane = (() => {
    if (editor) return editor;
    if (inDeleted && !choosing && !phone)
      return (
        <div className="c-card c-card-empty">
          <p>
            Contacts deleted in WeMailIt during the last 30 days. Restore puts one back in its
            address book on the mail server.
          </p>
        </div>
      );
    if (!phone && choosing)
      return (
        <article className="c-card" aria-labelledby={`${listHeadingId}-several`}>
          <div className="c-card-scroll">
            <header className="c-card-head">
              <span className="c-stack" aria-hidden="true">
                {sel.slice(0, 4).map((c) =>
                  c.list ? (
                    <span key={c.id} className="avatar c-avatar c-list-avatar">
                      <Icon name="list" size="sm" />
                    </span>
                  ) : (
                    <ContactPicture key={c.id} name={c.name || c.email || ""} size="md" />
                  ),
                )}
              </span>
              <div className="c-card-id">
                <h2 className="c-card-name" id={`${listHeadingId}-several`} tabIndex={-1}>
                  {sel.length} Contacts Chosen
                </h2>
                <p className="c-card-sub">
                  {sel
                    .slice(0, 5)
                    .map((c) => c.name || c.email || c.company)
                    .join(", ")}
                  {sel.length > 5 ? ` and ${String(sel.length - 5)} more` : ""}
                </p>
              </div>
            </header>
            <div className="c-card-acts">
              {canMail && withMail > 0 && (
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={mailBusy}
                  onClick={mailChosen}
                >
                  <Icon name={mailBusy ? "loader" : "mail"} size="sm" />
                  New Message To All {withMail}
                </button>
              )}
              {addToListButton("btn btn-secondary")}
              {mergeButton("btn btn-secondary")}
              <button
                type="button"
                className="btn btn-danger"
                disabled={deleteBlocked !== null}
                title={deleteBlocked ?? undefined}
                aria-describedby={deleteBlocked ? `${listHeadingId}-delwhy` : undefined}
                onClick={() => {
                  askDelete(sel);
                }}
              >
                <Icon name="trash" size="sm" />
                Delete {sel.length} Contacts…
              </button>
              {addBlocked && addBlocked !== "Choose People Only" && addBlocked !== blocked && (
                <p className="c-help">
                  Add To List:{" "}
                  {addBlocked === "Choose People Of One Address Book"
                    ? "a list holds people of its own address book, so choose people of one book."
                    : addBlocked === "At Most 500 At A Time"
                      ? "add at most 500 people at a time."
                      : "people in address books shared with you cannot be added to their lists."}
                </p>
              )}
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => {
                  void doExport({ ids: sel.map((c) => c.id) });
                }}
              >
                <Icon name="download" size="sm" />
                Export
              </button>
            </div>
            {deleteBlocked && (
              <p className="c-help" id={`${listHeadingId}-delwhy`}>
                {deleteBlocked === "Some Are In Read-Only Address Books"
                  ? "Some chosen contacts are in address books shared with you, which only their owner can change."
                  : deleteBlocked === "Needs A Connection"
                    ? "Deleting needs a connection to the mail server."
                    : "Delete at most 100 contacts at a time."}
              </p>
            )}
            {sel.some((c) => c.list) && canMail && (
              <p className="c-help">
                Lists are written to as their members: each address once on the message, and never
                your own.
              </p>
            )}
            {sel.length > MAIL_MAX && canMail && withMail > 0 && (
              <p className="c-help" role="note">
                {mailTooManyText}
              </p>
            )}
            {withMail < sel.length && (
              <p className="c-help">
                {plural(sel.length - withMail, "contact has", "contacts have")} no email address and{" "}
                {sel.length - withMail === 1 ? "is" : "are"} left out.
              </p>
            )}
          </div>
        </article>
      );
    if (openId !== null && contact && contact.summary.id === openId && contact.summary.list)
      return (
        <ListCard
          contact={contact}
          phone={phone}
          accountEmail={openBook?.email ?? ""}
          canMail={canMail}
          mailBusy={mailBusy}
          onMailList={() => {
            void mailTo([contact.summary], contact.summary.name || "The list");
          }}
          onOpenMember={(id) => {
            guard(() => {
              setSel([]);
              setOpenId(id);
              setFocusId(id);
              anchor.current = id;
            });
          }}
          onCopy={copy}
          onBack={closePhoneCard}
          actions={{
            sharedBook: openBook?.b.readOnly ?? contact.summary.readOnly,
            blocked,
            onEdit: openEditList,
            onDelete: () => {
              askDelete([contact.summary]);
            },
            onCopyToMine: copyTarget(contact)
              ? () => {
                  void copyListToMine(contact);
                }
              : null,
            copyBusy,
          }}
        />
      );
    if (openId !== null && contact && contact.summary.id === openId)
      return (
        <ContactCard
          contact={contact}
          phone={phone}
          handOff={handOff}
          accountEmail={openBook?.email ?? ""}
          sharedBook={openBook?.b.readOnly ?? false}
          canMail={canMail}
          onNewMessage={onNewMessage}
          onCopy={copy}
          onBack={closePhoneCard}
          actions={{
            blocked,
            onEdit: openEdit,
            onDelete: () => {
              askDelete([contact.summary]);
            },
            onCopyToMine: copyTarget(contact)
              ? () => {
                  void copyToMine(contact);
                }
              : null,
            copyBusy,
            onExport: () => {
              void doExport({ ids: [contact.summary.id] });
            },
            onAddToList:
              openBook?.b.readOnly || contact.summary.readOnly
                ? null
                : () => {
                    askAddToList([contact.summary]);
                  },
            onMergeWith:
              openBook?.b.readOnly || contact.summary.readOnly
                ? null
                : () => {
                    const hint = duplicateHint(contact);
                    if (hint) hint.onAct();
                    else
                      say(
                        `Choose the contacts to merge with ${rowText(contact.summary).name} in the list (${phone ? "press and hold" : "Ctrl+click"}), then press Merge. Up to 5 contacts of one account are merged at once.`,
                      );
                  },
            duplicate: duplicateHint(contact),
          }}
          lists={
            cardLists?.id === contact.summary.id
              ? {
                  entries: cardLists.entries,
                  error: cardLists.error,
                  onOpen: (id) => {
                    guard(() => {
                      setSel([]);
                      setOpenId(id);
                      setFocusId(id);
                      anchor.current = id;
                    });
                  },
                  onRemove:
                    openBook?.b.readOnly || contact.summary.readOnly
                      ? null
                      : (entry) => {
                          void removeFromList(entry);
                        },
                  busy,
                  blocked,
                }
              : undefined
          }
        />
      );
    if (openId !== null && contactError?.id === openId)
      return (
        <div className="c-card c-card-empty">
          {phone && (
            <header className="appbar">
              <button
                type="button"
                className="icon-btn tap"
                aria-label="Back"
                onClick={closePhoneCard}
              >
                <Icon name="chevronLeft" size="lg" />
              </button>
            </header>
          )}
          <p role="alert">{contactError.message}</p>
        </div>
      );
    if (openId !== null)
      return (
        <div className="c-card c-card-empty">
          <p role="status">Loading The Contact…</p>
        </div>
      );
    if (phone) return null;
    return (
      <div className="c-card c-card-empty">
        <p>Choose a contact to see their details.</p>
      </div>
    );
  })();

  const overlays = (
    <>
      {dialog?.kind === "discard" && (
        <DiscardDialog
          name={
            editing?.kind === "edit"
              ? editing.contact.summary.name || rowText(editing.contact.summary).name
              : editing?.kind === "list"
                ? (editing.list?.summary.name ?? "")
                : ""
          }
          fallback={editing?.kind === "list" ? "the new list" : "the new contact"}
          madeContacts={editing?.kind === "list" ? madeContacts : []}
          onKeep={() => {
            setDialog(null);
          }}
          onDiscard={() => {
            const then = dialog.then;
            setDialog(null);
            closeEditor();
            then?.();
          }}
        />
      )}
      {dialog?.kind === "delete" && (
        <DeleteDialog
          items={deleteItems(dialog.items)}
          busy={busy}
          onCancel={() => {
            setDialog(null);
          }}
          onDelete={() => {
            void doDelete();
          }}
        />
      )}
      {dialog?.kind === "conflict" && (
        <ConflictDialog
          name={dialog.name}
          when=""
          rows={dialog.rows}
          busy={busy}
          phone={phone}
          onKeep={() => {
            // Back to the editor, every change still there (nothing saved).
            if (!busy) setDialog(null);
          }}
          onDiscard={discardConflict}
          onApply={() => {
            void applyConflict();
          }}
        />
      )}
      {dialog?.kind === "addToList" && (
        <AddToListDialog
          client={client}
          people={dialog.people}
          phone={phone}
          busy={busy}
          error={addError}
          blocked={blocked}
          onCancel={() => {
            if (!busy) setDialog(null);
          }}
          onApply={(lists, removals) => {
            void addToLists(dialog.people, lists, removals);
          }}
          onNewList={() => {
            openNewList(dialog.people);
          }}
        />
      )}
      {dialog?.kind === "merge" && (
        <MergeDialog
          client={client}
          ask={dialog.ask}
          phone={phone}
          online={online}
          accountEmail={(accountId) => accounts.find((a) => a.accountId === accountId)?.email ?? ""}
          onClose={() => {
            setDialog(null);
          }}
          onDone={merged}
          onUndone={(text) => {
            setDialog(null);
            say(text);
            void loadBooks(true).then(() => {
              if (alive.current) setListRev((n) => n + 1);
            });
          }}
        />
      )}
      {toast && (
        <div
          className="toast c-toast"
          role="status"
          key={toast.n}
          // A note with Undo waits while the pointer or the focus is on it.
          onMouseEnter={() => {
            setToastHeld((h) => ({ ...h, pointer: true }));
          }}
          onMouseLeave={() => {
            setToastHeld((h) => ({ ...h, pointer: false }));
          }}
          onFocus={() => {
            setToastHeld((h) => ({ ...h, focus: true }));
          }}
          onBlur={(e) => {
            if (!e.currentTarget.contains(e.relatedTarget))
              setToastHeld((h) => ({ ...h, focus: false }));
          }}
        >
          <span>{toast.text}</span>
          {toast.listUndo && (
            <button
              type="button"
              className="link-btn"
              disabled={blocked !== null}
              onClick={() => {
                const ids = toast.listUndo ?? [];
                if (busy) {
                  // Never dropped silently: the note stays, saying why.
                  setToast({
                    ...toast,
                    text: "Another change is still being saved. Press Undo again in a moment.",
                  });
                  return;
                }
                setToast(null);
                void undoListChanges(ids);
              }}
            >
              Undo
            </button>
          )}
          {toast.mergeUndo && (
            <button
              type="button"
              className="link-btn"
              disabled={blocked !== null}
              onClick={() => {
                const mergeId = toast.mergeUndo ?? "";
                if (busy) {
                  // Never dropped silently (review L10): the note stays, saying why.
                  setToast({
                    ...toast,
                    text: "Another change is still being saved. Press Undo again in a moment.",
                  });
                  return;
                }
                setToast(null);
                void undoMergeOf(mergeId);
              }}
            >
              Undo
            </button>
          )}
          {(toast.listUndo || toast.undo || toast.mergeUndo) && blocked !== null && (
            <span>Undo: {blocked}</span>
          )}
          {toast.undo && (
            <button
              type="button"
              className="link-btn"
              disabled={busy || blocked !== null}
              onClick={() => {
                const ids = toast.undo ?? [];
                setToast(null);
                void restore(ids);
              }}
            >
              Undo
            </button>
          )}
          <button
            type="button"
            className="icon-btn"
            aria-label="Close Note"
            onClick={() => {
              setToast(null);
            }}
          >
            <Icon name="x" size="sm" />
          </button>
        </div>
      )}
    </>
  );

  const dupsPage = inDups && (
    <DuplicatesPage
      client={client}
      accounts={accounts
        .filter((a) => a.books.length > 0)
        .map((a) => ({ accountId: a.accountId, email: a.email }))}
      online={online}
      phone={phone}
      rev={listRev}
      header={
        phone ? (
          <PhoneBar
            drawer={phoneDrawer}
            title="Possible Duplicates"
            sub=""
            note={syncLine}
            left={
              inDrawer ? null : (
                <button
                  type="button"
                  className="icon-btn tap"
                  aria-label="Address Books"
                  aria-haspopup="dialog"
                  onClick={() => {
                    setBooksSheet(true);
                  }}
                >
                  <Icon name="contacts" size="lg" />
                </button>
              )
            }
          />
        ) : undefined
      }
      onMerge={askMerge}
      onOpen={openFromDups}
      onSay={(text) => {
        say(text);
      }}
    />
  );

  if (phone)
    return (
      <main className="contacts contacts--phone" id={mainId} hidden={!visible}>
        {editing ? editor : inDups ? dupsPage : list}
        {!editing && phoneCard && cardPane}
        {overlays}
        {drawerBooks}
        {booksSheet && !inDrawer && (
          <Sheet
            title="Address Books"
            onClose={() => {
              setBooksSheet(false);
            }}
          >
            {booksNav}
          </Sheet>
        )}
        {liveRegion}
      </main>
    );

  return (
    <main className="contacts" id={mainId} hidden={!visible}>
      {!inDrawer && booksNav}
      {drawerBooks}
      {inDups && !editing ? (
        dupsPage
      ) : (
        <>
          {list}
          {cardPane}
        </>
      )}
      {overlays}
      {liveRegion}
    </main>
  );
}

// -------------------------------------------------------------------- pieces

function PhoneBar({
  drawer,
  title,
  titleId,
  sub,
  note,
  left,
  right,
}: {
  drawer?: (DrawerButton & { label: string }) | undefined;
  title: string;
  titleId?: string;
  /** The headline's second line. */
  sub: string;
  /** Small, under the headline: when it was synced. */
  note?: string;
  left?: ReactNode;
  right?: ReactNode;
}) {
  return (
    <header className="appbar appbar--headline module-appbar">
      {drawer && (
        <button
          type="button"
          className="icon-btn tap"
          aria-label={drawer.label}
          aria-haspopup="dialog"
          aria-expanded={drawer.open}
          onClick={drawer.onOpen}
        >
          <Icon name="menu" size="lg" />
        </button>
      )}
      <div className="appbar-title">
        <h2 className="appbar-name" id={titleId} tabIndex={-1}>
          {title}
        </h2>
        {sub && <span className="appbar-sub">{sub}</span>}
        {note && <span className="appbar-note">{note}</span>}
      </div>
      <span className="spacer" />
      {left}
      {right}
    </header>
  );
}

/** The quiet line under an account that has no address book to list. */
function bookMessage(sync: ContactsSyncWire | undefined): { text: string; bad: boolean } {
  if (sync?.state === "running") return { text: "Looking for address books…", bad: false };
  if (sync?.state === "finished")
    switch (sync.outcome) {
      case "sign_in_refused":
        return { text: "Sign-in refused", bad: true };
      case "unavailable":
        return { text: "Contacts service not reachable", bad: false };
      case "failed":
        return { text: "Could not be synced", bad: true };
      case "too_large_to_keep":
        return { text: "Too many contacts to keep", bad: false };
      default:
        return { text: "No address book found", bad: false };
    }
  return { text: "Not synced yet", bad: false };
}

function BooksPane({
  accounts,
  syncs,
  book,
  total,
  deletedCount,
  onBook,
}: {
  accounts: AccountRow[];
  syncs: Record<string, ContactsSyncWire>;
  book: string;
  total: number;
  /** Recently Deleted (null: not known, it is not listed). */
  deletedCount: number | null;
  onBook: (id: string) => void;
}) {
  const item = (id: string, name: string, count: string, readOnly: boolean) => (
    <li key={id}>
      <button
        type="button"
        className="c-book"
        aria-current={book === id ? "true" : undefined}
        onClick={() => {
          onBook(id);
        }}
      >
        <Icon
          name={id === DELETED_BOOK ? "trash" : id === DUPLICATES_BOOK ? "merge" : "contacts"}
          size="sm"
        />
        <span className="c-book-name">{name}</span>
        {readOnly && (
          <span className="c-ro" title="Read Only">
            <Icon name="lock" size="sm" />
            <span className="visually-hidden">, Read Only</span>
          </span>
        )}
        <span className="c-count">{count}</span>
      </button>
    </li>
  );
  return (
    <nav className="c-books side-pane on-dark" aria-label="Address Books">
      <ul className="c-book-list">{item("all", "All Contacts", String(total), false)}</ul>
      {accounts.map((a) => {
        const msg = bookMessage(syncs[a.accountId] ?? a.sync);
        return (
          <div key={a.accountId} className="c-book-acct">
            <h3 className="c-acct">{a.email || "Mail Account"}</h3>
            {a.books.length === 0 ? (
              <p className={msg.bad ? "c-book-msg bad" : "c-book-msg"}>
                <Icon name={msg.bad ? "key" : "info"} size="sm" />
                {msg.text}
              </p>
            ) : (
              <ul className="c-book-list">
                {a.books.map((b) => item(b.id, b.name, String(b.contacts), b.readOnly))}
              </ul>
            )}
          </div>
        );
      })}
      {(deletedCount !== null || accounts.some((a) => a.books.length > 0)) && (
        <div className="c-books-foot">
          <ul className="c-book-list">
            {accounts.some((a) => a.books.length > 0) &&
              item(DUPLICATES_BOOK, "Possible Duplicates", "", false)}
            {deletedCount !== null &&
              item(DELETED_BOOK, "Recently Deleted", String(deletedCount), false)}
          </ul>
        </div>
      )}
    </nav>
  );
}

/** Recently Deleted: the copies WeMailIt keeps for 30 days, each with Restore. */
function DeletedList({
  items,
  error,
  blocked,
  busy,
  emailOf,
  onRestore,
  onUndoMerge,
  onFinishMerge,
}: {
  items: DeletedContactWire[] | null;
  error: string | null;
  blocked: string | null;
  busy: boolean;
  /** The account a copy came from, as its email address ("" when not known). */
  emailOf: (account: string) => string;
  onRestore: (id: string) => void;
  /** Undo Merge on the kept contact's copy (decision 17). */
  onUndoMerge: (mergeId: string) => void;
  /** Try Again on a merge that did not finish (L1). */
  onFinishMerge: (mergeId: string) => void;
}) {
  // When the list was opened (the days left are counted from then).
  const [now] = useState(() => Date.now());
  if (!items)
    return (
      <div className="c-scroll">
        <p className="c-empty" role={error ? "alert" : "status"}>
          {error ?? "Loading Recently Deleted…"}
        </p>
      </div>
    );
  if (items.length === 0)
    return (
      <div className="c-scroll">
        <EmptyBox
          icon="trash"
          title="Nothing Deleted Lately"
          text="Contacts you delete in WeMailIt are kept here for 30 days, so Restore can put them back."
        />
      </div>
    );
  const daysLeft = (at: number) =>
    Math.max(1, Math.ceil((at * 1000 + 30 * 86_400_000 - now) / 86_400_000));
  return (
    <div className="c-scroll">
      <ul className="c-deleted" aria-label="Recently Deleted">
        {items.map((d) => {
          const name = d.name || d.email || "No Name";
          return (
            <li key={d.id} className="c-del-row">
              {d.list ? (
                <span className="avatar c-avatar c-list-avatar" aria-hidden="true">
                  <Icon name="list" size="sm" />
                </span>
              ) : (
                <ContactPicture name={name} size="md" />
              )}
              <span className="c-row-main">
                <span className="c-row-name">
                  <span className="c-row-name-text">{name}</span>
                  {d.list && <span className="tag c-tag">List</span>}
                </span>
                <span className="c-row-sub">
                  {[d.list ? "" : (d.email ?? ""), `From ${d.bookName}`, emailOf(d.account)]
                    .filter(Boolean)
                    .join(" · ")}
                </span>
                <span className="c-row-sub">
                  {d.mergeId
                    ? d.mergeKept
                      ? d.mergeUnfinished
                        ? `As it was before a merge that did not finish ${syncedAt(d.deletedAt)}`
                        : `As it was before a merge ${syncedAt(d.deletedAt)}`
                      : `Merged away ${syncedAt(d.deletedAt)}`
                    : `Deleted ${syncedAt(d.deletedAt)}`}{" "}
                  · Kept {plural(daysLeft(d.deletedAt), "more day", "more days")}
                </span>
              </span>
              {d.mergeId && d.mergeKept && d.mergeUnfinished && (
                <button
                  type="button"
                  className="btn btn-secondary"
                  disabled={blocked !== null || busy}
                  title={blocked ?? "Tries the steps of this merge that did not finish again"}
                  aria-label={`Try Again: Merge Into ${name}`}
                  onClick={() => {
                    onFinishMerge(d.mergeId ?? "");
                  }}
                >
                  <Icon name="refresh" size="sm" />
                  Try Again
                </button>
              )}
              {d.mergeId && d.mergeKept ? (
                <button
                  type="button"
                  className="btn btn-secondary"
                  disabled={blocked !== null || busy}
                  title={blocked ?? "Puts every contact and list of this merge back as it was"}
                  aria-label={`Undo Merge Of ${name}`}
                  onClick={() => {
                    onUndoMerge(d.mergeId ?? "");
                  }}
                >
                  <Icon name="refresh" size="sm" />
                  Undo Merge
                </button>
              ) : (
                <button
                  type="button"
                  className="btn btn-secondary"
                  disabled={blocked !== null || busy}
                  title={blocked ?? undefined}
                  aria-label={`Restore ${name}`}
                  onClick={() => {
                    onRestore(d.id);
                  }}
                >
                  <Icon name="refresh" size="sm" />
                  Restore
                </button>
              )}
            </li>
          );
        })}
      </ul>
      {error && (
        <p className="c-empty" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

function SyncBanners({
  accounts,
  syncs,
  online,
  error,
}: {
  accounts: AccountRow[];
  syncs: Record<string, ContactsSyncWire>;
  online: boolean;
  error: string | null;
}) {
  const out: ReactNode[] = [];
  if (!online)
    out.push(
      <div key="offline" className="c-banner warn" role="note">
        <Icon name="cloudOff" size="sm" />
        <div>
          <b>Offline.</b> These are your contacts as of the last sync. Search and address completion
          work; Sync waits for the connection.
        </div>
      </div>,
    );
  for (const a of accounts) {
    const sync = syncs[a.accountId];
    if (!sync) continue;
    // Only the first sync of an account has a banner; later ones show in the sync line.
    if (sync.state === "running" && lastSyncOf(a) === null && a.books.length > 0)
      out.push(
        <div key={`run-${a.accountId}`} className="c-banner" role="status">
          <Icon name="loader" size="sm" />
          <div>
            <b>Loading contacts: {plural(sync.contacts, "contact", "contacts")} so far.</b> The
            first sync{a.email ? ` of ${a.email}` : ""}; the rest follow in a moment. You can search
            and open what is here.
          </div>
        </div>,
      );
    // An account without address books has its quiet line in the books pane instead.
    if (a.books.length === 0) continue;
    const problem = syncProblem(sync, a.email || "this account");
    if (problem)
      out.push(
        <div key={`p-${a.accountId}`} className={`c-banner ${problem.tone}`} role="note">
          <Icon name="alert" size="sm" />
          <div>
            <b>{problem.title}.</b> {problem.text}
          </div>
        </div>,
      );
  }
  if (error)
    out.push(
      <div key="err" className="c-banner bad" role="alert">
        <Icon name="alert" size="sm" />
        <div>{error}</div>
      </div>,
    );
  return out.length > 0 ? <div className="c-banners">{out}</div> : null;
}

function ContactList({
  page,
  error,
  q,
  show,
  title,
  inBook,
  openId,
  sel,
  tabStop,
  phone,
  moreBusy,
  labelledBy,
  scrollRef,
  onScroll,
  onRowClick,
  onRowKey,
  onHold,
  onFocusRow,
  onMore,
  onClear,
  onSearchAll,
  canNew,
  onNew,
}: {
  canNew: boolean;
  onNew: () => void;
  page: ContactPageWire | null;
  error: string | null;
  q: string;
  show: ContactShow;
  title: string;
  inBook: boolean;
  openId: string | null;
  sel: ContactSummaryWire[];
  tabStop: string | null;
  phone: boolean;
  moreBusy: boolean;
  labelledBy: string;
  scrollRef: RefObject<HTMLDivElement | null>;
  onScroll: (top: number) => void;
  onRowClick: (e: MouseEvent, c: ContactSummaryWire) => void;
  onRowKey: (e: KeyboardEvent, c: ContactSummaryWire) => void;
  onHold: (c: ContactSummaryWire) => void;
  onFocusRow: (id: string) => void;
  onMore: () => void;
  onClear: () => void;
  onSearchAll: () => void;
}) {
  // Press and hold (touch) chooses the row; the click that follows it does nothing more.
  const hold = useRef<{ timer: number; x: number; y: number; held: boolean } | null>(null);
  const endHold = () => {
    if (hold.current) window.clearTimeout(hold.current.timer);
  };
  const startHold = (e: PointerEvent, c: ContactSummaryWire) => {
    if (e.pointerType !== "touch") return;
    endHold();
    const h = { timer: 0, x: e.clientX, y: e.clientY, held: false };
    h.timer = window.setTimeout(() => {
      h.held = true;
      onHold(c);
    }, HOLD_MS);
    hold.current = h;
  };

  if (error && !page)
    return (
      <div className="c-scroll" ref={scrollRef}>
        <p className="c-empty" role="alert">
          {error}
        </p>
      </div>
    );
  if (!page)
    return (
      <div className="c-scroll" ref={scrollRef}>
        <p className="c-empty" role="status">
          Loading Contacts…
        </p>
      </div>
    );
  if (page.items.length === 0)
    return (
      <div className="c-scroll" ref={scrollRef}>
        {q !== "" ? (
          <EmptyBox
            icon="search"
            title={`No Contacts Match “${q}”`}
            text={`Searched names, email addresses and companies in ${title}.`}
          >
            <button type="button" className="btn btn-secondary" onClick={onClear}>
              Clear Search
            </button>
            {inBook && (
              <button type="button" className="btn btn-ghost" onClick={onSearchAll}>
                Search All Contacts
              </button>
            )}
          </EmptyBox>
        ) : show === "lists" ? (
          <EmptyBox
            icon="list"
            title="No Lists Here"
            text="Make one with New List, or choose people and use Add To List."
          />
        ) : (
          <EmptyBox
            icon="contacts"
            title={`No Contacts In ${inBook ? title : "Your Address Books"}`}
            text="Add one with New Contact, or from a message: click the sender’s name and choose Add To Contacts."
          >
            {canNew && (
              <button type="button" className="btn btn-primary" onClick={onNew}>
                <Icon name="plus" size="sm" />
                New Contact
              </button>
            )}
          </EmptyBox>
        )}
      </div>
    );
  const groups: { letter: string; items: ContactSummaryWire[] }[] = [];
  for (const c of page.items) {
    const last = groups[groups.length - 1];
    if (last && last.letter === c.letter) last.items.push(c);
    else groups.push({ letter: c.letter, items: [c] });
  }
  const choosing = sel.length > 1;
  return (
    <div
      className={choosing ? "c-scroll choosing" : "c-scroll"}
      ref={scrollRef}
      onScroll={(e) => {
        onScroll(e.currentTarget.scrollTop);
      }}
    >
      <div
        role="listbox"
        className="c-rows"
        aria-labelledby={labelledBy}
        aria-multiselectable="true"
      >
        {groups.map((g, gi) => {
          const letterId = `${labelledBy}-l${String(gi)}`;
          return (
            <div key={`${g.letter}-${String(gi)}`} role="group" aria-labelledby={letterId}>
              <div className="c-letter" id={letterId} role="presentation">
                {g.letter}
              </div>
              {g.items.map((c) => {
                const { name, sub } = rowText(c);
                const chosen = sel.some((x) => x.id === c.id);
                const current = openId === c.id && !choosing;
                return (
                  <div
                    key={c.id}
                    role="option"
                    className="c-row"
                    data-contact-id={c.id}
                    aria-selected={chosen || (sel.length === 0 && current)}
                    aria-current={current ? "true" : undefined}
                    tabIndex={c.id === tabStop ? 0 : -1}
                    onClick={(e) => {
                      if (hold.current?.held) {
                        hold.current = null;
                        return;
                      }
                      onRowClick(e, c);
                    }}
                    onKeyDown={(e) => {
                      onRowKey(e, c);
                    }}
                    onFocus={() => {
                      onFocusRow(c.id);
                    }}
                    onPointerDown={(e) => {
                      startHold(e, c);
                    }}
                    onPointerMove={(e) => {
                      const h = hold.current;
                      if (h && Math.hypot(e.clientX - h.x, e.clientY - h.y) > 10) endHold();
                    }}
                    onPointerUp={endHold}
                    onPointerCancel={endHold}
                    onContextMenu={(e) => {
                      if (hold.current?.held) e.preventDefault();
                    }}
                  >
                    <span className="c-check" aria-hidden="true">
                      <Icon name="check" size="sm" />
                    </span>
                    {c.list ? (
                      <span className="avatar c-avatar c-list-avatar" aria-hidden="true">
                        <Icon name="list" size="sm" />
                      </span>
                    ) : (
                      <ContactPicture name={c.name || c.email || c.company} size="md" />
                    )}
                    <span className="c-row-main">
                      <span className="c-row-name">
                        <span className="c-row-name-text">{name}</span>
                        {c.list && (
                          <span className="tag c-tag">
                            List<span className="visually-hidden">,</span>
                          </span>
                        )}
                      </span>
                      {sub && <span className="c-row-sub">{sub}</span>}
                    </span>
                    {c.readOnly && !phone && (
                      <span className="c-ro" title="Read Only">
                        <Icon name="lock" size="sm" />
                        <span className="visually-hidden">, Read Only</span>
                      </span>
                    )}
                  </div>
                );
              })}
            </div>
          );
        })}
      </div>
      {page.items.length < page.total && (
        <div className="c-more">
          <button type="button" className="btn btn-secondary" onClick={onMore} disabled={moreBusy}>
            {moreBusy ? "Loading…" : `Show More (${String(page.total - page.items.length)} Left)`}
          </button>
        </div>
      )}
      {error && (
        <p className="c-empty" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

function EmptyBox({
  icon,
  title,
  text,
  tone,
  children,
}: {
  icon: Parameters<typeof Icon>[0]["name"];
  title: string;
  text: string;
  tone?: "warn" | "bad" | undefined;
  children?: ReactNode;
}) {
  return (
    <div className="c-emptybox">
      <span className={tone ? `c-empty-icon ${tone}` : "c-empty-icon"}>
        <Icon name={icon} size="lg" />
      </span>
      <h2>{title}</h2>
      <p>{text}</p>
      {children && <div className="c-acts-row">{children}</div>}
    </div>
  );
}

/** States that take the whole window instead of the list and the card. */
function WholeWindow({
  load,
  accounts,
  syncs,
  online,
  onAgain,
  running,
}: {
  load: Load;
  accounts: AccountRow[];
  syncs: Record<string, ContactsSyncWire>;
  online: boolean;
  onAgain: () => void;
  running: boolean;
}): ReactNode {
  if (load.kind === "loading")
    return (
      <p className="c-empty" role="status">
        Loading Contacts…
      </p>
    );
  if (load.kind === "failed") {
    const e = load.error;
    if (e instanceof ApiError && e.status === 403 && e.code === "forbidden")
      return (
        <EmptyBox icon="key" tone="warn" title="Contacts Need Your Mail Account" text={e.message} />
      );
    if (!online || (e instanceof ApiError && e.status === 0))
      return (
        <EmptyBox
          icon="cloudOff"
          tone="warn"
          title="You Are Offline"
          text="WeMailIt cannot reach the server, so your contacts cannot be shown now. They come back when the connection does."
        >
          <button type="button" className="btn btn-secondary" onClick={onAgain}>
            <Icon name="refresh" size="sm" />
            Try Again
          </button>
        </EmptyBox>
      );
    return (
      <EmptyBox icon="alert" tone="bad" title="Cannot Load Contacts" text={e.message}>
        <button type="button" className="btn btn-secondary" onClick={onAgain}>
          <Icon name="refresh" size="sm" />
          Try Again
        </button>
      </EmptyBox>
    );
  }
  if (accounts.some((a) => a.books.length > 0)) return null;
  if (accounts.length === 0)
    return (
      <EmptyBox
        icon="contacts"
        title="No Mail Account"
        text="Contacts come from the mail server of a mail account. Add one to see its address books."
      />
    );
  if (running) {
    const finding = accounts.some((a) => {
      const s = syncs[a.accountId];
      return s?.state === "running" && (s.finding || s.booksTotal === 0);
    });
    return (
      <EmptyBox
        icon="loader"
        title={finding ? "Finding Your Address Books" : "Loading Your Contacts"}
        text="Contacts come from the same mail server as your mail, with the same password. WeMailIt only connects to the mail host of the account itself. The first sync can take a moment."
      />
    );
  }
  const problems = accounts
    .map((a) => {
      const sync = syncs[a.accountId];
      return sync ? { a, sync, problem: syncProblem(sync, a.email || "this account") } : null;
    })
    .filter((p) => p !== null && p.problem !== null);
  if (problems.length > 0)
    return (
      <div className="c-problems">
        {problems.map((p) =>
          p?.problem ? (
            <EmptyBox
              key={p.a.accountId}
              icon={
                p.sync.outcome === "sign_in_refused"
                  ? "key"
                  : p.sync.outcome === "none_found"
                    ? "contacts"
                    : "alert"
              }
              tone={p.problem.tone}
              title={p.problem.title}
              text={p.problem.text}
            >
              {p.sync.tried.length > 0 && (
                <div className="c-tried">
                  <h3>What Was Tried</h3>
                  <ul>
                    {p.sync.tried.map((t, i) => (
                      <li key={i}>
                        <span className="c-mono">{t.url}</span>
                        <span className="c-why">{triedText(t)}</span>
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </EmptyBox>
          ) : null,
        )}
        <div className="c-acts-row">
          <button type="button" className="btn btn-secondary" onClick={onAgain} disabled={!online}>
            <Icon name="refresh" size="sm" />
            Look Again
          </button>
        </div>
      </div>
    );
  if (!online)
    return (
      <EmptyBox
        icon="cloudOff"
        tone="warn"
        title="You Are Offline"
        text="Contacts sync together with your mail once the connection is back, or when you press Send And Receive."
      />
    );
  const neverSynced = accounts.every(
    (a) => lastTryOf(a) === null && syncs[a.accountId]?.state !== "finished",
  );
  return (
    <EmptyBox
      icon="contacts"
      title={neverSynced ? "Contacts Not Synced Yet" : "No Address Books Found"}
      text={
        neverSynced
          ? "Contacts sync together with your mail. Sync Contacts brings them now."
          : "The mail server has no address books for your accounts. Your mail is not affected."
      }
    >
      <button type="button" className="btn btn-secondary" onClick={onAgain}>
        <Icon name="refresh" size="sm" />
        {neverSynced ? "Sync Contacts" : "Look Again"}
      </button>
    </EmptyBox>
  );
}
