/**
 * Settings → Calendar (design/mockups/calendar.html, "Reminder Notices And Settings"):
 * reminders, the week and the hours. Every change is saved at once. In the web client the
 * settings belong to the person's WeMailIt account (on the server); in the desktop app to
 * the app on this computer.
 *
 * System notifications: off until the person ticks them. Only that tick asks the browser
 * (or the desktop window) for permission; WeMailIt never asks by itself.
 */

import { useEffect, useId, useRef, useState } from "react";

import { FieldsError, type CalendarSettingsWire } from "../api/types.ts";
import type { CalendarWriter } from "../calendar/calendarClient.ts";
import { zoneNames } from "../calendar/writeHelpers.ts";
import { ALL_DAY_REMINDER_CHOICES, TIMED_REMINDERS } from "../calendar/eventEdit.ts";
import { viewerZone } from "../calendar/calendarModel.ts";
import { Switch } from "../setup/controls.tsx";
import { Icon } from "../ui/Icon.tsx";
// The day buttons and time pairs are the editor's.
import "../calendar/calendar.css";

export interface CalendarSettingsPageProps {
  client: Pick<CalendarWriter, "calendarSettings" | "setCalendarSettings">;
  app: "web" | "desktop";
  /** After a change was saved (the calendar and the reminders read them again). */
  onSaved?: (() => void) | undefined;
}

/** The editor's own labels, so the two never disagree. */
const label = (v: number | null) =>
  ALL_DAY_REMINDER_CHOICES.find((c) => c.value === v)?.label ?? "";
const ALL_DAY: Record<CalendarSettingsWire["allDayReminder"], string> = {
  none: label(null),
  day_before: label(900),
  on_the_day: label(-540),
};

const WEEK_START: { value: CalendarSettingsWire["weekStart"]; label: string }[] = [
  { value: "auto", label: "As My Language Has It" },
  { value: "monday", label: "Monday" },
  { value: "sunday", label: "Sunday" },
  { value: "saturday", label: "Saturday" },
];

const OPEN_IN: { value: CalendarSettingsWire["openIn"]; label: string }[] = [
  { value: "last", label: "The Last View Used" },
  { value: "day", label: "Day" },
  { value: "work_week", label: "Work Week" },
  { value: "week", label: "Week" },
  { value: "month", label: "Month" },
  { value: "agenda", label: "Agenda" },
];

const DAYS: { code: string; short: string; long: string }[] = [
  { code: "MO", short: "Mon", long: "Monday" },
  { code: "TU", short: "Tue", long: "Tuesday" },
  { code: "WE", short: "Wed", long: "Wednesday" },
  { code: "TH", short: "Thu", long: "Thursday" },
  { code: "FR", short: "Fri", long: "Friday" },
  { code: "SA", short: "Sat", long: "Saturday" },
  { code: "SU", short: "Sun", long: "Sunday" },
];

type Permission = "unsupported" | "default" | "granted" | "denied";

function permissionNow(): Permission {
  if (typeof Notification === "undefined") return "unsupported";
  return Notification.permission;
}

