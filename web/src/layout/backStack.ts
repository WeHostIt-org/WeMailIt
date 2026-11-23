/**
 * The phone's Back button (design/mockups/phone-layout.html, decision 17).
 *
 * The web client has no routes: everything happens on one page. On a phone the browser's
 * Back button (or the edge swipe) would leave WeMailIt. Here every phone screen and sheet
 * that is open (a conversation, the composer, search, the drawer, a sheet, choosing
 * several) is one step: each step owns one entry of the browser's history, so Back closes
 * the top step and nothing else.
 *
 * Only the number of open steps matters to the browser, not which they are: the history
 * holds the page's own entry (depth 0) and one entry per open step, each marked with its
 * depth in `history.state`. Opening and closing steps only changes the wanted depth; once
 * per task the history is brought to it (`pushState` for missing entries, one `go(-n)` for
 * extra ones), so closing a sheet and opening the next one in the same click (More, then
 * Move To) changes nothing in the history at all.
 *
 * A reload starts with no steps open (the list), even on an entry that had a depth: the
 * history goes back to the page's own entry, so the next Back leaves the page as expected.
 * The address is never changed. Nothing here runs unless a step is opened, so the desktop
 * layout's history stays as it is.
 */

/** What the back stack needs of `window.history` (tests pass their own). */
export interface HistoryLike {
  readonly state: unknown;
  pushState: (data: unknown, unused: string) => void;
  go: (delta: number) => void;
}

/** Where `popstate` comes from (tests pass their own). */
export interface PopSource {
  addEventListener: (type: "popstate", listener: (e: PopStateEvent) => void) => void;
  removeEventListener: (type: "popstate", listener: (e: PopStateEvent) => void) => void;
}

/** The key in `history.state` that holds the depth. */
const DEPTH_KEY = "wemailitDepth";

/** The depth an entry's state says (0: the page's own entry, or a state of someone else). */
export function depthOf(state: unknown): number {
  if (typeof state !== "object" || state === null) return 0;
  const depth = (state as Record<string, unknown>)[DEPTH_KEY];
  return typeof depth === "number" && Number.isInteger(depth) && depth > 0 ? depth : 0;
}

/** `state` with the depth set, keeping whatever else another part of the page keeps there. */
function withDepth(state: unknown, depth: number): Record<string, unknown> {
  const base = typeof state === "object" && state !== null ? state : {};
  return { ...(base as Record<string, unknown>), [DEPTH_KEY]: depth };
}

interface Step {
  id: number;
  onBack: () => void;
}

export class BackStack {
  private readonly history: HistoryLike;
  private readonly events: PopSource;
  private readonly schedule: (run: () => void) => void;
  private steps: Step[] = [];
  private nextId = 1;
  /** The depth of the history entry the browser shows now. */
  private current = 0;
  /** A `go()` was asked for and its `popstate` has not come yet. */
  private traversing = false;
  private syncQueued = false;
  private started = false;

  constructor(
    history: HistoryLike,
    events: PopSource,
    schedule: (run: () => void) => void = (run) => {
      queueMicrotask(run);
    },
  ) {
    this.history = history;
    this.events = events;
    this.schedule = schedule;
  }

  /** How many steps are open. */
  get depth(): number {
    return this.steps.length;
  }

  /**
   * Starts listening. An entry left with a depth by a reload is taken back to the page's
   * own entry: the page starts with no step open.
   */
  start(): void {
    if (this.started) return;
    this.started = true;
    this.events.addEventListener("popstate", this.onPop);
    this.current = depthOf(this.history.state);
    if (this.current > 0) this.queueSync();
  }

  stop(): void {
    if (!this.started) return;
    this.started = false;
    this.events.removeEventListener("popstate", this.onPop);
    this.steps = [];
  }

  /**
   * Opens a step: Back now calls `onBack` (which must close what the step shows). Returns
   * the step's id, for `release` when the step is closed another way.
   */
  push(onBack: () => void): number {
    this.start();
    const id = this.nextId++;
    this.steps.push({ id, onBack });
    this.queueSync();
    return id;
  }

  /**
   * The step was closed another way (its own button, Escape, an action): its history
   * entry goes. Nothing happens when Back closed it already.
   */
  release(id: number): void {
    const at = this.steps.findIndex((s) => s.id === id);
    if (at < 0) return;
    this.steps.splice(at, 1);
    this.queueSync();
  }

  private queueSync(): void {
    if (this.syncQueued) return;
    this.syncQueued = true;
    this.schedule(() => {
      this.syncQueued = false;
      this.sync();
    });
  }

  /** Brings the history to one entry per open step. */
  private sync(): void {
    if (!this.started || this.traversing) return;
    const wanted = this.steps.length;
    if (wanted > this.current) {
      // (The page's own entry needs no mark: a state without a depth is depth 0.)
      while (this.current < wanted) {
        this.current += 1;
        this.history.pushState(withDepth(this.history.state, this.current), "");
      }
    } else if (wanted < this.current) {
      this.traversing = true;
      this.history.go(wanted - this.current);
    }
  }

  private readonly onPop = (e: PopStateEvent): void => {
    const depth = depthOf(e.state);
    this.current = depth;
    if (this.traversing) {
      // The `go()` asked for above arrived; steps opened meanwhile get their entries now.
      this.traversing = false;
      this.queueSync();
      return;
    }
    // Back (or Forward) by the person: the steps above the new depth close, top first.
    const closing = this.steps.slice(depth).reverse();
    this.steps = this.steps.slice(0, depth);
    for (const step of closing) step.onBack();
    // Forward to an entry no step owns any more: back to where the steps are.
    if (depth > this.steps.length) this.queueSync();
  };
}
