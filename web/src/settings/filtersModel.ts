/**
 * Settings → Filters (design/mockups/filters.html): the rules as the editor holds them,
 * the plain words for a rule, and the checks before saving (the mockup's `summary()` and
 * `validate()`, plus the server's limits). Pure functions only.
 */

import type {
  FieldProblem,
  FilterActionWire,
  FilterConditionWire,
  FilterLimitsWire,
  FilterMatch,
  FilterRuleWire,
  FilterSizeOp,
  FilterSizeUnit,
  FilterTextOp,
  FiltersSaveResultWire,
  MailClient,
} from "../api/types.ts";

/** What Settings → Filters needs of the mail client. */
export type FiltersClient = Required<
  Pick<MailClient, "accounts" | "folders" | "filters" | "saveFilters">
> &
  Pick<MailClient, "applyFilter">;

/** A mail client that can read and save filters, or null (no Settings → Filters page). */
export function filtersClient(client: MailClient | null | undefined): FiltersClient | null {
  if (!client?.filters || !client.saveFilters) return null;
  return {
    accounts: client.accounts.bind(client),
    folders: client.folders.bind(client),
    filters: client.filters.bind(client),
    saveFilters: client.saveFilters.bind(client),
    ...(client.applyFilter ? { applyFilter: client.applyFilter.bind(client) } : {}),
  };
}

export type CondField = "from" | "to_or_cc" | "subject" | "header" | "size" | "has_attachment";
export type ActKind = "move_to" | "copy_to" | "mark_read" | "flag" | "move_to_trash" | "forward_to";

/** One condition in the editor: every field's values are kept while another is chosen. */
export interface CondDraft {
  field: CondField;
  header: string;
  op: FilterTextOp;
  value: string;
  sizeOp: FilterSizeOp;
  /** As typed. */
  amount: string;
  unit: FilterSizeUnit;
}

export interface ActDraft {
  action: ActKind;
  folder: string;
  address: string;
}

export interface RuleDraft {
  id: string;
  name: string;
  enabled: boolean;
  match: FilterMatch;
  conditions: CondDraft[];
  actions: ActDraft[];
  stop: boolean;
}

export const FIELDS: { value: CondField; label: string }[] = [
  { value: "from", label: "From" },
  { value: "to_or_cc", label: "To Or Cc" },
  { value: "subject", label: "Subject" },
  { value: "header", label: "A Header" },
  { value: "size", label: "Size" },
  { value: "has_attachment", label: "Has An Attachment" },
];

export const MATCHERS: { value: FilterTextOp; label: string }[] = [
  { value: "contains", label: "Contains" },
  { value: "is", label: "Is" },
  { value: "begins_with", label: "Begins With" },
  { value: "ends_with", label: "Ends With" },
  { value: "matches_pattern", label: "Matches Pattern" },
];

export const SIZE_OPS: { value: FilterSizeOp; label: string }[] = [
  { value: "larger_than", label: "Is Larger Than" },
  { value: "smaller_than", label: "Is Smaller Than" },
];

export const UNITS: { value: FilterSizeUnit; label: string }[] = [
  { value: "kb", label: "KB" },
  { value: "mb", label: "MB" },
];

export const ACTIONS: { value: ActKind; label: string }[] = [
  { value: "move_to", label: "Move To Folder" },
  { value: "copy_to", label: "Copy To Folder" },
  { value: "mark_read", label: "Mark Read" },
  { value: "flag", label: "Flag" },
  { value: "move_to_trash", label: "Delete (Move To Trash)" },
  { value: "forward_to", label: "Forward To" },
];

const OP_WORD: Record<FilterTextOp | FilterSizeOp, string> = {
  contains: "contains",
  is: "is",
  begins_with: "begins with",
  ends_with: "ends with",
  matches_pattern: "matches",
  larger_than: "over",
  smaller_than: "under",
};

