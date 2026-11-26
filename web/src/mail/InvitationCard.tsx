// Calendar round three (design/mockups/calendar.html, the mail view): the card above a
// message that carries an invitation (a `text/calendar` part). Opening the message only
// reads it: nothing is answered, sent, added or removed until a button here is pressed.
// Every text of the invitation (title, place, names, addresses, the comment) is shown as
// text, never as HTML and never as a link.

import { useEffect, useId, useRef, useState, type ReactNode } from "react";

import {
  FieldsError,
  type AnswerChoice,
  type InvitationActionWire,
  type InvitationAnswerRequestWire,
  type InvitationChangeRequestWire,
  type InvitationWire,
  type MyAnswer,
} from "../api/types.ts";
import { useCalendarNav, useInvitationClient } from "../calendar/calendarClient.ts";
import {
  clean,
  dayTitle,
  hour12Of,
  plural,
  timeRangeText,
  viewerZone,
} from "../calendar/calendarModel.ts";
import { dateWords, wallText, withoutControls } from "../calendar/eventEdit.ts";
import { addedOf, replyStateOf, replyText } from "../calendar/meetingWords.ts";
import { writeErrorText } from "../calendar/writeHelpers.ts";
import { Icon, type IconName } from "../ui/Icon.tsx";
import { shownConflicts, tileDay } from "./invitationDays.ts";
import "./invitation.css";

const MONTHS_SHORT = [
  "Jan",
  "Feb",
  "Mar",
  "Apr",
  "May",
  "Jun",
  "Jul",
  "Aug",
  "Sep",
  "Oct",
  "Nov",
  "Dec",
] as const;
const WEEKDAYS_SHORT = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"] as const;

const ANSWERS: readonly { answer: AnswerChoice; label: string; icon: IconName }[] = [
  { answer: "accepted", label: "Accept", icon: "check" },
  { answer: "tentative", label: "Tentative", icon: "helpCircle" },
  { answer: "declined", label: "Decline", icon: "x" },
];

const ANSWERED: Record<AnswerChoice, { text: string; icon: IconName; tone: string }> = {
  accepted: { text: "You Accepted", icon: "checkCircle", tone: "acc" },
  tentative: { text: "You Answered Tentative", icon: "helpCircle", tone: "tent" },
  declined: { text: "You Declined", icon: "xCircle", tone: "dec" },
};

const REPLY_WORDS: Record<MyAnswer, string> = {
  accepted: "Accepted",
  tentative: "Answered Tentative",
  declined: "Declined",
  needs_action: "Has Not Answered",
};

/**
 * The card as the server sends it. `senderVerified` and `outdated` are newer fields, read
 * defensively: missing means the older behaviour (sender taken as verified, not outdated).
 */
export type InvitationView = InvitationWire & {
  /** False: the mail server did not confirm the sender (Update and Remove ask first). */
  senderVerified?: boolean | null;
  /** True: your calendar has a newer version than this invitation (no answer here). */
  outdated?: boolean | null;
};

type Note = { tone: "info" | "ok" | "warn" | "bad"; icon: IconName; text: string };

const isAnswer = (a: MyAnswer | null | undefined): a is AnswerChoice =>
  a === "accepted" || a === "tentative" || a === "declined";

function organizerName(inv: InvitationWire): string {
  return clean(inv.organizer.name ?? "") || clean(inv.organizer.address ?? "") || "the organizer";
}

function whenText(
  x: Pick<InvitationWire, "start" | "end" | "allDay" | "startDate" | "endDate">,
  now: Date,
  hour12: boolean,
): string {
  if (x.allDay) {
    const first = x.startDate ?? "";
    const last = x.endDate ?? first;
    if (!first) return "All Day";
    return first === last
      ? `${dateWords(first)}, All Day`
      : `${dateWords(first)} – ${dateWords(last)}, All Day`;
  }
  const range = timeRangeText(x.start, x.end, hour12);
  return range.includes(" – ") ? range : `${dayTitle(new Date(x.start * 1000), now)}, ${range}`;
}

