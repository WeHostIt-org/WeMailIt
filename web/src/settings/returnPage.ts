/**
 * Your own settings pages opened from their own addresses (the desktop app's Open In Your
 * Browser, design/mockups/desktop-open-in-browser.html D3): `/settings/mail-accounts` and
 * `/settings/sign-in-methods` open that page once the person is signed in, whichever way
 * they sign in (password, two-step verification, single sign-on).
 *
 * Security: the target is only ever one of the page names below, chosen by an exact match of
 * the address's path against a fixed list. It is never an address, so it cannot send the
 * browser anywhere: no other origin, no `//host`, no backslashes, no encoded or relative
 * forms, no absolute URL. Anything else means no target (the mail window, as before).
 *
 * Only the path counts: a query or fragment on one of the two paths is ignored (the page still
 * opens, nothing reads them, and the address becomes `/`). A browser also resolves dot segments
 * before the app sees the path, so `/settings/./mail-accounts` is the page too.
 *
 * Single sign-on leaves the page for the provider and comes back to `/`, so the name is kept
 * in this tab's `sessionStorage` until the person is signed in, then removed. What is read
 * back is checked against the same list again. It belongs to the next sign-in only: it lasts
 * 30 minutes (in memory too), and signing out or starting the sign-in again forgets it.
 */

import type { OwnSettingsPage } from "./ownPages.ts";

/** The pages a return may open. */
export type ReturnPage = Extract<OwnSettingsPage, "mail-accounts" | "sign-in-methods">;

/** The whole allow-list: exact paths to page names. A `Map`, so `__proto__` and the like are not keys. */
const PATHS: ReadonlyMap<string, ReturnPage> = new Map<string, ReturnPage>([
  ["/settings/mail-accounts", "mail-accounts"],
  ["/settings/sign-in-methods", "sign-in-methods"],
]);

const PAGES: ReadonlySet<string> = new Set<string>(PATHS.values());

/** The address of each page (the desktop app opens these; `server_link/account_pages.rs`). */
export const RETURN_PAGE_PATHS: ReadonlyMap<ReturnPage, string> = new Map(
  [...PATHS].map(([path, page]) => [page, path]),
);

/** The `sessionStorage` key; its value is a page name and when it was kept. */
export const RETURN_PAGE_KEY = "wemailit.returnPage";

/** How long a kept page waits for the sign-in (a single sign-on round trip and a second step). */
export const RETURN_PAGE_LIFETIME_MS = 30 * 60 * 1000;

/** The page of an address's path (exactly one of the list), or null. */
export function returnPageOfPath(path: string): ReturnPage | null {
  return PATHS.get(path) ?? null;
}

function isReturnPage(value: unknown): value is ReturnPage {
  return typeof value === "string" && PAGES.has(value);
}

type Storage = Pick<globalThis.Storage, "getItem" | "setItem" | "removeItem">;

function session(): Storage | null {
  try {
    return window.sessionStorage;
  } catch {
    return null;
  }
}

/** Keeps `page` for after the sign-in, in this tab only. */
export function rememberReturnPage(
  page: ReturnPage,
  now: number = Date.now(),
  storage: Storage | null = session(),
): void {
  try {
    storage?.setItem(RETURN_PAGE_KEY, JSON.stringify({ page, at: now }));
  } catch {
    // Without storage the page still opens after a password sign-in (kept in memory).
  }
}

/** A page asked for, and when (the app also keeps it in memory, for a tab without storage). */
export interface PendingReturnPage {
  page: ReturnPage;
  at: number;
}

function isFresh(at: unknown, now: number): at is number {
  return (
    typeof at === "number" &&
    Number.isFinite(at) &&
    at <= now &&
    now - at <= RETURN_PAGE_LIFETIME_MS
  );
}

/** The kept page and when it was asked for, if any and still fresh; it stays kept. */
export function keptReturnPageEntry(
  now: number = Date.now(),
  storage: Storage | null = session(),
): PendingReturnPage | null {
  let raw: string | null;
  try {
    raw = storage?.getItem(RETURN_PAGE_KEY) ?? null;
  } catch {
    return null;
  }
  if (raw === null) return null;
  let value: unknown;
  try {
    value = JSON.parse(raw);
  } catch {
    forgetReturnPage(storage);
    return null;
  }
  const page: unknown =
    typeof value === "object" && value !== null ? (value as { page?: unknown }).page : null;
  const at: unknown =
    typeof value === "object" && value !== null ? (value as { at?: unknown }).at : null;
  if (!isReturnPage(page) || !isFresh(at, now)) {
    forgetReturnPage(storage);
    return null;
  }
  return { page, at };
}

/** The kept page, if any and still fresh; it stays kept (see `forgetReturnPage`). */
export function keptReturnPage(
  now: number = Date.now(),
  storage: Storage | null = session(),
): ReturnPage | null {
  return keptReturnPageEntry(now, storage)?.page ?? null;
}

/**
 * At a sign-in: the page to open, taken once. The kept page is read again (so its age is checked
 * at the moment of use) and removed; `memory` (the app's own copy, for a tab without storage)
 * counts only when it is still fresh too. A sign-out forgets both (`forgetReturnPage`), so the
 * page belongs to the sign-in it was asked for.
 */
export function takeReturnPage(
  memory: PendingReturnPage | null,
  now: number = Date.now(),
  storage: Storage | null = session(),
): ReturnPage | null {
  const kept = keptReturnPage(now, storage);
  forgetReturnPage(storage);
  if (kept) return kept;
  return memory && isReturnPage(memory.page) && isFresh(memory.at, now) ? memory.page : null;
}

/** Removes the kept page (once it opened). */
export function forgetReturnPage(storage: Storage | null = session()): void {
  try {
    storage?.removeItem(RETURN_PAGE_KEY);
  } catch {
    // Nothing to do.
  }
}
