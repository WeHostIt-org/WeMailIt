import { useEffect, useRef, type RefObject } from "react";

/**
 * When the person last used the window (`Date.now()` milliseconds): a pointer press or a
 * key anywhere in it (seen before any handler can stop it), or the window itself getting
 * the focus (not the page moving the focus inside it). Opening the window counts as a use.
 * Read it in event handlers and effects only; it never re-renders.
 */
export function useLastUse(): RefObject<number> {
  const last = useRef(0);
  useEffect(() => {
    last.current = Date.now();
    const used = () => {
      last.current = Date.now();
    };
    // `focus` does not bubble: without capture only the window's own focus reaches it.
    window.addEventListener("focus", used);
    window.addEventListener("pointerdown", used, { capture: true });
    window.addEventListener("keydown", used, { capture: true });
    return () => {
      window.removeEventListener("focus", used);
      window.removeEventListener("pointerdown", used, { capture: true });
      window.removeEventListener("keydown", used, { capture: true });
    };
  }, []);
  return last;
}
