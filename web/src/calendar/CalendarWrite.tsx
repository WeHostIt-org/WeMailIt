// Calendar round two (design/mockups/calendar.html, views 2 to 4): the event editor (a
// large dialog; a full-screen sheet on a phone), the question about one occurrence or the
// series, delete with confirmation, "Changed Elsewhere" and Recently Deleted. Every text
// from the mail server is shown as text.

import {
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type ReactNode,
  type SubmitEvent,
} from "react";

import {
  FieldsError,
  type DeletedEventWire,
  type EventEditorWire,
  type EventFieldsWire,
  type EventLockedField,
  type EventRepeatWire,
  type EventRestoreWire,
  type EventSaveWire,
  type MyAnswer,
  type OpenTransferWire,
} from "../api/types.ts";
import { DiscardDialog } from "../contacts/ContactDialogs.tsx";
import { trapTab } from "../ui/focusTrap.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { AttendeeBox } from "./AttendeeBox.tsx";
import type { CalendarWriter } from "./calendarClient.ts";
import { clean, colorClass, plural } from "./calendarModel.ts";
import {
  conflictRows,
  customText,
  dateWords,
  editProblems,
  instantOf,
  isAttendeeAddress,
  knownZone,
  MAX_ATTENDEES,
  moveStart,
  presetOf,
  presetRepeat,
  reminderChoices,
  repeatFollowingStart,
  repeatPresets,
  sameFields,
  updatesSent,
  wallText,
  withAllDay,
  withoutControls,
  type RepeatPreset,
} from "./eventEdit.ts";
import { SchedulingAssistant } from "./SchedulingAssistant.tsx";
import { writeErrorText, zoneNames } from "./writeHelpers.ts";

/** A calendar the editor can save a new event in. */
export interface WritableCalendar {
  id: string;
  name: string;
  email: string;
  colorIndex: number | null;
}

const DAY_CODES = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"] as const;
const DAY_SHORT: Record<string, string> = {
  MO: "Mon",
  TU: "Tue",
  WE: "Wed",
  TH: "Thu",
  FR: "Fri",
  SA: "Sat",
  SU: "Sun",
};
const DAY_LONG: Record<string, string> = {
  MO: "Monday",
  TU: "Tuesday",
  WE: "Wednesday",
  TH: "Thursday",
  FR: "Friday",
  SA: "Saturday",
  SU: "Sunday",
};

// --------------------------------------------------------------------------- editor

export interface EventEditorProps {
  writer: CalendarWriter;
  /** The writable calendars (new events). */
  calendars: WritableCalendar[];
  /** The event as read for editing; null: a new event. */
  editor: EventEditorWire | null;
  /** A new event: its first fields and calendar (an event read: its fields as changed). */
  initial?: EventFieldsWire;
  initialCalendarId?: string;
  /** The viewer's zone (new events and "Change Time Zone"). */
  zone: string;
  phone: boolean;
  online: boolean;
  /** The draft differs from what was opened (`name`: its title), or not (null). */
  onDraft: (name: string | null) => void;
  onClose: () => void;
  onSaved: (result: EventSaveWire, fields: EventFieldsWire) => void;
  /**
   * This One And All After It: `editor` is the series, `initial` the series from this day
   * (`occurrence`); Save splits the series there (the new series first, then the original
   * ends before the day).
   */
  split?: { occurrence: number };
  /** A split that is not finished: its Half Done (the editor closes). */
  onSplitHalf?: (transfer: OpenTransferWire) => void;
}

type Problems = Record<string, string>;

function problemsOf(list: { field: string; message: string }[]): Problems {
  const out: Problems = {};
  for (const p of list) {
    const key = p.field;
    out[key] ??= p.message;
  }
  return out;
}

