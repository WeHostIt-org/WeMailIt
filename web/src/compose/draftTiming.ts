/**
 * When a draft is saved to the server (design/mockups/drafts.html, view 1). Pure: every
 * time is in milliseconds and given by the caller, so the rules can be tested alone.
 *
 * - 5 seconds after typing stops, and at least once a minute while typing goes on.
 * - Drafts over 5 MB at most every 2 minutes (plus Ctrl+S and close, which do not wait).
 * - After a failure: again after 30 seconds, then every 2 minutes.
 * - `429 mail_busy` is "try later": the server's wait, never a failure.
 */

export const IDLE_MS = 5_000;
export const MAX_GAP_MS = 60_000;
export const FIRST_RETRY_MS = 30_000;
export const NEXT_RETRY_MS = 120_000;
export const BIG_DRAFT_BYTES = 5 * 1024 * 1024;
export const BIG_GAP_MS = 120_000;
/** "Saving…" shows only for a save that takes longer than this. */
export const SLOW_SAVE_MS = 500;

export interface SaveClock {
  /** When the draft last changed; null: never. */
  editedAt: number | null;
  /** The first change not saved yet (the start of this run of typing); null: none. */
  dirtySince: number | null;
  /** When the last save that reached the server started; null: never. */
  lastSaveAt: number | null;
  /** Failed saves in a row since the last one that worked. */
  failures: number;
  /** When the last failed save was tried; null: none. */
  failedAt: number | null;
  /** The server asked to wait until then (`429`); null: no wait. */
  waitUntil: number | null;
  /** The draft is over 5 MB. */
  big: boolean;
}

/** How long to wait after `failures` failed saves in a row. */
export function retryDelay(failures: number): number {
  return failures <= 1 ? FIRST_RETRY_MS : NEXT_RETRY_MS;
}

/**
 * When the next save is due by itself; null when nothing waits to be saved. A due time
 * in the past means "now".
 */
export function nextSaveAt(clock: SaveClock): number | null {
  if (clock.dirtySince === null || clock.editedAt === null) return null;
  let at = Math.min(clock.editedAt + IDLE_MS, clock.dirtySince + MAX_GAP_MS);
  if (clock.failures > 0 && clock.failedAt !== null)
    at = Math.max(at, clock.failedAt + retryDelay(clock.failures));
  if (clock.big && clock.lastSaveAt !== null) at = Math.max(at, clock.lastSaveAt + BIG_GAP_MS);
  if (clock.waitUntil !== null) at = Math.max(at, clock.waitUntil);
  return at;
}

/**
 * When a save asked for at once (Ctrl+S, close, From changed, Try Again, the page hidden)
 * can start: now, unless the server asked to wait (`429`).
 */
export function promptSaveAt(clock: Pick<SaveClock, "waitUntil">, now: number): number {
  return clock.waitUntil !== null && clock.waitUntil > now ? clock.waitUntil : now;
}

/** How long a `429` asks to wait, in milliseconds (at least one second). */
export function busyWait(retryAfterSeconds: number): number {
  return Math.max(1, retryAfterSeconds) * 1000;
}
