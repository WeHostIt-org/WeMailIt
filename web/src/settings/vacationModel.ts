/**
 * Settings → Vacation Reply (design/mockups/vacation-reply.html): the form as the page
 * holds it, the checks before saving (the mockup's `validate()`, plus the server's
 * limits), the "when" line and the words of the bar in the mail window. Pure functions
 * only; the server checks everything again.
 */

import type {
  FieldProblem,
  MailClient,
  VacationInputWire,
  VacationLimitsWire,
  VacationReplyWire,
  VacationSaveResultWire,
  VacationWire,
} from "../api/types.ts";

/** What Settings → Vacation Reply and the bar in the mail window need of the mail client. */
export type VacationClient = Required<Pick<MailClient, "accounts" | "vacation" | "saveVacation">>;

/** A mail client that can read and save the vacation reply, or null (no page, no bar). */
export function vacationClient(client: MailClient | null | undefined): VacationClient | null {
  if (!client?.vacation || !client.saveVacation) return null;
  return {
    accounts: client.accounts.bind(client),
    vacation: client.vacation.bind(client),
    saveVacation: client.saveVacation.bind(client),
  };
}

/** The form. Text fields as typed; the days as typed (checked on Save). */
export interface VacationDraft {
  enabled: boolean;
  /** Only Between These Dates. */
  useDates: boolean;
  /** `YYYY-MM-DD`, or "" while not chosen. */
  startDate: string;
  endDate: string;
  subject: string;
  message: string;
  days: string;
  /** The ticked addresses (the main one is always among them). */
  addresses: string[];
}

/** Problems by field: `subject`, `message`, `startDate`, `endDate`, `days`, `addresses`, `form`. */
export type VacationProblems = Record<string, string>;

/** The order of the problems in the summary, with each field's label. */
export const PROBLEM_ORDER: readonly (readonly [string, string])[] = [
  ["subject", "Subject"],
  ["message", "Message"],
  ["startDate", "First Day"],
  ["endDate", "Last Day"],
  ["days", "Reply At Most Once Every"],
  ["addresses", "Answer Mail Sent To"],
  ["form", "Vacation Reply"],
];

/** Characters as the server counts them (Unicode code points). */
export function chars(text: string): number {
  return text.replace(/[\uD800-\uDBFF][\uDC00-\uDFFF]/g, "_").length;
}

/**
 * Whether `text` holds a control character as the server counts them (Rust's
 * `char::is_control`: C0, DEL and C1, U+0080 to U+009F); `lineBreaks`: LF is allowed.
 */
export function hasControl(text: string, lineBreaks: boolean): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const c = text.charCodeAt(i);
    const control = c < 0x20 || (c >= 0x7f && c <= 0x9f);
    if (control && !(lineBreaks && c === 0x0a)) return true;
  }
  return false;
}

/** The server's words for a control character (wemailit-core `VacationIssue::message`). */
export const CONTROL_IN_SUBJECT =
  "Line breaks, tabs and other control characters are not allowed in the subject.";
export const CONTROL_IN_MESSAGE =
  "Tabs and other control characters are not allowed in the message; line breaks are fine.";

/** Line breaks as the server keeps them (LF only). */
export function lf(text: string): string {
  return text.replace(/\r\n?/g, "\n");
}

/** "182 Of 4,000 Characters", "4,312 Of 4,000 Characters, 312 Too Many". */
export function countText(n: number, max: number): string {
  const f = (x: number) => x.toLocaleString("en-US");
  return n > max
    ? `${f(n)} Of ${f(max)} Characters, ${f(n - max)} Too Many`
    : `${f(n)} Of ${f(max)} Characters`;
}

/** The IANA time zone of this browser or computer ("UTC" when it cannot tell). */
export function localZone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  } catch {
    return "UTC";
  }
}

/** Today in `zone`, `YYYY-MM-DD` (in the local zone when `zone` is not known here). */
export function todayIn(zone: string, now: Date): string {
  const parts = (tz: string | undefined) => {
    const f = new Intl.DateTimeFormat("en-CA", {
      timeZone: tz,
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
    });
    const p = Object.fromEntries(f.formatToParts(now).map((x) => [x.type, x.value]));
    return `${p.year ?? ""}-${p.month ?? ""}-${p.day ?? ""}`;
  };
  try {
    return parts(zone);
  } catch {
    return parts(undefined);
  }
}

/**
 * Whether `text` is empty or white space as the server counts it (Rust's `str::trim`):
 * unlike JavaScript's `trim`, U+FEFF (zero width no-break space) is not white space.
 */
