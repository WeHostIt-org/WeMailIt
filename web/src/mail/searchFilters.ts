/**
 * The filters and scope of a mail search (design/mockups/search.html, views 2 and 4).
 *
 * Filters are fields of the search request: the server (or the desktop app's engine)
 * applies them in its index over every match, before the page is cut (D7). Typed
 * shortcuts (`from:` `to:` `subject:` `tag:` `in:` `after:` `before:` `has:attachment`
 * `is:unread` `is:flagged`, D10) are read here, in the window, into the same fields: the
 * server still receives fields and plain words, never query syntax. Anything else stays
 * plain words (no OR, NOT, quotes or wildcards).
 */

import type { SavedSearchQueryWire, SearchParamsWire } from "../api/types.ts";

/** Where a search looks (D1): All Accounts by default. */
export type SearchScope = "all" | "account" | "folder";

/** The date choices (D9); `between` uses `after` and `before`. */
export type DatePreset = "any" | "last7Days" | "last30Days" | "last12Months" | "between";

export const DATE_PRESETS: { value: DatePreset; label: string }[] = [
  { value: "any", label: "Any Time" },
  { value: "last7Days", label: "Last 7 Days" },
  { value: "last30Days", label: "Last 30 Days" },
  { value: "last12Months", label: "Last 12 Months" },
  { value: "between", label: "Between…" },
];

export interface SearchFilters {
  /** A sender's name or address holds this text. */
  from: string;
  /** A To or Cc recipient's name or address holds this text (D11). */
  sentTo: string;
  /** The subject holds each of these words. */
  subject: string;
  date: DatePreset;
  /** Between: the first day (`YYYY-MM-DD`). */
  after: string;
  /** Between: the last day, included. */
  before: string;
  hasAttachment: boolean;
  unread: boolean;
  flagged: boolean;
  /** Tag ids (the person's tags). */
  tagIds: string[];
  /** Folder ids. */
  folderIds: string[];
  /** Junk and Trash too (D2). */
  includeJunkAndTrash: boolean;
}

export const NO_FILTERS: SearchFilters = {
  from: "",
  sentTo: "",
  subject: "",
  date: "any",
  after: "",
  before: "",
  hasAttachment: false,
  unread: false,
  flagged: false,
  tagIds: [],
  folderIds: [],
  includeJunkAndTrash: false,
};

/** How many filters are set (Junk And Trash is a scope, not counted). */
export function filterCount(f: SearchFilters): number {
  return (
    [f.from, f.sentTo, f.subject].filter((t) => t.trim() !== "").length +
    (f.date === "any" ? 0 : 1) +
    [f.hasAttachment, f.unread, f.flagged].filter(Boolean).length +
    (f.tagIds.length > 0 ? 1 : 0) +
    (f.folderIds.length > 0 ? 1 : 0)
  );
}

/** Whether `f` narrows the search (a search with filters and no words is allowed). */
export const filtersSet = (f: SearchFilters): boolean => filterCount(f) > 0;

/** A day as `YYYY-MM-DD`, or null when it is not a real day. */
export function parseDay(text: string): { y: number; m: number; d: number } | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(text.trim());
  if (!m) return null;
  const y = Number(m[1]);
  const mo = Number(m[2]);
  const d = Number(m[3]);
  const date = new Date(y, mo - 1, d);
  if (date.getFullYear() !== y || date.getMonth() !== mo - 1 || date.getDate() !== d) return null;
  return { y, m: mo, d };
}

/** Local midnight of a day, as Unix seconds. */
function startOfDay(day: { y: number; m: number; d: number }): number {
  return Math.floor(new Date(day.y, day.m - 1, day.d).getTime() / 1000);
}

/** `YYYY-MM-DD` of a local date. */
export function dayText(date: Date): string {
  const p = (n: number) => String(n).padStart(2, "0");
  return `${String(date.getFullYear())}-${p(date.getMonth() + 1)}-${p(date.getDate())}`;
}

/**
 * The date range as Unix seconds, by the message's date in the person's time zone (D9):
 * `after` included, `before` not (the last day of Between is included).
 */
