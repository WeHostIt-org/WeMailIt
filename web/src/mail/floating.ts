import { useEffect, useLayoutEffect, useRef } from "react";

/** Where a floating panel (the right-click menu, the Move To picker) opens, in window coordinates. */
export interface Point {
  x: number;
  y: number;
}

/** Room kept between a floating panel and the window's edges. */
const EDGE = 8;

/**
 * Places a floating panel at `at`, kept inside the window. Fixed coordinates set through
 * the CSSOM, as the inert tooltip does (the strict CSP allows no inline style attribute).
 */
export function useFloatingPosition(ref: { current: HTMLElement | null }, at: Point) {
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const { width, height } = el.getBoundingClientRect();
    const left = Math.max(EDGE, Math.min(at.x, window.innerWidth - width - EDGE));
    const top = Math.max(EDGE, Math.min(at.y, window.innerHeight - height - EDGE));
    el.style.left = `${String(Math.round(left))}px`;
    el.style.top = `${String(Math.round(top))}px`;
  }, [ref, at]);
}

/**
 * Closes a floating panel on a press outside it (but not on `keep`, the button that
 * toggles it), or when the window is resized.
 */
export function useCloseOutside(
  ref: { current: HTMLElement | null },
  close: () => void,
  keep?: { current: HTMLElement | null },
) {
  const closeRef = useRef(close);
  useLayoutEffect(() => {
    closeRef.current = close;
  });
  useEffect(() => {
    const onDown = (e: Event) => {
      if (!(e.target instanceof Node)) return;
      if (ref.current?.contains(e.target) || keep?.current?.contains(e.target)) return;
      closeRef.current();
    };
    // Only a change of width moves things: an on-screen keyboard opening (a touch
    // tablet, the page resized to the space above it) changes only the height, and must
    // not close a picker whose filter has just taken the focus.
    let width = window.innerWidth;
    const onResize = () => {
      if (window.innerWidth === width) return;
      width = window.innerWidth;
      closeRef.current();
    };
    document.addEventListener("pointerdown", onDown, true);
    window.addEventListener("resize", onResize);
    return () => {
      document.removeEventListener("pointerdown", onDown, true);
      window.removeEventListener("resize", onResize);
    };
  }, [ref, keep]);
}

/** A shortcut as `aria-keyshortcuts` names it ("Del" is "Delete", "Ctrl" is "Control"). */
export function keyName(shortcut: string): string {
  if (shortcut === "Del") return "Delete";
  return shortcut.replace("Ctrl", "Control");
}

/**
 * The lower left corner of an element (a panel opened from a button; the panel's own
 * top margin keeps it off the button).
 */
export function below(el: Element | null): Point {
  const rect = el?.getBoundingClientRect();
  return rect ? { x: rect.left, y: rect.bottom } : { x: 0, y: 0 };
}

/** A point inside a row, as if it had been right-clicked (the Menu key, Shift+F10). */
export function insideRow(el: Element | null): Point {
  const rect = el?.getBoundingClientRect();
  return rect
    ? { x: rect.left + rect.width * 0.45, y: rect.top + rect.height * 0.6 }
    : { x: 0, y: 0 };
}