export function isBlank(text: string): boolean {
  return !text.includes("﻿") && text.trim() === "";
}

/** Whether `day` is a `YYYY-MM-DD` day of the calendar, years 1000 to 9999 (the server's). */
export function isDay(day: string): boolean {
  if (!/^[1-9][0-9]{3}-[0-9]{2}-[0-9]{2}$/.test(day)) return false;
  const d = new Date(`${day}T00:00:00Z`);
  return !Number.isNaN(d.getTime()) && d.toISOString().slice(0, 10) === day;
}

function dayDate(day: string): Date {
  return new Date(`${day}T12:00:00Z`);
}

/** "Sunday 3 January" (with the year when it is not `thisYear`). */
export function longDate(day: string, thisYear?: string): string {
  if (!isDay(day)) return day;
  const withYear = thisYear !== undefined && day.slice(0, 4) !== thisYear;
  return new Intl.DateTimeFormat("en-GB", {
    timeZone: "UTC",
    weekday: "long",
    day: "numeric",
    month: "long",
    ...(withYear ? { year: "numeric" } : {}),
  })
    .format(dayDate(day))
    .replace(",", "");
}

/** "21 Dec". */
export function shortDate(day: string): string {
  if (!isDay(day)) return day;
  return new Intl.DateTimeFormat("en-GB", { timeZone: "UTC", day: "numeric", month: "short" })
    .format(dayDate(day))
    .replace(".", "");
}

/** The day after `day`. */
function nextDay(day: string): string {
  const d = dayDate(day);
  d.setUTCDate(d.getUTCDate() + 1);
  return d.toISOString().slice(0, 10);
}

/** The subject WeMailIt suggests: "Away Until 4 January" (the day after the last day). */
export function suggestedSubject(endDate: string): string {
  if (!isDay(endDate)) return DEFAULT_SUBJECT;
  const back = nextDay(endDate);
  const label = new Intl.DateTimeFormat("en-GB", {
    timeZone: "UTC",
    day: "numeric",
    month: "long",
  }).format(dayDate(back));
  return `Away Until ${label}`;
}

export const DEFAULT_SUBJECT = "Out Of Office";

/** The form for a saved reply, or WeMailIt's defaults when none was ever saved. */
export function draftOf(view: VacationWire): VacationDraft {
  const r = view.vacation;
  if (!r)
    return {
      enabled: false,
      useDates: view.dates,
      startDate: "",
      endDate: "",
      subject: DEFAULT_SUBJECT,
      message: "",
      days: String(view.limits.defaultDays),
      addresses: [...view.addresses],
    };
  const dated = typeof r.startDate === "string" && typeof r.endDate === "string";
  return {
    enabled: r.enabled,
    useDates: dated && view.dates,
    startDate: r.startDate ?? "",
    endDate: r.endDate ?? "",
    subject: r.subject,
    message: r.message,
    days: String(r.days),
    // Addresses saved that this account no longer has are dropped (the server would refuse them).
    addresses: view.addresses.filter(
      (a) =>
        a.toLowerCase() === view.mainAddress.toLowerCase() ||
        r.addresses.some((x) => x.toLowerCase() === a.toLowerCase()),
    ),
  };
}

/** Whether two forms would save the same reply. */
export function sameDraft(a: VacationDraft, b: VacationDraft): boolean {
  const key = (d: VacationDraft) =>
    JSON.stringify({
      ...d,
      message: lf(d.message),
      startDate: d.useDates ? d.startDate : "",
      endDate: d.useDates ? d.endDate : "",
      addresses: [...d.addresses].map((x) => x.toLowerCase()).sort(),
    });
  return key(a) === key(b);
}

/** What the form sends. Dates only when Only Between These Dates is ticked. */
export function inputOf(d: VacationDraft, main: string): VacationInputWire {
  const dated = d.useDates && (d.startDate !== "" || d.endDate !== "");
  const ticked = d.addresses.some((a) => a.toLowerCase() === main.toLowerCase())
    ? d.addresses
    : [main, ...d.addresses];
  return {
    enabled: d.enabled,
    startDate: dated ? d.startDate || null : null,
    endDate: dated ? d.endDate || null : null,
    subject: d.subject,
    message: lf(d.message),
    days: Number(d.days.trim()),
    addresses: ticked,
  };
}

