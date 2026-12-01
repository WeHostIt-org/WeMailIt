/**
 * Contact merging's words and choices (design/mockups/contact-lists-and-merge.html, views 3
 * and 4, decisions 8 to 17). Pure functions only. Every name and value comes from the mail
 * server and is shown as text.
 */

import type {
  ContactWire,
  DuplicateGroupWire,
  MergeChoicesWire,
  MergeSideWire,
  MergeStepWire,
  MergeUndoPartWire,
} from "../api/types.ts";
import { birthdayText, plural } from "./contactsModel.ts";
import { addressKey } from "./names.ts";

/** Fewest and most contacts of one merge (the server's limits). */
export const MERGE_MIN = 2;
export const MERGE_MAX = 5;

/** The fields one value of which is chosen (decision 13); the rest are joined. */
export type MergeField = "name" | "nickname" | "company" | "birthday" | "note" | "photo";

export const MERGE_FIELDS: readonly { field: MergeField; label: string }[] = [
  { field: "name", label: "Name" },
  { field: "nickname", label: "Nickname" },
  { field: "company", label: "Company" },
  { field: "birthday", label: "Birthday" },
  { field: "note", label: "Notes" },
  { field: "photo", label: "Photo" },
];

/** The choice of every asked field: a side's contact id, or `both` (notes only). */
export type MergePicks = Partial<Record<MergeField, string>>;

/** The shown name of a contact. */
export function nameOf(c: ContactWire): string {
  return (
    c.summary.name || c.card?.formattedName || c.summary.company || c.summary.email || "No Name"
  );
}

/** One field's value of a side as shown ("" when it has none). */
export function valueOf(c: ContactWire, field: MergeField): string {
  const card = c.card;
  if (!card) return "";
  switch (field) {
    case "name":
      return card.formattedName.trim() || [card.name.given, card.name.family].join(" ").trim();
    case "nickname":
      return card.nickname.trim();
    case "company":
      return [card.company.trim(), card.title.trim()].filter(Boolean).join(" · ");
    case "birthday":
      return birthdayText(card.birthday);
    case "note":
      return card.note.trim();
    case "photo":
      return card.hasPhoto ? "Photo" : "";
  }
}

/** A field is asked when two or more sides have different values. */
export function asked(sides: readonly ContactWire[], field: MergeField): boolean {
  const values = new Set(sides.map((c) => valueOf(c, field)).filter((v) => v !== ""));
  return values.size > 1;
}

/**
 * The starting choice of each field: the fuller value (the longer text; the kept contact's
 * on a tie), so nobody loses a detail by accident (decision 13). Notes that differ start
 * as both. A field only one side has is taken from it.
 */
export function defaultPicks(sides: readonly ContactWire[], keepId: string): MergePicks {
  const picks: MergePicks = {};
  const kept = sides.find((c) => c.summary.id === keepId);
  for (const { field } of MERGE_FIELDS) {
    const having = sides.filter((c) => valueOf(c, field) !== "");
    if (having.length === 0) continue;
    if (field === "note" && asked(sides, "note")) {
      picks.note = "both";
      continue;
    }
    let best = kept && valueOf(kept, field) !== "" ? kept : having[0];
    for (const c of having)
      if (best && valueOf(c, field).length > valueOf(best, field).length) best = c;
    if (best) picks[field] = best.summary.id;
  }
  return picks;
}

/** The request's choices: null where the kept contact keeps its own. */
export function choicesOf(picks: MergePicks, keepId: string): MergeChoicesWire {
  const id = (f: MergeField) => {
    const v = picks[f];
    return v === undefined || v === keepId || v === "both" ? null : v;
  };
  return {
    nameId: id("name"),
    nicknameId: id("nickname"),
    companyId: id("company"),
    birthdayId: id("birthday"),
    noteId: id("note"),
    bothNotes: picks.note === "both",
    photoId: id("photo"),
  };
}

/** Emails, phones, addresses and websites of all, each once (as the merge joins them). */
export function joinedCounts(sides: readonly ContactWire[]): {
  emails: number;
  phones: number;
  addresses: number;
  websites: number;
} {
  const emails = new Set<string>();
  const phones = new Set<string>();
  const addresses = new Set<string>();
  const websites = new Set<string>();
  for (const c of sides) {
    for (const e of c.card?.emails ?? []) emails.add(addressKey(e.address));
    for (const p of c.card?.phones ?? []) phones.add(phoneKey(p.text) ?? p.text.trim());
    for (const a of c.card?.addresses ?? [])
      addresses.add([a.street, a.locality, a.code, a.country].join("\n").toLowerCase());
    for (const w of c.card?.websites ?? []) websites.add(w);
  }
  return {
    emails: emails.size,
    phones: phones.size,
    addresses: addresses.size,
    websites: websites.size,
  };
}

/** Digits only, leading zeros dropped, the last nine (the engine's `phone_key`); null: short. */
export function phoneKey(text: string): string | null {
  const digits = text.replace(/\D/g, "").replace(/^0+/, "");
  return digits.length < 6 ? null : digits.slice(-9);
}

