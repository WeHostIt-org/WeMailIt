/**
 * Mail search beyond the box's words (design/mockups/search.html): the scope, the filter
 * chips and More Filters, the notes about how fresh each account's copy is, Show 100 More,
 * No Results, Result N Of M, Search On The Mail Server and Saved Searches.
 *
 * The state lives in the app shell (`MailSearchContext`): the box, the chips and the
 * folder pane's saved searches change the same search.
 */

import { useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

import type { ServerSearchHitWire, ServerSearchWire } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { Sheet } from "../ui/Sheet.tsx";
import { filterContextOf, noteTime, scopeLabel, useMailSearch } from "./mailSearchContext.ts";
import type { Conversation, MailboxOverview, SearchedAccount } from "./model.ts";
import {
  chipLabels,
  DATE_PRESETS,
  dateRange,
  dayText,
  filtersProblem,
  NO_FILTERS,
  savedQuery,
  serverSearchProblem,
  SHORTCUTS,
  suggestName,
  type DatePreset,
  type ScopeChoice,
  type SearchFilters,
} from "./searchFilters.ts";
import type { MailSource } from "./source.ts";

// ---------------------------------------------------------------------------
// Scope (D1)
// ---------------------------------------------------------------------------

/** The scope button at the box's right end, and its menu of three. */
export function ScopeButton({ overview }: { overview: MailboxOverview }) {
  const ms = useMailSearch();
  const [open, setOpen] = useState(false);
  const menuId = useId();
  if (!ms) return null;
  const { place } = ms;
  const choices: { scope: ScopeChoice; label: string; disabled: boolean }[] = [
    {
      scope: { scope: "folder", folderId: place.folderId, accountId: place.accountId },
      label: place.folderName
        ? `This Folder: ${place.folderName}${place.accountAddress ? ` · ${place.accountAddress}` : ""}`
        : "This Folder",
      disabled: place.folderId === undefined,
    },
    {
      scope: { scope: "account", accountId: place.accountId },
      label: place.accountAddress ? `This Account: ${place.accountAddress}` : "This Account",
      disabled: place.accountId === undefined,
    },
    { scope: { scope: "all" }, label: "All Accounts", disabled: false },
  ];
  const current = scopeLabel(ms.scope, overview);
  const choose = (scope: ScopeChoice) => {
    setOpen(false);
    ms.setScope(scope);
    document.getElementById("search-input")?.focus();
  };
  return (
    <>
      <button
        type="button"
        className="scope-btn"
        id={`${menuId}-btn`}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? menuId : undefined}
        aria-label={`Search In: ${current}`}
        title={`Search In: ${current} (Alt+Down)`}
        onClick={() => {
          setOpen((o) => !o);
        }}
      >
        <span>{ms.scope.scope === "all" ? "All Accounts" : current}</span>
        <Icon name="chevronDown" size="sm" />
      </button>
      {open && (
        <ul
          className="menu scope-menu"
          role="menu"
          id={menuId}
          aria-labelledby={`${menuId}-btn`}
          onKeyDown={(e) => {
            if (e.key === "Escape") {
              e.preventDefault();
              setOpen(false);
              document.getElementById(`${menuId}-btn`)?.focus();
            }
          }}
        >
          {choices.map((c) => (
            <li key={c.scope.scope} role="none">
              <button
                type="button"
                role="menuitemradio"
                aria-checked={ms.scope.scope === c.scope.scope}
                disabled={c.disabled}
                className="menu-item"
                onClick={() => {
                  choose(c.scope);
                }}
              >
                {ms.scope.scope === c.scope.scope ? (
                  <Icon name="check" size="sm" />
                ) : (
                  <span className="menu-item__space" aria-hidden="true" />
                )}
                {c.label}
              </button>
            </li>
          ))}
        </ul>
      )}
    </>
  );
}

// ---------------------------------------------------------------------------
// Chips (D7) and More Filters (D10)
// ---------------------------------------------------------------------------

interface ChipsProps {
  overview: MailboxOverview;
  sort: "newest" | "oldest";
  onSort: () => void;
  /** Save Search (D24); absent where saved searches cannot be kept. */
  onSave?: (() => void) | undefined;
}