/** The event editor (view 2). */
export function EventEditor({
  writer,
  calendars,
  editor: opened,
  initial,
  initialCalendarId,
  zone,
  phone,
  online,
  onDraft,
  onClose,
  onSaved,
  split,
  onSplitHalf,
}: EventEditorProps) {
  const id = useId();
  const f = (s: string) => `${id}-${s}`;
  // The version the change is made on (changes after "Changed Elsewhere").
  const [stored, setStored] = useState<EventEditorWire | null>(opened);
  // `initial` with an event read: the fields shown start changed (a move's new time,
  // "Edit The Event First"); the change is still made over the version read.
  const start = initial ?? opened?.fields;
  const [fields, setFields] = useState<EventFieldsWire | null>(start ?? null);
  const [calendarId, setCalendarId] = useState(
    opened?.calendarId ?? initialCalendarId ?? calendars[0]?.id ?? "",
  );
  const [problems, setProblems] = useState<Problems>({});
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [conflict, setConflict] = useState<{ current: EventEditorWire | null } | null>(null);
  const [gone, setGone] = useState(false);
  const [asking, setAsking] = useState(false);
  // calendar-next.html, view 4: Details or the Scheduling Assistant (when the client has it).
  const [view, setView] = useState<"details" | "assistant">("details");
  // Problems found on Save show on Details, with the focus on the first one.
  const formRef = useRef<HTMLFormElement>(null);
  const showProblems = useRef(false);
  useEffect(() => {
    if (!showProblems.current) return;
    showProblems.current = false;
    formRef.current?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus();
  }, [problems]);
  const [zonesOpen, setZonesOpen] = useState(
    () => !!start && !start.allDay && (start.startZone ?? zone) !== (start.endZone ?? zone),
  );
  const titleRef = useRef<HTMLInputElement>(null);
  // The phone's sheet is no Modal: its heading takes the focus when it opens, Tab stays
  // inside it, and the focus goes back where it was when it closes.
  const sheetHeading = useRef<HTMLHeadingElement>(null);
  const sheet = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!sheetHeading.current) return;
    const before = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    sheetHeading.current.focus();
    return () => {
      if (before?.isConnected) before.focus();
    };
  }, []);

  // This One And All After It: what was opened is the series from this day.
  const base = split ? (start ?? null) : (stored?.fields ?? start ?? null);
  const dirty = fields !== null && base !== null && !sameFields(fields, base);
  const isNew = opened === null;
  const name = fields ? clean(fields.summary) : "";
  // The draft is reported up (Discard Your Changes? when leaving the window).
  const draftName = dirty ? name : null;
  useEffect(() => {
    onDraft(draftName);
  }, [draftName, onDraft]);
  useEffect(
    () => () => {
      onDraft(null);
    },
    [onDraft],
  );

  const locked = new Set<EventLockedField>(stored?.locked ?? []);
  const isLocked = (k: EventLockedField) => locked.has(k);

  if (!fields)
    return (
      <Modal titleId={f("t")} onClose={onClose}>
        <h2 className="dlg-title" id={f("t")} tabIndex={-1}>
          This Event Cannot Be Changed Here
        </h2>
        <p className="dlg-text">{stored?.reason ?? "WeMailIt cannot read this event safely."}</p>
        <div className="acts">
          <button type="button" className="btn btn-primary" onClick={onClose}>
            Close
          </button>
        </div>
      </Modal>
    );

  const set = (change: Partial<EventFieldsWire>) => {
    setFields((x) => (x ? { ...x, ...change } : x));
    setProblems({});
    setError(null);
  };

  // A changed day without its series here (an invitation to one day of someone else's
  // series) is changed as an event of its own: there are no other days to speak of.
  const lone =
    stored?.scope === "occurrence" && stored.occurrence === null && !stored.seriesEventId;
  const scope = lone ? "single" : (stored?.scope ?? "single");
  const presets = repeatPresets(fields.startDate);
  const preset: RepeatPreset = presetOf(fields.repeat, fields.startDate);
  const rule = fields.repeat;

  const setPreset = (p: RepeatPreset) => {
    if (p === "kept") {
      set({ repeat: base?.repeat.kind === "kept" ? base.repeat : { kind: "kept" } });
      return;
    }
    set({ repeat: presetRepeat(p, fields.startDate) });
  };
  const setRule = (change: Partial<EventRepeatWire>) => {
    set({
      repeat: { ...presetRepeat("custom", fields.startDate), ...rule, kind: "rule", ...change },
    });
  };

  const tryClose = () => {
    if (busy) return;
    if (draftName !== null) setAsking(true);
    else onClose();
  };

  const save = async (over: EventEditorWire | null = null) => {
    // Only what changed is checked, as the server does (an event made elsewhere with no
    // length can still get a new title or reminder).
    const list = editProblems(
      fields,
      isNew ? null : split ? base : ((over ?? stored)?.fields ?? null),
    );
    if (!isNew && !calendarId)
      list.push({ field: "calendar", code: "required", message: "Choose a calendar." });
    if (isNew && !calendars.some((c) => c.id === calendarId))
      list.push({ field: "calendar", code: "required", message: "Choose a calendar." });
    if (list.length > 0) {
      showProblems.current = true;
      setView("details");
      setProblems(problemsOf(list));
      return;
    }
    const on = over ?? stored;
    setBusy(true);
    setError(null);
    try {
      if (split && on?.fields && writer.splitSeries) {
        const done = await writer.splitSeries(on.eventId, {
          occurrence: split.occurrence,
          revision: on.revision ?? "",
          base: on.fields,
          fields,
        });
        if (done.outcome === "split") {
          onDraft(null);
          onSaved({ outcome: "saved", eventId: done.eventId ?? null, kept: true }, fields);
        } else if (done.outcome === "half_done" && done.transfer) {
          onDraft(null);
          onSplitHalf?.(done.transfer);
        } else if (done.outcome === "changed") setConflict({ current: done.current ?? null });
        else if (done.outcome === "copy_not_kept")
          setError(
            "WeMailIt could not keep a copy of the series under Recently Deleted (it is full), so it was not split. Nothing was changed.",
          );
        else setGone(true);
        return;
      }
      const result =
        isNew || !on
          ? await writer.createEvent(calendarId, fields)
          : await writer.updateEvent(on.eventId, {
              occurrence: on.occurrence ?? null,
              revision: on.revision ?? "",
              base: on.fields ?? fields,
              fields,
            });
      if (result.outcome === "saved") {
        onDraft(null);
        onSaved(result, fields);
        return;
      }
      if (result.outcome === "changed") {
        setConflict({ current: result.current ?? null });
        return;
      }
      setGone(true);
    } catch (e) {
      if (e instanceof FieldsError) {
        showProblems.current = true;
        setView("details");
        setProblems(problemsOf(e.fields));
      } else setError(writeErrorText(e));
    } finally {
      setBusy(false);
    }
  };

  const onSubmit = (e: SubmitEvent) => {
    e.preventDefault();
    void save();
  };

  // Round three: a meeting (attendees) is sent out by the calendar server when saved.
  const attendees = fields.attendees;
  const badAttendee = attendees.find((a) => !isAttendeeAddress(a));
  const wasMeeting = !isNew && (base?.attendees ?? []).length > 0;
  // An existing meeting sends updates only for a change the attendees see (title, place,
  // times, repeat, who is invited), and only when the editor does not say otherwise
  // (`sendsUpdates`, read defensively: older servers leave it out).
  const serverSends: unknown = (stored as { sendsUpdates?: unknown } | null)?.sendsUpdates;
  const sendsUpdates =
    wasMeeting &&
    base !== null &&
    updatesSent(base, fields, typeof serverSends === "boolean" ? serverSends : null);
  const removedAll = wasMeeting && attendees.length === 0;
  const saveLabel =
    attendees.length === 0 && !removedAll
      ? "Save"
      : wasMeeting
        ? sendsUpdates
          ? "Save And Send Updates"
          : "Save"
        : "Save And Send Invitations";
  const people = plural(attendees.length, "person", "people");
  const sendHelp = removedAll
    ? sendsUpdates
      ? "Your calendar server tells the people you removed that they are no longer invited when you save (the calendar server does this, not WeMailIt)."
      : null
    : attendees.length === 0
      ? null
      : !wasMeeting
        ? `Your calendar server sends the invitations to ${people} when you save (the calendar server does this, not WeMailIt).`
        : sendsUpdates
          ? `Your calendar server sends the updates to ${people} when you save (the calendar server does this, not WeMailIt).`
          : `Nothing is sent to the ${people} invited for this change: only a change of title, place, time, repeat or attendees sends them an update.`;
  const attendeeProblem =
    problems.attendees ??
    (badAttendee !== undefined
      ? `Correct or remove ${badAttendee}: it is not an email address.`
      : undefined);
  const saveOff = busy || !online || gone || badAttendee !== undefined;
  const saveWhy = !online ? "Needs A Connection" : undefined;
  const problem = (key: string) =>
    problems[key] ? (
      <p className="error" id={f(`${key}-e`)}>
        {problems[key]}
      </p>
    ) : null;
  const described = (...keys: string[]) => {
    const ids = keys.filter((k) => problems[k]).map((k) => f(`${k}-e`));
    return ids.length > 0 ? ids.join(" ") : undefined;
  };
  const lockedHelp = (k: EventLockedField) =>
    isLocked(k) ? (
      <p className="help">WeMailIt cannot change this field of this event here.</p>
    ) : null;
  const zones = zoneNames();
  const zoneOf = (z: string | null) => z ?? zone;
  const timeLocked = isLocked("start") || isLocked("end");

  const title = isNew
    ? "New Event"
    : split
      ? "Edit This One And All After It"
      : scope === "occurrence"
        ? "Edit This Event Only"
        : "Edit Event";
  const calendar = calendars.find((c) => c.id === calendarId);
  // The Scheduling Assistant (calendar-next.html, view 4): a timed event whose times exist,
  // in a calendar of the person's (its account asks its own mail server).
  const meetingZone = fields.startZone ?? zone;
  const meetingStart = fields.allDay
    ? null
    : instantOf(fields.startDate, fields.startTime, meetingZone);
  const meetingEnd = fields.allDay
    ? null
    : instantOf(fields.endDate, fields.endTime, fields.endZone ?? meetingZone);
  const assistant =
    writer.freeBusy && calendarId !== "" && meetingStart !== null && meetingEnd !== null
      ? { ask: writer.freeBusy, start: meetingStart, end: Math.max(meetingStart, meetingEnd) }
      : null;
  const showAssistant = view === "assistant" && assistant !== null;
  // The event's own time as read (not free): busy for everyone who has it, so the assistant
  // takes it out and the meeting does not clash with itself.
  const read = stored?.fields ?? null;
  const readStart =
    read && !read.allDay && !read.free
      ? instantOf(read.startDate, read.startTime, read.startZone ?? zone)
      : null;
  const readEnd =
    read && !read.allDay && !read.free
      ? instantOf(read.endDate, read.endTime, read.endZone ?? read.startZone ?? zone)
      : null;
  const storedTime =
    !isNew && readStart !== null && readEnd !== null && readEnd > readStart
      ? { start: readStart, end: readEnd }
      : null;

  // The Details page; the other page is the Scheduling Assistant.
  const details = (
    <>
      <div className="field">
        <label htmlFor={f("title")}>Title</label>
        <input
          id={f("title")}
          ref={titleRef}
          className="input"
          value={fields.summary}
          maxLength={1000}
          data-autofocus
          disabled={isLocked("summary")}
          aria-invalid={problems.summary ? true : undefined}
          aria-describedby={described("summary")}
          onChange={(e) => {
            set({ summary: withoutControls(e.target.value, false) });
          }}
        />
        {problem("summary")}
        {lockedHelp("summary")}
      </div>
      <div className="field">
        <label htmlFor={f("cal")}>Calendar</label>
        {isNew ? (
          <select
            id={f("cal")}
            className="select"
            value={calendarId}
            aria-invalid={problems.calendar ? true : undefined}
            aria-describedby={described("calendar")}
            onChange={(e) => {
              setCalendarId(e.target.value);
              setProblems({});
            }}
          >
            {calendars.map((c) => (
              <option key={c.id} value={c.id}>
                {clean(c.name) || "Calendar"}
                {c.email ? ` (${c.email})` : ""}
              </option>
            ))}
          </select>
        ) : (
          <p className={`ev-cal ${colorClass(calendar?.colorIndex ?? null)}`} id={f("cal")}>
            <span className="sw-dot" aria-hidden="true" />
            <bdi>{clean(stored?.calendarName) || "Calendar"}</bdi>
          </p>
        )}
        {problem("calendar")}
        {!isNew && (
          <p className="help">An event stays in its calendar; moving it is not possible yet.</p>
        )}
      </div>
      <label className="check ev-allday">
        <input
          type="checkbox"
          checked={fields.allDay}
          disabled={isLocked("allDay")}
          aria-describedby={described("allDay")}
          onChange={(e) => {
            setFields((x) => (x ? withAllDay(x, e.target.checked, zone) : x));
            setProblems({});
          }}
        />
        All Day
      </label>
      {problem("allDay")}
      <fieldset className="ev-when" disabled={timeLocked}>
        <legend className="visually-hidden">When</legend>
        <div className="ev-row">
          <div className="field">
            <label htmlFor={f("sd")}>Starts</label>
            <div className="ev-pair">
              <input
                id={f("sd")}
                type="date"
                className="input"
                value={fields.startDate}
                aria-invalid={problems.startDate ? true : undefined}
                aria-describedby={described("startDate")}
                onChange={(e) => {
                  if (!e.target.value) return;
                  const date = e.target.value;
                  // A repeat that follows the start (its weekday, its day of the month)
                  // follows it to the new date; one day of a series keeps the series' rule.
                  const follow = scope !== "occurrence" && !isLocked("repeat");
                  setFields((x) => {
                    if (!x) return x;
                    const moved = moveStart(x, date, x.startTime);
                    return follow ? repeatFollowingStart(x, moved) : moved;
                  });
                  setProblems({});
                }}
              />
              {!fields.allDay && (
                <input
                  type="time"
                  className="input"
                  aria-label="Start Time"
                  value={fields.startTime}
                  aria-invalid={problems.startTime ? true : undefined}
                  aria-describedby={described("startTime")}
                  onChange={(e) => {
                    if (!e.target.value) return;
                    setFields((x) => (x ? moveStart(x, x.startDate, e.target.value) : x));
                    setProblems({});
                  }}
                />
              )}
            </div>
            {problem("startDate")}
            {problem("startTime")}
          </div>
          <div className="field">
            <label htmlFor={f("ed")}>{fields.allDay ? "Last Day" : "Ends"}</label>
            <div className="ev-pair">
              <input
                id={f("ed")}
                type="date"
                className="input"
                value={fields.endDate}
                aria-invalid={problems.endDate ? true : undefined}
                aria-describedby={described("endDate")}
                onChange={(e) => {
                  if (e.target.value) set({ endDate: e.target.value });
                }}
              />
              {!fields.allDay && (
                <input
                  type="time"
                  className="input"
                  aria-label="End Time"
                  value={fields.endTime}
                  aria-invalid={problems.endTime ? true : undefined}
                  aria-describedby={described("endTime")}
                  onChange={(e) => {
                    if (e.target.value) set({ endTime: e.target.value });
                  }}
                />
              )}
            </div>
            {problem("endDate")}
            {problem("endTime")}
          </div>
        </div>
        {!fields.allDay && (
          <div className="ev-zone">
            {!zonesOpen ? (
              <p className="help">
                <Icon name="globe" size="sm" />{" "}
                {fields.startZone === null ? (
                  // A floating time: the same clock time wherever you are, in no zone.
                  "Time Zone: None (Floating Time)"
                ) : (
                  <>
                    Time Zone: <bdi>{fields.startZone}</bdi>
                  </>
                )}{" "}
                <button
                  type="button"
                  className="link-btn"
                  onClick={() => {
                    setZonesOpen(true);
                  }}
                >
                  Change Time Zone
                </button>
              </p>
            ) : (
              <div className="ev-row">
                <div className="field">
                  <label htmlFor={f("sz")}>Start Time Zone</label>
                  <select
                    id={f("sz")}
                    className="select"
                    value={zoneOf(fields.startZone)}
                    aria-describedby={described("startZone")}
                    onChange={(e) => {
                      const z = e.target.value;
                      set({
                        startZone: z,
                        endZone: fields.startZone === fields.endZone ? z : fields.endZone,
                      });
                    }}
                  >
                    {withCurrent(zones, zoneOf(fields.startZone)).map((z) => (
                      <option key={z} value={z}>
                        {z}
                      </option>
                    ))}
                  </select>
                  {problem("startZone")}
                </div>
                <div className="field">
                  <label htmlFor={f("ez")}>End Time Zone</label>
                  <select
                    id={f("ez")}
                    className="select"
                    value={zoneOf(fields.endZone)}
                    aria-describedby={described("endZone")}
                    onChange={(e) => {
                      set({ endZone: e.target.value });
                    }}
                  >
                    {withCurrent(zones, zoneOf(fields.endZone)).map((z) => (
                      <option key={z} value={z}>
                        {z}
                      </option>
                    ))}
                  </select>
                  {problem("endZone")}
                </div>
              </div>
            )}
          </div>
        )}
        {timeLocked && <p className="help">WeMailIt cannot change the time of this event here.</p>}
      </fieldset>
      <div className="field">
        <label htmlFor={f("rep")}>Repeat</label>
        <select
          id={f("rep")}
          className="select"
          value={preset}
          disabled={isLocked("repeat")}
          aria-describedby={described("repeat")}
          onChange={(e) => {
            setPreset(e.target.value as RepeatPreset);
          }}
        >
          {presets.map((p) => (
            <option key={p.id} value={p.id}>
              {p.label}
            </option>
          ))}
          {(preset === "kept" || base?.repeat.kind === "kept") && (
            <option value="kept">Repeats (Rule Made Elsewhere)</option>
          )}
        </select>
        {problem("repeat")}
        {scope === "occurrence" ? (
          <p className="help">The repeat is set for the whole series.</p>
        ) : (
          lockedHelp("repeat")
        )}
        {preset === "kept" && !isLocked("repeat") && (
          <p className="help">
            This series repeats by a rule made in another program. WeMailIt keeps it as it is unless
            you choose another repeat.
          </p>
        )}
      </div>
      {preset === "custom" && rule.kind === "rule" && (
        <fieldset className="ev-custom">
          <legend>Custom Repeat</legend>
          <div className="ev-pair">
            <label htmlFor={f("int")}>Every</label>
            <input
              id={f("int")}
              type="number"
              className="input ev-num"
              min={1}
              max={99}
              value={rule.interval ?? 1}
              onChange={(e) => {
                const n = Math.trunc(Number(e.target.value));
                setRule({ interval: Number.isFinite(n) ? n : 1 });
              }}
            />
            <select
              className="select"
              aria-label="Repeat Unit"
              value={rule.frequency ?? "weekly"}
              onChange={(e) => {
                const frequency = e.target.value as NonNullable<EventRepeatWire["frequency"]>;
                const fresh = presetRepeat(
                  frequency === "daily"
                    ? "day"
                    : frequency === "weekly"
                      ? "week"
                      : frequency === "monthly"
                        ? "month"
                        : "year",
                  fields.startDate,
                );
                setRule({
                  frequency,
                  byDay: fresh.byDay ?? [],
                  byMonthDay: fresh.byMonthDay ?? [],
                });
              }}
            >
              <option value="daily">{(rule.interval ?? 1) === 1 ? "Day" : "Days"}</option>
              <option value="weekly">{(rule.interval ?? 1) === 1 ? "Week" : "Weeks"}</option>
              <option value="monthly">{(rule.interval ?? 1) === 1 ? "Month" : "Months"}</option>
              <option value="yearly">{(rule.interval ?? 1) === 1 ? "Year" : "Years"}</option>
            </select>
          </div>
          {rule.frequency === "weekly" && (
            <div className="ev-days" role="group" aria-label="On These Days">
              {DAY_CODES.map((d) => {
                const on = rule.byDay?.includes(d) ?? false;
                return (
                  <button
                    key={d}
                    type="button"
                    className="ev-day"
                    aria-pressed={on}
                    aria-label={DAY_LONG[d]}
                    onClick={() => {
                      const days = on
                        ? (rule.byDay ?? []).filter((x) => x !== d)
                        : DAY_CODES.filter((x) => x === d || rule.byDay?.includes(x));
                      setRule({ byDay: [...days] });
                    }}
                  >
                    {DAY_SHORT[d]}
                  </button>
                );
              })}
            </div>
          )}
          <div className="radios" role="radiogroup" aria-label="Ends">
            <label className="check">
              <input
                type="radio"
                name={f("end")}
                checked={!rule.until && !rule.count}
                onChange={() => {
                  setRule({ until: null, count: null });
                }}
              />
              Never
            </label>
            <label className="check ev-pair">
              <input
                type="radio"
                name={f("end")}
                checked={!!rule.until}
                onChange={() => {
                  setRule({ until: fields.startDate, count: null });
                }}
              />
              On
              <input
                type="date"
                className="input"
                aria-label="Last Day Of The Series"
                value={rule.until ?? ""}
                disabled={!rule.until}
                onChange={(e) => {
                  if (e.target.value) setRule({ until: e.target.value, count: null });
                }}
              />
            </label>
            <label className="check ev-pair">
              <input
                type="radio"
                name={f("end")}
                checked={!!rule.count}
                onChange={() => {
                  setRule({ count: 10, until: null });
                }}
              />
              After
              <input
                type="number"
                className="input ev-num"
                aria-label="Number Of Times"
                min={1}
                max={999}
                value={rule.count ?? ""}
                disabled={!rule.count}
                onChange={(e) => {
                  const n = Math.trunc(Number(e.target.value));
                  if (Number.isFinite(n) && n > 0) setRule({ count: n, until: null });
                }}
              />
              Times
            </label>
          </div>
          <p className="help" aria-live="polite">
            {customText(rule, fields.startDate)}
          </p>
        </fieldset>
      )}
      <div className="field">
        <label htmlFor={f("loc")}>Location</label>
        <input
          id={f("loc")}
          className="input"
          value={fields.location}
          maxLength={1000}
          disabled={isLocked("location")}
          aria-describedby={described("location")}
          onChange={(e) => {
            set({ location: withoutControls(e.target.value, false) });
          }}
        />
        {problem("location")}
        {lockedHelp("location")}
      </div>
      <div className="field">
        {/* Locked, there is no text box: the label points at nothing (the list is named). */}
        <label htmlFor={isLocked("attendees") ? undefined : f("people")}>Attendees</label>
        <AttendeeBox
          inputId={f("people")}
          value={attendees}
          own={calendar?.email ?? ""}
          disabled={isLocked("attendees")}
          invalid={attendeeProblem !== undefined}
          describedBy={
            [attendeeProblem ? f("people-e") : "", sendHelp ? f("people-h") : ""]
              .filter(Boolean)
              .join(" ") || undefined
          }
          onChange={(list) => {
            set({ attendees: list });
          }}
        />
        {attendeeProblem && (
          <p className="error" id={f("people-e")}>
            {attendeeProblem}
          </p>
        )}
        {sendHelp && (
          <p className="help" id={f("people-h")}>
            {sendHelp}
          </p>
        )}
        {isLocked("attendees") && (
          <p className="help">
            WeMailIt cannot change who is invited to this event here
            {scope === "occurrence"
              ? ": change the whole series to invite people."
              : attendees.length >= MAX_ATTENDEES
                ? `: it invites more than ${String(MAX_ATTENDEES)} people. Change them in SOGo.`
                : ": someone is invited by something other than an email address. Change them in SOGo."}
          </p>
        )}
      </div>
      <div className="ev-row">
        <div className="field">
          <label htmlFor={f("rem")}>Reminder</label>{" "}
          <select
            id={f("rem")}
            className="select"
            value={fields.reminder === null ? "none" : String(fields.reminder)}
            disabled={isLocked("reminder")}
            aria-describedby={described("reminder")}
            onChange={(e) => {
              set({ reminder: e.target.value === "none" ? null : Number(e.target.value) });
            }}
          >
            {reminderChoices(fields.allDay, fields.reminder).map((c) => (
              <option key={String(c.value)} value={c.value === null ? "none" : String(c.value)}>
                {c.label}
              </option>
            ))}
          </select>
          {problem("reminder")}
          {lockedHelp("reminder")}
        </div>
        <div className="field">
          <label htmlFor={f("show")}>Show As</label>
          <select
            id={f("show")}
            className="select"
            value={fields.free ? "free" : "busy"}
            onChange={(e) => {
              set({ free: e.target.value === "free" });
            }}
          >
            <option value="busy">Busy</option>
            <option value="free">Free</option>
          </select>
        </div>
      </div>
      <div className="field">
        <label htmlFor={f("desc")}>Description</label>
        <textarea
          id={f("desc")}
          className="input ev-desc"
          value={fields.description}
          maxLength={16000}
          rows={4}
          disabled={isLocked("description")}
          aria-describedby={described("description")}
          onChange={(e) => {
            set({ description: withoutControls(e.target.value, true) });
          }}
        />
        {problem("description")}
        {lockedHelp("description")}
      </div>
      <p className="help">
        Reminders are saved with the event, so other calendar programs show them too.
      </p>
    </>
  );

  const form = (
    <form ref={formRef} className="ev-form" onSubmit={onSubmit} noValidate aria-labelledby={f("t")}>
      {scope === "occurrence" && (
        <p className="callout" role="note">
          <Icon name="repeatOne" />
          <span>Only this day of the series changes. The other days stay as they are.</span>
        </p>
      )}
      {split && (
        <p className="callout" role="note">
          <Icon name="repeat" />
          <span>
            This day and the days after it change; earlier days stay as they are. The series is
            split in two: a new series starts on this day.
          </span>
        </p>
      )}
      {!split && scope === "series" && (stored?.changedDays.length ?? 0) > 0 && (
        <p className="callout" role="note">
          <Icon name="repeat" />
          <span>
            You are changing every event in the series.{" "}
            {plural(stored?.changedDays.length ?? 0, "day was", "days were")} changed on its own (
            {stored?.changedDays.map((d) => dateWords(d)).join(", ")}) and keep{" "}
            {(stored?.changedDays.length ?? 0) === 1 ? "its" : "their"} own changes; if the series
            moves, they move with it.
          </span>
        </p>
      )}
      {assistant && (
        <div className="segmented ev-views" role="group" aria-label="Editor Page">
          <button
            type="button"
            aria-pressed={!showAssistant}
            onClick={() => {
              setView("details");
            }}
          >
            Details
          </button>
          <button
            type="button"
            aria-pressed={showAssistant}
            onClick={() => {
              setView("assistant");
            }}
          >
            Scheduling Assistant
          </button>
        </div>
      )}
      {showAssistant ? (
        <SchedulingAssistant
          ask={assistant.ask}
          calendarId={calendarId}
          people={attendees}
          start={assistant.start}
          end={assistant.end}
          stored={storedTime}
          zone={zone}
          phone={phone}
          online={online}
          locked={timeLocked}
          onMove={(at) => {
            if (timeLocked) return;
            const w = wallText(at, meetingZone);
            setFields((x) => (x ? moveStart(x, w.date, w.time) : x));
            setProblems({});
            setError(null);
          }}
        />
      ) : (
        details
      )}
      {showAssistant && badAttendee !== undefined && (
        <p className="error" role="alert">
          Save is off until {badAttendee} is corrected or removed on the Details page: it is not an
          email address.
        </p>
      )}
      {gone && (
        <div className="callout bad" role="alert">
          <Icon name="alert" />
          <div>
            <b>This Event Is No Longer On The Server.</b> It was removed since you opened it, so
            your changes were not saved.
          </div>
        </div>
      )}
      {error && (
        <div className="callout bad" role="alert">
          <Icon name="alert" />
          <div>{error}</div>
        </div>
      )}
      {!online && (
        <div className="callout warn" role="note">
          <Icon name="cloudOff" />
          <div>You are offline. Changes can be saved when the connection is back.</div>
        </div>
      )}
      {!phone && (
        <div className="acts">
          <button type="button" className="btn btn-secondary" onClick={tryClose} disabled={busy}>
            Cancel
          </button>
          <button type="submit" className="btn btn-primary" disabled={saveOff} title={saveWhy}>
            <Icon name={busy ? "loader" : "check"} size="sm" />
            {busy ? "Saving…" : saveLabel}
          </button>
        </div>
      )}
    </form>
  );

  const dialogs = (
    <>
      {asking && (
        <DiscardDialog
          name={name}
          fallback="the new event"
          onKeep={() => {
            setAsking(false);
          }}
          onDiscard={() => {
            setAsking(false);
            onDraft(null);
            onClose();
          }}
        />
      )}
      {conflict && (
        <ConflictDialog
          name={name}
          current={conflict.current}
          mine={fields}
          // A split: the series there now is not this day's fields; never side by side.
          mismatch={!!split || otherScope(stored, conflict.current)}
          busy={busy}
          onKeep={() => {
            setConflict(null);
          }}
          onTheirs={() => {
            const current = conflict.current;
            setConflict(null);
            // Never a different editor in this one: "This Event Only" stays one day.
            if (split || !current?.fields || !current.editable || otherScope(stored, current)) {
              onDraft(null);
              onClose();
              return;
            }
            setStored(current);
            setFields(current.fields);
          }}
          onMine={() => {
            const current = conflict.current;
            setConflict(null);
            if (split || !current?.fields || otherScope(stored, current)) return;
            setStored(current);
            void save(current);
          }}
        />
      )}
    </>
  );

  if (phone)
    return (
      <div
        ref={sheet}
        className="ev-page"
        role="dialog"
        aria-modal="true"
        aria-labelledby={f("t")}
        onKeyDown={(e) => {
          if (e.defaultPrevented) return;
          // A question over the sheet (Discard, Changed Elsewhere) keeps its own keys.
          if (e.target instanceof Element && e.target.closest(".scrim")) return;
          if (e.key === "Tab") {
            // The calendar behind is inert; Tab stays in the sheet.
            trapTab(e, sheet.current);
            return;
          }
          if (e.key !== "Escape") return;
          e.preventDefault();
          e.stopPropagation();
          tryClose();
        }}
      >
        <header className="appbar ev-bar">
          <button type="button" className="btn btn-ghost tap" onClick={tryClose} disabled={busy}>
            Close
          </button>
          <h2 className="appbar-name ev-bar-title" id={f("t")} tabIndex={-1} ref={sheetHeading}>
            {title}
          </h2>
          <button
            type="button"
            className="btn btn-primary"
            disabled={saveOff}
            title={saveWhy}
            onClick={() => {
              void save();
            }}
          >
            {busy ? "Saving…" : saveLabel}
          </button>
        </header>
        <div className="ev-scroll">{form}</div>
        {dialogs}
      </div>
    );

  return (
    <>
      <EditorModal titleId={f("t")} onClose={tryClose}>
        <h2 className="dlg-title" id={f("t")} tabIndex={-1}>
          {title}
        </h2>
        {form}
      </EditorModal>
      {dialogs}
    </>
  );
}