/**
 * The mockup's `validate()`, with the server's rules (wemailit-core `sieve::vacation::prepare`):
 * every problem at once, one per field; control characters (C1 included) refused; the
 * subject 150 and the message 4,000 characters at most; 1 to 30 days. The days are checked
 * only while the reply is on (the server drops a single day of a reply that is off, and
 * keeps its days in any order). "Already passed" is the mockup's own check. Empty when
 * the reply can be saved.
 */
export function validate(
  d: VacationDraft,
  limits: VacationLimitsWire,
  today: string,
  thisYear?: string,
): VacationProblems {
  const e: VacationProblems = {};
  const f = (x: number) => x.toLocaleString("en-US");
  const subjectLen = chars(d.subject);
  const message = lf(d.message);
  const messageLen = chars(message);
  if (hasControl(d.subject, false)) e.subject = CONTROL_IN_SUBJECT;
  else if (subjectLen > limits.maxSubjectChars)
    e.subject = `The subject is ${f(subjectLen)} characters. Keep it to ${f(limits.maxSubjectChars)} or fewer.`;
  else if (d.enabled && isBlank(d.subject)) e.subject = "Write a subject for the reply.";
  if (hasControl(message, true)) e.message = CONTROL_IN_MESSAGE;
  else if (messageLen > limits.maxMessageChars)
    e.message = `The message is ${f(messageLen)} characters. Keep it to ${f(limits.maxMessageChars)} or fewer (${f(messageLen - limits.maxMessageChars)} too many).`;
  else if (d.enabled && isBlank(message))
    e.message = "Write the message people get. An empty reply is never sent.";
  const days = d.days.trim();
  const n = Number(days);
  if (!/^[0-9]{1,3}$/.test(days) || n < limits.minDays || n > limits.maxDays)
    e.days = `Choose a whole number of days from ${String(limits.minDays)} to ${String(limits.maxDays)}.`;
  if (d.useDates && d.enabled) {
    // A day typed that is not one (the date fields never give one) gets the server's words.
    const notDay = "This is not a day WeMailIt can use.";
    if (!isDay(d.startDate))
      e.startDate = isBlank(d.startDate)
        ? "Choose the first day, or untick Only Between These Dates."
        : notDay;
    if (!isDay(d.endDate))
      e.endDate = isBlank(d.endDate)
        ? "Choose the last day, or untick Only Between These Dates."
        : notDay;
    else if (isDay(d.startDate) && d.endDate < d.startDate)
      e.endDate = `The last day is before the first day. Choose ${longDate(d.startDate, thisYear)} or later.`;
    else if (d.endDate < today)
      e.endDate = `The last day, ${longDate(d.endDate, thisYear)}, has already passed. Choose a later day.`;
  }
  if (d.addresses.length === 0) e.addresses = "Choose at least one address.";
  return e;
}

/** The server's field problems (`422 validation_failed`) by field of the form. */
export function serverProblems(fields: FieldProblem[]): VacationProblems {
  const e: VacationProblems = {};
  const put = (key: string, message: string) => {
    if (!(key in e)) e[key] = message;
  };
  for (const f of fields) {
    switch (f.field) {
      case "vacation.subject":
        put("subject", f.message);
        break;
      case "vacation.message":
        put("message", f.message);
        break;
      case "vacation.days":
        put("days", f.message);
        break;
      case "vacation.startDate":
        put("startDate", f.message);
        break;
      case "vacation.endDate":
        put("endDate", f.message);
        break;
      case "timeZone":
        put("startDate", f.message);
        break;
      case "vacation.addresses":
        put("addresses", f.message);
        break;
      default:
        put("form", f.message);
    }
  }
  return e;
}

/** Where a saved reply stands today. */
export type Phase =
  /** Switched off: nothing is sent. */
  | "off"
  /** On, before the first day. */
  | "later"
  /** On, between the days. */
  | "now"
  /** On, without days: from saving until turned off. */
  | "open"
  /** On, after the last day: nothing is sent. */
  | "ended";

/** The phase of `reply` at `now` (its days are in its own time zone). */
export function phaseOf(reply: VacationReplyWire | null | undefined, now: Date): Phase {
  if (!reply?.enabled) return "off";
  const start = reply.startDate;
  const end = reply.endDate;
  if (typeof start !== "string" || typeof end !== "string") return "open";
  const today = todayIn(reply.timeZone ?? localZone(), now);
  if (today < start) return "later";
  if (today > end) return "ended";
  return "now";
}

/** The "when" line of the form: a tone, a tag and the words (bold first part, then the rest). */
export interface WhenLine {
  tone: "" | "ok" | "warn";
  tag: string;
  lead: string;
  rest: string;
}

