// Calendar round three: what an answer did, in words that say exactly that. Shared by the
// invitation card in mail and the details pane in the calendar.
//
// The server says how the answer went (`reply`): sent by WeMailIt, sent by the calendar
// server, not sent (Send A Reply unticked), or failed to send. Older servers say only
// `sent`; that is read as before (sent by whoever `repliesBy` names, or not sent).

/** How an answer reached the organizer, or why it did not. */
export type ReplyState = "sent" | "not_sent" | "failed" | "by_server";

const REPLY_STATES: readonly ReplyState[] = ["sent", "not_sent", "failed", "by_server"];

/**
 * The reply state of an answer's result. `result.reply` when the server gives one;
 * otherwise from `sent` and who sends answers (`repliesBy`).
 */
export function replyStateOf(
  result: { sent: boolean },
  repliesBy: "server" | "wemailit" | null | undefined,
): ReplyState {
  const given: unknown = (result as { reply?: unknown }).reply;
  if (typeof given === "string") {
    const state = REPLY_STATES.find((s) => s === given);
    if (state) return state;
  }
  if (!result.sent) return "not_sent";
  return repliesBy === "wemailit" ? "sent" : "by_server";
}

/** Whether the server says the answer put something in the calendar (null: not said). */
export function addedOf(result: object): boolean | null {
  const added: unknown = (result as { added?: unknown }).added;
  return typeof added === "boolean" ? added : null;
}

/**
 * The sentence for a reply state; `who` is the organizer as shown. `unticked`: the person
 * unticked Send A Reply (else "not sent" is said without a reason).
 */
export function replyText(state: ReplyState, who: string, unticked = false): string {
  switch (state) {
    case "sent":
      return `WeMailIt sent your answer to ${who}.`;
    case "by_server":
      return `Your calendar server sends your answer to ${who} (the mail server does this, not WeMailIt).`;
    case "failed":
      return `Sending your answer to ${who} failed: they have not been told. Answer again to try once more.`;
    case "not_sent":
      return unticked ? "No answer was sent: Send A Reply was unticked." : "No answer was sent.";
  }
}
