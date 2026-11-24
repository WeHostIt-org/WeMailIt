// Name matching for contacts, the same rules as the engine's (`contacts::fold`,
// `contacts::name_key`), and the look-alike checks of the message list.
//
// Every name here comes from someone else (a sender, a card on the mail server):
// it is compared and shown as text only.

import type { ContactLabelWire } from "../api/types.ts";

/** Letters that do not split into a base letter and a mark under NFD (lower case). */
const SPECIAL: Record<string, string> = {
  æ: "ae",
  ð: "d",
  đ: "d",
  ħ: "h",
  ı: "i",
  ĳ: "ij",
  ĸ: "k",
  ł: "l",
  ŀ: "l",
  ŉ: "n",
  ŋ: "n",
  ø: "o",
  œ: "oe",
  ß: "ss",
  þ: "th",
  ŧ: "t",
  ſ: "s",
};

/**
 * Code points that show nothing although they are not marks, format or control
 * characters (those go by their category): fillers, the blank Braille pattern, the
 * object replacement character, variation selectors, tag characters.
 */
const BLANK: readonly (readonly [number, number])[] = [
  [0x034f, 0x034f],
  [0x115f, 0x1160],
  [0x17b4, 0x17b5],
  [0x180b, 0x180f],
  [0x2061, 0x2064],
  [0x2800, 0x2800],
  [0x3164, 0x3164],
  [0xfe00, 0xfe0f],
  [0xffa0, 0xffa0],
  [0xfffc, 0xfffc],
  [0xe0000, 0xe007f],
  [0xe0100, 0xe01ef],
];

/** Marks, format characters and control characters: dropped by `fold`. */
const DROPPED = /^[\p{Mn}\p{Me}\p{Cf}\p{Cc}]$/u;

/** Format and control characters: they show nothing. */
const INVISIBLE = /^[\p{Cf}\p{Cc}]$/u;

/** Unicode White_Space (JavaScript's `\s` also takes U+FEFF, a format character). */
const WHITE_SPACE = /^[\t\n\v\f\r \u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]$/u;

const isBlank = (n: number) => BLANK.some(([from, to]) => n >= from && n <= to);

/**
 * `text` without the characters that show nothing (zero-width spaces and joiners,
 * direction marks and isolates, the BOM, tag characters, variation selectors,
 * fillers…), for showing someone else's name. Spaces, line breaks and letters stay.
 */
export function withoutHidden(text: string): string {
  let out = "";
  for (const c of text) {
    if (WHITE_SPACE.test(c)) out += c;
    else if (!INVISIBLE.test(c) && !isBlank(c.codePointAt(0) ?? 0)) out += c;
  }
  return out;
}

/**
 * `text` folded for searching and matching, exactly as the engine folds it
 * (`contacts::fold`): NFKC (fullwidth letters become ASCII), lower case, NFD; then every
 * mark, format, control, tag, variation-selector and blank character is dropped, white
 * space becomes one space between words, and the letters NFD does not split are
 * replaced (æ → ae, ß → ss…). Both sides are checked against the same vectors
 * (`crates/wemailit-core/src/contacts/fold_vectors.json`).
 */
export function fold(text: string): string {
  const decomposed = text.normalize("NFKC").toLowerCase().normalize("NFD");
  let out = "";
  let space = false;
  for (const c of decomposed) {
    if (WHITE_SPACE.test(c)) {
      space = out !== "";
      continue;
    }
    if (DROPPED.test(c) || isBlank(c.codePointAt(0) ?? 0)) continue;
    if (space) {
      out += " ";
      space = false;
    }
    out += SPECIAL[c] ?? c;
  }
  return out;
}

/** The key two names are compared by: `fold` without any space. */
export function nameKey(text: string): string {
  return fold(text).replace(/ /g, "");
}

/**
 * The key two addresses are compared by: trimmed, with ASCII letters in lower case only,
 * so a non-ASCII letter never becomes equal to an ASCII one.
 */
export function addressKey(address: string): string {
  return address.trim().replace(/[A-Z]/g, (c) => c.toLowerCase());
}

/** Folded text split into words, also at `@ . _ - +` (as the engine searches). */
const searchWords = (text: string) => fold(text).replace(/[@._+-]/g, " ");

/**
 * True when every piece of `query` (its words, also split at `@ . _ - +`) starts a word
 * of `text`, both folded: the engine’s search rule.
 */
export function wordsStart(text: string, query: string): boolean {
  const words = searchWords(query).split(" ").filter(Boolean);
  if (words.length === 0) return false;
  const hay = ` ${searchWords(text)}`;
  return words.every((w) => hay.includes(` ${w}`));
}

/** Alphabets a Latin name can be faked with. */
const SCRIPTS = [
  /\p{Script=Latin}/u,
  /\p{Script=Cyrillic}/u,
  /\p{Script=Greek}/u,
  /\p{Script=Armenian}/u,
  /\p{Script=Cherokee}/u,
] as const;

