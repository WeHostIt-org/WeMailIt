/**
 * Signatures and templates in the composer (design/mockups/signatures-templates.html,
 * views 3 and 5).
 *
 * **The signature block (D7, D10).** The composer's editor keeps only its allow-listed
 * model (`editorModel.ts`), which has no place for a marked block: an attribute on a line
 * would not survive editing. So the signature is held apart from the text, as its own
 * blocks, and shown as its own editable region under the text and above the quote (D6).
 * What is saved and sent puts it back in one piece: the formatted version wraps it in
 * `<div data-wemailit-signature="">` (no name; the engine removes the marker from a sent
 * message), the plain text version puts the "-- " line above it when that setting is
 * on. A draft opened again is split at that wrapper, so it still
 * knows its signature; a draft of another program has no wrapper and its signature is
 * plain text in the body.
 *
 * **Placeholders (D18).** The words "[First Name]", "[Full Name]", "[My Name]" and
 * "[Today]" in a template's text. They are filled when the template goes into a
 * message; one that cannot be filled stays in the text as it is, and Send asks first.
 */

import type { SignatureFullWire, TemplateWire } from "../api/signatures.ts";
import {
  type Block,
  blocksFromHtml,
  blocksFromText,
  type Inline,
  picturesOf,
  toHtml,
  withoutFormatting,
  withoutPictures,
} from "./editorModel.ts";
import { type DraftPicture, pictureFromDataUrl } from "./inlinePictures.ts";

/** The attribute that marks the signature in a saved or sent message (D7). */
export const SIGNATURE_ATTR = "data-wemailit-signature";

/** The signature of a message being written. */
export interface ComposerSignature {
  /** The signature it came from; null for one read from a draft. */
  id: string | null;
  name: string;
  blocks: Block[];
  /** Edited in this message (D8, D9). */
  edited: boolean;
}

/** The four placeholders (D18), as the text holds them. */
export const PLACEHOLDERS = ["First Name", "Full Name", "My Name", "Today"] as const;
export type Placeholder = (typeof PLACEHOLDERS)[number];

export const placeholderText = (p: Placeholder): string => `[${p}]`;

const PLACEHOLDER_RE = /\[(First Name|Full Name|My Name|Today)\]/g;

/** A signature's text as composer blocks, its pictures as the draft's own (new ids). */
export function signatureBlocks(s: Pick<SignatureFullWire, "format" | "body" | "pictures">): {
  blocks: Block[];
  pictures: DraftPicture[];
} {
  if (s.format === "plain") return { blocks: blocksFromText(s.body), pictures: [] };
  const known = new Map(s.pictures.map((p) => [p.contentId, p]));
  const blocks = blocksFromHtml(s.body, { known: (id) => known.has(id) });
  const pictures: DraftPicture[] = [];
  const ids = new Map<string, string>();
  for (const b of picturesOf(blocks)) {
    if (ids.has(b.id)) continue;
    const p = known.get(b.id);
    const picture = p
      ? pictureFromDataUrl(`data:${p.contentType};base64,${p.contentBase64}`, p.filename)
      : null;
    if (!picture) continue;
    // Its details were removed when the signature was saved (D5).
    pictures.push({ ...picture, keepDetails: false, clean: true });
    ids.set(b.id, picture.id);
  }
  return { blocks: renamePictures(blocks, ids), pictures };
}

function renamePictures(blocks: Block[], ids: Map<string, string>): Block[] {
  return blocks.flatMap((b): Block[] => {
    if (b.kind === "picture") {
      const id = ids.get(b.id);
      return id ? [{ ...b, id }] : [];
    }
    if (b.kind === "quote") return [{ kind: "quote", children: renamePictures(b.children, ids) }];
    return [b];
  });
}

/** The signature as it goes in a plain text message: its pictures as their descriptions. */
export function plainSignature(blocks: Block[]): Block[] {
  return withoutFormatting(withoutPictures(blocks));
}

/** The blocks of the whole text: yours, the signature ("-- " first in plain text), no quote. */
export function withSignature(
  body: Block[],
  signature: ComposerSignature | null | undefined,
  format: "rich" | "plain",
  dashLine: boolean,
): Block[] {
  if (!signature || signature.blocks.length === 0) return body;
  if (format === "rich") return [...body, ...signature.blocks];
  const dash: Block[] = dashLine ? [{ kind: "paragraph", content: [{ text: "-- " }] }] : [];
  return [...body, ...dash, ...plainSignature(signature.blocks)];
}

/**
 * The formatted signature in its wrapper (D7); "" for none. The marker is bare: the
 * signature's name is private ("Only you see it"), so it is never written into the
 * message. The engine also takes the marker out of every message that is sent; only a
 * saved draft keeps it.
 */
export function signatureHtml(
  signature: ComposerSignature | null | undefined,
  html: (blocks: Block[]) => string = toHtml,
): string {
  if (!signature || signature.blocks.length === 0) return "";
  return `<div ${SIGNATURE_ATTR}="">${html(signature.blocks)}</div>`;
}