/** The chips row under the results heading: each change searches again at once. */
export function SearchChips({ overview, sort, onSort, onSave }: ChipsProps) {
  const ms = useMailSearch();
  const [help, setHelp] = useState(false);
  if (!ms) return null;
  const f = ms.filters;
  const context = filterContextOf(overview);
  // More Filters is the mail view's (one panel, also from Ctrl+Shift+F).
  const setMore = ms.setFiltersOpen;
  const more = ms.filtersOpen;
  const set = (change: Partial<SearchFilters>) => {
    ms.setFilters({ ...f, ...change });
  };
  const toggle = (
    key: "hasAttachment" | "unread" | "flagged",
    label: string,
    icon?: "clip" | "flag",
  ) => (
    <button
      type="button"
      className="chip-filter"
      aria-pressed={f[key]}
      onClick={() => {
        set({ [key]: !f[key] });
      }}
    >
      {icon && <Icon name={icon} size="sm" />}
      {label}
    </button>
  );
  const labels = chipLabels(f, context);
  const removeLabel = (label: string) => {
    if (label.startsWith("From:")) set({ from: "" });
    else if (label.startsWith("Sent To:")) set({ sentTo: "" });
    else if (label.startsWith("Subject:")) set({ subject: "" });
    else if (label.startsWith("Date:")) set({ date: "any", after: "", before: "" });
    else if (label.startsWith("Tag:")) {
      const name = label.slice(5);
      set({
        tagIds: f.tagIds.filter(
          (id) => (context.tags.find((t) => t.id === id)?.name ?? "Removed Tag") !== name,
        ),
      });
    } else if (label.startsWith("Folder:")) {
      const name = label.slice(8);
      set({
        folderIds: f.folderIds.filter(
          (id) => (context.folders.find((x) => x.id === id)?.name ?? "Removed Folder") !== name,
        ),
      });
    }
  };
  return (
    <>
      <div className="list-toolbar search-chips" role="toolbar" aria-label="Search Filters">
        <label className="visually-hidden" htmlFor="search-date">
          Date
        </label>
        <select
          id="search-date"
          className="select chip-select"
          value={f.date}
          onChange={(e) => {
            const date = e.target.value as DatePreset;
            if (date === "between") {
              setMore(true);
              return;
            }
            set({ date, after: "", before: "" });
          }}
        >
          {DATE_PRESETS.map((p) => (
            <option key={p.value} value={p.value}>
              {p.value === "any" ? "Date: Any Time" : p.label}
            </option>
          ))}
        </select>
        {toggle("hasAttachment", "Attachment", "clip")}
        {toggle("unread", "Unread")}
        {toggle("flagged", "Flagged", "flag")}
        {overview.tags.length > 0 && (
          <>
            <label className="visually-hidden" htmlFor="search-tag">
              Tag
            </label>
            <select
              id="search-tag"
              className="select chip-select"
              value=""
              onChange={(e) => {
                if (e.target.value !== "" && !f.tagIds.includes(e.target.value))
                  set({ tagIds: [...f.tagIds, e.target.value] });
              }}
            >
              <option value="">Tag…</option>
              {overview.tags.map((t) => (
                <option key={t.id} value={t.id}>
                  {t.name}
                </option>
              ))}
            </select>
          </>
        )}
        {labels.map((label) => (
          <span key={label} className="chip-filter chip-on">
            {label}
            <button
              type="button"
              className="tag-x"
              aria-label={`${label}, Remove Filter`}
              title="Remove Filter"
              onClick={() => {
                removeLabel(label);
              }}
            >
              <Icon name="x" size="sm" />
            </button>
          </span>
        ))}
        <span className="spacer" />
        <button
          type="button"
          className="btn btn-ghost sort-btn"
          aria-label={sort === "newest" ? "Sort: Newest First" : "Sort: Oldest First"}
          title={sort === "newest" ? "Sort: Newest First" : "Sort: Oldest First"}
          onClick={onSort}
        >
          <Icon name="sort" size="sm" />
          <span className="sort-lbl">{sort === "newest" ? "Newest" : "Oldest"}</span>
        </button>
        <button
          type="button"
          className="icon-btn"
          aria-label="More Filters"
          title="More Filters (Ctrl+Shift+F)"
          aria-haspopup="dialog"
          aria-expanded={more}
          onClick={() => {
            setMore(true);
          }}
        >
          <Icon name="filter" />
        </button>
        <button
          type="button"
          className="icon-btn"
          aria-label="Shortcut Help"
          title="Typed Shortcuts"
          aria-haspopup="dialog"
          onClick={() => {
            setHelp(true);
          }}
        >
          <Icon name="helpCircle" />
        </button>
        {onSave && (
          <button
            type="button"
            className="icon-btn"
            aria-label="Save Search"
            title="Save Search"
            onClick={onSave}
          >
            <Icon name="pin" />
          </button>
        )}
      </div>
      {help && (
        <ShortcutHelp
          onClose={() => {
            setHelp(false);
          }}
        />
      )}
    </>
  );
}

