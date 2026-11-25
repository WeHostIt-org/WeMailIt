/**
 * The contact editor's model (design/mockups/contacts.html, view 2, and view 7's
 * "Changed On The Server"): the fields as the editor holds them, the checks on Save with
 * the mockup's words, and the difference shown when the card changed on the server.
 * Pure functions only. The server checks everything again; these checks only spare a
 * round trip and say what to fix next to the field.
 */

import type {
  ContactCardWire,
  ContactFieldsWire,
  ContactLabelWire,
  FieldProblem,
} from "../api/types.ts";
import { labelText } from "./contactsModel.ts";

export const MONTHS = [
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
] as const;

/** A label as the value of the editor's select: the kind, or `custom:` and the card's text. */
export function labelValue(l: ContactLabelWire): string {
  return l.kind === "custom" ? `custom:${l.custom ?? ""}` : l.kind;
}

export function labelFromValue(v: string): ContactLabelWire {
  return v.startsWith("custom:") ? { kind: "custom", custom: v.slice(7) } : { kind: v };
}

/** The fixed labels the editor offers (a label from the card is offered too). */
export const EMAIL_LABELS = ["work", "home", "other"] as const;
export const PHONE_LABELS = ["mobile", "work", "home", "fax", "other"] as const;
export const ADDRESS_LABELS = ["work", "home", "other"] as const;

/** The latest year a birthday may have: the current year, as the server checks it. */
export const lastYear = (): number => new Date().getFullYear();

/** Most characters of the editor's fields (the server has its own, equal or larger, caps). */
export const MAX = { text: 1000, email: 254, phone: 100, url: 2048, note: 10000, rows: 50 };

export interface Row {
  /** Keeps a row's inputs when another row is removed. */
  key: number;
  label: ContactLabelWire;
  value: string;
}

export interface AddressRow {
  key: number;
  label: ContactLabelWire;
  street: string;
  locality: string;
  region: string;
  code: string;
  country: string;
}

/** What the editor holds: the fields as typed, the birthday as its three inputs. */
export interface Draft {
  given: string;
  family: string;
  additional: string;
  nickname: string;
  company: string;
  title: string;
  emails: Row[];
  phones: Row[];
  addresses: AddressRow[];
  bday: { d: string; m: string; y: string };
  website: string;
  note: string;
}

let nextKey = 1;
export const rowKey = (): number => nextKey++;

export function blankFields(): ContactFieldsWire {
  return {
    given: "",
    family: "",
    additional: "",
    nickname: "",
    company: "",
    title: "",
    emails: [],
    phones: [],
    addresses: [],
    birthday: null,
    website: "",
    note: "",
  };
}

/** The fields of a card as the server read it (`base` of a change). */
export function fieldsOfCard(card: ContactCardWire): ContactFieldsWire {
  return {
    given: card.name.given,
    family: card.name.family,
    additional: card.name.additional,
    nickname: card.nickname,
    company: card.company,
    title: card.title,
    emails: card.emails.map((e) => ({ label: labelOf(e.label), value: e.address })),
    phones: card.phones.map((p) => ({ label: labelOf(p.label), value: p.text })),
    addresses: card.addresses.map((a) => ({
      label: labelOf(a.label),
      street: a.street,
      locality: a.locality,
      region: a.region,
      code: a.code,
      country: a.country,
    })),
    birthday: card.birthday
      ? { year: card.birthday.year ?? null, month: card.birthday.month, day: card.birthday.day }
      : null,
    website: card.websites[0] ?? "",
    note: card.note,
  };
}

function labelOf(l: ContactLabelWire): ContactLabelWire {
  return l.kind === "custom" && l.custom ? { kind: "custom", custom: l.custom } : { kind: l.kind };
}

export function draftOf(f: ContactFieldsWire): Draft {
  return {
    given: f.given,
    family: f.family,
    additional: f.additional,
    nickname: f.nickname,
    company: f.company,
    title: f.title,
    emails: f.emails.map((e) => ({ key: rowKey(), label: e.label, value: e.value })),
    phones: f.phones.map((p) => ({ key: rowKey(), label: p.label, value: p.value })),
    addresses: f.addresses.map((a) => ({ key: rowKey(), ...a })),
    bday: f.birthday
      ? {
          d: String(f.birthday.day),
          m: String(f.birthday.month),
          y: f.birthday.year ? String(f.birthday.year) : "",
        }
      : { d: "", m: "", y: "" },
    website: f.website,
    note: f.note,
  };
}

