// Searching events (design/mockups/calendar-next.html, view 3): what the shell hands the
// Calendar window, and the words of the results panel (EventSearch.tsx).

import type { CalendarWire, EventSearchField, EventSearchHitWire } from "../api/types.ts";
import {
  clean,
  daysOf,
  inAllDayRow,
  sameDay,
  shortDate,
  shortWeekday,
  timeText,
} from "./calendarModel.ts";
import { shownOccurrences } from "./shownZone.ts";

/** What the shell hands the Calendar window for its search (the top bar's box). */
export interface EventSearchControl {
  /** What is typed in the box. */
  text: string;
  /** What is searched (the text once typing pauses, or at once with Enter); "" none. */
  query: string;
  /** The results are open (the panel, or the phone's search screen). */
  open: boolean;
  /** Counted up by Down in the box: the first result takes the focus. */
  focusResults: number;
  onChange: (text: string) => void;
  onSubmit: () => void;
  /** Escape, Close Search, Back: the search ends and the box empties. */
  onClose: () => void;
  /** The phone's Search button (and / there). */
  onOpen: () => void;
  /** Down in the box: `focusResults` is counted up. */
  onDown: () => void;
  /** Up from the first result: back to the box. */
  onFocusBox: () => void;
}

/** The results' id (the box's aria-controls); there is one Calendar window. */
export const EVENT_SEARCH_ID = "event-search";

/** The words of the footer and the none-found text. */
export const SEARCHES = "titles, places, notes and people";

const FIELD_WORDS: Record<EventSearchField, string> = {
  title: "title",
  place: "place",
  notes: "notes",
  people: "people",
};

/** Where a result matched, for screen readers: "title", "title and place", "title, place and notes". */
export function whereText(fields: readonly EventSearchField[]): string {
  const words = fields.map((f) => FIELD_WORDS[f]);
  if (words.length <= 1) return words.join("");
  return `${words.slice(0, -1).join(", ")} and ${words[words.length - 1] ?? ""}`;
}

/** The hidden calendars' sentence of the footer, or "" when none are hidden. */
export function hiddenText(hidden: readonly CalendarWire[]): string {
  if (hidden.length === 0) return "";
  const names = hidden.map((c) => clean(c.name) || "Calendar");
  const shown = names.slice(0, 3).join(", ");
  const more = names.length > 3 ? ` and ${String(names.length - 3)} more` : "";
  return hidden.length === 1
    ? `1 hidden calendar (${shown}) is not searched.`
    : `${String(hidden.length)} hidden calendars (${shown}${more}) are not searched.`;
}

/** "Tue 1 Dec, 10:00" (with the year when not this one); all-day: "Tue 1 Dec". */
export function resultWhen(
  hit: EventSearchHitWire,
  zone: string | null,
  hour12: boolean,
  now: Date,
): string {
  const [o] = shownOccurrences([hit.occurrence], zone);
  if (!o) return "";
  const allDay = inAllDayRow(o);
  const first = allDay ? daysOf(o).first : new Date(o.start * 1000);
  const year = first.getFullYear() === now.getFullYear() ? "" : ` ${String(first.getFullYear())}`;
  const day = `${shortWeekday(first)} ${shortDate(first)}${year}`;
  if (!allDay) return `${day}, ${timeText(first, hour12)}`;
  const { last } = daysOf(o);
  return sameDay(first, last) ? day : `${day} – ${shortDate(last)}`;
}
