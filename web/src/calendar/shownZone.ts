// Settings → Calendar → Time Zone (design/mockups/calendar.html, view 4): the calendar can
// show its days and hours in a zone other than this device's. The views place events by the
// device's own clock (local `Date`s), so the times are moved instead: an instant becomes the
// local `Date` whose clock reads what a clock in the zone shown reads then, and the days and
// hours of the views are read back as wall-clock times in that zone. With no zone set, or the
// device's own, nothing moves.

import type { OccurrenceWire } from "../api/types.ts";
import { dayKey, rememberRealTimes, unix, viewerZone } from "./calendarModel.ts";
import { instantOf, knownZone, wallText } from "./eventEdit.ts";

/** Whether times must move to show `zone` (null: this device's zone). */
export function moves(zone: string | null): zone is string {
  return zone !== null && zone !== viewerZone() && knownZone(zone);
}

const pad = (n: number) => String(n).padStart(2, "0");

/** The local `Date` that reads as `at` (Unix seconds) does in `zone`. */
export function shownDate(at: number, zone: string | null): Date {
  if (!moves(zone)) return new Date(at * 1000);
  const w = wallText(at, zone);
  const [y, mo, d] = w.date.split("-").map(Number);
  const [h, mi] = w.time.split(":").map(Number);
  const s = ((at % 60) + 60) % 60;
  return new Date(y ?? 1970, (mo ?? 1) - 1, d ?? 1, h ?? 0, mi ?? 0, s);
}

/** The real instant (Unix seconds) of `d`, a local `Date` read as a wall clock in `zone`. */
export function realOf(d: Date, zone: string | null): number {
  if (!moves(zone)) return unix(d);
  const at = instantOf(dayKey(d), `${pad(d.getHours())}:${pad(d.getMinutes())}`, zone);
  // A time the zone skipped (its clocks went forward): the device's own reading.
  return at === null ? unix(d) : at + d.getSeconds();
}

/** The occurrences with their times moved to show `zone` (the same list when nothing moves). */
export function shownOccurrences(
  list: readonly OccurrenceWire[],
  zone: string | null,
): readonly OccurrenceWire[] {
  if (!moves(zone)) return list;
  return list.map((o) => {
    const shown: OccurrenceWire = {
      ...o,
      start: unix(shownDate(o.start, zone)),
      end: unix(shownDate(o.end, zone)),
    };
    rememberRealTimes(shown, o);
    return shown;
  });
}