const addressEmpty = (a: AddressRow) =>
  `${a.street}${a.locality}${a.region}${a.code}${a.country}`.trim() === "";

/**
 * The fields to send: one-line fields trimmed, empty rows dropped. `rows` maps each
 * sent row back to the editor's row (for the server's `emails.2.value`).
 */
export function fieldsOfDraft(d: Draft): {
  fields: ContactFieldsWire;
  rows: { emails: number[]; phones: number[]; addresses: number[] };
} {
  const kept = <T>(list: T[], empty: (x: T) => boolean) =>
    list.map((x, i) => ({ x, i })).filter(({ x }) => !empty(x));
  const emails = kept(d.emails, (e) => e.value.trim() === "");
  const phones = kept(d.phones, (p) => p.value.trim() === "");
  const addresses = kept(d.addresses, addressEmpty);
  const day = Number(d.bday.d);
  const month = Number(d.bday.m);
  const year = d.bday.y.trim();
  return {
    fields: {
      given: d.given.trim(),
      family: d.family.trim(),
      additional: d.additional.trim(),
      nickname: d.nickname.trim(),
      company: d.company.trim(),
      title: d.title.trim(),
      emails: emails.map(({ x }) => ({ label: x.label, value: x.value.trim() })),
      phones: phones.map(({ x }) => ({ label: x.label, value: x.value.trim() })),
      addresses: addresses.map(({ x }) => ({
        label: x.label,
        street: x.street.replace(/\r\n?/g, "\n").trim(),
        locality: x.locality.trim(),
        region: x.region.trim(),
        code: x.code.trim(),
        country: x.country.trim(),
      })),
      birthday:
        d.bday.d !== "" && d.bday.m !== ""
          ? { year: year === "" ? null : Number(year), month, day }
          : null,
      website: d.website.trim(),
      note: d.note.replace(/\r\n?/g, "\n").trim(),
    },
    rows: {
      emails: emails.map(({ i }) => i),
      phones: phones.map(({ i }) => i),
      addresses: addresses.map(({ i }) => i),
    },
  };
}

/** Whether two sets of fields are the same (the editor has no changes). */
export function sameFields(a: ContactFieldsWire, b: ContactFieldsWire): boolean {
  return JSON.stringify(normal(a)) === JSON.stringify(normal(b));
}

function normal(f: ContactFieldsWire): ContactFieldsWire {
  const label = (l: ContactLabelWire): ContactLabelWire =>
    l.kind === "custom" ? { kind: "custom", custom: l.custom ?? null } : { kind: l.kind };
  return {
    ...f,
    emails: f.emails.map((e) => ({ label: label(e.label), value: e.value })),
    phones: f.phones.map((p) => ({ label: label(p.label), value: p.value })),
    addresses: f.addresses.map((a) => ({
      label: label(a.label),
      street: a.street,
      locality: a.locality,
      region: a.region,
      code: a.code,
      country: a.country,
    })),
    birthday: f.birthday
      ? { year: f.birthday.year ?? null, month: f.birthday.month, day: f.birthday.day }
      : null,
  };
}

/** The name a set of fields shows: the full name, else the company, else the email. */
export function nameOfFields(f: {
  given: string;
  additional: string;
  family: string;
  company: string;
  emails: { value: string }[];
}): string {
  const full = [f.given, f.additional, f.family]
    .map((s) => s.trim())
    .filter(Boolean)
    .join(" ");
  return full || f.company.trim() || (f.emails.find((e) => e.value.trim())?.value.trim() ?? "");
}

// ---------------------------------------------------------------- checks

/** One thing to fix: which field (`name`, `emails.0`, `bday`, `web`…) and what to say. */
export interface Problem {
  key: string;
  message: string;
}

