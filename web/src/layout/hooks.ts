import {
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";

import { BackStack } from "./backStack.ts";
import {
  COARSE_QUERY,
  DESKTOP_QUERY,
  PHONE_QUERY,
  BackContext,
  type Layout,
  type LayoutMode,
} from "./layout.ts";

const hasMatchMedia = () =>
  typeof window !== "undefined" && typeof window.matchMedia === "function";

/** Whether a media query matches now, following it live; `false` without `matchMedia`. */
export function useMediaQuery(query: string): boolean {
  return useSyncExternalStore(
    (onChange) => {
      if (!hasMatchMedia()) return () => undefined;
      const list = window.matchMedia(query);
      // Older Safari (before 14) has only addListener.
      if (typeof list.addEventListener === "function") {
        list.addEventListener("change", onChange);
        return () => {
          list.removeEventListener("change", onChange);
        };
      }
      // eslint-disable-next-line @typescript-eslint/no-deprecated -- the fallback itself
      list.addListener(onChange);
      return () => {
        // eslint-disable-next-line @typescript-eslint/no-deprecated -- the fallback itself
        list.removeListener(onChange);
      };
    },
    () => (hasMatchMedia() ? window.matchMedia(query).matches : false),
    () => false,
  );
}

/** The layout for the window's width now, following it live. */
export function useLayoutMode(): LayoutMode {
  const phone = useMediaQuery(PHONE_QUERY);
  const desktop = useMediaQuery(DESKTOP_QUERY);
  if (!hasMatchMedia()) return "desktop";
  if (phone) return "phone";
  return desktop ? "desktop" : "two";
}

/** The keyboard counts as open when the visible height lost more than this share. */
const KEYBOARD_SHARE = 0.75;

const isEditable = (el: Element | null) =>
  el instanceof HTMLElement &&
  (el.isContentEditable ||
    (el.tagName === "INPUT" &&
      !["button", "checkbox", "radio", "file", "submit", "reset"].includes(
        (el as HTMLInputElement).type,
      )) ||
    el.tagName === "TEXTAREA");

/**
 * The visible height, as `--app-h` on the root element (through the CSSOM, which the
 * Content-Security-Policy allows), and whether the on-screen keyboard is open.
 *
 * Chrome and Firefox on Android shrink the page itself when the keyboard opens
 * (`interactive-widget=resizes-content` in the viewport tag); iOS Safari keeps the
 * page's height and shrinks only the Visual Viewport, so the layout uses that height.
 * The keyboard is taken as open while a text field has the focus and the visible height
 * is well below the tallest seen at this width.
 */
export function useVisibleHeight(enabled: boolean): boolean {
  const [keyboard, setKeyboard] = useState(false);
  useEffect(() => {
    if (!enabled) return;
    const root = document.documentElement;
    const viewport = window.visualViewport;
    let tallest = 0;
    let width = window.innerWidth;
    const update = () => {
      // Pinch zoom shrinks the visual viewport too: that is not the keyboard, and the app
      // must not shrink with it.
      if (viewport && viewport.scale !== 1) return;
      const height = viewport?.height ?? window.innerHeight;
      if (window.innerWidth !== width) {
        // Turned on its side: the tallest height starts again.
        width = window.innerWidth;
        tallest = 0;
      }
      tallest = Math.max(
        tallest,
        height,
        isEditable(document.activeElement) ? 0 : window.innerHeight,
      );
      root.style.setProperty("--app-h", `${String(Math.round(height))}px`);
      setKeyboard(isEditable(document.activeElement) && height < tallest * KEYBOARD_SHARE);
    };
    update();
    viewport?.addEventListener("resize", update);
    window.addEventListener("resize", update);
    document.addEventListener("focusin", update);
    document.addEventListener("focusout", update);
    return () => {
      viewport?.removeEventListener("resize", update);
      window.removeEventListener("resize", update);
      document.removeEventListener("focusin", update);
      document.removeEventListener("focusout", update);
      root.style.removeProperty("--app-h");
      setKeyboard(false);
    };
  }, [enabled]);
  return enabled && keyboard;
}

/** The window's layout, for the app shell's `LayoutContext`. */
export function useWindowLayout(): Layout {
  const mode = useLayoutMode();
  const coarse = useMediaQuery(COARSE_QUERY);
  const keyboard = useVisibleHeight(mode !== "desktop" || coarse);
  return { mode, coarse, keyboard };
}

/**
 * The page's back stack, made once by `App` (`BackContext`). It lives as long as the
 * page, so a screen that goes away with a step open (the drawer, then Sign Out) still
 * gives its history entry back. It pushes nothing until a step opens, so the desktop's
 * history stays as it is.
 */
export function usePageBackStack(): BackStack {
  const [back] = useState(() => new BackStack(window.history, window));
  useEffect(() => {
    back.start();
    return () => {
      back.stop();
    };
  }, [back]);
  return back;
}

/**
 * Makes an open screen or sheet one step of the phone's Back button: while `open`, Back
 * calls `onBack`, which must close it. Closing it another way gives its history entry
 * back. Nothing happens outside `App`.
 */
export function useBackStep(open: boolean, onBack: () => void): void {
  const back = useContext(BackContext);
  const onBackRef = useRef(onBack);
  useLayoutEffect(() => {
    onBackRef.current = onBack;
  });
  useEffect(() => {
    if (!open || !back) return;
    const id = back.push(() => {
      onBackRef.current();
    });
    return () => {
      back.release(id);
    };
  }, [open, back]);
}
