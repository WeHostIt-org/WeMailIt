// The questions of moving events (design/mockups/calendar-next.html, view 7): which days
// of a repeating event, whether a meeting's people get the new time, which calendar,
// a meeting that cannot go to another account, and a move that stopped half way. The
// controller is `useEventMoves` (eventMoves.ts).

import { useId, useState, type ReactNode } from "react";

import type { EventHalfDone, OccurrenceWire, OpenTransferWire } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { clean, colorClass, dayTitle, titleOf } from "./calendarModel.ts";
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
          blocked={ask.blocked}
          after={ask.after}
          afterReason={ask.afterReason}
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
          mismatch={ask.mismatch}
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
          transfer={ask.transfer}
          from={clean(calOf(ask.transfer.fromCalendarId)?.name) || "its old calendar"}
          to={clean(calOf(ask.transfer.toCalendarId)?.name) || "the other calendar"}
          busy={busy}
          onKeep={answers.keepBoth}
          onCheck={answers.checkAgain}
          onRemove={answers.removeOriginal}
          onClose={answers.close}
        />
      )}
    </>
  );
}

/** Which days of a repeating event a change is for. */
export type SeriesChoice = "one" | "after" | "series";

/** "Move A Repeating Event" (decision 3). */
export function MoveSeriesQuestion({
  name,
  where,
  blocked = null,
  after = false,
  afterReason = null,
  busy,
  onCancel,
  onChoose,
}: {
  name: string;
  where: string;
  /**
   * Why All Events In The Series (and This One And All After It) is not offered for this
   * change (review H2), or null.
   */
  blocked?: string | null;
  /** This One And All After It is offered (a later day of a series without people). */
  after?: boolean;
  /** Why This One And All After It is not offered (a meeting), or null. */
  afterReason?: string | null;
  busy: boolean;
  onCancel: () => void;
  onChoose: (which: SeriesChoice) => void;
}) {
  const id = useId();
  const [which, setWhich] = useState<SeriesChoice>("one");
  const offered = (w: SeriesChoice) => w === "one" || (!blocked && (w === "series" || after));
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
      {blocked && (
        <div className="callout" role="note">
          <Icon name="info" size="sm" />
          <p>{blocked}</p>
        </div>
      )}
      {!blocked && afterReason && (
        <div className="callout" role="note">
          <Icon name="info" size="sm" />
          <p>{afterReason}</p>
        </div>
      )}
      <SeriesChoices
        group={`${id}-s`}
        label="Move"
        which={which}
        after={offered("after")}
        series={offered("series")}
        verb="moves"
        onChange={setWhich}
      />
      <div className="acts">
        <button type="button" className="btn btn-secondary" onClick={onCancel} disabled={busy}>
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-primary"
          disabled={busy}
          onClick={() => {
            onChoose(offered(which) ? which : "one");
          }}
        >
          {busy ? "Moving…" : "Move"}
        </button>
      </div>
    </Modal>
  );
}

/**
 * The three choices of a repeating event, in the mockup's order: Only This One, This One
 * And All After It, All Events In The Series (each only where it is offered). Used when
 * moving; the editor's Save asks with its own choices (`CalendarWrite.tsx`).
 */