/**
 * Whether the server's version after "Changed Elsewhere" is a different editor than the
 * one open: another scope (the series instead of the one day being changed), or another
 * event. A changed day's own event (the day was changed on its own elsewhere) is still
 * that day.
 */
function otherScope(open: EventEditorWire | null, current: EventEditorWire | null): boolean {
  if (!open || !current) return false;
  if (open.scope !== current.scope) return true;
  return open.scope !== "occurrence" && open.eventId !== current.eventId;
}

function withCurrent(list: string[], current: string): string[] {
  return list.includes(current) ? list : [current, ...list];
}

/** The editor's dialog: a wider Modal (Escape asks before closing a changed draft). */
function EditorModal({
  titleId,
  onClose,
  children,
}: {
  titleId: string;
  onClose: () => void;
  children: ReactNode;
}) {
  return (
    <div className="ev-modal">
      <Modal titleId={titleId} onClose={onClose} wide>
        {children}
      </Modal>
    </div>
  );
}

// --------------------------------------------------------------------------- questions

/** "Change A Repeating Event" / "Delete A Repeating Event" (view 3). */
export function RepeatQuestion({
  action,
  name,
  calendarName = "",
  changedDay,
  attendees = 0,
  after = false,
  afterReason = null,
  busy,
  onCancel,
  onChoose,
}: {
  action: "change" | "delete";
  /** Change: This One And All After It is offered (a later day of a series without people). */
  after?: boolean;
  /** Change: why This One And All After It is not offered (a meeting), or null. */
  afterReason?: string | null;
  name: string;
  /** The calendar the event is in (delete says which). */
  calendarName?: string;
  /** The occurrence was already changed on its own. */
  changedDay: boolean;
  /** Round three: deleting your meeting: how many people it invites. */
  attendees?: number;
  busy: boolean;
  onCancel: () => void;
  /**
   * `tell`: the attendees are told (always for one day of your meeting); `fromHere`: This
   * One And All After It.
   */
  onChoose: (series: boolean, tell: boolean, fromHere: boolean) => void;
}) {
  const id = useId();
  const [series, setSeries] = useState(false);
  const [fromHere, setFromHere] = useState(false);
  const [tell, setTell] = useState(true);
  const del = action === "delete";
  const offerAfter = !del && after;
  return (
    <Modal titleId={`${id}-t`} onClose={onCancel} role="alertdialog">
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        {del ? "Delete A Repeating Event" : "Change A Repeating Event"}
      </h2>
      <p className="dlg-text">
        <b>
          <bdi>{name || "No Title"}</bdi>
        </b>{" "}
        {del && calendarName ? (
          <>
            in <bdi>{calendarName}</bdi>{" "}
          </>
        ) : null}
        repeats.{" "}
        {del
          ? "It is deleted on the mail server, so it is gone from your other devices too. What do you want to delete?"
          : "What do you want to change?"}
      </p>
      {!del && !after && afterReason && (
        <div className="callout" role="note">
          <Icon name="info" size="sm" />
          <p>{afterReason}</p>
        </div>
      )}
      <div className="radios ev-choices" role="radiogroup" aria-label={del ? "Delete" : "Change"}>
        <label className="check">
          <input
            type="radio"
            name={`${id}-s`}
            checked={!series && !fromHere}
            data-autofocus
            onChange={() => {
              setSeries(false);
              setFromHere(false);
            }}
          />
          <span>
            This Event Only
            <span className="help">
              {del
                ? changedDay
                  ? "Only this day is removed from the series. It was changed on its own, so it is kept under Recently Deleted, where Put Back brings it back as an event of its own."
                  : "Only this day is removed from the series. It cannot be brought back from Recently Deleted."
                : changedDay
                  ? "Only this day, which was already changed on its own."
                  : "Only this day; the other days stay as they are."}
            </span>
          </span>
        </label>
        {offerAfter && (
          <label className="check">
            <input
              type="radio"
              name={`${id}-s`}
              checked={fromHere}
              onChange={() => {
                setSeries(false);
                setFromHere(true);
              }}
            />
            <span>
              This One And All After It
              <span className="help">
                This day and the days after it. Earlier days stay as they are.
              </span>
            </span>
          </label>
        )}
        <label className="check">
          <input
            type="radio"
            name={`${id}-s`}
            checked={series}
            onChange={() => {
              setSeries(true);
              setFromHere(false);
            }}
          />
          <span>
            All Events In The Series
            <span className="help">
              {del
                ? "The whole series is deleted, days changed on their own too. WeMailIt keeps a copy for 30 days under Recently Deleted."
                : "Every day of the series. Days changed on their own keep their own changes."}
            </span>
          </span>
        </label>
      </div>
      {del && attendees > 0 && (
        <TellBox
          id={`${id}-tell`}
          label={`Tell The ${plural(attendees, "Attendee", "Attendees")} It Is Cancelled`}
          checked={series ? tell : true}
          disabled={busy || !series}
          help={
            series
              ? tell
                ? "Your calendar server sends them a cancellation."
                : "Nobody is told: the attendees still have it in their calendars."
              : "Your calendar server tells them this day is cancelled. One day of a meeting cannot be deleted without telling them."
          }
          onChange={setTell}
        />
      )}
      <div className="acts">
        <button type="button" className="btn btn-secondary" onClick={onCancel} disabled={busy}>
          Cancel
        </button>
        <button
          type="button"
          className={del ? "btn btn-danger" : "btn btn-primary"}
          disabled={busy}
          onClick={() => {
            onChoose(series, series ? tell : true, offerAfter && fromHere);
          }}
        >
          {busy ? (del ? "Deleting…" : "Opening…") : del ? "Delete" : "Continue"}
        </button>
      </div>
    </Modal>
  );
}

