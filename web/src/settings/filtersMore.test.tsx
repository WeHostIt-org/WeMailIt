/**
 * Settings → Filters, the second round (design/mockups/filters.html): dragging a rule by
 * its handle, Show Sieve Code, Apply To Mail Already Here, Create Rule From This
 * Message, the Vacation Reply "Later" page and the filter server in Server Settings.
 */

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import type { DesktopAccount, DesktopAccountsClient } from "../api/tauriAccounts.ts";
import { AccountError } from "../api/tauriAccounts.ts";
import type {
  FilterApplyRequestWire,
  FilterApplyResultWire,
  FilterRuleWire,
  FiltersSaveRequestWire,
  FiltersSaveResultWire,
  FiltersWire,
  MailFolderWire,
} from "../api/types.ts";
import { ServerSettingsDialog } from "../accounts/ServerSettingsDialog.tsx";
import { CreateRuleDialog, type RuleSource } from "./CreateRuleDialog.tsx";
import { FiltersPage } from "./FiltersPage.tsx";
import type { FiltersClient } from "./filtersModel.ts";
import { WebSettings } from "./WebSettings.tsx";

const HOST = "mail.example.test";

const rule = (id: string, name: string, actions: FilterRuleWire["actions"]): FilterRuleWire => ({
  id,
  name,
  enabled: true,
  match: "all",
  conditions: [{ field: "from", op: "contains", value: `${id}@example.test` }],
  actions,
  stop: false,
});

const A = rule("ra", "Alpha", [{ action: "move_to", folder: "Archive" }]);
const B = rule("rb", "Bravo", [{ action: "flag" }]);
const C = rule("rc", "Charlie", [{ action: "mark_read" }]);
const FWD = rule("rf", "Phone", [{ action: "forward_to", address: "me@elsewhere.example" }]);

function view(over: Partial<FiltersWire> = {}): FiltersWire {
  const rules = over.rules ?? [A, B, C];
  return {
    accountId: "a1",
    host: HOST,
    port: 4190,
    customServer: false,
    code: rules.map((r) => `# rule ${r.id}`),
    status: "ready",
    version: "v1",
    editable: true,
    rules,
    madeElsewhere: null,
    scripts: [{ name: "wemailit", active: true }],
    attachments: true,
    maxRedirects: 4,
    forwardLimit: null,
    limits: {
      maxRules: 500,
      maxNameChars: 100,
      maxValueBytes: 1000,
      maxHeaderNameBytes: 100,
      maxFolderBytes: 1000,
      maxAddressBytes: 254,
    },
    ...over,
  };
}

const folder = (id: string, name: string, role: MailFolderWire["role"] = null): MailFolderWire => ({
  id,
  accountId: "a1",
  name,
  delimiter: "/",
  role,
  selectable: true,
  totalCount: 0,
  unreadCount: 0,
});

const FOLDERS = [
  folder("f1", "INBOX", "inbox"),
  folder("f2", "Archive", "archive"),
  folder("f3", "Trash", "trash"),
  folder("f4", "Receipts"),
];

const result = (over: Partial<FilterApplyResultWire>): FilterApplyResultWire => ({
  outcome: "counted",
  folderId: "f1",
  folderName: "INBOX",
  total: 10,
  scanned: 10,
  matched: 3,
  changed: 0,
  failed: 0,
  remaining: 0,
  partlyChanged: 0,
  cap: 1000,
  notApplied: [],
  header: null,
  missingFolder: null,
  ...over,
});

