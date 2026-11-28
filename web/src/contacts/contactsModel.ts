/**
 * The Contacts window's words and the links it builds (design/mockups/contacts.html).
 * Pure functions only. Everything a card holds comes from the mail server: it is shown
 * as text, and links are built only from the validated fields (`dial`, email addresses,
 * http/https websites).
 */

import type {
  ContactCardWire,
  ContactLabelWire,
  ContactsSyncWire,
  ContactsTriedWire,
} from "../api/types.ts";

export const plural = (n: number, one: string, many: string): string =>
  `${String(n)} ${n === 1 ? one : many}`;

/** What choosing a default book needs of an address book. */
interface BookFacts {
  readOnly: boolean;
  /** The server's word that this is the account's own default book (`AddressBookView`). */
  personal: boolean;
}

/**
 * An account's own default address book (its Personal Address Book): the book the server
 * marks `personal` when it is writable, else the first writable book in the server's
 * order. Never a guess from the book's name (a translated SOGo names it otherwise). null
 * when the account has no writable book.
 */
export function defaultBook<B extends BookFacts>(books: readonly B[]): B | null {
  return books.find((b) => b.personal && !b.readOnly) ?? books.find((b) => !b.readOnly) ?? null;
}

/**
 * The book Add To Contacts starts with: the default book of the account the message came
 * to, else (that account has no book of its own) the first account's.
 */
export function bookForAccount<B extends BookFacts>(
  choices: readonly { accountId: string; books: readonly B[] }[],
  accountId: string | null,
): { book: B | null; ownAccount: boolean } {
  const own = choices.find((c) => c.accountId === accountId);
  const book = own ? defaultBook(own.books) : null;
  if (book) return { book, ownAccount: true };
  for (const c of choices) {
    const other = defaultBook(c.books);
    if (other) return { book: other, ownAccount: false };
  }
  return { book: null, ownAccount: false };
}

const LABELS: Record<string, string> = {
  work: "Work",
  home: "Home",
  mobile: "Mobile",
  fax: "Fax",
  other: "Other",
};

/** A field's label: the usual words, or the card's own text for `custom`. */
export function labelText(label: ContactLabelWire | null | undefined): string {
  if (!label) return "Other";
  if (label.kind === "custom") return label.custom?.trim() || "Other";
  return LABELS[label.kind] ?? "Other";
}

const MONTHS = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
];

/** "21 April 1988", or "21 April" without a year. */
export function birthdayText(b: ContactCardWire["birthday"]): string {
  if (!b) return "";
  const month = MONTHS[b.month - 1];
  if (!month || b.day < 1 || b.day > 31) return "";
  return b.year ? `${String(b.day)} ${month} ${String(b.year)}` : `${String(b.day)} ${month}`;
}

/** A postal address as lines (street; code and town; region; country). */
export function addressLines(a: ContactCardWire["addresses"][number]): string[] {
  return [a.street, [a.code, a.locality].filter(Boolean).join(" "), a.region, a.country]
    .map((l) => l.trim())
    .filter((l) => l !== "");
}

/** The number for `tel:`/`sms:`: digits with an optional leading "+", else null. */
export function dialable(dial: string | null | undefined): string | null {
  return dial && /^\+?[0-9]{2,20}$/.test(dial) ? dial : null;
}

/** A website that may be a link: http or https, no user name or password in it. */
export function safeWebsite(url: string): string | null {
  try {
    const u = new URL(url);
    if ((u.protocol !== "https:" && u.protocol !== "http:") || u.username || u.password)
      return null;
    return u.href;
  } catch {
    return null;
  }
}

/** The photo as an image source: a PNG, JPEG, GIF or WebP `data:` URL only (never SVG). */
export function safePhoto(photo: string | null | undefined): string | null {
  return photo && /^data:image\/(?:png|jpeg|gif|webp);base64,[A-Za-z0-9+/]+=*$/.test(photo)
    ? photo
    : null;
}

/**
 * Open In Maps: Android phones choose their own maps app (`geo:`); elsewhere the
 * address goes to Apple's maps, which sends other systems on to a map in the browser.
 */
export function mapsUrl(lines: string[], userAgent: string): string {
  const q = encodeURIComponent(lines.join(", "));
  return /Android/i.test(userAgent) ? `geo:0,0?q=${q}` : `https://maps.apple.com/?q=${q}`;
}

