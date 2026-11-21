/** Recipient addresses as the composer handles them. */

export interface Recipient {
  /** Display name, when known. */
  name?: string;
  address: string;
  /** Not a complete address: shown as an error chip and never sent. */
  bad?: boolean;
}

/**
 * A complete address as the server accepts it (wemailit-core `check_address`): at most
 * 254 characters, a dot-atom local part, `@`, and a domain of letters, digits, hyphens
 * and dots with at least one dot (so `name@example` is caught as incomplete).
 */
export function isCompleteAddress(address: string): boolean {
  if (address.length > 254) return false;
  const at = address.lastIndexOf("@");
  if (at <= 0) return false;
  const local = address.slice(0, at);
  const domain = address.slice(at + 1);
  const atom = /^[A-Za-z0-9!#$%&'*+/=?^_`{|}~-]+$/;
  if (!local.split(".").every((part) => atom.test(part))) return false;
  if (!/^[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$/.test(domain)) return false;
  return domain.split(".").every((label) => !label.startsWith("-") && !label.endsWith("-"));
}

/**
 * One piece of typed or pasted text as a recipient: `name@example.org`,
 * `Name <name@example.org>` or `"Name" <name@example.org>`.
 */
export function parseRecipient(raw: string): Recipient | null {
  const text = raw.trim();
  if (text === "") return null;
  const angled = /^(.*?)<([^<>]*)>$/.exec(text);
  if (angled) {
    const name = (angled[1] ?? "")
      .trim()
      .replace(/^"(.*)"$/, "$1")
      .trim();
    const address = (angled[2] ?? "").trim();
    const recipient: Recipient = { address };
    if (name !== "") recipient.name = name;
    if (!isCompleteAddress(address)) recipient.bad = true;
    return recipient;
  }
  return isCompleteAddress(text) ? { address: text } : { address: text, bad: true };
}

/** Text split at commas, semicolons and line breaks (outside angle brackets and quotes). */
export function splitRecipients(text: string): string[] {
  const parts: string[] = [];
  let current = "";
  let quoted = false;
  let angled = false;
  for (const ch of text) {
    if (ch === '"') quoted = !quoted;
    else if (ch === "<" && !quoted) angled = true;
    else if (ch === ">" && !quoted) angled = false;
    if (!quoted && !angled && (ch === "," || ch === ";" || ch === "\n")) {
      parts.push(current);
      current = "";
    } else current += ch;
  }
  parts.push(current);
  return parts.map((p) => p.trim()).filter((p) => p !== "");
}

export const sameAddress = (a: string, b: string) =>
  a.trim().toLowerCase() === b.trim().toLowerCase();
