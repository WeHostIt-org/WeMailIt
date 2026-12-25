import {
  useCallback,
  useEffect,
  useEffectEvent,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type DragEvent,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";

import {
  ApiError,
  type AnswerChoice,
  type CalendarSettingsWire,
  type CalendarSyncWire,
  type CalendarWire,
  type EventEditorWire,
  type EventFieldsWire,
  type EventRangeRequest,
  type EventRangeWire,
  type EventSearchHitWire,
  type EventWire,
  type OccurrenceWire,
} from "../api/types.ts";
import {
  DeleteEventDialog,
  EventEditor,
  NoticeDialog,
  RecentlyDeletedDialog,
  RepeatQuestion,
  type DeleteMeeting,
  type WritableCalendar,
} from "./CalendarWrite.tsx";
import { writeErrorText } from "./writeHelpers.ts";
import {
  ChangeSubscriptionDialog,
  ImportDialog,
  RemovedSubscriptions,
  RemoveSubscriptionDialog,
  SubscribeDialog,
} from "./CalendarFeeds.tsx";
import { ExportDialog } from "./CalendarExport.tsx";
import { failingText, lowerFirst, readCalendarFile, type CalendarFile } from "./feedWords.ts";
import { MoreMenu, type MoreItem } from "../contacts/MoreMenu.tsx";
import { MoveDialogs } from "./EventMove.tsx";
import { useEventMoves, type MoveCalendar } from "./eventMoves.ts";
import { fromDay, isFirstDay, SPLIT_MEETING_TEXT } from "./eventDrag.ts";
import { replyStateOf, replyText } from "./meetingWords.ts";
import { defaultStart, knownZone, newEventFields, occurrenceNumber } from "./eventEdit.ts";
import { realOf, shownDate, shownOccurrences } from "./shownZone.ts";
import { isTauri } from "../engine.ts";
import { PhoneSearchBar } from "../shell/PhoneBars.tsx";
import type { CalendarStatusInfo } from "../shell/StatusBar.tsx";
import { EventSearchPanel } from "./EventSearch.tsx";
import {
  EVENT_SEARCH_BUTTON_ID,
  EVENT_SEARCH_ID,
  type EventSearchControl,
} from "./eventSearchModel.ts";
import type { DrawerButton } from "../shell/TopBar.tsx";
import { Icon } from "../ui/Icon.tsx";
import type { CalendarClient } from "./calendarClient.ts";
import {
  addDays,
  AGENDA_DAYS,
  calendarProblem,
  clean,
  type CalIndex,
  dayKey,
  eventsOn,
  fromDayKey,
  hour12Of,
  inAllDayRow,
  isDeclined,
  isPartial,
  longDate,
  OPEN_AT_HOUR,
  PHONE_VIEWS,
  plural,
  rangeLabel,
  rangeOf,
  sameDay,
  shortDate,
  startOfDay,
  stepAnchor,
  timeText,
  triedText,
  unix,
  viewerZone,
  VIEWS,
  weekStartOf,
  workHoursOf,
  type CalView,
  type PhoneView,
  type Range,
} from "./calendarModel.ts";
import {
  AgendaList,
  CalendarsList,
  EmptyBox,
  EventDetails,
  MiniMonth,
  MonthGrid,
  PhoneBar,
  TimeGrid,
  WeekStrip,
  type EventButtons,
  type PaneAccount,
} from "./CalendarParts.tsx";
import "./calendar.css";

/** Opening Calendar starts a sync by itself only when the last one is older than this. */
export const SYNC_AFTER_MS = 15 * 60_000;
/**
 * A running sync is asked about after this long at first, then less and less often (each
 * wait half as long again as the one before, up to `MAX_POLL_MS`). With the reloads below
 * this stays far inside the server's 300 calendar requests a minute: at most 30 sync
 * questions and 12 reloads a minute at the start, fewer after.
 */
export const POLL_MS = 2000;
export const MAX_POLL_MS = 10_000;
/** While a sync runs, the calendars and events shown are read again at most this often. */
export const RELOAD_MS = 5000;
/** A range the server was too busy for (429) is asked for again after this long. */
const RANGE_RETRY_MS = 5000;
/** A running sync is followed for at most this long; then the window stops and says so. */
export const GIVE_UP_MS = 5 * 60_000;
/** Where the last view is remembered (a convenience of this browser only). */
export const VIEW_KEY = "wemailit.calendar.view";
export const PHONE_VIEW_KEY = "wemailit.calendar.phoneView";
/** Round three: Show Declined Meetings ("on" or "off"), remembered on this device. */
export const DECLINED_KEY = "wemailit.calendar.showDeclined";

export interface CalendarViewProps {
  client: CalendarClient;
  /** The phone layout: one screen at a time. */
  phone: boolean;
  /** The drawer's button (phone layout). */
  drawer?: DrawerButton | undefined;
  /** The drawer's slot for the month picker and the calendars (phone and two-pane). */
  folderSlot?: HTMLElement | null | undefined;
  /** Something was chosen in the drawer (it closes). */
  onPaneChosen?: (() => void) | undefined;
  online: boolean;
  /** Shown (false: kept in the page while another module is shown). */
  visible?: boolean;
  /** The person used the window lately: only then does coming back online sync. */
  recentlyUsed?: () => boolean;
  /** What the status bar says while Calendar is shown. */
  onStatus?: ((status: CalendarStatusInfo | null) => void) | undefined;
  /** An event being edited has changes not saved (its title), or none (null). */
  onDraft?: ((draft: { name: string } | null) => void) | undefined;
  /** Counted up by "Discard Changes" outside the window: the editor closes. */
  discard?: number;
  /** Open this occurrence (a reminder's Open), counted by `n`. */
  show?: { eventId: string; occurrence: number; start: number; n: number } | null;
  /** Counted up when Settings → Calendar was saved: the settings are read again. */
  settingsRev?: number;
  /** Searching events (calendar-next.html, view 3): the top bar's box; absent: no search. */
  eventSearch?: EventSearchControl | undefined;
  /** Tests: the clock, the week's first day (0 = Sunday), 12-hour times, the zone. */
  now?: () => Date;
  weekStart?: number;
  hour12?: boolean;
  zone?: string;
  pollMs?: number;
  maxPollMs?: number;
  reloadMs?: number;
  giveUpMs?: number;
  syncAfterMs?: number;
}

/** Settings → Calendar's Week Starts On (null: as the locale has it). */
const WEEK_STARTS: Record<CalendarSettingsWire["weekStart"], number | null> = {
  auto: null,
  monday: 1,
  sunday: 0,
  saturday: 6,
};

/** Settings → Calendar's Open Calendar In, as a view (null: the last one used). */
const OPEN_IN: Record<CalendarSettingsWire["openIn"], CalView | null> = {
  last: null,
  day: "day",
  work_week: "workweek",
  week: "week",
  month: "month",
  agenda: "agenda",
};

/** How a list of accounts is synced: every one, the ones due, or only follow running ones. */
type SyncMode = "force" | "due" | "follow";

/** The browser tab is in the background (nothing is polled then). */
const pageHidden = (): boolean =>
  typeof document !== "undefined" && document.visibilityState === "hidden";

type AccountRow = PaneAccount;

type Load =
  | { kind: "loading" }
  | { kind: "ready"; found: boolean; accounts: AccountRow[] }
  | { kind: "failed"; error: ApiError | Error };

/** An open event: the occurrence chosen, and the element to give focus back to. */
interface Open {
  occ: OccurrenceWire;
  focusId: string;
}

/** Round two: where making, changing or deleting an event stands. */
type WriteStep =
  /** "Change (or Delete) A Repeating Event": this day or the series. */
  | {
      kind: "ask";
      action: "change" | "delete";
      occ: OccurrenceWire;
      attendees?: number;
      /** Change: This One And All After It, from the series and this day as read. */
      after?: { series: EventEditorWire; day: EventEditorWire };
      /** Change: why This One And All After It is not offered (a meeting). */
      afterReason?: string;
    }
  /** The editor: an event read for editing, or a new one (`editor` null). */
  | {
      kind: "edit";
      editor: EventEditorWire | null;
      initial?: EventFieldsWire;
      calendarId?: string;
      /** This One And All After It: Save splits the series at this occurrence. */
      split?: { occurrence: number };
      n: number;
    }
  /** "Delete X?" for an event that does not repeat. */
  | {
      kind: "delete";
      occ: OccurrenceWire;
      /** Null: an invitation (deleted by the details' id and revision, as a whole). */
      editor: EventEditorWire | null;
      direct?: { eventId: string; revision: string; calendarName: string };
      meeting: DeleteMeeting | null;
    }
  | { kind: "notice"; title: string; text: string }
  | { kind: "deleted" };

/** Subscribe, Change Subscription, Remove Subscription and Import (calendar-next.html, view 5). */
type FeedStep =
  | { kind: "subscribe" }
  | { kind: "change"; cal: CalendarWire }
  | { kind: "remove"; cal: CalendarWire }
  | { kind: "import"; calendarId: string; file: CalendarFile };

/** What survives the window being closed and opened again (Settings and back). */
interface Remembered {
  anchor: string | null;
  open: Open | null;
}

const remembered = new WeakMap<CalendarClient, Remembered>();

function rememberedOf(client: CalendarClient): Remembered {
  let m = remembered.get(client);
  if (!m) {
    m = { anchor: null, open: null };
    remembered.set(client, m);
  }
  return m;
}

const errorOf = (e: unknown): ApiError | Error => (e instanceof Error ? e : new Error(String(e)));

function stored<T extends string>(key: string, allowed: readonly T[], fallback: T): T {
  try {
    const v = localStorage.getItem(key);
    return allowed.find((a) => a === v) ?? fallback;
  } catch {
    return fallback;
  }
}

function store(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Private windows and blocked storage: the view is simply not remembered.
  }
}

/** When the account's calendars were last brought up to date (Unix seconds), or null. */
function lastSyncOf(a: AccountRow): number | null {
  const at = Math.max(a.sync.lastSyncedAt ?? 0, ...a.calendars.map((c) => c.lastSyncedAt ?? 0));
  return at > 0 ? at : null;
}

/** The last time anything was tried for the account (a failed sync counts too). */
function lastTryOf(a: AccountRow): number | null {
  const at = Math.max(lastSyncOf(a) ?? 0, a.sync.finishedAt ?? 0);
  return at > 0 ? at : null;
}

/** The occurrences of a range, kept with the range they answer. */
interface Events {
  rangeKey: string;
  data: EventRangeWire | null;
  error: ApiError | Error | null;
}

/**
 * The occurrences between `from` and `to`. An answer counts only for the request it
 * answers (moving on drops the earlier answers); a reload of the same range keeps what is
 * shown until the new answer is there, and keeps it when the reload fails.
 */
function useEvents(
  client: CalendarClient,
  range: { from: Date; to: Date } | null,
  zone: string,
  rev: { n: number; byItself: boolean },
  /** The zone shown when it is not this device's: the range's days are its days. */
  shown: string | null = null,
  /** Round three: declined meetings too (Show Declined Meetings). */
  showDeclined = false,
): Events & { loading: boolean } {
  const from = range ? realOf(range.from, shown) : 0;
  const to = range ? realOf(range.to, shown) : 0;
  const rangeKey = range
    ? `${String(from)}-${String(to)}-${zone}${showDeclined ? "-declined" : ""}`
    : "";
  const [state, setState] = useState<Events>({ rangeKey: "", data: null, error: null });
  const [answered, setAnswered] = useState("");
  const wanted = useRef("");
  const reqKey = `${rangeKey}#${String(rev.n)}`;
  const byItself = rev.byItself;
  useEffect(() => {
    if (!rangeKey) return;
    wanted.current = reqKey;
    // `showDeclined` is sent only when on (older servers do not know it).
    const request: EventRangeRequest & { showDeclined?: boolean } = {
      from,
      to,
      timeZone: zone,
      ...(showDeclined ? { showDeclined: true } : {}),
    };
    client.events(request, byItself ? { byItself: true } : undefined).then(
      (data) => {
        if (wanted.current !== reqKey) return;
        setState({ rangeKey, data, error: null });
        setAnswered(reqKey);
      },
      (e: unknown) => {
        if (wanted.current !== reqKey) return;
        setState((s) =>
          s.rangeKey === rangeKey
            ? { ...s, error: errorOf(e) }
            : { rangeKey, data: null, error: errorOf(e) },
        );
        setAnswered(reqKey);
      },
    );
  }, [client, rangeKey, reqKey, from, to, zone, byItself, showDeclined]);
  const mine = state.rangeKey === rangeKey;
  return {
    rangeKey,
    data: mine ? state.data : null,
    error: mine ? state.error : null,
    loading: answered !== reqKey,
  };
}

/**
 * The Calendar window, round one (design/mockups/calendar.html, views 1, 5 and 6): the
 * calendars of every account, read-only. Calendars sync together with mail's background
 * sync once the person has asked for them (Find Calendars); opening the window only
 * reads where that stands and starts a sync by itself when one is due. All text comes
 * from the mail server and is shown as text only.
 */
