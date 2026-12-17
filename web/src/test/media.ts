/**
 * A window width and pointer for tests: installs `window.matchMedia` answering the
 * width, height and pointer queries the layout asks (`(max-width: …px)`, `(min-width: …px)`,
 * `(max-height: …px)`, `(pointer: coarse)`, comma lists), and changes them live like a
 * resized window.
 */
import { act } from "@testing-library/react";

interface FakeList {
  query: string;
  listeners: Set<(e: MediaQueryListEvent) => void>;
  last: boolean;
}

let width = 1280;
let height = 800;
let coarse = false;
let lists: FakeList[] = [];

/** One query: `and`-joined parts. A comma list matches when any of its queries does. */
function evaluate(query: string): boolean {
  return query.split(",").some((one) =>
    one
      .split(/\s+and\s+/)
      .map((part) => part.trim())
      .every((part) => {
        const max = /\(max-width:\s*([\d.]+)px\)/.exec(part);
        if (max) return width <= Number(max[1]);
        const min = /\(min-width:\s*([\d.]+)px\)/.exec(part);
        if (min) return width >= Number(min[1]);
        const maxH = /\(max-height:\s*([\d.]+)px\)/.exec(part);
        if (maxH) return height <= Number(maxH[1]);
        if (/\(pointer:\s*coarse\)/.test(part)) return coarse;
        if (/\(pointer:\s*fine\)/.test(part)) return !coarse;
        return false;
      }),
  );
}

function matchMedia(query: string): MediaQueryList {
  let list = lists.find((l) => l.query === query);
  if (!list) {
    list = { query, listeners: new Set(), last: evaluate(query) };
    lists.push(list);
  }
  const own = list;
  return {
    get matches() {
      return evaluate(query);
    },
    media: query,
    onchange: null,
    addEventListener: (_type: string, l: (e: MediaQueryListEvent) => void) => {
      own.listeners.add(l);
    },
    removeEventListener: (_type: string, l: (e: MediaQueryListEvent) => void) => {
      own.listeners.delete(l);
    },
    addListener: (l: (e: MediaQueryListEvent) => void) => {
      own.listeners.add(l);
    },
    removeListener: (l: (e: MediaQueryListEvent) => void) => {
      own.listeners.delete(l);
    },
    dispatchEvent: () => true,
  } as unknown as MediaQueryList;
}

function notify() {
  for (const list of lists) {
    const now = evaluate(list.query);
    if (now === list.last) continue;
    list.last = now;
    for (const l of list.listeners) l({ matches: now, media: list.query } as MediaQueryListEvent);
  }
}

/** Gives the window a width (and a height, and a finger as the pointer), with `matchMedia`. */
export function fakeWindow(options: { width: number; height?: number; coarse?: boolean }): void {
  width = options.width;
  height = options.height ?? 800;
  coarse = options.coarse ?? false;
  lists = [];
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: matchMedia,
  });
  Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
}

/** The window is made narrower or wider: the layout follows. */
export function resizeWindow(next: number): void {
  act(() => {
    width = next;
    Object.defineProperty(window, "innerWidth", { configurable: true, value: next });
    notify();
    window.dispatchEvent(new Event("resize"));
  });
}

/** Back to the tests' usual document: no `matchMedia`, so the desktop layout. */
export function restoreWindow(): void {
  lists = [];
  height = 800;
  Reflect.deleteProperty(window, "matchMedia");
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1024 });
}
