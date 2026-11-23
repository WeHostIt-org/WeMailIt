/**
 * The window's layout (design/mockups/phone-layout.html, "Breakpoints And Touch").
 *
 * - `phone`, below 720 px: one screen at a time (the list; a conversation, the composer
 *   or search full screen over it); folders and the rest in a drawer.
 * - `two`, 720 to 1099 px: the list and the reading pane; folders in the drawer.
 * - `desktop`, from 1100 px: the module rail, folder pane, list, reading pane and contact
 *   sidebar, as before.
 *
 * The layout follows the window's width live (`matchMedia`). Sizes follow the kind of
 * pointer instead (`(pointer: coarse)`, in the style sheets), so a narrow window with a
 * mouse shows one pane with desktop sizes, and a touch laptop at full width gets 44 px
 * targets. Without `matchMedia` (the tests' document) the layout is `desktop`.
 */

import { createContext, useContext } from "react";

import type { BackStack } from "./backStack.ts";

export type LayoutMode = "phone" | "two" | "desktop";

/** The first width with two panes. */
export const TWO_PANE_MIN = 720;
/** The first width with today's three panes. */
export const DESKTOP_MIN = 1100;

/** The queries the layout listens to. */
export const PHONE_QUERY = `(max-width: ${String(TWO_PANE_MIN - 0.02)}px)`;
export const DESKTOP_QUERY = `(min-width: ${String(DESKTOP_MIN)}px)`;
export const COARSE_QUERY = "(pointer: coarse)";

/**
 * Two panes with touch-sized (44 px) buttons: the reading pane's toolbar does not fit,
 * and items go into More in a fixed order (decision 38). Tag and Open In New Window are
 * always in More there; then Junk below 900 px, then Flag below 780 px. With a mouse
 * (30 px buttons) everything else fits from 720 px.
 */
export const JUNK_IN_MORE_QUERY = "(pointer: coarse) and (max-width: 899.98px)";
export const FLAG_IN_MORE_QUERY = "(pointer: coarse) and (max-width: 779.98px)";

/** The layout for a window width (for the docs and tests; the app asks `matchMedia`). */
export function layoutFor(width: number): LayoutMode {
  if (width < TWO_PANE_MIN) return "phone";
  if (width < DESKTOP_MIN) return "two";
  return "desktop";
}

/** What the window is now: its layout and whether the pointer is a finger. */
export interface Layout {
  mode: LayoutMode;
  coarse: boolean;
  /** The on-screen keyboard is open (best guess; see `useVisibleHeight` in `hooks.ts`). */
  keyboard: boolean;
}

export const DESKTOP_LAYOUT: Layout = {
  mode: "desktop",
  coarse: false,
  keyboard: false,
};

export const LayoutContext = createContext<Layout>(DESKTOP_LAYOUT);

export function useLayout(): Layout {
  return useContext(LayoutContext);
}

/**
 * The page's one back stack (the phone's Back button), provided by `App` for every
 * screen: the mail window, setup, sign-in and settings. Null only outside `App`
 * (component tests), where `useBackStep` does nothing.
 */
export const BackContext = createContext<BackStack | null>(null);
