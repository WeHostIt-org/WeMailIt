// The Scheduling Assistant (design/mockups/calendar-next.html, view 4; decisions 10 and 11):
// the busy times of you and the people of a meeting on its day, asked of your own mail
// server only, shown as busy, tentative or away, never what anyone's events are. Times
// free for everyone required are offered; the meeting's band moves with the keyboard or
// by dragging. On a phone: a list of who is free at the chosen time.

import {
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent,
} from "react";

import { ApiError, type FreeBusyWire } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import type { CalendarWriter } from "./calendarClient.ts";
import { dateWords, isAttendeeAddress, wallText } from "./eventEdit.ts";
import {
  clampStart,
  clashes,
  clashWords,
  clock,
  DAY_END_HOUR,
  DAY_START_HOUR,
  dayRange,
  gridWindow,
  isCounted,
  KIND_WORDS,
  MAX_FREE_BUSY_PEOPLE,
  placeIn,
  roundQuarter,
  rowSummary,
  shiftDays,
  stateDuring,
  stepQuarter,
  suggestionWords,
  suggestTimes,
  withoutMeeting,
  type SchedulingRole,
  type SchedulingRow,
} from "./schedulingModel.ts";
import "./schedulingAssistant.css";

export interface SchedulingAssistantProps {
  ask: NonNullable<CalendarWriter["freeBusy"]>;
  /** The calendar the meeting is in: its account asks its own mail server. */
  calendarId: string;
  /** The people invited (addresses, as in the editor; a mistyped one is shown, not asked). */
  people: readonly string[];
  /** The meeting (Unix seconds). */
  start: number;
  end: number;
  /**
   * The meeting's own time as stored (an existing event that is not free): taken out of
   * everyone's busy times, so the meeting does not clash with itself. Null for a new event.
   */
  stored: { start: number; end: number } | null;
  /** The viewer's zone: the grid's hours and the suggestions are in it. */
  zone: string;
  phone: boolean;
  online: boolean;
  /** WeMailIt cannot change the time of this event here: nothing moves it. */
  locked: boolean;
  /** A new start for the meeting (its length kept). */
  onMove: (start: number) => void;
}

type Load =
  | { state: "loading" }
  | { state: "done"; found: FreeBusyWire }
  | { state: "failed"; message: string };

/** A question is asked once the day and people have stayed put this long (milliseconds). */
const ASK_DELAY = 300;

const ROLE_WORDS: Record<SchedulingRole, string> = {
  organiser: "Organiser",
  required: "Required",
  optional: "Optional",
};

const pad = (n: number) => String(n).padStart(2, "0");

/** Why there are no busy times, when the service did not answer them. */
function outcomeNote(found: FreeBusyWire): { title: string; text: string } | null {
  switch (found.outcome) {
    case "answered":
      return null;
    case "not_offered":
      return {
        title: "Busy Times Are Not Available",
        text: "Your mail server does not share busy times. You can still invite people and choose a time yourself.",
      };
    case "sign_in_refused":
      return {
        title: "Busy Times Are Not Available",
        text: "Your mail server refused the saved password for calendars, so busy times cannot be shown.",
      };
    case "unavailable":
      return {
        title: "Busy Times Are Not Available Right Now",
        text: "Your mail server could not be reached or did not answer in time.",
      };
  }
}

/** The words of a failed question (a read: nothing was changed). */
function readErrorText(e: unknown): string {
  if (e instanceof ApiError && e.status === 0)
    return "Busy times cannot be shown without a connection to the server.";
  return e instanceof Error ? e.message : String(e);
}

/** The name shown for a row: "You" for your own, else the address. */
function nameOf(row: SchedulingRow): string {
  return row.person.you ? "You" : row.person.address;
}

