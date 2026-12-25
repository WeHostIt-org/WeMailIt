import {
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type PointerEvent,
  type ReactNode,
  type RefObject,
} from "react";

import type {
  AnswerChoice,
  CalendarSyncWire,
  CalendarWire,
  EventPersonWire,
  EventWire,
  MyAnswer,
  OccurrenceWire,
} from "../api/types.ts";
import { MoreMenu, type MoreItem } from "../contacts/MoreMenu.tsx";
import { withoutHidden } from "../contacts/names.ts";
import type { DrawerButton } from "../shell/TopBar.tsx";
import { Icon, type IconName } from "../ui/Icon.tsx";
import {
  clean,
  eventLabel,
  titleOf,
  whenText,
  type CalIndex,
  type CalInfo,
  addDays,
  allDayLanes,
  answerTag,
  colorClass,
  dayKey,
  dayTitle,
  daysOf,
  eventsOn,
  DEFAULT_WORK_HOURS,
  hourLabel,
  inAllDayRow,
  isDeclined,
  longDate,
  MONTH_CHIPS,
  MONTHS,
  movedFromText,
  otherZoneText,
  placeTimed,
  plural,
  ruleDayOf,
  ruleText,
  sameDay,
  shortDate,
  shortWeekday,
  SHORT_MINUTES,
  startOfWeek,
  timeRangeText,
  timeText,
  WEEKDAYS,
  withLinks,
  type Placed,
} from "./calendarModel.ts";
import { isGhost, type GridMarks } from "./eventMoves.ts";

/** The marks after an event's title: repeats (changed: with a dot), read only. */
function Marks({ o }: { o: OccurrenceWire }) {
  return (
    <>
      {(o.repeats || o.changed) && (
        <Icon name={o.changed ? "repeatOne" : "repeat"} size="sm" className="ev-mark" />
      )}
      {o.readOnly && <Icon name="lock" size="sm" className="ev-mark" />}
    </>
  );
}

function looks(o: OccurrenceWire): string {
  if (o.status === "cancelled") return " cancel";
  // A declined meeting (Show Declined Meetings) looks like a cancelled one: grey, struck.
  if (isDeclined(o)) return " cancel declined";
  // Round three: an invitation you have not answered, or answered Tentative, is striped too.
  return o.status === "tentative" || o.myAnswer === "tentative" || o.myAnswer === "needs_action"
    ? " tent"
    : "";
}

/** Props every event button needs: the roving tab stop, opening, the chosen one. */
export interface EventButtons {
  tabStop: string | null;
  openKey: string | null;
  onOpen: (o: OccurrenceWire, focusId: string) => void;
  onFocusId: (id: string) => void;
  onRove: (e: KeyboardEvent, id: string) => void;
  /** Moving events (EventMove.tsx): absent where events cannot be changed. */
  drag?: DragHooks | undefined;
}

/** What the grids need of the move controller (`useEventMoves`). */
export interface DragHooks {
  marks: GridMarks;
  pointer: (
    o: OccurrenceWire,
    resize?: boolean,
  ) => {
    onPointerDown: (e: PointerEvent<HTMLElement>) => void;
    onPointerMove: (e: PointerEvent<HTMLElement>) => void;
    onPointerUp: (e: PointerEvent<HTMLElement>) => void;
    onPointerCancel: () => void;
  };
  /** A click right after a drag: true (it is not an open). */
  consumeClick: () => boolean;
  /** A key while `o` moves with the keys: true when the move used it. */
  keyDown: (e: KeyboardEvent, o: OccurrenceWire) => boolean;
  /** M: `o` moves with the keys. */
  startKeys: (o: OccurrenceWire) => boolean;
}

/** The classes of an event while one moves: its ghost, the event moving, saving. */
function dragLooks(b: EventButtons, o: OccurrenceWire): string {
  const m = b.drag?.marks;
  if (!m) return "";
  if (isGhost(o)) return " ghost";
  if (m.moving !== o.key) return "";
  return m.saving ? " moving saving" : " moving";
}

function evProps(b: EventButtons, o: OccurrenceWire, id: string) {
  const drag = b.drag;
  if (isGhost(o))
    // The event's old place while it moves: drawn, not a button of its own.
    return {
      type: "button" as const,
      tabIndex: -1,
      "aria-hidden": true,
      disabled: true,
    };
  return {
    type: "button" as const,
    "data-focus-id": id,
    "data-key": o.key,
    tabIndex: b.tabStop === id || drag?.marks.moving === o.key ? 0 : -1,
    "aria-pressed": b.openKey === o.key,
    ...(drag ? drag.pointer(o) : {}),
    onClick: () => {
      if (drag?.consumeClick()) return;
      b.onOpen(o, id);
    },
    onFocus: () => {
      b.onFocusId(id);
    },
    onKeyDown: (e: KeyboardEvent) => {
      if (dragKey(b, e, o)) return;
      b.onRove(e, id);
    },
  };
}

/** The move's keys on an event (M, and the keys while it moves): true when used. */
function dragKey(b: EventButtons, e: KeyboardEvent, o: OccurrenceWire): boolean {
  const drag = b.drag;
  if (!drag) return false;
  const m = (e.key === "m" || e.key === "M") && !e.ctrlKey && !e.metaKey && !e.altKey;
  const used = drag.keyDown(e, o) || (m && !e.shiftKey && drag.startKeys(o));
  if (used) {
    e.preventDefault();
    e.stopPropagation();
  }
  return used;
}

/** The tip beside the event moving ("Wed 2 Dec · 14:30 – 15:30"). */
function DragTip({ b, o }: { b: EventButtons; o: OccurrenceWire }) {
  const m = b.drag?.marks;
  if (!m || m.moving !== o.key || isGhost(o)) return null;
  if (m.saving)
    return (
      <span className="ev-tip" aria-hidden="true">
        Saving…
      </span>
    );
  return m.tip ? (
    <span className="ev-tip" aria-hidden="true">
      {m.tip}
    </span>
  ) : null;
}

// ------------------------------------------------------------------------ pieces