/** The organizer's own time, when their zone is not the viewer's. */
function organizerTime(inv: InvitationWire, zone: string): string | null {
  const tz = inv.timeZone;
  if (!tz || tz === zone || inv.allDay) return null;
  try {
    const a = wallText(inv.start, tz);
    const b = wallText(inv.end, tz);
    const range = a.date === b.date ? `${a.time}–${b.time}` : `${a.time} – ${b.date} ${b.time}`;
    return `${range} ${tz}, the organizer's time`;
  } catch {
    return null;
  }
}

/** The card's state after an action, as the person reads it. */
function actionNote(
  result: InvitationActionWire,
  action: "answer" | "update" | "remove",
  inv: InvitationWire,
  answer: AnswerChoice | null,
  calendarName: string,
  sendReply: boolean,
): Note {
  const org = organizerName(inv);
  switch (result.outcome) {
    case "changed":
      return {
        tone: "warn",
        icon: "alert",
        text: "Your copy of this event changed since the card was shown, so nothing was done and nothing was sent. The card now shows it as it is.",
      };
    case "gone":
      return {
        tone: "warn",
        icon: "alert",
        text: "This event is no longer in your calendar. Nothing was sent.",
      };
    case "unavailable":
      return {
        tone: "warn",
        icon: "alert",
        text: "The mail server did not answer, so WeMailIt cannot tell whether it was removed. The next calendar sync shows it.",
      };
    case "copy_not_kept":
      return {
        tone: "warn",
        icon: "alert",
        text: "Nothing was removed: WeMailIt could not keep a copy under Recently Deleted (it is full).",
      };
    case "deleted":
      return {
        tone: "ok",
        icon: "checkCircle",
        text: `Removed from ${calendarName || "your calendar"}. Nobody was told. WeMailIt keeps a copy for 30 days under Recently Deleted.`,
      };
    default:
      break;
  }
  if (action === "update") {
    const reset = result.invitation?.yourAnswer === "needs_action";
    return {
      tone: "ok",
      icon: "checkCircle",
      text: `Your calendar now has the new version. Nothing was sent.${reset ? " Your earlier answer was reset because the time changed; please answer again." : ""}`,
    };
  }
  const state = replyStateOf(result, inv.replyBy);
  const cal = calendarName || "your calendar";
  let where: string;
  let put: boolean;
  if (inv.kind === "new") {
    // Declining an invitation that is not in the calendar adds nothing (the engine says so
    // with `added` when it can).
    put = addedOf(result) ?? answer !== "declined";
    where = put ? `Added to ${cal}.` : "Nothing was added to your calendar.";
  } else {
    put = true;
    where =
      answer === "declined"
        ? `Declined in ${cal}: it is hidden in the calendar unless Show Declined Meetings is on.`
        : `Saved in ${cal}.`;
  }
  if (!put && state === "not_sent")
    return { tone: "ok", icon: "checkCircle", text: "Nothing was added and nothing was sent." };
  return {
    tone: state === "failed" ? "warn" : "ok",
    icon: state === "failed" ? "alert" : "checkCircle",
    text: `${where} ${replyText(state, org, !sendReply)}`,
  };
}

export interface InvitationCardProps {
  messageId: string;
  /** The message is in Junk (the card asks again when this changes). */
  inJunk: boolean;
  /**
   * Whether the message carries an invitation, as the server says: false asks nothing;
   * undefined (an older server) asks, but shows nothing when the question fails.
   */
  hasInvitation?: boolean | undefined;
  /** Not Junk for this message (moves it to the inbox), when it can be pressed here. */
  onNotJunk?: (() => void) | undefined;
}

