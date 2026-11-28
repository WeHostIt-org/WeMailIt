/**
 * The vacation reply's bar above the message list and its Undo note
 * (design/mockups/vacation-reply.html, views 2 and 5). The bar cannot be closed while the
 * reply is on: forgetting it is on is the common mistake. A reply that could not be
 * checked shows a bar too (with Retry), never nothing. A reply in a script made elsewhere
 * is only shown (Show opens Settings, which shows it read-only).
 *
 * Wide windows: one line across the list and the reading pane, **Edit** then **Turn
 * Off**. The phone: the bold line, the text below it, then **Turn Off** and **Edit** as
 * touch buttons.
 */

import { useEffect, useRef } from "react";

import { Icon } from "../ui/Icon.tsx";
import { barWords } from "./vacationModel.ts";
import type { VacationSummary } from "./vacationSummary.ts";

export interface VacationBarsProps {
  summary: VacationSummary;
  /** The account whose mail is shown; undefined (the unified views): every account. */
  accountId: string | undefined;
  /** Edit: Settings → Vacation Reply for that account. */
  onEdit: (accountId: string) => void;
  /** The phone: two lines with touch buttons. */
  phone?: boolean | undefined;
  /** Tests: the time (else the summary's). */
  now?: Date | undefined;
}

interface Bar {
  accountId: string;
  address: string;
  icon: "away" | "alert";
  lead: string;
  text: string;
  /** Turn Off; else Retry (could not be checked) or Show (made elsewhere). */
  act: "turnOff" | "retry" | "show";
}

/** The bars for the accounts shown whose reply is on, ended, unknown or set elsewhere. */
export function VacationBars({ summary, accountId, onEdit, phone, now }: VacationBarsProps) {
  const at = now ?? summary.now;
  const root = useRef<HTMLDivElement>(null);
  const focused = useRef(0);
  const wanted = summary.focus;

  // After Undo, focus goes back to that account's Turn Off.
  useEffect(() => {
    if (wanted?.target !== "turnOff" || wanted.n === focused.current) return;
    const button = root.current?.querySelector<HTMLElement>(
      `[data-vac-turnoff="${CSS.escape(wanted.accountId)}"]`,
    );
    if (!button) return;
    focused.current = wanted.n;
    button.focus();
  });

  const bars: Bar[] = [];
  for (const v of summary.views) {
    if (accountId !== undefined && v.accountId !== accountId) continue;
    if (!v.editable) {
      // A reply in a script made elsewhere: changed where it was made.
      if (!v.found) continue;
      bars.push({
        accountId: v.accountId,
        address: v.mainAddress,
        icon: "away",
        lead: "A Vacation Reply Is Set Elsewhere",
        text: `It is in the filter script “${v.madeElsewhere?.scriptName ?? ""}”. Change it where it was made.`,
        act: "show",
      });
      continue;
    }
    const words = barWords(v, at);
    if (!words) continue;
    bars.push({
      accountId: v.accountId,
      address: v.mainAddress,
      icon: words.ended ? "alert" : "away",
      lead: words.lead,
      text: words.text,
      act: "turnOff",
    });
  }
  for (const u of summary.unknown) {
    if (accountId !== undefined && u.accountId !== accountId) continue;
    bars.push({
      accountId: u.accountId,
      address: u.address,
      icon: "alert",
      lead: "Vacation Reply Could Not Be Checked",
      text: `${u.reason} It may be on. WeMailIt tries again by itself.`,
      act: "retry",
    });
  }
  if (bars.length === 0) return null;
  // On the phone the address is left out when it is plain which account is meant.
  const named = !phone || (accountId === undefined && bars.length > 1);

  return (
    <div className="vac-bars" ref={root}>
      {bars.map((b) => {
        const saving = summary.busy === b.accountId;
        const checking = summary.checking.includes(b.accountId);
        const edit = (
          <button
            key="edit"
            type="button"
            className={phone ? "btn btn-ghost vac-bar-link" : "link-btn"}
            onClick={() => {
              onEdit(b.accountId);
            }}
          >
            {b.act === "show" ? "Show" : "Edit"}
          </button>
        );
        const main =
          b.act === "show" ? null : b.act === "retry" ? (
            <button
              key="main"
              type="button"
              className="btn btn-secondary"
              aria-disabled={checking ? true : undefined}
              onClick={() => {
                if (!checking) summary.retry(b.accountId);
              }}
            >
              {checking ? (
                <Icon name="loader" size="sm" className="spin" />
              ) : (
                <Icon name="refresh" size="sm" />
              )}
              Retry
            </button>
          ) : (
            <button
              key="main"
              type="button"
              className="btn btn-secondary"
              data-vac-turnoff={b.accountId}
              aria-disabled={saving ? true : undefined}
              onClick={() => {
                if (!saving) summary.turnOff(b.accountId);
              }}
            >
              {saving && <Icon name="loader" size="sm" className="spin" />}
              Turn Off
            </button>
          );
        return (
          <div
            key={b.accountId}
            className={`vac-bar${phone ? " vac-bar--phone" : ""}`}
            role="region"
            aria-label={`Vacation Reply For ${b.address}`}
          >
            <Icon name={b.icon} />
            {phone ? (
              <p className="vac-bar-text">
                <strong>{b.lead}</strong>
                <br />
                {named ? `For ${b.address}. ` : ""}
                {b.text}
              </p>
            ) : (
              <p className="vac-bar-text">
                <strong>{b.lead}</strong> for {b.address}. {b.text}
              </p>
            )}
            <div className="vac-bar-acts">{phone ? [main, edit] : [edit, main]}</div>
          </div>
        );
      })}
    </div>
  );
}

/**
 * The note after Turn Off (with Undo for 10 seconds) or after Undo. Its words are in a
 * live region of their own, beside the buttons; focus moves to Undo after Turn Off.
 */
export function VacationNote({ summary }: { summary: VacationSummary }) {
  const note = summary.note;
  const undoButton = useRef<HTMLButtonElement>(null);
  const focused = useRef(0);
  const wanted = summary.focus;
  useEffect(() => {
    if (wanted?.target !== "undo" || wanted.n === focused.current || !undoButton.current) return;
    focused.current = wanted.n;
    undoButton.current.focus();
  });
  return (
    <div className="vac-note-slot">
      {/* The live region stays, empty, between notes, so each new text is announced. */}
      <div className={note ? `toast vac-note${note.tone === "bad" ? " warn" : ""}` : undefined}>
        {note && <Icon name={note.tone === "bad" ? "alert" : "checkCircle"} />}
        <p className="vac-note-text" role="status" aria-live="polite">
          {note?.text ?? ""}
        </p>
        {note && (
          <span className="vac-note-acts">
            {note.undo && (
              <button
                type="button"
                className="btn btn-ghost"
                ref={undoButton}
                onClick={summary.undo}
              >
                Undo
              </button>
            )}
            <button
              type="button"
              className="icon-btn"
              aria-label="Dismiss"
              onClick={summary.dismiss}
            >
              <Icon name="x" size="sm" />
            </button>
          </span>
        )}
      </div>
    </div>
  );
}