export function dateRange(f: SearchFilters, now: Date): { after?: number; before?: number } {
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  const daysBack = (n: number) => {
    const d = new Date(today);
    d.setDate(d.getDate() - n);
    return Math.floor(d.getTime() / 1000);
  };
  switch (f.date) {
    case "any":
      return {};
    case "last7Days":
      return { after: daysBack(7) };
    case "last30Days":
      return { after: daysBack(30) };
    case "last12Months": {
      const d = new Date(today);
      d.setFullYear(d.getFullYear() - 1);
      return { after: Math.floor(d.getTime() / 1000) };
    }
    case "between": {
      const a = parseDay(f.after);
      const b = parseDay(f.before);
      const range: { after?: number; before?: number } = {};
      if (a) range.after = startOfDay(a);
      if (b) range.before = startOfDay({ ...b, d: b.d + 1 });
      return range;
    }
  }
}

/** Why the filters cannot be searched with, or null. */
export function filtersProblem(f: SearchFilters): string | null {
  if (f.date === "between") {
    if (f.after.trim() !== "" && !parseDay(f.after)) return "Use a day as YYYY-MM-DD.";
    if (f.before.trim() !== "" && !parseDay(f.before)) return "Use a day as YYYY-MM-DD.";
    const a = parseDay(f.after);
    const b = parseDay(f.before);
    if (a && b && startOfDay(a) > startOfDay(b))
      return "The first day must come before the last day.";
  }
  return null;
}

/** What the window knows to read shortcuts and show chips: the tags and folders. */
export interface FilterContext {
  tags: { id: string; name: string; keyword?: string | undefined }[];
  folders: { id: string; name: string; accountId: string; role?: string | null }[];
}

/** The ten typed shortcuts (D10), for the shortcut help. */
export const SHORTCUTS: { text: string; means: string }[] = [
  { text: "from:priya", means: "From a sender whose name or address holds “priya”" },
  { text: "to:sam", means: "Sent to someone (To or Cc) whose name or address holds “sam”" },
  { text: "subject:budget", means: "The subject holds “budget”" },
  { text: "tag:finance", means: "Has the tag Finance" },
  { text: "in:inbox", means: "In the folder Inbox" },
  { text: "after:2026-01-31", means: "On or after a day" },
  { text: "before:2026-03-01", means: "Before a day" },
  { text: "has:attachment", means: "Has an attachment" },
  { text: "is:unread", means: "Unread" },
  { text: "is:flagged", means: "Flagged" },
];

/** What reading the shortcuts of a text gave. */
export interface ShortcutResult {
  /** The text with the shortcuts taken out: plain words. */
  text: string;
  filters: SearchFilters;
  /** Each shortcut turned into a filter, for the announcement ("Filter added: …"). */
  added: string[];
}

/**
 * Turns the typed shortcuts of `text` into filters over `base`. A shortcut that does not
 * name anything known (an unknown tag or folder, a day that is not one) stays words.
 */
export function readShortcuts(
  text: string,
  base: SearchFilters,
  context: FilterContext,
): ShortcutResult {
  const filters: SearchFilters = {
    ...base,
    tagIds: [...base.tagIds],
    folderIds: [...base.folderIds],
  };
  const added: string[] = [];
  const kept: string[] = [];
  for (const token of text.split(/\s+/u).filter((t) => t !== "")) {
    const m = /^([a-z]+):(.+)$/i.exec(token);
    const key = m?.[1]?.toLowerCase();
    const value = m?.[2] ?? "";
    const lower = value.toLowerCase();
    const same = (a: string) => a.toLowerCase() === lower;
    let used = true;
    if (key === "from") {
      filters.from = value;
      added.push(`from ${value}`);
    } else if (key === "to") {
      filters.sentTo = value;
      added.push(`sent to ${value}`);
    } else if (key === "subject") {
      filters.subject = filters.subject === "" ? value : `${filters.subject} ${value}`;
      added.push(`subject ${value}`);
    } else if (key === "tag") {
      const tag = context.tags.find((t) => same(t.name) || same(t.keyword ?? ""));
      if (tag && !filters.tagIds.includes(tag.id)) filters.tagIds.push(tag.id);
      used = tag !== undefined;
      if (tag) added.push(`tag ${tag.name}`);
    } else if (key === "in") {
      const folder = context.folders.find((f) => same(f.name) || same(f.role ?? ""));
      if (folder && !filters.folderIds.includes(folder.id)) filters.folderIds.push(folder.id);
      used = folder !== undefined;
      if (folder) added.push(`in ${folder.name}`);
    } else if (key === "after" || key === "before") {
      used = parseDay(value) !== null;
      if (used) {
        if (filters.date !== "between") {
          filters.after = "";
          filters.before = "";
        }
        filters.date = "between";
        if (key === "after") filters.after = value;
        else {
          // `before:` is the day before which: the last day included is the one before.
          const day = parseDay(value);
          const last = day ? new Date(day.y, day.m - 1, day.d - 1) : null;
          filters.before = last ? dayText(last) : value;
        }
        added.push(`${key} ${value}`);
      }
    } else if (key === "has" && lower === "attachment") {
      filters.hasAttachment = true;
      added.push("has attachment");
    } else if (key === "is" && lower === "unread") {
      filters.unread = true;
      added.push("unread");
    } else if (key === "is" && lower === "flagged") {
      filters.flagged = true;
      added.push("flagged");
    } else used = false;
    if (!used) kept.push(token);
  }
  return { text: kept.join(" "), filters, added };
}