function stub(
  reads: FiltersWire[] = [view()],
  apply?: (req: FilterApplyRequestWire) => Promise<FilterApplyResultWire>,
  save?: (req: FiltersSaveRequestWire) => Promise<FiltersSaveResultWire>,
) {
  const requests: FiltersSaveRequestWire[] = [];
  const applies: FilterApplyRequestWire[] = [];
  let read = 0;
  const c: FiltersClient = {
    accounts: vi.fn(() =>
      Promise.resolve([{ id: "a1", email: "kim@example.test", displayName: "Kim" }]),
    ),
    folders: vi.fn(() => Promise.resolve(FOLDERS)),
    filters: vi.fn(() => {
      const v = reads[Math.min(read, reads.length - 1)] ?? view();
      read += 1;
      return Promise.resolve(v);
    }),
    saveFilters: vi.fn((_id: string, req: FiltersSaveRequestWire) => {
      requests.push(req);
      if (save) return save(req);
      return Promise.resolve({
        outcome: "saved" as const,
        filters: view({ rules: req.rules, version: "v2" }),
        warnings: false,
        missingExtensions: [],
        overQuota: false,
      });
    }),
    ...(apply
      ? {
          applyFilter: vi.fn((_id: string, req: FilterApplyRequestWire) => {
            applies.push(req);
            return apply(req);
          }),
        }
      : {}),
  };
  return { c, requests, applies };
}

async function ready(c: FiltersClient) {
  render(<FiltersPage client={c} />);
  await screen.findByText(`Saved On ${HOST}`);
  await waitFor(() => {
    expect(c.folders).toHaveBeenCalled();
  });
}

const rows = () =>
  screen.getAllByRole("listitem").filter((li) => li.classList.contains("flt-rule"));

/** Rows 50 px high, one under the other (jsdom has no layout). */
function layOut() {
  rows().forEach((li, i) => {
    li.getBoundingClientRect = () =>
      ({
        top: i * 50,
        bottom: i * 50 + 50,
        height: 50,
        left: 0,
        right: 600,
        width: 600,
      }) as DOMRect;
  });
}

const handle = (name: string) =>
  screen.getByRole("button", { name: new RegExp(`^Reorder ${name}`) });

describe("Settings → Filters: dragging a rule", () => {
  it("moves the rule where it is dropped, with one save, as Alt+Down would", async () => {
    const { c, requests } = stub();
    await ready(c);
    layOut();
    const grip = handle("Alpha");
    fireEvent.pointerDown(grip, { button: 0, pointerId: 1, clientY: 25 });
    fireEvent.pointerMove(grip, { pointerId: 1, clientY: 140 });
    // Where it goes is shown: below Charlie; Alpha itself is faded.
    expect(rows()[2]).toHaveClass("drop-after");
    expect(rows()[0]).toHaveClass("dragging");
    fireEvent.pointerUp(grip, { pointerId: 1, clientY: 140 });
    await screen.findByText(`Saved On ${HOST}`);
    expect(requests).toHaveLength(1);
    expect(requests[0]?.rules.map((r) => r.id)).toEqual(["rb", "rc", "ra"]);
    expect(rows().some((li) => li.classList.contains("drop-after"))).toBe(false);
  });

  it("drops above a row in its upper half", async () => {
    const { c, requests } = stub();
    await ready(c);
    layOut();
    const grip = handle("Charlie");
    fireEvent.pointerDown(grip, { button: 0, pointerId: 1, clientY: 125 });
    fireEvent.pointerMove(grip, { pointerId: 1, clientY: 10 });
    expect(rows()[0]).toHaveClass("drop-before");
    fireEvent.pointerUp(grip, { pointerId: 1, clientY: 10 });
    await waitFor(() => {
      expect(requests).toHaveLength(1);
    });
    expect(requests[0]?.rules.map((r) => r.id)).toEqual(["rc", "ra", "rb"]);
  });

  it("a press without moving, a drop on itself or a cancelled pointer saves nothing", async () => {
    const { c } = stub();
    await ready(c);
    layOut();
    const grip = handle("Bravo");
    fireEvent.pointerDown(grip, { button: 0, pointerId: 1, clientY: 75 });
    fireEvent.pointerUp(grip, { pointerId: 1, clientY: 76 });
    fireEvent.pointerDown(grip, { button: 0, pointerId: 1, clientY: 75 });
    fireEvent.pointerMove(grip, { pointerId: 1, clientY: 90 });
    fireEvent.pointerUp(grip, { pointerId: 1, clientY: 90 });
    fireEvent.pointerDown(grip, { button: 0, pointerId: 1, clientY: 75 });
    fireEvent.pointerMove(grip, { pointerId: 1, clientY: 10 });
    fireEvent.pointerCancel(grip, { pointerId: 1 });
    fireEvent.pointerUp(grip, { pointerId: 1, clientY: 10 });
    expect(c.saveFilters).not.toHaveBeenCalled();
    expect(rows().some((li) => li.classList.contains("drop-before"))).toBe(false);
  });

  it("a drop while a save runs waits for it, then both are saved in order", async () => {
    let release: (() => void) | null = null;
    const { c, requests } = stub([view()], undefined, (req) => {
      const answer = {
        outcome: "saved" as const,
        filters: view({ rules: req.rules, version: `v${String(requests.length + 1)}` }),
        warnings: false,
        missingExtensions: [],
        overQuota: false,
      };
      if (requests.length > 1) return Promise.resolve(answer);
      return new Promise((resolve) => {
        release = () => {
          resolve(answer);
        };
      });
    });
    await ready(c);
    fireEvent.keyDown(handle("Alpha"), { key: "ArrowDown", altKey: true });
    await screen.findByText(`Saving To ${HOST}…`);
    layOut();
    const grip = handle("Charlie");
    fireEvent.pointerDown(grip, { button: 0, pointerId: 1, clientY: 125 });
    fireEvent.pointerMove(grip, { pointerId: 1, clientY: 10 });
    fireEvent.pointerUp(grip, { pointerId: 1, clientY: 10 });
    expect(requests).toHaveLength(1);
    (release as (() => void) | null)?.();
    await waitFor(() => {
      expect(requests).toHaveLength(2);
    });
    expect(requests[1]?.rules.map((r) => r.id)).toEqual(["rc", "rb", "ra"]);
  });
});

