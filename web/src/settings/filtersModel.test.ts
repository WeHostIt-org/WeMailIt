import { describe, expect, it } from "vitest";

import type { FilterLimitsWire, FilterRuleWire } from "../api/types.ts";
import {
  draftOf,
  headerNameBad,
  newCondition,
  newRule,
  outcomeProblem,
  problemLabel,
  sameRule,
  serverProblems,
  summaryText,
  validate,
  wireOf,
  type RuleDraft,
  type ValidateContext,
} from "./filtersModel.ts";

const LIMITS: FilterLimitsWire = {
  maxRules: 500,
  maxNameChars: 10,
  maxValueBytes: 20,
  maxHeaderNameBytes: 8,
  maxFolderBytes: 12,
  maxAddressBytes: 40,
};

const ctx = (over: Partial<ValidateContext> = {}): ValidateContext => ({
  limits: LIMITS,
  folders: new Set(["INBOX", "Archive", "Trash"]),
  attachments: true,
  ownAddresses: new Set(["kim@example.test"]),
  hasTrash: true,
  ...over,
});

/** Every condition and every action once. */
const ALL: FilterRuleWire = {
  id: "rall",
  name: "Everything",
  enabled: false,
  match: "any",
  conditions: [
    { field: "from", op: "contains", value: "a@example.test" },
    { field: "to_or_cc", op: "is", value: "b@example.test" },
    { field: "subject", op: "begins_with", value: "Invoice" },
    { field: "header", header: "List-Id", op: "ends_with", value: ".example.test" },
    { field: "from", op: "matches_pattern", value: "*@*.example.test" },
    { field: "size", op: "larger_than", amount: 10, unit: "mb" },
    { field: "size", op: "smaller_than", amount: 300, unit: "kb" },
    { field: "has_attachment" },
  ],
  actions: [
    { action: "move_to", folder: "Archive" },
    { action: "copy_to", folder: "Receipts" },
    { action: "mark_read" },
    { action: "flag" },
    { action: "move_to_trash", folder: "Bin" },
    { action: "forward_to", address: "me@phone.example" },
  ],
  stop: true,
};

const draft = (over: Partial<RuleDraft> = {}): RuleDraft => ({
  ...newRule([]),
  name: "Rule",
  conditions: [{ ...newCondition(), value: "x" }],
  actions: [{ action: "mark_read", folder: "", address: "" }],
  ...over,
});

describe("filtersModel: draftOf and wireOf", () => {
  it("round-trips every condition and action", () => {
    expect(wireOf(draftOf(ALL), "Trash")).toEqual(ALL);
  });

  it("each condition alone round-trips", () => {
    for (const c of ALL.conditions) {
      const rule = { ...ALL, conditions: [c] };
      expect(wireOf(draftOf(rule), "")).toEqual(rule);
    }
  });

  it("each action alone round-trips", () => {
    for (const a of ALL.actions) {
      const rule = { ...ALL, actions: [a] };
      expect(wireOf(draftOf(rule), "")).toEqual(rule);
    }
  });

  it("trims the name, header and address, and gives Delete the account's Trash", () => {
    const d = draft({
      name: "  Spaced  ",
      conditions: [{ ...newCondition(), field: "header", header: " X-Spam ", value: " yes " }],
      actions: [
        { action: "move_to_trash", folder: "", address: "" },
        { action: "forward_to", folder: "", address: " me@phone.example " },
      ],
    });
    const w = wireOf(d, "Deleted Items");
    expect(w.name).toBe("Spaced");
    expect(w.conditions[0]).toEqual({
      field: "header",
      header: "X-Spam",
      op: "contains",
      value: " yes ",
    });
    expect(w.actions).toEqual([
      { action: "move_to_trash", folder: "Deleted Items" },
      { action: "forward_to", address: "me@phone.example" },
    ]);
  });
});

describe("filtersModel: sameRule", () => {
  it("ignores the values kept for a field that is not chosen", () => {
    const a = draftOf(ALL);
    const first = a.conditions[0];
    if (!first) throw new Error("a condition");
    // To Size and back: the size values changed while hidden.
    const b: RuleDraft = {
      ...a,
      conditions: [{ ...first, amount: "77", unit: "kb", sizeOp: "smaller_than" }],
    };
    const c: RuleDraft = { ...a, conditions: [first] };
    expect(sameRule(b, c)).toBe(true);
    expect(sameRule(a, { ...a, name: "Other" })).toBe(false);
  });
});