export function EmptyBox({
  icon,
  title,
  text,
  tone,
  children,
  live,
}: {
  icon: IconName;
  title: string;
  text: ReactNode;
  tone?: "warn" | "bad" | undefined;
  children?: ReactNode;
  live?: boolean;
}) {
  return (
    <div className="cal-empty" role={live ? "status" : undefined}>
      <span className={tone ? `cal-empty-icon ${tone}` : "cal-empty-icon"}>
        <Icon name={icon} size="lg" />
      </span>
      <h2>{title}</h2>
      <p>{text}</p>
      {children && <div className="cal-acts-row">{children}</div>}
    </div>
  );
}

export function PhoneBar({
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
      {left ??
        (drawer && (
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
        ))}
      <div className="appbar-title">
        <h2 className="appbar-name" id={titleId} tabIndex={-1}>
          {title}
        </h2>
        {sub && <span className="appbar-sub">{sub}</span>}
        {note && <span className="appbar-note">{note}</span>}
      </div>
      <span className="spacer" />
      {right}
    </header>
  );
}

// ------------------------------------------------------------------------ month picker

/**
 * The month picker: today ringed, the days shown shaded, a dot under days with events.
 * Arrows move between days (one Tab stop), Enter chooses.
 */
export function MiniMonth({
  month,
  weekStart,
  today,
  chosen,
  shaded,
  busyDays,
  onMonth,
  onDay,
  label = "Month Picker",
}: {
  /** Any day of the month shown. */
  month: Date;
  weekStart: number;
  today: Date;
  chosen: Date;
  shaded: (d: Date) => boolean;
  /** Day keys with events (null: not known yet). */
  busyDays: ReadonlySet<string> | null;
  onMonth: (dir: -1 | 1) => void;
  onDay: (d: Date) => void;
  label?: string;
}) {
  const first = new Date(month.getFullYear(), month.getMonth(), 1);
  const start = startOfWeek(first, weekStart);
  const days = Array.from({ length: 42 }, (_, i) => addDays(start, i));
  const inMonth = (d: Date) => d.getMonth() === first.getMonth();
  const [focus, setFocus] = useState<string | null>(null);
  const stop =
    days.find((d) => dayKey(d) === focus) ??
    days.find((d) => sameDay(d, chosen) && inMonth(d)) ??
    days.find((d) => sameDay(d, today) && inMonth(d)) ??
    first;
  const title = `${MONTHS[first.getMonth()] ?? ""} ${String(first.getFullYear())}`;
  const move = (e: KeyboardEvent, d: Date) => {
    const step =
      e.key === "ArrowLeft"
        ? -1
        : e.key === "ArrowRight"
          ? 1
          : e.key === "ArrowUp"
            ? -7
            : e.key === "ArrowDown"
              ? 7
              : 0;
    if (step === 0) return;
    e.preventDefault();
    e.stopPropagation();
    const next = addDays(d, step);
    if (next.getMonth() !== first.getMonth()) onMonth(next < first ? -1 : 1);
    setFocus(dayKey(next));
    const box = e.currentTarget.closest(".mini");
    window.setTimeout(() => {
      box?.querySelector<HTMLElement>(`[data-day="${dayKey(next)}"]`)?.focus();
    }, 0);
  };
  return (
    <div className="mini">
      <div className="mini-head">
        <h3 aria-live="polite">{title}</h3>
        <button
          type="button"
          className="icon-btn"
          aria-label="Previous Month"
          onClick={() => {
            onMonth(-1);
          }}
        >
          <Icon name="chevronLeft" size="sm" />
        </button>
        <button
          type="button"
          className="icon-btn"
          aria-label="Next Month"
          onClick={() => {
            onMonth(1);
          }}
        >
          <Icon name="chevronRight" size="sm" />
        </button>
      </div>
      <div className="mini-grid" role="grid" aria-label={`${label}, ${title}`}>
        <div role="row" className="mini-row">
          {days.slice(0, 7).map((d) => (
            <span
              key={d.getDay()}
              role="columnheader"
              className="mini-wd"
              title={WEEKDAYS[d.getDay()]}
            >
              {(WEEKDAYS[d.getDay()] ?? "").slice(0, 2)}
            </span>
          ))}
        </div>
        {[0, 1, 2, 3, 4, 5].map((w) => (
          <div role="row" className="mini-row" key={w}>
            {days.slice(w * 7, w * 7 + 7).map((d) => {
              const k = dayKey(d);
              const has = busyDays?.has(k) ?? false;
              const cls = [
                "mini-day",
                inMonth(d) ? "" : "out",
                shaded(d) ? "wk" : "",
                has ? "has" : "",
              ]
                .filter(Boolean)
                .join(" ");
              return (
                <span role="gridcell" key={k} className="mini-cell">
                  <button
                    type="button"
                    className={cls}
                    data-day={k}
                    tabIndex={sameDay(d, stop) ? 0 : -1}
                    aria-current={sameDay(d, today) ? "date" : undefined}
                    aria-pressed={sameDay(d, chosen)}
                    aria-label={`${longDate(d)}${has ? ", Has Events" : ""}`}
                    onClick={() => {
                      setFocus(k);
                      onDay(d);
                    }}
                    onKeyDown={(e) => {
                      move(e, d);
                    }}
                  >
                    {d.getDate()}
                  </button>
                </span>
              );
            })}
          </div>
        ))}
      </div>
    </div>
  );
}

// ------------------------------------------------------------------------ calendars

/** One account's calendars in the pane. */
export interface PaneAccount {
  accountId: string;
  email: string;
  calendars: CalendarWire[];
  sync: CalendarSyncWire;
}

function paneMessage(
  sync: CalendarSyncWire | undefined,
  found: boolean,
): { text: string; bad: boolean } {
  if (sync?.state === "running") return { text: "Looking for calendars…", bad: false };
  if (sync?.state === "finished")
    switch (sync.outcome) {
      case "sign_in_refused":
        return { text: "Not syncing: sign-in refused.", bad: true };
      case "unavailable":
        return { text: "Calendar service not reachable.", bad: false };
      case "failed":
        return { text: "Could not be synced.", bad: true };
      case "too_large_to_keep":
        return { text: "Too many events to keep.", bad: false };
      default:
        return { text: "None found.", bad: false };
    }
  return { text: found ? "Not synced yet." : "Not looked for yet.", bad: false };
}

