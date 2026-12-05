/**
 * A focus request that waits for its target, for a short while. A handler asks for the
 * focus to move somewhere; an effect after each render moves it.
 *
 * - The request is kept until the target exists, is enabled and has really taken the
 *   focus: an effect that runs before the target is shown or enabled (a render still in
 *   flight from earlier, or the button that is disabled while a check runs) does not use
 *   it up, so the focus is not left on the page body.
 * - A waiting request never takes the focus late and by surprise. It is dropped as soon
 *   as the person moves on: a key press or a pointer press anywhere, or, once the first
 *   render after the request has tried and failed, the focus arriving on another control
 *   (a screen reader, or a dialog that opened). It is also dropped when the component
 *   that asked goes away, and replaced by a newer request.
 *
 * Focus moves made while that first render commits (a dialog closing gives the focus back
 * to the button that opened it) do not drop the request: they are part of the change the
 * request answers.
 */

import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";

/**
 * Focuses `el` if it can take the focus now: it is in the page and not disabled. True
 * only when it has the focus afterwards.
 */
export function focusIfReady(el: Element | null | undefined): boolean {
  if (!(el instanceof HTMLElement) || !el.isConnected) return false;
  if (el.matches(":disabled")) return false;
  if (document.activeElement !== el) el.focus();
  return document.activeElement === el;
}

/** Returned by a finder: the request no longer applies; it is dropped. */
export const DROP = Symbol("drop focus request");

/**
 * Where a request goes now: the element, null (or undefined) to wait for a later render,
 * or `DROP` to give the request up.
 */
export type FocusFinder<T> = (want: T) => Element | null | undefined | typeof DROP;

/** Asks for the focus to move; null drops the waiting request. */
export type AskFocus<T = string> = (want: T | null) => void;

interface Pending<T> {
  want: T;
  /** The request's number; a render numbered the same or later was made after it. */
  seq: number;
  /** A render after the request tried: the focus arriving elsewhere now drops it. */
  armed: boolean;
  /** This request is moving the focus itself. */
  focusing: boolean;
  off: () => void;
}

interface PendingState<T> {
  /** The latest request number when this render was made. */
  seq: number;
  ask: AskFocus<T>;
  /** Tries the waiting request; called from an effect with that render's `seq`. */
  settle: (renderSeq: number) => void;
}

function usePendingState<T>(
  find: FocusFinder<T>,
  after: ((want: T) => void) | undefined,
  initial: T | null,
): PendingState<T> {
  const [seq, setSeq] = useState(0);
  const pending = useRef<Pending<T> | null>(null);
  const counter = useRef(0);
  const finder = useRef(find);
  const done = useRef(after);
  const started = useRef(false);

  useLayoutEffect(() => {
    finder.current = find;
    done.current = after;
  });

  const drop = useCallback(() => {
    pending.current?.off();
    pending.current = null;
  }, []);

  /** Starts waiting for `want`; request number `n`. */
  const start = useCallback(
    (want: T, n: number) => {
      drop();
      const p: Pending<T> = { want, seq: n, armed: false, focusing: false, off: () => undefined };
      // The person pressed a key or the pointer: they moved on.
      const moved = () => {
        if (pending.current === p) drop();
      };
      // The focus arrived on another control, not moved by this request.
      const focused = () => {
        if (pending.current === p && p.armed && !p.focusing) drop();
      };
      document.addEventListener("keydown", moved, true);
      document.addEventListener("pointerdown", moved, true);
      document.addEventListener("mousedown", moved, true);
      document.addEventListener("focusin", focused, true);
      p.off = () => {
        document.removeEventListener("keydown", moved, true);
        document.removeEventListener("pointerdown", moved, true);
        document.removeEventListener("mousedown", moved, true);
        document.removeEventListener("focusin", focused, true);
      };
      pending.current = p;
    },
    [drop],
  );

  const ask = useCallback(
    (want: T | null) => {
      if (want === null) {
        drop();
        return;
      }
      counter.current += 1;
      const n = counter.current;
      start(want, n);
      // A render numbered `n` is the one that answers this request.
      setSeq(n);
    },
    [drop, start],
  );

  const settle = useCallback(
    (renderSeq: number) => {
      if (!started.current) {
        started.current = true;
        // The request made with the component: the first render answers it.
        if (initial !== null && pending.current === null) start(initial, 0);
      }
      const p = pending.current;
      if (!p) return;
      const el = finder.current(p.want);
      if (el === DROP) {
        drop();
        return;
      }
      p.focusing = true;
      const ok = focusIfReady(el);
      p.focusing = false;
      if (ok) {
        drop();
        done.current?.(p.want);
        return;
      }
      // Only a render made after the request arms it: an effect still pending from an
      // earlier render does not.
      if (renderSeq >= p.seq) p.armed = true;
    },
    // `initial` is read once, when the component mounts.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [drop, start],
  );

  // The component that asked is gone: so is its request.
  useEffect(
    () => () => {
      drop();
      started.current = false;
    },
    [drop],
  );

  return { seq, ask, settle };
}

export interface PendingFocusOptions<T> {
  /** Called once the target has the focus. */
  after?: (want: T) => void;
  /** Asked for when the component mounts. */
  initial?: T | null;
}

/**
 * A focus request tried in a passive effect after each render: `find` says where it goes
 * (see `FocusFinder`). Returns the function that asks; a newer request replaces an older.
 */
export function usePendingFocus<T>(
  find: FocusFinder<T>,
  options: PendingFocusOptions<T> = {},
): AskFocus<T> {
  const s = usePendingState<T>(find, options.after, options.initial ?? null);
  const { seq, settle } = s;
  useEffect(() => {
    settle(seq);
  });
  return s.ask;
}

/** As `usePendingFocus`, tried in a layout effect: the focus arrives with the target. */
export function useLayoutPendingFocus<T>(
  find: FocusFinder<T>,
  options: PendingFocusOptions<T> = {},
): AskFocus<T> {
  const s = usePendingState<T>(find, options.after, options.initial ?? null);
  const { seq, settle } = s;
  useLayoutEffect(() => {
    settle(seq);
  });
  return s.ask;
}

const byId: FocusFinder<string> = (id) => document.getElementById(id);

/** A request for an element id, tried in a passive effect. */
export function useFocusRequest(initial: string | null = null): AskFocus {
  return usePendingFocus(byId, { initial });
}

/** A request for an element id, tried in a layout effect. */
export function useLayoutFocusRequest(initial: string | null = null): AskFocus {
  return useLayoutPendingFocus(byId, { initial });
}