/** Round three: who a delete may tell (your meeting's attendees, or an invitation's organizer). */
export type DeleteMeeting =
  | { role: "organizer"; attendees: number }
  | { role: "attendee"; organizer: string; answer: MyAnswer | null };

const ANSWER_WORDS: Record<MyAnswer, string> = {
  accepted: "accepted",
  tentative: "tentative",
  declined: "declined",
  needs_action: "not answered yet",
};

/** A "Tell …" tick box of the delete questions, with what it means under it. */
function TellBox({
  id,
  label,
  checked,
  disabled,
  help,
  onChange,
}: {
  id: string;
  label: string;
  checked: boolean;
  disabled: boolean;
  help: string;
  onChange: (on: boolean) => void;
}) {
  return (
    <div className="ev-tell">
      <label className="check">
        <input
          type="checkbox"
          checked={checked}
          disabled={disabled}
          aria-describedby={`${id}-h`}
          onChange={(e) => {
            onChange(e.target.checked);
          }}
        />
        <span>{label}</span>
      </label>
      <p className="help" id={`${id}-h`}>
        {help}
      </p>
    </div>
  );
}

/** "Delete X?" for an event that does not repeat (and "Delete An Invitation"). */
export function DeleteEventDialog({
  name,
  calendarName,
  meeting = null,
  busy,
  onCancel,
  onDelete,
}: {
  name: string;
  calendarName: string;
  /** Round three: your meeting, or an invitation; null: an event of your own. */
  meeting?: DeleteMeeting | null;
  busy: boolean;
  onCancel: () => void;
  /** `tell`: the tick box (true when there is none). */
  onDelete: (tell: boolean) => void;
}) {
  const id = useId();
  const [tell, setTell] = useState(true);
  const invited = meeting?.role === "attendee";
  return (
    <Modal titleId={`${id}-t`} onClose={onCancel} role="alertdialog">
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        {invited ? (
          "Delete An Invitation"
        ) : (
          <>
            Delete <bdi>{name || "No Title"}</bdi>?
          </>
        )}
      </h2>
      {invited ? (
        <p className="dlg-text">
          <b>
            <bdi>{name || "No Title"}</bdi>
          </b>{" "}
          is deleted from <b>{calendarName || "its calendar"}</b>. You were invited by{" "}
          <bdi>{meeting.organizer}</bdi>, who could send it again. WeMailIt keeps a copy for 30 days
          under Recently Deleted.
        </p>
      ) : (
        <p className="dlg-text">
          The event is deleted from <b>{calendarName || "its calendar"}</b> on the mail server, so
          it is gone from your other devices too. Calendars have no Trash on the server; WeMailIt
          keeps a copy for 30 days under Recently Deleted.
        </p>
      )}
      {meeting?.role === "organizer" && meeting.attendees > 0 && (
        <TellBox
          id={`${id}-tell`}
          label={`Tell The ${plural(meeting.attendees, "Attendee", "Attendees")} It Is Cancelled`}
          checked={tell}
          disabled={busy}
          help={
            tell
              ? "Your calendar server sends them a cancellation."
              : "Nobody is told: the attendees still have it in their calendars."
          }
          onChange={setTell}
        />
      )}
      {meeting?.role === "attendee" && (
        <TellBox
          id={`${id}-tell`}
          label="Tell The Organizer I Decline"
          checked={tell}
          disabled={busy}
          help={
            tell
              ? "A decline is sent to the organizer."
              : `Unticked, the organizer still counts you as ${ANSWER_WORDS[meeting.answer ?? "needs_action"]}.`
          }
          onChange={setTell}
        />
      )}
      <div className="acts">
        <button
          type="button"
          className="btn btn-secondary"
          onClick={onCancel}
          disabled={busy}
          data-autofocus
        >
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-danger"
          onClick={() => {
            onDelete(meeting ? tell : true);
          }}
          disabled={busy}
        >
          {busy ? "Deleting…" : "Delete Event"}
        </button>
      </div>
    </Modal>
  );
}