export function SeriesChoices({
  group,
  label,
  which,
  after,
  series,
  verb,
  onChange,
}: {
  group: string;
  label: string;
  which: SeriesChoice;
  after: boolean;
  series: boolean;
  /** "moves" or "changes". */
  verb: string;
  onChange: (which: SeriesChoice) => void;
}) {
  const choices: { w: SeriesChoice; title: string; help: string }[] = [
    { w: "one", title: "Only This One", help: "The other days stay where they are." },
    ...(after
      ? [
          {
            w: "after" as const,
            title: "This One And All After It",
            help: `From this day on, the series ${verb} the same way. Earlier ones stay as they are.`,
          },
        ]
      : []),
    ...(series
      ? [
          {
            w: "series" as const,
            title: "All Events In The Series",
            help: `Every day of the series ${verb} the same way. Days changed on their own keep their own times.`,
          },
        ]
      : []),
  ];
  return (
    <div className="radios ev-choices" role="radiogroup" aria-label={label}>
      {choices.map((c, i) => (
        <label className="check" key={c.w}>
          <input
            type="radio"
            name={group}
            checked={which === c.w}
            {...(i === 0 ? { "data-autofocus": true } : {})}
            onChange={() => {
              onChange(c.w);
            }}
          />
          <span>
            {c.title}
            <span className="help">{c.help}</span>
          </span>
        </label>
      ))}
    </div>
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
        You organize{" "}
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
          Edit The Event First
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

/** Why the move stopped, as recorded (said only as far as it is known). */
const HALF_WHY: Record<EventHalfDone, string> = {
  not_removed: "The mail server did not remove the original.",
  original_changed:
    "The original was changed on the mail server after it was read, so it was not removed.",
  removal_unanswered: "The mail server did not answer when the original was being removed.",
  not_checked: "The new copy could not be read back to check it, so the original was not removed.",
  copy_differs:
    "The new copy read back is not the same as the event sent, so the original was not removed.",
  copy_unanswered: "The mail server did not answer when the new copy was being saved.",
  move_unanswered: "The mail server did not answer when the event was being moved.",
  interrupted: "WeMailIt was closed while the event was being moved.",
  original_gone:
    "The original is no longer in the calendar: it was deleted or moved elsewhere meanwhile.",
};

/** Why a split stopped, where the wording differs from a move's. */
const SPLIT_WHY: Partial<Record<EventHalfDone, string>> = {
  original_changed:
    "The original series was changed elsewhere after it was read, so WeMailIt did not end it.",
  removal_unanswered: "The mail server did not answer when the original series was being ended.",
  copy_unanswered: "The mail server did not answer when the new series was being saved.",
  copy_differs:
    "The new series read back is not the same as the one sent, so the original was not ended.",
  not_checked: "The new series could not be read back to check it, so the original was not ended.",
  original_gone:
    "The original series is no longer in the calendar: it was deleted or moved elsewhere meanwhile, so this is not a split.",
  interrupted: "WeMailIt was closed while the series was being split.",
};

/**
 * A move that ended half done, without an answer, or stopped between its steps (review
 * M5): what was read just now and why it stopped, nothing more. Remove The Original only
 * when the server offers it (the copy was compared and the original is unchanged); Check
 * Again reads both calendars; Keep Both (Leave It As It Is) forgets the move as it is.
 */
export function HalfDoneDialog({
  transfer,
  from,
  to,
  busy,
  onKeep,
  onCheck,
  onRemove,
  onClose,
}: {
  transfer: OpenTransferWire;
  from: string;
  to: string;
  busy: boolean;
  onKeep: () => void;
  onCheck: () => void;
  onRemove: () => void;
  onClose: () => void;
}) {
  const id = useId();
  const name = (
    <b>
      <bdi>{clean(transfer.summary) || "The event"}</bdi>
    </b>
  );
  const both = transfer.place === "both";
  const remove = both && transfer.canRemove;
  if (typeof transfer.splitAt === "number")
    return (
      <SplitHalfDone
        transfer={transfer}
        name={name}
        calendar={from}
        busy={busy}
        onKeep={onKeep}
        onCheck={onCheck}
        onRemove={onRemove}
        onClose={onClose}
      />
    );
  const title = {
    both: (
      <>
        In <bdi>{to}</bdi> And Still In <bdi>{from}</bdi>
      </>
    ),
    target_only: (
      <>
        Moved To <bdi>{to}</bdi>
      </>
    ),
    source_only: (
      <>
        Still In <bdi>{from}</bdi>
      </>
    ),
    neither: <>Not Found In Either Calendar</>,
    unknown: <>The Move Is Not Known Yet</>,
  }[transfer.place];
  const where = {
    both: (
      <>
        {name} is in both <bdi>{to}</bdi> and <bdi>{from}</bdi>.
      </>
    ),
    target_only: (
      <>
        {name} is in <bdi>{to}</bdi> and no longer in <bdi>{from}</bdi>: the move happened. Check
        Again finishes it.
      </>
    ),
    source_only: (
      <>
        {name} is still in <bdi>{from}</bdi> and not in <bdi>{to}</bdi>: it did not move.
      </>
    ),
    neither: (
      <>
        {name} was found in neither <bdi>{from}</bdi> nor <bdi>{to}</bdi> just now.
      </>
    ),
    unknown: (
      <>
        WeMailIt could not read <bdi>{from}</bdi> and <bdi>{to}</bdi> just now, so where {name} is
        is not known.
      </>
    ),
  }[transfer.place];
  return (
    <Modal titleId={`${id}-t`} onClose={onClose} role="alertdialog">
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        {title}
      </h2>
      <p className="dlg-text">
        {where} {HALF_WHY[transfer.why]}
        {both && !transfer.canRemove
          ? " Look at both before removing one: the copy was not checked, or the original changed."
          : ""}
      </p>
      {transfer.deletedId && (
        <p className="dlg-text">
          A copy of the original is kept under Recently Deleted until this is settled, because the
          move is not finished. Once the move is finished it is no longer kept.
        </p>
      )}
      <div className="acts ev-acts-wrap">
        <button
          type="button"
          className="btn btn-ghost"
          onClick={onClose}
          disabled={busy}
          data-autofocus
        >
          Later
        </button>
        <button type="button" className="btn btn-secondary" onClick={onCheck} disabled={busy}>
          {busy ? "Checking…" : "Check Again"}
        </button>
        <button
          type="button"
          className={remove ? "btn btn-secondary" : "btn btn-primary"}
          onClick={onKeep}
          disabled={busy}
        >
          {both ? "Keep Both" : "Leave It As It Is"}
        </button>
        {remove && (
          <button type="button" className="btn btn-primary" onClick={onRemove} disabled={busy}>
            {busy ? "Removing…" : "Remove The Original"}
          </button>
        )}
      </div>
    </Modal>
  );
}

/**
 * A series split (This One And All After It) that is not finished: the new series from the
 * day is written, and the original may still have those days. Finish The Split ends the
 * original before the day (offered only when the server says it is safe); nothing is
 * removed for good.
 */
function SplitHalfDone({
  transfer,
  name,
  calendar,
  busy,
  onKeep,
  onCheck,
  onRemove,
  onClose,
}: {
  transfer: OpenTransferWire;
  name: ReactNode;
  calendar: string;
  busy: boolean;
  onKeep: () => void;
  onCheck: () => void;
  onRemove: () => void;
  onClose: () => void;
}) {
  const id = useId();
  const both = transfer.place === "both";
  const finish = both && transfer.canRemove;
  const gone = transfer.why === "original_gone";
  // Frame seconds: the series' own wall-clock day written as if it were UTC (review M3).
  const at = new Date((transfer.splitAt ?? 0) * 1000);
  const day = dayTitle(
    new Date(at.getUTCFullYear(), at.getUTCMonth(), at.getUTCDate()),
    new Date(),
  );
  const title = {
    both: <>The Split Is Not Finished</>,
    target_only: gone ? <>The Original Series Is Gone</> : <>The Split Happened</>,
    source_only: <>The Series Was Not Split</>,
    neither: <>Not Found In The Calendar</>,
    unknown: <>The Split Is Not Known Yet</>,
  }[transfer.place];
  const where = {
    both: (
      <>
        {name} has a new series from {day} on, and the original series still has those days too, so
        they show twice in <bdi>{calendar}</bdi>.
      </>
    ),
    target_only: gone ? (
      <>
        {name} has a new series from {day} on in <bdi>{calendar}</bdi>, but the original series is
        not there any more.
      </>
    ) : (
      <>
        {name} has a new series from {day} on, and the original ends before that day as the split
        ended it: the split happened. Check Again finishes it.
      </>
    ),
    source_only: (
      <>
        {name} is as it was in <bdi>{calendar}</bdi>: the new series from {day} is not there.
      </>
    ),
    neither: (
      <>
        Neither the original series of {name} nor the new one was found in <bdi>{calendar}</bdi>{" "}
        just now.
      </>
    ),
    unknown: (
      <>
        WeMailIt could not read <bdi>{calendar}</bdi> just now, so whether {name} was split is not
        known.
      </>
    ),
  }[transfer.place];
  return (
    <Modal titleId={`${id}-t`} onClose={onClose} role="alertdialog">
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        {title}
      </h2>
      <p className="dlg-text">
        {where} {SPLIT_WHY[transfer.why] ?? HALF_WHY[transfer.why]}
        {both && !transfer.canRemove
          ? " Look at both before changing either: the new series was not checked, or the original changed."
          : ""}
      </p>
      {transfer.deletedId && (
        <p className="dlg-text">
          {gone
            ? "A copy of the series as it was is under Recently Deleted. Leave It As It Is keeps it there, to put back."
            : "A copy of the series as it was is kept under Recently Deleted until this is settled."}
        </p>
      )}
      <div className="acts ev-acts-wrap">
        <button
          type="button"
          className="btn btn-ghost"
          onClick={onClose}
          disabled={busy}
          data-autofocus
        >
          Later
        </button>
        <button type="button" className="btn btn-secondary" onClick={onCheck} disabled={busy}>
          {busy ? "Checking…" : "Check Again"}
        </button>
        <button
          type="button"
          className={finish ? "btn btn-secondary" : "btn btn-primary"}
          onClick={onKeep}
          disabled={busy}
        >
          {both ? "Keep Both" : "Leave It As It Is"}
        </button>
        {finish && (
          <button type="button" className="btn btn-primary" onClick={onRemove} disabled={busy}>
            {busy ? "Finishing…" : "Finish The Split"}
          </button>
        )}
      </div>
    </Modal>
  );
}