/**
 * True when one word of `text` mixes letters of different alphabets, such as a
 * Cyrillic "а" in a Latin name ("Pаypal"). Names wholly in one alphabet, or words
 * in different alphabets side by side, are not mixed.
 */
export function mixesAlphabets(text: string): boolean {
  // On the folded key, as the engine checks: fullwidth letters are ASCII by then, and
  // nothing hidden splits a word.
  for (const word of fold(text).split(" ")) {
    let found = 0;
    for (const script of SCRIPTS) if (script.test(word)) found += 1;
    if (found > 1) return true;
  }
  return false;
}

/** True when the name looks like an email address (it has an "@" with text around it). */
export function looksLikeAddress(name: string): boolean {
  return /\S@\S/u.test(withoutHidden(name)) || /\S[＠﹫]\S/u.test(name);
}

/** Why a sender's own name is not shown alone in the message list. */
export type LookAlike =
  /** The name is one of your contacts', but the address is not saved for them. */
  | { kind: "contactName"; contactName: string }
  /** The name looks like a different email address. */
  | { kind: "addressName" }
  /** The name mixes alphabets. */
  | { kind: "mixedAlphabets" };

/** What the sender check (`checkSenders`) knows of one sender. */
export interface SenderFacts {
  /** The contact saved with this address. */
  saved?: { name: string; contactId?: string; bookName?: string; readOnly?: boolean } | null;
  /** Not saved, but a contact has the name the sender gives. */
  nameClash?: { name: string; contactId?: string; addresses?: string[] } | null;
}

/** How the message list names a sender. */
export interface SenderLabel {
  /** The text to show. */
  text: string;
  /** Show the real address next to it (always when there is a warning). */
  address: string | null;
  /** Your saved name for this address. */
  saved: boolean;
  /** Why the sender's own name cannot be trusted; null when it can. */
  warning: LookAlike | null;
}

/**
 * The name the message list shows for a sender: your saved name when the address is
 * in your contacts; otherwise the name the sender gives, unless it matches a contact's
 * name, looks like an address or mixes alphabets: then the real address with a
 * warning. The name never hides the address.
 */
export function senderLabel(
  address: string,
  name: string | null | undefined,
  facts: SenderFacts | null | undefined,
): SenderLabel {
  const given = withoutHidden(name ?? "").trim();
  const savedName = facts?.saved?.name.trim() ?? "";
  if (facts?.saved && savedName !== "")
    return { text: savedName, address: null, saved: true, warning: null };
  if (facts?.saved) return { text: address, address: null, saved: true, warning: null };
  let warning: LookAlike | null = null;
  if (facts?.nameClash && given !== "")
    warning = { kind: "contactName", contactName: facts.nameClash.name };
  else if (given !== "" && looksLikeAddress(given) && addressKey(given) !== addressKey(address))
    warning = { kind: "addressName" };
  else if (given !== "" && mixesAlphabets(given)) warning = { kind: "mixedAlphabets" };
  if (warning) return { text: address, address, saved: false, warning };
  return { text: given === "" ? address : given, address: null, saved: false, warning: null };
}

/** The sentence that says why a sender's name is not trusted. */
export function lookAlikeText(warning: LookAlike): string {
  switch (warning.kind) {
    case "contactName":
      return `Uses the name of your contact ${warning.contactName}, from an address not saved for them.`;
    case "addressName":
      return "The sender’s name looks like a different address.";
    case "mixedAlphabets":
      return "The sender’s name mixes letters of different alphabets, so it may imitate another name.";
  }
}

/** The heading letter of a sort key: `A`–`Z`, else `#`. */
export function letterOf(key: string): string {
  const c = fold(key).charAt(0);
  return /^[a-z]$/.test(c) ? c.toUpperCase() : "#";
}

/** Up to two initials of a name, for the round picture of a contact without a photo. */
export function initialsOf(name: string): string {
  const words = withoutHidden(name)
    .split(/[\s@._-]+/u)
    .filter((w) => /\p{L}/u.test(w));
  const first = words[0];
  if (!first) return "#";
  const last = words.length > 1 ? words[words.length - 1] : undefined;
  const take = (w: string) => Array.from(w).find((c) => /\p{L}/u.test(c)) ?? "";
  return (take(first) + (last ? take(last) : "")).toUpperCase();
}

/** The plain words for a label of a contact's address. */
export function labelText(label: ContactLabelWire | null | undefined): string | null {
  if (!label) return null;
  switch (label.kind) {
    case "work":
      return "Work";
    case "home":
      return "Home";
    case "mobile":
      return "Mobile";
    case "fax":
      return "Fax";
    case "custom":
      return label.custom?.trim() ? label.custom.trim() : "Other";
    default:
      return "Other";
  }
}