export function CalendarView({
  client,
  phone,
  drawer,
  folderSlot,
  onPaneChosen,
  online,
  visible = true,
  recentlyUsed,
  onStatus,
  onDraft,
  discard = 0,
  show,
  settingsRev = 0,
  eventSearch,
  now: nowOf = () => new Date(),
  weekStart: weekStartProp,
  hour12: hour12Prop,
  zone: zoneProp,
  pollMs = POLL_MS,
  maxPollMs = MAX_POLL_MS,
  reloadMs = RELOAD_MS,
  giveUpMs = GIVE_UP_MS,
  syncAfterMs = SYNC_AFTER_MS,
}: CalendarViewProps) {
  const memory = rememberedOf(client);
  const writer = client.write;
  // Settings → Calendar (round two): read when the window is shown, and after a save.
  const [settings, setSettings] = useState<CalendarSettingsWire | null>(null);
  useEffect(() => {
    if (!writer || !visible) return;
    let live = true;
    writer.calendarSettings().then(
      (s) => {
        if (live) setSettings(s);
      },
      // The window works with its own defaults when the settings cannot be read.
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [writer, visible, settingsRev]);
  const settingsWeekStart = settings ? WEEK_STARTS[settings.weekStart] : null;
  const weekStart = useMemo(
    () => weekStartProp ?? settingsWeekStart ?? weekStartOf(),
    [weekStartProp, settingsWeekStart],
  );
  const workDaysKey = (settings?.workDays ?? []).join(",");
  const workDays = useMemo(
    () =>
      workDaysKey === ""
        ? [1, 2, 3, 4, 5]
        : workDaysKey.split(",").map((d) => ["SU", "MO", "TU", "WE", "TH", "FR", "SA"].indexOf(d)),
    [workDaysKey],
  );
  // Settings → Calendar → Work Hours: the hours outside them are shaded in the time grids.
  const workHours = useMemo(
    () => workHoursOf(settings?.workStart, settings?.workEnd),
    [settings?.workStart, settings?.workEnd],
  );
  const hour12 = useMemo(() => hour12Prop ?? hour12Of(), [hour12Prop]);
  const deviceZone = useMemo(() => zoneProp ?? viewerZone(), [zoneProp]);
  // Settings → Calendar → Time Zone: the days and hours shown are that zone's (and new
  // events are made in it); without one, this device's.
  const shown = settings?.timeZone && knownZone(settings.timeZone) ? settings.timeZone : null;
  const zone = shown ?? deviceZone;
  const [realNow, setNow] = useState(nowOf);
  const now = useMemo(() => shownDate(unix(realNow), shown), [realNow, shown]);
  const shownNow = () => shownDate(unix(nowOf()), shown);
  const today = startOfDay(now);

  const [load, setLoad] = useState<Load>({ kind: "loading" });
  const [syncs, setSyncs] = useState<Record<string, CalendarSyncWire>>({});
  const [syncError, setSyncError] = useState<string | null>(null);
  const [syncBusy, setSyncBusy] = useState(false);
  const [view, setViewState] = useState<CalView>(() =>
    stored(
      VIEW_KEY,
      VIEWS.map((v) => v.id),
      "week",
    ),
  );
  const [phoneView, setPhoneViewState] = useState<PhoneView>(() =>
    stored(
      PHONE_VIEW_KEY,
      PHONE_VIEWS.map((v) => v.id),
      "agenda",
    ),
  );
  // Open Calendar In: applied once, when the settings are first read.
  const [openInDone, setOpenInDone] = useState(false);
  if (settings && !openInDone) {
    setOpenInDone(true);
    const v = OPEN_IN[settings.openIn];
    if (v) {
      setViewState(v);
      const p = PHONE_VIEWS.find((x) => x.id === v);
      if (p) setPhoneViewState(p.id);
    }
  }
  const [anchor, setAnchorState] = useState<Date>(() => fromDayKey(memory.anchor) ?? today);
  const [miniMonth, setMiniMonth] = useState<Date>(anchor);
  const [rev, setRev] = useState({ n: 0, byItself: false });
  const [showDeclined, setShowDeclinedState] = useState(
    () => stored(DECLINED_KEY, ["on", "off"] as const, "off") === "on",
  );
  const setShowDeclined = (on: boolean) => {
    setShowDeclinedState(on);
    store(DECLINED_KEY, on ? "on" : "off");
  };
  const [open, setOpenState] = useState<Open | null>(memory.open);
  const [details, setDetails] = useState<{
    id: string;
    event: EventWire | null;
    error: string | null;
  } | null>(null);
  const [focusId, setFocusId] = useState<string | null>(null);
  const [focusAsk, setFocusAsk] = useState<{ id: string; n: number } | null>(null);
  const [monthFocus, setMonthFocus] = useState<Date>(anchor);
  const [shownBusy, setShownBusy] = useState<ReadonlySet<string>>(new Set());
  const [shownError, setShownError] = useState<string | null>(null);
  const [live, setLive] = useState("");
  const alive = useRef(true);
  const timers = useRef(new Set<number>());
  const scrollRef = useRef<HTMLDivElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const headingRef = useRef<HTMLHeadingElement>(null);
  const headingId = useId();
  const idBase = useId();
  const syncing = useRef(false);
  const focusHeading = useRef(false);
  /** The open event was gone (404) when its details were read again. */
  const [gone, setGone] = useState(false);
  /** The window is shown (read by the sync polling, which stops while it is not). */
  const shownRef = useRef(visible);
  useEffect(() => {
    shownRef.current = visible;
  }, [visible]);

  const setAnchor = useCallback(
    (d: Date) => {
      const day = startOfDay(d);
      setAnchorState(day);
      setMonthFocus(day);
      rememberedOf(client).anchor = dayKey(day);
    },
    [client],
  );
  // The month picker follows the anchor when it moves to another month.
  const [anchorSeen, setAnchorSeen] = useState(dayKey(anchor));
  if (anchorSeen !== dayKey(anchor)) {
    setAnchorSeen(dayKey(anchor));
    if (
      anchor.getMonth() !== miniMonth.getMonth() ||
      anchor.getFullYear() !== miniMonth.getFullYear()
    )
      setMiniMonth(anchor);
  }

  const setOpen = useCallback(
    (o: Open | null) => {
      setOpenState(o);
      rememberedOf(client).open = o;
    },
    [client],
  );

  useEffect(() => {
    alive.current = true;
    const pending = timers.current;
    return () => {
      alive.current = false;
      for (const t of pending) window.clearTimeout(t);
      pending.clear();
    };
  }, []);

  // The current time line moves with the clock while the window is shown.
  const tick = useEffectEvent(() => {
    setNow(nowOf());
  });
  useEffect(() => {
    if (!visible) return;
    const first = window.setTimeout(tick, 0);
    const t = window.setInterval(tick, 60_000);
    return () => {
      window.clearTimeout(first);
      window.clearInterval(t);
    };
  }, [visible]);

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

  // ---------------------------------------------------------------- calendars and sync

  const following = useRef(new Set<string>());
  /** Accounts whose sync is to be followed next (a calendar ticked starts one). */
  const followNext = useRef(new Set<string>());
  /** The accounts as last read, for following a sync asked for later. */
  const rowsRef = useRef<AccountRow[]>([]);

  const loadCalendars = useCallback(
    async (byItself: boolean): Promise<{ found: boolean; rows: AccountRow[] } | null> => {
      try {
        const [view, accounts] = await Promise.all([
          client.calendars(byItself ? { byItself: true } : undefined),
          client.accounts(byItself ? { byItself: true } : undefined).catch(() => []),
        ]);
        if (!alive.current) return null;
        const rows = view.accounts.map((a) => ({
          accountId: a.accountId,
          email: accounts.find((m) => m.id === a.accountId)?.email ?? "",
          calendars: a.calendars,
          sync: a.sync,
        }));
        rowsRef.current = rows;
        setLoad({ kind: "ready", found: view.found, accounts: rows });
        setSyncs((s) => {
          const next = { ...s };
          for (const a of view.accounts)
            if (!following.current.has(a.accountId)) next[a.accountId] = a.sync;
          return next;
        });
        return { found: view.found, rows };
      } catch (e) {
        if (alive.current) setLoad({ kind: "failed", error: errorOf(e) });
        return null;
      }
    },
    [client],
  );

  // Reading the calendars and the range again: never two at once (one asked for meanwhile
  // runs after), and while a sync runs at most once every `reloadMs`.
  const reloading = useRef(false);
  const reloadAgain = useRef(false);
  const lastReload = useRef(0);
  const reloadTimer = useRef<number | null>(null);
  const reloadAll = useCallback(() => {
    if (reloadTimer.current !== null) {
      window.clearTimeout(reloadTimer.current);
      timers.current.delete(reloadTimer.current);
      reloadTimer.current = null;
    }
    if (reloading.current) {
      reloadAgain.current = true;
      return;
    }
    reloading.current = true;
    lastReload.current = Date.now();
    const done = () => {
      reloading.current = false;
      if (!alive.current) return;
      setRev((r) => ({ n: r.n + 1, byItself: true }));
      if (reloadAgain.current) {
        reloadAgain.current = false;
        reloadAll();
      }
    };
    void loadCalendars(true).then(done, done);
  }, [loadCalendars]);
  const reloadSoon = useCallback(() => {
    if (reloadTimer.current !== null) return;
    const wait = Math.max(0, lastReload.current + reloadMs - Date.now());
    const t = window.setTimeout(() => {
      timers.current.delete(t);
      reloadTimer.current = null;
      if (alive.current) reloadAll();
    }, wait);
    reloadTimer.current = t;
    timers.current.add(t);
  }, [reloadAll, reloadMs]);

  /**
   * Follows the calendar sync of one account until it ends: started now (`start`), or one
   * that already runs (background sync, or a calendar ticked). Asks gently: the wait
   * between questions grows from `pollMs` to `maxPollMs`, and nothing is asked while the
   * window or the browser tab is hidden (it is read again when shown). Gives up after
   * `giveUpMs` and says so.
   */
  // Each followed sync that ended (or was given up): what is stored may have changed, so an
  // open search runs again. Counted where the sync ends, not from `running` going false: a
  // sync that starts and ends before a render would never be seen running.
  const [syncsEnded, setSyncsEnded] = useState(0);
  const followSync = useCallback(
    async (a: AccountRow, start: boolean) => {
      following.current.add(a.accountId);
      try {
        let sync = start
          ? await client.syncCalendars(a.accountId)
          : await client.calendarSyncStatus(a.accountId, { byItself: true });
        const began = Date.now();
        let wait = Math.max(1, pollMs);
        let seen = sync.events;
        let calendarsSeen = sync.calendarsTotal;
        for (;;) {
          if (!alive.current) return;
          const now = sync;
          setSyncs((s) => ({ ...s, [a.accountId]: now }));
          if (now.state !== "running") break;
          if (Date.now() - began >= giveUpMs) {
            setSyncError(
              `The calendar sync of ${a.email || "an account"} is taking a long time, so WeMailIt stopped waiting for it. The events here are as of the last sync; press Send And Receive to ask again.`,
            );
            setSyncs((s) => ({ ...s, [a.accountId]: { ...now, state: "idle", running: false } }));
            setSyncsEnded((n) => n + 1);
            return;
          }
          await pause(wait);
          wait = Math.min(Math.max(maxPollMs, pollMs), Math.round(wait * 1.5));
          // Hidden: stop asking; showing the window again reads where the sync stands.
          // (`pause` resolves only while the window is mounted.)
          if (!shownRef.current || pageHidden()) return;
          sync = await client.calendarSyncStatus(a.accountId, { byItself: true });
          // The first sync: calendars and events show as they arrive (not on every answer).
          if (sync.events !== seen || sync.calendarsTotal !== calendarsSeen) {
            seen = sync.events;
            calendarsSeen = sync.calendarsTotal;
            reloadSoon();
          }
        }
        setSyncsEnded((n) => n + 1);
        reloadAll();
      } catch (e) {
        if (!alive.current) return;
        setSyncsEnded((n) => n + 1);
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
    [client, pause, pollMs, maxPollMs, giveUpMs, reloadAll, reloadSoon],
  );

  /**
   * Syncs accounts one after another: every one (`force`: Sync, Find Calendars), only
   * those never synced or not tried for `syncAfterMs` (`due`), or none (`follow`). A sync
   * that already runs is followed, not started again; so is one that ticking a calendar
   * started (`followNext`). One sync is followed at a time.
   */
  const syncAccounts = useCallback(
    async (rows: AccountRow[], mode: SyncMode) => {
      if (syncing.current) return;
      syncing.current = true;
      setSyncBusy(true);
      if (mode === "force") setSyncError(null);
      try {
        const nowSec = Date.now() / 1000;
        for (const a of rows) {
          // Hidden: nothing more is asked (showing the window again reads where things are).
          if (!alive.current || !shownRef.current) return;
          followNext.current.delete(a.accountId);
          const tried = lastTryOf(a);
          const due = tried === null || nowSec - tried > syncAfterMs / 1000;
          if (mode === "force") await followSync(a, true);
          else if (a.sync.running || a.sync.state === "running") await followSync(a, false);
          else if (due && mode === "due") await followSync(a, true);
        }
        for (const id of followNext.current) {
          if (!alive.current || !shownRef.current) return;
          followNext.current.delete(id);
          const a = rowsRef.current.find((r) => r.accountId === id);
          if (a) await followSync(a, false);
        }
      } finally {
        syncing.current = false;
        if (alive.current) setSyncBusy(false);
      }
    },
    [followSync, syncAfterMs],
  );

  // Opening the window (and showing it again): the calendars as stored, then a sync only
  // where one is due, and only once the person has asked for calendars. Offline: when the
  // connection is back.
  const waitingOnline = useRef(false);
  const onShown = useEffectEvent((got: { found: boolean; rows: AccountRow[] } | null) => {
    if (!got?.found) return;
    if (!online) {
      waitingOnline.current = true;
      return;
    }
    void syncAccounts(got.rows, "due");
  });
  useEffect(() => {
    if (!visible) return;
    const t = window.setTimeout(() => {
      void loadCalendars(false).then((got) => {
        onShown(got);
      });
    }, 0);
    return () => {
      window.clearTimeout(t);
    };
  }, [visible, loadCalendars]);

  // Back online: a sync that waited starts, only when the window is shown and the person
  // used it lately; otherwise only what is stored is read again (by itself).
  const onBackOnline = useEffectEvent(() => {
    const used = recentlyUsed ? recentlyUsed() : true;
    const waited = waitingOnline.current;
    const byItself = !(visible && used);
    void loadCalendars(byItself).then((got) => {
      if (!got) return;
      setRev((r) => ({ n: r.n + 1, byItself }));
      if (byItself || !got.found) return;
      waitingOnline.current = false;
      if (waited) void syncAccounts(got.rows, "due");
    });
  });
  const wasOnline = useRef(online);
  useEffect(() => {
    const was = wasOnline.current;
    wasOnline.current = online;
    if (online && !was) onBackOnline();
  }, [online]);

  // The browser tab shown again: a sync that was followed is followed again (nothing was
  // asked while the tab was hidden).
  const onPageShown = useEffectEvent(() => {
    if (!visible || pageHidden()) return;
    const rows = load.kind === "ready" ? load.accounts : [];
    if (!rows.some((a) => (syncs[a.accountId] ?? a.sync).state === "running")) return;
    void loadCalendars(true).then((got) => {
      if (got) void syncAccounts(got.rows, "follow");
    });
  });
  useEffect(() => {
    const changed = () => {
      onPageShown();
    };
    document.addEventListener("visibilitychange", changed);
    return () => {
      document.removeEventListener("visibilitychange", changed);
    };
  }, []);

  const ready = load.kind === "ready" ? load : null;
  const accounts = useMemo(() => ready?.accounts ?? [], [ready]);
  const found = ready?.found ?? false;
  const running = syncBusy || accounts.some((a) => syncs[a.accountId]?.state === "running");
  const syncNow = () => {
    if (ready) void syncAccounts(ready.accounts, "force");
    else
      void loadCalendars(false).then((got) => {
        if (got && online) void syncAccounts(got.rows, "force");
      });
  };

  const calendars = useMemo(() => accounts.flatMap((a) => a.calendars), [accounts]);
  const cals: CalIndex = useMemo(() => {
    const m = new Map<string, { cal: CalendarWire; email: string }>();
    for (const a of accounts) for (const c of a.calendars) m.set(c.id, { cal: c, email: a.email });
    return m;
  }, [accounts]);
  const hidden = calendars.filter((c) => !c.shown).length;

  const setShown = (cal: CalendarWire, shown: boolean) => {
    setShownBusy((s) => new Set(s).add(cal.id));
    setShownError(null);
    client
      .setCalendarShown(cal.id, shown)
      .then(
        (saved) => {
          if (!alive.current) return;
          setLoad((l) =>
            l.kind === "ready"
              ? {
                  ...l,
                  accounts: l.accounts.map((a) => ({
                    ...a,
                    calendars: a.calendars.map((c) => (c.id === saved.id ? { ...c, ...saved } : c)),
                  })),
                }
              : l,
          );
          rowsRef.current = rowsRef.current.map((a) => ({
            ...a,
            calendars: a.calendars.map((c) => (c.id === saved.id ? { ...c, ...saved } : c)),
          }));
          setRev((r) => ({ n: r.n + 1, byItself: false }));
          setLive(`${clean(saved.name) || "Calendar"} ${saved.shown ? "Shown" : "Hidden"}`);
          // A hidden calendar's events are not kept: ticking it starts a sync of its
          // account on the server. Show that it syncs, and read the days again when done.
          if (saved.shown && !cal.shown) {
            const account = saved.accountId || cal.accountId;
            setSyncs((s) => {
              const was = s[account] ?? rowsRef.current.find((a) => a.accountId === account)?.sync;
              return was ? { ...s, [account]: { ...was, state: "running", running: true } } : s;
            });
            followNext.current.add(account);
            void syncAccounts([], "follow");
          }
          // Hiding the calendar of the open event closes it (its details are gone).
          if (!saved.shown && open?.occ.calendarId === saved.id) setOpen(null);
        },
        (e: unknown) => {
          if (!alive.current) return;
          setShownError(errorOf(e).message);
        },
      )
      .finally(() => {
        if (!alive.current) return;
        setShownBusy((s) => {
          const next = new Set(s);
          next.delete(cal.id);
          return next;
        });
      });
  };

  // ---------------------------------------------------------------- the range

  const current: CalView = phone ? (phoneView === "month" ? "month" : phoneView) : view;
  const range: Range = useMemo(
    () => rangeOf(current, anchor, weekStart, workDays),
    [current, anchor, weekStart, workDays],
  );
  const anyCalendars = calendars.length > 0;
  const events = useEvents(client, anyCalendars ? range : null, zone, rev, shown, showDeclined);
  // The server is busy with other range questions (429): what is shown stays, and the
  // days are asked for again a little later (by itself).
  const rangeError = events.error;
  useEffect(() => {
    if (!(rangeError instanceof ApiError) || rangeError.status !== 429 || !visible) return;
    const t = window.setTimeout(() => {
      setRev((r) => ({ n: r.n + 1, byItself: true }));
    }, RANGE_RETRY_MS);
    return () => {
      window.clearTimeout(t);
    };
  }, [rangeError, visible]);

  // A calendar unticked leaves at once, before the days are read again; so does a declined
  // meeting while Show Declined Meetings is off.
  const occs = useMemo(
    () =>
      shownOccurrences(
        (events.data?.occurrences ?? []).filter(
          (o) => cals.get(o.calendarId)?.cal.shown !== false && (showDeclined || !isDeclined(o)),
        ),
        shown,
      ),
    [events.data, cals, shown, showDeclined],
  );

  // The month picker's dots: from the range shown when it covers the picker's month,
  // otherwise from a request of its own.
  const miniRange = useMemo(() => rangeOf("month", miniMonth, weekStart), [miniMonth, weekStart]);
  const miniCovered = miniRange.from >= range.from && miniRange.to <= range.to;
  const miniEvents = useEvents(
    client,
    anyCalendars && !miniCovered ? { from: miniRange.from, to: miniRange.to } : null,
    zone,
    rev,
    shown,
    showDeclined,
  );
  const busyDays = useMemo(() => {
    const data = miniCovered ? events.data : miniEvents.data;
    if (!data) return null;
    const set = new Set<string>();
    const list = shownOccurrences(
      data.occurrences.filter((o) => cals.get(o.calendarId)?.cal.shown !== false),
      shown,
    );
    for (const d of miniRange.days) if (eventsOn(list, d).length > 0) set.add(dayKey(d));
    return set;
  }, [miniCovered, events.data, miniEvents.data, miniRange, cals, shown]);

  const setView = (v: CalView) => {
    setViewState(v);
    store(VIEW_KEY, v);
    setFocusId(null);
  };
  const setPhoneView = (v: PhoneView) => {
    setPhoneViewState(v);
    store(PHONE_VIEW_KEY, v);
    setFocusId(null);
  };
  const step = (dir: -1 | 1) => {
    setAnchor(stepAnchor(current, anchor, dir));
    setFocusId(null);
  };
  const goToday = () => {
    setAnchor(shownNow());
    setFocusId(null);
  };
  const openDay = (d: Date) => {
    setAnchor(d);
    if (phone) setPhoneView("day");
    else setView("day");
  };

  // The time grids open scrolled to 07:30 (once per view and range).
  const gridView = current === "day" || current === "week" || current === "workweek";
  const scrolledFor = useRef("");
  useLayoutEffect(() => {
    if (!gridView) {
      scrolledFor.current = "";
      return;
    }
    if (!visible) return;
    const el = scrollRef.current;
    if (!el) return;
    const key = current;
    if (scrolledFor.current === key) return;
    scrolledFor.current = key;
    const hourH =
      Number.parseFloat(getComputedStyle(el).getPropertyValue("--hour-h")) || (phone ? 56 : 44);
    el.scrollTop = hourH * OPEN_AT_HOUR;
  });

  // ---------------------------------------------------------------- one event

  // The open occurrence as the days now read: event ids stay the same across syncs, so
  // after a sync the occurrence is found by its key, or (an event moved) as the only one
  // of its event.
  const openOcc = useMemo(() => {
    if (!open) return null;
    if (!events.data) return open.occ;
    const same =
      occs.find((o) => o.key === open.occ.key) ??
      (() => {
        const of = occs.filter((o) => o.eventId === open.occ.eventId);
        return of.length === 1 ? of[0] : undefined;
      })();
    return same ?? open.occ;
  }, [open, occs, events.data]);
  const openKey = openOcc?.key ?? null;
  const openEventId = open?.occ.eventId ?? null;
  // The details are read when an event is opened, and again whenever the days are read
  // again (after a sync, ticking a calendar…), so the pane never shows an old copy. Only
  // when the event is really gone (404) does the pane close, and says so.
  const detailsRev = rev.n;
  const onDetailsGone = useEffectEvent((id: string) => {
    if (open?.occ.eventId !== id) return;
    const hiddenNow = cals.get(open.occ.calendarId)?.cal.shown === false;
    const back = open.focusId;
    setOpen(null);
    setFocusAsk((a) => ({ id: back, n: (a?.n ?? 0) + 1 }));
    if (!hiddenNow) setGone(true);
  });
  useEffect(() => {
    if (!openEventId) return;
    let live = true;
    client.event(openEventId).then(
      (event) => {
        if (live) setDetails({ id: openEventId, event, error: null });
      },
      (e: unknown) => {
        if (!live) return;
        if (e instanceof ApiError && e.status === 404) {
          onDetailsGone(openEventId);
          return;
        }
        // Reading again failed (offline, too many requests…): keep the copy shown.
        setDetails((d) =>
          d?.id === openEventId && d.event
            ? d
            : { id: openEventId, event: null, error: errorOf(e).message },
        );
      },
    );
    return () => {
      live = false;
    };
  }, [client, openEventId, detailsRev]);
  const shownDetails = details && details.id === openEventId ? details : null;

  const openEvent = (o: OccurrenceWire, id: string) => {
    focusHeading.current = true;
    setGone(false);
    setFocusId(id);
    setOpen({ occ: o, focusId: id });
  };
  const closeEvent = () => {
    const back = open?.focusId ?? null;
    setOpen(null);
    if (back) setFocusAsk((a) => ({ id: back, n: (a?.n ?? 0) + 1 }));
  };
  useEffect(() => {
    // A reminder's Open ("#show") moves to the details too.
    if (!open || (!focusHeading.current && !open.focusId.endsWith("#show"))) return;
    focusHeading.current = false;
    headingRef.current?.focus();
  }, [open]);

  // Focus asked for (after closing the details, after arrows): the element with that id.
  useEffect(() => {
    if (!focusAsk) return;
    const el = [...(bodyRef.current?.querySelectorAll<HTMLElement>("[data-focus-id]") ?? [])].find(
      (x) => x.dataset.focusId === focusAsk.id,
    );
    el?.focus();
  }, [focusAsk]);

  // ---------------------------------------------------------------- round two: writing

  const [writeStep, setStep] = useState<WriteStep | null>(null);
  const [stepBusy, setStepBusy] = useState(false);
  const [toast, setToast] = useState<{
    text: string;
    deleted: boolean;
    /** Round three: Undo of a decline (or Show Declined Meetings). */
    undo?: { label: string; run: () => void } | undefined;
    /** How long it stays (milliseconds; 8 seconds when not said). */
    ms?: number | undefined;
  } | null>(null);
  /** The pointer is on the toast or it has the focus: it stays. */
  const [toastHeld, setToastHeld] = useState(false);
  const [draft, setDraftState] = useState<string | null>(null);
  const setDraft = useCallback((name: string | null) => {
    setDraftState(name);
  }, []);
  useEffect(() => {
    onDraft?.(draft === null ? null : { name: draft });
  }, [draft, onDraft]);
  // Closing the browser tab with a changed event: the browser's own question.
  useEffect(() => {
    if (draft === null) return;
    const ask = (e: BeforeUnloadEvent) => {
      e.preventDefault();
    };
    window.addEventListener("beforeunload", ask);
    return () => {
      window.removeEventListener("beforeunload", ask);
    };
  }, [draft]);
  // "Discard Changes" outside the window (Settings, signing out…): the editor closes.
  const [discardSeen, setDiscardSeen] = useState(discard);
  if (discardSeen !== discard) {
    setDiscardSeen(discard);
    if (writeStep?.kind === "edit") setStep(null);
    setDraftState(null);
  }
  const writable: WritableCalendar[] = useMemo(
    () =>
      accounts.flatMap((a) =>
        a.calendars
          .filter((c) => !c.readOnly && c.shown)
          .map((c) => ({ id: c.id, name: c.name, email: a.email, colorIndex: c.colorIndex })),
      ),
    [accounts],
  );
  const reload = () => {
    setRev((r) => ({ n: r.n + 1, byItself: false }));
  };
  const say = (
    text: string,
    deleted = false,
    undo?: { label: string; run: () => void },
    ms?: number,
  ) => {
    setLive(text);
    setToastHeld(false);
    setToast({ text, deleted, undo, ms });
  };

  // ------------------------------------------- subscribed calendars and calendar files

  const feeds = client.feeds ?? null;
  const [feedStep, setFeedStep] = useState<FeedStep | null>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  /** The calendar a file chosen with Import… goes to first. */
  const importTo = useRef<string | null>(null);
  const openFile = async (file: File, calendarId: string | null) => {
    const target = calendarId ?? writable[0]?.id ?? null;
    if (!target) {
      setStep({
        kind: "notice",
        title: "Nowhere To Import",
        text: "None of your calendars can be changed here, so the file cannot be imported.",
      });
      return;
    }
    const got = await readCalendarFile(file);
    if (!alive.current) return;
    if ("problem" in got) setStep({ kind: "notice", title: "Cannot Import", text: got.problem });
    else setFeedStep({ kind: "import", calendarId: target, file: got });
  };
  const chooseFile = (calendarId: string | null) => {
    importTo.current = calendarId;
    if (fileInput.current) {
      fileInput.current.value = "";
      fileInput.current.click();
    }
  };
  // A subscribed calendar that cannot be refreshed: said once in this window (Try Now).
  const failingSaid = useRef(new Set<string>());
  const failingKey = (c: CalendarWire) => `${c.id}:${String(c.subscription?.failingSince ?? "")}`;
  const refreshNow = (cal: CalendarWire) => {
    if (!feeds) return;
    const name = clean(cal.name) || "Calendar";
    setShownBusy((s) => new Set(s).add(cal.id));
    feeds
      .refreshSubscription(cal.id)
      .then(
        (got) => {
          if (!alive.current) return;
          // Said here: not again as soon as the calendars are read.
          failingSaid.current.add(failingKey(got.calendar));
          reloadAll();
          if (got.problem)
            say(
              `“${name}” could not be refreshed${got.message ? ` (${lowerFirst(got.message)})` : ""}. The events read before are still shown.`,
            );
          else say(`Refreshed “${name}”.`);
        },
        (e: unknown) => {
          if (alive.current) say(writeErrorText(e));
        },
      )
      .finally(() => {
        if (!alive.current) return;
        setShownBusy((s) => {
          const next = new Set(s);
          next.delete(cal.id);
          return next;
        });
      });
  };
  const sayFailing = useEffectEvent(() => {
    if (!feeds || toast) return;
    for (const a of accounts)
      for (const c of a.calendars) {
        const text = failingText(c, nowOf());
        const key = failingKey(c);
        if (!text || failingSaid.current.has(key)) continue;
        failingSaid.current.add(key);
        say(
          text,
          false,
          {
            label: "Try Now",
            run: () => {
              refreshNow(c);
            },
          },
          15_000,
        );
        return;
      }
  });
  useEffect(() => {
    if (!visible) return;
    const t = window.setTimeout(() => {
      sayFailing();
    }, 0);
    return () => {
      window.clearTimeout(t);
    };
  }, [accounts, visible]);
  // Export As Calendar File (calendar-export-save-all.html, D1, D2): your calendars and the
  // ones shared with you, never a subscription; the web needs a connection, the desktop app
  // exports from the copy on the computer.
  const exporter = client.exportCalendar ?? null;
  const desktop = isTauri();
  const [exportCal, setExportCal] = useState<CalendarWire | null>(null);
  const exportItem = (c: CalendarWire): MoreItem[] =>
    exporter && !c.subscription
      ? [
          {
            icon: "download",
            label: "Export As Calendar File…",
            disabled:
              !online && !desktop
                ? "Needs A Connection"
                : !c.shown
                  ? "Show The Calendar To Export It"
                  : null,
            onSelect: () => {
              setExportCal(c);
            },
          },
        ]
      : [];
  const calendarMenu = (c: CalendarWire): MoreItem[] => {
    if (!feeds) return exportItem(c);
    if (c.subscription)
      return [
        {
          icon: "refresh",
          label: "Refresh Now",
          disabled: online ? null : "Needs A Connection",
          onSelect: () => {
            refreshNow(c);
          },
        },
        {
          icon: "pen",
          label: "Change Subscription…",
          disabled: online ? null : "Needs A Connection",
          onSelect: () => {
            setFeedStep({ kind: "change", cal: c });
          },
        },
        {
          icon: "trash",
          label: "Remove Subscription…",
          danger: true,
          separated: true,
          disabled: online ? null : "Needs A Connection",
          onSelect: () => {
            setFeedStep({ kind: "remove", cal: c });
          },
        },
      ];
    if (writer && !c.readOnly && writable.some((w) => w.id === c.id))
      return [
        {
          icon: "upload",
          label: "Import From File…",
          disabled: online ? null : "Needs A Connection",
          onSelect: () => {
            chooseFile(c.id);
          },
        },
        ...exportItem(c),
      ];
    return exportItem(c);
  };
  const exportDialog =
    exporter && exportCal ? (
      <ExportDialog
        cal={exportCal}
        exportCalendar={exporter}
        desktop={desktop}
        online={online}
        phone={phone}
        zone={zone}
        hour12={hour12}
        onClose={() => {
          setExportCal(null);
        }}
        onDone={(text) => {
          setExportCal(null);
          say(text);
        }}
      />
    ) : null;
  const addMenu: MoreItem[] = feeds
    ? [
        {
          icon: "link",
          label: "Subscribe To A Calendar…",
          disabled: online ? null : "Needs A Connection",
          onSelect: () => {
            setFeedStep({ kind: "subscribe" });
          },
        },
        ...(writer
          ? [
              {
                icon: "upload" as const,
                label: "Import From File…",
                disabled: !online
                  ? "Needs A Connection"
                  : writable.length === 0
                    ? "No Calendar Of Yours Can Be Changed Here"
                    : null,
                onSelect: () => {
                  chooseFile(null);
                },
              },
            ]
          : []),
      ]
    : [];
  // An .ics file dropped on the window: imported into the calendar it was dropped on (its row
  // in the pane), else the first of yours.
  const dropHandlers =
    feeds && writer
      ? {
          onDragOver: (e: DragEvent<HTMLElement>) => {
            if (e.dataTransfer.types.includes("Files")) {
              e.preventDefault();
              e.dataTransfer.dropEffect = "copy";
            }
          },
          onDrop: (e: DragEvent<HTMLElement>) => {
            const file = e.dataTransfer.files[0];
            if (!file) return;
            e.preventDefault();
            const row =
              e.target instanceof Element
                ? e.target.closest<HTMLElement>("[data-cal-drop]")?.dataset.calDrop
                : undefined;
            const onto = row && writable.some((w) => w.id === row) ? row : null;
            if (online) void openFile(file, onto);
          },
        }
      : {};
  const feedDialogs = feeds ? (
    <>
      <input
        ref={fileInput}
        type="file"
        accept=".ics,text/calendar"
        hidden
        onChange={(e) => {
          const file = e.target.files?.[0];
          if (file) void openFile(file, importTo.current);
        }}
      />
      {feedStep?.kind === "subscribe" && (
        <SubscribeDialog
          feeds={feeds}
          accounts={accounts.map((a) => ({ accountId: a.accountId, email: a.email }))}
          phone={phone}
          online={online}
          onClose={() => {
            setFeedStep(null);
          }}
          onSubscribed={(cal) => {
            setFeedStep(null);
            reloadAll();
            say(`Subscribed to “${clean(cal.name) || "Calendar"}”. It is read only.`);
          }}
        />
      )}
      {feedStep?.kind === "change" && (
        <ChangeSubscriptionDialog
          feeds={feeds}
          cal={feedStep.cal}
          phone={phone}
          online={online}
          onClose={() => {
            setFeedStep(null);
          }}
          onChanged={(cal) => {
            setFeedStep(null);
            reloadAll();
            say(`Saved “${clean(cal.name) || "Calendar"}”.`);
          }}
        />
      )}
      {feedStep?.kind === "remove" && (
        <RemoveSubscriptionDialog
          feeds={feeds}
          cal={feedStep.cal}
          phone={phone}
          online={online}
          onClose={() => {
            setFeedStep(null);
          }}
          onRemoved={() => {
            const name = clean(feedStep.cal.name) || "Calendar";
            setFeedStep(null);
            reloadAll();
            say(
              `Removed “${name}”. WeMailIt keeps it for 30 days under Recently Deleted.`,
              writer !== null,
            );
          }}
        />
      )}
      {feedStep?.kind === "import" && (
        <ImportDialog
          feeds={feeds}
          file={feedStep.file}
          calendarId={feedStep.calendarId}
          calendars={writable}
          phone={phone}
          online={online}
          hour12={hour12}
          zone={zone}
          onClose={() => {
            setFeedStep(null);
          }}
          onImported={(added, missed, calendarName) => {
            setFeedStep(null);
            reload();
            say(
              `Imported ${added === 1 ? "1 event" : `${String(added)} events`} into “${calendarName}”.` +
                (missed > 0
                  ? ` ${missed === 1 ? "1 event was" : `${String(missed)} events were`} not added.`
                  : ""),
            );
          }}
        />
      )}
    </>
  ) : null;

  /** The editor of `occ`: the series (`series`) or this day only. */
  const editorFor = async (occ: OccurrenceWire, series: boolean): Promise<EventEditorWire> => {
    if (!writer) throw new Error("Calendar changes are not available here.");
    if (occ.changed) {
      const own = await writer.eventEditor(occ.eventId);
      if (series && own.seriesEventId) return writer.eventEditor(own.seriesEventId);
      return own;
    }
    const n = occurrenceNumber(occ);
    if (occ.repeats && !series && n !== null) return writer.eventEditor(occ.eventId, n);
    return writer.eventEditor(occ.eventId);
  };
  const failed = (title: string, e: unknown) => {
    if (e instanceof ApiError && e.status === 404) {
      reload();
      setStep({
        kind: "notice",
        title: "This Event Is No Longer Here",
        text: "It was removed on the mail server, or its calendar was hidden. Nothing was changed.",
      });
      return;
    }
    setStep({ kind: "notice", title, text: writeErrorText(e) });
  };
  const openEditor = async (occ: OccurrenceWire, series: boolean) => {
    setStepBusy(true);
    try {
      const editor = await editorFor(occ, series);
      if (!editor.editable || !editor.fields)
        setStep({
          kind: "notice",
          title: "This Event Cannot Be Changed Here",
          text: editor.reason ?? "WeMailIt cannot change this event.",
        });
      else setStep({ kind: "edit", editor, n: Date.now() });
    } catch (e) {
      failed("The Event Cannot Be Opened", e);
    } finally {
      setStepBusy(false);
    }
  };
  const repeating = (o: OccurrenceWire) => o.repeats || o.changed;
  /**
   * A changed day whose series is not stored with it (an invitation to one day of someone
   * else's series): its own editor, as a single event; null for any other occurrence.
   * There is no series to ask about, so no "This Event Only" question.
   */
  const loneChangedDay = async (occ: OccurrenceWire): Promise<EventEditorWire | null> => {
    if (!occ.changed || !writer) return null;
    const own = await writer.eventEditor(occ.eventId);
    return own.seriesEventId ? null : own;
  };
  const startEdit = async (occ: OccurrenceWire) => {
    if (!repeating(occ)) {
      void openEditor(occ, false);
      return;
    }
    if (occ.changed) {
      setStepBusy(true);
      try {
        const own = await loneChangedDay(occ);
        if (own) {
          if (!own.editable || !own.fields)
            setStep({
              kind: "notice",
              title: "This Event Cannot Be Changed Here",
              text: own.reason ?? "WeMailIt cannot change this event.",
            });
          else setStep({ kind: "edit", editor: own, n: Date.now() });
          return;
        }
      } catch (e) {
        failed("The Event Cannot Be Opened", e);
        return;
      } finally {
        setStepBusy(false);
      }
    }
    // This One And All After It: a later day (not the first, not one changed on its own) of
    // a series without people; for a meeting the question says why it is not offered.
    if (writer?.splitSeries && !occ.changed) {
      setStepBusy(true);
      try {
        const series = await editorFor(occ, true);
        const sf = series.fields;
        if (sf && series.editable && sf.attendees.length > 0) {
          setStep({ kind: "ask", action: "change", occ, afterReason: SPLIT_MEETING_TEXT });
          return;
        }
        if (sf && series.editable) {
          const day = await editorFor(occ, false);
          if (
            day.fields &&
            day.editable &&
            day.occurrence !== null &&
            !isFirstDay(sf, day.fields)
          ) {
            setStep({ kind: "ask", action: "change", occ, after: { series, day } });
            return;
          }
        }
      } catch (e) {
        failed("The Event Cannot Be Opened", e);
        return;
      } finally {
        setStepBusy(false);
      }
    }
    setStep({ kind: "ask", action: "change", occ });
  };
  /** This One And All After It: the series' editor, from this day, saved as a split. */
  const openSplit = (series: EventEditorWire, day: EventEditorWire) => {
    if (!series.fields || !day.fields || day.occurrence == null) return;
    setStep({
      kind: "edit",
      editor: series,
      initial: fromDay(series.fields, day.fields),
      split: { occurrence: day.occurrence },
      n: Date.now(),
    });
  };
  const startDelete = async (occ: OccurrenceWire, event: EventWire | null) => {
    const role = roleOf(event);
    // An invitation is deleted as a whole (one day of it cannot be), with "Tell The
    // Organizer I Decline"; the editor (only the organizer's) is not needed.
    if (role === "attendee" && event) {
      setStep({
        kind: "delete",
        occ,
        editor: null,
        direct: {
          eventId: event.id,
          revision: event.revision ?? "",
          calendarName: clean(event.calendarName),
        },
        meeting: {
          role: "attendee",
          organizer: organizerWho(event),
          answer: event.myAnswer ?? null,
        },
      });
      return;
    }
    const attendees = role === "organizer" && event ? attendeeCount(event) : 0;
    const meeting: DeleteMeeting | null = attendees > 0 ? { role: "organizer", attendees } : null;
    let lone: EventEditorWire | null = null;
    if (occ.changed) {
      setStepBusy(true);
      try {
        lone = await loneChangedDay(occ);
      } catch (e) {
        failed("The Event Cannot Be Deleted", e);
        return;
      } finally {
        setStepBusy(false);
      }
    }
    if (repeating(occ) && !lone) {
      setStep({ kind: "ask", action: "delete", occ, attendees });
      return;
    }
    setStepBusy(true);
    try {
      const editor = lone ?? (await editorFor(occ, false));
      if (!editor.editable)
        setStep({
          kind: "notice",
          title: "This Event Cannot Be Deleted Here",
          text: editor.reason ?? "WeMailIt cannot delete this event.",
        });
      else setStep({ kind: "delete", occ, editor, meeting });
    } catch (e) {
      failed("The Event Cannot Be Deleted", e);
    } finally {
      setStepBusy(false);
    }
  };
  const doDelete = async (
    occ: OccurrenceWire,
    series: boolean,
    known: EventEditorWire | null,
    tell = true,
    /** An invitation or a cancelled event: deleted as a whole by the details' version. */
    direct: { eventId: string; revision: string } | null = null,
    /** What the toast adds (who was told). */
    told = "",
  ): Promise<void> => {
    if (!writer) return;
    setStepBusy(true);
    const name = clean(occ.summary) || "No Title";
    try {
      let target: { eventId: string; revision: string };
      let oneDay = false;
      let n: number | null = null;
      if (direct) target = direct;
      else {
        const editor = known ?? (await editorFor(occ, series));
        if (!editor.editable) {
          setStep({
            kind: "notice",
            title: "This Event Cannot Be Deleted Here",
            text: editor.reason ?? "WeMailIt cannot delete this event.",
          });
          return;
        }
        target = { eventId: editor.eventId, revision: editor.revision ?? "" };
        oneDay = repeating(occ) && !series;
        n = occurrenceNumber(occ);
      }
      const result = await writer.deleteEvent(target.eventId, {
        occurrence: oneDay && !occ.changed ? n : null,
        series: !oneDay,
        revision: target.revision,
        tell,
      });
      reload();
      if (result.outcome === "deleted") {
        setStep(null);
        setRemoveAsk(null);
        if (open?.occ.eventId === occ.eventId || (series && open?.occ.key === occ.key))
          setOpen(null);
        say(
          (oneDay
            ? `Deleted “${name}” on ${longDate(new Date(occ.start * 1000))} from its series.`
            : `Deleted “${name}”. WeMailIt keeps a copy for 30 days under Recently Deleted.`) +
            told,
          !oneDay,
        );
      } else if (result.outcome === "changed")
        setStep({
          kind: "notice",
          title: `${name} Was Changed Elsewhere`,
          text: "It was changed on the mail server after you opened it, so it was not deleted. Look at it again, then delete it if you still want to.",
        });
      else if (result.outcome === "gone") {
        setOpen(null);
        setStep({
          kind: "notice",
          title: `${name} Is Already Gone`,
          text: "It had already been removed on the mail server.",
        });
      } else if (result.outcome === "unavailable")
        setStep({
          kind: "notice",
          title: "The Mail Server Did Not Answer",
          text: `WeMailIt cannot tell whether “${name}” was deleted. A copy is kept under Recently Deleted; the next sync shows whether it is still in the calendar.`,
        });
      else
        setStep({
          kind: "notice",
          title: "Nothing Was Deleted",
          text: `WeMailIt could not keep a copy of “${name}” under Recently Deleted (it is full), so the event was not deleted.`,
        });
    } catch (e) {
      failed("The Event Was Not Deleted", e);
    } finally {
      setStepBusy(false);
    }
  };
  // ---------------------------------------------------------------- round three: answers

  const [answering, setAnswering] = useState(false);
  /** The occurrence (key) whose Remove From Calendar is being asked about. */
  const [removeAsk, setRemoveAsk] = useState<string | null>(null);
  const answerEvent = async (
    occ: OccurrenceWire,
    event: EventWire,
    answer: AnswerChoice,
    /** Undo of a decline: the event is read again first (the decline changed its version). */
    fresh = false,
    /** Meetings D3: Answer As… was chosen (the event does not name your address). */
    asSelf = false,
  ) => {
    if (!writer) return;
    const name = clean(event.summary) || "No Title";
    const before = event.myAnswer ?? null;
    setAnswering(true);
    try {
      const revision = fresh
        ? ((await client.event(event.id)).revision ?? "")
        : (event.revision ?? "");
      const result = await writer.answerEvent(event.id, {
        answer,
        revision,
        sendReply: true,
        ...(asSelf ? { answerAsSelf: true } : {}),
      });
      reload();
      if (result.outcome === "saved") {
        // A declined invitation leaves the calendar views (unless declined ones are shown).
        const hidden = answer === "declined" && !showDeclined;
        if (hidden && open?.occ.key === occ.key) setOpen(null);
        const what =
          answer === "accepted"
            ? `You accepted “${name}”.`
            : answer === "tentative"
              ? `You answered Tentative to “${name}”.`
              : `You declined “${name}”${hidden ? "; it is no longer shown" : ""}.`;
        const reply = replyText(replyStateOf(result, event.repliesBy), organizerWho(event));
        // Undo a decline: answer as before; with no earlier answer, show the declined ones
        // so it can be answered again.
        const undo =
          answer !== "declined"
            ? undefined
            : before === "accepted" || before === "tentative"
              ? {
                  label: "Undo",
                  run: () => {
                    void answerEvent(occ, event, before, true, asSelf);
                  },
                }
              : hidden
                ? {
                    label: "Show Declined Meetings",
                    run: () => {
                      setShowDeclined(true);
                    },
                  }
                : undefined;
        say(`${what} ${reply}`, false, undo);
      } else if (result.outcome === "changed")
        setStep({
          kind: "notice",
          title: `${name} Was Changed Elsewhere`,
          text: "It was changed on the mail server after you opened it, so your answer was not saved and nothing was sent. Look at it again, then answer.",
        });
      else {
        setOpen(null);
        setStep({
          kind: "notice",
          title: `${name} Is Already Gone`,
          text: "It had already been removed on the mail server. Nothing was sent.",
        });
      }
    } catch (e) {
      failed("Your Answer Was Not Saved", e);
    } finally {
      setAnswering(false);
    }
  };

  const newEvent = (day?: Date) => {
    if (!writer || writable.length === 0) return;
    const newZone = settings?.timeZone ?? zone;
    const base = day ?? (anchor >= range.from && anchor < range.to ? anchor : today);
    const at = defaultStart(dayKey(base), Math.floor(nowOf().getTime() / 1000), newZone);
    setStep({
      kind: "edit",
      editor: null,
      initial: newEventFields(at, newZone, settings),
      calendarId: writable[0]?.id ?? "",
      n: Date.now(),
    });
  };
  const saved = (result: { eventId?: string | null; kept: boolean }, fields: EventFieldsWire) => {
    const name = clean(fields.summary) || "No Title";
    const editing = writeStep?.kind === "edit" ? writeStep.editor : null;
    setStep(null);
    setDraftState(null);
    reload();
    if (open && result.eventId !== open.occ.eventId) setOpen(null);
    say(
      result.kept
        ? `Saved “${name}” on the mail server.`
        : `Saved “${name}” on the mail server. It shows here after the next sync.`,
    );
    // A new event: its days are shown.
    if (!editing) {
      const day = fromDayKey(fields.startDate);
      if (day && (day < range.from || day >= range.to)) setAnchor(day);
    }
  };
  // The toast leaves after a while; not while the pointer is on it or it has the focus
  // (Undo stays within reach, review L6): its time starts again once left.
  useEffect(() => {
    if (!toast || toastHeld) return;
    const t = window.setTimeout(() => {
      setToast(null);
    }, toast.ms ?? 8000);
    return () => {
      window.clearTimeout(t);
    };
  }, [toast, toastHeld]);

  // A reminder's Open: its day is shown, and the event opened once the days are read.
  const [showSeen, setShowSeen] = useState(0);
  const [pendingShow, setPendingShow] = useState<{
    eventId: string;
    occurrence: number;
    /** A search result: the occurrence's own key. */
    key?: string;
  } | null>(null);
  if (show && show.n !== showSeen) {
    setShowSeen(show.n);
    setPendingShow({ eventId: show.eventId, occurrence: show.occurrence });
    setAnchor(shownDate(show.start, shown));
  }
  // Once the days are read, the event is opened (during render: state of this view only).
  if (pendingShow && events.data) {
    const key = pendingShow.key ?? `${pendingShow.eventId}@${String(pendingShow.occurrence)}`;
    const occ =
      occs.find((o) => o.key === key) ?? occs.find((o) => o.eventId === pendingShow.eventId);
    if (occ) {
      const id = `${occ.key}#show`;
      setPendingShow(null);
      setGone(false);
      setFocusId(id);
      setOpen({ occ, focusId: id });
    }
  }

  // ---------------------------------------------------------------- searching events

  // A result chosen: the calendar jumps to its day and opens it; the results stay.
  const chooseHit = (hit: EventSearchHitWire) => {
    const o = hit.occurrence;
    setPendingShow({ eventId: o.eventId, occurrence: o.start, key: o.key });
    const day = o.allDay ? fromDayKey(o.startDate) : null;
    setAnchor(day ?? shownDate(o.start, shown));
  };
  const hiddenCals = useMemo(() => calendars.filter((c) => !c.shown), [calendars]);
  const shownCals = calendars.length - hiddenCals.length;
  // Search It Too: the hidden calendars are shown (each starts a sync of its account). They
  // keep no events until that sync ends: until then the panel says they are still syncing,
  // and the search runs again once it ended (not before, when it would look complete).
  const [searchShown, setSearchShown] = useState<{ ids: readonly string[]; ended: number }>({
    ids: [],
    ended: 0,
  });
  if (searchShown.ids.length > 0 && searchShown.ended !== syncsEnded)
    setSearchShown({ ids: [], ended: syncsEnded });
  const syncingNames = searchShown.ids
    .map((id) => cals.get(id)?.cal)
    .filter((c): c is CalendarWire => c !== undefined && c.shown)
    .map((c) => clean(c.name) || "Calendar");
  const shownKey = calendars
    .filter((c) => c.shown && !searchShown.ids.includes(c.id))
    .map((c) => c.id)
    .join(",");
  const searchHidden = () => {
    const ids = hiddenCals.filter((c) => !shownBusy.has(c.id));
    for (const c of ids) setShown(c, true);
    setSearchShown({ ids: ids.map((c) => c.id), ended: syncsEnded });
  };
  const phoneSearchRef = useRef<HTMLInputElement>(null);
  const searchListId = EVENT_SEARCH_ID;
  const searching = eventSearch && client.searchEvents ? eventSearch : null;
  // (Called while rendering below, once the status words are known.)
  const searchPanel = (bar?: ReactNode) =>
    searching && client.searchEvents ? (
      <EventSearchPanel
        search={client.searchEvents}
        control={
          phone
            ? {
                ...searching,
                onFocusBox: () => {
                  phoneSearchRef.current?.focus();
                },
              }
            : searching
        }
        zone={zone}
        shownZone={shown}
        showDeclined={showDeclined}
        hour12={hour12}
        now={now}
        cals={cals}
        shownCount={shownCals}
        hidden={hiddenCals}
        onSearchHidden={searchHidden}
        hiddenBusy={shownBusy.size > 0}
        syncing={syncingNames}
        online={online}
        local={isTauri()}
        syncedClock={syncedClock}
        rerun={`${String(syncsEnded)}:${shownKey}`}
        onChoose={chooseHit}
        phone={phone}
        listId={searchListId}
        bar={bar}
      />
    ) : null;

  // ---------------------------------------------------------------- moving events

  const moveCalendars: MoveCalendar[] = useMemo(
    () =>
      accounts.flatMap((a) =>
        a.calendars.map((c) => ({
          id: c.id,
          name: c.name,
          accountId: a.accountId,
          email: a.email,
          readOnly: c.readOnly,
          colorIndex: c.colorIndex,
        })),
      ),
    [accounts],
  );
  const moves = useEventMoves({
    writer,
    online,
    hour12,
    calendars: moveCalendars,
    editorFor,
    loneChangedDay,
    reload,
    say: (text, action, ms) => {
      say(text, false, action, ms);
    },
    notice: (title, text) => {
      setStep({ kind: "notice", title, text });
    },
    openEditor: (editor, fields) => {
      setStep({ kind: "edit", editor, initial: fields, n: Date.now() });
    },
    gone: (eventId) => {
      if (open?.occ.eventId === eventId) setOpen(null);
    },
    dataStamp: events.data,
    // A keyboard move past the days shown: the view follows it (review M6).
    shows: (day) => range.days.some((d) => dayKey(d) === dayKey(day)),
    follow: (day) => {
      setAnchor(day);
    },
  });
  const drawnOccs = moves.drawn(occs);

  // ---------------------------------------------------------------- keys

  /** The events of the view in day columns, for the arrows. */
  const columns = useMemo((): string[][] => {
    if (current === "month") return [];
    if (current === "agenda")
      return [range.days.flatMap((d) => eventsOn(occs, d).map((o) => `${o.key}#${dayKey(d)}`))];
    return range.days.map((d, i) =>
      eventsOn(occs, d).map((o) => (inAllDayRow(o) ? `${o.key}#ad` : `${o.key}#${String(i)}`)),
    );
  }, [current, range, occs]);
  const allIds = columns.flat();
  const tabStop =
    focusId !== null && allIds.includes(focusId)
      ? focusId
      : open && allIds.includes(open.focusId)
        ? open.focusId
        : (allIds[0] ?? null);

  const rove = (e: KeyboardEvent, id: string) => {
    if (e.altKey || e.ctrlKey || e.metaKey) return;
    const ci = columns.findIndex((c) => c.includes(id));
    if (ci < 0) return;
    const col = columns[ci] ?? [];
    const ri = col.indexOf(id);
    let next: string | undefined;
    if (e.key === "ArrowDown") next = col[ri + 1];
    else if (e.key === "ArrowUp") next = col[ri - 1];
    else if (e.key === "Home") next = col[0];
    else if (e.key === "End") next = col[col.length - 1];
    else if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
      const dir = e.key === "ArrowRight" ? 1 : -1;
      for (let c = ci + dir; c >= 0 && c < columns.length; c += dir) {
        const other = columns[c] ?? [];
        // A long all-day event is in every day it spans: go past it.
        const choices = other.filter((x) => x !== id);
        if (choices.length > 0) {
          next = choices[Math.min(ri, choices.length - 1)];
          break;
        }
      }
    } else return;
    e.preventDefault();
    if (next) {
      setFocusId(next);
      setFocusAsk((a) => ({ id: next, n: (a?.n ?? 0) + 1 }));
    }
  };

  const buttons: EventButtons = {
    tabStop,
    openKey,
    onOpen: openEvent,
    onFocusId: setFocusId,
    onRove: rove,
    // Agenda is a list, not a grid of times: no dragging and no M there (review L5).
    drag:
      writer && current !== "agenda"
        ? {
            marks: moves.marks,
            pointer: moves.pointerProps,
            consumeClick: moves.consumeClick,
            keyDown: moves.keyDown,
            startKeys: moves.startKeys,
          }
        : undefined,
  };

  const onKey = (e: KeyboardEvent) => {
    if (e.defaultPrevented) return;
    const t = e.target as HTMLElement;
    if (t.closest("input, textarea, select, [contenteditable='true']")) return;
    if (e.key === "Escape" && open) {
      e.preventDefault();
      closeEvent();
      return;
    }
    if (e.ctrlKey || e.metaKey || e.shiftKey) return;
    // The view keys work in the calendar itself (toolbar, grid, details), not in the pane.
    if (!t.closest(".cal-main, .det")) return;
    if (e.altKey) {
      if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
        e.preventDefault();
        step(e.key === "ArrowLeft" ? -1 : 1);
      }
      return;
    }
    if (e.key === "t" || e.key === "T") {
      e.preventDefault();
      goToday();
      return;
    }
    if ((e.key === "n" || e.key === "N") && writer && writable.length > 0 && online && !phone) {
      e.preventDefault();
      newEvent();
      return;
    }
    if (!phone && /^[1-5]$/.test(e.key)) {
      const v = VIEWS[Number(e.key) - 1];
      if (v) {
        e.preventDefault();
        setView(v.id);
      }
    }
  };

  // ---------------------------------------------------------------- status

  const lastSynced = Math.max(0, ...accounts.map((a) => lastSyncOf(a) ?? 0));
  const syncedClock = lastSynced > 0 ? timeText(new Date(lastSynced * 1000), hour12) : "";
  const calName = (id: string) => clean(cals.get(id)?.cal.name) || "";
  const problems = accounts
    .map((a) => ({
      a,
      problem: calendarProblem(syncs[a.accountId] ?? a.sync, a.email || "this account", calName),
    }))
    .filter((p) => p.problem !== null);
  // Unreachable: the whole service, not some calendars of it.
  const unreachable = problems.find((p) => {
    const s = syncs[p.a.accountId] ?? p.a.sync;
    return s.outcome === "unavailable" && !isPartial(s);
  });
  const refused = problems.find(
    (p) => (syncs[p.a.accountId] ?? p.a.sync).outcome === "sign_in_refused",
  );
  const where = isTauri() ? "WeMailIt" : "WeMailIt Server";
  const statusText = !ready
    ? load.kind === "failed" && load.error instanceof ApiError && load.error.status === 403
      ? "Calendars Need Your Mail Account"
      : ""
    : running
      ? "Syncing Calendars…"
      : !found
        ? "No Calendars Yet"
        : !online
          ? syncedClock
            ? `Offline · Calendars Synced ${syncedClock}`
            : "Offline"
          : refused
            ? "Calendars Not Synced: Sign-In Refused"
            : unreachable
              ? `Could Not Reach The Calendar Service${syncedClock ? ` · Calendars Synced ${syncedClock}` : ""}`
              : syncedClock
                ? `Calendars Synced By ${where} (CalDAV) · ${syncedClock}`
                : "Calendars Not Synced Yet";
  const statusInfo = useMemo<CalendarStatusInfo>(
    () => ({ text: statusText, calendars: calendars.length, hidden, zone }),
    [statusText, calendars.length, hidden, zone],
  );
  useEffect(() => {
    if (!onStatus) return;
    onStatus(visible ? statusInfo : null);
  }, [onStatus, visible, statusInfo]);
  useEffect(
    () => () => {
      onStatus?.(null);
    },
    [onStatus],
  );

  // ---------------------------------------------------------------- pieces

  const chipKind = running ? "busy" : !online ? "offline" : refused || unreachable ? "warn" : "";
  const chipText = running
    ? "Syncing…"
    : !online
      ? "Offline"
      : refused
        ? "Calendars Not Synced"
        : unreachable
          ? "Could Not Reach Server"
          : syncedClock
            ? `Synced ${syncedClock}`
            : "Sync";
  const syncChip = phone ? (
    <button
      type="button"
      className="icon-btn tap"
      onClick={syncNow}
      disabled={running || !online}
      aria-label={running ? "Syncing Calendars" : "Sync Calendars"}
      title={!online ? "Needs A Connection" : "Calendars sync together with your mail"}
    >
      <Icon name={running ? "loader" : "refresh"} size="lg" />
    </button>
  ) : (
    <button
      type="button"
      className={`sync-chip sync-chip--button${chipKind ? ` sync-chip--${chipKind}` : ""}`}
      onClick={syncNow}
      disabled={running || !online}
      aria-label={running ? "Syncing Calendars" : `Sync Calendars (${chipText})`}
      title={!online ? "Needs A Connection" : "Calendars sync together with your mail"}
    >
      <Icon
        name={running ? "loader" : !online ? "cloudOff" : chipKind === "warn" ? "alert" : "refresh"}
        size="sm"
      />
      {chipText}
    </button>
  );

  const liveRegion = (
    <div className="visually-hidden" role="status" aria-live="polite">
      {live}
    </div>
  );

  const inDrawer = !!folderSlot;
  const pane = (
    <nav
      className={inDrawer ? "cal-pane on-dark in-drawer" : "cal-pane side-pane on-dark"}
      aria-label="Calendars And Dates"
    >
      {anyCalendars && (
        <MiniMonth
          month={miniMonth}
          weekStart={weekStart}
          today={today}
          chosen={anchor}
          shaded={(d) => d >= range.from && d < range.to}
          busyDays={busyDays}
          onMonth={(dir) => {
            setMiniMonth((m) => new Date(m.getFullYear(), m.getMonth() + dir, 1));
          }}
          onDay={(d) => {
            setAnchor(d);
            onPaneChosen?.();
          }}
        />
      )}
      {shownError && (
        <p className="pane-empty bad" role="alert">
          {shownError}
        </p>
      )}
      {addMenu.length > 0 && found && (
        <div className="cal-add">
          <span className="cal-add-label">Calendars</span>
          <MoreMenu label="Add Calendar" items={addMenu} phone={phone} icon="plus" />
        </div>
      )}
      <CalendarsList
        accounts={accounts}
        syncs={syncs}
        found={found}
        busy={shownBusy}
        onShown={setShown}
        idBase={idBase}
        menuFor={feeds || exporter ? calendarMenu : undefined}
        phone={phone}
      />
      {anyCalendars && (
        // Round three: meetings you declined are hidden; this shows them again (struck
        // through), so one declined by mistake can be found and answered again.
        <label className="check cal-declined">
          <input
            type="checkbox"
            checked={showDeclined}
            onChange={(e) => {
              setShowDeclined(e.target.checked);
            }}
          />
          <span>Show Declined Meetings</span>
        </label>
      )}
      {writer && found && anyCalendars && (
        <button
          type="button"
          className="btn btn-ghost cal-deleted-btn"
          onClick={() => {
            setStep({ kind: "deleted" });
            onPaneChosen?.();
          }}
        >
          <Icon name="trash" size="sm" />
          Recently Deleted Events
        </button>
      )}
    </nav>
  );
  const drawerPane =
    folderSlot && visible && accounts.length > 0 ? createPortal(pane, folderSlot) : null;
  const mainId = visible ? "main" : undefined;
  const phoneDrawer = drawer ? { ...drawer, label: inDrawer ? "Calendars" : "Menu" } : undefined;

  const whole = wholeWindow({
    load,
    accounts,
    syncs,
    online,
    running,
    found,
    onFind: syncNow,
    onAgain: () => {
      if (load.kind === "failed") void loadCalendars(false);
      else syncNow();
    },
  });
  if (whole || !ready) {
    return (
      <main
        className={phone ? "calendar calendar--phone" : "calendar"}
        id={mainId}
        hidden={!visible}
      >
        {phone && (
          <PhoneBar
            drawer={phoneDrawer}
            title="Calendar"
            sub=""
            note={statusText}
            right={ready ? syncChip : null}
          />
        )}
        {!phone && !inDrawer && accounts.length > 0 && pane}
        {drawerPane}
        <section className="cal-main cal-wide" aria-label="Calendar">
          {syncError && !running && (
            <div className="cal-banner">
              <div className="callout bad" role="alert">
                <Icon name="alert" />
                <div>{syncError}</div>
              </div>
            </div>
          )}
          {whole}
          {!phone && searching?.open && searchPanel()}
        </section>
        {liveRegion}
      </main>
    );
  }

  // ---------------------------------------------------------------- the window

  const firstSync = accounts.some(
    (a) => (syncs[a.accountId] ?? a.sync).state === "running" && lastSyncOf(a) === null,
  );
  const banners: ReactNode[] = [];
  if (!online)
    banners.push(
      <div key="off" className="callout warn" role="note">
        <Icon name="cloudOff" />
        <div>
          <b>
            Offline.
            {syncedClock ? ` Showing Your Calendars As Synced At ${syncedClock}.` : ""}
          </b>
          <p>Days already loaded stay here; other days load when the connection is back.</p>
        </div>
      </div>,
    );
  else if (unreachable?.problem)
    banners.push(
      <div key="unreach" className="callout warn" role="note">
        <Icon name="alert" />
        <div>
          <b>
            {unreachable.problem.title}.
            {syncedClock ? ` Showing Your Calendars As Synced At ${syncedClock}.` : ""}
          </b>
          <p>{unreachable.problem.text} WeMailIt tries again with the next sync.</p>
          <div className="acts-row">
            <button
              type="button"
              className="btn btn-secondary"
              onClick={syncNow}
              disabled={running}
            >
              <Icon name="refresh" size="sm" />
              Try Again
            </button>
          </div>
        </div>
      </div>,
    );
  for (const p of problems) {
    const s = syncs[p.a.accountId] ?? p.a.sync;
    const outcome = s.outcome;
    if (!p.problem || outcome === "none_found") continue;
    if (outcome === "unavailable" && !isPartial(s)) continue;
    if (p.a.calendars.length === 0 && outcome !== "sign_in_refused") continue;
    banners.push(
      <div key={`p-${p.a.accountId}`} className={`callout ${p.problem.tone}`} role="note">
        <Icon name={outcome === "sign_in_refused" ? "key" : "alert"} />
        <div>
          <b>{p.problem.title}.</b> {p.problem.text}
        </div>
      </div>,
    );
  }
  if (firstSync)
    banners.push(
      <div key="first" className="callout" role="status">
        <Icon name="loader" className="spin" />
        <div>
          <b>Getting Events (First Sync).</b> Calendars come from the same mail server as your mail.
          Events show as they arrive.
        </div>
      </div>,
    );
  if (syncError && !running)
    banners.push(
      <div key="err" className="callout bad" role="alert">
        <Icon name="alert" />
        <div>{syncError}</div>
      </div>,
    );
  if (gone)
    banners.push(
      <div key="gone" className="callout" role="status">
        <Icon name="info" />
        <div>
          <b>The Event You Had Open Is No Longer In The Calendar.</b> It was removed on the server
          since it was opened.
        </div>
        <button
          type="button"
          className="icon-btn"
          aria-label="Dismiss"
          onClick={() => {
            setGone(false);
          }}
        >
          <Icon name="x" size="sm" />
        </button>
      </div>,
    );
  if (events.data?.truncated)
    banners.push(
      <div key="trunc" className="callout warn" role="note">
        <Icon name="info" />
        <div>
          <b>Some Events Are Left Out.</b> These days have more events than WeMailIt shows at once.
          Hide a busy calendar, or choose a shorter view such as Day, to see the rest.
        </div>
      </div>,
    );

  const shownCount = calendars.filter((c) => c.shown).length;
  const eventsFailed = events.error !== null && events.data === null;
  const eventsError = events.error
    ? !online || (events.error instanceof ApiError && events.error.status === 0)
      ? "WeMailIt cannot reach the server, so these days cannot be loaded now. They load when the connection is back."
      : events.error.message
    : "";
  const loadingFirst = events.data === null && !eventsFailed;

  const noneShown =
    shownCount === 0 ? (
      <EmptyBox
        icon="calendar"
        title="No Calendar Shown"
        text={`All ${plural(calendars.length, "calendar is", "calendars are")} hidden. Tick a calendar in the list to show its events.`}
      />
    ) : null;

  const failedBox = (
    <EmptyBox icon="alert" tone="bad" title="Cannot Load The Events" text={eventsError}>
      <button
        type="button"
        className="btn btn-secondary"
        onClick={() => {
          setRev((r) => ({ n: r.n + 1, byItself: false }));
        }}
      >
        <Icon name="refresh" size="sm" />
        Try Again
      </button>
    </EmptyBox>
  );
  const softError =
    events.error && events.data ? (
      <div className="callout warn" role="alert">
        <Icon name="alert" />
        <div>
          <b>These Days Could Not Be Loaded Again.</b> {eventsError} Showing them as loaded before.
        </div>
      </div>
    ) : null;
  const loadingBox = (
    <p className="cal-loading" role="status">
      Loading Events…
    </p>
  );

  const agendaEmpty = (days: Date[]) => {
    const first = days[0] ?? today;
    const last = days[days.length - 1] ?? today;
    return (
      <EmptyBox
        icon="calendar"
        title={
          sameDay(first, today) && days.length === AGENDA_DAYS
            ? "Nothing In The Next Two Weeks"
            : days.length === 1
              ? `Nothing On ${longDate(first)}`
              : `Nothing From ${shortDate(first)} To ${shortDate(last)}`
        }
        text={`The ${plural(shownCount, "calendar", "calendars")} shown ${shownCount === 1 ? "has" : "have"} no events ${days.length === 1 ? "on this day" : `from ${shortDate(first)} to ${shortDate(last)}`}.${hidden > 0 ? " Hidden calendars are not counted." : ""}`}
      />
    );
  };

  const label = rangeLabel(current, range, anchor);
  const body = (() => {
    if (noneShown) return noneShown;
    if (eventsFailed) return failedBox;
    // Days off (Settings → Calendar → Work Week) are shaded all day.
    const weekend = (d: Date) => !workDays.includes(d.getDay());
    if (current === "agenda") {
      if (loadingFirst) return loadingBox;
      if (!range.days.some((d) => eventsOn(occs, d).length > 0)) return agendaEmpty(range.days);
      return (
        <AgendaList
          days={range.days}
          occs={occs}
          cals={cals}
          now={now}
          hour12={hour12}
          zone={zone}
          buttons={buttons}
          phone={phone}
        />
      );
    }
    if (current === "month" && !phone)
      return (
        <MonthGrid
          days={range.days}
          month={anchor}
          occs={drawnOccs}
          cals={cals}
          now={now}
          hour12={hour12}
          buttons={buttons}
          focusDay={monthFocus}
          onFocusDay={(d) => {
            setMonthFocus(d);
            if (d < range.from || d >= range.to) setAnchor(d);
            window.setTimeout(() => {
              bodyRef.current?.querySelector<HTMLElement>(`[data-day="${dayKey(d)}"]`)?.focus();
            }, 0);
          }}
          onOpenDay={openDay}
          label={label}
        />
      );
    if (current === "month") {
      // The phone's Month: the month picker with dots, the chosen day's events below.
      const dayList = eventsOn(occs, anchor);
      return (
        <div className="p-month">
          <MiniMonth
            month={anchor}
            weekStart={weekStart}
            today={today}
            chosen={anchor}
            shaded={() => false}
            busyDays={
              events.data
                ? new Set(range.days.filter((d) => eventsOn(occs, d).length > 0).map(dayKey))
                : null
            }
            onMonth={(dir) => {
              step(dir);
            }}
            onDay={setAnchor}
            label="Month"
          />
          {loadingFirst ? (
            loadingBox
          ) : dayList.length > 0 ? (
            <AgendaList
              days={[anchor]}
              occs={occs}
              cals={cals}
              now={now}
              hour12={hour12}
              zone={zone}
              buttons={buttons}
              phone
            />
          ) : (
            <p className="pane-empty p-none">Nothing on {longDate(anchor)}.</p>
          )}
        </div>
      );
    }
    return (
      <TimeGrid
        days={range.days}
        occs={drawnOccs}
        cals={cals}
        now={now}
        hour12={hour12}
        weekend={weekend}
        workHours={workHours}
        buttons={buttons}
        scrollRef={scrollRef}
        onDayHeading={range.days.length > 1 ? openDay : undefined}
        placeholders={firstSync && occs.length === 0}
        phone={phone}
        onSwipe={phone ? step : undefined}
      />
    );
  })();

  const detEvent = shownDetails?.event ?? null;
  const why = openOcc ? notChangeable(openOcc, detEvent, online) : null;
  const deleteWhy = openOcc ? notDeletable(openOcc, detEvent, online) : null;
  const cancelled = openOcc ? (detEvent?.status ?? openOcc.status) === "cancelled" : false;
  const actions =
    openOcc && writer ? (
      <div className="det-acts">
        <button
          type="button"
          className="btn btn-secondary"
          disabled={why !== null || stepBusy}
          aria-describedby={why ? `${headingId}-why` : undefined}
          onClick={() => {
            void startEdit(openOcc);
          }}
        >
          <Icon name="pen" size="sm" />
          Edit
        </button>
        {!cancelled && (
          <button
            type="button"
            className="btn btn-secondary"
            disabled={deleteWhy !== null || stepBusy}
            aria-describedby={deleteWhy ? `${headingId}-why` : undefined}
            onClick={() => {
              void startDelete(openOcc, detEvent);
            }}
          >
            <Icon name="trash" size="sm" />
            Delete
          </button>
        )}
        {!cancelled && why === null && current !== "agenda" && (
          <button
            type="button"
            className="btn btn-secondary"
            disabled={stepBusy || moves.busy}
            title="Or press M on the event"
            onClick={() => {
              moves.startKeys(openOcc);
            }}
          >
            Move To Another Time
          </button>
        )}
        {!cancelled && moves.canTransfer && why === null && (
          <button
            type="button"
            className="btn btn-secondary"
            disabled={stepBusy || moves.busy}
            onClick={() => {
              void moves.pick(openOcc, "move");
            }}
          >
            Move To Calendar…
          </button>
        )}
        {!cancelled && moves.canTransfer && online && (
          <button
            type="button"
            className="btn btn-secondary"
            disabled={stepBusy || moves.busy}
            onClick={() => {
              void moves.pick(openOcc, "copy");
            }}
          >
            {openOcc.readOnly || roleOf(detEvent) === "attendee"
              ? "Copy To My Calendar…"
              : "Copy To Calendar…"}
          </button>
        )}
        {why && (
          <p className="help" id={`${headingId}-why`}>
            {why}
          </p>
        )}
      </div>
    ) : null;
  const detailsPane = openOcc ? (
    <EventDetails
      occ={openOcc}
      event={shownDetails?.event ?? null}
      error={shownDetails?.error ?? null}
      info={cals.get(openOcc.calendarId)}
      zone={zone}
      hour12={hour12}
      now={now}
      phone={phone}
      inert={phone && writeStep?.kind === "edit"}
      headingRef={headingRef}
      onClose={closeEvent}
      labelId={headingId}
      actions={actions}
      answer={
        writer && detEvent && roleOf(detEvent) === "attendee" && !cancelled && !detEvent.readOnly
          ? {
              value: detEvent.myAnswer ?? null,
              busy: answering,
              disabled: online ? null : "Answering needs a connection.",
              // Meetings D3: not named among the people, answered as you only by Answer As….
              answerAs:
                detEvent.myAnswer == null
                  ? (accounts.find((a) => a.accountId === detEvent.accountId)?.email ?? null) ||
                    null
                  : null,
              onAnswer: (a, asSelf) => {
                void answerEvent(openOcc, detEvent, a, false, asSelf);
              },
            }
          : null
      }
      remove={
        writer && detEvent && cancelled && !detEvent.readOnly && online
          ? {
              asking: removeAsk === openOcc.key,
              busy: stepBusy,
              onAsk: () => {
                setRemoveAsk(openOcc.key);
              },
              onNo: () => {
                setRemoveAsk(null);
              },
              onYes: () => {
                void doDelete(
                  openOcc,
                  true,
                  null,
                  false,
                  { eventId: detEvent.id, revision: detEvent.revision ?? "" },
                  " Nobody was told.",
                );
              },
            }
          : null
      }
    />
  ) : null;

  const canCreate = writer !== null && writable.length > 0;
  const newWhy = !online
    ? "Needs A Connection"
    : writable.length === 0
      ? "No Calendar Of Yours Can Be Changed Here"
      : undefined;
  const writeDialogs = writer ? (
    <>
      {writeStep?.kind === "ask" && (
        <RepeatQuestion
          action={writeStep.action}
          name={clean(writeStep.occ.summary)}
          calendarName={calName(writeStep.occ.calendarId)}
          changedDay={writeStep.occ.changed}
          attendees={writeStep.action === "delete" ? (writeStep.attendees ?? 0) : 0}
          after={!!writeStep.after}
          afterReason={writeStep.afterReason ?? null}
          busy={stepBusy}
          onCancel={() => {
            setStep(null);
          }}
          onChoose={(series, tell, fromHere) => {
            if (writeStep.action === "change" && fromHere && writeStep.after)
              openSplit(writeStep.after.series, writeStep.after.day);
            else if (writeStep.action === "change") void openEditor(writeStep.occ, series);
            else
              void doDelete(
                writeStep.occ,
                series,
                null,
                tell,
                null,
                (writeStep.attendees ?? 0) > 0 && tell ? " The attendees are told." : "",
              );
          }}
        />
      )}
      {writeStep?.kind === "delete" && (
        <DeleteEventDialog
          name={clean(writeStep.occ.summary)}
          calendarName={
            writeStep.direct?.calendarName ?? clean(writeStep.editor?.calendarName ?? "")
          }
          meeting={writeStep.meeting}
          busy={stepBusy}
          onCancel={() => {
            setStep(null);
          }}
          onDelete={(tell) => {
            const m = writeStep.meeting;
            void doDelete(
              writeStep.occ,
              true,
              writeStep.editor,
              tell,
              writeStep.direct ?? null,
              !tell || !m
                ? ""
                : m.role === "attendee"
                  ? " A decline is sent to the organizer."
                  : " The attendees are told.",
            );
          }}
        />
      )}
      {writeStep?.kind === "edit" && (
        <EventEditor
          key={writeStep.n}
          writer={writer}
          calendars={writable}
          editor={writeStep.editor}
          {...(writeStep.initial ? { initial: writeStep.initial } : {})}
          {...(writeStep.calendarId ? { initialCalendarId: writeStep.calendarId } : {})}
          {...(writeStep.split ? { split: writeStep.split } : {})}
          onSplitHalf={(t) => {
            setStep(null);
            setDraftState(null);
            reload();
            moves.showHalf(t);
          }}
          zone={settings?.timeZone ?? zone}
          phone={phone}
          online={online}
          onDraft={setDraft}
          onClose={() => {
            setStep(null);
            setDraftState(null);
          }}
          onSaved={saved}
        />
      )}
      {writeStep?.kind === "notice" && (
        <NoticeDialog
          title={writeStep.title}
          text={writeStep.text}
          onClose={() => {
            setStep(null);
          }}
        />
      )}
      <MoveDialogs moves={moves} />
      {writeStep?.kind === "deleted" && (
        <RecentlyDeletedDialog
          writer={writer}
          online={online}
          hour12={hour12}
          zone={zone}
          onClose={() => {
            setStep(null);
          }}
          onRestored={(count) => {
            reload();
            say(count === 1 ? "Put back 1 event." : `Put back ${String(count)} events.`);
          }}
          removedSubscriptions={
            feeds ? (
              <RemovedSubscriptions
                feeds={feeds}
                online={online}
                onRestored={(cal) => {
                  reloadAll();
                  say(`Put back “${clean(cal.name) || "Calendar"}” with its events.`);
                }}
              />
            ) : undefined
          }
        />
      )}
      {toast && (
        <div
          className="cal-toast"
          onPointerEnter={() => {
            setToastHeld(true);
          }}
          onPointerLeave={() => {
            setToastHeld(false);
          }}
          onFocus={() => {
            setToastHeld(true);
          }}
          onBlur={(e) => {
            if (!e.currentTarget.contains(e.relatedTarget)) setToastHeld(false);
          }}
        >
          <span>{toast.text}</span>
          {toast.deleted && (
            <button
              type="button"
              className="link-btn"
              onClick={() => {
                setToast(null);
                setStep({ kind: "deleted" });
              }}
            >
              Recently Deleted
            </button>
          )}
          {toast.undo && (
            <button
              type="button"
              className="link-btn"
              disabled={answering || moves.busy}
              onClick={() => {
                const undo = toast.undo;
                setToast(null);
                undo?.run();
              }}
            >
              {toast.undo.label}
            </button>
          )}
          <button
            type="button"
            className="icon-btn"
            aria-label="Dismiss"
            onClick={() => {
              setToast(null);
            }}
          >
            <Icon name="x" size="sm" />
          </button>
        </div>
      )}
    </>
  ) : null;

  const viewWord = {
    day: "Day",
    workweek: "Week",
    week: "Week",
    month: "Month",
    agenda: "Two Weeks",
  }[current];

  if (phone) {
    const phoneTitle = phoneView === "agenda" ? "Agenda" : label;
    // The editor's full-screen sheet is modal: the calendar behind it is inert (no Tab, no
    // screen-reader cursor) until it closes.
    const behindSheet = writeStep?.kind === "edit" ? true : undefined;
    // Search fills the screen (view 3, phone); an event opened from it comes over it, and
    // Back from the event returns to the results.
    const searchScreen = searching?.open === true && open === null;
    return (
      <main
        className="calendar calendar--phone"
        id={mainId}
        hidden={!visible}
        onKeyDown={onKey}
        {...dropHandlers}
      >
        {searching &&
          searchScreen &&
          searchPanel(
            <PhoneSearchBar
              id={`${searchListId}-box`}
              inputRef={phoneSearchRef}
              chrome={{
                onCloseSearch: searching.onClose,
                search: {
                  value: searching.text,
                  onChange: searching.onChange,
                  onSubmit: searching.onSubmit,
                  onEscape: searching.onClose,
                  onDown: searching.onDown,
                  placeholder: "Search Events",
                  label: "Search Events",
                  controls: searchListId,
                },
              }}
            />,
          )}
        <section
          className="cal-main"
          aria-label="Calendar"
          hidden={open !== null || searchScreen}
          ref={bodyRef}
          inert={behindSheet}
        >
          <PhoneBar
            drawer={phoneDrawer}
            title={phoneTitle}
            sub={phoneView === "agenda" ? spanText(range) : ""}
            note={phoneView === "agenda" ? "" : statusText}
            right={
              <>
                {searching && (
                  <button
                    type="button"
                    className="icon-btn tap"
                    id={EVENT_SEARCH_BUTTON_ID}
                    aria-label="Search Events"
                    title="Search Events (/)"
                    onClick={searching.onOpen}
                  >
                    <Icon name="search" size="lg" />
                  </button>
                )}
                <button
                  type="button"
                  className="btn btn-ghost tap-text"
                  onClick={goToday}
                  title="Today (T)"
                >
                  Today
                </button>
                {syncChip}
              </>
            }
          />
          <div className="p-chips" role="group" aria-label="Calendar View">
            {PHONE_VIEWS.map((v) => (
              <button
                key={v.id}
                type="button"
                className="p-chip"
                aria-pressed={phoneView === v.id}
                onClick={() => {
                  setPhoneView(v.id);
                }}
              >
                {v.label}
              </button>
            ))}
          </div>
          {phoneView === "day" && (
            <WeekStrip anchor={anchor} weekStart={weekStart} now={now} onDay={setAnchor} />
          )}
          {banners.length > 0 && <div className="cal-banner">{banners}</div>}
          {softError && <div className="cal-banner">{softError}</div>}
          <div className="cal-body">{body}</div>
          {writer && (
            <button
              type="button"
              className="fab"
              aria-label="New Event"
              aria-disabled={!canCreate || !online}
              title={newWhy}
              onClick={() => {
                if (canCreate && online) newEvent();
              }}
            >
              <Icon name="plus" size="lg" />
            </button>
          )}
        </section>
        {detailsPane}
        {drawerPane}
        {writeDialogs}
        {feedDialogs}
        {exportDialog}
        {liveRegion}
      </main>
    );
  }

  return (
    <main
      className={open ? "calendar with-det" : "calendar"}
      id={mainId}
      hidden={!visible}
      onKeyDown={onKey}
      {...dropHandlers}
    >
      {!inDrawer && pane}
      {drawerPane}
      <section className="cal-main" aria-labelledby={`${headingId}-range`} ref={bodyRef}>
        <div className="cal-tools">
          {writer && (
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => {
                newEvent();
              }}
              disabled={!canCreate || !online}
              title={newWhy ?? "New Event (N)"}
            >
              <Icon name="plus" size="sm" />
              New Event
            </button>
          )}
          <button type="button" className="btn btn-secondary" onClick={goToday} title="Today (T)">
            Today
          </button>
          <button
            type="button"
            className="icon-btn"
            aria-label={`Previous ${viewWord}`}
            title={`Previous ${viewWord} (Alt+Left)`}
            onClick={() => {
              step(-1);
            }}
          >
            <Icon name="chevronLeft" />
          </button>
          <button
            type="button"
            className="icon-btn"
            aria-label={`Next ${viewWord}`}
            title={`Next ${viewWord} (Alt+Right)`}
            onClick={() => {
              step(1);
            }}
          >
            <Icon name="chevronRight" />
          </button>
          <h2 id={`${headingId}-range`} aria-live="polite">
            {label}
          </h2>
          <span className="spacer" />
          <div className="segmented" role="group" aria-label="View">
            {VIEWS.map((v, i) => (
              <button
                key={v.id}
                type="button"
                aria-pressed={view === v.id}
                title={`${v.label} (${String(i + 1)})`}
                onClick={() => {
                  setView(v.id);
                }}
              >
                {v.label}
              </button>
            ))}
          </div>
          {syncChip}
        </div>
        {banners.length > 0 && <div className="cal-banner">{banners}</div>}
        {softError && <div className="cal-banner">{softError}</div>}
        <div className="cal-body">{body}</div>
        {searching?.open && searchPanel()}
      </section>
      {detailsPane}
      {writeDialogs}
      {feedDialogs}
      {exportDialog}
      {liveRegion}
    </main>
  );
}

/** Why the open event cannot be changed or deleted here (plain words), or null. */
function notChangeable(
  occ: OccurrenceWire,
  event: EventWire | null,
  online: boolean,
): string | null {
  if (!online) return "Changes need a connection.";
  if (event?.readOnly ?? occ.readOnly)
    return "This calendar is read-only for this account: changes come from its owner.";
  if ((event?.status ?? occ.status) === "cancelled") return "A cancelled event cannot be changed.";
  if (roleOf(event) === "attendee")
    return "Only the organizer can change this event. You can change your answer.";
  if (event?.ruleUnsupported ?? occ.ruleUnsupported)
    return "WeMailIt cannot work out how this event repeats, so it does not change it.";
  return null;
}

/** Why the open event cannot be deleted here, or null (an invitation can be). */
function notDeletable(
  occ: OccurrenceWire,
  event: EventWire | null,
  online: boolean,
): string | null {
  if (!online) return "Changes need a connection.";
  if (event?.readOnly ?? occ.readOnly)
    return "This calendar is read-only for this account: changes come from its owner.";
  // An invitation is deleted as a whole, whatever its rule.
  if (roleOf(event) === "attendee") return null;
  if (event?.ruleUnsupported ?? occ.ruleUnsupported)
    return "WeMailIt cannot work out how this event repeats, so it does not change it.";
  return null;
}

/**
 * Round three: what you are to `event` (from older servers without `role`: someone
 * else's organizer makes it an invitation).
 */
function roleOf(event: EventWire | null): "none" | "organizer" | "attendee" {
  if (!event) return "none";
  if (event.role) return event.role;
  if (event.organizer && !event.organizer.you) return "attendee";
  return event.attendees.some((a) => !a.you) ? "organizer" : "none";
}

/** The people your meeting invites (you not counted). */
function attendeeCount(event: EventWire): number {
  return event.attendees.filter((a) => !a.you).length + event.attendeesMore;
}

/** The organizer's name (or address) as text. */
function organizerWho(event: EventWire): string {
  const o = event.organizer;
  return (o ? clean(o.name) || clean(o.address) : "") || "the organizer";
}

function spanText(range: Range): string {
  return `${shortDate(range.from)} – ${shortDate(addDays(range.to, -1))}`;
}

/** States that take the whole window instead of the calendar (view 6), or null. */
function wholeWindow({
  load,
  accounts,
  syncs,
  online,
  running,
  found,
  onFind,
  onAgain,
}: {
  load: Load;
  accounts: AccountRow[];
  syncs: Record<string, CalendarSyncWire>;
  online: boolean;
  running: boolean;
  found: boolean;
  onFind: () => void;
  onAgain: () => void;
}): ReactNode {
  if (load.kind === "loading")
    return (
      <p className="cal-loading" role="status">
        Loading Calendars…
      </p>
    );
  if (load.kind === "failed") {
    const e = load.error;
    if (e instanceof ApiError && e.status === 403 && e.code === "forbidden")
      return (
        <EmptyBox
          icon="lock"
          tone="warn"
          title="Calendars Need Your Mail Account"
          text={e.message}
        />
      );
    if (!online || (e instanceof ApiError && e.status === 0))
      return (
        <EmptyBox
          icon="cloudOff"
          tone="warn"
          title="You Are Offline"
          text="WeMailIt cannot reach the server, so your calendars cannot be shown now. They come back when the connection does."
        >
          <button type="button" className="btn btn-secondary" onClick={onAgain}>
            <Icon name="refresh" size="sm" />
            Try Again
          </button>
        </EmptyBox>
      );
    return (
      <EmptyBox icon="alert" tone="bad" title="Cannot Load Calendars" text={e.message}>
        <button type="button" className="btn btn-secondary" onClick={onAgain}>
          <Icon name="refresh" size="sm" />
          Try Again
        </button>
      </EmptyBox>
    );
  }
  if (accounts.some((a) => a.calendars.length > 0)) return null;
  if (accounts.length === 0)
    return (
      <EmptyBox
        icon="calendar"
        title="No Mail Account"
        text="Calendars come from the mail server of a mail account. Add one to see its calendars."
      />
    );
  if (running) {
    const list = accounts.map((a) => ({ a, s: syncs[a.accountId] ?? a.sync }));
    return (
      <section className="cal-find" aria-labelledby="cal-find-h">
        <h2 id="cal-find-h">Looking For Calendars…</h2>
        <p className="help">
          WeMailIt asks only the mail server your mail comes from and signs in with your saved mail
          password. Nothing is changed on the server.
        </p>
        <ol className="cal-steps" aria-live="polite">
          {list.map(({ a, s }) => {
            const done = s.state === "finished";
            const finding = s.state === "running" && (s.finding || s.calendarsTotal === 0);
            return (
              <li key={a.accountId} className={done ? "" : "busy"}>
                <Icon
                  name={done ? "checkCircle" : s.state === "running" ? "loader" : "clock"}
                  {...(s.state === "running" ? { className: "spin" } : {})}
                />
                <span>
                  <bdi>{a.email || "Mail Account"}</bdi>
                  <span className="sub">
                    {done
                      ? "Done"
                      : finding
                        ? "Finding the calendar service"
                        : s.state === "running"
                          ? `Getting events: ${String(s.calendarsDone)} of ${plural(s.calendarsTotal, "calendar", "calendars")}`
                          : "Waiting"}
                  </span>
                </span>
              </li>
            );
          })}
        </ol>
      </section>
    );
  }
  if (!found)
    return (
      <EmptyBox
        icon="calendar"
        title="Find Your Calendars"
        text="Calendars come from your mail account. WeMailIt looks on the mail server your mail comes from and signs in with the same saved password. Nothing is changed on the server."
      >
        <button type="button" className="btn btn-primary" onClick={onFind} disabled={!online}>
          <Icon name="search" size="sm" />
          Find Calendars
        </button>
      </EmptyBox>
    );
  const problems = accounts
    .map((a) => {
      const sync = syncs[a.accountId] ?? a.sync;
      return { a, sync, problem: calendarProblem(sync, a.email || "this account") };
    })
    .filter((p) => p.problem !== null);
  if (problems.length > 0)
    return (
      <div className="cal-problems">
        {problems.map((p) =>
          p.problem ? (
            <EmptyBox
              key={p.a.accountId}
              icon={
                p.sync.outcome === "sign_in_refused"
                  ? "key"
                  : p.sync.outcome === "none_found"
                    ? "calendar"
                    : "alert"
              }
              tone={p.problem.tone}
              title={p.problem.title}
              text={p.problem.text}
            >
              {p.sync.tried.length > 0 && (
                <div className="cal-tried">
                  <h3>What Was Tried</h3>
                  <ul>
                    {p.sync.tried.map((t, i) => (
                      <li key={i}>
                        <span className="cal-mono">{t.url}</span>
                        <span className="cal-why">{triedText(t)}</span>
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </EmptyBox>
          ) : null,
        )}
        <div className="cal-acts-row">
          <button type="button" className="btn btn-primary" onClick={onAgain} disabled={!online}>
            <Icon name="refresh" size="sm" />
            Try Again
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
        text="Calendars sync together with your mail once the connection is back, or when you press Send And Receive."
      />
    );
  return (
    <EmptyBox
      icon="calendar"
      title="No Calendars Yet"
      text="The calendars were not synced yet. Sync brings them now; after that they sync together with your mail."
    >
      <button type="button" className="btn btn-secondary" onClick={onAgain}>
        <Icon name="refresh" size="sm" />
        Sync Calendars
      </button>
    </EmptyBox>
  );
}
