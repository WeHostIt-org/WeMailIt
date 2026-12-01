// The questions of moving events (design/mockups/calendar-next.html, view 7): which days
// of a repeating event, whether a meeting's people get the new time, which calendar,
// a meeting that cannot go to another account, and a move that stopped half way. The
// controller is `useEventMoves` (eventMoves.ts).

import { useId, useState } from "react";

import type { EventTransferWire, OccurrenceWire } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { clean, colorClass, titleOf } from "./calendarModel.ts";
import { ConflictDialog } from "./CalendarWrite.tsx";
import { movedOccurrence, whereText } from "./eventDrag.ts";
import { whenWords, type EventMoves, type MoveCalendar } from "./eventMoves.ts";

/** Every question of the move controller, and its words for screen readers. */
export function MoveDialogs({ moves }: { moves: EventMoves }) {
  const { ask, answers, busy, hour12, calendars } = moves;
  const calOf = (id: string) => calendars.find((c) => c.id === id);
  return (
    <>
      <div className="visually-hidden" role="status" aria-live="polite">
        {moves.announce}
      </div>
      {ask?.kind === "series" && (
        <MoveSeriesQuestion
          name={titleOf(ask.occ)}
          where={whereText(movedOccurrence(ask.occ, ask.change), hour12)}
          busy={busy}
          onCancel={answers.cancel}
          onChoose={answers.series}
        />
      )}
      {ask?.kind === "meeting" && (
        <MoveMeetingQuestion
          name={titleOf(ask.occ)}
          when={whenWords(ask.target, hour12)}
          people={ask.editor.fields?.attendees ?? []}
          undo={ask.undo}
          busy={busy}
          onCancel={answers.cancel}
          onEdit={answers.editFirst}
          onSend={answers.send}
        />
      )}
      {ask?.kind === "conflict" && (
        <ConflictDialog
          name={titleOf(ask.occ)}
          current={ask.current}
          mine={ask.fields}
          busy={busy}
          labels={{
            keep: "Cancel The Move",
            theirs: "Keep The Version There Now",
            mine: "Move It Anyway",
          }}
          onKeep={answers.close}
          onTheirs={answers.close}
          onMine={answers.anyway}
        />
      )}
      {ask?.kind === "pick" && (
        <CalendarPicker
          occ={ask.occ}
          mode={ask.mode}
          own={ask.own}
          people={ask.people}
          repeats={ask.repeats}
          calendars={calendars}
          busy={busy}
          onCancel={answers.close}
          onChoose={answers.chosen}
        />
      )}
      {ask?.kind === "cross" && (
        <CrossAccountDialog
          name={titleOf(ask.occ)}
          people={ask.people}
          account={calOf(ask.calendarId)?.email ?? ""}
          busy={busy}
          onClose={answers.close}
          onCopy={answers.copyWithoutPeople}
        />
      )}
      {ask?.kind === "half" && (
        <HalfDoneDialog
          name={ask.name}
          from={clean(ask.from?.name) || "its calendar"}
          to={clean(ask.to?.name) || "the other calendar"}
          why={ask.result.half ?? "not_removed"}
          busy={busy}
          onKeep={answers.close}
          onRemove={answers.removeAgain}
        />
      )}
    </>
  );
}

/** "Move A Repeating Event" (decision 3). */
export function MoveSeriesQuestion({
  name,
  where,
  busy,
  onCancel,
  onChoose,
}: {
  name: string;
  where: string;
  busy: boolean;
  onCancel: () => void;
  onChoose: (series: boolean) => void;
}) {
  const id = useId();
  const [series, setSeries] = useState(false);
  return (
    <Modal titleId={`${id}-t`} onClose={onCancel} role="alertdialog">
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        Move A Repeating Event
      </h2>
      <p className="dlg-text">
        <b>
          <bdi>{name}</bdi>
        </b>{" "}
        repeats. You moved this one to {where}.
      </p>
      <div className="radios ev-choices" role="radiogroup" aria-label="Move">
        <label className="check">
          <input
            type="radio"
            name={`${id}-s`}
            checked={!series}
            data-autofocus
            onChange={() => {
              setSeries(false);
            }}
          />
          <span>
            Only This One
            <span className="help">The other days stay where they are.</span>
          </span>
        </label>
        <label className="check">
          <input
            type="radio"
            name={`${id}-s`}
            checked={series}
            onChange={() => {
              setSeries(true);
            }}
          />
          <span>
            All Events In The Series
            <span className="help">
              Every day of the series moves the same way. Days changed on their own keep their own
              times.
            </span>
          </span>
        </label>
      </div>
      <div className="acts">
        <button type="button" className="btn btn-secondary" onClick={onCancel} disabled={busy}>
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-primary"
          disabled={busy}
          onClick={() => {
            onChoose(series);
          }}
        >
          {busy ? "Moving…" : "Move"}
        </button>
      </div>
    </Modal>
  );
}

