/**
 * The mail search as the app shell keeps it (design/mockups/search.html): the box's words,
 * the typed shortcuts read into filters, the scope, the suggestions under the box (recent
 * searches, people, Search Contacts and Search Events) and the shared state the mail view,
 * the chips and the folder pane's saved searches use.
 */

import { useCallback, useEffect, useMemo, useState, type KeyboardEvent } from "react";

import type { SearchBox } from "../shell/TopBar.tsx";
import { Icon } from "../ui/Icon.tsx";
import { ScopeButton } from "./MailSearch.tsx";
import {
  filterContextOf,
  type MailSearch,
  type SearchPerson,
  type SearchPlace,
} from "./mailSearchContext.ts";
import type { MailboxOverview } from "./model.ts";
import {
  addRecentSearch,
  clearRecentSearches,
  recentSearches,
  recentSearchesOn,
  removeRecentSearch,
} from "./recentSearches.ts";
import {
  filtersSet,
  NO_FILTERS,
  readShortcuts,
  type ScopeChoice,
  type SearchFilters,
} from "./searchFilters.ts";

/** People suggested at most (D5). */
export const MAX_PEOPLE = 4;

type Option =
  | { id: string; kind: "recent"; text: string }
  | { id: string; kind: "person"; name: string; address: string; as: "from" | "sentTo" }
  | { id: string; kind: "contacts" | "events"; text: string };

interface ShellOptions {
  overview: MailboxOverview | undefined;
  /** Whose recent searches (the signed-in person; the desktop app has one). */
  person: string;
  /** The words wait this long after typing (ms). */
  debounceMs: number;
  /** Mail is shown (typing in the box switches to it). */
  onShowMail: () => void;
  /** Search Contacts and Search Events with the same words (absent: no row). */
  onSearchContacts?: ((text: string) => void) | undefined;
  onSearchEvents?: ((text: string) => void) | undefined;
}

export interface MailSearchShell {
  ms: MailSearch;
  box: SearchBox;
  /** What the filters announce ("Filter added: from priya"). */
  announce: string;
}

/** The suggestions shown for what is typed (exported for tests). */
export function optionsFor(
  typed: string,
  person: string,
  people: SearchPerson[],
  contacts: boolean,
  events: boolean,
): Option[] {
  const t = typed.trim();
  if (t === "")
    return recentSearchesOn(person)
      ? recentSearches(person).map((r, i) => ({
          id: `sugg-r${String(i)}`,
          kind: "recent",
          text: r.text,
        }))
      : [];
  const last = (t.split(/\s+/u).pop() ?? "").toLowerCase();
  const out: Option[] = [];
  if (last.length >= 2 && !last.includes(":")) {
    const seen = new Set<string>();
    for (const p of people) {
      const a = p.address.toLowerCase();
      if (seen.has(a)) continue;
      if (p.name.toLowerCase().includes(last) || a.includes(last)) {
        seen.add(a);
        // As From, and as Sent To for someone the person wrote to (D5).
        for (const as of p.sentTo ? (["from", "sentTo"] as const) : (["from"] as const)) {
          if (out.length >= MAX_PEOPLE) break;
          out.push({
            id: `sugg-p${String(out.length)}`,
            kind: "person",
            name: p.name,
            address: p.address,
            as,
          });
        }
        if (out.length >= MAX_PEOPLE) break;
      }
    }
  }
  if (contacts) out.push({ id: "sugg-contacts", kind: "contacts", text: t });
  if (events) out.push({ id: "sugg-events", kind: "events", text: t });
  return out;
}

