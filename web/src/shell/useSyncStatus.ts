/**
 * Mail that syncs by itself (design/mockups/background-sync.html): the server (web) or the
 * app's engine (desktop) syncs on its own schedule, so the window asks every few
 * seconds whether a sync runs, when the next one is due, which accounts cannot sync, and
 * whether a sync changed the mail since it last asked (the change marker). When one did,
 * `onNewMail` loads the lists again; when none did, nothing is loaded.
 *
 * On the web the ask is passive on the server: it does not keep the session alive. It does
 * keep background sync and the watch of the Inbox going while the window is visible; a
 * hidden window asks nothing.
 */

import { useCallback, useEffect, useRef, useState } from "react";

import type { SyncProblemCode, SyncStatusWire } from "../api/types.ts";

/** How often the window asks (a small request). */
export const STATUS_POLL_MS = 10_000;
/** How often it asks while a sync by itself runs, to see it end soon after. */
export const STATUS_POLL_BUSY_MS = 2_000;

/** The longest delay a browser timer holds (2^31 - 1 ms, about 24.8 days). */
export const MAX_TIMER_MS = 0x7fffffff;

/**
 * A timer delay for `ms` from now: never below 0 and never above `MAX_TIMER_MS`, so a
 * time far away (or a clock far from the server's) cannot overflow into a timer that
 * fires at once. Not a number: 0.
 */
export function timerDelay(ms: number): number {
  if (Number.isNaN(ms)) return 0;
  return Math.min(MAX_TIMER_MS, Math.max(0, Math.ceil(ms)));
}

/** An account that background sync cannot sync now. */
export interface SyncProblem {
  accountId: string;
  problem: SyncProblemCode;
  /** When it is tried again; null when not until something changes. */
  nextTry: Date | null;
}

/** What the chip and the status bar show of the syncs by themselves. */
export interface BackgroundSync {
  /** A sync by itself runs now: the chip's icon turns. */
  running: boolean;
  /** When the next sync by itself is due; null when none is planned. */
  next: Date | null;
  /** How often mail syncs by itself; null for "Only When I Press Sync" (or off). */
  intervalMinutes: number | null;
  /** Accounts that cannot sync by themselves now; empty when every one syncs. */
  problems: readonly SyncProblem[];
}

export interface SyncStatusSource {
  load: () => Promise<SyncStatusWire>;
}

/**
 * Asks `source.load` now, then every `STATUS_POLL_MS` (every `STATUS_POLL_BUSY_MS` while
 * a sync runs), and when the window becomes visible again; nothing while it is hidden.
 * A failed ask keeps what was shown, and an answer to an older ask never replaces the
 * answer to a newer one. `onNewMail` is called once a sync that changed the mail has
 * ended. `quiet`: a sync the person pressed runs and reloads the lists itself, so a
 * change seen meanwhile is taken as known. `refresh` asks at once (after a pressed sync
 * or a changed choice), also taking a change as known. `poll` asks at once as the poll
 * does (back online): a change seen then loads the lists again by itself.
 */
export function useSyncStatus(
  source: SyncStatusSource | undefined,
  quiet: boolean,
  onNewMail?: () => void,
): { status: BackgroundSync | null; refresh: () => void; poll: () => void } {
  // Kept with the `load` it came from, so another person's never shows.
  const [answer, setAnswer] = useState<{
    load: SyncStatusSource["load"];
    status: BackgroundSync;
  } | null>(null);
  const quietRef = useRef(quiet);
  const notify = useRef(onNewMail);
  useEffect(() => {
    quietRef.current = quiet;
    notify.current = onNewMail;
  });
  const ask = useRef<((silent: boolean) => Promise<void>) | null>(null);
  const load = source?.load;

  useEffect(() => {
    if (!load) return;
    let live = true;
    let timer: number | undefined;
    let running = false;
    // The change marker as last seen; undefined until the first answer.
    let seen: string | undefined;
    // Mail changed while a sync still ran: told when it ends.
    let pending = false;
    // Asks are numbered; only an answer newer than the last one applied counts.
    let asked = 0;
    let applied = 0;
    const check = async (silent: boolean) => {
      const n = ++asked;
      let s: SyncStatusWire;
      try {
        s = await load();
      } catch {
        return;
      }
      if (!live || n < applied) return;
      applied = n;
      running = s.running;
      const before = seen;
      seen = s.changeMarker;
      const moved = before !== undefined && s.changeMarker !== before;
      // Told once the sync has ended, not after each of its folders.
      if (silent || quietRef.current) pending = false;
      else if (moved) pending = true;
      if (pending && !s.running) {
        pending = false;
        notify.current?.();
      }
      setAnswer({
        load,
        status: {
          running: s.running,
          next: s.nextSyncAt === null ? null : new Date(s.nextSyncAt * 1000),
          intervalMinutes: s.intervalMinutes,
          problems: s.problems.map((p) => ({
            accountId: p.accountId,
            problem: p.problem,
            nextTry: p.nextTryAt === null ? null : new Date(p.nextTryAt * 1000),
          })),
        },
      });
    };
    ask.current = check;
    const tick = async () => {
      if (document.visibilityState !== "hidden") await check(false);
      if (live)
        timer = window.setTimeout(
          () => void tick(),
          running ? STATUS_POLL_BUSY_MS : STATUS_POLL_MS,
        );
    };
    void tick();
    const onVisible = () => {
      if (document.visibilityState === "visible") void check(false);
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      live = false;
      ask.current = null;
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [load]);

  const refresh = useCallback(() => {
    void ask.current?.(true);
  }, []);
  const poll = useCallback(() => {
    void ask.current?.(false);
  }, []);
  const status = load && answer?.load === load ? answer.status : null;

  // A next sync time that has come is not shown ("Next 10:35" at 10:36 would be wrong):
  // it goes when it passes, until the next answer says when the following one is.
  const nextAt = status?.next?.getTime() ?? null;
  const [passed, setPassed] = useState<number | null>(null);
  useEffect(() => {
    if (nextAt === null) return;
    let timer: number | undefined;
    // A timer longer than a browser can hold fires at once, so a far time (or a clock
    // far from the server's) is waited for in steps; it is marked passed only once it is.
    const wait = () => {
      timer = window.setTimeout(
        () => {
          if (Date.now() >= nextAt) setPassed(nextAt);
          else wait();
        },
        timerDelay(nextAt - Date.now()),
      );
    };
    wait();
    return () => {
      window.clearTimeout(timer);
    };
  }, [nextAt]);
  return {
    status: status && nextAt !== null && passed === nextAt ? { ...status, next: null } : status,
    refresh,
    poll,
  };
}
