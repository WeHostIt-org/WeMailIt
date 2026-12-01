// Reminders (design/mockups/calendar.html, "Reminder Notices And Settings"): notices in the
// corner of the window while WeMailIt is open, never a dialog. Snooze and Dismiss are kept
// by WeMailIt (the desktop app on this computer, the web app for the person on the
// server), so a reminder is shown once. Nothing runs while WeMailIt is closed: reminders
// due meanwhile are shown when it opens, marked Missed, for events not over yet. The
// browser's own notifications are used only when the person turned them on in
// Settings → Calendar and the browser already allows them; WeMailIt never asks the browser
// for that by itself.

import { useEffect, useEffectEvent, useId, useRef, useState } from "react";

import type { CalendarSettingsWire, ReminderWire } from "../api/types.ts";
import { isTauri } from "../engine.ts";
import { Icon } from "../ui/Icon.tsx";
import { useLinkState } from "../link/linkState.ts";
import type { CalendarWriter } from "./calendarClient.ts";
import { clean } from "./calendarModel.ts";
import { knownZone } from "./eventEdit.ts";
import {
  dueText,
  NOTICE_PLACE_MAX,
  NOTICE_TITLE_MAX,
  noticeText,
  notificationsAllowed,
  SNOOZE_CHOICES,
} from "./writeHelpers.ts";
import "./calendar.css";

/** How often the reminders are asked for (a request by itself: it never keeps a session). */
export const REMINDER_POLL_MS = 60_000;
/** How often the notices' times ("In 5 Minutes") are worked out again. */
const TICK_MS = 15_000;
/** Most notices shown at once; the rest are "N More". */
export const MAX_SHOWN = 5;
/** Reminders due this long before WeMailIt opened are still shown (the server's window). */
const LOOK_BACK_S = 7 * 86_400;
/** Asked for ahead of now, so a reminder shows on time between two polls. */
const LOOK_AHEAD_S = 120;
/** The longest snooze the server keeps (a week). */
export const MAX_SNOOZE_S = 7 * 86_400;

/** A short sound (no file): a soft tone made in the page. Never throws. */
function chime() {
  try {
    if (typeof window.AudioContext !== "function") return;
    const Ctx = window.AudioContext;
    const ctx = new Ctx();
    const osc = ctx.createOscillator();
    const gain = ctx.createGain();
    osc.frequency.value = 880;
    gain.gain.setValueAtTime(0.08, ctx.currentTime);
    gain.gain.exponentialRampToValueAtTime(0.0001, ctx.currentTime + 0.4);
    osc.connect(gain);
    gain.connect(ctx.destination);
    osc.start();
    osc.stop(ctx.currentTime + 0.4);
    osc.onended = () => {
      void ctx.close();
    };
  } catch {
    // No sound where the page may not play one.
  }
}

export interface RemindersProps {
  writer: CalendarWriter;
  online: boolean;
  /** Open the event in Calendar. */
  onOpen: (r: ReminderWire) => void;
  /** Counted up when Settings → Calendar was saved. */
  settingsRev?: number;
  hour12: boolean;
  zone: string;
  /** The desktop app: a new reminder flashes the taskbar button (never in the browser). */
  requestAttention?: (() => Promise<void>) | undefined;
  /** Tests: the clock (Unix seconds) and the poll. */
  now?: () => number;
  pollMs?: number;
}