/**
 * More Filters (D10): every filter at once in a panel under the search box (not a modal:
 * the box and the results stay usable); Search fills the chips and closes it. On a phone it
 * is the Filters sheet (D30) with the fields the phone shows, and Show Results.
 */
export function MoreFilters({
  overview,
  phone = false,
  onClose,
}: {
  overview: MailboxOverview;
  /** The phone's Filters sheet instead of the panel. */
  phone?: boolean;
  onClose: () => void;
}) {
  const ms = useMailSearch();
  const uid = useId();
  const panel = useRef<HTMLDivElement>(null);
  const [words, setWords] = useState(ms?.text ?? "");
  const [f, setF] = useState<SearchFilters>(ms?.filters ?? NO_FILTERS);
  const [scope, setScope] = useState<ScopeChoice>(ms?.scope ?? { scope: "all" });
  const [problem, setProblem] = useState<string | null>(null);
  // Under the search box when there is one (the app shell); in place otherwise.
  const [host] = useState<HTMLElement | null>(() =>
    phone ? null : document.querySelector<HTMLElement>(".topbar .search-wrap"),
  );
  useLayoutEffect(() => {
    if (phone) return;
    panel.current?.querySelector<HTMLElement>("[data-autofocus]")?.focus();
  }, [phone]);
  if (!ms) return null;
  const set = (change: Partial<SearchFilters>) => {
    setF((x) => ({ ...x, ...change }));
  };
  // Closing gives the focus back to the search box (the panel opened from it or the chips).
  const close = () => {
    onClose();
    if (!phone) document.getElementById("search-input")?.focus();
  };
  const apply = () => {
    const p = filtersProblem(f);
    if (p) {
      setProblem(p);
      return;
    }
    ms.run(phone ? ms.text : words, scope, f);
    close();
  };
  const clearAll = () => {
    setF({ ...NO_FILTERS, tagIds: [], folderIds: [] });
    setProblem(null);
  };
  const text = (key: "from" | "sentTo" | "subject", label: string, hint: string, wide = false) => (
    <div className={wide ? "field wide" : "field"}>
      <label htmlFor={`${uid}-${key}`}>{label}</label>
      <input
        className="input"
        id={`${uid}-${key}`}
        value={f[key]}
        maxLength={200}
        autoComplete="off"
        placeholder={hint}
        onChange={(e) => {
          set({ [key]: e.target.value });
        }}
      />
    </div>
  );
  const check = (
    key: "hasAttachment" | "unread" | "flagged" | "includeJunkAndTrash",
    label: string,
  ) => (
    <label className="check" key={key}>
      <input
        type="checkbox"
        checked={f[key]}
        onChange={(e) => {
          set({ [key]: e.target.checked });
        }}
      />
      {label}
    </label>
  );
  const folders = overview.folders.filter((x) => !x.cannotHoldMail);
  const date = (
    <>
      <div className="field">
        <label htmlFor={`${uid}-date`}>Date</label>
        <select
          className="select"
          id={`${uid}-date`}
          value={f.date}
          onChange={(e) => {
            set({ date: e.target.value as DatePreset });
          }}
        >
          {DATE_PRESETS.map((p) => (
            <option key={p.value} value={p.value}>
              {p.label}
            </option>
          ))}
        </select>
      </div>
      {f.date === "between" && (
        <div className="field wide">
          <label htmlFor={`${uid}-after`}>First Day</label>
          <input
            className="input"
            type="date"
            id={`${uid}-after`}
            value={f.after}
            onChange={(e) => {
              set({ after: e.target.value });
            }}
          />
          <label htmlFor={`${uid}-before`}>Last Day</label>
          <input
            className="input"
            type="date"
            id={`${uid}-before`}
            value={f.before}
            onChange={(e) => {
              set({ before: e.target.value });
            }}
          />
        </div>
      )}
    </>
  );
  const tag = (
    <div className="field">
      <label htmlFor={`${uid}-tag`}>Tag</label>
      <select
        className="select"
        id={`${uid}-tag`}
        value={f.tagIds[0] ?? ""}
        onChange={(e) => {
          set({ tagIds: e.target.value === "" ? [] : [e.target.value] });
        }}
      >
        <option value="">Any Or None</option>
        {overview.tags.map((t) => (
          <option key={t.id} value={t.id}>
            {t.name}
          </option>
        ))}
      </select>
    </div>
  );
  const folder = (
    <div className="field">
      <label htmlFor={`${uid}-folder`}>Folder</label>
      <select
        className="select"
        id={`${uid}-folder`}
        value={f.folderIds[0] ?? ""}
        onChange={(e) => {
          set({ folderIds: e.target.value === "" ? [] : [e.target.value] });
        }}
      >
        <option value="">Any Folder</option>
        {folders.map((x) => (
          <option key={x.id} value={x.id}>
            {x.name}
            {overview.accounts.length > 1
              ? ` · ${overview.accounts.find((a) => a.id === x.accountId)?.address ?? ""}`
              : ""}
          </option>
        ))}
      </select>
    </div>
  );
  const problemLine = problem && (
    <p className="help wide" role="alert">
      {problem}
    </p>
  );

  if (phone)
    return (
      <Sheet title="Filters" onClose={onClose} full className="sheet--filters">
        {text("from", "From", "Name or address")}
        {text("sentTo", "Sent To", "Name or address")}
        {date}
        <div className="ph-2col">
          {tag}
          {folder}
        </div>
        {check("hasAttachment", "Has Attachment")}
        {check("unread", "Unread")}
        {check("includeJunkAndTrash", "Include Junk And Trash")}
        {problemLine}
        <div className="ph-foot">
          <button type="button" className="btn btn-secondary" onClick={clearAll}>
            Clear All
          </button>
          <button type="button" className="btn btn-primary" onClick={apply}>
            Show Results
          </button>
        </div>
      </Sheet>
    );

  // Search In: All Accounts, one account, or the folder searched now.
  const scopeValue =
    scope.scope === "all"
      ? "all"
      : scope.scope === "folder"
        ? "folder"
        : `a:${scope.accountId ?? ""}`;
  const folderScope =
    scope.scope === "folder"
      ? scope
      : ms.place.folderId
        ? { scope: "folder" as const, folderId: ms.place.folderId, accountId: ms.place.accountId }
        : null;
  const searchIn = (
    <div className="field">
      <label htmlFor={`${uid}-in`}>Search In</label>
      <select
        className="select"
        id={`${uid}-in`}
        value={scopeValue}
        onChange={(e) => {
          const v = e.target.value;
          if (v === "all") setScope({ scope: "all" });
          else if (v === "folder" && folderScope) setScope(folderScope);
          else setScope({ scope: "account", accountId: v.slice(2) });
        }}
      >
        <option value="all">All Accounts</option>
        {overview.accounts.map((a) => (
          <option key={a.id} value={`a:${a.id}`}>
            {a.address}
          </option>
        ))}
        {folderScope && <option value="folder">{scopeLabel(folderScope, overview)}</option>}
      </select>
    </div>
  );
  const body = (
    <div
      ref={panel}
      className={host ? "adv" : "adv adv--inline"}
      role="dialog"
      aria-labelledby={`${uid}-title`}
      onKeyDown={(e) => {
        // Keys meant for the panel never reach the mail window's shortcuts.
        e.stopPropagation();
        if (e.key === "Escape") {
          e.preventDefault();
          close();
        }
      }}
    >
      <div className="adv-head">
        <h2 id={`${uid}-title`}>More Filters</h2>
        <button type="button" className="icon-btn" aria-label="Close" onClick={close}>
          <Icon name="x" />
        </button>
      </div>
      <div className="adv-body">
        <div className="field wide">
          <label htmlFor={`${uid}-words`}>Words</label>
          <input
            className="input"
            id={`${uid}-words`}
            value={words}
            maxLength={200}
            autoComplete="off"
            data-autofocus
            onChange={(e) => {
              setWords(e.target.value);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                apply();
              }
            }}
          />
        </div>
        {text("from", "From", "Name or address")}
        {text("sentTo", "Sent To", "Name or address")}
        {text("subject", "Subject Has", "Words in the subject only", true)}
        {date}
        {tag}
        {searchIn}
        {folder}
        <div className="wide checks">
          {check("hasAttachment", "Has Attachment")}
          {check("unread", "Unread")}
          {check("flagged", "Flagged")}
          {check("includeJunkAndTrash", "Include Junk And Trash")}
        </div>
        {problemLine}
      </div>
      <div className="adv-foot">
        <button type="button" className="link-btn" onClick={clearAll}>
          Clear All
        </button>
        <span className="spacer" />
        <button type="button" className="btn btn-ghost" onClick={close}>
          Cancel
        </button>
        <button type="button" className="btn btn-primary" onClick={apply}>
          <Icon name="search" size="sm" />
          Search
        </button>
      </div>
    </div>
  );
  return host ? createPortal(body, host) : body;
}