/**
 * A saved draft's HTML split at the signature's wrapper: the rest, and the signature's
 * own HTML; no signature when there is no wrapper (another program's draft). Its name
 * is not in the draft: a draft opened again shows its signature without one. An older
 * draft whose marker held a name gives that name back.
 */
export function splitSignature(html: string): {
  rest: string;
  signature: { name: string; html: string } | null;
} {
  if (!html.includes(SIGNATURE_ATTR)) return { rest: html, signature: null };
  const doc = new DOMParser().parseFromString(html, "text/html");
  const wrap = doc.body.querySelector(`[${SIGNATURE_ATTR}]`);
  if (!wrap) return { rest: html, signature: null };
  const signature = { name: wrap.getAttribute(SIGNATURE_ATTR) ?? "", html: wrap.innerHTML };
  wrap.remove();
  return { rest: doc.body.innerHTML, signature };
}

/** The defaults for an account: its New Messages or Replies And Forwards signature. */
export function defaultSignatureId(
  defaults: { accountId: string; newMessages: string | null; replies: string | null }[],
  accountId: string,
  reply: boolean,
): string | null {
  const d = defaults.find((x) => x.accountId === accountId);
  return (reply ? d?.replies : d?.newMessages) ?? null;
}

/** The values placeholders are filled with; null for one that cannot be. */
export interface PlaceholderValues {
  firstName: string | null;
  fullName: string | null;
  myName: string | null;
  today: string;
}

/** A name from a recipient: the name given, else made from the address ("maria.lopez"). */
export function namesOf(r: { name?: string | null; address: string } | undefined): {
  first: string | null;
  full: string | null;
} {
  if (!r) return { first: null, full: null };
  const given = r.name?.trim() ?? "";
  if (given !== "") return { first: given.split(/\s+/)[0] ?? null, full: given };
  const local = r.address.split("@")[0] ?? "";
  const words = local
    .split(/[._-]+/)
    .filter((w) => /^[a-z]{2,}$/i.test(w))
    .map((w) => `${w.charAt(0).toUpperCase()}${w.slice(1).toLowerCase()}`);
  if (words.length === 0) return { first: null, full: null };
  return { first: words[0] ?? null, full: words.join(" ") };
}

/** Today written out in the person's language and time zone ("9 December 2026"). */
export function todayText(now: Date, locale?: string): string {
  return now.toLocaleDateString(locale, { day: "numeric", month: "long", year: "numeric" });
}

function fill(text: string, v: PlaceholderValues): string {
  return text.replace(PLACEHOLDER_RE, (whole, name: string) => {
    const value =
      name === "First Name"
        ? v.firstName
        : name === "Full Name"
          ? v.fullName
          : name === "My Name"
            ? v.myName
            : v.today;
    return value ?? whole;
  });
}

function fillInlines(inlines: Inline[], v: PlaceholderValues): Inline[] {
  return inlines.map((i) => ({ ...i, text: fill(i.text, v) }));
}

/** The blocks with every placeholder that can be filled filled in. */
export function fillPlaceholders(blocks: Block[], v: PlaceholderValues): Block[] {
  return blocks.map((b): Block => {
    switch (b.kind) {
      case "paragraph":
        return { kind: "paragraph", content: fillInlines(b.content, v) };
      case "bullets":
      case "numbers":
        return { kind: b.kind, items: b.items.map((item) => fillInlines(item, v)) };
      case "quote":
        return { kind: "quote", children: fillPlaceholders(b.children, v) };
      case "picture":
        return b;
    }
  });
}

/** The placeholders still in a text, each once, in order. */
export function unfilledIn(text: string): Placeholder[] {
  const found: Placeholder[] = [];
  for (const m of text.matchAll(PLACEHOLDER_RE)) {
    const p = m[1] as Placeholder;
    if (!found.includes(p)) found.push(p);
  }
  return found;
}

/** A subject without its "Re:" and "Fwd:" (D20). */
export function bareSubject(subject: string): string {
  let s = subject.trim();
  for (;;) {
    const next = s.replace(/^(re|fwd?|aw|wg|sv|vs)\s*(\[\d+\])?\s*:\s*/i, "");
    if (next === s) return s;
    s = next;
  }
}

/** A template's text as composer blocks, its pictures as the draft's own (D22 in plain). */
export function templateBlocks(
  t: Pick<TemplateWire, "html">,
  pictures: Map<string, { contentType: string; contentBase64: string; filename: string }>,
  format: "rich" | "plain",
): { blocks: Block[]; pictures: DraftPicture[] } {
  const blocks = blocksFromHtml(t.html, { known: (id) => pictures.has(id) });
  if (format === "plain")
    return { blocks: withoutFormatting(withoutPictures(blocks)), pictures: [] };
  const out: DraftPicture[] = [];
  const ids = new Map<string, string>();
  for (const b of picturesOf(blocks)) {
    if (ids.has(b.id)) continue;
    const p = pictures.get(b.id);
    const picture = p
      ? pictureFromDataUrl(`data:${p.contentType};base64,${p.contentBase64}`, p.filename)
      : null;
    if (!picture) continue;
    out.push(picture);
    ids.set(b.id, picture.id);
  }
  return { blocks: renamePictures(blocks, ids), pictures: out };
}