/** The reminder notices in the corner of the window. */
export function Reminders({
  writer,
  online,
  onOpen,
  settingsRev = 0,
  hour12,
  zone,
  requestAttention,
  now: nowOf = () => Math.floor(Date.now() / 1000),
  pollMs = REMINDER_POLL_MS,
}: RemindersProps) {
  const id = useId();
  const [openedAt] = useState(nowOf);
  const [now, setNow] = useState(nowOf);
  const [items, setItems] = useState<ReminderWire[]>([]);
  const [gone, setGone] = useState<ReadonlySet<string>>(new Set());
  const [busy, setBusy] = useState<ReadonlySet<string>>(new Set());
  const [error, setError] = useState<string | null>(null);
  const [snooze, setSnooze] = useState<Record<string, string>>({});
  const [settings, setSettings] = useState<CalendarSettingsWire | null>(null);
  // What the polite live region says: each new reminder once, never as its time ticks.
  const [said, setSaid] = useState("");
  // The desktop app's lock (only inside its link gate).
  const locked = useLinkState()?.state?.state === "locked";
  const seen = useRef(new Set<string>());
  const stackRef = useRef<HTMLElement>(null);
  // Where F6 came from, to go back to with F6 again.
  const back = useRef<HTMLElement | null>(null);
  // Settings → Calendar → Time Zone: the times are said in the zone the calendar shows.
  const shown = settings?.timeZone && knownZone(settings.timeZone) ? settings.timeZone : null;
  const askZone = shown ?? zone;

  useEffect(() => {
    let live = true;
    writer.calendarSettings().then(
      (s) => {
        if (live) setSettings(s);
      },
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [writer, settingsRev]);

  const poll = useEffectEvent(() => {
    if (!online || locked) return;
    const at = nowOf();
    setNow(at);
    writer
      .reminders(
        {
          from: Math.max(at - LOOK_BACK_S, openedAt - LOOK_BACK_S),
          to: at + LOOK_AHEAD_S,
          timeZone: askZone,
        },
        { byItself: true },
      )
      .then(
        (list) => {
          setItems(list);
          setGone(new Set());
        },
        // A poll that fails keeps what is shown; the next one tries again.
        () => undefined,
      );
  });
  useEffect(() => {
    const first = window.setTimeout(poll, 0);
    const t = window.setInterval(poll, Math.max(1000, pollMs));
    return () => {
      window.clearTimeout(first);
      window.clearInterval(t);
    };
  }, [pollMs, online, askZone]);
  const tick = useEffectEvent(() => {
    setNow(nowOf());
  });
  useEffect(() => {
    const t = window.setInterval(tick, TICK_MS);
    return () => {
      window.clearInterval(t);
    };
  }, []);

  // Due now; reminders missed while WeMailIt was closed only for events not over yet. The
  // newest (the latest due) is on top.
  const due = items
    .filter((r) => !gone.has(r.key) && r.alarmAt <= now && (r.alarmAt >= openedAt || r.end > now))
    .sort((a, b) => b.alarmAt - a.alarmAt || b.start - a.start || a.key.localeCompare(b.key));
  const missed = (r: ReminderWire) => r.alarmAt < openedAt && !r.snoozed;

  // A new notice: said once by the polite live region, and the sound and the system
  // notification, once each, as set. Event text comes from the mail server (an outside
  // organizer may have chosen it): outside the page it is one short line of plain text.
  const announce = useEffectEvent(() => {
    // While the desktop app is locked nothing is said, sounded or notified; what is due
    // then is announced once it unlocks.
    if (locked) return;
    const fresh = due.filter((r) => !seen.current.has(r.key));
    for (const r of fresh) seen.current.add(r.key);
    if (fresh.length === 0) return;
    const at = nowOf();
    const words = fresh
      .slice(0, 3)
      .map((r) => `Reminder: ${clean(r.summary) || "No Title"}, ${dueText(r, at, hour12, shown)}.`);
    if (fresh.length > 3) words.push(`${String(fresh.length - 3)} More Reminders.`);
    setSaid(words.join(" "));
    if (requestAttention) void requestAttention();
    if (settings?.sound) chime();
    if (settings?.systemNotifications && notificationsAllowed())
      for (const r of fresh.slice(0, MAX_SHOWN)) {
        const place = noticeText(r.location, NOTICE_PLACE_MAX);
        try {
          new Notification(noticeText(r.summary, NOTICE_TITLE_MAX) || "No Title", {
            body: `Calendar Reminder · ${dueText(r, at, hour12, shown)}${place ? ` · ${place}` : ""}`,
            tag: `wemailit-reminder-${r.key}`,
          });
        } catch {
          // Some browsers allow notifications only from a service worker: the notice in the
          // window is enough.
        }
      }
  });
  const dueKeys = due.map((r) => r.key).join(",");
  useEffect(() => {
    announce();
  }, [dueKeys, locked]);

  // F6 moves to the notices (and F6 there goes back), as the mockup asks; only while a
  // notice is shown. The notices never take the focus by themselves.
  const onF6 = useEffectEvent((e: KeyboardEvent) => {
    if (e.key !== "F6" || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
    const stack = stackRef.current;
    if (!stack) return;
    e.preventDefault();
    if (stack.contains(document.activeElement)) {
      const to = back.current;
      back.current = null;
      if (to?.isConnected) to.focus();
      return;
    }
    back.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    stack.querySelector<HTMLElement>(".rem")?.focus();
  });
  useEffect(() => {
    const h = (e: KeyboardEvent) => {
      onF6(e);
    };
    document.addEventListener("keydown", h);
    return () => {
      document.removeEventListener("keydown", h);
    };
  }, []);

  // The web app's tab title says so while a reminder is shown (the newest).
  const first = due[0];
  const titleText = first
    ? `● ${noticeText(first.summary, NOTICE_TITLE_MAX) || "No Title"} ${dueText(first, now, hour12, shown)}`
    : "";
  useEffect(() => {
    if (isTauri() || !titleText) return;
    const before = document.title;
    document.title = titleText;
    return () => {
      document.title = before;
    };
  }, [titleText]);

  const drop = (keys: string[]) => {
    setGone((g) => new Set([...g, ...keys]));
  };
  const act = async (r: ReminderWire, action: "dismiss" | "snooze", until?: number) => {
    setBusy((b) => new Set(b).add(r.key));
    setError(null);
    try {
      await writer.setReminderState(r.eventId, r.occurrence, action, until ?? null);
      if (action === "dismiss" || until === undefined) drop([r.key]);
      else {
        // Snoozed: it comes back at `until` (and announces itself again then).
        seen.current.delete(r.key);
        setItems((list) =>
          list.map((x) => (x.key === r.key ? { ...x, alarmAt: until, snoozed: true } : x)),
        );
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy((b) => {
        const next = new Set(b);
        next.delete(r.key);
        return next;
      });
    }
  };
  const snoozeOf = (r: ReminderWire) => {
    const choice = snooze[r.key] ?? "5";
    const at = nowOf();
    if (choice === "start") return untilStart(r, at) ? r.start : at + 5 * 60;
    return at + Number(choice) * 60;
  };
  const dismissAll = async () => {
    for (const r of due) await act(r, "dismiss");
  };

  // The live region is always there, so what it is given is read out (once).
  const live = (
    <div className="visually-hidden" aria-live="polite" aria-atomic="true">
      {said}
    </div>
  );
  if (due.length === 0) return live;
  const list = due.slice(0, MAX_SHOWN);
  const more = due.length - list.length;
  return (
    <>
      {live}
      <section className="rem-stack" aria-label="Reminders" ref={stackRef}>
        {list.map((r) => {
          const heading = `${id}-${r.key}`;
          const choices = SNOOZE_CHOICES.filter((c) => c.value !== "start" || untilStart(r, now));
          return (
            <article key={r.key} className="rem" aria-labelledby={heading} tabIndex={-1}>
              <div className="rem-head">
                <Icon name="bell" />
                <h2 className="rem-title" id={heading}>
                  <bdi>{clean(r.summary) || "No Title"}</bdi>
                </h2>
              </div>
              {missed(r) && <span className="tag tag-amber">Missed While WeMailIt Was Closed</span>}
              <p className="rem-sub">{dueText(r, now, hour12, shown)}</p>
              {r.location && (
                <p className="rem-sub">
                  <bdi>{clean(r.location)}</bdi>
                </p>
              )}
              <p className="rem-sub">
                <bdi>{clean(r.calendarName) || "Calendar"}</bdi>
              </p>
              <div className="rem-acts">
                <select
                  className="select"
                  aria-label={`Snooze ${clean(r.summary) || "No Title"} For`}
                  value={choices.some((c) => c.value === snooze[r.key]) ? snooze[r.key] : "5"}
                  onChange={(e) => {
                    setSnooze((s) => ({ ...s, [r.key]: e.target.value }));
                  }}
                >
                  {choices.map((c) => (
                    <option key={c.value} value={c.value}>
                      {c.label}
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  className="btn btn-secondary"
                  disabled={busy.has(r.key)}
                  onClick={() => {
                    void act(r, "snooze", snoozeOf(r));
                  }}
                >
                  Snooze
                </button>
                <button
                  type="button"
                  className="btn btn-secondary"
                  disabled={busy.has(r.key)}
                  onClick={() => {
                    void act(r, "dismiss");
                  }}
                >
                  Dismiss
                </button>
                <button
                  type="button"
                  className="btn btn-ghost"
                  onClick={() => {
                    onOpen(r);
                  }}
                >
                  Open
                </button>
              </div>
            </article>
          );
        })}
        {(more > 0 || due.length > 1) && (
          <div className="rem-more">
            <span>{more > 0 ? `${String(more)} More` : `${String(due.length)} Reminders`}</span>
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() => {
                void dismissAll();
              }}
            >
              Dismiss All
            </button>
          </div>
        )}
        {error && (
          <p className="callout bad" role="alert">
            <Icon name="alert" />
            <span>{error}</span>
          </p>
        )}
      </section>
    </>
  );
}

/**
 * Whether "Until It Starts" can be offered: the event starts more than a minute from `at`,
 * and no more than a week (the longest snooze WeMailIt keeps).
 */
function untilStart(r: ReminderWire, at: number): boolean {
  return r.start > at + 60 && r.start - at <= MAX_SNOOZE_S;
}