/** "X Was Changed Elsewhere" (view 4): the server's version beside the person's. */
export function ConflictDialog({
  name,
  current,
  mine,
  mismatch = false,
  busy,
  labels,
  onKeep,
  onTheirs,
  onMine,
}: {
  name: string;
  current: EventEditorWire | null;
  mine: EventFieldsWire;
  /** The server's version is another editor (the series, not the one day being changed). */
  mismatch?: boolean;
  busy: boolean;
  /** The buttons' words outside the editor (moving an event): keep, theirs, mine. */
  labels?: { keep: string; theirs: string; mine: string };
  onKeep: () => void;
  onTheirs: () => void;
  onMine: () => void;
}) {
  const id = useId();
  const rows = useMemo(
    () => (current?.fields && !mismatch ? conflictRows(current.fields, mine) : []),
    [current, mine, mismatch],
  );
  const canOverwrite = !!current?.fields && current.editable && !mismatch;
  return (
    <Modal titleId={`${id}-t`} onClose={onKeep} role="alertdialog" wide>
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        <bdi>{name || "This Event"}</bdi> Was Changed Elsewhere
      </h2>
      <p className="dlg-text">
        Someone changed this event on the mail server (in another program or on another device)
        after you opened it. Nothing was saved yet.
      </p>
      {mismatch ? (
        <p className="dlg-text">
          This day of the series was also changed on its own elsewhere, so it cannot be shown side
          by side here. Your changes were not saved. Close the editor, then open the event again to
          change this day.
        </p>
      ) : !current?.fields ? (
        <p className="dlg-text">
          {current?.reason ??
            "The version on the server is not here yet. Close the editor and open the event again after the next sync."}
        </p>
      ) : (
        <div className="ev-diff-wrap">
          <table className="ev-diff">
            <thead>
              <tr>
                <th scope="col">
                  <span className="visually-hidden">Field</span>
                </th>
                <th scope="col">On The Server Now</th>
                <th scope="col">Your Changes</th>
              </tr>
            </thead>
            <tbody>
              {rows
                .filter((r) => r.differs || r.label === "Title" || r.label === "Time")
                .map((r) => (
                  <tr key={r.label} className={r.differs ? "differs" : undefined}>
                    <th scope="row">{r.label}</th>
                    <td>
                      <bdi>{r.server || "—"}</bdi>
                    </td>
                    <td>
                      <bdi>{r.mine || "—"}</bdi>
                    </td>
                  </tr>
                ))}
            </tbody>
          </table>
        </div>
      )}
      {!mismatch && current && !current.editable && current.reason && current.fields && (
        <p className="dlg-text">{current.reason}</p>
      )}
      <div className="acts ev-acts-wrap">
        {(!labels || canOverwrite) && (
          <button type="button" className="btn btn-ghost" onClick={onKeep} disabled={busy}>
            {labels?.keep ?? "Keep Editing"}
          </button>
        )}
        {canOverwrite && (
          <button type="button" className="btn btn-secondary" onClick={onMine} disabled={busy}>
            {labels?.mine ?? "Save Mine Over It"}
          </button>
        )}
        <button
          type="button"
          className="btn btn-primary"
          onClick={onTheirs}
          disabled={busy}
          data-autofocus
        >
          {labels ? labels.theirs : canOverwrite ? "Use The Server's Version" : "Close The Editor"}
        </button>
      </div>
    </Modal>
  );
}

