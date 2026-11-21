/**
 * Search text rules shared by the sample data, the fake server and the highlighting in
 * the message list. They follow the server's (`wemailit-core`, `search.rs`): the text is
 * plain words, never query syntax; every word must match a whole word, and the last one
 * also the start of a longer word; case and accents are ignored. Punctuation splits
 * words, so `bob@example.org` matches the words `bob`, `example` and `org` in order.
 */

/** The server's limits (`EngineLimits`): longer text is refused, never cut. */
export const MAX_SEARCH_CHARS = 200;
export const MAX_SEARCH_WORDS = 10;

/** Lower case without accents: `Müller` → `muller`. */
export function fold(text: string): string {
  return text
    .normalize("NFD")
    .replace(/\p{M}+/gu, "")
    .toLowerCase();
}

/** The words of `text`, folded: runs of letters and digits. */
export function words(text: string): string[] {
  return fold(text).match(/[\p{L}\p{N}]+/gu) ?? [];
}

/** What a search text asks for: each term is a phrase of words, in order. */
export interface SearchTerms {
  /** One entry per word typed (split at spaces), each the words it holds. */
  phrases: string[][];
}

/** Why a search text is refused, in words that can be shown; null when it is fine. */
export function searchProblem(text: string): string | null {
  if (Array.from(text).length > MAX_SEARCH_CHARS || termsOf(text).length > MAX_SEARCH_WORDS)
    return `Use at most ${String(MAX_SEARCH_CHARS)} characters and ${String(MAX_SEARCH_WORDS)} words.`;
  return null;
}

function termsOf(text: string): string[] {
  return text.split(/\s+/u).filter((w) => /[\p{L}\p{N}]/u.test(w));
}

/** The terms of a search text; no phrases when nothing in it can match. */
export function parseSearch(text: string): SearchTerms {
  return {
    phrases: termsOf(text)
      .map(words)
      .filter((p) => p.length > 0),
  };
}

/** Whether the words `hay` hold `phrase` in order; `prefix`: its last word may be cut short. */
function holds(hay: string[], phrase: string[], prefix: boolean): boolean {
  const last = phrase.length - 1;
  for (let start = 0; start + phrase.length <= hay.length; start += 1) {
    const ok = phrase.every((w, i) => {
      const h = hay[start + i] ?? "";
      return prefix && i === last ? h.startsWith(w) : h === w;
    });
    if (ok) return true;
  }
  return false;
}

/**
 * Whether `texts` (the fields of one message or conversation) match: every phrase in one
 * of the fields, the last phrase also as the start of a longer word.
 */
export function matches(texts: string[], terms: SearchTerms): boolean {
  if (terms.phrases.length === 0) return false;
  const fields = texts.map(words);
  const last = terms.phrases.length - 1;
  return terms.phrases.every((phrase, i) => fields.some((f) => holds(f, phrase, i === last)));
}

/** A piece of text, marked when it is a word the search found. */
export interface TextPart {
  text: string;
  hit: boolean;
}

/**
 * `text` split into pieces, with the words that match a searched word marked (whole
 * words; the last searched word also marks longer words it starts). Plain strings only:
 * the caller renders them as text nodes.
 */
export function highlight(text: string, terms: SearchTerms): TextPart[] {
  const exact = new Set(terms.phrases.flat());
  const lastPhrase = terms.phrases[terms.phrases.length - 1];
  const prefix = lastPhrase?.[lastPhrase.length - 1];
  if (exact.size === 0) return [{ text, hit: false }];
  const parts: TextPart[] = [];
  let at = 0;
  for (const m of text.matchAll(/[\p{L}\p{N}\p{M}]+/gu)) {
    const word = fold(m[0]);
    if (!(exact.has(word) || (prefix !== undefined && word.startsWith(prefix)))) continue;
    if (m.index > at) parts.push({ text: text.slice(at, m.index), hit: false });
    parts.push({ text: m[0], hit: true });
    at = m.index + m[0].length;
  }
  if (at < text.length) parts.push({ text: text.slice(at), hit: false });
  return parts;
}