export function CalendarsList({
  accounts,
  syncs,
  found,
  busy,
  onShown,
  idBase,
  menuFor,
  phone = false,
}: {
  accounts: PaneAccount[];
  syncs: Record<string, CalendarSyncWire>;
  found: boolean;
  busy: ReadonlySet<string>;
  onShown: (cal: CalendarWire, shown: boolean) => void;
  idBase: string;
  /** The "…" menu of a calendar (Import, Refresh Now, Remove…); none: no "…". */
  menuFor?: ((cal: CalendarWire) => MoreItem[]) | undefined;
  phone?: boolean;
}) {
  return (
    <div className="cal-list" role="group" aria-label="Calendars">
      {accounts.map((a) => {
        const sync = syncs[a.accountId] ?? a.sync;
        const msg = paneMessage(sync, found);
        const running = sync.state === "running";
        const failed = new Set(sync.state === "finished" ? sync.failedCalendars : []);
        return (
          <section key={a.accountId} className="pane-sec" aria-label={a.email || "Mail Account"}>
            <h3 className="pane-head">
              <span className="addr">
                <bdi>{a.email || "Mail Account"}</bdi>
              </span>
              {running && <Icon name="loader" size="sm" className="spin" label="Syncing" />}
            </h3>
            {a.calendars.length === 0 ? (
              <p className={msg.bad ? "pane-empty bad" : "pane-empty"}>
                {msg.bad && <Icon name="key" size="sm" />}
                {msg.text}
              </p>
            ) : (
              <ul className="cal-rows">
                {a.calendars.map((c) => {
                  const id = `${idBase}-cal-${c.id}`;
                  const name = clean(c.name) || "Calendar";
                  const sub = c.subscription ?? null;
                  const items = menuFor?.(c) ?? [];
                  return (
                    <li
                      key={c.id}
                      className={`cal-row ${colorClass(c.colorIndex)}`}
                      // An event dropped here moves to this calendar (Ctrl: is copied).
                      data-cal-drop={c.id}
                    >
                      <input
                        type="checkbox"
                        id={id}
                        checked={c.shown}
                        disabled={busy.has(c.id)}
                        onChange={(e) => {
                          onShown(c, e.target.checked);
                        }}
                      />
                      <label htmlFor={id}>
                        <bdi>{name}</bdi>
                        {sub ? (
                          <span className="visually-hidden">, Subscribed, Read Only</span>
                        ) : (
                          c.readOnly && <span className="visually-hidden">, Read Only</span>
                        )}
                        {failed.has(c.id) && (
                          <span className="visually-hidden">, Not Synced Last Time</span>
                        )}
                        {sub?.failingSince != null && (
                          <span className="visually-hidden">, Not Refreshed</span>
                        )}
                      </label>
                      {busy.has(c.id) && <Icon name="loader" size="sm" className="spin ro" />}
                      {(failed.has(c.id) || sub?.failingSince != null) && (
                        <span
                          className="ro warn"
                          title={
                            sub?.failingSince != null
                              ? clean(sub.problemMessage) || "Not Refreshed"
                              : "Not Synced Last Time"
                          }
                        >
                          <Icon name="alert" size="sm" />
                        </span>
                      )}
                      {sub ? (
                        <span className="ro" title={`Subscribed: ${clean(sub.host)} · Read Only`}>
                          <Icon name="link" size="sm" />
                        </span>
                      ) : (
                        c.readOnly && (
                          <span className="ro" title="Read Only">
                            <Icon name="lock" size="sm" />
                          </span>
                        )
                      )}
                      {items.length > 0 && (
                        <span className="cal-row-more">
                          <MoreMenu label={`More For ${name}`} items={items} phone={phone} />
                        </span>
                      )}
                    </li>
                  );
                })}
              </ul>
            )}
          </section>
        );
      })}
    </div>
  );
}

// ------------------------------------------------------------------------ time grid

const pct = (n: number) => `${String(Math.round(n * 10000) / 100)}%`;

/** The current time on a day column, in minutes, or null when `now` is on no day shown. */
function nowMinutes(now: Date, day: Date): number | null {
  return sameDay(now, day) ? now.getHours() * 60 + now.getMinutes() : null;
}

/**
 * Day, Work Week and Week: the day headings, the all-day row, and the hours with the
 * events side by side where they overlap.
 */