export function newCondition(): CondDraft {
  return {
    field: "from",
    header: "",
    op: "contains",
    value: "",
    sizeOp: "larger_than",
    amount: "1",
    unit: "mb",
  };
}

export function newAction(action: ActKind = "move_to"): ActDraft {
  return { action, folder: "", address: "" };
}

/** A new rule id: `r` and random base-36 digits (1 to 64 of `A-Za-z0-9_-`). */
export function newRuleId(taken: Iterable<string> = []): string {
  const used = new Set(taken);
  for (;;) {
    const bytes = new Uint8Array(8);
    crypto.getRandomValues(bytes);
    const id = `r${Array.from(bytes, (b) => b.toString(36)).join("")}`;
    if (!used.has(id)) return id;
  }
}

export function newRule(taken: Iterable<string>): RuleDraft {
  return {
    id: newRuleId(taken),
    name: "",
    enabled: true,
    match: "all",
    conditions: [newCondition()],
    actions: [newAction()],
    stop: false,
  };
}

export function draftOf(rule: FilterRuleWire): RuleDraft {
  return {
    id: rule.id,
    name: rule.name,
    enabled: rule.enabled,
    match: rule.match,
    conditions: rule.conditions.map((c) => {
      const d = newCondition();
      d.field = c.field;
      if (c.field === "header") d.header = c.header;
      if (c.field === "size") {
        d.sizeOp = c.op;
        d.amount = String(c.amount);
        d.unit = c.unit;
      } else if (c.field !== "has_attachment") {
        d.op = c.op;
        d.value = c.value;
      }
      return d;
    }),
    actions: rule.actions.map((a) => ({
      action: a.action,
      folder: "folder" in a ? a.folder : "",
      address: a.action === "forward_to" ? a.address : "",
    })),
    stop: rule.stop,
  };
}

/** The rule as it is saved. `trash`: the account's Trash folder (for Delete). */
export function wireOf(draft: RuleDraft, trash: string): FilterRuleWire {
  return {
    id: draft.id,
    name: draft.name.trim(),
    enabled: draft.enabled,
    match: draft.match,
    conditions: draft.conditions.map((c): FilterConditionWire => {
      switch (c.field) {
        case "header":
          return { field: "header", header: c.header.trim(), op: c.op, value: c.value };
        case "size":
          return { field: "size", op: c.sizeOp, amount: Number(c.amount), unit: c.unit };
        case "has_attachment":
          return { field: "has_attachment" };
        default:
          return { field: c.field, op: c.op, value: c.value };
      }
    }),
    actions: draft.actions.map((a): FilterActionWire => {
      switch (a.action) {
        case "move_to":
        case "copy_to":
          return { action: a.action, folder: a.folder };
        case "move_to_trash":
          return { action: "move_to_trash", folder: a.folder || trash };
        case "forward_to":
          return { action: "forward_to", address: a.address.trim() };
        default:
          return { action: a.action };
      }
    }),
    stop: draft.stop,
  };
}

/** One piece of the plain words; `strong` pieces are what the person typed or chose. */
export interface Words {
  text: string;
  strong?: boolean;
  /** The arrow between the conditions and the actions ("then"). */
  arrow?: boolean;
}

function condWords(c: CondDraft): Words[] {
  if (c.field === "has_attachment") return [{ text: "Has an attachment" }];
  if (c.field === "size")
    return [
      { text: `Size ${OP_WORD[c.sizeOp]} ` },
      { text: `${c.amount || "…"} ${c.unit.toUpperCase()}`, strong: true },
    ];
  const field =
    c.field === "from"
      ? "From"
      : c.field === "to_or_cc"
        ? "To or Cc"
        : c.field === "subject"
          ? "Subject"
          : `${c.header || "Header"} header`;
  return [{ text: `${field} ${OP_WORD[c.op]} ` }, { text: c.value || "…", strong: true }];
}

