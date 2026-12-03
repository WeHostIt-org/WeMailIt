import { describe, expect, it } from "vitest";

import type { ContactCardWire, ContactWire } from "../api/types.ts";
import {
  asked,
  choicesOf,
  defaultPicks,
  joinedCounts,
  reasonText,
  samePhone,
  stepOk,
  stepText,
  stepWarn,
  undoText,
  valueOf,
} from "./mergeModel.ts";

function contact(id: string, over: Partial<ContactCardWire>): ContactWire {
  return {
    summary: {
      id,
      bookId: "b1",
      accountId: "a1",
      name: over.formattedName ?? "",
      listedName: "",
      letter: "#",
      company: "",
      readOnly: false,
      list: false,
      members: 0,
    },
    bookName: "Personal",
    revision: `"${id}"`,
    editable: true,
    card: {
      version: "3.0",
      oldVersion: false,
      formattedName: "",
      name: { family: "", given: "", additional: "", prefix: "", suffix: "" },
      nickname: "",
      company: "",
      title: "",
      emails: [],
      phones: [],
      addresses: [],
      websites: [],
      note: "",
      hasPhoto: false,
      unknownCount: 0,
      unknown: [],
      ...over,
    },
  };
}

const ben = contact("1", {
  formattedName: "Ben Castillo",
  emails: [{ label: { kind: "work" }, address: "ben@castillo.example" }],
  phones: [{ label: { kind: "mobile" }, text: "+1 415 555 0134" }],
  birthday: { month: 3, day: 12 },
  note: "Met at the supplier fair.",
});
const benjamin = contact("2", {
  formattedName: "Benjamin Castillo",
  company: "Northwind Traders",
  title: "Buyer",
  emails: [{ label: { kind: "work" }, address: "Ben@Castillo.example" }],
  phones: [{ label: { kind: "work" }, text: "(415) 555-0134" }],
  birthday: { year: 1988, month: 3, day: 12 },
  note: "Prefers calls before noon.",
});

describe("merge model", () => {
  it("asks only for fields that differ and starts with the fuller value", () => {
    const sides = [ben, benjamin];
    expect(asked(sides, "name")).toBe(true);
    expect(asked(sides, "company")).toBe(false);
    expect(valueOf(benjamin, "company")).toBe("Northwind Traders · Buyer");
    expect(defaultPicks(sides, "1")).toEqual({
      name: "2",
      company: "2",
      birthday: "2",
      note: "both",
    });
  });

  it("sends null where the kept contact keeps its own", () => {
    expect(choicesOf({ name: "1", company: "2", note: "both" }, "1")).toEqual({
      nameId: null,
      nicknameId: null,
      companyId: "2",
      birthdayId: null,
      noteId: null,
      bothNotes: true,
      photoId: null,
    });
  });

  it("joins addresses and numbers as the engine does", () => {
    expect(samePhone("+1 415 555 0134", "(415) 555-0134")).toBe(true);
    expect(samePhone("+44 20 7946 0181", "020 7946 0181")).toBe(true);
    expect(samePhone("+1 212 555 0134", "+1 312 555 0134")).toBe(false);
    expect(samePhone("138 1234 5678", "158 1234 5678")).toBe(false);
    expect(joinedCounts([ben, benjamin])).toEqual({
      emails: 1,
      phones: 1,
      addresses: 0,
      websites: 0,
    });
    const other = contact("3", { phones: [{ label: { kind: "work" }, text: "+1 312 555 0134" }] });
    expect(joinedCounts([ben, other]).phones).toBe(2);
  });

  it("asks for the photo when two contacts have one", () => {
    const a = contact("1", { hasPhoto: true });
    const b = contact("2", { hasPhoto: true });
    expect(asked([a, b], "photo")).toBe(true);
    expect(asked([a, contact("3", {})], "photo")).toBe(false);
    expect(defaultPicks([a, b], "2").photo).toBe("2");
  });

  it("says a phone match is only similar when it is not likely", () => {
    expect(reasonText({ reason: "phone", likely: true })).toBe("Same phone number");
    expect(reasonText({ reason: "phone", likely: false })).toBe("Similar phone number");
  });

  it("says each step and what Undo could not put back", () => {
    expect(
      stepText({ kind: "delete", name: "Ben", state: "unavailable", reason: null }, "Benjamin"),
    ).toBe("Ben is still in your address book: the contacts service did not answer.");
    expect(stepText({ kind: "save", name: "", state: "done", reason: null }, "Benjamin")).toBe(
      "Saved the merged contact, Benjamin",
    );
    // A list the merge could not change is a warning with its reason, never ticked.
    const skipped = {
      kind: "list" as const,
      name: "Team",
      state: "skipped" as const,
      reason: "read_only" as const,
    };
    expect(stepText(skipped, "Benjamin")).toBe(
      "Team could not be changed (it is shared with you read only), so it still names the merged-away contact",
    );
    expect(stepOk(skipped)).toBe(false);
    expect(stepWarn(skipped)).toBe(true);
    expect(undoText([{ kind: "save", name: "Ben", state: "restored" }])).toBe(
      "The merge was undone: every contact and list is as it was.",
    );
    expect(
      undoText([
        { kind: "delete", name: "Ben", state: "restored" },
        { kind: "save", name: "Benjamin", state: "changed" },
      ]),
    ).toBe(
      "The merge was partly undone (1 part put back). Benjamin changed since the merge, so it was left as it is now; its copy is kept in Recently Deleted.",
    );
  });
});