export const MESSAGES = {
  name: "Give the contact a name, a company or an email address.",
  email: "Not a complete email address. It should look like name@example.com.",
  phone: "Use digits, spaces and + ( ) - . / only, with at least 3 digits.",
  dayMonth: "Choose both the day and the month, or neither.",
  yearAlone: "Choose the day and the month too, or leave the year empty.",
  leapDay: "That year has no 29 February.",
  daysInMonth: "That month does not have this many days.",
  website: "Start the address with https:// (or http://), for example https://example.com.",
  tooLong: "This is longer than WeMailIt saves.",
  tooMany: `WeMailIt saves at most ${String(MAX.rows)} of these.`,
  control: "Remove the control characters (such as tabs or line breaks) from this field.",
  cardTooLarge: "This contact is larger than WeMailIt saves. Shorten the notes or remove a field.",
  customLabel: "This label cannot be saved. Choose one of the labels offered.",
  notEditable: "WeMailIt cannot change this field; it stays as it is. Change it in SOGo.",
  baseTooLarge:
    "This contact holds more than WeMailIt edits (too many entries, or one too long). Change it in SOGo.",
  companyUnits:
    "This company has departments on the card that WeMailIt does not show. Change the company instead, or clear it in SOGo.",
  other: "This value cannot be saved. Check it and try again.",
};

const daysIn = (month: number): number =>
  [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month - 1] ?? 31;
const leap = (y: number) => (y % 4 === 0 && y % 100 !== 0) || y % 400 === 0;

export const isEmail = (v: string): boolean => /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(v);
export const isPhone = (v: string): boolean =>
  /^[+0-9 ()\-./]+$/.test(v) && v.replace(/\D/g, "").length >= 3;
export const isWebsite = (v: string): boolean => /^https?:\/\/[^\s/]+\.[^\s]+$/i.test(v);

/** "Enter the year as four digits, 1900 to {this year}, or leave it empty." */
export const yearMessage = (): string =>
  `Enter the year as four digits, 1900 to ${String(lastYear())}, or leave it empty.`;

/** The birthday's problem, if any (the mockup's words). */
export function birthdayProblem(b: Draft["bday"]): string | null {
  const d = b.d;
  const m = b.m;
  const y = b.y.trim();
  if ((d && !m) || (m && !d)) return MESSAGES.dayMonth;
  if (d && m) {
    const max = daysIn(Number(m));
    if (Number(d) > max) return `${MONTHS[Number(m) - 1] ?? ""} has only ${String(max)} days.`;
    if (y && (!/^\d{4}$/.test(y) || Number(y) < 1900 || Number(y) > lastYear()))
      return yearMessage();
    if (y && Number(m) === 2 && Number(d) === 29 && !leap(Number(y)))
      return `${y} has no 29 February.`;
    return null;
  }
  if (y) return MESSAGES.yearAlone;
  return null;
}

/**
 * The server's birthday code as the editor's words: the editor's own sentence when its
 * check finds the same problem, else the code's own (never another code's) sentence.
 */
export function birthdayCodeMessage(code: string, b: Draft["bday"]): string {
  const own = birthdayProblem(b);
  const kind = (msg: string | null): string | null => {
    if (msg === null) return null;
    if (msg === MESSAGES.dayMonth) return "day_month";
    if (msg === MESSAGES.yearAlone) return "year_alone";
    if (msg === yearMessage()) return "year";
    if (msg.endsWith("has no 29 February.")) return "leap_day";
    return "days_in_month";
  };
  if (own !== null && kind(own) === code) return own;
  switch (code) {
    case "day_month":
      return MESSAGES.dayMonth;
    case "days_in_month":
      return MESSAGES.daysInMonth;
    case "year":
      return yearMessage();
    case "leap_day":
      return MESSAGES.leapDay;
    case "year_alone":
      return MESSAGES.yearAlone;
    default:
      return MESSAGES.other;
  }
}

/**
 * The checks on Save, in the order the editor shows them. Values that were already on the
 * card (`base`) pass as they are: the server read and accepted them, and an address or
 * number WeMailIt would not write itself is not the person's to fix now.
 */
export function validate(d: Draft, base: ContactFieldsWire | null): Problem[] {
  const out: Problem[] = [];
  const had = (list: { value: string }[] | undefined, v: string) =>
    (list ?? []).some((x) => x.value === v);
  const hasEmail = d.emails.some((e) => e.value.trim() !== "");
  if (!d.given.trim() && !d.family.trim() && !d.company.trim() && !hasEmail)
    out.push({ key: "name", message: MESSAGES.name });
  d.emails.forEach((e, i) => {
    const v = e.value.trim();
    if (v && !isEmail(v) && !had(base?.emails, v))
      out.push({ key: `emails.${String(i)}`, message: MESSAGES.email });
  });
  d.phones.forEach((p, i) => {
    const v = p.value.trim();
    if (v && !isPhone(v) && !had(base?.phones, v))
      out.push({ key: `phones.${String(i)}`, message: MESSAGES.phone });
  });
  const b = birthdayProblem(d.bday);
  if (b) out.push({ key: "bday", message: b });
  const w = d.website.trim();
  if (w && !isWebsite(w) && w !== base?.website)
    out.push({ key: "web", message: MESSAGES.website });
  const note = d.note.replace(/\r\n?/g, "\n").trim();
  if (note.length > MAX.note) out.push({ key: "note", message: noteMessage(note.length) });
  return out;
}