/** The invitation card of a message, or nothing when the message carries none. */
export function InvitationCard({
  messageId,
  inJunk,
  hasInvitation,
  onNotJunk,
}: InvitationCardProps) {
  const client = useInvitationClient();
  const [state, setState] = useState<
    | { kind: "loading" }
    | { kind: "none" }
    | { kind: "error"; text: string }
    | { kind: "ready"; inv: InvitationView }
  >({ kind: "loading" });
  const [junkSeen, setJunkSeen] = useState(inJunk);
  const [retry, setRetry] = useState(0);
  if (junkSeen !== inJunk) {
    setJunkSeen(inJunk);
    setRetry((n) => n + 1);
  }
  const ask = hasInvitation !== false;
  const known = hasInvitation === true;

  useEffect(() => {
    if (!client || !ask) return;
    let live = true;
    client.messageInvitation(messageId).then(
      (inv) => {
        if (live) setState(inv ? { kind: "ready", inv } : { kind: "none" });
      },
      (e: unknown) => {
        // A message not known to carry one (an older server answers for every message)
        // shows nothing when the question fails, a busy server (429) included.
        if (live) setState(known ? { kind: "error", text: writeErrorText(e) } : { kind: "none" });
      },
    );
    return () => {
      live = false;
    };
  }, [client, messageId, retry, ask, known]);

  if (!client || !ask || state.kind === "none" || state.kind === "loading") return null;
  if (state.kind === "error")
    return (
      <div className="callout bad inv-failed" role="note">
        <Icon name="alert" />
        <div>
          <b>The Invitation In This Message Cannot Be Shown.</b> {state.text}{" "}
          <button
            type="button"
            className="link-btn"
            onClick={() => {
              setRetry((n) => n + 1);
            }}
          >
            Try Again
          </button>
        </div>
      </div>
    );
  return (
    <Card
      inv={state.inv}
      onNotJunk={onNotJunk}
      onFresh={(inv) => {
        setState({ kind: "ready", inv });
      }}
    />
  );
}