export function CalendarSettingsPage({ client, app, onSaved }: CalendarSettingsPageProps) {
  const id = useId();
  const [settings, setSettings] = useState<CalendarSettingsWire | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [saved, setSaved] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [fieldErrors, setFieldErrors] = useState<Record<string, string>>({});
  const [permission, setPermission] = useState<Permission>(permissionNow);
  const [asking, setAsking] = useState(false);
  // Work hours are saved when a time is complete (typing goes through partial values).
  const [hours, setHours] = useState<{ start: string; end: string } | null>(null);

  useEffect(() => {
    let live = true;
    client.calendarSettings().then(
      (s) => {
        if (!live) return;
        setSettings(s);
        setHours({ start: s.workStart, end: s.workEnd });
        setLoadError(null);
      },
      (e: unknown) => {
        if (live) setLoadError(e instanceof Error ? e.message : String(e));
      },
    );
    return () => {
      live = false;
    };
  }, [client, attempt]);

  // One save at a time; changes made meanwhile are saved after it, the last one winning.
  const running = useRef(false);
  const queued = useRef<CalendarSettingsWire | null>(null);
  const save = async (next: CalendarSettingsWire) => {
    setSettings(next);
    setSaved(false);
    setError(null);
    setFieldErrors({});
    if (running.current) {
      queued.current = next;
      return;
    }
    running.current = true;
    let want: CalendarSettingsWire | null = next;
    while (want) {
      try {
        const s = await client.setCalendarSettings(want);
        if (!queued.current) {
          setSettings(s);
          setSaved(true);
          onSaved?.();
        }
      } catch (e) {
        if (e instanceof FieldsError) {
          const out: Record<string, string> = {};
          for (const p of e.fields) out[p.field] ??= p.message;
          setFieldErrors(out);
        } else setError(e instanceof Error ? e.message : String(e));
      }
      want = queued.current;
      queued.current = null;
    }
    running.current = false;
  };
  const change = (patch: Partial<CalendarSettingsWire>) => {
    if (settings) void save({ ...settings, ...patch });
  };

  const tickNotifications = async (on: boolean) => {
    if (!on) {
      change({ systemNotifications: false });
      return;
    }
    let now = permissionNow();
    // Only now, at the person's own tick, is the browser asked.
    if (now === "default" && typeof Notification !== "undefined") {
      setAsking(true);
      try {
        now = await Notification.requestPermission();
      } catch {
        now = permissionNow();
      } finally {
        setAsking(false);
      }
    }
    setPermission(now);
    if (now === "granted") change({ systemNotifications: true });
  };

  const where = app === "web" ? "browser" : "computer";
  const permissionText: Record<Permission, string> = {
    unsupported:
      app === "web"
        ? "This browser cannot show notifications for WeMailIt."
        : "This computer cannot show notifications for WeMailIt.",
    default:
      app === "web"
        ? "Ticking this asks the browser to allow notifications from WeMailIt."
        : "Ticking this asks the WeMailIt window to allow notifications. If none show, allow them for WeMailIt in the system settings.",
    granted:
      app === "web"
        ? "The browser allows notifications from WeMailIt. They show only while WeMailIt is open in a tab."
        : "Notifications show while WeMailIt is open, also when it is minimised.",
    denied:
      app === "web"
        ? "The browser blocks notifications from WeMailIt. Allow them in the browser's site settings, then tick this again."
        : "Notifications from WeMailIt are blocked. Allow them in the system settings, then tick this again.",
  };

  const head = (
    <div className="page-head">
      <div>
        <h1 className="page-title">Calendar</h1>
        <p className="lede">
          {app === "web"
            ? "Reminders, the week and your hours, for your calendars on this server."
            : "Reminders, the week and your hours, for the calendars on this computer."}
        </p>
      </div>
    </div>
  );
  if (!settings)
    return (
      <>
        {head}
        <div className="page-sections">
          {loadError === null ? (
            <p className="sync-foot" role="status">
              Loading…
            </p>
          ) : (
            <div className="sync-problem" role="alert">
              <p>{loadError}</p>
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => {
                  setLoadError(null);
                  setAttempt((n) => n + 1);
                }}
              >
                Try Again
              </button>
            </div>
          )}
        </div>
      </>
    );

  const f = (s: string) => `${id}-${s}`;
  const zones = zoneNames();
  const savedNote = (
    <span className="sync-saved" role="status">
      {saved && (
        <>
          <Icon name="check" size="sm" />
          Saved
        </>
      )}
    </span>
  );
  const fieldError = (k: string) =>
    fieldErrors[k] ? (
      <p className="error" id={f(`${k}-e`)}>
        {fieldErrors[k]}
      </p>
    ) : null;

  return (
    <>
      {head}
      <div className="page-sections">
        <section className="set-card" aria-labelledby={f("rem")}>
          <div className="set-head">
            <span className="set-icon on" aria-hidden="true">
              <Icon name="bell" />
            </span>
            <div>
              <h2 className="set-title" id={f("rem")}>
                Reminders
              </h2>
              <p className="set-desc">
                The reminder new events get. Each event keeps its own; change it in the event.
              </p>
            </div>
            {savedNote}
          </div>
          <div className="set-row">
            <div>
              <label className="row-t" htmlFor={f("timed")}>
                Timed Events
              </label>
            </div>
            <div className="row-acts">
              <select
                id={f("timed")}
                className="select"
                value={settings.timedReminder === null ? "none" : String(settings.timedReminder)}
                onChange={(e) => {
                  change({
                    timedReminder: e.target.value === "none" ? null : Number(e.target.value),
                  });
                }}
              >
                {TIMED_REMINDERS.map((c) => (
                  <option key={String(c.value)} value={c.value === null ? "none" : String(c.value)}>
                    {c.label}
                  </option>
                ))}
              </select>
              {fieldError("timedReminder")}
            </div>
          </div>
          <div className="set-row">
            <div>
              <label className="row-t" htmlFor={f("allday")}>
                All-Day Events
              </label>
            </div>
            <div className="row-acts">
              <select
                id={f("allday")}
                className="select"
                value={settings.allDayReminder}
                onChange={(e) => {
                  change({
                    allDayReminder: e.target.value as CalendarSettingsWire["allDayReminder"],
                  });
                }}
              >
                {(Object.keys(ALL_DAY) as CalendarSettingsWire["allDayReminder"][]).map((k) => (
                  <option key={k} value={k}>
                    {ALL_DAY[k]}
                  </option>
                ))}
              </select>
            </div>
          </div>
          <div className="set-row">
            <div>
              <p className="row-t" id={f("window")}>
                Show Reminders In The WeMailIt Window
              </p>
              <p className="row-d" id={f("window-d")}>
                Always on: a notice in the corner of the window, with Snooze and Dismiss. Nothing
                reminds you while WeMailIt is closed; reminders missed meanwhile show when it opens.
              </p>
            </div>
            <div className="row-acts">
              <span className="tag tag-on">
                <Icon name="check" size="sm" />
                Always On
              </span>
            </div>
          </div>
          <div className="set-row">
            <div>
              <p className="row-t" id={f("sys")}>
                Also Show System Notifications
              </p>
              <p className="row-d" id={f("sys-d")}>
                {asking
                  ? `Waiting for the ${where} to answer…`
                  : settings.systemNotifications && permission !== "granted"
                    ? `${permissionText[permission]} Until then only the notice in the window shows.`
                    : permissionText[permission]}
              </p>
            </div>
            <div className="row-acts">
              {permission === "unsupported" ? (
                <span className="tag tag-neutral">Not Available</span>
              ) : (
                <Switch
                  checked={settings.systemNotifications && permission === "granted"}
                  labelledBy={f("sys")}
                  describedBy={f("sys-d")}
                  onChange={(on) => {
                    void tickNotifications(on);
                  }}
                />
              )}
            </div>
          </div>
          <div className="set-row">
            <div>
              <p className="row-t" id={f("sound")}>
                Play A Sound
              </p>
              <p className="row-d">A short tone when a reminder shows.</p>
            </div>
            <div className="row-acts">
              <Switch
                checked={settings.sound}
                labelledBy={f("sound")}
                onChange={(on) => {
                  change({ sound: on });
                }}
              />
            </div>
          </div>
        </section>

        <section className="set-card" aria-labelledby={f("week")}>
          <div className="set-head">
            <span className="set-icon on" aria-hidden="true">
              <Icon name="calendar" />
            </span>
            <div>
              <h2 className="set-title" id={f("week")}>
                Week And Hours
              </h2>
              <p className="set-desc">How the calendar shows your week.</p>
            </div>
            {savedNote}
          </div>
          <div className="set-row">
            <div>
              <label className="row-t" htmlFor={f("ws")}>
                Week Starts On
              </label>
            </div>
            <div className="row-acts">
              <select
                id={f("ws")}
                className="select"
                value={settings.weekStart}
                onChange={(e) => {
                  change({ weekStart: e.target.value as CalendarSettingsWire["weekStart"] });
                }}
              >
                {WEEK_START.map((o) => (
                  <option key={o.value} value={o.value}>
                    {o.label}
                  </option>
                ))}
              </select>
            </div>
          </div>
          <div className="set-row">
            <div>
              <label className="row-t" htmlFor={f("open")}>
                Open Calendar In
              </label>
            </div>
            <div className="row-acts">
              <select
                id={f("open")}
                className="select"
                value={settings.openIn}
                onChange={(e) => {
                  change({ openIn: e.target.value as CalendarSettingsWire["openIn"] });
                }}
              >
                {OPEN_IN.map((o) => (
                  <option key={o.value} value={o.value}>
                    {o.label}
                  </option>
                ))}
              </select>
            </div>
          </div>
          <div className="set-row">
            <div>
              <p className="row-t" id={f("ww")}>
                Work Week
              </p>
              <p className="row-d">The days the Work Week view shows.</p>
            </div>
            <div className="row-acts">
              <div className="ev-days" role="group" aria-labelledby={f("ww")}>
                {DAYS.map((d) => {
                  const on = settings.workDays.includes(d.code);
                  return (
                    <button
                      key={d.code}
                      type="button"
                      className="ev-day"
                      aria-pressed={on}
                      aria-label={d.long}
                      onClick={() => {
                        const next = on
                          ? settings.workDays.filter((x) => x !== d.code)
                          : DAYS.map((x) => x.code).filter(
                              (x) => x === d.code || settings.workDays.includes(x),
                            );
                        change({ workDays: next });
                      }}
                    >
                      {d.short}
                    </button>
                  );
                })}
              </div>
              {fieldError("workDays")}
            </div>
          </div>
          <div className="set-row">
            <div>
              <p className="row-t" id={f("wh")}>
                Work Hours
              </p>
              <p className="row-d">
                The Day, Work Week and Week views shade the hours outside them, and the days outside
                the work week.
              </p>
            </div>
            <div className="row-acts">
              <div className="ev-pair" role="group" aria-labelledby={f("wh")}>
                <input
                  type="time"
                  className="input"
                  aria-label="Work Starts"
                  value={hours?.start ?? settings.workStart}
                  onChange={(e) => {
                    const start = e.target.value;
                    setHours((h) => ({ start, end: h?.end ?? settings.workEnd }));
                    if (/^\d{2}:\d{2}$/.test(start)) change({ workStart: start });
                  }}
                />
                <span aria-hidden="true">–</span>
                <input
                  type="time"
                  className="input"
                  aria-label="Work Ends"
                  value={hours?.end ?? settings.workEnd}
                  onChange={(e) => {
                    const end = e.target.value;
                    setHours((h) => ({ start: h?.start ?? settings.workStart, end }));
                    if (/^\d{2}:\d{2}$/.test(end)) change({ workEnd: end });
                  }}
                />
              </div>
              {fieldError("workStart")}
              {fieldError("workEnd")}
            </div>
          </div>
          <div className="set-row">
            <div>
              <label className="row-t" htmlFor={f("tz")}>
                Time Zone
              </label>
              <p className="row-d">
                The zone the calendar shows its days and times in, and new events are made in.
                Events keep their own zone.
              </p>
            </div>
            <div className="row-acts">
              <select
                id={f("tz")}
                className="select"
                value={settings.timeZone ?? ""}
                onChange={(e) => {
                  change({ timeZone: e.target.value === "" ? null : e.target.value });
                }}
              >
                <option value="">
                  {`${app === "web" ? "Follow This Browser" : "Follow This Computer"} (${viewerZone()})`}
                </option>
                {zones.map((z) => (
                  <option key={z} value={z}>
                    {z}
                  </option>
                ))}
              </select>
              {fieldError("timeZone")}
            </div>
          </div>
          {error && (
            <p className="sync-error" role="alert">
              {error}
            </p>
          )}
        </section>
      </div>
    </>
  );
}