describe("filtersModel: validate", () => {
  it("accepts a good rule", () => {
    expect(validate(draft(), ctx())).toEqual({});
  });

  it("asks for a name, a condition and an action", () => {
    expect(validate(draft({ name: " ", conditions: [], actions: [] }), ctx())).toEqual({
      name: "Give the rule a name.",
      conds: "Add at least one condition.",
      acts: "Add at least one action.",
    });
    expect(validate(draft({ name: "Much Too Long" }), ctx()).name).toBe(
      "Use at most 10 characters.",
    );
  });

  it("checks each kind of condition", () => {
    const e = validate(
      draft({
        conditions: [
          { ...newCondition(), value: " " },
          { ...newCondition(), value: "x".repeat(21) },
          { ...newCondition(), field: "header", header: "Bad Name", value: "x" },
          { ...newCondition(), field: "header", header: "X-Too-Long", value: "x" },
          { ...newCondition(), field: "size", amount: "0" },
          { ...newCondition(), field: "has_attachment" },
        ],
      }),
      ctx({ attachments: false }),
    );
    expect(e).toEqual({
      c0: "Enter what to look for.",
      c1: "This text is too long for the mail server. Shorten it.",
      c2: "Enter a header name without spaces, such as List-Id.",
      c3: "This header name is too long.",
      c4: "Enter a whole number, such as 10.",
      c5: "This mail server cannot check for attachments. Choose another condition.",
    });
  });

  it("checks each kind of action", () => {
    const act = (action: RuleDraft["actions"][number]["action"], folder = "", address = "") => ({
      action,
      folder,
      address,
    });
    expect(
      validate(
        draft({
          actions: [
            act("move_to"),
            act("copy_to", "Gone"),
            act("copy_to", "Folder Name Long"),
            act("forward_to", "", "not an address"),
          ],
        }),
        ctx({ folders: new Set(["Gone2", "Folder Name Long"]) }),
      ),
    ).toEqual({
      a0: "Choose a folder.",
      a1: "“Gone” no longer exists on the mail server. Choose another folder.",
      a2: "This folder name is too long for the mail server.",
      a3: "Enter one full email address, such as name@example.net.",
    });
    expect(
      validate(draft({ actions: [act("move_to", "Archive"), act("move_to", "INBOX")] }), ctx()).a0,
    ).toBe("A message can only be moved to one folder. Use Copy To Folder for the others.");
    expect(
      validate(draft({ actions: [act("move_to", "Archive"), act("move_to_trash")] }), ctx()).a0,
    ).toBe("Choose either Move To Folder or Delete, not both.");
    expect(
      validate(
        draft({
          actions: [act("forward_to", "", "Kim@Example.test"), act("forward_to", "", "x@y.test")],
        }),
        ctx(),
      ),
    ).toEqual({
      a0: "This is one of your own accounts here. Use Copy To Folder instead.",
      a1: "A rule can forward to one address only.",
    });
  });

  it("Delete needs a Trash folder only when the folders are known", () => {
    const d = draft({ actions: [{ action: "move_to_trash", folder: "", address: "" }] });
    expect(validate(d, ctx({ hasTrash: false })).a0).toBe(
      "This account has no Trash folder on the mail server. Choose another action.",
    );
    expect(validate(d, ctx({ hasTrash: true, folders: null }))).toEqual({});
  });

  it("headerNameBad tells a bad header name from a bad text", () => {
    const c = { ...newCondition(), field: "header" as const, value: "" };
    expect(headerNameBad({ ...c, header: "List-Id" }, LIMITS)).toBe(false);
    expect(headerNameBad({ ...c, header: "List Id" }, LIMITS)).toBe(true);
    expect(headerNameBad({ ...c, header: "X-Too-Long" }, LIMITS)).toBe(true);
    expect(headerNameBad({ ...newCondition(), header: "bad name" }, LIMITS)).toBe(false);
  });
});

describe("filtersModel: serverProblems", () => {
  it("puts the edited rule's problems on its fields and the rest under rules", () => {
    const p = serverProblems(
      [
        { field: "rules[2].name", code: "x", message: "Name." },
        { field: "rules[2].conditions[1]", code: "x", message: "Cond." },
        { field: "rules[2].conditions", code: "x", message: "Conds." },
        { field: "rules[2].actions[0]", code: "x", message: "Act." },
        { field: "rules[2].actions[0]", code: "x", message: "Second act." },
        { field: "rules[2].actions", code: "x", message: "Acts." },
        { field: "rules[2].stop", code: "x", message: "Other part." },
        { field: "rules[0].name", code: "x", message: "Another rule." },
        { field: "version", code: "x", message: "Version." },
      ],
      2,
    );
    expect(p).toEqual({
      name: "Name.",
      c1: "Cond.",
      conds: "Conds.",
      a0: "Act.",
      acts: "Acts.",
      rules: "Other part.",
    });
    expect(problemLabel("c1")).toBe("Condition 2");
    expect(problemLabel("a0")).toBe("Action 1");
  });
});

describe("filtersModel: plain words", () => {
  it("says size, attachment and forward", () => {
    const d = draft({
      match: "all",
      conditions: [
        { ...newCondition(), field: "size", sizeOp: "larger_than", amount: "10", unit: "mb" },
        { ...newCondition(), field: "size", sizeOp: "smaller_than", amount: "", unit: "kb" },
        { ...newCondition(), field: "has_attachment" },
      ],
      actions: [{ action: "forward_to", folder: "", address: "me@phone.example" }],
      stop: true,
    });
    expect(summaryText(d)).toBe(
      "Size over 10 MB and Size under … KB and Has an attachment → Forward To me@phone.example (keeps a copy here), then stop",
    );
    expect(summaryText(draft({ conditions: [], actions: [] }))).toBe(
      "No conditions yet → no actions yet",
    );
  });
});

describe("filtersModel: outcomeProblem", () => {
  it("never names the server's own text, and offers a reload only when changed elsewhere", () => {
    const base = { filters: null, warnings: false, missingExtensions: [], overQuota: false };
    expect(outcomeProblem({ ...base, outcome: "saved" }, "h")).toBeNull();
    expect(outcomeProblem({ ...base, outcome: "changed_elsewhere" }, "h")?.reload).toBe(true);
    expect(outcomeProblem({ ...base, outcome: "read_only" }, "h")?.reload).toBeUndefined();
    expect(
      outcomeProblem({ ...base, outcome: "not_accepted", overQuota: true }, "h")?.text,
    ).toMatch(/over the mail server's limits/);
  });
});
