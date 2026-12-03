// Searching events (design/mockups/calendar-next.html, view 3, decisions 8 and 9): the
// results panel over the week (the whole screen on a phone). The stored copy is searched
// (the server's for the web, this computer's for the desktop app), two years back to two
// years ahead, in the calendars shown; titles, places, notes and people. All text comes
// from the mail server and is shown as text only.

import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";

import {
  ApiError,
  type CalendarWire,
  type EventSearchHitWire,
  type EventSearchWire,
} from "../api/types.ts";
import { highlight, parseSearch, type SearchTerms } from "../mail/searchText.ts";
import { Icon } from "../ui/Icon.tsx";
import type { CalendarClient } from "./calendarClient.ts";
import { clean, colorClass, ruleDayOf, ruleText, titleOf, type CalIndex } from "./calendarModel.ts";
import {
  CUT_TEXT,
  hiddenText,
  resultWhen,
  SEARCHES,
  searchStatus,
  STOPPED_TEXT,
  syncingText,
  whereText,
  type EventSearchControl,
} from "./eventSearchModel.ts";

/** A busy answer (429) is asked again by itself at most this many times. */
const AUTO_RETRIES = 3;
/** The wait before asking again when the server did not say (seconds), and the longest. */
const RETRY_SECONDS = 2;
const MAX_RETRY_SECONDS = 30;

function Marked({ text, terms }: { text: string; terms: SearchTerms }): ReactNode {
  return highlight(text, terms).map((part, i) =>
    part.hit ? <mark key={i}>{part.text}</mark> : part.text,
  );
}

/** The answer to one search, kept with the search it answers. */
interface Answer {
  key: string;
  data: EventSearchWire | null;
  error: ApiError | Error | null;
}

export interface EventSearchPanelProps {
  search: NonNullable<CalendarClient["searchEvents"]>;
  control: EventSearchControl;
  /** The zone asked for, and the zone shown when it is not this device's. */
  zone: string;
  shownZone: string | null;
  showDeclined: boolean;
  hour12: boolean;
  now: Date;
  cals: CalIndex;
  /** How many calendars are shown (and searched). */
  shownCount: number;
  hidden: readonly CalendarWire[];
  /** Search It Too: the hidden calendars are shown (they sync, then the search runs again). */
  onSearchHidden: () => void;
  hiddenBusy: boolean;
  /** The calendars Search It Too showed whose sync has not ended yet (their names). */
  syncing: readonly string[];
  online: boolean;
  /** The desktop app: its own engine searches this computer's copy, also offline. */
  local: boolean;
  /** When the calendars were last synced ("10:32"), or "". */
  syncedClock: string;
  /** Changes when what is stored changed (a sync ended, a calendar shown): searched again. */
  rerun: string;
  onChoose: (hit: EventSearchHitWire) => void;
  phone: boolean;
  /** The id of the results (the box's aria-controls). */
  listId: string;
  /** Phone: the search screen's bar (Back and the box). */
  bar?: ReactNode;
}