describe("Settings → Filters: Show Sieve Code", () => {
  it("is collapsed, then shows the stored code as text, never as HTML", async () => {
    const code = '# <b>bold</b> <img src="x" onerror="alert(1)">\nif true { keep; }';
    const { c } = stub([view({ code: [code, "", ""] })]);
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Edit Alpha" }));
    const toggle = await screen.findByRole("button", { name: "Show Sieve Code" });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByLabelText("Sieve Code")).toBeNull();
    fireEvent.click(toggle);
    expect(screen.getByRole("button", { name: "Hide Sieve Code" })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
    const pre = screen.getByLabelText("Sieve Code");
    expect(pre.tagName).toBe("PRE");
    expect(pre.textContent).toBe(code);
    expect(pre.querySelector("b, img")).toBeNull();
    expect(
      screen.getByText(/What WeMailIt stores on the server for this rule/),
    ).toBeInTheDocument();
  });

  it("a new rule says it is not on the server yet", async () => {
    const { c } = stub();
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Add Rule" }));
    fireEvent.click(await screen.findByRole("button", { name: "Show Sieve Code" }));
    expect(screen.getByText(/This rule is not on the server yet/)).toBeInTheDocument();
    expect(screen.queryByLabelText("Sieve Code")).toBeNull();
  });
});

