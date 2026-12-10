/**
 * Recent searches (design/mockups/search.html D4): the last 8 searches, kept on this device
 * only, in the browser's storage under the signed-in person; each can be removed; cleared
 * at Sign Out; off in Settings → Mail → Search. They never leave the device.
 */

/** How many are kept. */
export const MAX_RECENT_SEARCHES = 8;

/** Whose they are where nobody signs in (the desktop app). */
export const THIS_DEVICE = "this-device";

const PREFIX = "wemailit.recentSearches.";
const OFF_PREFIX = "wemailit.recentSearchesOff.";

/** One recent search: the words as typed (shortcuts included). */
export interface RecentSearch {
  text: string;
}

function storage(): Storage | null {
  try {
    return typeof window === "undefined" ? null : window.localStorage;
  } catch {
    return null;
  }
}

/** The person's key: never the words, only who they belong to. */
const keyOf = (person: string) => `${PREFIX}${person}`;

/** Whether recent searches are kept for this person on this device (on by default). */
export function recentSearchesOn(person: string): boolean {
  return storage()?.getItem(`${OFF_PREFIX}${person}`) !== "1";
}

/** Turns keeping recent searches on or off; off also forgets those kept. */
export function setRecentSearchesOn(person: string, on: boolean): void {
  const s = storage();
  if (!s) return;
  if (on) s.removeItem(`${OFF_PREFIX}${person}`);
  else {
    s.setItem(`${OFF_PREFIX}${person}`, "1");
    s.removeItem(keyOf(person));
  }
}

/** The person's recent searches, newest first. */
export function recentSearches(person: string): RecentSearch[] {
  const raw = storage()?.getItem(keyOf(person));
  if (!raw) return [];
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter((t): t is string => typeof t === "string" && t.trim() !== "")
      .slice(0, MAX_RECENT_SEARCHES)
      .map((text) => ({ text }));
  } catch {
    return [];
  }
}

function save(person: string, texts: string[]): void {
  const s = storage();
  if (!s) return;
  try {
    if (texts.length === 0) s.removeItem(keyOf(person));
    else s.setItem(keyOf(person), JSON.stringify(texts.slice(0, MAX_RECENT_SEARCHES)));
  } catch {
    // Storage full or refused: recent searches are a convenience only.
  }
}

/** Keeps a search as the newest (once; the same words again move to the top). */
export function addRecentSearch(person: string, text: string): void {
  const t = text.trim();
  if (t === "" || !recentSearchesOn(person)) return;
  const rest = recentSearches(person)
    .map((r) => r.text)
    .filter((x) => x.toLowerCase() !== t.toLowerCase());
  save(person, [t, ...rest]);
}

/** Removes one recent search. */
export function removeRecentSearch(person: string, text: string): void {
  save(
    person,
    recentSearches(person)
      .map((r) => r.text)
      .filter((x) => x !== text),
  );
}

/** Clear Recent Searches. */
export function clearRecentSearches(person: string): void {
  storage()?.removeItem(keyOf(person));
}

/** Sign Out: every person's recent searches on this device are forgotten. */
export function forgetAllRecentSearches(): void {
  const s = storage();
  if (!s) return;
  const keys: string[] = [];
  for (let i = 0; i < s.length; i += 1) {
    const k = s.key(i);
    if (k?.startsWith(PREFIX)) keys.push(k);
  }
  for (const k of keys) s.removeItem(k);
}