/** The results panel (view 3): Upcoming then Past, the footer, and every state. */
export function EventSearchPanel({
  search,
  control,
  zone,
  shownZone,
  showDeclined,
  hour12,
  now,
  cals,
  shownCount,
  hidden,
  onSearchHidden,
  hiddenBusy,
  syncing,
  online,
  local,
  syncedClock,
  rerun,
  onChoose,
  phone,
  listId,
  bar,
}: EventSearchPanelProps) {
  const query = control.query;
  const reachable = online || local;
  const key = `${query}\u0000${zone}\u0000${showDeclined ? "1" : "0"}\u0000${rerun}`;
  // The same words searched again (another zone, after a sync…): the results shown stay.
  const sameSearch = (k: string) => k.split("\u0000")[0];
  const [answer, setAnswer] = useState<Answer>({ key: "", data: null, error: null });
  // Try Again (the person) and the busy answers asked again by themselves (this search's).
  const [tries, setTries] = useState(0);
  const [retry, setRetry] = useState({ key: "", n: 0 });
  const retries = retry.key === key ? retry.n : 0;
  // What the person asked for last: a search asked again without them (a sync ended, a
  // busy answer) does not count as their activity on the server.
  const asked = useRef("");
  useEffect(() => {
    if (query === "" || !reachable) return;
    const person = `${query}\u0000${showDeclined ? "1" : "0"}\u0000${String(tries)}`;
    const byItself = asked.current === person;
    asked.current = person;
    // A newer search replaces this one: it is aborted, and its answer is never shown.
    const stop = new AbortController();
    search(
      { q: query, timeZone: zone, ...(showDeclined ? { showDeclined: true } : {}) },
      { signal: stop.signal, ...(byItself ? { byItself: true } : {}) },
    ).then(
      (data) => {
        if (!stop.signal.aborted) setAnswer({ key, data, error: null });
      },
      (e: unknown) => {
        if (stop.signal.aborted) return;
        setAnswer({ key, data: null, error: e instanceof Error ? e : new Error(String(e)) });
      },
    );
    return () => {
      stop.abort();
    };
  }, [search, key, query, zone, showDeclined, reachable, tries, retries]);
  // A search run again (after a sync) keeps the results shown until the new answer is there.
  const current = answer.key === key;
  const data = answer.data && sameSearch(answer.key) === sameSearch(key) ? answer.data : null;
  const error = current ? answer.error : null;
  // Busy (429): asked again by itself after the delay the server states, as the week is.
  const busyAnswer =
    error instanceof ApiError && error.status === 429 && retries < AUTO_RETRIES ? error : null;
  useEffect(() => {
    if (!busyAnswer) return;
    const seconds = Math.min(
      MAX_RETRY_SECONDS,
      Math.max(1, busyAnswer.retryAfterSeconds ?? RETRY_SECONDS),
    );
    const t = window.setTimeout(() => {
      setAnswer({ key: "", data: null, error: null });
      setRetry({ key, n: retries + 1 });
    }, seconds * 1000);
    return () => {
      window.clearTimeout(t);
    };
  }, [busyAnswer, key, retries]);
  const busy = query !== "" && reachable && (!current || busyAnswer !== null);

  const terms = parseSearch(query);
  const results = data?.results ?? [];
  const upcoming = results.filter((r) => r.upcoming);
  const past = results.filter((r) => !r.upcoming);

  // The results are one list: the arrows move between them, Enter opens one.
  const [active, setActive] = useState(0);
  const options = useRef<(HTMLDivElement | null)[]>([]);
  const focusAt = (i: number) => {
    const n = Math.max(0, Math.min(i, results.length - 1));
    setActive(n);
    options.current[n]?.focus();
  };
  // Down in the box: the first result, when there are results then. Pressed before they
  // came, it does nothing (the focus never jumps later, while the person types on).
  const focusSeen = useRef(control.focusResults);
  const any = results.length > 0;
  useEffect(() => {
    if (focusSeen.current === control.focusResults) return;
    focusSeen.current = control.focusResults;
    if (any) options.current[0]?.focus();
  }, [control.focusResults, any]);
  const [chosen, setChosen] = useState<string | null>(null);
  const choose = (hit: EventSearchHitWire, i: number) => {
    setActive(i);
    setChosen(hit.occurrence.key);
    onChoose(hit);
  };
  const onKey = (e: KeyboardEvent<HTMLDivElement>, hit: EventSearchHitWire, i: number) => {
    if (e.altKey || e.ctrlKey || e.metaKey) return;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      focusAt(i + 1);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      if (i === 0) control.onFocusBox();
      else focusAt(i - 1);
    } else if (e.key === "Home") {
      e.preventDefault();
      focusAt(0);
    } else if (e.key === "End") {
      e.preventDefault();
      focusAt(results.length - 1);
    } else if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      choose(hit, i);
    }
  };
  const onPanelKey = (e: KeyboardEvent<HTMLElement>) => {
    if (e.key !== "Escape" || e.defaultPrevented) return;
    // Escape closes the search (not the event opened from it, nor the week's keys).
    e.preventDefault();
    e.stopPropagation();
    control.onClose();
  };
  const tryAgain = (
    <div className="cal-acts-row">
      <button
        type="button"
        className="btn btn-secondary"
        onClick={() => {
          setTries((n) => n + 1);
        }}
      >
        Try Again
      </button>
    </div>
  );

  const calendarsWord = `${String(shownCount)} ${shownCount === 1 ? "calendar" : "calendars"}`;
  const hiddenWords = hiddenText(hidden);
  const syncingWords = syncingText(syncing);
  const footer =
    !online && local ? (
      <div className="sr-foot">
        <Icon name="cloudOff" size="sm" /> Offline: searched the events stored on this computer
        {syncedClock ? ` (synced ${syncedClock})` : ""}.
      </div>
    ) : (
      <div className="sr-foot">
        Searches {SEARCHES} in the calendars you show.
        {syncingWords && ` ${syncingWords}`}
        {hiddenWords && (
          <>
            {" "}
            {hiddenWords}{" "}
            {online && (
              <button
                type="button"
                className="link-btn"
                disabled={hiddenBusy}
                onClick={onSearchHidden}
              >
                {hidden.length === 1 ? "Search It Too" : "Search Them Too"}
              </button>
            )}
          </>
        )}
      </div>
    );

  const row = (hit: EventSearchHitWire, i: number) => {
    const o = hit.occurrence;
    const info = cals.get(o.calendarId);
    const calName = info ? clean(info.cal.name) : "";
    const when = resultWhen(hit, shownZone, hour12, now);
    const where = whereText(hit.matched);
    const excerpt = clean(hit.excerpt);
    const titleHit = hit.matched.includes("title");
    const placeHit = hit.matched.includes("place");
    const place = clean(o.location);
    const meta: ReactNode[] = [];
    if (phone && when) meta.push(when);
    if (calName) meta.push(calName);
    // In words, as the grid's strike-through and grey are not seen here.
    if (o.status === "cancelled") meta.push(<strong key="c">Cancelled</strong>);
    if (o.declined === true) meta.push(<strong key="d">Declined</strong>);
    if (o.repeats && !o.changed)
      meta.push(hit.rule ? `Repeats ${ruleText(hit.rule, ruleDayOf(o))}` : "Repeats");
    if (place) meta.push(placeHit ? <Marked key="p" text={place} terms={terms} /> : place);
    if (!titleHit && excerpt) {
      const label = hit.matched.includes("notes") ? "notes" : "people";
      meta.push(
        <span key="x">
          {label}: “<Marked text={excerpt} terms={terms} />”
        </span>,
      );
    }
    const tabStop = i === Math.min(active, results.length - 1);
    const selected = chosen === null ? tabStop : chosen === o.key;
    return (
      <div
        key={o.key}
        ref={(el) => {
          options.current[i] = el;
        }}
        className={`sr-row ${colorClass(info?.cal.colorIndex)}${o.status === "cancelled" || o.declined === true ? " sr-off" : ""}`}
        role="option"
        id={`${listId}-${String(i)}`}
        aria-selected={selected}
        tabIndex={tabStop ? 0 : -1}
        onClick={() => {
          choose(hit, i);
        }}
        onKeyDown={(e) => {
          onKey(e, hit, i);
        }}
        onFocus={() => {
          setActive(i);
        }}
      >
        <span className="bar" aria-hidden="true" />
        <span className="sr-text">
          <span className="t">
            <Marked text={titleOf(o)} terms={terms} />
          </span>
          {meta.length > 0 && (
            <span className="m">
              {meta.map((m, n) => (
                <span key={n}>
                  {n > 0 && " · "}
                  {m}
                </span>
              ))}
            </span>
          )}
          <span className="visually-hidden">Found in the {where}.</span>
        </span>
        {!phone && <span className="w">{when}</span>}
      </div>
    );
  };
  const group = (label: string, hits: EventSearchHitWire[], first: number) =>
    hits.length === 0 ? null : (
      <div role="group" aria-labelledby={`${listId}-${label}`}>
        <div className="sr-day" id={`${listId}-${label}`} role="presentation">
          {label}
        </div>
        {hits.map((hit, n) => row(hit, first + n))}
      </div>
    );

  const skeleton = (
    <div className="sr-scroll">
      <p className="visually-hidden" role="status">
        Searching…
      </p>
      {[0, 1, 2].map((n) => (
        <div className="sr-skel" key={n} aria-hidden="true">
          <span />
          <span />
        </div>
      ))}
    </div>
  );
  const stopped = data !== null && results.length === 0 && data.truncated;
  let content: ReactNode;
  if (query === "" && control.text.trim() !== "" && reachable) {
    // Typing: the search runs once it pauses.
    content = skeleton;
  } else if (query === "") {
    content = (
      <div className="sr-scroll">
        <div className="cal-empty">
          <span className="cal-empty-icon">
            <Icon name="search" size="lg" />
          </span>
          <h2>Search Events</h2>
          <p>
            Type a word from a title, place, note or person. Searched from 2 years back to 2 years
            ahead.
          </p>
        </div>
      </div>
    );
  } else if (!reachable) {
    content = (
      <div className="sr-scroll">
        <div className="cal-empty" role="status">
          <span className="cal-empty-icon warn">
            <Icon name="cloudOff" size="lg" />
          </span>
          <h2>Search Needs A Connection</h2>
          <p>Events are searched on WeMailIt Server. Search again when you are back online.</p>
        </div>
      </div>
    );
  } else if (error && !busyAnswer) {
    content = (
      <div className="sr-scroll">
        <div className="cal-empty" role="alert">
          <span className="cal-empty-icon bad">
            <Icon name="alert" size="lg" />
          </span>
          <h2>Could Not Search Events</h2>
          <p>{error.message}</p>
          {!(error instanceof ApiError && error.status === 422) && tryAgain}
        </div>
      </div>
    );
  } else if (!data || (busyAnswer && results.length === 0)) {
    content = skeleton;
  } else if (stopped) {
    // Cut short with nothing found: never "no events match".
    content = (
      <div className="sr-scroll" aria-busy={busy || undefined}>
        <div className="cal-empty">
          <span className="cal-empty-icon warn">
            <Icon name="alert" size="lg" />
          </span>
          <h2>Search Did Not Finish</h2>
          <p>{STOPPED_TEXT}</p>
          {tryAgain}
        </div>
      </div>
    );
  } else if (results.length === 0) {
    content = (
      <div className="sr-scroll" aria-busy={busy || undefined}>
        <div className="cal-empty">
          <span className="cal-empty-icon">
            <Icon name="search" size="lg" />
          </span>
          <h2>
            No Events Match “{query}”{syncing.length > 0 ? " Yet" : ""}
          </h2>
          <p>
            Searched {SEARCHES} in {calendarsWord}, from 2 years back to 2 years ahead.
            {syncingWords && ` ${syncingWords}`}
          </p>
        </div>
      </div>
    );
  } else {
    content = (
      <div className="sr-scroll" aria-busy={busy || undefined}>
        <div role="listbox" aria-label="Results">
          {group("Upcoming", upcoming, 0)}
          {group("Past", past, upcoming.length)}
        </div>
        {data.truncated && <p className="sr-more">{CUT_TEXT}</p>}
      </div>
    );
  }

  return (
    <section
      className={phone ? "sr-pane sr-pane--phone" : "sr-pane"}
      id={listId}
      aria-labelledby={`${listId}-title`}
      onKeyDown={onPanelKey}
    >
      {bar}
      <div className={phone ? "sr-head visually-hidden" : "sr-head"}>
        <h2 id={`${listId}-title`}>
          {query === "" ? "Search Events" : `Events Matching “${query}”`}
        </h2>
        {!phone && (
          <button
            type="button"
            className="icon-btn"
            aria-label="Close Search"
            title="Close Search (Escape)"
            onClick={control.onClose}
          >
            <Icon name="x" />
          </button>
        )}
      </div>
      {content}
      {query !== "" && footer}
      <p className="visually-hidden" role="status">
        {data === null || busy ? "" : searchStatus(results.length, data.truncated, syncing)}
      </p>
    </section>
  );
}