describe("Settings → Filters: Apply To Mail Already Here", () => {
  it("counts first, then applies once and says how many messages changed", async () => {
    const { c, applies } = stub([view()], (req) =>
      Promise.resolve(
        req.mode === "count" ? result({}) : result({ outcome: "applied", changed: 3 }),
      ),
    );
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "More For Alpha" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Apply To Mail Already Here…" }));
    const dialog = await screen.findByRole("alertdialog", {
      name: "Apply “Alpha” To Mail Already In Inbox?",
    });
    await within(dialog).findByText("3 of 10 messages");
    expect(dialog).toHaveTextContent("WeMailIt will do this once, now: move them to “Archive”.");
    expect(within(dialog).getByRole("button", { name: "Cancel" })).toHaveFocus();
    expect(applies).toEqual([{ mode: "count", rule: A }]);
    fireEvent.click(within(dialog).getByRole("button", { name: "Apply To 3 Messages" }));
    expect(await screen.findByText(/were changed/)).toHaveTextContent(
      "3 messages in INBOX were changed.",
    );
    expect(applies.map((a) => a.mode)).toEqual(["count", "apply"]);
    // The rules themselves are not saved again.
    expect(c.saveFilters).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  it("says how many were moved but could not be marked", async () => {
    const { c } = stub([view()], (req) =>
      Promise.resolve(
        req.mode === "count"
          ? result({})
          : result({ outcome: "applied", changed: 0, failed: 3, partlyChanged: 2 }),
      ),
    );
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "More For Alpha" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Apply To Mail Already Here…" }));
    const dialog = await screen.findByRole("alertdialog");
    fireEvent.click(await within(dialog).findByRole("button", { name: "Apply To 3 Messages" }));
    expect(await screen.findByText(/could not be marked/)).toHaveTextContent(
      "2 messages were moved, but could not be marked as the rule says.",
    );
    expect(screen.getByText(/could not be changed/)).toHaveTextContent(
      "1 message could not be changed",
    );
  });

  it("Cancel after counting changes nothing", async () => {
    const { c, applies } = stub([view()], () => Promise.resolve(result({})));
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "More For Bravo" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Apply To Mail Already Here…" }));
    await screen.findByText("3 of 10 messages");
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(applies).toHaveLength(1);
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  it("says when more match than one run changes, and that Forward To is never applied", async () => {
    const r = rule("rx", "Mixed", [
      { action: "flag" },
      { action: "forward_to", address: "me@elsewhere.example" },
    ]);
    const { c } = stub([view({ rules: [r] })], () =>
      Promise.resolve(
        result({ matched: 1500, total: 2000, scanned: 2000, notApplied: ["forward_to"] }),
      ),
    );
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "More For Mixed" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Apply To Mail Already Here…" }));
    const dialog = await screen.findByRole("alertdialog");
    await within(dialog).findByText("1,500 of 2,000 messages");
    expect(dialog).toHaveTextContent("At most 1,000 messages are changed at a time");
    expect(dialog).toHaveTextContent("Forward To is never applied to mail already here.");
    expect(within(dialog).getByRole("button", { name: "Apply To 1,000 Messages" })).toBeEnabled();
  });

  it("refuses a rule it cannot check here, and changes nothing", async () => {
    const { c, applies } = stub([view()], () =>
      Promise.resolve(result({ outcome: "cannot_check", header: "List-Id", matched: 0 })),
    );
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "More For Alpha" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Apply To Mail Already Here…" }));
    expect(
      await screen.findByText("This Rule Cannot Be Checked On Mail Already Here"),
    ).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("“List-Id”");
    expect(screen.getByRole("alert")).toHaveTextContent("Nothing was changed.");
    expect(screen.queryByRole("button", { name: /^Apply To/ })).toBeNull();
    expect(applies).toHaveLength(1);
  });

  it("shows a failure and can try again", async () => {
    let n = 0;
    const { c } = stub([view()], () => {
      n += 1;
      return n === 1
        ? Promise.reject(new Error("Too many requests."))
        : Promise.resolve(result({}));
    });
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "More For Alpha" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Apply To Mail Already Here…" }));
    expect(await screen.findByText("The Messages Could Not Be Counted")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(await screen.findByText("3 of 10 messages")).toBeInTheDocument();
  });

  it("is greyed for a rule that only forwards, and missing without the route", async () => {
    const { c } = stub([view({ rules: [FWD, A] })], () => Promise.resolve(result({})));
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "More For Phone" }));
    expect(screen.getByRole("menuitem", { name: "Apply To Mail Already Here…" })).toBeDisabled();
  });

  it("is not offered when the client cannot apply rules", async () => {
    const { c } = stub();
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "More For Alpha" }));
    expect(screen.queryByRole("menuitem", { name: /Apply To Mail/ })).toBeNull();
  });

  it("the editor's tick box opens it after Save Rule", async () => {
    const { c, applies, requests } = stub([view()], () => Promise.resolve(result({})));
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Edit Bravo" }));
    const box = await screen.findByRole("checkbox", {
      name: "Also Apply To Mail Already In Inbox",
    });
    expect(box).not.toBeChecked();
    fireEvent.click(box);
    fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
    await screen.findByRole("alertdialog", { name: "Apply “Bravo” To Mail Already In Inbox?" });
    expect(requests).toHaveLength(1);
    expect(applies).toEqual([{ mode: "count", rule: B }]);
  });

  it("the editor's tick box is off for a rule that only forwards", async () => {
    const { c } = stub([view({ rules: [FWD] })], () => Promise.resolve(result({})));
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Edit Phone" }));
    expect(
      await screen.findByRole("checkbox", { name: "Also Apply To Mail Already In Inbox" }),
    ).toBeDisabled();
    expect(screen.getByText(/Forward To and Copy To are never applied/)).toBeInTheDocument();
  });
});