/** A plain notice (an event that cannot be changed, a delete that did not happen…). */
export function NoticeDialog({
  title,
  text,
  onClose,
}: {
  title: string;
  text: string;
  onClose: () => void;
}) {
  const id = useId();
  return (
    <Modal titleId={`${id}-t`} onClose={onClose}>
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        {title}
      </h2>
      <p className="dlg-text">{text}</p>
      <div className="acts">
        <button type="button" className="btn btn-primary" onClick={onClose} data-autofocus>
          Close
        </button>
      </div>
    </Modal>
  );
}

// --------------------------------------------------------------------------- deleted

const EARLIER_ANSWER: Record<MyAnswer, string> = {
  accepted: "Accepted",
  tentative: "Tentative",
  declined: "Declined",
  needs_action: "No Answer",
};

/**
 * The question before putting back meetings (Meetings D6): a meeting you organize is saved
 * with its people, so the mail server invites them again and their earlier answers are not
 * kept; one you were invited to comes back with your earlier answer. "Nothing is sent" is
 * said only when WeMailIt answers for that copy.
 */
function putBackText(
  picked: readonly DeletedEventWire[],
  withPeople: readonly DeletedEventWire[],
  invitedTo: readonly DeletedEventWire[],
): string {
  const name = (d: DeletedEventWire) => clean(d.summary) || "No Title";
  const people = withPeople.reduce((s, d) => s + (d.people ?? 0), 0);
  const quiet = invitedTo.length > 0 && invitedTo.every((d) => d.answersByWemailit === true);
  const one = picked[0];
  if (picked.length === 1 && one) {
    if (withPeople.length === 1)
      return `It is saved in ${clean(one.calendarName) || "its calendar"} again, so your mail server sends the invitation again to the ${plural(people, "person", "people")} it had. Their earlier answers are not kept: everyone is asked again.`;
    const answer = EARLIER_ANSWER[one.yourAnswer ?? "needs_action"];
    return `You were invited to it. It comes back with your earlier answer (${answer})${quiet ? " and nothing is sent" : ""}; to change your answer, open it after putting it back.`;
  }
  const parts: string[] = [];
  if (withPeople.length > 0)
    parts.push(
      `${withPeople.length === 1 ? "1 of them is a meeting you organize" : `${String(withPeople.length)} of them are meetings you organize`}: ${withPeople.map(name).join(", ")}. Putting ${withPeople.length === 1 ? "it" : "them"} back sends ${plural(people, "person", "people")} the invitation again; their earlier answers are not kept.`,
    );
  if (invitedTo.length > 0)
    parts.push(
      `${invitedTo.length === 1 ? "1 is a meeting you were invited to; it comes" : `${String(invitedTo.length)} are meetings you were invited to; they come`} back with your earlier answer${quiet ? `, and nothing is sent for ${invitedTo.length === 1 ? "it" : "them"}` : ""}.`,
    );
  const rest = picked.length - withPeople.length - invitedTo.length;
  if (rest > 0) parts.push(`The other ${String(rest)} ${rest === 1 ? "has" : "have"} no people.`);
  return parts.join(" ");
}

