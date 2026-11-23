/**
 * Date, size and name formatting for the mail view.
 *
 * Deterministic English formats (24-hour clock, "Tue", "13 Nov") so the interface and
 * tests do not depend on the browser locale. Localisation comes later.
 */

const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"] as const;
const MONTHS = [
  "Jan",
  "Feb",
  "Mar",
  "Apr",
  "May",
  "Jun",
  "Jul",
  "Aug",
  "Sep",
  "Oct",
  "Nov",
  "Dec",
] as const;
const MONTHS_LONG = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
] as const;

const DAY_MS = 24 * 60 * 60 * 1000;

function startOfDay(d: Date): Date {
  return new Date(d.getFullYear(), d.getMonth(), d.getDate());
}

/** Whole calendar days from `d` to `now` (0 = same day, 1 = yesterday). */
export function daysBefore(d: Date, now: Date): number {
  return Math.round((startOfDay(now).getTime() - startOfDay(d).getTime()) / DAY_MS);
}

/** Start of the week containing `d`; weeks start on Sunday. */
function startOfWeek(d: Date): Date {
  const day = startOfDay(d);
  return new Date(day.getFullYear(), day.getMonth(), day.getDate() - day.getDay());
}

const pad2 = (n: number) => String(n).padStart(2, "0");

export function weekday(d: Date): string {
  return WEEKDAYS[d.getDay()] ?? "";
}

/** "09:42" */
export function clock(d: Date): string {
  return `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}

/** "13 Nov", plus the year when it is not the current one. */
export function dayMonth(d: Date, now: Date): string {
  const base = `${String(d.getDate())} ${MONTHS[d.getMonth()] ?? ""}`;
  return d.getFullYear() === now.getFullYear() ? base : `${base} ${String(d.getFullYear())}`;
}

/** "18 November 2026" */
export function longDate(d: Date): string {
  return `${String(d.getDate())} ${MONTHS_LONG[d.getMonth()] ?? ""} ${String(d.getFullYear())}`;
}

/** Time column of the message list: "09:42", "Tue 17:20", "Mon", "13 Nov". */
export function listTime(d: Date, now: Date): string {
  const days = daysBefore(d, now);
  if (days === 0) return clock(d);
  if (days === 1) return `${weekday(d)} ${clock(d)}`;
  if (days > 1 && days < 7 && d >= startOfWeek(now)) return weekday(d);
  return dayMonth(d, now);
}

/** Time on a message card: "Today 09:42", "Tue 18:47", "13 Nov 09:00". */
export function messageTime(d: Date, now: Date): string {
  const days = daysBefore(d, now);
  if (days === 0) return `Today ${clock(d)}`;
  if (days > 0 && days < 7) return `${weekday(d)} ${clock(d)}`;
  return `${dayMonth(d, now)} ${clock(d)}`;
}

/** Spoken day for labels: "Today", "Yesterday", "Monday"-style short day, or a date. */
export function spokenDay(d: Date, now: Date): string {
  const days = daysBefore(d, now);
  if (days === 0) return "Today";
  if (days === 1) return "Yesterday";
  if (days > 1 && days < 7) return weekday(d);
  return dayMonth(d, now);
}

/** Date group heading for the message list. */
export function dateGroupLabel(d: Date, now: Date): string {
  const days = daysBefore(d, now);
  if (days <= 0) return "Today";
  if (days === 1) return "Yesterday";
  const weekStart = startOfWeek(now);
  if (d >= weekStart) return "Earlier This Week";
  const lastWeekStart = new Date(weekStart.getTime());
  lastWeekStart.setDate(weekStart.getDate() - 7);
  if (d >= lastWeekStart) return "Last Week";
  const month = MONTHS_LONG[d.getMonth()] ?? "";
  return d.getFullYear() === now.getFullYear() ? month : `${month} ${String(d.getFullYear())}`;
}

export interface DateGroup<T> {
  label: string;
  items: T[];
}

/** Split an already sorted list into consecutive date groups. */
export function groupByDate<T>(items: T[], dateOf: (item: T) => Date, now: Date): DateGroup<T>[] {
  const groups: DateGroup<T>[] = [];
  for (const item of items) {
    const label = dateGroupLabel(dateOf(item), now);
    const last = groups[groups.length - 1];
    if (last?.label === label) last.items.push(item);
    else groups.push({ label, items: [item] });
  }
  return groups;
}

/** "18 KB", "1.4 MB" (binary units, as mail clients show attachment sizes). */
export function fileSize(bytes: number): string {
  if (bytes < 1024) return `${String(bytes)} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${String(Math.round(kb))} KB`;
  return `${(kb / 1024).toFixed(1)} MB`;
}

/** "3.2 GB" (decimal units, as mail servers report quotas). */
export function storageSize(bytes: number): string {
  const gb = bytes / 1e9;
  return `${Number.isInteger(gb) ? String(gb) : gb.toFixed(1)} GB`;
}

/** Up to two initials from the first two words that start with a letter. */
export function initials(name: string): string {
  return name
    .split(/\s+/)
    .filter((w) => /^\p{L}/u.test(w))
    .slice(0, 2)
    .map((w) => w.charAt(0).toUpperCase())
    .join("");
}

/** Subject without reply/forward prefixes, for the conversation title. */
export function threadTitle(subject: string): string {
  return subject.replace(/^((re|fwd?|aw|wg)\s*:\s*)+/i, "");
}

/** "PDF", "CSV", "DOC" badge text and colour for an attachment. */
export function fileBadge(fileName: string): {
  label: string;
  tone: "amber" | "green" | "blue" | "neutral";
} {
  const ext = fileName.split(".").pop()?.toLowerCase() ?? "";
  if (ext === "pdf") return { label: "PDF", tone: "amber" };
  if (ext === "csv" || ext === "xlsx" || ext === "xls")
    return { label: ext === "csv" ? "CSV" : "XLS", tone: "green" };
  if (ext === "doc" || ext === "docx" || ext === "odt") return { label: "DOC", tone: "blue" };
  return { label: ext.slice(0, 3).toUpperCase() || "FILE", tone: "neutral" };
}

/** Plain-text body split into paragraphs and bullet lists. */
export type BodyBlock = { kind: "paragraph"; lines: string[] } | { kind: "list"; items: string[] };

export function bodyBlocks(text: string): BodyBlock[] {
  return text
    .split(/\n\s*\n/)
    .map((chunk) => chunk.split("\n").filter((l) => l.trim() !== ""))
    .filter((lines) => lines.length > 0)
    .map((lines): BodyBlock =>
      lines.every((l) => l.startsWith("- "))
        ? { kind: "list", items: lines.map((l) => l.slice(2)) }
        : { kind: "paragraph", lines },
    );
}

/** "2 New Messages": the conversations that arrived above the rows in view. */
export function newMessagesLabel(n: number): string {
  return `${String(n)} ${n === 1 ? "New Message" : "New Messages"}`;
}