function actWords(a: ActDraft): Words[] {
  switch (a.action) {
    case "move_to":
      return [{ text: "Move To " }, { text: a.folder || "…", strong: true }];
    case "copy_to":
      return [{ text: "Copy To " }, { text: a.folder || "…", strong: true }];
    case "mark_read":
      return [{ text: "Mark Read" }];
    case "flag":
      return [{ text: "Flag" }];
    case "move_to_trash":
      return [{ text: "Move To Trash" }];
    case "forward_to":
      return [
        { text: "Forward To " },
        { text: a.address || "…", strong: true },
        { text: " (keeps a copy here)" },
      ];
  }
}

function joined(parts: Words[][], by: string): Words[] {
  return parts.flatMap((p, i) => (i === 0 ? p : [{ text: by }, ...p]));
}

/** The rule in plain words, as the mockup's `summary()`. */
export function summary(rule: RuleDraft): Words[] {
  const conds = rule.conditions.length
    ? joined(rule.conditions.map(condWords), rule.match === "all" ? " and " : " or ")
    : [{ text: "No conditions yet" }];
  const acts = rule.actions.length
    ? joined(rule.actions.map(actWords), ", ")
    : [{ text: "no actions yet" }];
  return [
    ...conds,
    { text: " " },
    { text: "→", arrow: true },
    { text: " " },
    ...acts,
    ...(rule.stop ? [{ text: ", then stop" }] : []),
  ];
}

/** The plain words as one string (for tests and announcements). */
export function summaryText(rule: RuleDraft): string {
  return summary(rule)
    .map((w) => w.text)
    .join("");
}

export function forwardOf(rule: RuleDraft): string | null {
  const a = rule.actions.find((x) => x.action === "forward_to");
  return a ? a.address : null;
}

/** The first Move To or Copy To folder that is not in the account's folder list. */
export function missingFolder(rule: RuleDraft, folders: ReadonlySet<string> | null): string | null {
  if (!folders) return null;
  const a = rule.actions.find(
    (x) => (x.action === "move_to" || x.action === "copy_to") && x.folder && !folders.has(x.folder),
  );
  return a ? a.folder : null;
}

/** Problem keys: `name`, `conds`, `acts`, `c0`, `c1` …, `a0`, `a1` …, `rules`. */
export type Problems = Record<string, string>;

