/**
 * A focus request that waits for its target. A handler asks for the focus to move to an
 * element by id; an effect after a render moves it. The request is kept until the element
 * exists, is enabled and has really taken the focus: an effect that runs before the
 * target is shown or enabled (a render still in flight from earlier, or the button that
 * is disabled while a check runs) does not use the request up, so the focus is not left
 * on the page body.
 */

import { useCallback, useEffect, useLayoutEffect, useRef, type RefObject } from "react";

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

/** Asks for the focus to move to the element with this id; null drops the request. */
export type AskFocus = (id: string | null) => void;

/** Moves the focus to the requested id when it can; clears the request only then. */
function settle(want: RefObject<string | null>) {
  const id = want.current;
  if (!id) return;
  if (focusIfReady(document.getElementById(id))) want.current = null;
}

/**
 * A focus request moved in a passive effect after each render. A newer request replaces
 * an older one. `initial` is asked for when the component mounts.
 */
export function useFocusRequest(initial: string | null = null): AskFocus {
  const want = useRef<string | null>(initial);
  useEffect(() => {
    settle(want);
  });
  return useCallback((id: string | null) => {
    want.current = id;
  }, []);
}

/**
 * As `useFocusRequest`, moved in a layout effect: the focus arrives in the same commit
 * that shows the target.
 */
export function useLayoutFocusRequest(initial: string | null = null): AskFocus {
  const want = useRef<string | null>(initial);
  useLayoutEffect(() => {
    settle(want);
  });
  return useCallback((id: string | null) => {
    want.current = id;
  }, []);
}