export function SchedulingAssistant({
  ask,
  calendarId,
  people,
  start,
  end,
  stored,
  zone,
  phone,
  online,
  locked,
  onMove,
}: SchedulingAssistantProps) {
  const id = useId();
  const headRef = useRef<HTMLParagraphElement>(null);
  const length = Math.max(0, end - start);
  const day = wallText(start, zone).date;
  const range = useMemo(() => dayRange(day, zone), [day, zone]);
  const window = useMemo(() => gridWindow(day, zone), [day, zone]);
  // Only addresses are asked, and at most the first 30 of them; a mistyped one is shown as
  // its own row instead of failing the whole question.
  const valid = people.filter((p) => isAttendeeAddress(p));
  const invalid = people.filter((p) => !isAttendeeAddress(p));
  const askedPeople = valid.slice(0, MAX_FREE_BUSY_PEOPLE);
  const leftOut = valid.length - askedPeople.length;
  const key = askedPeople.join("\n");
  const [attempt, setAttempt] = useState(0);
  // The answer to one question (calendar, people, day, attempt); a newer question is loading
  // until its own answer comes.
  const question = `${calendarId}\n${String(range?.from ?? 0)}\n${String(attempt)}\n${key}`;
  const [got, setGot] = useState<{ question: string; load: Load } | null>(null);
  const load: Load = useMemo(
    () => (got?.question === question ? got.load : { state: "loading" }),
    [got, question],
  );

  useEffect(() => {
    if (!online || !range) return;
    const stop = new AbortController();
    // Asked once the day and the people stay put: quick presses of Next Day ask once.
    const timer = setTimeout(() => {
      ask(
        calendarId,
        { people: key === "" ? [] : key.split("\n"), ...range },
        { signal: stop.signal },
      )
        .then((found) => {
          if (!stop.signal.aborted) setGot({ question, load: { state: "done", found } });
        })
        .catch((e: unknown) => {
          if (stop.signal.aborted || (e instanceof ApiError && e.code === "aborted")) return;
          setGot({ question, load: { state: "failed", message: readErrorText(e) } });
        });
    }, ASK_DELAY);
    return () => {
      clearTimeout(timer);
      stop.abort();
    };
  }, [ask, calendarId, key, range, online, question]);

  // Your row first, then the people in the order asked; everyone invited is required (the
  // editor has no optional people yet). The meeting's own stored time is taken out.
  const rows: SchedulingRow[] = useMemo(() => {
    if (load.state !== "done") return [];
    const answered: SchedulingRow[] = load.found.people.map((person) => ({
      person,
      role: person.you ? "organiser" : "required",
    }));
    return withoutMeeting(answered, stored);
  }, [load, stored]);
  // Mistyped addresses: shown, never asked.
  const invalidRows: SchedulingRow[] = invalid.map((address) => ({
    person: { address, you: false, state: "not_known", busy: [], truncated: false },
    role: "required",
    invalid: true,
  }));
  const answered = load.state === "done" && load.found.outcome === "answered";
  const note = load.state === "done" ? outcomeNote(load.found) : null;
  // Not offered or refused: the callout only (the mockup's "Not Offered" state).
  const noBusyTimes =
    load.state === "done" &&
    (load.found.outcome === "not_offered" || load.found.outcome === "sign_in_refused");
  const loading = online && load.state === "loading";
  const suggestions = answered ? suggestTimes(rows, day, zone, length, start) : [];
  const clashing = answered ? clashes(rows, start, end) : [];
  const uncounted = rows.filter((r) => r.role !== "optional" && !isCounted(r));
  const tryAgain = () => {
    // The button goes away with its callout: focus stays in the assistant.
    headRef.current?.focus();
    setAttempt((n) => n + 1);
  };

  const nextDay = (
    <button
      type="button"
      className="btn btn-secondary"
      onClick={() => {
        const at = shiftDays(start, 1, zone);
        if (at !== null) onMove(at);
      }}
    >
      Next Day
      <Icon name="chevronRight" size="sm" />
    </button>
  );

  const status = !online ? (
    <div className="callout warn" role="note">
      <Icon name="cloudOff" />
      <div>You are offline. Busy times can be shown when the connection is back.</div>
    </div>
  ) : load.state === "failed" ? (
    <div className="callout bad" role="alert">
      <Icon name="alert" />
      <div>
        {load.message}{" "}
        <button type="button" className="link-btn" onClick={tryAgain}>
          Try Again
        </button>
      </div>
    </div>
  ) : note ? (
    <div className="callout warn" role="note">
      <Icon name="info" />
      <div>
        <strong>{note.title}</strong>
        <p>{note.text}</p>
        {load.state === "done" && load.found.outcome === "unavailable" && (
          <button type="button" className="link-btn" onClick={tryAgain}>
            Try Again
          </button>
        )}
      </div>
    </div>
  ) : null;

  const lockedNote = locked && (
    <p className="help">WeMailIt cannot change the time of this event here.</p>
  );
  const tooMany = leftOut > 0 && (
    <p className="help">
      Busy times are shown for the first {MAX_FREE_BUSY_PEOPLE} people only; {leftOut} more{" "}
      {leftOut === 1 ? "is" : "are"} invited.
    </p>
  );

  // Kept in place while a new day loads, so Next Day keeps the keyboard focus.
  const suggest = !locked && (answered || loading) && (
    <section className="sa-suggest" aria-labelledby={`${id}-s`}>
      <h3 id={`${id}-s`} className="sa-sub">
        Free For Everyone Required
      </h3>
      <div className="sa-times" role="group" aria-label="Suggested Times">
        {loading ? (
          <p className="help">Loading…</p>
        ) : suggestions.length > 0 ? (
          suggestions.map((at) => (
            <button
              key={at}
              type="button"
              className="btn btn-secondary"
              aria-pressed={at === start}
              onClick={() => {
                onMove(at);
              }}
            >
              {suggestionWords(at, length, zone)}
            </button>
          ))
        ) : (
          <p className="help">
            No time between {pad(DAY_START_HOUR)}:00 and {pad(DAY_END_HOUR)}:00 on this day is free
            for everyone required.
          </p>
        )}
        {nextDay}
      </div>
      {!loading && uncounted.length > 0 && (
        <p className="help">
          Not counted, as their busy times are not known:{" "}
          {uncounted.map((r) => nameOf(r)).join(", ")}.
        </p>
      )}
    </section>
  );

  // Always in place, so a clash appearing is announced.
  const clashText = clashWords(clashing, start, zone);
  const clash = (
    <p className="sa-clash" role="status">
      {clashText !== "" && <Icon name="alert" size="sm" />}
      <span>{clashText}</span>
    </p>
  );

  const header = (
    <p className="sa-date" ref={headRef} tabIndex={-1}>
      <Icon name="calendar" size="sm" />
      <span>
        {dateWords(day)}, {clock(start, zone)} to {clock(end, zone)}{" "}
        <span className="sa-zone">({zone})</span>
      </span>
    </p>
  );

  if (phone)
    return (
      <div className="sa sa-phone">
        {header}
        {status}
        {lockedNote}
        {tooMany}
        {!noBusyTimes && (
          <ul className="sa-list" aria-label="Who Is Free At This Time">
            {loading && (
              <li className="sa-item">
                <span className="sa-who">Loading…</span>
              </li>
            )}
            {[...rows, ...invalidRows].map((r, i) => {
              const s = stateDuring(r.person, start, end);
              const word = r.invalid
                ? "Not an email address"
                : s === "free"
                  ? "Free"
                  : s === "outside"
                    ? "Not known: outside your mail server"
                    : s === "not_known"
                      ? "Not known"
                      : KIND_WORDS[s];
              return (
                <li key={`${String(i)}-${r.person.address}`} className="sa-item">
                  <span className="sa-who">
                    <bdi>{nameOf(r)}</bdi>
                    <span className="sa-role">{ROLE_WORDS[r.role]}</span>
                  </span>
                  <span className={`sa-state sa-${r.invalid ? "not_known" : s}`}>{word}</span>
                </li>
              );
            })}
          </ul>
        )}
        {clash}
        {suggest}
      </div>
    );

  return (
    <div className="sa">
      {header}
      {status}
      {tooMany}
      {window && !noBusyTimes && (
        <Grid
          rows={[...rows, ...invalidRows]}
          loading={loading}
          window={window}
          day={day}
          zone={zone}
          start={start}
          end={end}
          locked={locked}
          onMove={onMove}
        />
      )}
      {!noBusyTimes && (
        <ul className="sa-legend" aria-label="Key">
          <li>
            <span className="sa-swatch sa-busy" aria-hidden="true" />
            Busy
          </li>
          <li>
            <span className="sa-swatch sa-tentative" aria-hidden="true" />
            Tentative
          </li>
          <li>
            <span className="sa-swatch sa-away" aria-hidden="true" />
            Away
          </li>
          <li>
            <span className="sa-swatch sa-meeting" aria-hidden="true" />
            This Meeting
          </li>
        </ul>
      )}
      {clash}
      {suggest}
    </div>
  );
}

