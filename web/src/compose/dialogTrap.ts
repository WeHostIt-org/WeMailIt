import type { KeyboardEvent } from "react";

/** Keeps Tab inside a dialog of the composer and closes it with Escape. */
export function trap(e: KeyboardEvent<HTMLElement>, onCancel: () => void) {
  if (e.key === "Escape") {
    e.preventDefault();
    e.stopPropagation();
    onCancel();
    return;
  }
  if (e.key !== "Tab") return;
  const focusable = Array.from(
    e.currentTarget.querySelectorAll<HTMLElement>("button:not(:disabled), input:not(:disabled)"),
  );
  if (focusable.length === 0) return;
  const i = focusable.indexOf(document.activeElement as HTMLElement);
  e.preventDefault();
  // From the title (or anything else not in the list): Tab to the first, Shift+Tab to
  // the last.
  if (i === -1) {
    (e.shiftKey ? focusable.at(-1) : focusable[0])?.focus();
    return;
  }
  focusable[(i + (e.shiftKey ? -1 : 1) + focusable.length) % focusable.length]?.focus();
}

/** The lines of text Compare Copies shows per copy, and how long each may be. */
const COMPARE_LINES = 3;
const COMPARE_LINE_CHARS = 160;

/**
 * From the first line that differs (the start when none does), a few lines of each copy.
 * `shared`: the last line both have before that (null at the start), shown for a copy
 * whose text ends there, so its column never reads as having no text.
 */
export function changedLines(
  mine: string[],
  other: string[],
): { from: number; shared: string | null; mine: string[]; other: string[] } {
  let from = 0;
  while (from < mine.length && from < other.length && mine[from] === other[from]) from += 1;
  if (from === mine.length && from === other.length) from = 0;
  const cut = (l: string) =>
    l.length > COMPARE_LINE_CHARS ? `${l.slice(0, COMPARE_LINE_CHARS)}…` : l;
  const before = from > 0 ? mine[from - 1] : undefined;
  return {
    from,
    shared: before === undefined ? null : cut(before),
    mine: mine.slice(from, from + COMPARE_LINES).map(cut),
    other: other.slice(from, from + COMPARE_LINES).map(cut),
  };
}