const RESTORE_TEXT: Record<EventRestoreWire["outcome"], string> = {
  restored: "Put back",
  exists: "Already in the calendar",
  calendar_gone: "Its calendar is gone",
  unavailable: "The mail server could not be reached",
  not_tried: "Not tried",
};

/** Recently Deleted: whole events deleted in the last 30 days, to put back. */
export function RecentlyDeletedDialog({
  writer,
  online,
  hour12,
  zone,
  onClose,
  onRestored,
  removedSubscriptions,
}: {
  writer: CalendarWriter;
  online: boolean;
  hour12: boolean;
  /** The zone the calendar shows (Settings → Calendar → Time Zone, or this device's). */
  zone: string;
  onClose: () => void;
  onRestored: (count: number) => void;
  /** Removed Subscriptions, shown under the events (calendar-next.html, view 5). */
  removedSubscriptions?: ReactNode;
}) {
  const id = useId();
  const [items, setItems] = useState<DeletedEventWire[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [chosen, setChosen] = useState<ReadonlySet<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const [results, setResults] = useState<Record<string, EventRestoreWire["outcome"]>>({});
  const [n, setN] = useState(0);
  /** Meetings D6: Put Back of a meeting asks first (the confirmation shown in the dialog). */
  const [asking, setAsking] = useState(false);
  const heading = useRef<HTMLHeadingElement>(null);
  const askedOnce = useRef(false);
  useEffect(() => {
    if (asking || askedOnce.current) heading.current?.focus();
    if (asking) askedOnce.current = true;
  }, [asking]);
  useEffect(() => {
    let live = true;
    writer.deletedEvents().then(
      (list) => {
        if (live) setItems(list);
      },
      (e: unknown) => {
        if (live) setError(writeErrorText(e));
      },
    );
    return () => {
      live = false;
    };
  }, [writer, n]);
  const when = (d: DeletedEventWire) => {
    if (d.allDay && d.startDate) return `${dateWords(d.startDate)} · All Day`;
    const at = new Date(d.start * 1000);
    // In the zone the calendar shows, as every other time in Calendar.
    const timeZone = knownZone(zone) ? zone : undefined;
    return `${at.toLocaleDateString(undefined, { weekday: "long", day: "numeric", month: "long", year: "numeric", timeZone })}, ${at.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit", hour12, timeZone })}`;
  };
  const picked = (items ?? []).filter((d) => chosen.has(d.id));
  const withPeople = picked.filter((d) => (d.people ?? 0) > 0);
  const invitedTo = picked.filter((d) => (d.people ?? 0) === 0 && d.invited === true);
  const restore = async () => {
    setBusy(true);
    setError(null);
    try {
      // Invite Again only after it was asked: a meeting with people is saved with them, so
      // the mail server invites them again (Meetings D6).
      const done = await writer.restoreEvents([...chosen], withPeople.length > 0);
      setAsking(false);
      const next: Record<string, EventRestoreWire["outcome"]> = {};
      for (const r of done) next[r.id] = r.outcome;
      setResults(next);
      setChosen(new Set());
      const count = done.filter((r) => r.outcome === "restored").length;
      if (count > 0) onRestored(count);
      setN((x) => x + 1);
    } catch (e) {
      setError(writeErrorText(e));
    } finally {
      setBusy(false);
    }
  };
  const failed = Object.entries(results).filter(([, o]) => o !== "restored");
  if (asking && picked.length > 0)
    return (
      <Modal
        titleId={`${id}-t`}
        onClose={() => {
          if (!busy) setAsking(false);
        }}
        wide
      >
        <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1} ref={heading}>
          {picked.length === 1 ? (
            <>
              Put Back “<bdi>{clean(picked[0]?.summary ?? "") || "No Title"}</bdi>”?
            </>
          ) : (
            `Put Back ${String(picked.length)} Events?`
          )}
        </h2>
        <p className="dlg-text">{putBackText(picked, withPeople, invitedTo)}</p>
        {error && (
          <div className="callout bad" role="alert">
            <Icon name="alert" />
            <div>{error}</div>
          </div>
        )}
        <div className="acts">
          <button
            type="button"
            className="btn btn-secondary"
            disabled={busy}
            onClick={() => {
              setAsking(false);
            }}
          >
            {picked.length === 1 ? "Keep In Recently Deleted" : "Back"}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy || !online}
            title={!online ? "Needs A Connection" : undefined}
            onClick={() => {
              void restore();
            }}
          >
            {busy
              ? "Putting Back…"
              : withPeople.length > 0
                ? "Put Back And Invite Again"
                : picked.length > 1
                  ? `Put Back ${String(picked.length)} Events`
                  : "Put Back"}
          </button>
        </div>
      </Modal>
    );
  return (
    <Modal titleId={`${id}-t`} onClose={onClose} wide>
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1} ref={heading}>
        Recently Deleted Events
      </h2>
      <p className="dlg-text">
        Events you deleted in WeMailIt in the last 30 days. Putting one back saves it in its
        calendar on the mail server again. Single days deleted from a series are not here.
      </p>
      {error && (
        <div className="callout bad" role="alert">
          <Icon name="alert" />
          <div>{error}</div>
        </div>
      )}
      {items === null && !error && (
        <p className="dlg-text" role="status">
          Loading…
        </p>
      )}
      {items?.length === 0 && <p className="dlg-text">Nothing was deleted in the last 30 days.</p>}
      {items && items.length > 0 && (
        <ul className="ev-deleted" aria-label="Deleted Events">
          {items.map((d) => (
            <li key={d.id}>
              <label className="check">
                <input
                  type="checkbox"
                  checked={chosen.has(d.id)}
                  onChange={(e) => {
                    setChosen((s) => {
                      const next = new Set(s);
                      if (e.target.checked) next.add(d.id);
                      else next.delete(d.id);
                      return next;
                    });
                  }}
                />
                <span>
                  <bdi>{clean(d.summary) || "No Title"}</bdi>
                  <span className="help">
                    {when(d)} · <bdi>{clean(d.calendarName) || "Calendar"}</bdi>
                  </span>
                </span>
              </label>
            </li>
          ))}
        </ul>
      )}
      {failed.length > 0 && (
        <div className="callout warn" role="status">
          <Icon name="alert" />
          <div>
            {plural(failed.length, "event was", "events were")} not put back:{" "}
            {failed.map(([, o]) => RESTORE_TEXT[o]).join("; ")}.
          </div>
        </div>
      )}
      {removedSubscriptions}
      <div className="acts">
        <button type="button" className="btn btn-secondary" onClick={onClose}>
          Close
        </button>
        <button
          type="button"
          className="btn btn-primary"
          disabled={busy || chosen.size === 0 || !online}
          title={!online ? "Needs A Connection" : undefined}
          onClick={() => {
            if (withPeople.length > 0 || invitedTo.length > 0) {
              setError(null);
              setAsking(true);
            } else void restore();
          }}
        >
          {busy
            ? "Putting Back…"
            : chosen.size > 1
              ? `Put Back ${String(chosen.size)} Events`
              : "Put Back"}
        </button>
      </div>
    </Modal>
  );
}