export function useMailSearchShell({
  overview,
  person,
  debounceMs,
  onShowMail,
  onSearchContacts,
  onSearchEvents,
}: ShellOptions): MailSearchShell {
  const [typed, setTyped] = useState("");
  const [text, setText] = useState("");
  const [filters, setFiltersState] = useState<SearchFilters>(NO_FILTERS);
  const [scope, setScopeState] = useState<ScopeChoice>({ scope: "all" });
  const [place, setPlace] = useState<SearchPlace>({});
  const [people, setPeople] = useState<SearchPerson[]>([]);
  const [filtersOpen, setFiltersOpen] = useState(false);
  const [savedId, setSavedId] = useState<string | null>(null);
  const [savedVersion, setSavedVersion] = useState(0);
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(-1);
  // Counted up when the recent searches change (they live in the browser's storage).
  const [, setRecentVersion] = useState(0);
  const [announce, setAnnounce] = useState("");

  const context = useMemo(
    () => (overview ? filterContextOf(overview) : { tags: [], folders: [] }),
    [overview],
  );

  // The words run once typing pauses (D3); Enter runs them at once.
  useEffect(() => {
    const t = typed.trim();
    if (t === "") return;
    const timer = window.setTimeout(() => {
      setText(t);
    }, debounceMs);
    return () => {
      window.clearTimeout(timer);
    };
  }, [typed, debounceMs]);

  const active_ = text.trim() !== "" || filtersSet(filters);

  const clear = useCallback(() => {
    setTyped("");
    setText("");
    setFiltersState(NO_FILTERS);
    // The scope lasts until the search ends (D1).
    setScopeState({ scope: "all" });
    setSavedId(null);
    setOpen(false);
    setActive(-1);
  }, []);

  /** Reads the shortcuts of `value` into chips (D10); returns the words left. */
  const readTyped = (
    value: string,
    base: SearchFilters,
  ): { words: string; filters: SearchFilters; added: boolean } => {
    const r = readShortcuts(value, base, context);
    if (r.added.length > 0) setAnnounce(`Filter added: ${r.added.join(", ")}`);
    return { words: r.text, filters: r.filters, added: r.added.length > 0 };
  };

  const run = useCallback((words: string, s: ScopeChoice, f: SearchFilters) => {
    setTyped(words);
    setText(words.trim());
    setScopeState(s);
    setFiltersState(f);
    setOpen(false);
    setActive(-1);
  }, []);

  const ms: MailSearch = {
    text,
    filters,
    scope,
    active: active_,
    setFilters: (f) => {
      setFiltersState(f);
      setSavedId(null);
      // Removing the last filter with no words ends the search.
      if (text.trim() === "" && !filtersSet(f)) clear();
    },
    setScope: (s) => {
      setScopeState(s);
      setSavedId(null);
    },
    run: (words, s, f) => {
      run(words, s, f);
      setSavedId(null);
      onShowMail();
    },
    clear,
    place,
    setPlace,
    people,
    setPeople,
    filtersOpen,
    setFiltersOpen,
    savedId,
    setSavedId,
    savedVersion,
    savedChanged: () => {
      setSavedVersion((n) => n + 1);
    },
  };

  const options = open
    ? optionsFor(
        typed,
        person,
        people,
        onSearchContacts !== undefined,
        onSearchEvents !== undefined,
      )
    : [];
  const activeOption = active >= 0 ? options[active] : undefined;

  const submit = () => {
    const { words, filters: f } = readTyped(typed, filters);
    setTyped(words);
    setText(words.trim());
    setFiltersState(f);
    setSavedId(null);
    setOpen(false);
    setActive(-1);
    addRecentSearch(person, typed);
    setRecentVersion((n) => n + 1);
    onShowMail();
  };

  const pick = (o: Option) => {
    setOpen(false);
    setActive(-1);
    if (o.kind === "recent") {
      const { words, filters: f } = readTyped(o.text, NO_FILTERS);
      run(words, scope, f);
      addRecentSearch(person, o.text);
      onShowMail();
    } else if (o.kind === "person") {
      // The word that found the person becomes a From or Sent To filter (D5).
      const rest = typed.trim().split(/\s+/u).slice(0, -1).join(" ");
      setTyped(rest === "" ? "" : `${rest} `);
      setText(rest);
      setFiltersState({ ...filters, [o.as]: o.address });
      setAnnounce(`Filter added: ${o.as === "from" ? "from" : "sent to"} ${o.name}`);
      onShowMail();
    } else if (o.kind === "contacts") onSearchContacts?.(o.text);
    else onSearchEvents?.(o.text);
  };

  const onKey = (e: KeyboardEvent<HTMLInputElement>): boolean => {
    if (e.altKey && e.key === "ArrowDown") {
      // Alt+Down: the scope menu (D26).
      e.preventDefault();
      document.querySelector<HTMLButtonElement>(".scope-btn")?.click();
      return true;
    }
    if (!open || options.length === 0) {
      if (
        e.key === "ArrowDown" &&
        !e.altKey &&
        !e.ctrlKey &&
        !e.metaKey &&
        options.length === 0 &&
        !open
      ) {
        setOpen(true);
        return false;
      }
      return false;
    }
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setActive((i) => (i + 1) % options.length);
      return true;
    }
    if (e.key === "ArrowUp") {
      e.preventDefault();
      setActive((i) => (i <= 0 ? options.length - 1 : i - 1));
      return true;
    }
    if (e.key === "Enter" && activeOption) {
      e.preventDefault();
      pick(activeOption);
      return true;
    }
    if (e.key === "Escape") {
      // Escape steps back: first the suggestions, then the search.
      e.preventDefault();
      setOpen(false);
      setActive(-1);
      return true;
    }
    if (e.key === "Delete" && activeOption?.kind === "recent") {
      e.preventDefault();
      removeRecentSearch(person, activeOption.text);
      setRecentVersion((n) => n + 1);
      setActive(-1);
      return true;
    }
    return false;
  };

  const recentShown = typed.trim() === "" && options.length > 0;
  const popup = (
    <div className="search-pop" id="search-pop" role="listbox" aria-label="Search Suggestions">
      {recentShown && (
        <div className="pop-h" role="presentation">
          Recent Searches
          <span className="spacer" />
          <button
            type="button"
            className="link-btn"
            tabIndex={-1}
            onMouseDown={(e) => {
              e.preventDefault();
            }}
            onClick={() => {
              clearRecentSearches(person);
              setRecentVersion((n) => n + 1);
              setActive(-1);
            }}
          >
            Clear Recent Searches
          </button>
        </div>
      )}
      {options.map((o, i) => (
        <div
          key={o.id}
          id={o.id}
          role="option"
          aria-selected={i === active}
          className={i === active ? "opt hot" : "opt"}
          // Mouse down would take the focus from the box first.
          onMouseDown={(e) => {
            e.preventDefault();
          }}
          onClick={() => {
            pick(o);
          }}
        >
          {o.kind === "recent" ? (
            <>
              <Icon name="history" size="sm" />
              <span className="nm">{o.text}</span>
              <button
                type="button"
                className="rm"
                tabIndex={-1}
                aria-label={`Remove ${o.text} From Recent Searches`}
                title="Remove (Delete)"
                onClick={(e) => {
                  e.stopPropagation();
                  removeRecentSearch(person, o.text);
                  setRecentVersion((n) => n + 1);
                  setActive(-1);
                }}
              >
                <Icon name="x" size="sm" />
              </button>
            </>
          ) : o.kind === "person" ? (
            <>
              <Icon name="users" size="sm" />
              <span className="nm">
                {o.as === "from" ? "From " : "Sent To "}
                <b>{o.name}</b>
                {o.name !== o.address ? ` · ${o.address}` : ""}
              </span>
              <span className="hint">{o.as === "from" ? "From Filter" : "Sent To Filter"}</span>
            </>
          ) : (
            <>
              <Icon name={o.kind === "contacts" ? "contacts" : "calendar"} size="sm" />
              <span className="nm">
                {o.kind === "contacts" ? "Search Contacts For " : "Search Events For "}
                <b>“{o.text}”</b>
              </span>
            </>
          )}
        </div>
      ))}
      {options.length === 0 && typed.trim() === "" && (
        <div className="pop-empty">
          {recentSearchesOn(person)
            ? "Type words, or a shortcut such as from:priya or is:unread."
            : "Recent searches are off (Settings → Mail → Search)."}
        </div>
      )}
      <div className="pop-foot">
        <span>Enter Searches · Escape Closes</span>
        <span className="spacer" />
        <span>Alt+Down Chooses Where</span>
      </div>
    </div>
  );

  const box: SearchBox = {
    value: typed,
    onChange: (value) => {
      setOpen(true);
      setActive(-1);
      // A space after a shortcut turns it into a chip (D10).
      if (/\s$/u.test(value) && /\b[a-z]+:\S+\s$/iu.test(value)) {
        const { words, filters: f, added } = readTyped(value, filters);
        if (added) {
          setFiltersState(f);
          setSavedId(null);
          setTyped(words === "" ? "" : `${words} `);
          if (words.trim() === "") setText("");
          onShowMail();
          return;
        }
      }
      setTyped(value);
      // Cleared: back to the folder at once (unless filters still search).
      if (value.trim() === "") setText("");
      onShowMail();
    },
    onSubmit: submit,
    onEscape: () => {
      if (open) {
        setOpen(false);
        return;
      }
      clear();
    },
    extra: overview ? <ScopeButton overview={overview} /> : undefined,
    // The phone's bar: the Filters sheet (D30).
    onFilters: () => {
      setOpen(false);
      setFiltersOpen(true);
      onShowMail();
    },
    filtersOpen,
    popup,
    expanded: open && (options.length > 0 || typed.trim() === ""),
    activeId: activeOption?.id,
    onKey,
    onFocus: () => {
      setOpen(true);
    },
    onBlur: () => {
      setOpen(false);
      setActive(-1);
    },
  };

  return { ms, box, announce };
}