/** Notes past the limit: the limit and how far over, never a silent cut. */
export const noteMessage = (length: number | null): string =>
  `Notes can hold at most ${MAX.note.toLocaleString("en")} characters.${
    length === null ? "" : ` These have ${length.toLocaleString("en")}.`
  }`;

/**
 * The server's field problems (`emails.2.value`, `birthday`…) as the editor's, with the
 * mockup's words (never the server's own text).
 */
export function serverProblems(
  fields: FieldProblem[],
  rows: { emails: number[]; phones: number[]; addresses: number[] },
  d: Draft,
): Problem[] {
  const out: Problem[] = [];
  for (const f of fields) {
    const parts = f.field.split(".");
    const head = parts[0] ?? "";
    const at = Number(parts[1]);
    let key = "card";
    if (head === "emails" || head === "phones" || head === "addresses") {
      const i = rows[head][at];
      key = i === undefined ? head : `${head}.${String(i)}`;
    } else if (head === "birthday") key = "bday";
    else if (head === "website") key = "web";
    else if (
      ["name", "given", "family", "additional", "nickname", "company", "title"].includes(head)
    )
      key = head === "nickname" || head === "additional" || head === "title" ? head : "name";
    else if (head === "note") key = "note";
    let message: string;
    switch (f.code) {
      case "required":
        message = MESSAGES.name;
        break;
      case "email":
        message = MESSAGES.email;
        break;
      case "phone":
        message = MESSAGES.phone;
        break;
      case "day_month":
      case "days_in_month":
      case "year":
      case "leap_day":
      case "year_alone":
        message = birthdayCodeMessage(f.code, d.bday);
        break;
      case "website":
        message = MESSAGES.website;
        break;
      case "too_long":
        message = key === "note" ? noteMessage(null) : MESSAGES.tooLong;
        break;
      case "too_many":
        message = MESSAGES.tooMany;
        break;
      case "control_characters":
        message = MESSAGES.control;
        break;
      case "card_too_large":
        message = MESSAGES.cardTooLarge;
        key = "card";
        break;
      case "custom_label":
        message = MESSAGES.customLabel;
        break;
      case "not_editable":
        message = MESSAGES.notEditable;
        break;
      case "company_units":
        message = MESSAGES.companyUnits;
        break;
      default:
        message = MESSAGES.other;
    }
    // `base.*`: the card as stored is past what the editor sends back (not the person's
    // typing): one plain sentence for the whole card.
    if (head === "base") {
      key = "card";
      message = MESSAGES.baseTooLarge;
    }
    if (!out.some((p) => p.key === key)) out.push({ key, message });
  }
  return out;
}

// ---------------------------------------------------------------- changed on the server

type EmailEntry = ContactFieldsWire["emails"][number];
type AddressEntry = ContactFieldsWire["addresses"][number];

/** One entry of a repeating field from `base` to `next` (indices into each list). */
export interface Paired {
  /** The base entry, or null: added. */
  b: number | null;
  /** The new entry, or null: removed. */
  n: number | null;
  /** Equal in value and label (unchanged). */
  same: boolean;
}

const sameLabel = (a: ContactLabelWire, b: ContactLabelWire): boolean =>
  a.kind === b.kind && (a.kind !== "custom" || (a.custom ?? "") === (b.custom ?? ""));

export const sameEmail = (a: EmailEntry, b: EmailEntry): boolean =>
  a.value === b.value && sameLabel(a.label, b.label);

/** The same place: every part equal (the label aside). */
export const samePlace = (a: AddressEntry, b: AddressEntry): boolean =>
  a.street === b.street &&
  a.locality === b.locality &&
  a.region === b.region &&
  a.code === b.code &&
  a.country === b.country;