function ShortcutHelp({ onClose }: { onClose: () => void }) {
  const uid = useId();
  return (
    <Modal titleId={`${uid}-title`} onClose={onClose}>
      <h2 className="dlg-title" id={`${uid}-title`} tabIndex={-1}>
        Typed Shortcuts
      </h2>
      <div className="dlg-body">
        <p className="dlg-text">
          Type one in the search box; a space or Enter after it turns it into a filter. Anything
          else stays plain words: OR, NOT, quotes and wildcards are searched as text.
        </p>
        <table className="ops">
          <thead>
            <tr>
              <th scope="col">Type</th>
              <th scope="col">Finds</th>
            </tr>
          </thead>
          <tbody>
            {SHORTCUTS.map((s) => (
              <tr key={s.text}>
                <td>
                  <code>{s.text}</code>
                </td>
                <td>{s.means}</td>
              </tr>
            ))}
          </tbody>
        </table>
        <p className="dlg-text">
          Keys: Ctrl+K or / goes to the search box, Alt+Down chooses where it searches, Ctrl+Shift+F
          opens More Filters, Ctrl+. and Ctrl+, open the next and previous result.
        </p>
      </div>
      <div className="acts">
        <button type="button" className="btn btn-primary" data-autofocus onClick={onClose}>
          Close
        </button>
      </div>
    </Modal>
  );
}