/** The scope of a search, with what it names. */
export interface ScopeChoice {
  scope: SearchScope;
  /** The account of `account`, or of `folder`. */
  accountId?: string | undefined;
  /** The folder of `folder`. */
  folderId?: string | undefined;
}

/** A search's request fields (without paging) from its words, scope and filters. */
export function searchParams(
  text: string,
  scope: ScopeChoice,
  filters: SearchFilters,
  context: FilterContext,
  now: Date,
): Omit<SearchParamsWire, "offset" | "limit"> {
  const params: Omit<SearchParamsWire, "offset" | "limit"> = {};
  if (text.trim() !== "") params.q = text.trim();
  if (scope.scope === "account" && scope.accountId) params.accountId = scope.accountId;
  if (scope.scope === "folder" && scope.folderId) params.folderId = scope.folderId;
  if (filters.includeJunkAndTrash) params.includeJunkAndTrash = true;
  if (filters.from.trim() !== "") params.from = filters.from.trim();
  if (filters.sentTo.trim() !== "") params.sentTo = filters.sentTo.trim();
  if (filters.subject.trim() !== "") params.subject = filters.subject.trim();
  const range = dateRange(filters, now);
  if (range.after !== undefined) params.after = range.after;
  if (range.before !== undefined) params.before = range.before;
  if (filters.hasAttachment) params.hasAttachment = true;
  if (filters.unread) params.unread = true;
  if (filters.flagged) params.flagged = true;
  const keywords = filters.tagIds.flatMap((id) => {
    const tag = context.tags.find((t) => t.id === id);
    return tag?.keyword ? [tag.keyword] : [];
  });
  if (keywords.length > 0) params.keywords = keywords;
  if (filters.folderIds.length > 0) params.folderIds = [...filters.folderIds];
  return params;
}

/** Why Search On The Mail Server cannot be used with these filters (D23), or null. */
export function serverSearchProblem(filters: SearchFilters): string | null {
  if (filters.hasAttachment)
    return "The mail server cannot search for attachments. Remove the Attachment filter to search there.";
  if (filters.tagIds.length > 0)
    return "The mail server cannot search for tags. Remove the Tag filter to search there.";
  return null;
}

/** A saved search's query from the box (D24): words, filters and scope, never results. */
export function savedQuery(
  text: string,
  scope: ScopeChoice,
  filters: SearchFilters,
  context: FilterContext,
): SavedSearchQueryWire {
  const query: SavedSearchQueryWire = { text: text.trim(), scope: "allAccounts" };
  if (scope.scope === "account" && scope.accountId) {
    query.scope = "account";
    query.accountId = scope.accountId;
  } else if (scope.scope === "folder" && scope.accountId && scope.folderId) {
    query.scope = "folder";
    query.accountId = scope.accountId;
    query.folderId = scope.folderId;
  }
  if (filters.includeJunkAndTrash) query.includeJunkAndTrash = true;
  if (filters.from.trim() !== "") query.from = filters.from.trim();
  if (filters.sentTo.trim() !== "") query.sentTo = filters.sentTo.trim();
  if (filters.subject.trim() !== "") query.subject = filters.subject.trim();
  if (filters.date === "between") {
    if (parseDay(filters.after)) query.after = filters.after.trim();
    if (parseDay(filters.before)) query.before = filters.before.trim();
  } else if (filters.date !== "any") query.datePreset = filters.date;
  if (filters.hasAttachment) query.hasAttachment = true;
  if (filters.unread) query.unread = true;
  if (filters.flagged) query.flagged = true;
  const tags = filters.tagIds.flatMap((id) => {
    const tag = context.tags.find((t) => t.id === id);
    return tag?.keyword ? [tag.keyword] : [];
  });
  if (tags.length > 0) query.tags = tags;
  if (filters.folderIds.length > 0) query.folders = [...filters.folderIds];
  return query;
}