/** "Send The New Time To N People?" (decision 4): nothing is sent without this choice. */
export function MoveMeetingQuestion({
  name,
  when,
  people,
  undo,
  busy,
  onCancel,
  onEdit,
  onSend,
}: {
  name: string;
  when: string;
  people: readonly string[];
  /** Undo of a move: the old time goes back to the people. */
  undo: boolean;
  busy: boolean;
  onCancel: () => void;
  onEdit: () => void;
  onSend: () => void;
}) {
  const id = useId();
  const n = people.length;
  const shown = people.slice(0, 4).map((p) => clean(p));
  const more = n - shown.length;
  return (
    <Modal titleId={`${id}-t`} onClose={onCancel} role="alertdialog">
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        Send The {undo ? "Old" : "New"} Time To {n === 1 ? "1 Person" : `${String(n)} People`}?
      </h2>
      <p className="dlg-text">
        You organise{" "}
        <b>
          <bdi>{name}</bdi>
        </b>
        . Moving it {undo ? "back " : ""}to {when} changes it for <bdi>{shown.join(", ")}</bdi>
        {more > 0 ? ` and ${String(more)} more` : ""}. They get the {undo ? "old" : "new"} time only
        if you choose Move And Send.
      </p>
      <div className="acts ev-acts-wrap">
        <button
          type="button"
          className="btn btn-ghost"
          onClick={onCancel}
          disabled={busy}
          data-autofocus
        >
          Cancel The Move
        </button>
        <button type="button" className="btn btn-secondary" onClick={onEdit} disabled={busy}>
          Edit The Message First
        </button>
        <button type="button" className="btn btn-primary" onClick={onSend} disabled={busy}>
          {busy ? "Moving…" : "Move And Send"}
        </button>
      </div>
    </Modal>
  );
}

/** Move To Calendar… / Copy To Calendar… / Copy To My Calendar… (decisions 5 to 7). */
export function CalendarPicker({
  occ,
  mode: asked,
  own,
  people,
  repeats,
  calendars,
  busy,
  onCancel,
  onChoose,
}: {
  occ: OccurrenceWire;
  mode: "move" | "copy";
  own: boolean;
  people: boolean;
  repeats: boolean;
  calendars: readonly MoveCalendar[];
  busy: boolean;
  onCancel: () => void;
  onChoose: (calendarId: string, mode: "move" | "copy") => void;
}) {
  const id = useId();
  // Someone else's event can only be copied (as your own).
  const mode = own ? "copy" : asked;
  const why = (c: MoveCalendar): string | null => {
    if (c.id === occ.calendarId) return "Its Calendar Now";
    if (c.readOnly) return "Read Only";
    if (mode === "move" && people && c.accountId !== occ.accountId) return "Not for meetings";
    return null;
  };
  const [chosen, setChosen] = useState<string | null>(
    () => calendars.find((c) => why(c) === null)?.id ?? null,
  );
  const accounts = [...new Set(calendars.map((c) => c.accountId))];
  const title = own
    ? "Copy To My Calendar"
    : mode === "move"
      ? "Move To Calendar"
      : "Copy To Calendar";
  return (
    <Modal titleId={`${id}-t`} onClose={onCancel}>
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        {title}
      </h2>
      <p className="dlg-text">
        <b>
          <bdi>{titleOf(occ)}</bdi>
        </b>
        {repeats
          ? mode === "move"
            ? " repeats: moving it moves the whole series."
            : " repeats: the copy repeats the same way."
          : ""}
        {own
          ? " You cannot change it, but you can keep your own copy. The copy does not follow later changes and is not a meeting invitation."
          : mode === "copy"
            ? " The copy is a new event of its own, without the people invited."
            : ""}
      </p>
      <div className="mv-cals" role="radiogroup" aria-label="Calendar">
        {accounts.map((a) => (
          <fieldset key={a} className="mv-acct">
            <legend>
              <bdi>{calendars.find((c) => c.accountId === a)?.email || "Mail Account"}</bdi>
            </legend>
            {calendars
              .filter((c) => c.accountId === a)
              .map((c) => {
                const no = why(c);
                return (
                  <label
                    key={c.id}
                    className={`check mv-cal ${colorClass(c.colorIndex)}${no ? " off" : ""}`}
                  >
                    <input
                      type="radio"
                      name={`${id}-c`}
                      checked={chosen === c.id}
                      disabled={no !== null || busy}
                      onChange={() => {
                        setChosen(c.id);
                      }}
                    />
                    <span className="mv-dot" aria-hidden="true" />
                    <span>
                      <bdi>{clean(c.name) || "Calendar"}</bdi>
                      {no && <span className="help"> ({no})</span>}
                    </span>
                  </label>
                );
              })}
          </fieldset>
        ))}
      </div>
      {mode === "move" && (repeats || people) && (
        <div className="callout" role="note">
          <Icon name="info" size="sm" />
          <p>
            {repeats
              ? "Moving to another calendar moves the whole series and all its changed occurrences. "
              : ""}
            {people
              ? "Other people in the meeting are not told: nothing about the meeting changes for them. A meeting moves only within its account."
              : ""}
          </p>
        </div>
      )}
      <div className="acts">
        <button type="button" className="btn btn-secondary" onClick={onCancel} disabled={busy}>
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-primary"
          disabled={busy || chosen === null}
          onClick={() => {
            if (chosen) onChoose(chosen, mode);
          }}
        >
          {busy ? (mode === "move" ? "Moving…" : "Copying…") : mode === "move" ? "Move" : "Copy"}
        </button>
      </div>
    </Modal>
  );
}