export const sameAddress = (a: AddressEntry, b: AddressEntry): boolean =>
  samePlace(a, b) && sameLabel(a.label, b.label);

/**
 * How the entries of `next` pair with those of `base`, as the server pairs them: equal
 * entries first, then an entry whose value stayed (its label changed), then the rest in
 * order as edits; what is left over was removed or added. Order alone is no change.
 */
export function pairEntries<T>(
  base: T[],
  next: T[],
  same: (a: T, b: T) => boolean,
  sameValue: (a: T, b: T) => boolean,
): Paired[] {
  const usedB = base.map(() => false);
  const pairOf: (number | null)[] = next.map(() => null);
  const out: Paired[] = [];
  next.forEach((x, n) => {
    const b = base.findIndex((y, i) => !usedB[i] && same(y, x));
    if (b >= 0) {
      usedB[b] = true;
      pairOf[n] = b;
      out.push({ b, n, same: true });
    }
  });
  next.forEach((x, n) => {
    if (pairOf[n] !== null) return;
    const b = base.findIndex((y, i) => !usedB[i] && sameValue(y, x));
    if (b >= 0) {
      usedB[b] = true;
      pairOf[n] = b;
      out.push({ b, n, same: false });
    }
  });
  const left = base.map((_, i) => i).filter((i) => !usedB[i]);
  next.forEach((_, n) => {
    if (pairOf[n] !== null) return;
    const b = left.shift();
    out.push({ b: b ?? null, n, same: false });
  });
  for (const b of left) out.push({ b, n: null, same: false });
  return out;
}

/** One row of the difference: what you changed and what the server has now. */
export interface DiffRow {
  field: string;
  /** For the toast: "Mobile phone", "job title". */
  short: string;
  mine: string;
  mineChanged: boolean;
  /** Your change removed this entry. */
  mineRemoved: boolean;
  server: string;
  serverChanged: boolean;
  /** The other change removed this entry. */
  serverRemoved: boolean;
  /** Both changed this same field, and not in the same way. */
  clash: boolean;
}

const placeText = (a: AddressEntry): string =>
  [a.street, [a.code, a.locality].filter(Boolean).join(" "), a.region, a.country]
    .filter(Boolean)
    .join(", ");

const birthdayText = (b: ContactFieldsWire["birthday"]): string =>
  b ? `${String(b.day)} ${MONTHS[b.month - 1] ?? ""}${b.year ? ` ${String(b.year)}` : ""}` : "";

/** The one-value fields, in the order the dialog shows them. */
function scalars(f: ContactFieldsWire): { field: string; short: string; value: string }[] {
  return [
    {
      field: "Name",
      short: "name",
      value: [f.given, f.additional, f.family].filter(Boolean).join(" "),
    },
    { field: "Nickname", short: "nickname", value: f.nickname },
    { field: "Company", short: "company", value: f.company },
    { field: "Job Title", short: "job title", value: f.title },
    { field: "Birthday", short: "birthday", value: birthdayText(f.birthday) },
    { field: "Website", short: "website", value: f.website },
    { field: "Notes", short: "notes", value: f.note },
  ];
}