/** The "when" line for the form as it is now (saved or not). */
export function whenLine(
  d: VacationDraft,
  today: string,
  opts: { saved: boolean; noDates: boolean; thisYear?: string | undefined },
): WhenLine {
  const y = opts.thisYear;
  if (!d.enabled)
    return {
      tone: "",
      tag: "Off",
      lead: "Off.",
      rest: `No vacation replies are sent.${d.message.trim() ? " Your text below is kept for next time." : ""}`,
    };
  const dated =
    d.useDates &&
    !opts.noDates &&
    isDay(d.startDate) &&
    isDay(d.endDate) &&
    d.endDate >= d.startDate;
  if (!dated)
    return {
      tone: "ok",
      tag: "On",
      lead: opts.saved
        ? "Replies are being sent now, until you turn this off."
        : "Replies are sent from when you save until you turn this off.",
      rest: ` No end date is set${opts.noDates ? " (this mail server cannot check dates)" : ""}. Remember to turn it off when you are back.`,
    };
  if (today < d.startDate)
    return {
      tone: "ok",
      tag: `On, Starts ${shortDate(d.startDate)}`,
      lead: `Replies start on ${longDate(d.startDate, y)}`,
      rest: ` and stop at the end of ${longDate(d.endDate, y)}. Nothing is sent before then.`,
    };
  if (today > d.endDate)
    return {
      tone: "warn",
      tag: "Ended",
      lead: `Ended on ${longDate(d.endDate, y)}.`,
      rest: " No replies are sent now. Turn it off, or choose new dates.",
    };
  return {
    tone: "ok",
    tag: "On, Sending Now",
    lead: "Replies are being sent now",
    rest: `, until the end of ${longDate(d.endDate, y)}.`,
  };
}

/**
 * The bar in the mail window for one account: the bold part, the address and the sentence
 * after it. The wide bar reads "**lead** for who. text"; the phone's puts the text on a
 * second line (design/mockups/vacation-reply.html, views 2 and 5).
 */
export interface BarWords {
  lead: string;
  ended: boolean;
  text: string;
}

/** The words of the bar for `view` at `now`; null when its reply is off. */
export function barWords(view: VacationWire, now: Date): BarWords | null {
  const r = view.vacation;
  const y = todayIn(r?.timeZone ?? localZone(), now).slice(0, 4);
  switch (phaseOf(r, now)) {
    case "off":
      return null;
    case "later":
      return {
        lead: "Vacation Reply Is On",
        ended: false,
        text: `It starts on ${longDate(r?.startDate ?? "", y)} and stops after ${longDate(r?.endDate ?? "", y)}.`,
      };
    case "now":
      return {
        lead: "Vacation Reply Is On",
        ended: false,
        text: `Replies are being sent until the end of ${longDate(r?.endDate ?? "", y)}.`,
      };
    case "open":
      return {
        lead: "Vacation Reply Is On",
        ended: false,
        text: "Replies are being sent until you turn it off.",
      };
    case "ended":
      return {
        lead: "Vacation Reply Has Ended",
        ended: true,
        text: `Nothing has been sent since ${longDate(r?.endDate ?? "", y)}. Turn it off, or choose new dates.`,
      };
  }
}

/** Whether two replies as the server returned them are the same reply. */
export function sameReply(
  a: VacationReplyWire | null | undefined,
  b: VacationReplyWire | null | undefined,
): boolean {
  if (!a || !b) return !a && !b;
  const key = (r: VacationReplyWire) =>
    JSON.stringify([
      r.enabled,
      r.startDate ?? null,
      r.endDate ?? null,
      r.timeZone ?? null,
      r.subject,
      lf(r.message),
      r.days,
      r.addresses.map((x) => x.toLowerCase()).sort(),
    ]);
  return key(a) === key(b);
}

/**
 * Milliseconds from `now` until the next day starts in `zone` (at least one second, at most
 * a day). Worked out from the wall clock there, so a daylight-saving change before midnight
 * makes it up to an hour off: callers check again when it fires.
 */
export function msToNextDay(zone: string, now: Date): number {
  const fmt = (tz: string | undefined) =>
    new Intl.DateTimeFormat("en-GB", {
      timeZone: tz,
      hourCycle: "h23",
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
    }).formatToParts(now);
  let parts: Intl.DateTimeFormatPart[];
  try {
    parts = fmt(zone);
  } catch {
    parts = fmt(undefined);
  }
  const n = (type: string) => Number(parts.find((p) => p.type === type)?.value ?? "0");
  const elapsed =
    ((n("hour") * 60 + n("minute")) * 60 + n("second")) * 1000 + now.getMilliseconds();
  return Math.min(86_400_000, Math.max(1000, 86_400_000 - elapsed + 1000));
}