// ---------------------------------------------------------------------------
// Notes, the end line and No Results (D17–D21)
// ---------------------------------------------------------------------------

const time = noteTime;

/** A note per account whose copy is incomplete or old (D19, D20). Never silent. */
export function SearchNotes({
  accounts,
  overview,
  onSync,
}: {
  accounts: SearchedAccount[] | undefined;
  overview: MailboxOverview;
  onSync?: (() => void) | undefined;
}) {
  const notes = (accounts ?? []).flatMap((a) => {
    const address = overview.accounts.find((x) => x.id === a.accountId)?.address ?? "An account";
    if (a.syncState === "password_needed")
      return [
        {
          id: a.accountId,
          alert: true,
          text: `${address}: the mail server no longer accepts its password. Results may be missing newer mail${a.lastSynced ? ` (synced up to ${time(a.lastSynced)})` : ""}.`,
        },
      ];
    if (a.syncState === "cannot_connect")
      return [
        {
          id: a.accountId,
          alert: true,
          text: `${address}: the mail server could not be reached. Results may be missing newer mail${a.lastSynced ? ` (synced up to ${time(a.lastSynced)})` : ""}.`,
        },
      ];
    // How much is listed while the mail server holds more (D20): its count from SELECT.
    const stored = a.storedMessages ?? 0;
    const onServer = a.serverMessages ?? null;
    // A few messages apart (marked deleted, arriving now) is not worth a note once synced.
    const missing = onServer === null ? 0 : onServer - stored;
    if (
      onServer !== null &&
      missing > 0 &&
      (a.unsyncedFolders > 0 || missing > Math.max(20, onServer * 0.02))
    )
      return [
        {
          id: a.accountId,
          alert: false,
          text: `${address}${a.unsyncedFolders > 0 ? " is still on its first sync" : ""}: ${stored.toLocaleString("en-US")} of about ${onServer.toLocaleString("en-US")} messages listed. Older mail from this account is not found yet.`,
        },
      ];
    if (a.unsyncedFolders > 0)
      return [
        {
          id: a.accountId,
          alert: false,
          text: `${address}: ${String(a.unsyncedFolders)} of ${String(a.folders)} folders are not synced yet. Their mail is not searched until they are.`,
        },
      ];
    return [];
  });
  if (notes.length === 0) return null;
  return (
    <>
      {notes.map((n) => (
        <div
          key={n.id}
          className={n.alert ? "list-note warn" : "list-note"}
          role={n.alert ? "alert" : "status"}
        >
          <Icon name={n.alert ? "alert" : "info"} size="sm" />
          <div>
            {n.text}
            {onSync && (
              <div className="acts-row">
                <button type="button" className="link-btn" onClick={onSync}>
                  Sync Now
                </button>
              </div>
            )}
          </div>
        </div>
      ))}
    </>
  );
}