describe("Settings → Filters: no filter service", () => {
  it("names the port in use and offers Server Settings on the desktop", async () => {
    const { c } = stub([
      view({ status: "unavailable", editable: false, rules: [], port: 4191, code: [] }),
    ]);
    const open = vi.fn();
    render(<FiltersPage client={c} onServerSettings={open} />);
    await screen.findByRole("heading", { name: "Filters Are Not Available On This Server" });
    expect(screen.getByText(/ManageSieve\) on/).textContent).toContain(`${HOST} port 4191.`);
    expect(screen.getByText(/set another host or port in Server Settings/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Server Settings" }));
    expect(open).toHaveBeenCalledWith("kim@example.test", expect.any(Function));
  });
});

describe("Settings → Vacation Reply", () => {
  it("is in the menu as Later, and its page says it is not part of this round", () => {
    const sync = {
      syncSettings: vi.fn(() => new Promise<never>(() => {})),
      setSyncSettings: vi.fn(() => new Promise<never>(() => {})),
    };
    const { c } = stub();
    render(<WebSettings client={sync} filters={c} onBack={() => {}} />);
    const nav = screen.getByRole("navigation", { name: "Settings" });
    const item = within(nav).getByRole("button", { name: /Vacation Reply/ });
    expect(within(item).getByText("Later")).toBeInTheDocument();
    fireEvent.click(item);
    expect(screen.getByRole("heading", { level: 1, name: "Vacation Reply" })).toBeInTheDocument();
    expect(screen.getByText("Later: Not Part Of This Round")).toBeInTheDocument();
    expect(item).toHaveAttribute("aria-current", "page");
    // Nothing to fill in or save.
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByRole("switch")).toBeNull();
    expect(c.filters).not.toHaveBeenCalled();
  });
});

const FROM: RuleSource = {
  accountId: "a1",
  accountEmail: "kim@example.test",
  fromAddress: "billing@okafor.example",
  fromName: "Okafor Billing",
  subject: "Invoice #4471",
};

