import { describe, expect, it } from "vitest";

import {
  appliedText,
  blankFields,
  diffRows,
  draftOf,
  fieldsFromSender,
  fieldsOfDraft,
  MESSAGES,
  sameFields,
  serverProblems,
  splitName,
  validate,
} from "./contactEdit.ts";
import { bookForAccount, defaultBook } from "./contactsModel.ts";

const mira = {
  ...blankFields(),
  given: "Mira",
  family: "Okafor",
  title: "Founder",
  emails: [{ label: { kind: "work" as const }, value: "mira@okafor.example.test" }],
  phones: [{ label: { kind: "mobile" as const }, value: "+44 7700 900123" }],
};

describe("the contact editor's model", () => {
  it("sends trimmed fields without empty rows, and maps rows back", () => {
    const d = draftOf(mira);
    d.emails.unshift({ key: -1, label: { kind: "home" }, value: "  " });
    d.given = "  Mira ";
    const { fields, rows } = fieldsOfDraft(d);
    expect(fields.given).toBe("Mira");
    expect(fields.emails).toEqual(mira.emails);
    expect(rows.emails).toEqual([1]);
    expect(sameFields(fields, mira)).toBe(true);
  });

  it("checks the name, addresses, numbers, the birthday and the website", () => {
    const d = draftOf(blankFields());
    expect(validate(d, null)).toEqual([{ key: "name", message: MESSAGES.name }]);
    d.given = "A";
    d.emails = [{ key: 1, label: { kind: "work" }, value: "nope" }];
    d.phones = [{ key: 2, label: { kind: "mobile" }, value: "12" }];
    d.bday = { d: "31", m: "4", y: "" };
    d.website = "example.com";
    expect(validate(d, null).map((p) => p.message)).toEqual([
      MESSAGES.email,
      MESSAGES.phone,
      "April has only 30 days.",
      MESSAGES.website,
    ]);
    d.bday = { d: "29", m: "2", y: "2023" };
    expect(validate(d, null).find((p) => p.key === "bday")?.message).toBe(
      "2023 has no 29 February.",
    );
    d.bday = { d: "", m: "", y: "1990" };
    expect(validate(d, null).find((p) => p.key === "bday")?.message).toBe(MESSAGES.yearAlone);
  });

  it("lets values already on the card pass as they are", () => {
    const card = { ...mira, phones: [{ label: { kind: "work" as const }, value: "ext. 4" }] };
    expect(validate(draftOf(card), card)).toEqual([]);
    expect(validate(draftOf(card), null).map((p) => p.key)).toEqual(["phones.0"]);
  });

  it("puts the server's problems on the editor's rows, in its own words", () => {
    const d = draftOf(mira);
    d.emails.unshift({ key: -1, label: { kind: "home" }, value: "" });
    const { rows } = fieldsOfDraft(d);
    expect(
      serverProblems(
        [
          { field: "emails.0.value", code: "email", message: "<b>server</b>" },
          { field: "birthday", code: "days_in_month", message: "x" },
          { field: "card", code: "card_too_large", message: "x" },
        ],
        rows,
        d,
      ),
    ).toEqual([
      { key: "emails.1", message: MESSAGES.email },
      // The code's own words (the editor's check finds nothing wrong with this draft).
      { key: "bday", message: MESSAGES.daysInMonth },
      { key: "card", message: MESSAGES.cardTooLarge },
    ]);
  });

  it("shows what you and the server changed, field by field", () => {
    const mine = { ...mira, title: "Owner" };
    const server = { ...mira, phones: [{ label: { kind: "mobile" as const }, value: "+1 555" }] };
    const rows = diffRows(mira, mine, server);
    expect(rows).toEqual([
      {
        field: "Job Title",
        short: "job title",
        mine: "Owner",
        mineChanged: true,
        mineRemoved: false,
        server: "Founder",
        serverChanged: false,
        serverRemoved: false,
        clash: false,
      },
      {
        field: "Phone (Mobile)",
        short: "Mobile phone",
        mine: "+44 7700 900123",
        mineChanged: false,
        mineRemoved: false,
        server: "+1 555",
        serverChanged: true,
        serverRemoved: false,
        clash: false,
      },
    ]);
    expect(appliedText(rows)).toBe(
      "Your change (Job title) was put on the newer version and saved.",
    );
    expect(appliedText(diffRows(mira, { ...mine, note: "Hi" }, mira))).toBe(
      "Your changes were put on the newer version and saved.",
    );
  });

  it("pairs emails by value: a new order alone is no change", () => {
    const a = { label: { kind: "work" }, value: "a@example.test" };
    const b = { label: { kind: "home" }, value: "b@example.test" };
    const base = { ...mira, emails: [a, b] };
    // The server put b first (a phone's PREF): nothing to show, nothing clashes.
    expect(diffRows(base, base, { ...base, emails: [b, a] })).toEqual([]);
  });

  it("keeps an entry added on the server apart from one you edited", () => {
    const a = { label: { kind: "work" }, value: "a@example.test" };
    const b = { label: { kind: "home" }, value: "b@example.test" };
    const x = { label: { kind: "work" }, value: "x@example.test" };
    const base = { ...mira, emails: [a, b] };
    // You changed b's address and added c; a phone added x before the others.
    const c = { label: { kind: "other" }, value: "c@example.test" };
    const mine = { ...mira, emails: [a, { ...b, value: "b2@example.test" }, c] };
    const server = { ...mira, emails: [x, a, b] };
    const rows = diffRows(base, mine, server);
    expect(
      rows.map((r) => [r.field, r.mine, r.mineChanged, r.server, r.serverChanged, r.clash]),
    ).toEqual([
      ["Email (Home)", "b2@example.test", true, "b@example.test", false, false],
      ["Email (Other)", "c@example.test", true, "", false, false],
      ["Email (Work)", "", false, "x@example.test", true, false],
    ]);
    expect(rows.some((r) => r.clash)).toBe(false);
  });

  it("says both changed the same field only when they did, and differently", () => {
    const base = { ...mira };
    const mine = { ...mira, title: "Owner", phones: [] };
    const server = {
      ...mira,
      title: "Director",
      phones: [{ label: { kind: "mobile" as const }, value: "+44 7700 900999" }],
    };
    const rows = diffRows(base, mine, server);
    const title = rows.find((r) => r.field === "Job Title");
    expect(title?.clash).toBe(true);
    // You removed the number the server changed: both touched that entry.
    const phone = rows.find((r) => r.field === "Phone (Mobile)");
    expect(phone).toMatchObject({ mineRemoved: true, serverChanged: true, clash: true });
    // The same change on both sides is no clash.
    const same = diffRows(base, { ...mira, title: "Owner" }, { ...mira, title: "Owner" });
    expect(same[0]?.clash).toBe(false);
  });

  it("allows births up to this year, and names each server birthday code", () => {
    const year = new Date().getFullYear();
    const d = draftOf(mira);
    d.bday = { d: "1", m: "1", y: String(year) };
    expect(validate(d, null)).toEqual([]);
    d.bday = { d: "1", m: "1", y: String(year + 1) };
    expect(validate(d, null)[0]?.message).toContain(`1900 to ${String(year)}`);
    const clean = draftOf(mira);
    const code = (c: string) =>
      serverProblems(
        [{ field: "birthday", code: c, message: "x" }],
        { emails: [], phones: [], addresses: [] },
        clean,
      )[0]?.message;
    expect(code("year")).toContain("four digits");
    expect(code("leap_day")).toBe(MESSAGES.leapDay);
    expect(code("year_alone")).toBe(MESSAGES.yearAlone);
    expect(code("day_month")).toBe(MESSAGES.dayMonth);
    expect(code("days_in_month")).toBe(MESSAGES.daysInMonth);
  });

  it("says the notes' limit instead of cutting them", () => {
    const d = draftOf(mira);
    d.note = "x".repeat(10_001);
    expect(validate(d, null)).toEqual([
      { key: "note", message: "Notes can hold at most 10,000 characters. These have 10,001." },
    ]);
    expect(
      serverProblems(
        [{ field: "note", code: "too_long", message: "x" }],
        { emails: [], phones: [], addresses: [] },
        d,
      )[0]?.message,
    ).toBe("Notes can hold at most 10,000 characters.");
  });

  it("gives one card-wide sentence for limits on the stored card and per-code ones otherwise", () => {
    const d = draftOf(mira);
    const none = { emails: [], phones: [], addresses: [] };
    expect(
      serverProblems(
        [
          { field: "base.emails", code: "too_many", message: "x" },
          { field: "base.note", code: "too_long", message: "x" },
        ],
        none,
        d,
      ),
    ).toEqual([{ key: "card", message: MESSAGES.baseTooLarge }]);
    expect(
      serverProblems([{ field: "company", code: "company_units", message: "x" }], none, d),
    ).toEqual([{ key: "name", message: MESSAGES.companyUnits }]);
    expect(
      serverProblems([{ field: "note", code: "not_editable", message: "x" }], none, d),
    ).toEqual([{ key: "note", message: MESSAGES.notEditable }]);
  });

  it("splits a sender's name and keeps the address", () => {
    expect(splitName("  Mira   van Okafor ")).toEqual({ given: "Mira", family: "van Okafor" });
    expect(fieldsFromSender("Sam", " sam@example.test ")).toMatchObject({
      given: "Sam",
      family: "",
      emails: [{ label: { kind: "other" }, value: "sam@example.test" }],
    });
  });
});