/** The grid: a row per person, the hours 8 to 19, and the meeting's band over them. */
function Grid({
  rows,
  loading,
  window,
  day,
  zone,
  start,
  end,
  locked,
  onMove,
}: {
  rows: SchedulingRow[];
  loading: boolean;
  window: { start: number; end: number };
  day: string;
  zone: string;
  start: number;
  end: number;
  locked: boolean;
  onMove: (start: number) => void;
}) {
  const id = useId();
  const tracks = useRef<HTMLDivElement>(null);
  // While dragging: how far the band has moved (seconds, by quarter hours).
  const [drag, setDrag] = useState<{ x: number; moved: number } | null>(null);
  const shift = drag?.moved ?? 0;
  const length = end - start;
  // The band: where the meeting falls in the window, or pinned at the nearer edge when it
  // falls outside (the slider is always there).
  const pinned = clampStart(start + shift, window, length);
  const band = placeIn(window, start + shift, end + shift) ??
    placeIn(window, pinned, pinned + length) ?? { left: 0, width: 0 };
  const hours: number[] = [];
  for (let h = DAY_START_HOUR; h < DAY_END_HOUR; h += 1) hours.push(h);
  const span = window.end - window.start;

  const secondsOf = (dx: number) => {
    const width = tracks.current?.getBoundingClientRect().width ?? 0;
    if (width <= 0) return 0;
    return (dx / width) * span;
  };
  const onDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    setDrag({ x: e.clientX, moved: 0 });
  };
  const onDrag = (e: PointerEvent<HTMLDivElement>) => {
    if (!drag) return;
    const raw = secondsOf(e.clientX - drag.x);
    // To the nearest quarter hour on the clock, inside the day's window; not moved at all
    // until the pointer has moved a little.
    const at =
      Math.abs(raw) < 1 ? start : clampStart(roundQuarter(start + raw, zone), window, length);
    setDrag({ x: drag.x, moved: at - start });
  };
  const onUp = () => {
    if (!drag) return;
    const moved = drag.moved;
    setDrag(null);
    if (moved !== 0) onMove(start + moved);
  };
  const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
    let at: number | null = null;
    switch (e.key) {
      case "ArrowLeft":
      case "ArrowDown":
        at = stepQuarter(start, -1, zone);
        break;
      case "ArrowRight":
      case "ArrowUp":
        at = stepQuarter(start, 1, zone);
        break;
      case "PageDown":
        at = start - 3600;
        break;
      case "PageUp":
        at = start + 3600;
        break;
      case "Home":
        at = window.start;
        break;
      case "End":
        at = window.end - length;
        break;
    }
    if (at === null) return;
    e.preventDefault();
    // Kept inside the window: a meeting outside it comes in at the nearer edge.
    const next = clampStart(at, window, length);
    if (next !== start) onMove(next);
  };

  return (
    <div className="sa-grid" role="group" aria-labelledby={`${id}-g`}>
      <p id={`${id}-g`} className="visually-hidden">
        Busy Times, {dateWords(day)}
      </p>
      <div className="sa-head" aria-hidden="true">
        <span className="sa-name" />
        <div className="sa-hours">
          {hours.map((h) => (
            <span key={h} className="sa-hour">
              {pad(h)}:00
            </span>
          ))}
        </div>
      </div>
      <div className="sa-body">
        <div className="sa-rows">
          {loading && (
            <div className="sa-row">
              <span className="sa-name">Loading…</span>
              <div className="sa-track sa-loading" aria-hidden="true" />
            </div>
          )}
          {rows.map((r, i) => (
            <div key={`${String(i)}-${r.person.address}`} className="sa-row">
              <span className="sa-name">
                <bdi className="sa-addr">{nameOf(r)}</bdi>
                <span className="sa-role">{ROLE_WORDS[r.role]}</span>
              </span>
              <div className="sa-track">
                {r.person.state === "known" ? (
                  r.person.busy.map((b, n) => {
                    const at = placeIn(window, b.start, b.end);
                    return at ? (
                      <span
                        key={n}
                        className={`sa-bar sa-${b.kind}`}
                        style={{ left: `${String(at.left)}%`, width: `${String(at.width)}%` }}
                        aria-hidden="true"
                      />
                    ) : null;
                  })
                ) : (
                  <span className="sa-unknown" aria-hidden="true">
                    {r.invalid
                      ? "Not an email address"
                      : r.person.state === "outside"
                        ? "Not known: outside your mail server"
                        : "Not known"}
                  </span>
                )}
                <span className="visually-hidden">{rowSummary(r, day, zone)}</span>
              </div>
            </div>
          ))}
        </div>
        <div className="sa-overlay" ref={tracks}>
          <div
            className={`sa-band${drag ? " dragging" : ""}${locked ? " locked" : ""}`}
            style={{ left: `${String(band.left)}%`, width: `${String(band.width)}%` }}
            role="slider"
            tabIndex={0}
            aria-label="Meeting Time"
            aria-describedby={`${id}-h`}
            aria-readonly={locked || undefined}
            aria-valuemin={window.start}
            aria-valuemax={Math.max(window.start, window.end - length)}
            aria-valuenow={pinned}
            aria-valuetext={`${clock(start + shift, zone)} to ${clock(end + shift, zone)}`}
            {...(locked
              ? {}
              : {
                  onPointerDown: onDown,
                  onPointerMove: onDrag,
                  onPointerUp: onUp,
                  onPointerCancel: () => {
                    setDrag(null);
                  },
                  onKeyDown: onKey,
                })}
          />
        </div>
      </div>
      <p id={`${id}-h`} className="help sa-hint">
        {locked
          ? "WeMailIt cannot change the time of this event here."
          : "Move the meeting with the arrow keys (a quarter of an hour), Page Up and Page Down (an hour), Home and End, or by dragging it."}
      </p>
    </div>
  );
}
