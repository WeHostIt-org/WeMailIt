/**
 * The mail search the app shell keeps (design/mockups/search.html), shared by the box, the
 * chips, the mail view and the folder pane's saved searches, and small helpers over it.
 */

import { createContext, useContext } from "react";

import type { MailboxOverview, SearchedAccount } from "./model.ts";
import type { FilterContext, ScopeChoice, SearchFilters } from "./searchFilters.ts";

/** Results shown at most (D17). */
export const MAX_RESULTS = 1000;

/** What the mail view shows when no search runs (the place This Folder names). */
export interface SearchPlace {
  folderId?: string | undefined;
  folderName?: string | undefined;
  accountId?: string | undefined;
  accountAddress?: string | undefined;
}

/** A person the suggestions can offer (D5). */
export interface SearchPerson {
  name: string;
  address: string;
  /** Written to by the person: offered as Sent To as well as From. */
  sentTo?: boolean;
}

/** The search the box, the chips and saved searches share. */
export interface MailSearch {
  /** The words searched (typed shortcuts already read into `filters`). */
  text: string;
  filters: SearchFilters;
  scope: ScopeChoice;
  /** A search runs: words, or a filter. */
  active: boolean;
  setFilters: (filters: SearchFilters) => void;
  setScope: (scope: ScopeChoice) => void;
  /** Runs a whole search at once (a saved or recent one): words, scope and filters. */
  run: (text: string, scope: ScopeChoice, filters: SearchFilters) => void;
  /** Ends the search. */
  clear: () => void;
  /** The place shown before searching: This Folder and This Account name it. */
  place: SearchPlace;
  setPlace: (place: SearchPlace) => void;
  /**
   * People from conversations the window has loaded (suggestions, D5); `sentTo`: one the
   * person wrote to (a Sent folder conversation), offered as a Sent To filter too.
   */
  people: SearchPerson[];
  setPeople: (people: SearchPerson[]) => void;
  /** More Filters (D10), or the phone's Filters sheet (D30), is open. */
  filtersOpen: boolean;
  setFiltersOpen: (open: boolean) => void;
  /** The saved search shown, if one was chosen in the folder pane. */
  savedId: string | null;
  setSavedId: (id: string | null) => void;
  /** Counted up when saved searches change (the folder pane loads them again). */
  savedVersion: number;
  savedChanged: () => void;
}

export const MailSearchContext = createContext<MailSearch | null>(null);

/** The shared search, or null outside the app shell (tests of the mail view alone). */
export function useMailSearch(): MailSearch | null {
  return useContext(MailSearchContext);
}

/** The filter context of an overview: its tags (with their keywords) and folders. */
export function filterContextOf(overview: MailboxOverview): FilterContext {
  return {
    tags: overview.tags.map((t) => ({ id: t.id, name: t.name, keyword: t.keyword })),
    folders: overview.folders.map((f) => ({
      id: f.id,
      name: f.name,
      accountId: f.accountId,
      role: f.role,
    })),
  };
}

/** "All Accounts", "sam@…", "Inbox · sam@…". */
export function scopeLabel(scope: ScopeChoice, overview: MailboxOverview): string {
  const account = overview.accounts.find((a) => a.id === scope.accountId);
  if (scope.scope === "folder") {
    const folder = overview.folders.find((f) => f.id === scope.folderId);
    return `${folder?.name ?? "This Folder"}${account ? ` · ${account.address}` : ""}`;
  }
  if (scope.scope === "account") return account ? account.address : "This Account";
  return "All Accounts";
}

/** A time as the notes say it ("9 Dec, 10:35"). */
export const noteTime = (d: Date) =>
  d.toLocaleString(undefined, {
    hour: "2-digit",
    minute: "2-digit",
    day: "numeric",
    month: "short",
  });

/** The end line: what was searched and how fresh it is (D20, D27, D28). */
export function endLine(
  accounts: SearchedAccount[] | undefined,
  desktop: boolean,
  offline: boolean,
): string {
  const times = (accounts ?? []).flatMap((a) => (a.syncedUpTo ? [a.syncedUpTo.getTime()] : []));
  const upTo = times.length > 0 ? new Date(Math.min(...times)) : null;
  const where = desktop ? "the mail stored on this computer" : "your synced mail";
  if (offline) return `Offline: searched ${where}${upTo ? ` (synced ${noteTime(upTo)})` : ""}.`;
  return upTo ? `Searched ${where}, synced up to ${noteTime(upTo)}.` : `Searched ${where}.`;
}