/** "This Meeting Cannot Move To Another Account" (decision 6). */
export function CrossAccountDialog({
  name,
  people,
  account,
  busy,
  onClose,
  onCopy,
}: {
  name: string;
  people: number;
  account: string;
  busy: boolean;
  onClose: () => void;
  onCopy: () => void;
}) {
  const id = useId();
  return (
    <Modal titleId={`${id}-t`} onClose={onClose} role="alertdialog">
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        This Meeting Cannot Move To Another Account
      </h2>
      <p className="dlg-text">
        <b>
          <bdi>{name}</bdi>
        </b>{" "}
        has {people === 1 ? "a person" : "people"} invited. In{" "}
        <bdi>{account || "the other account"}</bdi> their answers would no longer reach you. You can
        copy it there as your own event without people instead.
      </p>
      <div className="acts">
        <button
          type="button"
          className="btn btn-secondary"
          onClick={onClose}
          disabled={busy}
          data-autofocus
        >
          Close
        </button>
        <button type="button" className="btn btn-primary" onClick={onCopy} disabled={busy}>
          {busy ? "Copying…" : "Copy Without People"}
        </button>
      </div>
    </Modal>
  );
}

const HALF_WHY: Record<NonNullable<EventTransferWire["half"]>, string> = {
  not_removed: "The original could not be removed, so it is still there.",
  original_changed:
    "The original was changed on the mail server meanwhile, so it was kept. Look at both copies before removing one.",
  removal_unanswered:
    "The mail server did not answer when the original was removed: it may still be there.",
  not_checked: "The new copy could not be read back to check it, so the original was kept.",
};

/** "Copied To X, But Not Removed From Y" (a move that stopped half way). */
export function HalfDoneDialog({
  name,
  from,
  to,
  why,
  busy,
  onKeep,
  onRemove,
}: {
  name: string;
  from: string;
  to: string;
  why: NonNullable<EventTransferWire["half"]>;
  busy: boolean;
  onKeep: () => void;
  onRemove: () => void;
}) {
  const id = useId();
  return (
    <Modal titleId={`${id}-t`} onClose={onKeep} role="alertdialog">
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        Copied To <bdi>{to}</bdi>, But Not Removed From <bdi>{from}</bdi>
      </h2>
      <p className="dlg-text">
        <b>
          <bdi>{name}</bdi>
        </b>{" "}
        is now in both calendars. Nothing was lost. {HALF_WHY[why]} Removing it from{" "}
        <bdi>{from}</bdi> keeps a copy under Recently Deleted, as a delete does.
      </p>
      <div className="acts">
        <button
          type="button"
          className="btn btn-secondary"
          onClick={onKeep}
          disabled={busy}
          data-autofocus
        >
          Keep Both
        </button>
        <button type="button" className="btn btn-primary" onClick={onRemove} disabled={busy}>
          {busy ? "Removing…" : "Try Removing It Again"}
        </button>
      </div>
    </Modal>
  );
}
