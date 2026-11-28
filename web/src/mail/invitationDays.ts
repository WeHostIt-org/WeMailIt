// Calendar round three: the days of an invitation card, right in every time zone. An
// all-day invitation's `start` is midnight in UTC (west of UTC still the day before), so
// its days are read from its dates, in the viewer's own days.

import type { InvitationWire } from "../api/types.ts";
import { fromDayKey } from "../calendar/calendarModel.ts";

/**
 * The day the date tile shows: an all-day invitation by its date, any other by its start
 * in the viewer's zone.
 */
export function tileDay(inv: Pick<InvitationWire, "start" | "allDay" | "startDate">): Date {
  return (inv.allDay ? fromDayKey(inv.startDate) : null) ?? new Date(inv.start * 1000);
}

/**
 * The conflicts worth showing. For an all-day invitation the server compares against a
 * UTC day; a timed event that does not touch the viewer's own day(s) is left out. All-day
 * conflicts are compared by date there and stay.
 */
export function shownConflicts(inv: InvitationWire): InvitationWire["conflicts"] {
  if (!inv.allDay) return inv.conflicts;
  const first = fromDayKey(inv.startDate);
  const last = fromDayKey(inv.endDate ?? inv.startDate);
  if (!first || !last) return inv.conflicts;
  const from = first.getTime() / 1000;
  const to = new Date(last.getFullYear(), last.getMonth(), last.getDate() + 1).getTime() / 1000;
  return inv.conflicts.filter((c) => c.allDay || (c.start < to && c.end > from));
}
