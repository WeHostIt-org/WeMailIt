// Export As Calendar File (calendar-export-save-all.html, views 1 and 2, D1 to D11): one
// calendar's events, all of them or those with a day between two dates (a repeating event
// comes whole), as one .ics file made from WeMailIt's stored copy. The web client downloads
// it; the desktop app asks where to save with its own Save dialog (and works offline from
// the copy on the computer). The private-details warning is shown every time. On a phone it
// is a full-screen form with Cancel, the title and Export in the bar at the top (D11).

import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

import {
  ApiError,
  FieldsError,
  type CalendarExportRequestWire,
  type CalendarExportWire,
  type CalendarWire,
} from "../api/types.ts";
import { useBackStep } from "../layout/hooks.ts";
import { saveFile } from "../mail/saveFile.ts";
import { trapTab } from "../ui/focusTrap.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { clean, timeText } from "./calendarModel.ts";
import { exportedText, leftOutText, plannedExportName, syncedWords } from "./feedWords.ts";
import { writeErrorText } from "./writeHelpers.ts";

/** The export method of the client (web: a file to download; desktop: saved by the app). */
export type ExportCalendar = (
  calendarId: string,
  request: CalendarExportRequestWire,
) => Promise<CalendarExportWire>;

type Problem =
  | { kind: "empty"; dates: boolean; skipped: number }
  | { kind: "large" }
  | { kind: "invalid"; text: string }
  | { kind: "failed"; text: string };

