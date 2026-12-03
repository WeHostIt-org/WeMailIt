// The Scheduling Assistant (design/mockups/calendar-next.html, view 4; decisions 10 and 11):
// the busy times of you and the people of a meeting on its day, asked of your own mail
// server only, shown as busy, tentative or away, never what anyone's events are. Times
// free for everyone required are offered; the meeting's band moves with the arrow keys or
// by dragging. On a phone: a list of who is free at the chosen time.

import { useEffect, useId, useMemo, useRef, useState, type PointerEvent } from "react";

import { ApiError, type FreeBusyWire } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import type { CalendarWriter } from "./calendarClient.ts";
import { dateWords, instantOf, addDaysText, wallText } from "./eventEdit.ts";
import {
  clashes,
  clock,
  DAY_END_HOUR,
  DAY_START_HOUR,
  dayRange,
  gridWindow,
  KIND_WORDS,
  MOVE_STEP,
  placeIn,
  rowSummary,
  stateDuring,
  suggestTimes,
  type SchedulingRole,
  type SchedulingRow,
} from "./schedulingModel.ts";
import { writeErrorText } from "./writeHelpers.ts";
import "./schedulingAssistant.css";

export interface SchedulingAssistantProps {
  ask: NonNullable<CalendarWriter["freeBusy"]>;
  /** The calendar the meeting is in: its account asks its own mail server. */
  calendarId: string;
  /** The people invited (addresses, as in the editor). */
  people: readonly string[];
  /** The meeting (Unix seconds). */
  start: number;
  end: number;
  /** The viewer's zone: the grid's hours and the suggestions are in it. */
  zone: string;
  phone: boolean;
  online: boolean;
  /** A new start for the meeting (its length kept). */
  onMove: (start: number) => void;
}

type Load =
  | { state: "loading" }
  | { state: "done"; found: FreeBusyWire }
  | { state: "failed"; message: string };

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

/** The same day and clock time `days` later, in `zone` (the meeting's length is the caller's). */
function shiftDays(at: number, days: number, zone: string): number | null {
  const w = wallText(at, zone);
  return instantOf(addDaysText(w.date, days), w.time, zone);
}

