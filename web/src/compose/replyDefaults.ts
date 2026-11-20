/**
 * Defaults for Reply, Reply All and Forward: who it goes to, the subject, the message it
 * links to and the quoted original (always plain text, see `quoteBlocks`).
 */

import { messageTime } from "../mail/format.ts";
import type { Message, Person } from "../mail/model.ts";
import { type Recipient, sameAddress } from "./addresses.ts";
import type { Block } from "./editorModel.ts";

export type ReplyMode = "reply" | "replyAll" | "forward";

/** The message a reply answers: the newest one not sent by the person, else the newest. */
export function targetMessage(
  messages: Message[],
  mine: (address: string) => boolean,
): Message | null {
  for (let i = messages.length - 1; i >= 0; i--) {
    const m = messages[i];
    if (m && !mine(m.from.address)) return m;
  }
  return messages.at(-1) ?? null;
}

const recipient = (p: Person): Recipient =>
  p.name && p.name !== p.address ? { name: p.name, address: p.address } : { address: p.address };

function unique(people: Person[], exclude: string[]): Recipient[] {
  const seen = [...exclude];
  const out: Recipient[] = [];
  for (const p of people) {
    if (p.address === "" || seen.some((a) => sameAddress(a, p.address))) continue;
    seen.push(p.address);
    out.push(recipient(p));
  }
  return out;
}

/** Default To and Cc for a mode. */
export function defaultRecipients(
  mode: ReplyMode,
  target: Message,
  mine: (address: string) => boolean,
): { to: Recipient[]; cc: Recipient[] } {
  if (mode === "forward") return { to: [], cc: [] };
  const own = (p: Person) => mine(p.address);
  // A reply to one's own message goes to its recipients again.
  const toPeople = own(target.from) ? target.to.filter((p) => !own(p)) : [target.from];
  const to = unique(toPeople, []);
  if (mode === "reply") return { to, cc: [] };
  const ccPeople = [...target.to, ...target.cc].filter((p) => !own(p));
  return {
    to,
    cc: unique(
      ccPeople,
      to.map((r) => r.address),
    ),
  };
}

const PREFIX = /^\s*((re|fwd?|aw|wg|sv|vs)\s*(\[\d+\])?\s*:\s*)+/i;

/** "Re: …" or "Fwd: …", without doubling an existing prefix of the same kind. */
export function replySubject(mode: ReplyMode, subject: string): string {
  const base = subject.trim() === "(No Subject)" ? "" : subject.trim();
  const prefix = mode === "forward" ? "Fwd: " : "Re: ";
  const existing = PREFIX.exec(base)?.[0] ?? "";
  const sameKind =
    mode === "forward"
      ? /^\s*(fwd?|wg)\s*:/i.test(existing)
      : /^\s*(re|aw|sv|vs)\s*:/i.test(existing);
  return sameKind ? base : `${prefix}${base.slice(existing.length)}`;
}

const who = (p: Person) =>
  p.name && p.name !== p.address ? `${p.name} <${p.address}>` : p.address;
const list = (people: Person[]) => people.map(who).join(", ");

/** The original's text as it is quoted; a note when it has no text. */
function originalText(text: string | null, hasHtml: boolean): string {
  if (text !== null) return text.replace(/\s+$/, "");
  return hasHtml
    ? "(The original message is formatted (HTML) only and is not included.)"
    : "(The original message has no text.)";
}

/** The header line(s) above the quoted original. */
export function quoteHead(mode: ReplyMode, target: Message, now: Date): string[] {
  if (mode !== "forward")
    return [`On ${messageTime(target.date, now)}, ${who(target.from)} wrote:`];
  const lines = [
    "Forwarded Message",
    `From: ${who(target.from)}`,
    `Date: ${messageTime(target.date, now)}`,
  ];
  return lines;
}

/**
 * The quoted original as model blocks: plain text only (no formatting from the original
 * is ever taken over), inside a quote for a reply and after a header for a forward.
 */
export function quoteBlocks(
  mode: ReplyMode,
  target: Message,
  subject: string,
  body: { text: string | null; hasHtml: boolean },
  now: Date,
): Block[] {
  const lines = originalText(body.text, body.hasHtml).split("\n");
  const paragraphs: Block[] = lines.map((line) => ({
    kind: "paragraph",
    content: line === "" ? [] : [{ text: line }],
  }));
  if (mode !== "forward")
    return [
      { kind: "paragraph", content: [] },
      { kind: "paragraph", content: [{ text: quoteHead(mode, target, now)[0] ?? "" }] },
      { kind: "quote", children: paragraphs },
    ];
  const head = [
    "---------- Forwarded Message ----------",
    `From: ${who(target.from)}`,
    `Date: ${messageTime(target.date, now)}`,
    `Subject: ${subject}`,
    ...(target.to.length > 0 ? [`To: ${list(target.to)}`] : []),
    ...(target.cc.length > 0 ? [`Cc: ${list(target.cc)}`] : []),
    "",
  ];
  return [
    { kind: "paragraph", content: [] },
    ...head.map((line): Block => ({
      kind: "paragraph",
      content: line === "" ? [] : [{ text: line }],
    })),
    ...paragraphs,
  ];
}

/** Forward header rows for the preview (`dl` in the composer). */
export function forwardRows(target: Message, subject: string, now: Date): [string, string][] {
  const rows: [string, string][] = [
    ["From", who(target.from)],
    ["Date", messageTime(target.date, now)],
    ["Subject", subject],
  ];
  if (target.to.length > 0) rows.push(["To", list(target.to)]);
  if (target.cc.length > 0) rows.push(["Cc", list(target.cc)]);
  return rows;
}

export function previewText(body: { text: string | null; hasHtml: boolean }): string {
  return originalText(body.text, body.hasHtml);
}