export function TimeGrid({
  days,
  occs,
  cals,
  now,
  hour12,
  weekend,
  workHours = DEFAULT_WORK_HOURS,
  buttons,
  scrollRef,
  onDayHeading,
  placeholders,
  phone,
  onSwipe,
}: {
  days: Date[];
  occs: readonly OccurrenceWire[];
  cals: CalIndex;
  now: Date;
  hour12: boolean;
  /** Days off: shaded all day. */
  weekend: (d: Date) => boolean;
  /** Settings → Calendar → Work Hours (hours of the day): the rest is shaded. */
  workHours?: { start: number; end: number };
  buttons: EventButtons;
  scrollRef: RefObject<HTMLDivElement | null>;
  onDayHeading?: ((d: Date) => void) | undefined;
  placeholders: boolean;
  phone?: boolean;
  onSwipe?: ((dir: -1 | 1) => void) | undefined;
}) {
  const placed = placeTimed(occs, days);
  const { lanes, count } = allDayLanes(occs, days);
  const style = {
    "--days": String(days.length),
    "--work-start": String(workHours.start),
    "--work-end": String(workHours.end),
  } as CSSProperties;
  const swipeRef = useRef({ x: 0, y: 0, on: false });
  const down = (e: PointerEvent) => {
    const swipe = swipeRef.current;
    if (!onSwipe || e.pointerType === "mouse") return;
    swipe.x = e.clientX;
    swipe.y = e.clientY;
    swipe.on = true;
  };
  const up = (e: PointerEvent) => {
    const swipe = swipeRef.current;
    if (!onSwipe || !swipe.on) return;
    swipe.on = false;
    const dx = e.clientX - swipe.x;
    const dy = e.clientY - swipe.y;
    if (Math.abs(dx) > 60 && Math.abs(dx) > 2 * Math.abs(dy)) onSwipe(dx < 0 ? 1 : -1);
  };
  return (
    <div className={phone ? "tg tg--phone" : "tg"} style={style}>
      {!phone && (
        <div className="tg-row tg-head">
          <span aria-hidden="true" />
          {days.map((d) => {
            const today = sameDay(d, now);
            const inner = (
              <>
                <span className="wd">{shortWeekday(d)}</span>
                <span className="dn">{d.getDate()}</span>
              </>
            );
            return onDayHeading ? (
              <button
                key={dayKey(d)}
                type="button"
                className={today ? "tg-dh today" : "tg-dh"}
                aria-label={`${longDate(d)}${today ? ", Today" : ""}: Open The Day`}
                aria-current={today ? "date" : undefined}
                onClick={() => {
                  onDayHeading(d);
                }}
              >
                {inner}
              </button>
            ) : (
              <span
                key={dayKey(d)}
                className={today ? "tg-dh today" : "tg-dh"}
                aria-current={today ? "date" : undefined}
              >
                {inner}
              </span>
            );
          })}
        </div>
      )}
      {(count > 0 || !phone) && (
        <div className={phone ? "p-allday" : "tg-row tg-allday"}>
          {!phone && <span className="tg-gl">All Day</span>}
          <div
            className={phone ? "p-allday-list" : "ad-grid"}
            role="group"
            aria-label="All-Day Events"
            data-drop-days={days.map(dayKey).join(",")}
          >
            {lanes.map((l) => {
              const info = cals.get(l.occ.calendarId);
              const id = `${l.occ.key}#ad`;
              const pos = phone
                ? undefined
                : ({
                    gridColumn: `${String(l.first + 1)} / ${String(l.last + 2)}`,
                    gridRow: String(l.lane + 1),
                  } as CSSProperties);
              return (
                <button
                  key={l.occ.key}
                  className={`ad-ev ${colorClass(info?.cal.colorIndex)}${looks(l.occ)}${dragLooks(buttons, l.occ)}`}
                  style={pos}
                  aria-label={eventLabel(l.occ, info, hour12)}
                  {...evProps(buttons, l.occ, id)}
                >
                  <span className="nm">
                    <bdi>{titleOf(l.occ)}</bdi>
                  </span>
                  <Marks o={l.occ} />
                  <DragTip b={buttons} o={l.occ} />
                </button>
              );
            })}
          </div>
        </div>
      )}
      <div
        className="tg-scroll"
        ref={scrollRef}
        onPointerDown={down}
        onPointerUp={up}
        onPointerCancel={() => {
          swipeRef.current.on = false;
        }}
      >
        <div className="tg-row tg-cols">
          <div className="tg-gutter" aria-hidden="true">
            {Array.from({ length: 23 }, (_, i) => i + 1).map((h) => (
              <span
                key={h}
                className="tg-hour"
                style={{ top: `calc(var(--hour-h) * ${String(h)})` }}
              >
                {hourLabel(h, hour12)}
              </span>
            ))}
            {days.some((d) => sameDay(d, now)) && (
              <span
                className="tg-now-l"
                style={{
                  top: `calc(var(--hour-h) * ${String((now.getHours() * 60 + now.getMinutes()) / 60)})`,
                }}
              >
                {timeText(now, hour12)}
              </span>
            )}
          </div>
          {days.map((d, i) => {
            const nowMin = nowMinutes(now, d);
            const list = placed[i] ?? [];
            return (
              <div
                key={dayKey(d)}
                className={weekend(d) ? "tg-day weekend" : "tg-day"}
                data-drop-day={dayKey(d)}
                data-drop-kind="time"
                role="group"
                aria-label={`${longDate(d)}${list.length === 0 ? ", No Timed Events" : ""}`}
              >
                {placeholders && list.length === 0 && i % 2 === 0 && (
                  <>
                    <span className="ev skel" aria-hidden="true" style={skel(9, 1)} />
                    <span className="ev skel" aria-hidden="true" style={skel(13, 1.5)} />
                  </>
                )}
                {list.map((p) => (
                  <TimedEvent
                    key={p.id}
                    p={p}
                    info={cals.get(p.occ.calendarId)}
                    hour12={hour12}
                    buttons={buttons}
                  />
                ))}
                {nowMin !== null && (
                  <span
                    className="now-line"
                    aria-hidden="true"
                    style={{ top: `calc(var(--hour-h) * ${String(nowMin / 60)})` }}
                  />
                )}
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}

const skel = (hour: number, hours: number): CSSProperties => ({
  top: `calc(var(--hour-h) * ${String(hour)})`,
  height: `calc(var(--hour-h) * ${String(hours)})`,
  left: "0%",
  width: "90%",
});

function TimedEvent({
  p,
  info,
  hour12,
  buttons,
}: {
  p: Placed;
  info: CalInfo | undefined;
  hour12: boolean;
  buttons: EventButtons;
}) {
  const o = p.occ;
  const dur = p.endMin - p.startMin;
  const short = dur < SHORT_MINUTES;
  const style: CSSProperties = {
    top: `calc(var(--hour-h) * ${String(p.startMin / 60)})`,
    height: `calc(var(--hour-h) * ${String(Math.max(dur, 20) / 60)})`,
    left: pct(p.col / p.cols),
    width: pct(1 / p.cols),
  };
  const time = timeText(new Date(o.start * 1000), hour12);
  const where = clean(o.location);
  const drag = buttons.drag;
  return (
    <button
      className={`ev ${colorClass(info?.cal.colorIndex)}${looks(o)}${short ? " short" : ""}${dragLooks(buttons, o)}`}
      style={style}
      aria-label={eventLabel(o, info, hour12)}
      {...evProps(buttons, o, p.id)}
    >
      {drag && !isGhost(o) && !o.readOnly && (
        // Its end, dragged: a longer or shorter event (Shift with Up or Down, by keys).
        <span className="ev-grip" aria-hidden="true" {...drag.pointer(o, true)} />
      )}
      <DragTip b={buttons} o={o} />
      <span className="ev-t">
        <span className="nm">
          <bdi>{titleOf(o)}</bdi>
        </span>
        <Marks o={o} />
      </span>
      <span className="ev-m">
        {time}
        {!short && where ? (
          <>
            {" · "}
            <bdi>{where}</bdi>
          </>
        ) : null}
      </span>
    </button>
  );
}

// ------------------------------------------------------------------------ month

/** Month: a cell per day, up to `MONTH_CHIPS` events and "N More" (opens the day). */
export function MonthGrid({
  days,
  month,
  occs,
  cals,
  now,
  hour12,
  buttons,
  focusDay,
  onFocusDay,
  onOpenDay,
  label,
}: {
  days: Date[];
  /** Any day of the month shown. */
  month: Date;
  occs: readonly OccurrenceWire[];
  cals: CalIndex;
  now: Date;
  hour12: boolean;
  buttons: EventButtons;
  focusDay: Date;
  onFocusDay: (d: Date) => void;
  onOpenDay: (d: Date) => void;
  label: string;
}) {
  const weeks: Date[][] = [];
  for (let i = 0; i < days.length; i += 7) weeks.push(days.slice(i, i + 7));
  const stop =
    days.find((d) => sameDay(d, focusDay)) ?? days.find((d) => sameDay(d, now)) ?? days[0];
  const key = (e: KeyboardEvent, d: Date) => {
    const step =
      e.key === "ArrowLeft"
        ? -1
        : e.key === "ArrowRight"
          ? 1
          : e.key === "ArrowUp"
            ? -7
            : e.key === "ArrowDown"
              ? 7
              : 0;
    if (step === 0 || e.altKey) return;
    e.preventDefault();
    onFocusDay(addDays(d, step));
  };
  return (
    <div className="mg-wrap">
      <div className="mg-head" aria-hidden="true">
        {days.slice(0, 7).map((d) => (
          <span key={d.getDay()}>{WEEKDAYS[d.getDay()]}</span>
        ))}
      </div>
      <div className="mg" role="grid" aria-label={label}>
        {weeks.map((w) => (
          <div role="row" className="mg-row" key={dayKey(w[0] ?? now)}>
            {w.map((d) => {
              const list = eventsOn(occs, d);
              const shown = list.length > MONTH_CHIPS ? list.slice(0, MONTH_CHIPS - 1) : list;
              const more = list.length - shown.length;
              const out = d.getMonth() !== month.getMonth();
              const today = sameDay(d, now);
              const inTabOrder = stop !== undefined && sameDay(d, stop);
              return (
                <div
                  role="gridcell"
                  key={dayKey(d)}
                  data-drop-day={dayKey(d)}
                  className={["mc", out ? "out" : "", today ? "today" : ""]
                    .filter(Boolean)
                    .join(" ")}
                >
                  <button
                    type="button"
                    className="mc-n"
                    data-day={dayKey(d)}
                    tabIndex={inTabOrder ? 0 : -1}
                    aria-current={today ? "date" : undefined}
                    aria-label={`${longDate(d)}${today ? ", Today" : ""}, ${list.length === 0 ? "No Events" : plural(list.length, "Event", "Events")}: Open The Day`}
                    onClick={() => {
                      onOpenDay(d);
                    }}
                    onKeyDown={(e) => {
                      key(e, d);
                    }}
                  >
                    {d.getDate()}
                  </button>
                  {shown.map((o) => {
                    const info = cals.get(o.calendarId);
                    const allDay = inAllDayRow(o);
                    const id = `${o.key}#${dayKey(d)}`;
                    return (
                      <button
                        key={o.key}
                        className={`mchip ${colorClass(info?.cal.colorIndex)}${looks(o)}${allDay ? " allday" : ""}${dragLooks(buttons, o)}`}
                        aria-label={eventLabel(o, info, hour12)}
                        {...evProps(buttons, o, id)}
                        // One day in the Tab order at a time: the day the arrows are on,
                        // with its events after it. Arrows on an event move between days.
                        tabIndex={inTabOrder || buttons.drag?.marks.moving === o.key ? 0 : -1}
                        onKeyDown={(e) => {
                          if (dragKey(buttons, e, o)) return;
                          key(e, d);
                        }}
                      >
                        {!allDay && <span className="dot" aria-hidden="true" />}
                        {!allDay && (
                          <span className="tm">
                            {timeText(
                              new Date(Math.max(o.start, Math.floor(d.getTime() / 1000)) * 1000),
                              hour12,
                            )}
                          </span>
                        )}
                        <span className="nm">
                          <bdi>{titleOf(o)}</bdi>
                        </span>
                      </button>
                    );
                  })}
                  {more > 0 && (
                    <button
                      type="button"
                      className="mc-more"
                      aria-label={`${String(more)} More On ${longDate(d)}: Open The Day`}
                      tabIndex={inTabOrder ? 0 : -1}
                      onClick={() => {
                        onOpenDay(d);
                      }}
                      onKeyDown={(e) => {
                        key(e, d);
                      }}
                    >
                      {more} More
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        ))}
      </div>
    </div>
  );
}

// ------------------------------------------------------------------------ agenda

/** Agenda: the days that have events, all-day ones first in each. */
export function AgendaList({
  days,
  occs,
  cals,
  now,
  hour12,
  zone,
  buttons,
  phone,
}: {
  days: Date[];
  occs: readonly OccurrenceWire[];
  cals: CalIndex;
  now: Date;
  hour12: boolean;
  zone: string;
  buttons: EventButtons;
  phone?: boolean;
}) {
  const withEvents = days
    .map((d) => ({ d, list: eventsOn(occs, d) }))
    .filter((x) => x.list.length > 0);
  if (withEvents.length === 0) return null;
  return (
    <div className={phone ? "ag ag--phone" : "ag"}>
      {withEvents.map(({ d, list }) => {
        const today = sameDay(d, now);
        const head = phone ? (
          <h3 className={today ? "pa-day today" : "pa-day"}>
            {today ? `Today · ${dayTitle(d, now)}` : dayTitle(d, now)}
          </h3>
        ) : (
          <h3 className={today ? "ag-dh today" : "ag-dh"}>
            <b>{today ? "Today" : WEEKDAYS[d.getDay()]}</b>
            <span>{shortDate(d)}</span>
          </h3>
        );
        return (
          <section key={dayKey(d)} className={phone ? "pa-sec" : "ag-day"} aria-label={longDate(d)}>
            {head}
            <ul className="ag-list">
              {list.map((o) => {
                const info = cals.get(o.calendarId);
                const id = `${o.key}#${dayKey(d)}`;
                const zoneText = otherZoneText(o, zone, hour12);
                const meta = [
                  clean(o.location),
                  info ? clean(info.cal.name) : "",
                  zoneText ?? "",
                ].filter(Boolean);
                return (
                  <li key={o.key}>
                    <button
                      className={`${phone ? "pa-row" : "ag-row"} ${colorClass(info?.cal.colorIndex)}${looks(o)}`}
                      aria-label={eventLabel(o, info, hour12)}
                      {...evProps(buttons, o, id)}
                    >
                      <span className="ag-time">{whenText(o, hour12)}</span>
                      <span className="ag-bar" aria-hidden="true" />
                      <span className="ag-main">
                        <span className="ag-t">
                          <span className="nm">
                            <bdi>{titleOf(o)}</bdi>
                          </span>
                          <Marks o={o} />
                          {o.status === "tentative" && (
                            <span className="tag tag-amber">Tentative</span>
                          )}
                          {o.status === "cancelled" && (
                            <span className="tag cal-tag-bad">Cancelled</span>
                          )}
                        </span>
                        {meta.length > 0 && (
                          <span className="ag-m">
                            {meta.map((m, i) => (
                              <span key={i}>
                                {i > 0 ? " · " : ""}
                                <bdi>{m}</bdi>
                              </span>
                            ))}
                          </span>
                        )}
                      </span>
                    </button>
                  </li>
                );
              })}
            </ul>
          </section>
        );
      })}
    </div>
  );
}

// ------------------------------------------------------------------------ details

function Linked({ text }: { text: string }) {
  return (
    <>
      {withLinks(text).map((p, i) =>
        p.href ? (
          <a key={i} href={p.href} target="_blank" rel="noopener noreferrer nofollow">
            {p.text}
          </a>
        ) : (
          <span key={i}>{p.text}</span>
        ),
      )}
    </>
  );
}

function personName(p: EventPersonWire): { name: string; address: string } {
  const name = clean(p.name);
  const address = clean(p.address);
  if (p.you) return { name: address ? `You (${address})` : "You", address };
  return { name: name || address || "Someone", address };
}

/** Round three: "Your Answer" of an invitation in the details. */
export interface DetailsAnswer {
  value: MyAnswer | null;
  busy: boolean;
  /** Why the buttons are off (offline…), or null. */
  disabled: string | null;
  /**
   * Meetings D3: the event does not name your address among its people. Your account's own
   * address, offered under Answer As…; the answer buttons show only once it is chosen.
   */
  answerAs?: string | null;
  /** `asSelf`: sent only after Answer As… was chosen. */
  onAnswer: (answer: AnswerChoice, asSelf: boolean) => void;
}

/** Round three: Remove From Calendar of an event its organizer cancelled. */
export interface DetailsRemove {
  asking: boolean;
  busy: boolean;
  onAsk: () => void;
  onYes: () => void;
  onNo: () => void;
}

const ANSWER_BUTTONS: readonly { answer: AnswerChoice; label: string; icon: IconName }[] = [
  { answer: "accepted", label: "Accept", icon: "check" },
  { answer: "tentative", label: "Tentative", icon: "helpCircle" },
  { answer: "declined", label: "Decline", icon: "x" },
];

/** The details of an event: what, when, where, whose, who and the description. */
export function EventDetails({
  occ,
  event,
  error,
  info,
  zone,
  hour12,
  now,
  phone,
  inert = false,
  headingRef,
  onClose,
  labelId,
  actions,
  answer = null,
  remove = null,
}: {
  occ: OccurrenceWire;
  event: EventWire | null;
  error: string | null;
  info: CalInfo | undefined;
  zone: string;
  hour12: boolean;
  now: Date;
  phone: boolean;
  /** Behind the phone's editor sheet: not reachable until it closes. */
  inert?: boolean;
  headingRef: RefObject<HTMLHeadingElement | null>;
  onClose: () => void;
  labelId: string;
  /** Round two: Edit and Delete (and why they are off). */
  actions?: ReactNode;
  /** Round three: the answer buttons of an invitation (null: none). */
  answer?: DetailsAnswer | null;
  /** Round three: Remove From Calendar of a cancelled event (null: not offered). */
  remove?: DetailsRemove | null;
}) {
  const title = titleOf(event ?? occ);
  // Remove From Calendar asks in place: its Remove button takes the focus.
  const removeYes = useRef<HTMLButtonElement>(null);
  const removeAsking = remove?.asking ?? false;
  useEffect(() => {
    if (removeAsking) removeYes.current?.focus();
  }, [removeAsking]);
  // Meetings D3: Answer As…, chosen on purpose for this event only.
  // Kept per occurrence: another event starts without the choice and with the menu shut.
  const [asChosenFor, setAsChosenFor] = useState<string | null>(null);
  const [asMenuFor, setAsMenuFor] = useState<string | null>(null);
  const asChosen = asChosenFor === occ.key;
  const asMenu = asMenuFor === occ.key;
  const asWrap = useRef<HTMLDivElement>(null);
  const asButton = useRef<HTMLButtonElement>(null);
  const asItem = useRef<HTMLButtonElement>(null);
  const firstAnswer = useRef<HTMLButtonElement>(null);
  const chosenNow = useRef(false);

  useEffect(() => {
    if (asMenu) asItem.current?.focus();
  }, [asMenu]);
  useEffect(() => {
    if (asChosen && chosenNow.current) {
      chosenNow.current = false;
      firstAnswer.current?.focus();
    }
  }, [asChosen]);
  // The menu closes on a press outside it.
  useEffect(() => {
    if (!asMenu) return;
    const away = (e: globalThis.PointerEvent) => {
      if (asWrap.current && !asWrap.current.contains(e.target as Node)) setAsMenuFor(null);
    };
    document.addEventListener("pointerdown", away);
    return () => {
      document.removeEventListener("pointerdown", away);
    };
  }, [asMenu]);
  const readOnly = event?.readOnly ?? occ.readOnly;
  const status = event?.status ?? occ.status;
  const changed = event?.changed ?? occ.changed;
  let when: string;
  if (inAllDayRow(occ)) {
    const { first, last } = daysOf(occ);
    when = sameDay(first, last)
      ? `${dayTitle(first, now)} · All Day`
      : `${dayTitle(first, now)} – ${dayTitle(last, now)} · All Day`;
    if (!occ.allDay) when = timeRangeText(occ.start, occ.end, hour12);
  } else {
    const start = new Date(occ.start * 1000);
    const range = timeRangeText(occ.start, occ.end, hour12);
    when = range.includes(" – ") ? range : `${dayTitle(start, now)}, ${range}`;
  }
  const zoneText = otherZoneText(occ, zone, hour12);
  if (zoneText) when += ` (${zoneText})`;
  const repeat: string[] = [];
  if (event?.ruleUnsupported || occ.ruleUnsupported)
    repeat.push("Repeats (Rule Made Elsewhere); only the first occurrence is shown");
  else if (event?.rule)
    // Worded from the series' first day in the viewer's frame, never from a UTC instant:
    // an all-day series by its date, a floating one by its wall-clock start, others by
    // their start in the viewer's zone.
    repeat.push(ruleText(event.rule, ruleDayOf(event)));
  else if (occ.repeats || changed) repeat.push("Repeats");
  const moved =
    changed && event ? movedFromText(event, now, hour12, event.originalStartLocal) : null;
  if (moved) repeat.push(`this day was moved from ${moved}`);
  else if (changed) repeat.push("this day was changed on its own");
  if (event && event.exceptions > 0)
    repeat.push(`${plural(event.exceptions, "day", "days")} left out`);
  const where = clean(event?.location ?? occ.location);
  const description = withoutHidden(event?.description ?? "").trim();
  const calName = info ? clean(info.cal.name) : event ? clean(event.calendarName) : "";
  const people: { p: EventPersonWire; organizer: boolean }[] = [];
  if (event?.organizer) people.push({ p: event.organizer, organizer: true });
  for (const p of event?.attendees ?? []) people.push({ p, organizer: false });
  const organizerName = event?.organizer ? personName(event.organizer).name : "";
  const organizerWho = event?.organizer
    ? clean(event.organizer.name) || clean(event.organizer.address) || "the organizer"
    : "the organizer";
  const asAddress = answer?.answerAs ? clean(answer.answerAs) : "";
  /** Not named among the people and Answer As… not chosen yet: no answer buttons. */
  const asFirst = asAddress !== "" && !asChosen;
  const answerGroup = answer ? (
    <div className={phone ? "det-answer det-answer--bar" : "det-answer"}>
      <span className="q" id={`${labelId}-ans`}>
        Your Answer
      </span>
      {asFirst ? (
        <div className="menu-wrap" ref={asWrap}>
          <button
            type="button"
            className="btn btn-secondary"
            ref={asButton}
            aria-haspopup="menu"
            aria-expanded={asMenu}
            aria-controls={asMenu ? `${labelId}-as` : undefined}
            aria-describedby={`${labelId}-ans-h`}
            disabled={answer.busy || answer.disabled !== null}
            onClick={() => {
              setAsMenuFor((o) => (o === occ.key ? null : occ.key));
            }}
          >
            Answer As…
            <Icon name="chevronDown" size="sm" />
          </button>
          {asMenu && (
            <div
              className="menu"
              role="menu"
              id={`${labelId}-as`}
              aria-label="Answer As"
              onKeyDown={(e) => {
                if (e.key !== "Escape") return;
                e.preventDefault();
                e.stopPropagation();
                setAsMenuFor(null);
                asButton.current?.focus();
              }}
              onBlur={(e) => {
                if (!asWrap.current?.contains(e.relatedTarget)) setAsMenuFor(null);
              }}
            >
              <button
                type="button"
                className="menu-item"
                role="menuitem"
                ref={asItem}
                onClick={() => {
                  setAsMenuFor(null);
                  chosenNow.current = true;
                  setAsChosenFor(occ.key);
                }}
              >
                <bdi className="menu-item__label">{asAddress}</bdi>
                <span className="help">You</span>
              </button>
            </div>
          )}
        </div>
      ) : (
        <div className="answer" role="group" aria-labelledby={`${labelId}-ans`}>
          {ANSWER_BUTTONS.map((b, i) => (
            <button
              key={b.answer}
              type="button"
              className="btn btn-secondary"
              ref={i === 0 ? firstAnswer : undefined}
              aria-pressed={answer.value === b.answer}
              disabled={answer.busy || answer.disabled !== null}
              aria-describedby={`${labelId}-ans-h`}
              onClick={() => {
                answer.onAnswer(b.answer, asAddress !== "" && asChosen);
              }}
            >
              <Icon name={b.icon} size="sm" />
              {b.label}
            </button>
          ))}
        </div>
      )}
      {asAddress !== "" && asChosen && (
        <span className="help">
          You Answer As <bdi>{asAddress}</bdi>
        </span>
      )}
      <span className="help" id={`${labelId}-ans-h`}>
        {answer.disabled ??
          (asFirst ? (
            <>
              Your address is not among the people invited: this reached you through a list or
              another address. Answering as yourself adds you to the organizer&apos;s list as a
              person they did not invite.
            </>
          ) : null)}
        {answer.disabled === null && !asFirst && (
          <>
            {event?.repliesBy === "wemailit" ? "WeMailIt" : "Your calendar server"} sends your
            answer to <bdi>{organizerWho}</bdi>.
            {/* An answer is for the whole invitation: every day of a series. */}
            {changed
              ? " Your answer is for the whole series, not only this changed day."
              : event?.rule || occ.repeats
                ? " Your answer is for every day of the series."
                : ""}
          </>
        )}
      </span>
    </div>
  ) : null;

  const head = (
    <div className="det-head">
      {phone && (
        <button type="button" className="icon-btn tap" aria-label="Back" onClick={onClose}>
          <Icon name="chevronLeft" size="lg" />
        </button>
      )}
      <div className="det-title">
        <h2 id={labelId} ref={headingRef} tabIndex={-1}>
          <bdi>{title}</bdi>
        </h2>
        {(status !== "confirmed" || readOnly || changed) && (
          <span className="tags">
            {status === "cancelled" && <span className="tag cal-tag-bad">Cancelled</span>}
            {status === "tentative" && <span className="tag tag-amber">Tentative</span>}
            {readOnly && (
              <span className="tag tag-neutral">
                <Icon name="lock" size="sm" />
                Read Only
              </span>
            )}
            {changed && <span className="tag tag-neutral">Changed Occurrence</span>}
          </span>
        )}
      </div>
      {!phone && (
        <button
          type="button"
          className="icon-btn"
          aria-label="Close Details"
          title="Close (Escape)"
          onClick={onClose}
        >
          <Icon name="x" />
        </button>
      )}
    </div>
  );

  return (
    <aside
      className={phone ? "det det--phone" : "det"}
      aria-labelledby={labelId}
      inert={inert ? true : undefined}
    >
      {head}
      {actions}
      <div className="det-body">
        <div className="det-line">
          <Icon name="clock" />
          <span>
            {when}
            {repeat.length > 0 && (
              <span className="sub">
                <Icon name={changed ? "repeatOne" : "repeat"} size="sm" /> {repeat.join("; ")}
              </span>
            )}
            {(event?.free ?? occ.free) && <span className="sub">Shown As Free</span>}
          </span>
        </div>
        {where && (
          <div className="det-line">
            <Icon name="pin" />
            <span className="det-text">
              <Linked text={where} />
            </span>
          </div>
        )}
        <div className={`det-line ${colorClass(info?.cal.colorIndex)}`}>
          <span className="sw-dot" aria-hidden="true" />
          <span>
            <bdi>{calName || "Calendar"}</bdi>
            <span className="sub">
              <bdi>{info?.email ?? ""}</bdi>
              {readOnly ? `${info?.email ? " · " : ""}Read Only` : ""}
            </span>
          </span>
        </div>
        {people.length > 0 && (
          <div className="det-line">
            <Icon name="users" />
            <div>
              <span>{plural(people.length + (event?.attendeesMore ?? 0), "Person", "People")}</span>
              <ul className="att-list">
                {people.map(({ p, organizer }, i) => {
                  const { name, address } = personName(p);
                  const tag = organizer
                    ? { text: "Organizer", className: "tag tag-blue" }
                    : answerTag(p.status);
                  return (
                    <li key={i}>
                      <span className="who" title={address || undefined}>
                        <bdi>{name}</bdi>
                      </span>
                      <span className={tag.className}>{tag.text}</span>
                    </li>
                  );
                })}
                {(event?.attendeesMore ?? 0) > 0 && (
                  <li className="att-more">
                    And {plural(event?.attendeesMore ?? 0, "Other", "Others")}
                  </li>
                )}
              </ul>
            </div>
          </div>
        )}
        {description && (
          <div className="det-line">
            <Icon name="text" />
            <p className="det-desc">
              <Linked text={description} />
            </p>
          </div>
        )}
        {!event && !error && (
          <p className="det-loading" role="status">
            Loading The Details…
          </p>
        )}
        {error && (
          <p className="callout bad" role="alert">
            <Icon name="alert" />
            <span>{error}</span>
          </p>
        )}
        {status === "cancelled" ? (
          <div className="callout bad">
            <Icon name="xCircle" />
            <div>
              <strong>Cancelled By The Organizer</strong>
              <p>
                {organizerName ? (
                  <>
                    <bdi>{organizerName}</bdi> cancelled this event.
                  </>
                ) : (
                  "This event was cancelled."
                )}{" "}
                {remove
                  ? "It stays in your calendar until you remove it."
                  : "It stays in the calendar as long as the calendar on the server keeps it."}
              </p>
              {remove && !remove.asking && (
                <div className="acts-row">
                  <button
                    type="button"
                    className="btn btn-secondary"
                    disabled={remove.busy}
                    onClick={remove.onAsk}
                  >
                    <Icon name="trash" size="sm" />
                    Remove From Calendar
                  </button>
                </div>
              )}
            </div>
          </div>
        ) : (
          readOnly && (
            <div className="callout">
              <Icon name="lock" />
              <div>
                <strong>Read Only</strong>
                <p>
                  This calendar is shared with you. You can look at its events but not change them;
                  changes come from its owner.
                </p>
              </div>
            </div>
          )
        )}
        {status === "cancelled" && remove?.asking && (
          <div
            className="det-confirm"
            role="group"
            aria-labelledby={`${labelId}-rm`}
            onKeyDown={(e) => {
              if (e.key !== "Escape" || remove.busy) return;
              e.preventDefault();
              e.stopPropagation();
              remove.onNo();
            }}
          >
            <b id={`${labelId}-rm`}>
              Remove <bdi>{title}</bdi> From <bdi>{calName || "The Calendar"}</bdi>?
            </b>
            <span>
              Calendars have no Trash on the server; WeMailIt keeps a copy for 30 days under
              Recently Deleted. The organizer already cancelled it, so nobody is told.
            </span>
            <div className="acts-row">
              <button
                type="button"
                className="btn btn-danger"
                disabled={remove.busy}
                ref={removeYes}
                onClick={remove.onYes}
              >
                {remove.busy ? "Removing…" : "Remove"}
              </button>
              <button
                type="button"
                className="btn btn-secondary"
                disabled={remove.busy}
                onClick={remove.onNo}
              >
                Keep It
              </button>
            </div>
          </div>
        )}
        {!phone && answerGroup}
      </div>
      {phone && answerGroup}
    </aside>
  );
}

/** The phone's week strip over the day: a button per day, the chosen one pressed. */
export function WeekStrip({
  anchor,
  weekStart,
  now,
  onDay,
}: {
  anchor: Date;
  weekStart: number;
  now: Date;
  onDay: (d: Date) => void;
}) {
  const first = startOfWeek(anchor, weekStart);
  const days = Array.from({ length: 7 }, (_, i) => addDays(first, i));
  return (
    <div className="p-weekbar">
      <button
        type="button"
        className="icon-btn tap"
        aria-label="Previous Day"
        onClick={() => {
          onDay(addDays(anchor, -1));
        }}
      >
        <Icon name="chevronLeft" size="lg" />
      </button>
      <div className="p-week" role="group" aria-label="Days Of The Week">
        {days.map((d) => (
          <button
            key={dayKey(d)}
            type="button"
            className={sameDay(d, now) ? "p-wd today" : "p-wd"}
            aria-pressed={sameDay(d, anchor)}
            aria-current={sameDay(d, now) ? "date" : undefined}
            aria-label={longDate(d)}
            onClick={() => {
              onDay(d);
            }}
          >
            {shortWeekday(d).slice(0, 2)}
            <b>{d.getDate()}</b>
          </button>
        ))}
      </div>
      <button
        type="button"
        className="icon-btn tap"
        aria-label="Next Day"
        onClick={() => {
          onDay(addDays(anchor, 1));
        }}
      >
        <Icon name="chevronRight" size="lg" />
      </button>
    </div>
  );
}
