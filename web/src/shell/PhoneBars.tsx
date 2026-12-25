import {
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type RefObject,
} from "react";

import { clock } from "../mail/format.ts";
import type { SourceStatus } from "../mail/model.ts";
import { MAX_SEARCH_CHARS } from "../mail/searchText.ts";
import { Icon } from "../ui/Icon.tsx";
import { InertButton } from "../ui/Inert.tsx";
import type { PasswordNeeded, SyncControl } from "./SyncChip.tsx";
import { SEND_AND_RECEIVE, sendReceiveTip, serverLabel } from "./syncLabel.ts";
import type { DrawerButton, SearchBox } from "./TopBar.tsx";

/**
 * What the app shell hands the mail window for the phone layout's own bars: the drawer's
 * Folders button, search, Sync and "Password Needed".
 */
export interface PhoneChrome {
  drawer: DrawerButton;
  /** Without it (a source that cannot search) Search is "Not Available Yet". */
  search: SearchBox | undefined;
  searchOpen: boolean;
  onOpenSearch: () => void;
  /** Back from the search screen: ends the search. */
  onCloseSearch: () => void;
  sync: SyncControl | undefined;
  password: PasswordNeeded | undefined;
}

/**
 * The phone list's app bar: Folders, Search and Sync, and under them the folder as a
 * headline with what waits in it. `note`: the account, small.
 */
export function PhoneAppBar({
  chrome,
  title,
  sub,
  note,
  status,
}: {
  chrome: PhoneChrome;
  title: string;
  sub: string;
  note: string;
  status: SourceStatus;
}) {
  return (
    <header className="appbar appbar--headline">
      <button
        type="button"
        className="icon-btn tap"
        aria-label="Folders"
        aria-haspopup="dialog"
        aria-expanded={chrome.drawer.open}
        onClick={chrome.drawer.onOpen}
      >
        <Icon name="menu" size="lg" />
      </button>
      <div className="appbar-title">
        <h2 id="list-title">{title}</h2>
        {sub && <span className="appbar-sub">{sub}</span>}
        {note && <span className="appbar-note">{note}</span>}
      </div>
      {chrome.search ? (
        <button
          type="button"
          className="icon-btn tap"
          aria-label="Search"
          aria-keyshortcuts="Control+K"
          onClick={chrome.onOpenSearch}
        >
          <Icon name="search" size="lg" />
        </button>
      ) : (
        <InertButton label="Search" className="icon-btn tap">
          <Icon name="search" size="lg" />
        </InertButton>
      )}
      <SyncButton status={status} sync={chrome.sync} />
    </header>
  );
}

/** Send And Receive as an icon: it turns while a sync runs; the words are in the status line. */
function SyncButton({ status, sync }: { status: SourceStatus; sync: SyncControl | undefined }) {
  if (status.state === "sample")
    return (
      <InertButton label={SEND_AND_RECEIVE} className="icon-btn tap">
        <Icon name="refresh" size="lg" />
      </InertButton>
    );
  if (status.state === "offline" || !sync)
    return (
      <button
        type="button"
        className="icon-btn tap"
        aria-label={SEND_AND_RECEIVE}
        title={status.state === "offline" ? "Offline: Sync Is Not Possible Now" : SEND_AND_RECEIVE}
        disabled
      >
        <Icon name="refresh" size="lg" />
      </button>
    );
  const busy = sync.state.kind === "syncing";
  // Syncing by itself: the icon turns, and Sync can still be pressed (offline: it tries
  // once).
  const turning = !busy && sync.background?.running === true;
  return (
    <button
      type="button"
      className="icon-btn tap sync-btn"
      aria-label={turning ? `${SEND_AND_RECEIVE}. Syncing by itself now` : SEND_AND_RECEIVE}
      title={sendReceiveTip(sync)}
      aria-busy={busy ? true : undefined}
      disabled={busy}
      onClick={sync.onSync}
    >
      <Icon name="refresh" size="lg" className={busy || turning ? "spin" : ""} />
    </button>
  );
}

/**
 * The line above the phone's list (view 1): how many are listed and unread, and the sync
 * chip's words. When the sync warns, a tap shows the reason in a strip; "Password
 * Needed" offers Change Password and Sync Again there.
 */
