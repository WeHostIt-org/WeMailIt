/**
 * Recent Folders in Move To (design/mockups/mail-actions-more.html, view 3, D9): the last
 * three folders moved to with Move To, per account, newest first. Kept in this browser
 * (or the desktop app) only, as folder ids, never names. If the browser blocks site
 * storage there are no recent folders and nothing else changes.
 */

/** How many are kept per account. */
export const RECENT_FOLDERS = 3;

const KEY = "wemailit.mail.recentFolders";

type Stored = Record<string, string[]>;

function storage(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

function load(): Stored {
  try {
    const raw = storage()?.getItem(KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return {};
    const out: Stored = {};
    for (const [account, ids] of Object.entries(parsed as Record<string, unknown>))
      if (Array.isArray(ids))
        out[account] = ids
          .filter((id): id is string => typeof id === "string")
          .slice(0, RECENT_FOLDERS);
    return out;
  } catch {
    return {};
  }
}

/** The account's recent folder ids, newest first. */
export function recentFolders(accountId: string): string[] {
  return load()[accountId] ?? [];
}

/** Notes a Move To that folder (it goes first; the oldest drops out past three). */
export function rememberFolder(accountId: string, folderId: string): void {
  const all = load();
  all[accountId] = [folderId, ...(all[accountId] ?? []).filter((id) => id !== folderId)].slice(
    0,
    RECENT_FOLDERS,
  );
  save(all);
}

function save(all: Stored): void {
  try {
    if (Object.keys(all).length === 0) storage()?.removeItem(KEY);
    else storage()?.setItem(KEY, JSON.stringify(all));
  } catch {
    // Storage full or blocked: Move To works the same without Recent Folders.
  }
}

/**
 * Keeps only the accounts listed now: an account removed or unlinked takes its recent
 * folders with it. Called when the mail window learns which accounts there are.
 */
export function keepRecentFoldersOf(accountIds: Iterable<string>): void {
  const keep = new Set(accountIds);
  const all = load();
  const kept: Stored = {};
  for (const [account, ids] of Object.entries(all)) if (keep.has(account)) kept[account] = ids;
  if (Object.keys(kept).length !== Object.keys(all).length) save(kept);
}

/** Forgets every account's recent folders (at sign-out). */
export function forgetRecentFolders(): void {
  save({});
}
