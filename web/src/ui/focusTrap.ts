import type { KeyboardEvent } from "react";

/** What Tab can reach inside a dialog. */
export const FOCUSABLE =
  'button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), a[href], [tabindex]:not([tabindex="-1"])';

/**
 * Keeps Tab and Shift+Tab inside `box` (a modal dialog or a full-screen sheet): from the
 * last control Tab goes to the first, and from the first (or from outside) Shift+Tab to
 * the last. Other keys are left alone.
 */
export function trapTab(e: KeyboardEvent<HTMLElement>, box: HTMLElement | null): void {
  if (e.key !== "Tab" || !box) return;
  const focusable = Array.from(box.querySelectorAll<HTMLElement>(FOCUSABLE)).filter(
    (el) => !el.closest("[inert]"),
  );
  if (focusable.length === 0) return;
  const first = focusable[0];
  const last = focusable[focusable.length - 1];
  if (e.shiftKey && (document.activeElement === first || !box.contains(document.activeElement))) {
    e.preventDefault();
    last?.focus();
  } else if (
    !e.shiftKey &&
    (document.activeElement === last || !box.contains(document.activeElement))
  ) {
    e.preventDefault();
    first?.focus();
  }
}