describe("Create Rule From This Message", () => {
  it("is filled in from the message and saves the rule last, switched on, read-compare-write", async () => {
    const { c, requests } = stub([view({ version: "v1" }), view({ version: "v7" })]);
    const created = vi.fn();
    render(<CreateRuleDialog client={c} from={FROM} onClose={() => {}} onCreated={created} />);
    const dialog = await screen.findByRole("dialog", { name: "Create Rule From This Message" });
    await within(dialog).findByRole("textbox", { name: "Rule Name" });
    expect(dialog).toHaveTextContent(
      "For new mail to kim@example.test. It is saved on the mail server as your last rule, switched on.",
    );
    expect(within(dialog).getByRole("textbox", { name: "Rule Name" })).toHaveValue(
      "From Okafor Billing",
    );
    expect(
      within(dialog).getByRole("checkbox", { name: /Is From billing@okafor.example/ }),
    ).toBeChecked();
    expect(
      within(dialog).getByRole("checkbox", { name: "Has A Subject Containing" }),
    ).not.toBeChecked();
    expect(within(dialog).getByRole("textbox", { name: "Subject Text" })).toHaveValue(
      "Invoice #4471",
    );
    expect(within(dialog).getByRole("textbox", { name: "Subject Text" })).toBeDisabled();
    // Inbox and Trash are not offered.
    const picker = within(dialog).getByRole("combobox", { name: "Move It To" });
    expect(
      within(picker)
        .getAllByRole("option")
        .map((o) => o.textContent),
    ).toEqual(["Choose A Folder", "Archive", "Receipts"]);
    // A folder is needed.
    fireEvent.click(within(dialog).getByRole("button", { name: "Create Rule" }));
    expect(within(dialog).getByText("Choose a folder.")).toBeInTheDocument();
    expect(picker).toHaveAttribute("aria-invalid", "true");
    expect(c.saveFilters).not.toHaveBeenCalled();
    fireEvent.change(picker, { target: { value: "Receipts" } });
    fireEvent.click(within(dialog).getByRole("checkbox", { name: "Has A Subject Containing" }));
    fireEvent.click(within(dialog).getByRole("checkbox", { name: "Also Mark It Read" }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Create Rule" }));
    await waitFor(() => {
      expect(created).toHaveBeenCalled();
    });
    // Read again just before saving, and saved on top of that version.
    expect(c.filters).toHaveBeenCalledTimes(2);
    expect(requests).toHaveLength(1);
    const sent = requests[0];
    expect(sent?.version).toBe("v7");
    expect(sent?.rules.slice(0, 3)).toEqual([A, B, C]);
    expect(sent?.rules[3]).toMatchObject({
      name: "From Okafor Billing",
      enabled: true,
      match: "all",
      conditions: [
        { field: "from", op: "is", value: "billing@okafor.example" },
        { field: "subject", op: "contains", value: "Invoice #4471" },
      ],
      actions: [{ action: "move_to", folder: "Receipts" }, { action: "mark_read" }],
      stop: false,
    });
    expect(created).toHaveBeenCalledWith(
      expect.objectContaining({ name: "From Okafor Billing" }),
      HOST,
      0,
    );
  });

  it.each([
    [
      "made elsewhere",
      view({ editable: false, madeElsewhere: null }),
      "These Filters Are Made Elsewhere",
    ],
    [
      "unavailable",
      view({ status: "unavailable", editable: false }),
      "Filters Are Not Available On This Server",
    ],
    [
      "sign-in refused",
      view({ status: "sign_in_refused", editable: false }),
      "The Mail Server Refused The Sign-In For Filters",
    ],
  ])("%s: says so and saves nothing", async (_label, v, title) => {
    const { c } = stub([v]);
    render(<CreateRuleDialog client={c} from={FROM} onClose={() => {}} onCreated={() => {}} />);
    expect(await screen.findByText(title)).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("Nothing was saved.");
    expect(screen.queryByRole("button", { name: "Create Rule" })).toBeNull();
    expect(c.saveFilters).not.toHaveBeenCalled();
  });

  it("filters that became read-only before saving: says so, and saves nothing", async () => {
    const { c } = stub([view(), view({ editable: false })]);
    const created = vi.fn();
    render(<CreateRuleDialog client={c} from={FROM} onClose={() => {}} onCreated={created} />);
    fireEvent.change(await screen.findByRole("combobox", { name: "Move It To" }), {
      target: { value: "Archive" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Create Rule" }));
    expect(await screen.findByText("These Filters Are Made Elsewhere")).toBeInTheDocument();
    expect(c.saveFilters).not.toHaveBeenCalled();
    expect(created).not.toHaveBeenCalled();
  });

  it("changed elsewhere while saving: nothing is overwritten, and it says so", async () => {
    const { c } = stub([view()], undefined, () =>
      Promise.resolve({
        outcome: "changed_elsewhere" as const,
        filters: null,
        warnings: false,
        missingExtensions: [],
        overQuota: false,
      }),
    );
    const created = vi.fn();
    render(<CreateRuleDialog client={c} from={FROM} onClose={() => {}} onCreated={created} />);
    fireEvent.change(await screen.findByRole("combobox", { name: "Move It To" }), {
      target: { value: "Archive" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Create Rule" }));
    expect(
      await screen.findByText("The Rules Changed On The Server While You Were Editing"),
    ).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("Choose Create Rule again");
    expect(created).not.toHaveBeenCalled();
  });

  it("a failed read says so, offers Try Again and saves nothing", async () => {
    const c = stub().c;
    c.filters = vi.fn(() => Promise.reject(new Error("The server did not answer.")));
    render(<CreateRuleDialog client={c} from={FROM} onClose={() => {}} onCreated={() => {}} />);
    expect(await screen.findByText("The Filters Could Not Be Read")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Try Again" })).toBeInTheDocument();
    expect(c.saveFilters).not.toHaveBeenCalled();
  });

  it("Also Move…: after saving, counts the mail already in Inbox and asks first", async () => {
    const { c, applies } = stub([view()], (req) =>
      Promise.resolve(
        req.mode === "count"
          ? result({ matched: 12 })
          : result({ outcome: "applied", changed: 12 }),
      ),
    );
    const created = vi.fn();
    render(<CreateRuleDialog client={c} from={FROM} onClose={() => {}} onCreated={created} />);
    fireEvent.change(await screen.findByRole("combobox", { name: "Move It To" }), {
      target: { value: "Archive" },
    });
    fireEvent.click(
      screen.getByRole("checkbox", { name: "Also Move Such Messages Already In Inbox" }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Create Rule" }));
    await screen.findByText("12 of 10 messages");
    expect(applies[0]?.mode).toBe("count");
    expect(created).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Apply To 12 Messages" }));
    await screen.findByText(/were changed/);
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(created).toHaveBeenCalledWith(expect.anything(), HOST, 12);
  });
});

const account: DesktopAccount = {
  id: "7",
  email: "ada@example.com",
  displayName: "Ada",
  kind: "mailcow",
  imap: { host: "mail.example.com", port: 993, security: "tls" },
  smtp: { host: "mail.example.com", port: 587, security: "starttls" },
  lastSyncedAt: null,
  state: null,
  filterServer: null,
};

function accountsClient() {
  const updateServers = vi.fn(() => Promise.resolve({ account, mailRemoved: false }));
  const setFilterServer = vi.fn(
    (_id: string, server: { host: string; port: number } | null): Promise<DesktopAccount> =>
      Promise.resolve({ ...account, filterServer: server }),
  );
  const client: DesktopAccountsClient = {
    list: vi.fn(() => Promise.resolve([account])),
    detect: vi.fn(),
    add: vi.fn(),
    cancelAdd: vi.fn(),
    changePassword: vi.fn(),
    remove: vi.fn(),
    updateServers,
    setFilterServer,
  };
  return { client, updateServers, setFilterServer };
}

describe("Server Settings: Filters (ManageSieve)", () => {
  it("saves only the filter server when only it changed", async () => {
    const { client, updateServers, setFilterServer } = accountsClient();
    const saved = vi.fn();
    render(
      <ServerSettingsDialog
        client={client}
        account={account}
        onClose={() => {}}
        onSaved={saved}
        onChangePassword={() => {}}
      />,
    );
    expect(screen.getByText("Filters (ManageSieve)")).toBeInTheDocument();
    const host = screen.getByRole("textbox", { name: "Filter Host" });
    expect(host).toHaveValue("");
    expect(host).toHaveAttribute("placeholder", "mail.example.com");
    expect(screen.getByRole("textbox", { name: "Filter Port (STARTTLS)" })).toHaveValue("4190");
    fireEvent.change(host, { target: { value: "sieve.example.com" } });
    fireEvent.change(screen.getByRole("textbox", { name: "Filter Port (STARTTLS)" }), {
      target: { value: "4191" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save And Check" }));
    await waitFor(() => {
      expect(saved).toHaveBeenCalled();
    });
    expect(setFilterServer).toHaveBeenCalledWith("7", {
      host: "sieve.example.com",
      port: 4191,
    });
    expect(updateServers).not.toHaveBeenCalled();
    expect(saved.mock.calls[0]?.[0]).toMatchObject({
      filterServer: { host: "sieve.example.com", port: 4191 },
    });
  });

  it("the IMAP host on 4190 is the default, saved as none", async () => {
    const { client, setFilterServer } = accountsClient();
    const custom = { ...account, filterServer: { host: "sieve.example.com", port: 4191 } };
    render(
      <ServerSettingsDialog
        client={client}
        account={custom}
        onClose={() => {}}
        onSaved={() => {}}
        onChangePassword={() => {}}
      />,
    );
    fireEvent.change(screen.getByRole("textbox", { name: "Filter Host" }), {
      target: { value: "" },
    });
    fireEvent.change(screen.getByRole("textbox", { name: "Filter Port (STARTTLS)" }), {
      target: { value: "4190" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save And Check" }));
    await waitFor(() => {
      expect(setFilterServer).toHaveBeenCalledWith("7", null);
    });
  });

  it("a port out of range is not sent", () => {
    const { client, updateServers, setFilterServer } = accountsClient();
    render(
      <ServerSettingsDialog
        client={client}
        account={account}
        onClose={() => {}}
        onSaved={() => {}}
        onChangePassword={() => {}}
      />,
    );
    fireEvent.change(screen.getByRole("textbox", { name: "Filter Port (STARTTLS)" }), {
      target: { value: "99999" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save And Check" }));
    expect(screen.getByText("Enter a port from 1 to 65535.")).toBeInTheDocument();
    expect(setFilterServer).not.toHaveBeenCalled();
    expect(updateServers).not.toHaveBeenCalled();
  });

  it("a refused host or a declined confirmation is shown, and nothing changes", async () => {
    const { client, setFilterServer } = accountsClient();
    setFilterServer.mockRejectedValueOnce(
      new AccountError("Some values need attention.", 422, "validation_failed", [
        { field: "server.host", code: "invalid", message: "This filter server cannot be used." },
      ]),
    );
    setFilterServer.mockRejectedValueOnce(new AccountError("Not changed.", 409, "conflict"));
    const saved = vi.fn();
    render(
      <ServerSettingsDialog
        client={client}
        account={account}
        onClose={() => {}}
        onSaved={saved}
        onChangePassword={() => {}}
      />,
    );
    fireEvent.change(screen.getByRole("textbox", { name: "Filter Host" }), {
      target: { value: "127.0.0.1" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save And Check" }));
    expect(await screen.findByText("This filter server cannot be used.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Save And Check" }));
    expect(
      await screen.findByText(
        "The new filter server was not confirmed, so nothing was changed for it.",
      ),
    ).toBeInTheDocument();
    expect(saved).not.toHaveBeenCalled();
  });

  it("is not shown when the desktop app cannot set it", () => {
    const { client: full } = accountsClient();
    const client: DesktopAccountsClient = { ...full };
    delete client.setFilterServer;
    render(
      <ServerSettingsDialog
        client={client}
        account={account}
        onClose={() => {}}
        onSaved={() => {}}
        onChangePassword={() => {}}
      />,
    );
    expect(screen.queryByText("Filters (ManageSieve)")).toBeNull();
  });
});