describe("Add To Contacts' address book", () => {
  const book = (id: string, name: string, readOnly = false, personal = false) => ({
    id,
    name,
    readOnly,
    personal,
  });
  const choices = [
    { accountId: "a1", books: [book("b1", "Persönliches Adressbuch"), book("b2", "Team")] },
    { accountId: "a2", books: [book("b8", "Shared", true), book("b9", "Mine")] },
  ];

  it("starts with the default book of the account the message came to", () => {
    expect(bookForAccount(choices, "a2")).toEqual({ book: book("b9", "Mine"), ownAccount: true });
    // Never by the book's name: a translated SOGo names it otherwise.
    expect(bookForAccount(choices, "a1").book?.id).toBe("b1");
  });

  it("prefers the book the server marks personal, when it is writable", () => {
    const marked = [
      {
        accountId: "a1",
        books: [book("b1", "Team"), book("b2", "Personal", false, true), book("b3", "Other")],
      },
    ];
    expect(bookForAccount(marked, "a1")).toEqual({
      book: book("b2", "Personal", false, true),
      ownAccount: true,
    });
    expect(defaultBook(marked[0]?.books ?? [])?.id).toBe("b2");
    // A personal book that is read-only is passed over for the first writable one.
    const locked = [book("b1", "Personal", true, true), book("b2", "Team"), book("b3", "More")];
    expect(defaultBook(locked)?.id).toBe("b2");
    // Only read-only books: none.
    expect(defaultBook([book("b1", "Personal", true, true)])).toBeNull();
    // Another account's personal book never wins over this account's own books.
    const two = [
      { accountId: "a1", books: [book("b1", "Work")] },
      { accountId: "a2", books: [book("b9", "Personal", false, true)] },
    ];
    expect(bookForAccount(two, "a1").book?.id).toBe("b1");
    expect(bookForAccount(two, "a3")).toEqual({ book: book("b1", "Work"), ownAccount: false });
  });

  it("falls back plainly when that account has no book of its own", () => {
    const only = [choices[0] ?? { accountId: "", books: [] }];
    expect(bookForAccount(only, "a3")).toEqual({
      book: book("b1", "Persönliches Adressbuch"),
      ownAccount: false,
    });
    expect(bookForAccount([], "a1")).toEqual({ book: null, ownAccount: false });
  });
});