/** A save that changed nothing, in words: a title and what to do. */
export interface VacationSaveProblem {
  title: string;
  text: string;
  /** `changed_elsewhere`: offer Load The New Version. */
  reload?: boolean;
}

/** What still runs after a refused save ("Replies are still off, as before."). */
function stillRuns(before: VacationReplyWire | null | undefined): string {
  return before?.enabled
    ? "Your vacation reply is still on, as before."
    : "Vacation replies are still off, as before.";
}

/** Why a save with this outcome changed nothing (never the mail server's own text). */
export function saveProblem(
  result: VacationSaveResultWire,
  host: string,
  before: VacationReplyWire | null | undefined,
): VacationSaveProblem | null {
  const still = stillRuns(before);
  switch (result.outcome) {
    case "saved":
      return null;
    case "changed_elsewhere":
      return {
        title: "The Vacation Reply Changed On The Server While You Were Editing",
        text: `Someone changed the filter script on ${host} (in WeMailIt on another computer, or in SOGo). Nothing was saved. Load The New Version reads it again; what you typed stays in the form so you can save it on top.`,
        reload: true,
      };
    case "read_only":
      return {
        title: "The Filter Script Is Now Made Elsewhere",
        text: `The active filter script on ${host} was replaced by another program, and WeMailIt never changes a script made elsewhere. Nothing was saved.`,
      };
    case "missing_extensions":
      return {
        title: "The Mail Server Cannot Run This Vacation Reply",
        text: `${host} does not offer the Sieve features it needs${result.missingExtensions.length ? `: ${result.missingExtensions.join(", ")}` : ""}. Nothing was changed on ${host}. ${still}`,
      };
    case "not_accepted":
      return {
        title: "Not Saved: The Mail Server Did Not Accept The Vacation Reply",
        text: result.overQuota
          ? `Nothing was changed on ${host}. The filter script would be over the mail server's limits; shorten the message, or ask your mail administrator. ${still}`
          : `Nothing was changed on ${host}. ${still} Try again in a moment; if it keeps happening, tell your mail administrator.`,
      };
    case "no_space":
      return {
        title: "There Is Not Enough Room On The Mail Server",
        text: `${host} has no room left for the filter script. Nothing was changed. ${still}`,
      };
    case "name_taken":
      return {
        title: "Another Script Is In The Way",
        text: `A script named “${result.scriptName ?? "wemailit"}”, made elsewhere, is in the way on ${host}. Nothing was changed. Ask your mail administrator to rename or remove it.`,
      };
    case "unavailable":
      return {
        title: "The Filter Service Is Not Available",
        text: `WeMailIt could not reach the filter service (ManageSieve) on ${host}. Nothing was saved. ${still}`,
      };
    case "sign_in_refused":
      return {
        title: "The Mail Server Refused The Sign-In For Filters",
        text: `${host} did not accept your password for its filter service. Nothing was saved. ${still}`,
      };
  }
}

/** A reply in a script made elsewhere counts as on (it is in the active script). */
function phaseShown(v: VacationWire, now: Date): Phase {
  return !v.editable && v.found ? "open" : phaseOf(v.vacation, now);
}

/**
 * The status bar line for these accounts' replies; `unknown`: how many could not be
 * checked. Null when none is on, ended or unknown.
 */
export function statusWords(views: readonly VacationWire[], now: Date, unknown = 0): string | null {
  const phases = views.map((v) => phaseShown(v, now));
  const on = phases.filter((p) => p === "later" || p === "now" || p === "open").length;
  const ended = phases.filter((p) => p === "ended").length;
  if (on > 1) return `Vacation Reply On For ${String(on)} Accounts`;
  if (on === 1) return "Vacation Reply On";
  if (unknown > 0) return "Vacation Reply Not Checked";
  if (ended > 0) return "Vacation Reply Ended";
  return null;
}

/** The tag in the Settings menu: "On", "Ended" or none. */
export function navTag(views: readonly VacationWire[], now: Date): "On" | "Ended" | null {
  const phases = views.map((v) => phaseShown(v, now));
  if (phases.some((p) => p === "later" || p === "now" || p === "open")) return "On";
  if (phases.includes("ended")) return "Ended";
  return null;
}