export function StatusLine({
  status,
  sync,
  password,
  listed,
  unread,
}: {
  status: SourceStatus;
  sync: SyncControl | undefined;
  password: PasswordNeeded | undefined;
  listed: number | null;
  unread: number;
}) {
  const [open, setOpen] = useState(false);
  const stripId = useId();
  const counts =
    listed === null
      ? ""
      : `${String(listed)} ${listed === 1 ? "Conversation" : "Conversations"}${unread > 0 ? ` · ${String(unread)} Unread` : ""}`;
  let words: string;
  let problem: string | null = null;
  let warn = false;
  const failing = sync?.background?.problems.filter((p) => p.problem === "not_synced") ?? [];
  const addressOf = (id: string) => sync?.accounts?.find((a) => a.id === id)?.address ?? id;
  if (status.state === "sample") words = "Sample Data";
  else if (status.state === "offline" || sync?.online === false)
    words = status.lastSync ? `Offline · Synced ${clock(status.lastSync)}` : "Offline";
  else if (status.state === "server" && sync) {
    if (password && sync.state.kind !== "syncing") {
      words = "Password Needed";
      warn = true;
      problem = `The mail server no longer accepts the saved password for ${password.email}.${
        password.othersSyncedAt
          ? ` Your other accounts synced at ${clock(password.othersSyncedAt)}.`
          : ""
      } Mail already downloaded is still here.`;
    } else if (failing.length > 0 && sync.state.kind !== "syncing") {
      words = `${String(failing.length)} ${failing.length === 1 ? "Account Not Synced" : "Accounts Not Synced"}`;
      warn = true;
      problem = failing
        .map(
          (p) =>
            `${addressOf(p.accountId)}: could not connect to the mail server.${p.nextTry ? ` WeMailIt tries again at ${clock(p.nextTry)}.` : ""}`,
        )
        .join(" ");
    } else {
      const label = serverLabel(status, sync.state);
      words = label.text;
      problem = label.problem ?? null;
      warn = problem !== null;
    }
  } else words = status.lastSync ? `Synced · ${clock(status.lastSync)}` : "Not Synced Yet";

  // Only the sync words are announced (a sync finished, failed, went offline); the
  // counts change with every list change and are read with the list itself.
  const text = (
    <>
      {counts}
      {counts && words ? " · " : ""}
      <span role="status">{words}</span>
    </>
  );
  return (
    <div className="status-line-wrap">
      {problem ? (
        <button
          type="button"
          className={warn ? "status-line warn" : "status-line"}
          aria-expanded={open}
          aria-controls={stripId}
          onClick={() => {
            setOpen((o) => !o);
          }}
        >
          <Icon name={password ? "key" : "alert"} size="sm" />
          {text}
        </button>
      ) : (
        <p className="status-line">{text}</p>
      )}
      {problem && open && (
        <div className="status-strip" id={stripId} role="region" aria-label={words}>
          <p>{problem}</p>
          {!password && sync && (
            <div className="acts">
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => {
                  setOpen(false);
                  sync.onSync();
                }}
              >
                <Icon name="refresh" size="sm" />
                Sync Again
              </button>
            </div>
          )}
          {password && sync && (
            <div className="acts">
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => {
                  setOpen(false);
                  password.onChangePassword();
                }}
              >
                <Icon name="key" size="sm" />
                Change Password
              </button>
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => {
                  setOpen(false);
                  sync.onSync();
                }}
              >
                <Icon name="refresh" size="sm" />
                Sync Again
              </button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

/**
 * The search screen's bar (view 7): Back, the search field with the keyboard open, and
 * Clear. Back ends the search; the keyboard's Search key searches at once and closes the
 * keyboard; Clear empties the field and keeps the keyboard.
 */
export function PhoneSearchBar({
  chrome,
  id = "phone-search",
  inputRef,
}: {
  chrome: Pick<PhoneChrome, "search" | "onCloseSearch">;
  /** The field's id (Calendar's search screen has its own). */
  id?: string;
  /** Calendar: the field, so Up from the first result comes back to it. */
  inputRef?: RefObject<HTMLInputElement | null>;
}) {
  const search = chrome.search;
  const own = useRef<HTMLInputElement>(null);
  const input = inputRef ?? own;
  useLayoutEffect(() => {
    input.current?.focus();
  }, [input]);
  if (!search) return null;
  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.nativeEvent.isComposing) return;
    // Mail: the arrow keys and Enter in the suggestions first (D30).
    if (search.onKey?.(e)) return;
    if (e.altKey || e.ctrlKey || e.metaKey) return;
    if (e.key === "Enter") {
      e.preventDefault();
      search.onSubmit();
      e.currentTarget.blur();
    } else if (e.key === "Escape") {
      e.preventDefault();
      chrome.onCloseSearch();
    } else if (e.key === "ArrowDown" && search.onDown) {
      e.preventDefault();
      search.onDown();
    }
  };
  return (
    <>
      <header className="appbar appbar--search" role="search">
        <button
          type="button"
          className="icon-btn tap"
          aria-label="Back"
          title="Back"
          onClick={chrome.onCloseSearch}
        >
          <Icon name="arrowLeft" size="lg" />
        </button>
        <label className="visually-hidden" htmlFor={id}>
          {search.label ?? "Search All Mail"}
        </label>
        <input
          ref={input}
          id={id}
          className="appbar-search"
          type="search"
          enterKeyHint="search"
          placeholder={search.placeholder ?? "Search Mail"}
          aria-controls={search.expanded ? "search-pop" : search.controls}
          {...(search.popup !== undefined
            ? {
                "aria-autocomplete": "list" as const,
                "aria-activedescendant": search.expanded ? search.activeId : undefined,
              }
            : {})}
          onFocus={search.onFocus}
          onBlur={search.onBlur}
          autoComplete="off"
          autoCapitalize="off"
          autoCorrect="off"
          spellCheck={false}
          maxLength={MAX_SEARCH_CHARS}
          value={search.value}
          onChange={(e) => {
            search.onChange(e.target.value);
          }}
          onKeyDown={onKeyDown}
        />
        {search.value !== "" && (
          <button
            type="button"
            className="icon-btn tap"
            aria-label="Clear Search"
            onClick={() => {
              search.onChange("");
              input.current?.focus();
            }}
          >
            <Icon name="x" size="lg" />
          </button>
        )}
        {/* Mail: the scope (search.html D30), as in the wide top bar. */}
        {search.extra && <span className="search-wrap phone-scope">{search.extra}</span>}
        {search.onFilters && (
          <button
            type="button"
            className="icon-btn tap"
            aria-label="Filters"
            title="Filters"
            aria-haspopup="dialog"
            aria-expanded={search.filtersOpen ?? false}
            onClick={search.onFilters}
          >
            <Icon name="filter" size="lg" />
          </button>
        )}
      </header>
      {/* Mail: recent searches and suggestions under the bar while typing (D30). */}
      {search.expanded && search.popup && <div className="phone-search-pop">{search.popup}</div>}
    </>
  );
}