function Card({
  inv,
  onFresh,
  onNotJunk,
}: {
  inv: InvitationView;
  onFresh: (inv: InvitationView) => void;
  onNotJunk: (() => void) | undefined;
}) {
  const client = useInvitationClient();
  const nav = useCalendarNav();
  const id = useId();
  const f = (s: string) => `${id}-${s}`;
  const [now] = useState(() => new Date());
  const [hour12] = useState(() => hour12Of());
  const [zone] = useState(() => viewerZone());
  const [sendReply, setSendReply] = useState(true);
  const [commentOpen, setCommentOpen] = useState(false);
  const [comment, setComment] = useState("");
  const [calendarId, setCalendarId] = useState(inv.calendars[0]?.id ?? "");
  const [changing, setChanging] = useState(false);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<Note | null>(null);
  /** The last answer given here (a decline of a new one leaves no trace on the card). */
  const [given, setGiven] = useState<AnswerChoice | null>(null);
  /** Remove From Calendar, or Update My Calendar from a sender not confirmed, asking. */
  const [asking, setAsking] = useState<"remove" | "update" | null>(null);
  const [problems, setProblems] = useState<Record<string, string>>({});
  const [error, setError] = useState<string | null>(null);
  const askYes = useRef<HTMLButtonElement>(null);
  const removeAsk = useRef<HTMLButtonElement>(null);
  const updateAsk = useRef<HTMLButtonElement>(null);
  const commentRef = useRef<HTMLTextAreaElement>(null);
  const askedBefore = useRef<"remove" | "update" | null>(null);
  useEffect(() => {
    if (asking) askYes.current?.focus();
    else if (askedBefore.current === "remove") removeAsk.current?.focus();
    else if (askedBefore.current === "update") updateAsk.current?.focus();
    askedBefore.current = asking;
  }, [asking]);

  const org = organizerName(inv);
  const orgAddress = clean(inv.organizer.address ?? "");
  const calName = inv.event
    ? clean(inv.event.calendarName)
    : clean(inv.calendars.find((c) => c.id === calendarId)?.name ?? "");
  const outdated = inv.outdated === true;
  const unverified = inv.senderVerified === false;
  const canComment = inv.replyBy === "wemailit" && sendReply;
  const yourAnswer = isAnswer(inv.yourAnswer) ? inv.yourAnswer : null;
  const shownAnswer = given ?? yourAnswer;
  const answering = inv.actions.answer && !outdated && (changing || shownAnswer === null);
  const sender = clean(inv.senderAddress ?? "") || "an unknown address";

  const run = async (
    action: "answer" | "update" | "remove",
    answer: AnswerChoice | null = null,
  ) => {
    if (!client) return;
    setBusy(true);
    setError(null);
    setProblems({});
    const target = calName;
    const confirm = unverified ? { confirmUnverified: true } : {};
    try {
      const revision = inv.event?.revision ?? null;
      let result: InvitationActionWire;
      if (action === "answer" && answer) {
        const request: InvitationAnswerRequestWire & { confirmUnverified?: boolean } = {
          answer,
          sendReply,
          comment: canComment ? comment.trim() : "",
          calendarId: inv.kind === "new" && answer !== "declined" ? calendarId || null : null,
          revision: inv.kind === "current" ? revision : null,
        };
        result = await client.answerInvitation(inv.messageId, request);
      } else {
        const request: InvitationChangeRequestWire & { confirmUnverified?: boolean } = {
          revision: revision ?? "",
          ...confirm,
        };
        result =
          action === "update"
            ? await client.updateInvitation(inv.messageId, request)
            : await client.removeInvitation(inv.messageId, request);
      }
      setNote(actionNote(result, action, inv, answer, target, sendReply));
      if (action === "answer" && (result.outcome === "saved" || result.outcome === "sent")) {
        setGiven(answer);
        setChanging(false);
        setCommentOpen(false);
        setComment("");
      }
      if (action !== "answer") setAsking(null);
      if (result.invitation) onFresh(result.invitation);
    } catch (e) {
      if (e instanceof FieldsError) {
        const out: Record<string, string> = {};
        for (const p of e.fields) out[p.field] ??= p.message;
        setProblems(out);
        if (out.comment) setCommentOpen(true);
      } else setError(writeErrorText(e));
    } finally {
      setBusy(false);
    }
  };

  // ------------------------------------------------------------------ the head
  const d = tileDay(inv);
  const kindText = outdated
    ? "Outdated Invitation"
    : inv.kind === "update"
      ? "Updated Invitation"
      : inv.kind === "cancel"
        ? "Cancelled"
        : inv.kind === "reply"
          ? "Answer To Your Invitation"
          : "Invitation";
  const replier = inv.reply
    ? clean(inv.reply.name ?? "") || clean(inv.reply.address) || "Someone"
    : "";
  const replierAddress = inv.reply ? clean(inv.reply.address) : "";
  const title =
    inv.kind === "reply" && inv.reply
      ? `${replier} ${REPLY_WORDS[inv.reply.answer]}`
      : clean(inv.summary) || "No Title";
  const when = whenText(inv, now, hour12);
  const theirTime = organizerTime(inv, zone);
  const where = clean(inv.location);
  const others = Math.max(0, inv.attendeeCount - 1);
  const old = inv.kind === "update" ? (inv.changes ?? null) : null;
  const conflicts = shownConflicts(inv);

  const lines =
    inv.kind === "reply" ? (
      <dl className="inv-lines">
        <dt>Event</dt>
        <dd>
          <bdi>{clean(inv.summary) || "No Title"}</bdi>
          <span className="sub">
            {[when, where, inv.event ? clean(inv.event.calendarName) : ""]
              .filter(Boolean)
              .join(" · ")}
          </span>
        </dd>
        {inv.reply && (
          <>
            <dt>From</dt>
            <dd>
              <bdi>{replier}</bdi>
              {replierAddress && replierAddress !== replier && (
                <span className="sub">
                  <bdi>{replierAddress}</bdi>
                </span>
              )}
            </dd>
            <dt>Answers</dt>
            <dd>
              <span className="tally">
                <span className="tag tag-on">{inv.reply.tally.accepted} Accepted</span>
                <span className="tag tag-amber">{inv.reply.tally.tentative} Tentative</span>
                <span className="tag cal-tag-bad">{inv.reply.tally.declined} Declined</span>
                <span className="tag tag-neutral">{inv.reply.tally.waiting} No Answer</span>
              </span>
            </dd>
          </>
        )}
      </dl>
    ) : (
      <dl className="inv-lines">
        <dt>When</dt>
        <dd>
          {old && old.timeChanged ? (
            <>
              <span className="old">
                <span className="visually-hidden">Was: </span>
                {whenText(old, now, hour12)}
              </span>
              <span className="new">
                <span className="visually-hidden">Now: </span>
                {when}
              </span>
            </>
          ) : (
            when
          )}
          {theirTime && <span className="sub">{theirTime}</span>}
        </dd>
        {(where || (old && clean(old.location))) && (
          <>
            <dt>Where</dt>
            <dd>
              {old && clean(old.location) !== where ? (
                <>
                  <span className="old">
                    <span className="visually-hidden">Was: </span>
                    <bdi>{clean(old.location) || "No place"}</bdi>
                  </span>
                  <span className="new">
                    <span className="visually-hidden">Now: </span>
                    <bdi>{where || "No place"}</bdi>
                  </span>
                </>
              ) : (
                <bdi>{where}</bdi>
              )}
            </dd>
          </>
        )}
        {old && clean(old.summary) !== clean(inv.summary) && (
          <>
            <dt>Title</dt>
            <dd>
              <span className="old">
                <span className="visually-hidden">Was: </span>
                <bdi>{clean(old.summary) || "No Title"}</bdi>
              </span>
            </dd>
          </>
        )}
        <dt>Organizer</dt>
        <dd>
          <bdi>{org}</bdi>
          {orgAddress && orgAddress !== org && (
            <span className="sub">
              <bdi>{orgAddress}</bdi>
            </span>
          )}
        </dd>
        {inv.attendeeCount > 0 && (
          <>
            <dt>Invited</dt>
            <dd>{others === 0 ? "You" : `You and ${plural(others, "other", "others")}`}</dd>
          </>
        )}
        {(inv.kind === "new" || inv.kind === "current" || inv.kind === "update") && !outdated && (
          <>
            <dt>Your Day</dt>
            {conflicts.length > 0 ? (
              <dd className="conf">
                <Icon name="alert" size="sm" />
                <span>
                  Conflicts with{" "}
                  {conflicts.map((c, i) => (
                    <span key={c.eventId}>
                      {i > 0 ? "; " : ""}
                      <bdi>{clean(c.summary) || "No Title"}</bdi>,{" "}
                      {c.allDay ? "All Day" : timeRangeText(c.start, c.end, hour12)}
                    </span>
                  ))}
                </span>
              </dd>
            ) : (
              <dd>Nothing else at that time</dd>
            )}
          </>
        )}
      </dl>
    );

  // ------------------------------------------------------------------ notes
  const notes: Note[] = [];
  if (!inv.senderMatches)
    notes.push(
      inv.kind === "reply"
        ? {
            // An answer is checked against the person answering, not the organizer (you).
            tone: "bad",
            icon: "alert",
            text: `Sent by ${sender}, not by ${replierAddress || "the person answering"}, who the answer is from. It may not be their answer. ${clean(inv.reason ?? "") || "WeMailIt does not change your calendar because of it."}`,
          }
        : {
            tone: "bad",
            icon: "alert",
            text: `Sent by ${sender}, not by the organizer (${orgAddress || org}). ${clean(inv.reason ?? "") || "WeMailIt does not answer it or change your calendar."}`,
          },
    );
  else if (inv.junk)
    notes.push({
      tone: "warn",
      icon: "spam",
      text:
        clean(inv.reason ?? "") ||
        `This message is in Junk. Answering would tell the sender that your address is read, so the answer buttons are not shown here. Press Not Junk first if you trust it${onNotJunk ? "" : " (in the toolbar)"}.`,
    });
  else {
    if (unverified)
      notes.push({
        tone: "warn",
        icon: "alert",
        text: `WeMailIt cannot confirm that this mail really comes from ${sender}: your mail server did not confirm the sender, and anyone can write any address as the sender. ${
          inv.kind === "update" || inv.kind === "cancel"
            ? "If you did not expect this change, check with the organizer before changing your calendar."
            : inv.kind === "reply"
              ? "The answer may not be theirs."
              : "Answer only if you expected it."
        }`,
      });
    const before = notes.length;
    if (note) notes.push(note);
    else if (outdated)
      notes.push({
        tone: "info",
        icon: "info",
        text: `This invitation was changed later: ${inv.event ? `your calendar (${clean(inv.event.calendarName)})` : "your calendar"} has a newer version, so it cannot be answered here. Open the event in the calendar to answer.`,
      });
    else if (inv.kind === "new" && inv.actions.answer)
      notes.push({
        tone: "info",
        icon: "info",
        text: "Not in your calendar yet. Accept or Tentative adds it to the calendar under Add To; Decline adds nothing. Nothing is sent until you answer.",
      });
    else if (inv.kind === "current" && inv.event)
      notes.push(
        yourAnswer === null
          ? {
              tone: "ok",
              icon: "calendar",
              text: `Already in your calendar (${clean(inv.event.calendarName)}), waiting for your answer.`,
            }
          : {
              tone: "ok",
              icon: "calendar",
              text: `In your calendar (${clean(inv.event.calendarName)}).`,
            },
      );
    else if (inv.kind === "update" && inv.actions.update && asking === null)
      notes.push({
        tone: "warn",
        icon: "alert",
        text: `${org} changed this event. Your calendar (${calName || "your calendar"}) still has the old version.`,
      });
    else if (inv.kind === "cancel" && inv.actions.remove && asking === null)
      notes.push({
        tone: "info",
        icon: "info",
        text: `${org} cancelled this event. It is still in ${calName || "your calendar"}.`,
      });
    else if (inv.kind === "reply" && inv.reply)
      notes.push(
        inv.reply.recorded
          ? {
              tone: "ok",
              icon: "checkCircle",
              text: `Your calendar is up to date: it shows ${replier}'s answer on ${clean(inv.summary) || "the event"}.`,
            }
          : {
              tone: "info",
              icon: "info",
              text: "Your calendar does not show this answer yet. The calendar server records it; it shows after the next calendar sync.",
            },
      );
    if (inv.reason && notes.length === before)
      notes.push({ tone: "info", icon: "info", text: clean(inv.reason) });
  }

  // ------------------------------------------------------------------ actions
  const openInCalendar =
    nav && inv.event ? (
      <button
        type="button"
        className="btn btn-secondary"
        onClick={() => {
          if (inv.event) nav.openEvent(inv.event.eventId, inv.start);
        }}
      >
        <Icon name="calendar" size="sm" />
        Open In Calendar
      </button>
    ) : null;

  const confirmGroup = (
    kind: "remove" | "update",
    question: ReactNode,
    text: string,
    yes: string,
    no: string,
  ) => (
    <div
      className="inv-confirm"
      role="group"
      aria-labelledby={f(kind)}
      onKeyDown={(e) => {
        if (e.key !== "Escape" || busy) return;
        e.preventDefault();
        e.stopPropagation();
        setAsking(null);
      }}
    >
      <p id={f(kind)}>
        <b>{question}</b> {text}
      </p>
      <div className="acts-row">
        <button
          type="button"
          className={kind === "remove" ? "btn btn-danger" : "btn btn-primary"}
          ref={askYes}
          disabled={busy}
          onClick={() => {
            void run(kind);
          }}
        >
          {busy ? (kind === "remove" ? "Removing…" : "Updating…") : yes}
        </button>
        <button
          type="button"
          className="btn btn-secondary"
          disabled={busy}
          onClick={() => {
            setAsking(null);
          }}
        >
          {no}
        </button>
      </div>
    </div>
  );

  let acts: ReactNode = null;
  const off = !inv.senderMatches || inv.junk;
  if (inv.junk && inv.senderMatches && onNotJunk) {
    acts = (
      <button type="button" className="btn btn-secondary" onClick={onNotJunk}>
        <Icon name="notJunk" size="sm" />
        Not Junk
      </button>
    );
  } else if (!off && outdated) {
    acts = openInCalendar;
  } else if (!off && answering) {
    acts = (
      <>
        <div className="answer" role="group" aria-label="Your Answer">
          {ANSWERS.map((a) => (
            <button
              key={a.answer}
              type="button"
              className="btn btn-secondary"
              aria-pressed={shownAnswer === a.answer}
              disabled={busy}
              onClick={() => {
                void run("answer", a.answer);
              }}
            >
              <Icon name={a.icon} size="sm" />
              {a.label}
            </button>
          ))}
        </div>
        <span className="spacer" />
        {inv.kind === "new" && inv.calendars.length > 0 && (
          <div className="field inv-addto">
            <label htmlFor={f("cal")} className="help">
              Add To
            </label>
            <select
              id={f("cal")}
              className="select"
              value={calendarId}
              disabled={busy}
              aria-invalid={problems.calendarId ? true : undefined}
              aria-describedby={problems.calendarId ? f("cal-e") : undefined}
              onChange={(e) => {
                setCalendarId(e.target.value);
              }}
            >
              {inv.calendars.map((c) => (
                <option key={c.id} value={c.id}>
                  {clean(c.name) || "Calendar"}
                </option>
              ))}
            </select>
          </div>
        )}
        <label className="check">
          <input
            type="checkbox"
            checked={sendReply}
            disabled={busy}
            onChange={(e) => {
              setSendReply(e.target.checked);
            }}
          />
          <span>
            Send A Reply To <bdi>{orgAddress || org}</bdi>
          </span>
        </label>
        {canComment &&
          (commentOpen ? (
            <div className="field inv-comment">
              <label htmlFor={f("cmt")}>Comment For The Organizer</label>
              <textarea
                id={f("cmt")}
                ref={commentRef}
                className="input"
                rows={2}
                maxLength={500}
                value={comment}
                placeholder="Optional"
                disabled={busy}
                aria-invalid={problems.comment ? true : undefined}
                aria-describedby={problems.comment ? f("cmt-e") : undefined}
                onChange={(e) => {
                  setComment(withoutControls(e.target.value, true));
                }}
              />
            </div>
          ) : (
            <button
              type="button"
              className="link-btn"
              aria-expanded={false}
              onClick={() => {
                setCommentOpen(true);
                requestAnimationFrame(() => commentRef.current?.focus());
              }}
            >
              <Icon name="plus" size="sm" />
              Add A Comment
            </button>
          ))}
        {changing && (
          <button
            type="button"
            className="btn btn-ghost"
            disabled={busy}
            onClick={() => {
              setChanging(false);
            }}
          >
            Keep My Answer
          </button>
        )}
      </>
    );
  } else if (!off && shownAnswer && (inv.kind === "new" || inv.kind === "current")) {
    const a = ANSWERED[shownAnswer];
    acts = (
      <>
        <span className={`answered ${a.tone}`}>
          <Icon name={a.icon} />
          {a.text}
        </span>
        <span className="spacer" />
        {inv.actions.answer && (
          <button
            type="button"
            className="btn btn-secondary"
            disabled={busy}
            onClick={() => {
              setChanging(true);
              setNote(null);
            }}
          >
            Change Answer
          </button>
        )}
        {shownAnswer !== "declined" && openInCalendar}
      </>
    );
  } else if (!off && inv.kind === "update" && inv.actions.update) {
    acts =
      asking === "update" ? (
        confirmGroup(
          "update",
          <>
            Change <bdi>{clean(inv.summary) || "No Title"}</bdi> In{" "}
            <bdi>{calName || "Your Calendar"}</bdi>?
          </>,
          `WeMailIt cannot confirm that ${sender} sent this change. Nothing is sent either way.`,
          "Update Anyway",
          "Keep My Version",
        )
      ) : (
        <>
          <button
            type="button"
            className="btn btn-primary"
            ref={updateAsk}
            disabled={busy}
            onClick={() => {
              if (unverified) {
                setNote(null);
                setAsking("update");
              } else void run("update");
            }}
          >
            <Icon name={busy ? "loader" : "refresh"} size="sm" />
            {busy ? "Updating…" : "Update My Calendar"}
          </button>
          <span className="spacer" />
          <span className="help">
            Shows the new version in <bdi>{calName || "your calendar"}</bdi>. Nothing is sent.
          </span>
        </>
      );
  } else if (!off && inv.kind === "cancel" && inv.actions.remove) {
    acts =
      asking === "remove" ? (
        confirmGroup(
          "remove",
          <>
            Remove <bdi>{clean(inv.summary) || "No Title"}</bdi> From{" "}
            <bdi>{calName || "Your Calendar"}</bdi>?
          </>,
          `WeMailIt keeps a copy for 30 days under Recently Deleted. Nobody is told; the organizer already cancelled it.${unverified ? ` WeMailIt cannot confirm that ${sender} sent this cancellation.` : ""}`,
          unverified ? "Remove Anyway" : "Remove",
          "Keep It",
        )
      ) : (
        <button
          type="button"
          className="btn btn-secondary"
          ref={removeAsk}
          disabled={busy}
          onClick={() => {
            setNote(null);
            setAsking("remove");
          }}
        >
          <Icon name="trash" size="sm" />
          Remove From Calendar
        </button>
      );
  } else if (!off && (inv.kind === "reply" || inv.kind === "update" || inv.kind === "cancel"))
    acts = openInCalendar;

  const cls = !inv.senderMatches
    ? " is-flagged"
    : inv.kind === "cancel"
      ? " is-cancel"
      : inv.kind === "update" && !outdated
        ? " is-update"
        : "";

  return (
    <section className={`invite${cls}`} aria-labelledby={f("h")}>
      <div className="inv-head">
        <div className="inv-tile" aria-hidden="true">
          <span className="mo">{MONTHS_SHORT[d.getMonth()]}</span>
          <span className="dn">{d.getDate()}</span>
          <span className="wd">{WEEKDAYS_SHORT[d.getDay()]}</span>
        </div>
        <div className="inv-main">
          <span className="inv-kind">
            <Icon name={inv.kind === "cancel" ? "xCircle" : "calendar"} size="sm" />
            {kindText}
          </span>
          <h2 id={f("h")} className={inv.kind === "cancel" ? "struck" : undefined}>
            <bdi>{title}</bdi>
          </h2>
          {lines}
        </div>
      </div>
      {notes.map((n, i) => (
        <div
          key={i}
          className={`inv-note ${n.tone}`}
          role={n.tone === "bad" ? "alert" : note === n ? "status" : undefined}
        >
          <Icon name={n.icon} />
          <span>{n.text}</span>
        </div>
      ))}
      {(problems.calendarId || problems.comment || error) && (
        <div className="inv-note bad" role="alert">
          <Icon name="alert" />
          <span>
            {problems.calendarId && <span id={f("cal-e")}>{problems.calendarId} </span>}
            {problems.comment && <span id={f("cmt-e")}>{problems.comment} </span>}
            {error}
          </span>
        </div>
      )}
      {acts && <div className="inv-acts">{acts}</div>}
      {!off && !outdated && inv.youAnswerAs && (inv.actions.answer || shownAnswer) && (
        <p className="inv-as">
          You Answer As <bdi>{clean(inv.youAnswerAs)}</bdi>
        </p>
      )}
    </section>
  );
}