/** Where Open In Maps sends the address, in words (the address leaves WeMailIt). */
export function mapsProvider(userAgent: string): string {
  return /Android/i.test(userAgent)
    ? "Hands the address to your maps app"
    : "Sends the address to Apple Maps";
}

/** Plain words for the fields WeMailIt cannot show, where there are some. */
const FIELD_WORDS: Record<string, string> = {
  IMPP: "an instant messaging address",
  "X-SOCIALPROFILE": "a social profile",
  RELATED: "related people",
  "X-ABRELATEDNAMES": "related people",
  KEY: "a key",
  GEO: "a location",
  TZ: "a time zone",
  CATEGORIES: "categories",
  ANNIVERSARY: "an anniversary",
  "X-ANNIVERSARY": "an anniversary",
};

/** "a social profile and related people": the first three unknown fields in words. */
export function unknownExamples(names: readonly string[]): string {
  const words = [...new Set(names.map((n) => FIELD_WORDS[n.toUpperCase()] ?? n))].slice(0, 3);
  if (words.length <= 1) return words.join("");
  return `${words.slice(0, -1).join(", ")} and ${words[words.length - 1] ?? ""}`;
}

/** What one address tried while looking for address books gave. */
export function triedText(t: ContactsTriedWire): string {
  switch (t.reason) {
    case "not_found":
      return "Not found";
    case "redirect_refused":
      return "Sent on to another host, which WeMailIt does not follow";
    case "not_dav":
      return "No answer for contacts";
    case "no_principal":
      return "Did not say whose address books these are";
    case "no_home":
      return "Did not say where the address books are";
    default:
      return "No answer for contacts";
  }
}

const UNAVAILABLE: Record<string, string> = {
  unreachable: "could not be reached",
  no_answer: "did not answer in time",
  not_https: "does not offer an encrypted connection",
  tls: "has a certificate WeMailIt does not accept",
  not_allowed: "is on an address WeMailIt may not connect to",
};

/** A finished sync that did not bring the address books up to date, in plain words. */
export interface SyncProblem {
  title: string;
  text: string;
  tone: "warn" | "bad";
}

export function syncProblem(sync: ContactsSyncWire, email: string): SyncProblem | null {
  if (sync.state !== "finished") return null;
  switch (sync.outcome) {
    case "none_found":
      return {
        title: "No Address Books Found",
        text: `WeMailIt looked on the mail server of ${email} and found no contacts service (CardDAV) there. On a Mailcow server, contacts are kept by SOGo and WeMailIt finds them by itself; this server keeps them elsewhere or not at all. Your mail is not affected.`,
        tone: "warn",
      };
    case "sign_in_refused":
      return {
        title: "The Mail Server Refused The Sign-In For Contacts",
        text: `The mail server did not accept the password of ${email} for contacts (CardDAV), although mail works with it. Your mail is not affected. In Mailcow, an app password allows only the services ticked for it: tick DAV for it, or use one that has it. Your mail administrator can also check that SOGo is on for your mailbox.`,
        tone: "bad",
      };
    case "unavailable":
      return {
        title: "The Contacts Service Cannot Be Reached",
        text: `The contacts service of ${email} ${UNAVAILABLE[sync.reason ?? ""] ?? "could not be reached"}. Your contacts as of the last sync are still here.`,
        tone: "warn",
      };
    case "too_large_to_keep":
      return {
        title: "Too Many Contacts To Keep",
        text: `The address books of ${email} are larger than WeMailIt keeps. The contacts already here stay as they are.`,
        tone: "warn",
      };
    case "failed":
      return {
        title: "Contacts Could Not Be Synced",
        text:
          sync.errorMessage?.trim() || "The address books could not be synced. Try again later.",
        tone: "bad",
      };
    default:
      return null;
  }
}

/** "10:32" (today) or "21 Apr" for a Unix time. */
export function syncedAt(at: number | null | undefined, now: Date = new Date()): string {
  if (!at) return "";
  const d = new Date(at * 1000);
  if (d.toDateString() === now.toDateString())
    return d.toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" });
  return `${String(d.getDate())} ${(MONTHS[d.getMonth()] ?? "").slice(0, 3)}`;
}