export function SchedulingAssistant({
  ask,
  calendarId,
  people,
  start,
  end,
  zone,
  phone,
  online,
  onMove,
}: SchedulingAssistantProps) {
  const id = useId();
  const length = Math.max(0, end - start);
  const day = wallText(start, zone).date;
  const range = useMemo(() => dayRange(day, zone), [day, zone]);
  const window = useMemo(() => gridWindow(day, zone), [day, zone]);
  const key = people.join("\n");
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
        setGot({ question, load: { state: "failed", message: writeErrorText(e) } });
      });
    return () => {
      stop.abort();
    };
  }, [ask, calendarId, key, range, online, question]);

  // Your row first, then the people in the order asked; everyone invited is required (the
  // editor has no optional people yet).
  const rows: SchedulingRow[] = useMemo(() => {
    if (load.state !== "done") return [];
    return load.found.people.map((person) => ({
      person,
      role: person.you ? "organiser" : "required",
    }));
  }, [load]);
  const answered = load.state === "done" && load.found.outcome === "answered";
  const note = load.state === "done" ? outcomeNote(load.found) : null;
  const suggestions = answered ? suggestTimes(rows, day, zone, length, start) : [];
  const clashing = answered ? clashes(rows, start, end) : [];
  const uncounted = rows.filter((r) => r.role !== "optional" && r.person.state !== "known");
  const tryAgain = () => {
    setAttempt((n) => n + 1);
  };
  const moveTo = (at: number | null) => {
    if (at !== null) onMove(at);
  };

  const nextDay = (
    <button
      type="button"
      className="btn btn-secondary"
      onClick={() => {
        moveTo(shiftDays(start, 1, zone));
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

  const suggest = answered && (
    <section className="sa-suggest" aria-labelledby={`${id}-s`}>
      <h3 id={`${id}-s`} className="sa-sub">
        Free For Everyone Required
      </h3>
      {suggestions.length > 0 ? (
        <div className="sa-times">
          {suggestions.map((at) => (
            <button
              key={at}
              type="button"
              className="btn btn-secondary"
              aria-pressed={at === start}
              onClick={() => {
                onMove(at);
              }}
            >
              {clock(at, zone)} to {clock(at + length, zone)}
            </button>
          ))}
          {nextDay}
        </div>
      ) : (
        <div className="sa-times">
          <p className="help">
            No time between {pad(DAY_START_HOUR)}:00 and {pad(DAY_END_HOUR)}:00 on this day is free
            for everyone required.
          </p>
          {nextDay}
        </div>
      )}
      {uncounted.length > 0 && (
        <p className="help">
          Not counted, as their busy times are not known:{" "}
          {uncounted.map((r) => r.person.address).join(", ")}.
        </p>
      )}
    </section>
  );

  const clash = clashing.length > 0 && (
    <p className="sa-clash" role="status">
      <Icon name="alert" size="sm" />
      <span>
        This time clashes for{" "}
        {clashing.map((c) => `${c.address} (${KIND_WORDS[c.kind]})`).join(", ")}.
      </span>
    </p>
  );

  const header = (
    <p className="sa-date">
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
        <ul className="sa-list" aria-label="Who Is Free At This Time">
          {load.state === "loading" && online && (
            <li className="sa-item">
              <span className="sa-who">Loading…</span>
            </li>
          )}
          {rows.map((r) => {
            const s = stateDuring(r.person, start, end);
            const word =
              s === "free"
                ? "Free"
                : s === "outside"
                  ? "Not known: outside your mail server"
                  : s === "not_known"
                    ? "Not known"
                    : KIND_WORDS[s];
            return (
              <li key={r.person.address} className="sa-item">
                <span className="sa-who">
                  <bdi>{r.person.address}</bdi>
                  <span className="sa-role">{ROLE_WORDS[r.role]}</span>
                </span>
                <span className={`sa-state sa-${s}`}>{word}</span>
              </li>
            );
          })}
        </ul>
        {clash}
        {suggest}
      </div>
    );

  return (
    <div className="sa">
      {header}
      {status}
      {window && (
        <Grid
          rows={rows}
          loading={load.state === "loading" && online}
          window={window}
          day={day}
          zone={zone}
          start={start}
          end={end}
          onMove={onMove}
        />
      )}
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
  onMove,
}: {
  rows: SchedulingRow[];
  loading: boolean;
  window: { start: number; end: number };
  day: string;
  zone: string;
  start: number;
  end: number;
  onMove: (start: number) => void;
}) {
  const id = useId();
  const tracks = useRef<HTMLDivElement>(null);
  // While dragging: how far the band has moved (seconds, by quarter hours).
  const [drag, setDrag] = useState<{ x: number; moved: number } | null>(null);
  const shift = drag?.moved ?? 0;
  const band = placeIn(window, start + shift, end + shift);
  const hours: number[] = [];
  for (let h = DAY_START_HOUR; h < DAY_END_HOUR; h += 1) hours.push(h);
  const span = window.end - window.start;
  const length = end - start;

  const secondsOf = (dx: number) => {
    const width = tracks.current?.getBoundingClientRect().width ?? 0;
    if (width <= 0) return 0;
    return Math.round(((dx / width) * span) / MOVE_STEP) * MOVE_STEP;
  };
  const onDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    setDrag({ x: e.clientX, moved: 0 });
  };
  const onDrag = (e: PointerEvent<HTMLDivElement>) => {
    if (!drag) return;
    const moved = secondsOf(e.clientX - drag.x);
    // The band stays inside the day's window.
    const at = Math.min(Math.max(start + moved, window.start), window.end - length);
    setDrag({ x: drag.x, moved: at - start });
  };
  const onUp = () => {
    if (!drag) return;
    const moved = drag.moved;
    setDrag(null);
    if (moved !== 0) onMove(start + moved);
  };

  return (
    <div className="sa-grid" role="group" aria-labelledby={`${id}-g`}>
      <p id={`${id}-g`} className="visually-hidden">
        Busy times on {dateWords(day)}, {pad(DAY_START_HOUR)}:00 to {pad(DAY_END_HOUR)}:00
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
          {rows.map((r) => (
            <div key={r.person.address} className="sa-row">
              <span className="sa-name">
                <bdi className="sa-addr">{r.person.address}</bdi>
                <span className="sa-role">{ROLE_WORDS[r.role]}</span>
              </span>
              <div className="sa-track">
                {r.person.state === "known" ? (
                  r.person.busy.map((b) => {
                    const at = placeIn(window, b.start, b.end);
                    return at ? (
                      <span
                        key={`${String(b.start)}-${String(b.end)}-${b.kind}`}
                        className={`sa-bar sa-${b.kind}`}
                        style={{ left: `${String(at.left)}%`, width: `${String(at.width)}%` }}
                        aria-hidden="true"
                      />
                    ) : null;
                  })
                ) : (
                  <span className="sa-unknown" aria-hidden="true">
                    {r.person.state === "outside"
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
          {band && (
            <div
              className={`sa-band${drag ? " dragging" : ""}`}
              style={{ left: `${String(band.left)}%`, width: `${String(band.width)}%` }}
              role="slider"
              tabIndex={0}
              aria-label="Meeting Time"
              aria-valuemin={window.start}
              aria-valuemax={window.end - length}
              aria-valuenow={start + shift}
              aria-valuetext={`${clock(start + shift, zone)} to ${clock(end + shift, zone)}`}
              onPointerDown={onDown}
              onPointerMove={onDrag}
              onPointerUp={onUp}
              onPointerCancel={() => {
                setDrag(null);
              }}
              onKeyDown={(e) => {
                const step =
                  e.key === "ArrowLeft" || e.key === "ArrowDown"
                    ? -MOVE_STEP
                    : e.key === "ArrowRight" || e.key === "ArrowUp"
                      ? MOVE_STEP
                      : 0;
                if (step === 0) return;
                e.preventDefault();
                const at = start + step;
                if (at < window.start || at + length > window.end) return;
                onMove(at);
              }}
            />
          )}
        </div>
      </div>
      <p className="help sa-hint">
        Move the meeting with the arrow keys or by dragging it, a quarter of an hour at a time.
      </p>
    </div>
  );
}