/** The Result row: what the one contact will hold. */
export function resultText(
  sides: readonly MergeSideWire[],
  keepId: string,
  picks: MergePicks,
): string {
  const contacts = sides.map((s) => s.contact);
  const kept = contacts.find((c) => c.summary.id === keepId);
  const from = (f: MergeField) => {
    const id = picks[f];
    const c = contacts.find((x) => x.summary.id === id) ?? kept;
    return c ? valueOf(c, f) : "";
  };
  const counts = joinedCounts(contacts);
  const lists = new Set(sides.flatMap((s) => s.lists.map((l) => l.id))).size;
  const parts = [
    from("name") || (kept ? nameOf(kept) : ""),
    from("company"),
    counts.emails > 0 ? plural(counts.emails, "email", "emails") : "",
    counts.phones > 0 ? plural(counts.phones, "phone", "phones") : "",
    counts.addresses > 0 ? plural(counts.addresses, "address", "addresses") : "",
    counts.websites > 0 ? plural(counts.websites, "website", "websites") : "",
    from("birthday") ? `birthday ${from("birthday")}` : "",
    picks.note === "both" ? "both notes" : from("note") ? "a note" : "",
    from("photo") ? "photo" : "",
    lists > 0 ? `in ${plural(lists, "list", "lists")}` : "",
    kept ? `saved in ${kept.bookName}` : "",
  ];
  return parts.filter(Boolean).join(" · ");
}

/**
 * What the merge does to lists (decision 15), as the Result row says it: the lists naming a
 * merged-away contact that will point to the kept one, and those it cannot change (shared read
 * only), which keep naming the merged-away contact. "" when no list names one.
 */
export function listsText(sides: readonly MergeSideWire[], keepId: string): string {
  const changed = new Set<string>();
  const stuck = new Set<string>();
  for (const s of sides) {
    if (s.contact.summary.id === keepId) continue;
    for (const l of s.lists) (l.readOnly ? stuck : changed).add(l.id);
  }
  for (const id of stuck) changed.delete(id);
  const parts = [
    changed.size > 0
      ? `${plural(changed.size, "list points", "lists point")} to the kept contact`
      : "",
    stuck.size > 0
      ? `${plural(stuck.size, "list is", "lists are")} shared read only and cannot be changed`
      : "",
  ];
  return parts.filter(Boolean).join(" · ");
}

/** "Same email address", "Same phone number", "Same name". */
export function reasonText(reason: DuplicateGroupWire["reason"]): string {
  return reason === "email"
    ? "Same email address"
    : reason === "phone"
      ? "Same phone number"
      : "Same name";
}

/** One step of a merge as the steps dialog says it. */
export function stepText(step: MergeStepWire, keptName: string): string {
  const name = step.name || keptName;
  switch (step.kind) {
    case "copies":
      return step.state === "done"
        ? "Kept copies of every contact as they were"
        : "Copies of the contacts could not be kept, so nothing was changed";
    case "save":
      if (step.state === "done") return `Saved the merged contact, ${name}`;
      if (step.state === "skipped") return `${name} already had every detail`;
      if (step.state === "changed")
        return `${name} changed on the server meanwhile, so it was not saved`;
      return `${name} could not be saved: ${failure(step.state)}`;
    case "list":
      if (step.state === "done") return `Pointed ${name} to the merged contact`;
      if (step.state === "skipped")
        return `${name} could not be changed (${skippedWhy(step.reason)}), so it still names the merged-away contact`;
      if (step.state === "changed")
        return `${name} changed on the server meanwhile, so it was not changed`;
      return `${name} was not changed: ${failure(step.state)}`;
    case "delete":
      if (step.state === "done") return `Moved ${name} to Recently Deleted`;
      if (step.state === "changed")
        return `${name} changed on the server meanwhile, so it is still in your address book`;
      if (step.state === "gone") return `${name} was already gone from the mail server`;
      return `${name} is still in your address book: ${failure(step.state)}`;
  }
}

/** Why a list was left as it is, as words. */
function skippedWhy(reason: MergeStepWire["reason"]): string {
  switch (reason) {
    case "read_only":
      return "it is shared with you read only";
    case "no_version":
      return "the mail server gave no version to change it over";
    case "too_large":
      return "it is too large for WeMailIt to change";
    case "no_address":
      return "the merged contact has no email address for it to use";
    default:
      return "WeMailIt does not change lists written this way";
  }
}

function failure(state: MergeStepWire["state"]): string {
  switch (state) {
    case "gone":
      return "it is no longer on the mail server.";
    case "unavailable":
      return "the contacts service did not answer.";
    case "not_tried":
      return "a step before it did not finish.";
    default:
      return "it did not finish.";
  }
}

/**
 * A step that ended well. A list left as it is (`skipped`) is a warning, never ticked: it
 * still names a contact that is gone.
 */
export const stepOk = (s: MergeStepWire): boolean => s.state === "done";

/** A step that did not stop the merge but left something as it was (a list not changed). */
export const stepWarn = (s: MergeStepWire): boolean => s.state === "skipped";

/** What Undo put back and what it could not, as one note. */
export function undoText(parts: readonly MergeUndoPartWire[]): string {
  const back = parts.filter((p) => p.state === "restored" || p.state === "untouched");
  const left = parts.filter((p) => p.state !== "restored" && p.state !== "untouched");
  if (left.length === 0) return "The merge was undone: every contact and list is as it was.";
  const why = left.map((p) => {
    const name = p.name || "A contact";
    switch (p.state) {
      case "changed":
        return `${name} changed since the merge, so it was left as it is now; its copy is kept in Recently Deleted.`;
      case "gone":
        return `${name} is no longer on the mail server; its copy is kept in Recently Deleted.`;
      case "exists":
        return `${name} is in your address book again, so it was left as it is.`;
      default:
        return `${name} could not be put back now; its copy is kept in Recently Deleted.`;
    }
  });
  return [
    back.length > 0
      ? `The merge was partly undone (${plural(back.length, "part", "parts")} put back).`
      : "The merge could not be undone.",
    ...why,
  ].join(" ");
}