export function ExportDialog({
  cal,
  exportCalendar,
  desktop,
  online,
  phone,
  zone,
  hour12,
  onClose,
  onDone,
}: {
  cal: CalendarWire;
  exportCalendar: ExportCalendar;
  /** The desktop app: saved with its own Save dialog, from the copy on this computer. */
  desktop: boolean;
  online: boolean;
  phone: boolean;
  /** The calendar time zone the days are in (IANA). */
  zone: string;
  hour12: boolean;
  onClose: () => void;
  /** Saved or downloaded: the toast's text. */
  onDone: (text: string) => void;
}) {
  const id = useId();
  const name = clean(cal.name) || "Calendar";
  const year = new Date().getFullYear();
  const [only, setOnly] = useState(false);
  const [from, setFrom] = useState(`${String(year)}-01-01`);
  const [to, setTo] = useState(`${String(year)}-12-31`);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);
  const alive = useRef(true);
  const tryAgain = useRef<HTMLButtonElement>(null);
  const fromInput = useRef<HTMLInputElement>(null);
  useEffect(
    () => () => {
      alive.current = false;
    },
    [],
  );
  // An error takes the focus to what fixes it: Try Again, or the first date.
  useEffect(() => {
    if (problem?.kind === "failed") tryAgain.current?.focus();
    else if (problem?.kind === "large") fromInput.current?.focus();
  }, [problem]);

  const datesBad =
    only && (!/^\d{4}-\d{2}-\d{2}$/.test(from) || !/^\d{4}-\d{2}-\d{2}$/.test(to) || to < from);
  // At most 10 years with the last day included (the server's rule): the day before the
  // same day 10 years on is the last.
  const tooFar =
    only &&
    !datesBad &&
    to >= `${String(Number(from.slice(0, 4)) + 10).padStart(4, "0")}${from.slice(4)}`;
  const offline = !online && !desktop;
  const can = !busy && !offline && !datesBad && !tooFar;
  const fileName = plannedExportName(name, only ? { from, to } : null);
  const synced = syncedWords(cal.lastSyncedAt, (d) => timeText(d, hour12), new Date());
  const source =
    desktop && !online
      ? `From the copy on this computer${synced ? `, last synced ${synced}` : ""}. You are not connected, so changes made since on other devices are not in it.`
      : `Made from WeMailIt’s copy${synced ? `, synced ${synced}` : ""}. Recently Deleted events and other calendars are not included.`;

  const run = async () => {
    setBusy(true);
    setProblem(null);
    try {
      const got = await exportCalendar(cal.id, only ? { from, to, timeZone: zone } : {});
      if (!alive.current) return;
      if (got.count === 0) {
        setProblem({ kind: "empty", dates: only, skipped: got.skipped });
        return;
      }
      if (got.kind === "saved") {
        // Cancel in the Save dialog: back here, nothing written, the dates can change.
        if (got.saved)
          onDone(exportedText(got.fileName, "saved", got.count, got.skipped, got.folder));
        return;
      }
      saveFile(new Blob([got.ics], { type: "text/calendar;charset=utf-8" }), got.fileName);
      onDone(exportedText(got.fileName, "downloaded", got.count, got.skipped));
    } catch (e) {
      if (!alive.current) return;
      if (e instanceof ApiError && e.status === 413) {
        setOnly(true);
        setProblem({ kind: "large" });
      } else if (e instanceof FieldsError && e.fields.length > 0)
        setProblem({ kind: "invalid", text: e.fields.map((f) => f.message).join(" ") });
      else if (e instanceof ApiError && e.status === 422)
        setProblem({ kind: "invalid", text: e.message });
      else setProblem({ kind: "failed", text: writeErrorText(e) });
    } finally {
      if (alive.current) setBusy(false);
    }
  };

  const title = `Export “${name}”`;
  const warnId = `${id}-warn`;
  const formId = `${id}-form`;
  const primary = busy ? "Exporting…" : desktop ? "Export…" : "Export";
  const submitProps = {
    type: "submit",
    form: formId,
    className: "btn btn-primary",
    disabled: !can && !busy,
    "aria-disabled": busy || undefined,
    "aria-busy": busy || undefined,
    title: offline ? "Needs A Connection" : undefined,
  } as const;
  const body = (
    <form
      id={formId}
      className="feed-form export-form"
      onSubmit={(e) => {
        e.preventDefault();
        if (can) void run();
      }}
    >
      <p className="dlg-text">
        Saves the events of this calendar as one calendar file (<code>.ics</code>) that other
        calendar programs can open.
      </p>
      <div className="radios" role="radiogroup" aria-label="Events">
        <label className="check">
          <input
            type="radio"
            name={`${id}-r`}
            checked={!only}
            disabled={busy}
            data-autofocus
            onChange={() => {
              setOnly(false);
              setProblem(null);
            }}
          />
          <span>
            All Events
            <span className="help">Every event in {name}, past and future.</span>
          </span>
        </label>
        <label className="check">
          <input
            type="radio"
            name={`${id}-r`}
            checked={only}
            disabled={busy}
            onChange={() => {
              setOnly(true);
              setProblem(null);
            }}
          />
          <span>
            Only These Dates
            <span className="help">
              Events with a day between these dates. A repeating event comes whole, with all its
              days.
            </span>
          </span>
        </label>
      </div>
      <div className="feed-grid export-dates">
        <div className="field">
          <label htmlFor={`${id}-f`}>From</label>
          <input
            id={`${id}-f`}
            ref={fromInput}
            className="input"
            type="date"
            value={from}
            disabled={!only || busy}
            aria-invalid={(only && datesBad) || undefined}
            onChange={(e) => {
              setFrom(e.target.value);
              setProblem(null);
            }}
          />
        </div>
        <div className="field">
          <label htmlFor={`${id}-t`}>To</label>
          <input
            id={`${id}-t`}
            className="input"
            type="date"
            value={to}
            min={from}
            disabled={!only || busy}
            aria-invalid={((datesBad || tooFar) && only) || undefined}
            aria-describedby={datesBad || tooFar ? `${id}-te` : undefined}
            onChange={(e) => {
              setTo(e.target.value);
              setProblem(null);
            }}
          />
          {(datesBad || tooFar) && (
            <p className="error" id={`${id}-te`}>
              <Icon name="alert" size="sm" />
              {tooFar
                ? "Choose dates at most 10 years apart."
                : "Choose a last day on or after the first."}
            </p>
          )}
        </div>
      </div>
      <p className="export-file">
        <Icon name="file" size="sm" />
        <span>
          File: <b>{fileName}</b>
          {desktop ? " · you choose where to save it" : " · saved by your browser"}
        </span>
      </p>
      <div id={warnId} className="callout warn">
        <Icon name="alert" />
        <div>
          <p>
            <b>The file holds everything in these events:</b> titles, places, notes, the people
            invited and their addresses, and meeting links. Anyone who has the file can read it; it
            is not protected.
          </p>
        </div>
      </div>
      <p className="help">
        {desktop && !online && <Icon name="cloudOff" size="sm" />} {source}
      </p>
      {busy && (
        <p className="help" role="status">
          <Icon name="loader" size="sm" className="spin" /> Making the file…
        </p>
      )}
      {problem?.kind === "empty" && (
        <div className="callout" role="status">
          <Icon name="info" />
          <div>
            <p>
              <b>
                {problem.skipped > 0
                  ? "No event could be exported."
                  : problem.dates
                    ? "No events between these dates."
                    : `${name} has no events to export.`}
              </b>{" "}
              {problem.skipped > 0 && `${leftOutText(problem.skipped)} `}
              Nothing was saved.
            </p>
          </div>
        </div>
      )}
      {problem?.kind === "large" && (
        <div className="callout bad" role="alert">
          <Icon name="alert" />
          <div>
            <p>
              <b>These events are more than WeMailIt exports at once (16 MB).</b> Choose fewer dates
              and export again; you can export the rest as a second file.
            </p>
          </div>
        </div>
      )}
      {problem?.kind === "invalid" && (
        <div className="callout bad" role="alert">
          <Icon name="alert" />
          <div>
            <p>{problem.text}</p>
          </div>
        </div>
      )}
      {problem?.kind === "failed" && (
        <div className="callout bad" role="alert">
          <Icon name="alert" />
          <div>
            <p>
              <b>The file could not be made.</b> {problem.text} Nothing was saved.
            </p>
            <div className="acts-row">
              <button
                ref={tryAgain}
                type="button"
                className="btn btn-secondary"
                disabled={!can}
                onClick={() => {
                  void run();
                }}
              >
                <Icon name="refresh" size="sm" />
                Try Again
              </button>
            </div>
          </div>
        </div>
      )}
      {/* On a phone Cancel and Export are in the bar at the top (D11). */}
      {!phone && (
        <div className="acts">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            Cancel
          </button>
          <button {...submitProps}>
            {!busy && <Icon name="download" size="sm" />}
            {primary}
          </button>
        </div>
      )}
    </form>
  );
  if (phone)
    return (
      <ExportPage
        title={title}
        describedBy={warnId}
        onClose={onClose}
        action={<button {...submitProps}>{primary}</button>}
      >
        {body}
      </ExportPage>
    );
  return (
    <Modal titleId={`${id}-h`} onClose={onClose} wide describedBy={warnId}>
      <h2 className="dlg-title" id={`${id}-h`} tabIndex={-1}>
        {title}
      </h2>
      {body}
    </Modal>
  );
}