/** The rows of one repeating field: its entries paired by value, never by position. */
function listRows<T extends { label: ContactLabelWire }>(
  kind: string,
  word: string,
  base: T[],
  mine: T[],
  server: T[],
  same: (a: T, b: T) => boolean,
  sameValue: (a: T, b: T) => boolean,
  text: (x: T) => string,
): DiffRow[] {
  const toMine = pairEntries(base, mine, same, sameValue);
  const toServer = pairEntries(base, server, same, sameValue);
  const named = (x: T) => {
    const l = labelText(x.label);
    return { field: `${kind} (${l})`, short: `${l} ${word}` };
  };
  const out: DiffRow[] = [];
  base.forEach((b, i) => {
    const m = toMine.find((p) => p.b === i);
    const s = toServer.find((p) => p.b === i);
    const mEntry = m?.n == null ? null : (mine[m.n] ?? null);
    const sEntry = s?.n == null ? null : (server[s.n] ?? null);
    const mineChanged = !m?.same;
    const serverChanged = !s?.same;
    if (!mineChanged && !serverChanged) return;
    const sameResult = mEntry === null ? sEntry === null : sEntry !== null && same(mEntry, sEntry);
    out.push({
      ...named(mEntry ?? b),
      mine: mEntry ? text(mEntry) : text(b),
      mineChanged,
      mineRemoved: mEntry === null,
      server: sEntry ? text(sEntry) : text(b),
      serverChanged,
      serverRemoved: sEntry === null,
      clash: mineChanged && serverChanged && !sameResult,
    });
  });
  // Added on one side (an entry added on both sides alike is one row).
  const serverAdded = toServer.filter((p) => p.b === null && p.n !== null).map((p) => p.n ?? 0);
  for (const p of toMine) {
    if (p.b !== null || p.n === null) continue;
    const x = mine[p.n];
    if (!x) continue;
    const twin = serverAdded.findIndex((n) => {
      const y = server[n];
      return y !== undefined && same(x, y);
    });
    if (twin >= 0) serverAdded.splice(twin, 1);
    out.push({
      ...named(x),
      mine: text(x),
      mineChanged: true,
      mineRemoved: false,
      server: twin >= 0 ? text(x) : "",
      serverChanged: twin >= 0,
      serverRemoved: false,
      clash: false,
    });
  }
  for (const n of serverAdded) {
    const y = server[n];
    if (!y) continue;
    out.push({
      ...named(y),
      mine: "",
      mineChanged: false,
      mineRemoved: false,
      server: text(y),
      serverChanged: true,
      serverRemoved: false,
      clash: false,
    });
  }
  return out;
}

/**
 * The rows that differ: changed by you (`mine` against `base`) or on the server
 * (`server` against `base`). Emails, phones and postal addresses are paired by value as
 * the server pairs them, so an entry added before others, or a new order, shifts nothing.
 */
export function diffRows(
  base: ContactFieldsWire,
  mine: ContactFieldsWire,
  server: ContactFieldsWire,
): DiffRow[] {
  const b = scalars(base);
  const m = scalars(mine);
  const s = scalars(server);
  const one = (i: number): DiffRow | null => {
    const vb = b[i]?.value ?? "";
    const vm = m[i]?.value ?? "";
    const vs = s[i]?.value ?? "";
    const mineChanged = vm !== vb;
    const serverChanged = vs !== vb;
    if (!mineChanged && !serverChanged) return null;
    return {
      field: b[i]?.field ?? "",
      short: b[i]?.short ?? "",
      mine: vm,
      mineChanged,
      mineRemoved: false,
      server: vs,
      serverChanged,
      serverRemoved: false,
      clash: mineChanged && serverChanged && vm !== vs,
    };
  };
  const head = [0, 1, 2, 3].map(one);
  const tail = [4, 5, 6].map(one);
  const valueOf = (x: EmailEntry, y: EmailEntry) => x.value === y.value;
  const lists = [
    ...listRows(
      "Email",
      "email",
      base.emails,
      mine.emails,
      server.emails,
      sameEmail,
      valueOf,
      (e) => e.value,
    ),
    ...listRows(
      "Phone",
      "phone",
      base.phones,
      mine.phones,
      server.phones,
      sameEmail,
      valueOf,
      (p) => p.value,
    ),
    ...listRows(
      "Postal Address",
      "address",
      base.addresses,
      mine.addresses,
      server.addresses,
      sameAddress,
      samePlace,
      placeText,
    ),
  ];
  return [...head, ...lists, ...tail].filter((r): r is DiffRow => r !== null);
}

/** The Undo-less toast after Apply My Changes To The New Version. */
export function appliedText(rows: DiffRow[]): string {
  const mine = rows.filter((r) => r.mineChanged);
  const first = mine[0];
  if (mine.length === 1 && first) {
    const short = first.short.charAt(0).toUpperCase() + first.short.slice(1);
    return `Your change (${short}) was put on the newer version and saved.`;
  }
  return "Your changes were put on the newer version and saved.";
}

// ---------------------------------------------------------------- from a message

/** Add To Contacts: the first word is the first name, the rest the last name. */
export function splitName(name: string): { given: string; family: string } {
  const parts = name.trim().split(/\s+/u).filter(Boolean);
  return { given: parts[0] ?? "", family: parts.slice(1).join(" ") };
}

/** The fields of a new contact from a message (the address labelled Other). */
export function fieldsFromSender(name: string, address: string): ContactFieldsWire {
  return {
    ...blankFields(),
    ...splitName(name),
    emails: [{ label: { kind: "other" }, value: address.trim() }],
  };
}