const EMAIL = /^[^\s@<>()",;:]+@[^\s@<>()",;:]+\.[^\s@<>()",;:]+$/;
const HEADER = /^[!-9;-~]+$/;
const bytes = (s: string) => new TextEncoder().encode(s).length;

export interface ValidateContext {
  limits: FilterLimitsWire;
  /** The account's folder names; null while they are not known. */
  folders: ReadonlySet<string> | null;
  /** The server can check for attachments. */
  attachments: boolean;
  /** The person's own addresses here (lower case). */
  ownAddresses: ReadonlySet<string>;
  /**
   * The account has a Trash folder (for Delete). True too while that is not known (the
   * folders could not be loaded): the mail server then has the last word.
   */
  hasTrash: boolean;
}

/** An "A Header" condition whose header name is the problem (not its text). */
export function headerNameBad(c: CondDraft, limits: FilterLimitsWire): boolean {
  if (c.field !== "header") return false;
  const name = c.header.trim();
  return !HEADER.test(name) || bytes(name) > limits.maxHeaderNameBytes;
}

/** The mockup's `validate()`, plus the server's limits. Empty when the rule can be saved. */
export function validate(rule: RuleDraft, ctx: ValidateContext): Problems {
  const e: Problems = {};
  const { limits } = ctx;
  const name = rule.name.trim();
  if (!name) e.name = "Give the rule a name.";
  // Characters as the server counts them (Unicode code points).
  else if (name.replace(/[\uD800-\uDBFF][\uDC00-\uDFFF]/g, "_").length > limits.maxNameChars)
    e.name = `Use at most ${String(limits.maxNameChars)} characters.`;
  if (!rule.conditions.length) e.conds = "Add at least one condition.";
  rule.conditions.forEach((c, i) => {
    const k = `c${String(i)}`;
    if (c.field === "has_attachment") {
      if (!ctx.attachments)
        e[k] = "This mail server cannot check for attachments. Choose another condition.";
      return;
    }
    if (c.field === "header") {
      if (!HEADER.test(c.header.trim())) {
        e[k] = "Enter a header name without spaces, such as List-Id.";
        return;
      }
      if (bytes(c.header.trim()) > limits.maxHeaderNameBytes) {
        e[k] = "This header name is too long.";
        return;
      }
    }
    if (c.field === "size") {
      if (!/^[1-9][0-9]{0,5}$/.test(c.amount)) e[k] = "Enter a whole number, such as 10.";
      return;
    }
    if (!c.value.trim()) e[k] = "Enter what to look for.";
    else if (bytes(c.value) > limits.maxValueBytes)
      e[k] = "This text is too long for the mail server. Shorten it.";
  });
  if (!rule.actions.length) e.acts = "Add at least one action.";
  let moves = 0;
  const trash = rule.actions.some((a) => a.action === "move_to_trash");
  rule.actions.forEach((a) => {
    if (a.action === "move_to") moves += 1;
  });
  rule.actions.forEach((a, i) => {
    const k = `a${String(i)}`;
    if (a.action === "move_to" || a.action === "copy_to") {
      if (!a.folder) e[k] = "Choose a folder.";
      else if (ctx.folders && !ctx.folders.has(a.folder))
        e[k] = `“${a.folder}” no longer exists on the mail server. Choose another folder.`;
      else if (bytes(a.folder) > limits.maxFolderBytes)
        e[k] = "This folder name is too long for the mail server.";
      else if (a.action === "move_to" && moves > 1)
        e[k] = "A message can only be moved to one folder. Use Copy To Folder for the others.";
      else if (a.action === "move_to" && trash)
        e[k] = "Choose either Move To Folder or Delete, not both.";
    }
    if (a.action === "move_to_trash" && !a.folder && !ctx.hasTrash)
      e[k] = "This account has no Trash folder on the mail server. Choose another action.";
    if (a.action === "forward_to") {
      const address = a.address.trim();
      if (!EMAIL.test(address) || bytes(address) > limits.maxAddressBytes)
        e[k] = "Enter one full email address, such as name@example.net.";
      else if (ctx.ownAddresses.has(address.toLowerCase()))
        e[k] = "This is one of your own accounts here. Use Copy To Folder instead.";
      else if (rule.actions.findIndex((x) => x.action === "forward_to") !== i)
        e[k] = "A rule can forward to one address only.";
    }
  });
  return e;
}

/** What a problem key is called in the error summary. */
export function problemLabel(key: string): string {
  if (key === "name") return "Rule Name";
  if (key === "conds") return "Conditions";
  if (key === "acts") return "Actions";
  if (key === "rules") return "Rules";
  const n = String(Number(key.slice(1)) + 1);
  return key.startsWith("c") ? `Condition ${n}` : `Action ${n}`;
}

/**
 * The server's field problems (`rules[2].conditions[0]`, `rules[2].name` …) for the rule
 * at `index`, as editor problem keys. Problems elsewhere in the list (another rule, the
 * version, the whole list) are under `rules`.
 */
export function serverProblems(fields: FieldProblem[], index: number): Problems {
  const e: Problems = {};
  // The first problem for a key wins.
  const put = (key: string, message: string) => {
    if (!(key in e)) e[key] = message;
  };
  for (const f of fields) {
    const m = /^rules\[(\d+)\](?:\.(\w+)(?:\[(\d+)\])?)?/.exec(f.field);
    if (!m || Number(m[1]) !== index) {
      put("rules", f.message);
      continue;
    }
    const part = m[2];
    const at = m[3];
    if (part === "name") put("name", f.message);
    else if (part === "conditions") put(at === undefined ? "conds" : `c${at}`, f.message);
    else if (part === "actions") put(at === undefined ? "acts" : `a${at}`, f.message);
    else put("rules", f.message);
  }
  return e;
}

/** A save that changed nothing, in words: a title and what to do. */
export interface SaveProblem {
  title: string;
  text: string;
  /** `changed_elsewhere`: offer Load The New Version. */
  reload?: boolean;
}

/** Why a save with this outcome changed nothing (never the mail server's own text). */
export function outcomeProblem(result: FiltersSaveResultWire, host: string): SaveProblem | null {
  switch (result.outcome) {
    case "saved":
      return null;
    case "changed_elsewhere":
      return {
        title: "The Rules Changed On The Server While You Were Editing",
        text: `Someone changed the filter script on ${host} since you opened this page, perhaps in SOGo, in Mailcow or in WeMailIt on another computer. Nothing was saved, so nothing of theirs was overwritten.`,
        reload: true,
      };
    case "read_only":
      return {
        title: "These Rules Are Now Made Elsewhere",
        text: `The active filter script on ${host} was replaced by another program, and WeMailIt never changes rules made elsewhere. Nothing was saved.`,
      };
    case "missing_extensions":
      return {
        title: "The Mail Server Cannot Run This Rule",
        text: `${host} does not offer the Sieve features these rules need${result.missingExtensions.length ? `: ${result.missingExtensions.join(", ")}` : ""}. Nothing was changed on ${host}. Remove the condition or action that needs it, or ask your mail administrator.`,
      };
    case "not_accepted":
      return {
        title: "The Mail Server Did Not Accept This Rule",
        text: result.overQuota
          ? `Nothing was changed on ${host}. The rules are over the mail server's limits for filters; remove some rules or conditions, or ask your mail administrator.`
          : `Nothing was changed on ${host}. If this keeps happening, ask your mail administrator.`,
      };
    case "no_space":
      return {
        title: "There Is Not Enough Room On The Mail Server",
        text: `${host} has no room left for the filter script. Nothing was changed. Remove some rules, or ask your mail administrator for more space.`,
      };
    case "name_taken":
      return {
        title: "Another Script Is In The Way",
        text: `A script named “${result.scriptName ?? "wemailit"}”, made elsewhere, is in the way on ${host}, so WeMailIt cannot store its rules. Nothing was changed. Ask your mail administrator to rename or remove it.`,
      };
    case "unavailable":
      return {
        title: "Filters Are Not Available On This Server",
        text: `WeMailIt could not reach the filter service (ManageSieve) on ${host}. Nothing was saved.`,
      };
    case "sign_in_refused":
      return {
        title: "The Mail Server Refused The Sign-In For Filters",
        text: `${host} did not accept your password for its filter service. Nothing was saved.`,
      };
  }
}

/**
 * Whether two drafts would save the same rule. Only what is saved counts: the values a
 * condition keeps for another field while it is not chosen do not.
 */
export function sameRule(a: RuleDraft, b: RuleDraft): boolean {
  return JSON.stringify(wireOf(a, "")) === JSON.stringify(wireOf(b, ""));
}

/** Whether anything of the rule can be done to mail already here (not only forwards or copies). */
export function appliesHere(rule: FilterRuleWire): boolean {
  return rule.actions.some((a) => a.action !== "forward_to" && a.action !== "copy_to");
}

/** What applying the rule does, in words ("mark them read, move them to “Invoices”"). */
export function applyWords(rule: FilterRuleWire): string {
  const words: string[] = [];
  for (const a of rule.actions) {
    if (a.action === "mark_read") words.push("mark them read");
    else if (a.action === "flag") words.push("flag them");
    else if (a.action === "move_to") words.push(`move them to “${a.folder}”`);
    else if (a.action === "move_to_trash") words.push("move them to Trash");
  }
  return [...new Set(words)].join(", ");
}