/**
 * The phone's full-screen form (D11), like the event editor on a phone: a bar at the top
 * with Cancel at the left, the title, and the form's action at the right. The focus moves
 * in (to the form's first control) and back when it closes; Tab stays inside; Escape and
 * the phone's Back close it, as Cancel does.
 */
function ExportPage({
  title,
  describedBy,
  onClose,
  action,
  children,
}: {
  title: string;
  describedBy: string;
  onClose: () => void;
  action: ReactNode;
  children: ReactNode;
}) {
  const id = useId();
  const titleId = `${id}-title`;
  const page = useRef<HTMLDivElement>(null);
  const closeRef = useRef(onClose);
  useLayoutEffect(() => {
    closeRef.current = onClose;
  });
  useBackStep(true, () => {
    closeRef.current();
  });
  useLayoutEffect(() => {
    const before = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const box = page.current;
    (
      box?.querySelector<HTMLElement>("[data-autofocus]") ?? document.getElementById(titleId)
    )?.focus();
    return () => {
      if (before?.isConnected) before.focus();
    };
    // Only when the page opens.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return createPortal(
    <div
      ref={page}
      className="ev-page export-page"
      role="dialog"
      aria-modal="true"
      aria-labelledby={titleId}
      aria-describedby={describedBy}
      onKeyDown={(e) => {
        // Keys meant for the form never reach the calendar's shortcuts.
        e.stopPropagation();
        if (e.key === "Escape") {
          e.preventDefault();
          closeRef.current();
          return;
        }
        trapTab(e, page.current);
      }}
    >
      <header className="appbar ev-bar">
        <button
          type="button"
          className="btn btn-ghost tap"
          onClick={() => {
            closeRef.current();
          }}
        >
          Cancel
        </button>
        <h2 className="appbar-name ev-bar-title export-bar-title" id={titleId} tabIndex={-1}>
          {title}
        </h2>
        {action}
      </header>
      <div className="ev-scroll export-scroll">{children}</div>
    </div>,
    document.body,
  );
}
