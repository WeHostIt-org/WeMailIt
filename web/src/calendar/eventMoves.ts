// Moving events (design/mockups/calendar-next.html, view 7): to another time by
// dragging, resizing or the keyboard (M), and to another calendar (Move To Calendar…,
// Copy To Calendar…, Copy To My Calendar…, or dropped on a calendar in the list; Ctrl
// copies). A time change is saved on drop through the editor's own write path (over the
// revision read, only the fields that changed), with Undo for 10 seconds; a repeating
// event asks which days; a meeting you organize asks before anything is sent. Moving
// to another calendar is the server's `transfer` (`calendar::transfer` in the engine); a
// move that ended half done, or stopped between its steps, is shown again (Half Done) when
// the window opens. The dialogs are drawn by `MoveDialogs` (EventMove.tsx).

import { useEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";

import {
  ApiError,
  type EventEditorWire,
  type EventFieldsWire,
  type OccurrenceWire,
  type OpenTransferWire,
  type TransferChoice,
} from "../api/types.ts";
import type { CalendarWriter } from "./calendarClient.ts";
import { clean, dayTitle, inAllDayRow, timeText, titleOf } from "./calendarModel.ts";
import {
  DRAG_THRESHOLD_PX,
  dragChange,
  fromDay,
  HOLD_MS,
  isFirstDay,
  isNoChange,
  keyChange,
  movedOccurrence,
  NO_CHANGE,
  retimedFields,
  seriesDayProblem,
  SPLIT_MEETING_TEXT,
  tipText,
  UNDO_MS,
  whereText,
  type TimeChange,
} from "./eventDrag.ts";
import { writeErrorText } from "./writeHelpers.ts";

/** A calendar of the list, as moving and copying need it. */
export interface MoveCalendar {
  id: string;
  name: string;
  accountId: string;
  email: string;
  readOnly: boolean;
  colorIndex: number | null;
}

/** A note's one action. */
export interface NoteAction {
  label: string;
  run: () => void;
}

/** What the controller needs of the Calendar window. */
export interface MoveDeps {
  writer: CalendarWriter | null;
  online: boolean;
  hour12: boolean;
  /** The calendars of the list (moving and copying go to one of them). */
  calendars: readonly MoveCalendar[];
  /** The editor of `occ`: the series (`series`) or this day only. */
  editorFor: (occ: OccurrenceWire, series: boolean) => Promise<EventEditorWire>;
  /** A changed day whose series is not stored with it: its own editor; else null. */
  loneChangedDay: (occ: OccurrenceWire) => Promise<EventEditorWire | null>;
  reload: () => void;
  /** The note at the bottom (with one action), for `ms` milliseconds. */
  say: (text: string, action?: NoteAction, ms?: number) => void;
  notice: (title: string, text: string) => void;
  /** "Edit The Event First": the full editor with the new time filled in. */
  openEditor: (editor: EventEditorWire, fields: EventFieldsWire) => void;
  /** The event `eventId` left its calendar (its details close). */
  gone: (eventId: string) => void;
  /** Changes whenever the days shown were read again. */
  dataStamp: unknown;
  /**
   * A keyboard move went past the days shown: the view moves so `day` is shown. Absent:
   * the arrows stop at the days shown.
   */
  follow?: (day: Date) => void;
  /** Whether `day` is among the days shown (absent: every day is). */
  shows?: (day: Date) => boolean;
}

/** The occurrence moving and how (drawn at its new place, a ghost at its old one). */
export interface MovePreview {
  occ: OccurrenceWire;
  change: TimeChange;
  via: "pointer" | "keys";
  /** Its end moves (the resize grip): the tip says the end and the length. */
  resize?: boolean;
  /** Let go: being saved (or saved, until the days are read again). */
  saving: boolean;
  /** Saved while the days read were these: drawn until they are read again. */
  savedAt?: unknown;
}

/** What the grids draw for a move. */
export interface GridMarks {
  /** The key of the event moving. */
  moving: string | null;
  saving: boolean;
  tip: string | null;
}

/** Where a pointer is: a day (and the minute, in a time grid), or a calendar of the list. */
type Spot = { day: Date; minute: number | null; cal?: undefined } | { cal: string };

/** The question open. */
export type MoveAsk =
  | {
      kind: "series";
      occ: OccurrenceWire;
      change: TimeChange;
      /** Why All Events In The Series is not offered (a change of day), or null. */
      blocked: string | null;
      /** This One And All After It is offered (a later day of a series without people). */
      after: boolean;
      /** Why This One And All After It is not offered (a meeting), or null. */
      afterReason: string | null;
      /** The series and this day as read (for This One And All After It). */
      series?: EventEditorWire;
      day?: EventEditorWire;
    }
  | {
      kind: "meeting";
      occ: OccurrenceWire;
      editor: EventEditorWire;
      fields: EventFieldsWire;
      target: OccurrenceWire;
      change: TimeChange;
      undo: boolean;
    }
  | {
      kind: "conflict";
      occ: OccurrenceWire;
      current: EventEditorWire | null;
      fields: EventFieldsWire;
      target: OccurrenceWire;
      /** The change asked for: Move It Anyway makes it again over `current` (review M7). */
      change: TimeChange;
      undo: boolean;
      /** `current` is another part of the series than the one read: not shown side by side. */
      mismatch: boolean;
    }
  | {
      kind: "pick";
      occ: OccurrenceWire;
      mode: "move" | "copy";
      /** "Copy To My Calendar": the event is someone else's (shared read only, invited). */
      own: boolean;
      people: boolean;
      revision: string | null;
      repeats: boolean;
    }
  | { kind: "cross"; occ: OccurrenceWire; calendarId: string; people: number }
  | {
      kind: "half";
      /** The move as recorded and as just read (only what is known is said). */
      transfer: OpenTransferWire;
    };

interface Track {
  occ: OccurrenceWire;
  resize: boolean;
  pointerId: number;
  touch: boolean;
  x: number;
  y: number;
  from: Spot | null;
  lifted: boolean;
  refused: boolean;
  timer: number | null;
  target: Spot | null;
  copy: boolean;
  /** Removes the page's listeners of a lifted drag. */
  off?: () => void;
}

const GHOST = "~ghost";
const quote = (o: { summary: string }) => `“${titleOf(o)}”`;
const repeating = (o: OccurrenceWire) => o.repeats || o.changed;
const invited = (o: OccurrenceWire) => o.myAnswer !== undefined && o.myAnswer !== null;

/** The offline words (the same wherever moving is refused for it). */
export const OFFLINE_TEXT =
  "You are offline. Events can be moved again when the connection is back.";

/** Why `o` cannot be moved (plain words), and whether a copy is offered, or null. */
export function moveRefusal(
  o: OccurrenceWire,
  online: boolean,
): { text: string; copy: boolean } | null {
  if (!online) return { text: OFFLINE_TEXT, copy: false };
  if (o.readOnly)
    return {
      text: `${quote(o)} is in a calendar shared with you read only, so it cannot be moved.`,
      copy: true,
    };
  if (invited(o))
    return {
      text: `${quote(o)} is a meeting organized by someone else, so only the organizer can move it.`,
      copy: true,
    };
  if (o.status === "cancelled")
    return { text: `${quote(o)} was cancelled, so it cannot be moved.`, copy: false };
  if (o.ruleUnsupported)
    return {
      text: `WeMailIt cannot work out how ${quote(o)} repeats, so it does not move it.`,
      copy: false,
    };
  return null;
}

/** "Wednesday, 2 December, 14:30 – 15:30" (all-day: the day). */
export function whenWords(o: OccurrenceWire, hour12: boolean, today = new Date()): string {
  const start = new Date(o.start * 1000);
  const day = dayTitle(start, today);
  if (o.allDay || inAllDayRow(o)) return day;
  return `${day}, ${timeText(start, hour12)} – ${timeText(new Date(o.end * 1000), hour12)}`;
}

const dayOfKey = (key: string): Date => {
  const [yy, mm, dd] = key.split("-").map(Number);
  return new Date(yy ?? 1970, (mm ?? 1) - 1, dd ?? 1);
};

/**
 * The element of the occurrence `key` as drawn now; else another day of the same event (a
 * moved event's occurrence key can follow its new start).
 */
function byKey(key: string): HTMLElement | undefined {
  const all = [...document.querySelectorAll<HTMLElement>("[data-key]")];
  const event = key.slice(0, key.lastIndexOf("@") + 1);
  return (
    all.find((x) => x.dataset.key === key) ??
    (event ? all.find((x) => x.dataset.key?.startsWith(event)) : undefined)
  );
}

/** The pointer's spot: a calendar of the list, a time grid's column, a day. */
function locate(x: number, y: number): Spot | null {
  const hit =
    typeof document.elementFromPoint === "function" ? document.elementFromPoint(x, y) : null;
  const el = hit instanceof HTMLElement ? hit : null;
  if (!el) return null;
  const cal = el.closest<HTMLElement>("[data-cal-drop]")?.dataset.calDrop;
  if (cal) return { cal };
  const col = el.closest<HTMLElement>("[data-drop-day]");
  if (col?.dataset.dropDay) {
    const day = dayOfKey(col.dataset.dropDay);
    if (col.dataset.dropKind !== "time") return { day, minute: null };
    const r = col.getBoundingClientRect();
    const minute = r.height > 0 ? Math.min(1439, Math.max(0, ((y - r.top) / r.height) * 1440)) : 0;
    return { day, minute };
  }
  const row = el.closest<HTMLElement>("[data-drop-days]");
  if (row?.dataset.dropDays) {
    const days = row.dataset.dropDays.split(",");
    const r = row.getBoundingClientRect();
    const i = r.width > 0 ? Math.floor(((x - r.left) / r.width) * days.length) : 0;
    return { day: dayOfKey(days[Math.min(days.length - 1, Math.max(0, i))] ?? ""), minute: null };
  }
  return null;
}

/** The change from where the pointer went down to `to`. */
function changeTo(t: Track, to: Spot | null, fine: boolean): TimeChange {
  if (!t.from || t.from.cal !== undefined || !to || to.cal !== undefined) return NO_CHANGE;
  // Grabbed in the all-day row or a month day: whole days only (a timed event keeps its time).
  const minute = t.from.minute === null ? null : to.minute;
  return dragChange(
    t.occ,
    { day: t.from.day, minute: t.from.minute ?? 0 },
    { day: to.day, minute },
    fine,
    t.resize,
  );
}

/** The version there now is another part of the series than the one read (as the editor). */
function otherScope(read: EventEditorWire, current: EventEditorWire | null): boolean {
  if (!current) return false;
  if (read.scope !== current.scope) return true;
  return read.scope !== "occurrence" && read.eventId !== current.eventId;
}

/** The change that takes a moved event back (Undo). */
const backOf = (c: TimeChange): TimeChange => ({
  days: -c.days,
  minutes: -c.minutes,
  length: -c.length,
});

/** The controller of moving events: the preview, the pointer and keys, the questions. */
export function useEventMoves(deps: MoveDeps) {
  const { writer, online, hour12, calendars } = deps;
  const [preview, setPreview] = useState<MovePreview | null>(null);
  const [ask, setAsk] = useState<MoveAsk | null>(null);
  const [busy, setBusy] = useState(false);
  const [announce, setAnnounce] = useState("");
  const track = useRef<Track | null>(null);
  const dragged = useRef(false);
  // Saved: the event stays at its new place until the days are read again.
  const [stamp, setStamp] = useState(deps.dataStamp);
  if (stamp !== deps.dataStamp) {
    setStamp(deps.dataStamp);
    if (preview?.savedAt !== undefined && preview.savedAt !== deps.dataStamp) setPreview(null);
  }

  // The move under way is the keyboard's; after its save the focus goes back to the event.
  const keysMove = useRef(false);
  const focusAfter = useRef<string | null>(null);
  const refocus = (key: string) => {
    if (keysMove.current) focusAfter.current = key;
    keysMove.current = false;
  };

  const calOf = (id: string) => calendars.find((c) => c.id === id);
  const clear = () => {
    setPreview(null);
  };
  const show = (o: OccurrenceWire, change: TimeChange, saving: boolean) => {
    setPreview((p) => ({
      occ: o,
      change,
      via: p?.via ?? "pointer",
      resize: p?.resize === true,
      saving,
    }));
  };

  // ------------------------------------------------------------- saving a new time

  /** Asks which days (a repeating event), then goes on with the editor. */
  const commit = async (o: OccurrenceWire, change: TimeChange) => {
    if (!writer) return;
    if (isNoChange(change)) {
      clear();
      return;
    }
    show(o, change, true);
    if (repeating(o)) {
      let lone: EventEditorWire | null = null;
      if (o.changed) {
        setBusy(true);
        try {
          lone = await deps.loneChangedDay(o);
        } catch (e) {
          failed(o, change, e);
          return;
        } finally {
          setBusy(false);
        }
      }
      if (!lone) {
        // A change of day: the series is offered only when its rule follows the start
        // (review H2); read first, so the question can say why not. This One And All After
        // It: a later day (not the first, not a day changed on its own) of a series without
        // people, when the client can split.
        let blocked: string | null = null;
        let after = false;
        let afterReason: string | null = null;
        let series: EventEditorWire | undefined;
        let day: EventEditorWire | undefined;
        const splits = !!writer.splitSeries && !o.changed;
        if (change.days !== 0 || change.minutes !== 0 || splits) {
          setBusy(true);
          try {
            series = await deps.editorFor(o, true);
            const sf = series.fields;
            blocked =
              sf && (change.days !== 0 || change.minutes !== 0)
                ? seriesDayProblem(sf, change)
                : null;
            if (splits && sf && series.editable) {
              if (sf.attendees.length > 0) afterReason = SPLIT_MEETING_TEXT;
              else {
                day = await deps.editorFor(o, false);
                const df = day.fields;
                after = !!df && day.editable && !isFirstDay(sf, df) && day.occurrence !== null;
                if (after && df) blocked = seriesDayProblem(fromDay(sf, df), change) ?? blocked;
              }
            }
          } catch (e) {
            failed(o, change, e);
            return;
          } finally {
            setBusy(false);
          }
        }
        show(o, change, false);
        setAsk({
          kind: "series",
          occ: o,
          change,
          blocked,
          after,
          afterReason,
          ...(series ? { series } : {}),
          ...(day ? { day } : {}),
        });
        return;
      }
      await proceed(o, change, false, lone);
      return;
    }
    await proceed(o, change, false, null);
  };

  /** The editor read, the new fields worked out; a meeting asks before it is saved. */
  const proceed = async (
    o: OccurrenceWire,
    change: TimeChange,
    series: boolean,
    known: EventEditorWire | null,
  ) => {
    if (!writer) return;
    setAsk(null);
    setBusy(true);
    show(o, change, true);
    try {
      const editor = known ?? (await deps.editorFor(o, series));
      if (!editor.editable || !editor.fields) {
        clear();
        deps.notice(
          "This Event Cannot Be Moved Here",
          editor.reason ?? "WeMailIt cannot change this event.",
        );
        return;
      }
      const problem = series ? seriesDayProblem(editor.fields, change) : null;
      if (problem) {
        clear();
        deps.notice("The Whole Series Cannot Move To That Day", problem);
        return;
      }
      const fields = retimedFields(editor.fields, change);
      if (!fields) {
        clear();
        deps.notice(
          "This Time Does Not Work",
          "The new time ends before it starts, or the clocks skip it in the event's time zone. Nothing was changed.",
        );
        return;
      }
      const target = movedOccurrence(o, change);
      if (editor.fields.attendees.length > 0 && editor.sendsUpdates !== false) {
        // Decision 4: nothing is sent without the person's choice.
        show(o, change, false);
        setAsk({ kind: "meeting", occ: o, editor, fields, target, change, undo: false });
        return;
      }
      setBusy(false);
      await save(o, editor, fields, target, change, false, false);
    } catch (e) {
      failed(o, change, e);
    } finally {
      setBusy(false);
    }
  };

  /**
   * This One And All After It: the series is split at this day (the server writes the new
   * series first, then ends the original before the day); the change applies from it on.
   * No Undo: the split is undone in the editor (or from Recently Deleted when half done).
   */
  const splitFrom = async (
    o: OccurrenceWire,
    change: TimeChange,
    series: EventEditorWire,
    day: EventEditorWire,
  ) => {
    const w = writer;
    if (!w?.splitSeries || !series.fields || !day.fields || day.occurrence == null) return;
    setAsk(null);
    setBusy(true);
    show(o, change, true);
    try {
      const fields = retimedFields(fromDay(series.fields, day.fields), change);
      if (!fields) {
        clear();
        deps.notice(
          "This Time Does Not Work",
          "The new time ends before it starts, or the clocks skip it in the event's time zone. Nothing was changed.",
        );
        return;
      }
      const target = movedOccurrence(o, change);
      const result = await w.splitSeries(series.eventId, {
        occurrence: day.occurrence,
        revision: series.revision ?? "",
        base: series.fields,
        fields,
      });
      deps.reload();
      switch (result.outcome) {
        case "split": {
          const at = deps.dataStamp;
          setPreview((p) => (p ? { ...p, saving: true, savedAt: at } : p));
          deps.say(
            `${quote(o)} moved to ${whereText(target, hour12)}, and the days after it with it. Earlier days stay where they were.`,
          );
          refocus(o.key);
          break;
        }
        case "half_done":
          clear();
          if (result.transfer) setAsk({ kind: "half", transfer: result.transfer });
          break;
        case "changed":
          clear();
          deps.notice(
            `${titleOf(o)} Was Changed Elsewhere`,
            "The series was changed on the mail server after it was read, so nothing was changed. Look at it again, then move it if you still want to.",
          );
          break;
        case "gone":
          clear();
          deps.gone(o.eventId);
          deps.notice(
            `${titleOf(o)} Is Already Gone`,
            "It had already been removed on the mail server, so it was not moved.",
          );
          break;
        case "copy_not_kept":
          clear();
          deps.notice(
            "Nothing Was Changed",
            `WeMailIt could not keep a copy of the series under Recently Deleted (it is full), so ${quote(o)} was not split. Nothing was changed.`,
          );
          break;
      }
    } catch (e) {
      failed(o, change, e);
    } finally {
      setBusy(false);
    }
  };

  /** Saves `fields` over the version `editor` was read at. */
  const save = async (
    o: OccurrenceWire,
    editor: EventEditorWire,
    fields: EventFieldsWire,
    target: OccurrenceWire,
    change: TimeChange,
    told: boolean,
    undo: boolean,
  ) => {
    if (!writer || !editor.fields) return;
    setAsk(null);
    setBusy(true);
    try {
      const result = await writer.updateEvent(editor.eventId, {
        occurrence: editor.occurrence ?? null,
        revision: editor.revision ?? "",
        base: editor.fields,
        fields,
      });
      deps.reload();
      if (result.outcome === "saved") {
        const at = deps.dataStamp;
        setPreview((p) => (p ? { ...p, saving: true, savedAt: at } : p));
        const was = editor.fields;
        const toldText = told ? " The people invited are told." : "";
        deps.say(
          undo
            ? `${quote(o)} is back on ${whereText(target, hour12)}.${toldText}`
            : `${quote(o)} moved to ${whereText(target, hour12)}.${toldText}`,
          undo
            ? undefined
            : {
                label: "Undo",
                run: () => {
                  void undoTo(o, result.current ?? null, was, target, change);
                },
              },
          undo ? undefined : UNDO_MS,
        );
        // The keyboard move: the focus stays on the event where it is drawn now (L6).
        refocus(o.key);
      } else if (result.outcome === "changed") {
        clear();
        setAsk({
          kind: "conflict",
          occ: o,
          current: result.current ?? null,
          fields,
          target,
          change,
          undo,
          mismatch: otherScope(editor, result.current ?? null),
        });
      } else {
        clear();
        deps.gone(o.eventId);
        deps.notice(
          `${titleOf(o)} Is Already Gone`,
          "It had already been removed on the mail server, so it was not moved.",
        );
      }
    } catch (e) {
      failed(o, null, e, { editor, fields, target, change, told, undo });
    } finally {
      setBusy(false);
    }
  };

  /** Undo: the times as they were, over the version just saved (a meeting asks again). */
  const undoTo = async (
    o: OccurrenceWire,
    current: EventEditorWire | null,
    was: EventFieldsWire,
    moved: OccurrenceWire,
    change: TimeChange,
  ) => {
    if (!current?.fields || !current.editable) {
      deps.notice(
        "The Move Cannot Be Undone Here",
        "WeMailIt cannot read the event as saved. Open it and change its time back in the editor.",
      );
      return;
    }
    // The occurrence back at its old place, as the note says it.
    const back: OccurrenceWire = { ...moved, start: o.start, end: o.end };
    const undoChange = backOf(change);
    if (current.fields.attendees.length > 0 && current.sendsUpdates !== false) {
      setAsk({
        kind: "meeting",
        occ: o,
        editor: current,
        fields: was,
        target: back,
        change: undoChange,
        undo: true,
      });
      return;
    }
    await save(o, current, was, back, undoChange, false, true);
  };

  /** A save that did not happen: the event slides back, the note says why. */
  const failed = (
    o: OccurrenceWire,
    change: TimeChange | null,
    e: unknown,
    again?: {
      editor: EventEditorWire;
      fields: EventFieldsWire;
      target: OccurrenceWire;
      change: TimeChange;
      told: boolean;
      undo: boolean;
    },
  ) => {
    clear();
    if (e instanceof ApiError && e.status === 404) {
      deps.reload();
      deps.notice(
        "This Event Is No Longer Here",
        "It was removed on the mail server, or its calendar was hidden. Nothing was changed.",
      );
      return;
    }
    if (e instanceof ApiError && e.status === 422) {
      deps.notice(`${titleOf(o)} Was Not Moved`, writeErrorText(e));
      return;
    }
    const retry = again
      ? () => {
          void save(
            o,
            again.editor,
            again.fields,
            again.target,
            again.change,
            again.told,
            again.undo,
          );
        }
      : change
        ? () => {
            void commit(o, change);
          }
        : null;
    deps.say(
      `${quote(o)} could not be moved: ${writeErrorText(e)} It is back on ${whereText(o, hour12)}.`,
      retry ? { label: "Try Again", run: retry } : undefined,
    );
  };

  // ------------------------------------------------------------- refusing

  const refuse = (o: OccurrenceWire): boolean => {
    const why = moveRefusal(o, online);
    if (!why) return false;
    deps.say(
      why.text,
      why.copy && writer?.transferEvent
        ? {
            label: "Copy To My Calendar",
            run: () => {
              void pick(o, "copy");
            },
          }
        : undefined,
    );
    return true;
  };

  // ------------------------------------------------------------- the pointer

  const endTrack = () => {
    const t = track.current;
    if (t && t.timer !== null) window.clearTimeout(t.timer);
    t?.off?.();
    track.current = null;
  };

  /** The pointer moved while the event is lifted: drawn where it would land. */
  const moveTo = (t: Track, e: MouseEvent | PointerEvent<HTMLElement>) => {
    const spot = locate(e.clientX, e.clientY);
    t.target = spot;
    t.copy = e.ctrlKey || e.metaKey;
    setPreview({
      occ: t.occ,
      change: changeTo(t, spot, e.altKey),
      via: "pointer",
      resize: t.resize,
      saving: false,
    });
  };

  /** Let go: saved where it landed (or moved to the calendar it was dropped on). */
  const drop = (t: Track, e: MouseEvent | PointerEvent<HTMLElement>) => {
    endTrack();
    // The click that follows is not an open.
    dragged.current = true;
    const spot = locate(e.clientX, e.clientY);
    if (!spot) {
      // Let go outside the days and the calendars: nothing moves (review L2).
      clear();
      setAnnounce(`${quote(t.occ)} was let go outside the calendar, so it did not move.`);
      return;
    }
    if (spot.cal !== undefined) {
      clear();
      if (!t.resize) dropOnCalendar(t.occ, spot.cal, e.ctrlKey || e.metaKey || t.copy);
      return;
    }
    void commit(t.occ, changeTo(t, spot, e.altKey));
  };

  /**
   * The event lifts (or says why not). From then on the whole page follows the pointer:
   * the event is drawn again in another day's column as it moves, so its element changes.
   */
  const lift = (t: Track, el: HTMLElement): boolean => {
    if (busy) return false;
    if (refuse(t.occ)) {
      t.refused = true;
      return false;
    }
    t.lifted = true;
    keysMove.current = false;
    try {
      el.setPointerCapture(t.pointerId);
    } catch {
      // A pointer already gone (or no capture here): the page's listeners follow it.
    }
    const mine = (e: Event) => (e as globalThis.PointerEvent).pointerId === t.pointerId;
    const onMove = (e: Event) => {
      if (track.current !== t || !mine(e)) return;
      e.preventDefault();
      e.stopPropagation();
      moveTo(t, e as MouseEvent);
    };
    const onUp = (e: Event) => {
      if (track.current !== t || !mine(e)) return;
      e.stopPropagation();
      drop(t, e as MouseEvent);
    };
    const onCancel = () => {
      if (track.current !== t) return;
      endTrack();
      clear();
    };
    document.addEventListener("pointermove", onMove, true);
    document.addEventListener("pointerup", onUp, true);
    document.addEventListener("pointercancel", onCancel, true);
    // The press's own listeners (a let-go anywhere) go too (review L1).
    const before = t.off;
    t.off = () => {
      before?.();
      document.removeEventListener("pointermove", onMove, true);
      document.removeEventListener("pointerup", onUp, true);
      document.removeEventListener("pointercancel", onCancel, true);
    };
    setPreview({ occ: t.occ, change: NO_CHANGE, via: "pointer", resize: t.resize, saving: false });
    return true;
  };

  /** Props for an event's element (and its resize grip, `resize`). */
  const pointerProps = (o: OccurrenceWire, resize = false) => ({
    onPointerDown: (e: PointerEvent<HTMLElement>) => {
      if (resize) e.stopPropagation();
      if (!writer || (e.pointerType === "mouse" && e.button !== 0)) return;
      if (preview && preview.savedAt === undefined) return;
      // A press never let go here (the pointer left first): it never blocks the next.
      if (track.current?.lifted) return;
      if (track.current) endTrack();
      const t: Track = {
        occ: o,
        resize,
        pointerId: e.pointerId,
        touch: e.pointerType === "touch",
        x: e.clientX,
        y: e.clientY,
        from: locate(e.clientX, e.clientY),
        lifted: false,
        refused: false,
        timer: null,
        target: null,
        copy: false,
      };
      track.current = t;
      dragged.current = false;
      // Let go (or cancelled) anywhere before it lifted: the press ends (review L1). After
      // the element's own handler, which says why a refused press did not move.
      const loose = (ev: Event) => {
        if ((ev as globalThis.PointerEvent).pointerId !== t.pointerId) return;
        window.setTimeout(() => {
          if (track.current === t && !t.lifted) endTrack();
        }, 0);
      };
      document.addEventListener("pointerup", loose, true);
      document.addEventListener("pointercancel", loose, true);
      t.off = () => {
        document.removeEventListener("pointerup", loose, true);
        document.removeEventListener("pointercancel", loose, true);
      };
      if (t.touch) {
        // Touch: a press and hold lifts it (a swipe or a scroll does not).
        const el = e.currentTarget;
        t.timer = window.setTimeout(() => {
          t.timer = null;
          if (track.current === t && lift(t, el) && typeof navigator.vibrate === "function")
            navigator.vibrate(10);
        }, HOLD_MS);
      }
    },
    onPointerMove: (e: PointerEvent<HTMLElement>) => {
      if (resize) e.stopPropagation();
      const t = track.current;
      // Lifted: the page's listeners have it.
      if (!t || t.lifted || t.pointerId !== e.pointerId) return;
      const far = Math.hypot(e.clientX - t.x, e.clientY - t.y) > DRAG_THRESHOLD_PX;
      if (!far || t.refused) return;
      if (t.touch) {
        // Moved before the hold: a scroll or a swipe, not a drag.
        endTrack();
        return;
      }
      if (!lift(t, e.currentTarget)) return;
      e.preventDefault();
      moveTo(t, e);
    },
    onPointerUp: (e: PointerEvent<HTMLElement>) => {
      if (resize) e.stopPropagation();
      const t = track.current;
      if (!t || t.pointerId !== e.pointerId) return;
      if (t.lifted) {
        drop(t, e);
        e.stopPropagation();
        return;
      }
      endTrack();
      if (!t.refused) return;
      // Refused (it said why): the click that follows is not an open.
      dragged.current = true;
      e.stopPropagation();
    },
    onPointerCancel: () => {
      if (track.current?.lifted) clear();
      endTrack();
    },
  });

  // The window closes mid-drag: the page's listeners go with it.
  useEffect(
    () => () => {
      track.current?.off?.();
    },
    [],
  );

  /** A click right after a drag is not an open. */
  const consumeClick = (): boolean => {
    if (!dragged.current) return false;
    dragged.current = false;
    return true;
  };

  // A touch drag: once the event is lifted, the finger moves it, not the page.
  const lifted = preview?.via === "pointer" && !preview.saving;
  useEffect(() => {
    if (!lifted) return;
    const stop = (e: TouchEvent) => {
      if (track.current?.lifted) e.preventDefault();
    };
    // Escape while dragging: the event goes back, nothing is saved.
    const escape = (e: globalThis.KeyboardEvent) => {
      if (e.key !== "Escape" || !track.current?.lifted) return;
      e.preventDefault();
      e.stopPropagation();
      endTrack();
      dragged.current = true;
      setPreview(null);
    };
    document.addEventListener("touchmove", stop, { passive: false });
    document.addEventListener("keydown", escape, true);
    return () => {
      document.removeEventListener("touchmove", stop);
      document.removeEventListener("keydown", escape, true);
    };
  }, [lifted]);

  // Saved: drawn at the new place until the days are read again (or a little while).
  const savedAt = preview?.savedAt;
  useEffect(() => {
    if (savedAt === undefined) return;
    const t = window.setTimeout(() => {
      setPreview((p) => (p?.savedAt === savedAt ? null : p));
    }, 5000);
    return () => {
      window.clearTimeout(t);
    };
  }, [savedAt]);

  // ------------------------------------------------------------- the keyboard

  const keysText = (o: OccurrenceWire, at: OccurrenceWire) =>
    `Moving ${quote(o)}: ${whereText(at, hour12)}. Arrows move it, Shift with Up or Down changes its length, Enter saves, Escape cancels.`;

  /** M (or Move To Another Time): the event moves with the keys until Enter or Escape. */
  const startKeys = (o: OccurrenceWire): boolean => {
    if (!writer || busy || (preview && preview.savedAt === undefined)) return false;
    if (refuse(o)) return false;
    keysMove.current = true;
    setPreview({ occ: o, change: NO_CHANGE, via: "keys", saving: false });
    setAnnounce(keysText(o, o));
    return true;
  };

  /** A key while an event moves with the keys: true when it was one of the move's. */
  const keyDown = (e: KeyboardEvent, o: OccurrenceWire): boolean => {
    if (preview?.via !== "keys" || preview.occ.key !== o.key) return false;
    // Saving: the keys wait (Enter twice saves once).
    if (preview.saving) return preview.savedAt === undefined;
    if (e.key === "Escape") {
      keysMove.current = false;
      clear();
      setAnnounce(`The move of ${quote(o)} was cancelled.`);
      return true;
    }
    if (e.key === "Enter" || e.key === " ") {
      void commit(preview.occ, preview.change);
      return true;
    }
    const next = keyChange(preview.change, preview.occ, e.key, e.shiftKey, e.altKey);
    if (!next) return e.key.startsWith("Arrow");
    const at = movedOccurrence(preview.occ, next);
    // Past the days shown: the view follows the event (review M6); without a way to
    // follow, the arrows stop at the days shown.
    const day = new Date(at.start * 1000);
    if (deps.shows && !deps.shows(day)) {
      if (!deps.follow) return true;
      deps.follow(day);
    }
    setPreview({ ...preview, change: next });
    setAnnounce(keysText(preview.occ, at));
    return true;
  };

  // Keyboard moves: the moving event keeps the focus wherever it is drawn now (the days
  // shown may be read again after the view followed it).
  const movingKey = preview?.via === "keys" ? preview.occ.key : null;
  const movingChange = preview?.change;
  const dataStamp = deps.dataStamp;
  useEffect(() => {
    if (!movingKey) return;
    const el = byKey(movingKey);
    if (el && document.activeElement !== el) el.focus();
  }, [movingKey, movingChange, dataStamp]);

  // A keyboard move always has a way out (review M6): Escape from anywhere, and the focus
  // or a click going elsewhere cancels it, said aloud. Not while a question is open (its
  // dialog has the focus) or while it saves.
  const keysOpen = preview?.via === "keys" && !preview.saving && !ask;
  const movingName = preview ? quote(preview.occ) : "";
  useEffect(() => {
    if (!keysOpen || !movingKey) return;
    const mine = (n: EventTarget | null) =>
      n instanceof Element && n.closest<HTMLElement>("[data-key]")?.dataset.key === movingKey;
    const cancel = (why: string) => {
      keysMove.current = false;
      setPreview((p) => (p?.via === "keys" && !p.saving ? null : p));
      setAnnounce(why);
    };
    const escape = (e: globalThis.KeyboardEvent) => {
      // On the event itself its own handler has the key.
      if (e.key !== "Escape" || mine(e.target)) return;
      e.preventDefault();
      e.stopPropagation();
      cancel(`The move of ${movingName} was cancelled.`);
    };
    const away = (e: Event) => {
      if (mine(e.target)) return;
      cancel(`The move of ${movingName} was cancelled: the focus left the event.`);
    };
    document.addEventListener("keydown", escape, true);
    document.addEventListener("focusin", away, true);
    document.addEventListener("pointerdown", away, true);
    return () => {
      document.removeEventListener("keydown", escape, true);
      document.removeEventListener("focusin", away, true);
      document.removeEventListener("pointerdown", away, true);
    };
  }, [keysOpen, movingKey, movingName]);

  // Saved with the keys: the focus goes back to the event once the days are read again
  // (review L6).
  useEffect(() => {
    const key = focusAfter.current;
    if (!key) return;
    const el = byKey(key);
    if (!el) return;
    focusAfter.current = null;
    if (document.activeElement !== el) el.focus();
  }, [dataStamp]);

  // ------------------------------------------------------------- another calendar

  /** Opens the calendar picker for `o` (the event's version and people read first). */
  const pick = async (o: OccurrenceWire, mode: "move" | "copy") => {
    if (!writer?.transferEvent || busy) return;
    if (!online) {
      deps.say(OFFLINE_TEXT);
      return;
    }
    setBusy(true);
    try {
      const editor = await writer.eventEditor(o.eventId);
      const people =
        invited(o) ||
        (editor.fields?.attendees.length ?? 0) > 0 ||
        editor.notEditable === "meeting";
      setAsk({
        kind: "pick",
        occ: o,
        mode,
        own: o.readOnly || invited(o) || editor.notEditable === "meeting",
        people,
        revision: editor.revision ?? null,
        repeats: repeating(o),
      });
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) deps.reload();
      deps.notice("The Event Cannot Be Opened", writeErrorText(e));
    } finally {
      setBusy(false);
    }
  };

  /** Dropped on a calendar of the list: moved there (Ctrl: copied). */
  const dropOnCalendar = (o: OccurrenceWire, calendarId: string, copy: boolean) => {
    const w = writer;
    if (!w?.transferEvent) return;
    const to = calOf(calendarId);
    if (!to || to.id === o.calendarId) return;
    if (to.readOnly) {
      deps.say(`${clean(to.name) || "That calendar"} is read only, so nothing can be added to it.`);
      return;
    }
    if (!copy && refuse(o)) return;
    void (async () => {
      setBusy(true);
      let next: (() => Promise<void>) | null = null;
      try {
        const editor = await w.eventEditor(o.eventId);
        const people = editor.fields?.attendees.length ?? 0;
        const meeting = people > 0 || invited(o) || editor.notEditable === "meeting";
        if (!copy && meeting && to.accountId !== o.accountId) {
          setAsk({ kind: "cross", occ: o, calendarId, people: Math.max(people, 1) });
          return;
        }
        next = () => transfer(o, calendarId, copy ? "copy" : "move", editor.revision ?? null);
      } catch (e) {
        if (e instanceof ApiError && e.status === 404) deps.reload();
        deps.notice("The Event Cannot Be Opened", writeErrorText(e));
      } finally {
        setBusy(false);
      }
      if (next) await next();
    })();
  };

  /** Moves or copies `o` to `calendarId` and says how it ended. */
  const transfer = async (
    o: OccurrenceWire,
    calendarId: string,
    mode: "move" | "copy",
    revision: string | null,
  ) => {
    if (!writer?.transferEvent) return;
    const from = calOf(o.calendarId);
    const to = calOf(calendarId);
    const toName = clean(to?.name) || "the other calendar";
    const fromName = clean(from?.name) || "its calendar";
    // A whole event moves: a repeating one with every day of its series (review L7).
    const name = repeating(o) ? `${quote(o)} and all its days` : quote(o);
    setAsk(null);
    setBusy(true);
    try {
      const result = await writer.transferEvent(o.eventId, {
        calendarId,
        mode,
        ...(mode === "move" ? { revision: revision ?? "" } : {}),
      });
      deps.reload();
      switch (result.outcome) {
        case "moved": {
          deps.gone(o.eventId);
          const movedId = result.eventId;
          deps.say(
            `${name} moved to ${toName}.`,
            movedId
              ? {
                  label: "Undo",
                  run: () => {
                    void moveBack(o, movedId, o.calendarId);
                  },
                }
              : undefined,
            UNDO_MS,
          );
          break;
        }
        case "copied":
          deps.say(
            `${name} copied to ${toName}${result.withoutPeople ? " as your own event, without the people invited" : ""}.`,
          );
          break;
        case "half_done":
          if (result.transfer) setAsk({ kind: "half", transfer: result.transfer });
          else
            deps.notice(
              "The Move Is Not Finished",
              `WeMailIt cannot tell yet where ${name} is. The next sync shows which calendar it is in.`,
            );
          break;
        case "changed":
          deps.notice(
            `${titleOf(o)} Was Changed Elsewhere`,
            `It was changed on the mail server after it was read, so it was not moved to ${toName}. Look at it again, then move it if you still want to.`,
          );
          break;
        case "gone":
          deps.gone(o.eventId);
          deps.notice(
            `${titleOf(o)} Is Already Gone`,
            "It had already been removed on the mail server, so it was not moved.",
          );
          break;
        case "copy_not_kept":
          deps.notice(
            "Nothing Was Moved",
            `WeMailIt could not keep a copy of ${name} under Recently Deleted (it is full), so the event stays in ${fromName}.`,
          );
          break;
      }
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) deps.reload();
      // A refusal (4xx) changed nothing; a failure without an answer is not known (M1).
      const refused =
        e instanceof ApiError && e.status >= 400 && e.status < 500 && e.status !== 408;
      deps.notice(
        !refused
          ? "The Mail Server Did Not Answer"
          : mode === "copy"
            ? `${titleOf(o)} Was Not Copied`
            : `${titleOf(o)} Was Not Moved`,
        `${writeErrorText(e)}${
          !refused
            ? " WeMailIt cannot tell whether anything changed; the next sync shows where the event is."
            : e.status === 422
              ? ""
              : ` It is still in ${fromName}.`
        }`,
      );
    } finally {
      setBusy(false);
    }
  };

  /** Undo of a move to another calendar: the event (by its new id) back to `calendarId`. */
  const moveBack = async (o: OccurrenceWire, eventId: string, calendarId: string) => {
    if (!writer?.transferEvent) return;
    let editor: EventEditorWire;
    try {
      editor = await writer.eventEditor(eventId);
    } catch (e) {
      deps.notice("The Move Cannot Be Undone Here", writeErrorText(e));
      return;
    }
    await transfer(
      { ...o, eventId, calendarId: editor.calendarId, accountId: editor.accountId },
      calendarId,
      "move",
      editor.revision ?? null,
    );
  };

  /**
   * The person's choice for a half done move (review M5): Check Again reads both calendars,
   * Remove The Original removes it only when the server offers it (the copy compared, the
   * original unchanged), Keep Both closes it as it is. The server decides; this says what
   * it found.
   */
  const resolve = async (t: OpenTransferWire, choice: TransferChoice) => {
    const w = writer;
    if (!w?.resolveTransfer) return;
    const name = `“${clean(t.summary) || "The event"}”`;
    const toName = clean(calOf(t.toCalendarId)?.name) || "the other calendar";
    setBusy(true);
    try {
      const done = await w.resolveTransfer(t.id, choice);
      deps.reload();
      const split = typeof t.splitAt === "number";
      if (done.outcome === "moved") {
        setAsk(null);
        deps.say(
          split
            ? `${name} is split now: the original series ends before the new one starts.`
            : `${name} is in ${toName} now; the move is finished.`,
        );
      } else if (done.outcome === "closed") {
        setAsk(null);
        deps.say(
          choice === "keep_both"
            ? split
              ? `${name} is left as it is. Change or delete the days you do not want twice.`
              : `${name} is left as it is. Delete the copy you do not want.`
            : split
              ? `${name} was not split; the series is as it was.`
              : `${name} did not move; it is still in its old calendar.`,
        );
      } else if (done.transfer) {
        setAsk({ kind: "half", transfer: done.transfer });
        if (choice === "remove_original")
          deps.say(
            split
              ? `The original series of ${name} was not shortened. The dialog says what is known now.`
              : `The original of ${name} was not removed. The dialog says what is known now.`,
          );
      }
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) {
        setAsk(null);
        deps.reload();
      }
      deps.notice("The Move Is Still Open", writeErrorText(e));
    } finally {
      setBusy(false);
    }
  };

  // Moves left half done, or stopped between their steps (the program closed), are shown
  // again when the window opens (review M8): the first one, with the same choices.
  const lookedForOpen = useRef(false);
  const openTransfers = writer?.openTransfers;
  useEffect(() => {
    if (lookedForOpen.current || !openTransfers || !online) return;
    lookedForOpen.current = true;
    void openTransfers()
      .then((open) => {
        const first = open[0];
        if (first) setAsk((a) => a ?? { kind: "half", transfer: first });
      })
      .catch(() => {
        // Not read now: asked again the next time the window opens.
        lookedForOpen.current = false;
      });
  }, [openTransfers, online]);

  // ------------------------------------------------------------- the questions' answers

  const answers = {
    cancel: () => {
      setAsk(null);
      clear();
    },
    /** Only This One / This One And All After It / All Events In The Series. */
    series: (which: "one" | "after" | "series") => {
      if (ask?.kind !== "series") return;
      if (which === "after" && ask.after && ask.series && ask.day)
        void splitFrom(ask.occ, ask.change, ask.series, ask.day);
      else void proceed(ask.occ, ask.change, which === "series", null);
    },
    /** Edit The Event First: the editor with the new time, nothing saved yet. */
    editFirst: () => {
      if (ask?.kind !== "meeting") return;
      setAsk(null);
      clear();
      deps.openEditor(ask.editor, ask.fields);
    },
    /** Move And Send. */
    send: () => {
      if (ask?.kind !== "meeting") return;
      void save(ask.occ, ask.editor, ask.fields, ask.target, ask.change, true, ask.undo);
    },
    /**
     * Changed elsewhere: Move It Anyway. The same change is made again over the version
     * there now (review M7): only its times move; its repeat rule, people and the rest stay
     * as they are there now (a repeat that follows the start's day follows it).
     */
    anyway: () => {
      if (ask?.kind !== "conflict" || ask.mismatch || !ask.current?.fields) return;
      const current = ask.current;
      const base = current.fields;
      if (!base) return;
      const fields = retimedFields(base, ask.change);
      if (!fields) {
        setAsk(null);
        deps.notice(
          "This Time Does Not Work",
          "The new time does not fit the version on the mail server now (it would end before it starts, or the clocks skip it). Nothing was changed.",
        );
        return;
      }
      if (base.attendees.length > 0 && current.sendsUpdates !== false)
        setAsk({
          kind: "meeting",
          occ: ask.occ,
          editor: current,
          fields,
          target: ask.target,
          change: ask.change,
          undo: ask.undo,
        });
      else void save(ask.occ, current, fields, ask.target, ask.change, false, ask.undo);
    },
    /** The calendar chosen in the picker. */
    chosen: (calendarId: string, mode: "move" | "copy") => {
      if (ask?.kind === "pick") void transfer(ask.occ, calendarId, mode, ask.revision);
    },
    /** Copy Without People (a meeting to another account). */
    copyWithoutPeople: () => {
      if (ask?.kind === "cross") void transfer(ask.occ, ask.calendarId, "copy", null);
    },
    /** Half done: Remove The Original (offered only when the server says it is safe). */
    removeOriginal: () => {
      if (ask?.kind === "half" && ask.transfer.canRemove)
        void resolve(ask.transfer, "remove_original");
    },
    /** Half done: Check Again (both calendars read again). */
    checkAgain: () => {
      if (ask?.kind === "half") void resolve(ask.transfer, "check");
    },
    /** Half done: Keep Both (or Close): the move is forgotten as it is. */
    keepBoth: () => {
      if (ask?.kind === "half") void resolve(ask.transfer, "keep_both");
    },
    close: () => {
      setAsk(null);
    },
  };

  // ------------------------------------------------------------- drawing

  /** The occurrences as drawn now: the moving one at its new place, its ghost at the old. */
  const drawn = (occs: readonly OccurrenceWire[]): readonly OccurrenceWire[] => {
    if (!preview) return occs;
    const at = occs.findIndex((x) => x.key === preview.occ.key);
    // A keyboard move the view followed to other days: drawn there, among them.
    if (at < 0)
      return preview.via === "keys" && preview.savedAt === undefined
        ? [...occs, movedOccurrence(preview.occ, preview.change)]
        : occs;
    const out = [...occs];
    out[at] = movedOccurrence(preview.occ, preview.change);
    if (!isNoChange(preview.change) && preview.savedAt === undefined)
      out.push({ ...preview.occ, key: `${preview.occ.key}${GHOST}` });
    return out;
  };
  const marks: GridMarks = preview
    ? {
        moving: preview.occ.key,
        saving: preview.saving && preview.savedAt === undefined,
        tip: preview.saving
          ? null
          : tipText(
              movedOccurrence(preview.occ, preview.change),
              hour12,
              // The grip, or Shift with Up or Down: the end and the length.
              preview.resize === true ||
                (preview.change.length !== 0 &&
                  preview.change.days === 0 &&
                  preview.change.minutes === 0),
            ),
      }
    : { moving: null, saving: false, tip: null };

  return {
    preview,
    busy,
    ask,
    announce,
    answers,
    hour12,
    calendars,
    drawn,
    marks,
    pointerProps,
    consumeClick,
    startKeys,
    keyDown,
    pick,
    dropOnCalendar,
    canTransfer: !!writer?.transferEvent,
    /** A split from the editor that is not finished: its Half Done. */
    showHalf: (transfer: OpenTransferWire) => {
      setAsk({ kind: "half", transfer });
    },
  };
}

/** The controller as `useEventMoves` returns it. */
export type EventMoves = ReturnType<typeof useEventMoves>;

/** A ghost: the event at its old place while it moves. */
export const isGhost = (o: OccurrenceWire): boolean => o.key.endsWith(GHOST);