/** The box's words, scope and filters again from a saved search's query. */
export function fromSavedQuery(
  query: SavedSearchQueryWire,
  context: FilterContext,
): { text: string; scope: ScopeChoice; filters: SearchFilters; missing: boolean } {
  const filters: SearchFilters = { ...NO_FILTERS, tagIds: [], folderIds: [] };
  let missing = false;
  filters.from = query.from ?? "";
  filters.sentTo = query.sentTo ?? "";
  filters.subject = query.subject ?? "";
  if (query.after || query.before) {
    filters.date = "between";
    filters.after = query.after ?? "";
    filters.before = query.before ?? "";
  } else if (
    query.datePreset === "last7Days" ||
    query.datePreset === "last30Days" ||
    query.datePreset === "last12Months"
  )
    filters.date = query.datePreset;
  filters.hasAttachment = query.hasAttachment === true;
  filters.unread = query.unread === true;
  filters.flagged = query.flagged === true;
  filters.includeJunkAndTrash = query.includeJunkAndTrash === true;
  for (const keyword of query.tags ?? []) {
    const tag = context.tags.find((t) => (t.keyword ?? "").toLowerCase() === keyword.toLowerCase());
    if (tag) filters.tagIds.push(tag.id);
    else missing = true;
  }
  for (const id of query.folders ?? []) {
    if (context.folders.some((f) => f.id === id)) filters.folderIds.push(id);
    else missing = true;
  }
  let scope: ScopeChoice = { scope: "all" };
  const folder = context.folders.find((f) => f.id === query.folderId);
  const accountKnown = context.folders.some((f) => f.accountId === query.accountId);
  if (query.scope === "folder") {
    if (folder) scope = { scope: "folder", accountId: folder.accountId, folderId: folder.id };
    else missing = true;
  } else if (query.scope === "account") {
    if (accountKnown) scope = { scope: "account", accountId: query.accountId ?? undefined };
    else missing = true;
  }
  return { text: query.text ?? "", scope, filters, missing };
}

/** A name for Save Search, suggested from the words and filters (D24); at most 60. */
export function suggestName(text: string, filters: SearchFilters, context: FilterContext): string {
  const title = (s: string) =>
    s
      .trim()
      .split(/\s+/u)
      .filter(Boolean)
      .map((w) => (w[0]?.toUpperCase() ?? "") + w.slice(1))
      .join(" ");
  const parts: string[] = [];
  if (text.trim() !== "") parts.push(title(text));
  if (filters.from.trim() !== "") parts.push(`From ${title(filters.from)}`);
  if (filters.sentTo.trim() !== "") parts.push(`To ${title(filters.sentTo)}`);
  if (filters.subject.trim() !== "") parts.push(`Subject ${title(filters.subject)}`);
  for (const id of filters.tagIds) {
    const tag = context.tags.find((t) => t.id === id);
    if (tag) parts.push(tag.name);
  }
  if (filters.hasAttachment) parts.push("With Attachment");
  if (filters.unread) parts.push("Unread");
  if (filters.flagged) parts.push("Flagged");
  const preset = DATE_PRESETS.find((p) => p.value === filters.date);
  if (preset && filters.date !== "any" && filters.date !== "between") parts.push(preset.label);
  const name = parts.join(" ").trim() || "Saved Search";
  return Array.from(name).slice(0, 60).join("").trim();
}

/** The words of a chip (and of its Remove button's name): "From: priya". */
export function chipLabels(filters: SearchFilters, context: FilterContext): string[] {
  const out: string[] = [];
  if (filters.from.trim() !== "") out.push(`From: ${filters.from.trim()}`);
  if (filters.sentTo.trim() !== "") out.push(`Sent To: ${filters.sentTo.trim()}`);
  if (filters.subject.trim() !== "") out.push(`Subject: ${filters.subject.trim()}`);
  if (filters.date === "between")
    out.push(`Date: ${filters.after.trim() || "…"} To ${filters.before.trim() || "…"}`);
  else if (filters.date !== "any")
    out.push(`Date: ${DATE_PRESETS.find((p) => p.value === filters.date)?.label ?? ""}`);
  for (const id of filters.tagIds)
    out.push(`Tag: ${context.tags.find((t) => t.id === id)?.name ?? "Removed Tag"}`);
  for (const id of filters.folderIds)
    out.push(`Folder: ${context.folders.find((f) => f.id === id)?.name ?? "Removed Folder"}`);
  return out;
}