/** What No Results says (D21): what was searched, where, what is not, and ways on. */
export function NoResults({
  text,
  scopeText,
  filtered,
  onClearFilters,
  onJunkAndTrash,
  serverSearch,
}: {
  text: string;
  scopeText: string;
  filtered: boolean;
  onClearFilters: () => void;
  onJunkAndTrash?: (() => void) | undefined;
  serverSearch: ReactNode;
}) {
  return (
    <div className="list-empty" role="status">
      <Icon name="search" size="lg" />
      <h3>Nothing Found</h3>
      <p>
        Nothing in your synced mail
        {text.trim() !== "" ? ` matches “${text.trim()}”` : " matches these filters"} in {scopeText}
        . Searched: subjects, people, attachment names, the start of each message, and the whole
        text of messages already opened. Not searched: the rest of messages never opened, what is
        inside attachments{onJunkAndTrash ? ", Junk and Trash" : ""}.
      </p>
      <div className="acts-row">
        {onJunkAndTrash && (
          <button type="button" className="btn btn-secondary" onClick={onJunkAndTrash}>
            Search Junk And Trash Too
          </button>
        )}
        {filtered && (
          <button type="button" className="btn btn-secondary" onClick={onClearFilters}>
            Clear Filters
          </button>
        )}
      </div>
      {serverSearch}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Search On The Mail Server (D22, D23)
// ---------------------------------------------------------------------------

type ServerRun =
  | { kind: "idle" }
  | { kind: "running"; account: string; done: number; of: number }
  | {
      kind: "done";
      found: { accountId: string; result: ServerSearchWire }[];
      failed: { accountId: string; message: string }[];
      stopped: boolean;
    };

/** A hit as the reader opens it: its stored conversation, shown with what the hit says. */
function hitConversation(h: ServerSearchHitWire, conversationId: string): Conversation {
  const people = h.from.map((a) => ({
    name: a.name?.trim() || a.address,
    address: a.address,
    avatarColor: 1 as const,
  }));
  return {
    id: conversationId,
    accountId: h.accountId,
    folderId: h.folderId,
    subject: h.subject ?? "(No Subject)",
    participants: people,
    lastDate: new Date((h.date ?? h.received ?? 0) * 1000),
    snippet: h.snippet ?? "",
    messageCount: 1,
    unread: h.unread,
    flagged: h.flagged,
    hasAttachments: h.hasAttachments,
    tagIds: [],
  };
}

/** One account after another in the scope, never by itself; Stop ends it at once. */
export function ServerSearch({
  source,
  overview,
  text,
  scope,
  filters,
  offline,
  listed,
  onOpen,
}: {
  source: MailSource;
  overview: MailboxOverview;
  text: string;
  scope: ScopeChoice;
  filters: SearchFilters;
  offline: boolean;
  /** Conversation ids already in the results (their hits join them). */
  listed: ReadonlySet<string>;
  /** Opens a hit's conversation in the reader (one not downloaded is fetched first). */
  onOpen?: ((conversation: Conversation) => void) | undefined;
}) {
  const [run, setRun] = useState<ServerRun>({ kind: "idle" });
  // Stop: the account being searched finishes, no other starts.
  const stopped = useRef(false);
  // The hit being fetched from the mail server, and why the last one could not open.
  const [opening, setOpening] = useState<string | null>(null);
  const [openProblem, setOpenProblem] = useState<string | null>(null);
  if (!source.searchServer) return null;
  const openHit = async (h: ServerSearchHitWire, key: string) => {
    if (!onOpen || opening !== null) return;
    setOpenProblem(null);
    let conversationId = h.conversationId ?? null;
    if (!h.messageId || !conversationId) {
      const fetchHit = source.openServerHit?.bind(source);
      if (!fetchHit) return;
      setOpening(key);
      try {
        const opened = await fetchHit({
          folderId: h.folderId,
          uidvalidity: h.uidvalidity,
          uid: h.uid,
        });
        conversationId = opened.conversationId;
        // Stored now: the row loses its On Server tag.
        setRun((r) =>
          r.kind === "done"
            ? {
                ...r,
                found: r.found.map((f) => ({
                  ...f,
                  result: {
                    ...f.result,
                    hits: f.result.hits.map((x) =>
                      x === h
                        ? {
                            ...x,
                            messageId: opened.messageId,
                            conversationId: opened.conversationId,
                          }
                        : x,
                    ),
                  },
                })),
              }
            : r,
        );
      } catch (err) {
        setOpenProblem(err instanceof Error ? err.message : String(err));
        return;
      } finally {
        setOpening(null);
      }
    }
    onOpen(hitConversation(h, conversationId));
  };
  const problem = offline
    ? "Search On The Mail Server needs a connection."
    : serverSearchProblem(filters);
  const accounts =
    scope.scope === "all"
      ? overview.accounts.map((a) => a.id)
      : scope.accountId
        ? [scope.accountId]
        : [];
  const start = async () => {
    const searchServer = source.searchServer?.bind(source);
    if (!searchServer) return;
    stopped.current = false;
    const found: { accountId: string; result: ServerSearchWire }[] = [];
    const failed: { accountId: string; message: string }[] = [];
    const range = dateRange(filters, source.now());
    const day = (s: number) => dayText(new Date(s * 1000));
    // Read through a function: Stop changes it while the requests run.
    const wasStopped = () => stopped.current;
    for (const [i, accountId] of accounts.entries()) {
      if (wasStopped()) break;
      setRun({
        kind: "running",
        account: overview.accounts.find((a) => a.id === accountId)?.address ?? "",
        done: i,
        of: accounts.length,
      });
      try {
        const result = await searchServer({
          accountId,
          ...(scope.scope === "folder" && scope.folderId ? { folderId: scope.folderId } : {}),
          ...(filters.includeJunkAndTrash ? { includeJunkAndTrash: true } : {}),
          ...(text.trim() !== "" ? { q: text.trim() } : {}),
          ...(filters.from.trim() !== "" ? { from: filters.from.trim() } : {}),
          ...(filters.sentTo.trim() !== "" ? { sentTo: filters.sentTo.trim() } : {}),
          ...(filters.subject.trim() !== "" ? { subject: filters.subject.trim() } : {}),
          ...(range.after !== undefined ? { since: day(range.after) } : {}),
          ...(range.before !== undefined ? { before: day(range.before) } : {}),
          ...(filters.unread ? { unread: true } : {}),
          ...(filters.flagged ? { flagged: true } : {}),
        });
        found.push({ accountId, result });
      } catch (err) {
        failed.push({ accountId, message: err instanceof Error ? err.message : String(err) });
      }
    }
    setRun({ kind: "done", found, failed, stopped: wasStopped() });
  };
  const hits: ServerSearchHitWire[] =
    run.kind === "done" ? run.found.flatMap((f) => f.result.hits) : [];
  const fresh = hits.filter((h) => !h.conversationId || !listed.has(h.conversationId));
  const folderName = (id: string) => overview.folders.find((f) => f.id === id)?.name ?? "A folder";
  return (
    <section className="server-search" aria-label="Search On The Mail Server">
      {run.kind === "running" ? (
        <p className="meta" role="status">
          <Icon name="loader" size="sm" className="spin" /> Searching {run.account} on the mail
          server ({String(run.done + 1)} of {String(run.of)})…{" "}
          <button
            type="button"
            className="btn btn-ghost"
            onClick={() => {
              stopped.current = true;
            }}
          >
            <Icon name="stop" size="sm" />
            Stop
          </button>
        </p>
      ) : (
        <>
          <button
            type="button"
            className="btn btn-secondary"
            disabled={problem !== null || accounts.length === 0}
            aria-describedby={problem ? "server-search-why" : undefined}
            onClick={() => {
              void start();
            }}
          >
            <Icon name="server" size="sm" />
            Search On The Mail Server
          </button>
          {problem ? (
            <p className="help" id="server-search-why">
              {problem}
            </p>
          ) : (
            <p className="help">
              Finds words in the whole text of messages never opened. Takes up to a minute per
              account and only reads.
              {filters.date !== "any"
                ? " Dates there are the day the mail server received a message."
                : ""}
            </p>
          )}
        </>
      )}
      {run.kind === "done" && (
        <div role="status">
          <p className="meta">
            {fresh.length === 0
              ? "Nothing more found on the mail server."
              : `${String(fresh.length)} more found on the mail server.`}
            {run.stopped ? " Stopped: not every account was searched." : ""}
            {run.found.some((f) => f.result.folders.some((x) => x.outcome === "not_supported"))
              ? " The mail server cannot search for some of these letters."
              : run.found.some((f) => !f.result.complete)
                ? " Partly searched: some folders took too long or were refused."
                : ""}
            {run.found.some((f) => f.result.more)
              ? " More matched than are listed: add words or filters."
              : ""}
          </p>
          {run.failed.map((f) => (
            <p key={f.accountId} className="help" role="alert">
              {overview.accounts.find((a) => a.id === f.accountId)?.address ?? "An account"}:{" "}
              {f.message}
            </p>
          ))}
          {fresh.length > 0 && (
            <ul className="server-hits">
              {fresh.map((h) => {
                const key = `${h.folderId}-${String(h.uidvalidity)}-${String(h.uid)}`;
                const label = `${h.subject ?? "(No Subject)"}, from ${h.from[0]?.name ?? h.from[0]?.address ?? "unknown"}, in ${folderName(h.folderId)}${h.messageId ? "" : ", on the mail server, not downloaded yet"}`;
                const body = (
                  <>
                    <span className="server-hits__subject">{h.subject ?? "(No Subject)"}</span>
                    <span className="meta">
                      {h.from[0]?.name ?? h.from[0]?.address ?? ""} · {folderName(h.folderId)}
                      {h.date ? ` · ${new Date(h.date * 1000).toLocaleDateString()}` : ""}
                    </span>
                    {!h.messageId && (
                      <span className="pill-warn">
                        <Icon name="server" size="sm" />
                        On Server
                      </span>
                    )}
                    {opening === key && (
                      <span className="meta" role="status">
                        <Icon name="loader" size="sm" className="spin" /> Fetching…
                      </span>
                    )}
                  </>
                );
                return (
                  <li key={key}>
                    {onOpen && (h.messageId || source.openServerHit) ? (
                      <button
                        type="button"
                        className="server-hits__open"
                        aria-label={label}
                        disabled={opening !== null || (offline && !h.messageId)}
                        onClick={() => {
                          void openHit(h, key);
                        }}
                      >
                        {body}
                      </button>
                    ) : (
                      <div aria-label={label}>{body}</div>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
          {openProblem && (
            <p className="help" role="alert">
              {openProblem}
            </p>
          )}
          {fresh.some((h) => !h.messageId) && (
            <p className="help">
              Those marked On Server are not downloaded yet; they open after a short fetch and are
              stored at the next sync.
            </p>
          )}
        </div>
      )}
    </section>
  );
}

// ---------------------------------------------------------------------------
// Result N Of M (D16)
// ---------------------------------------------------------------------------

export function ResultNav({
  list,
  openId,
  onOpen,
}: {
  list: Conversation[];
  openId: string | null;
  onOpen: (id: string) => void;
}) {
  const i = list.findIndex((c) => c.id === openId);
  if (i < 0) return null;
  const prev = list[i - 1];
  const next = list[i + 1];
  return (
    <div className="res-nav" role="group" aria-label="Search Results">
      <span className="meta" id="result-nav-pos">
        Result {String(i + 1)} Of {String(list.length)}
      </span>
      <button
        type="button"
        className="icon-btn"
        aria-label="Previous Result"
        title="Previous Result (Ctrl+,)"
        disabled={!prev}
        onClick={() => {
          if (prev) onOpen(prev.id);
        }}
      >
        <Icon name="arrowUp" size="sm" />
      </button>
      <button
        type="button"
        className="icon-btn"
        aria-label="Next Result"
        title="Next Result (Ctrl+.)"
        disabled={!next}
        onClick={() => {
          if (next) onOpen(next.id);
        }}
      >
        <Icon name="arrowDown" size="sm" />
      </button>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Save Search (D24)
// ---------------------------------------------------------------------------

export function SaveSearchDialog({
  overview,
  source,
  onClose,
}: {
  overview: MailboxOverview;
  source: MailSource;
  onClose: (saved: string | null) => void;
}) {
  const ms = useMailSearch();
  const uid = useId();
  const context = filterContextOf(overview);
  const [name, setName] = useState(() =>
    ms ? suggestName(ms.text, ms.filters, context) : "Saved Search",
  );
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  if (!ms || !source.createSavedSearch) return null;
  const create = source.createSavedSearch.bind(source);
  const save = async () => {
    if (name.trim() === "") {
      setProblem("Type a name for the search.");
      return;
    }
    setBusy(true);
    setProblem(null);
    try {
      const saved = await create(name.trim(), savedQuery(ms.text, ms.scope, ms.filters, context));
      ms.savedChanged();
      ms.setSavedId(saved.id);
      onClose(saved.name);
    } catch (err) {
      setProblem(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  };
  return (
    <Modal
      titleId={`${uid}-title`}
      onClose={() => {
        if (!busy) onClose(null);
      }}
    >
      <h2 className="dlg-title" id={`${uid}-title`} tabIndex={-1}>
        Save Search
      </h2>
      <form
        className="dlg-body"
        onSubmit={(e) => {
          e.preventDefault();
          void save();
        }}
      >
        <p className="dlg-text">
          Saved with your WeMailIt settings: the words, filters and where it searches, never the
          results. It runs again each time you choose it under Saved Searches.
        </p>
        <div className="field">
          <label htmlFor={`${uid}-name`}>Name</label>
          <input
            className="input"
            id={`${uid}-name`}
            value={name}
            maxLength={60}
            data-autofocus
            disabled={busy}
            aria-invalid={problem !== null ? true : undefined}
            aria-describedby={problem ? `${uid}-problem` : undefined}
            onChange={(e) => {
              setName(e.target.value);
            }}
          />
          {problem && (
            <p className="help" id={`${uid}-problem`} role="alert">
              {problem}
            </p>
          )}
        </div>
      </form>
      <div className="acts">
        <button
          type="button"
          className="btn btn-secondary"
          disabled={busy}
          onClick={() => {
            onClose(null);
          }}
        >
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-primary"
          disabled={busy}
          onClick={() => {
            void save();
          }}
        >
          <Icon name={busy ? "loader" : "check"} size="sm" className={busy ? "spin" : ""} />
          Save
        </button>
      </div>
    </Modal>
  );
}
