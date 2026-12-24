import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import {
  ApiError,
  FieldsError,
  type FilterRuleWire,
  type FiltersSaveRequestWire,
  type FiltersSaveResultWire,
  type FiltersWire,
  type MailFolderWire,
} from "../api/types.ts";
import { FiltersPage } from "./FiltersPage.tsx";
import type { FiltersClient } from "./filtersModel.ts";
import { WebSettings } from "./WebSettings.tsx";

const HOST = "mail.example.test";

const NEWS: FilterRuleWire = {
  id: "rnews",
  name: "Newsletters",
  enabled: true,
  match: "any",
  conditions: [
    { field: "header", header: "List-Id", op: "contains", value: "news.example.test" },
    { field: "from", op: "ends_with", value: "@news.example.test" },
  ],
  actions: [{ action: "move_to", folder: "Archive" }, { action: "mark_read" }],
  stop: true,
};

const LARGE: FilterRuleWire = {
  id: "rlarge",
  name: "Large Files",
  enabled: false,
  match: "all",
  conditions: [{ field: "size", op: "larger_than", amount: 10, unit: "mb" }],
  actions: [{ action: "flag" }],
  stop: false,
};

const FWD: FilterRuleWire = {
  id: "rfwd",
  name: "To Phone",
  enabled: false,
  match: "all",
  conditions: [{ field: "subject", op: "contains", value: "urgent" }],
  actions: [{ action: "forward_to", address: "me@elsewhere.example" }],
  stop: false,
};

function view(over: Partial<FiltersWire> = {}): FiltersWire {
  return {
    accountId: "a1",
    host: HOST,
    port: 4190,
    customServer: false,
    code: [],
    status: "ready",
    version: "v1",
    editable: true,
    rules: [NEWS, LARGE],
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

type Save = (req: FiltersSaveRequestWire, n: number) => Promise<FiltersSaveResultWire>;

const saved = (req: FiltersSaveRequestWire, warnings = false): FiltersSaveResultWire => ({
  outcome: "saved",
  filters: view({ rules: req.rules, version: `v${String(Number(req.version.slice(1)) + 1)}` }),
  warnings,
  missingExtensions: [],
  overQuota: false,
});

const outcome = (
  o: FiltersSaveResultWire["outcome"],
  more: Partial<FiltersSaveResultWire> = {},
): FiltersSaveResultWire => ({
  outcome: o,
  filters: null,
  warnings: false,
  missingExtensions: [],
  overQuota: false,
  ...more,
});

/** A client that answers with `first` (and later with `reads`) and saves as `save` says. */
function stub(
  first: FiltersWire | Promise<FiltersWire> | Error = view(),
  save: Save = (req) => Promise.resolve(saved(req)),
  reads: FiltersWire[] = [],
) {
  const requests: FiltersSaveRequestWire[] = [];
  let read = 0;
  const c: FiltersClient = {
    accounts: vi.fn(() =>
      Promise.resolve([{ id: "a1", email: "kim@example.test", displayName: "Kim" }]),
    ),
    folders: vi.fn(() => Promise.resolve(FOLDERS)),
    filters: vi.fn(() => {
      read += 1;
      if (read > 1 && reads.length) return Promise.resolve(reads.shift() as FiltersWire);
      if (first instanceof Error) return Promise.reject(first);
      return Promise.resolve(first);
    }),
    saveFilters: vi.fn((_id: string, req: FiltersSaveRequestWire) => {
      requests.push(req);
      return save(req, requests.length);
    }),
  };
  return { c, requests };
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
const ruleNames = () =>
  rows().map((li) => within(li).getByRole("heading", { level: 3 }).textContent);

describe("Settings → Filters: the list", () => {
  it("shows a skeleton while the script is read", async () => {
    const { c } = stub(new Promise<FiltersWire>(() => {}));
    render(<FiltersPage client={c} />);
    expect(
      await screen.findByText("Reading the filter script from the mail server…"),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Add Rule" })).not.toBeInTheDocument();
  });

  it("lists the rules with their tags, plain words and the save line", async () => {
    const { c } = stub();
    await ready(c);
    expect(screen.getByRole("heading", { level: 1, name: "Filters" })).toBeInTheDocument();
    expect(screen.getByRole("combobox", { name: "Account" })).toHaveValue("a1");
    expect(ruleNames()).toEqual(["Newsletters", "Large Files"]);
    const [news, large] = rows();
    if (!news || !large) throw new Error("two rows");
    expect(within(news).getByText("Stops Other Rules")).toBeInTheDocument();
    expect(within(news).queryByText("Off")).not.toBeInTheDocument();
    expect(news.querySelector(".flt-rule-sum")?.textContent).toBe(
      "List-Id header contains news.example.test or From ends with @news.example.test → Move To Archive, Mark Read, then stop",
    );
    expect(within(large).getByText("Off")).toBeInTheDocument();
    expect(within(large).getByRole("switch", { name: "Large Files" })).toHaveAttribute(
      "aria-checked",
      "false",
    );
    expect(screen.getByText(/Rules run from top to bottom/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Add Rule" })).toBeInTheDocument();
  });

  it("shows No Rules Yet without rules, and no save line", async () => {
    const { c } = stub(view({ rules: [] }));
    render(<FiltersPage client={c} />);
    expect(await screen.findByRole("heading", { name: "No Rules Yet" })).toBeInTheDocument();
    expect(screen.queryByText(/Saved On/)).not.toBeInTheDocument();
    expect(screen.queryByText(/right-click/i)).not.toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Add Rule" })).toHaveLength(1);
  });

  it("saves a switch at once, the whole list on top of the version read", async () => {
    let finish: (r: FiltersSaveResultWire) => void = () => {};
    const { c, requests } = stub(view(), () => new Promise((r) => (finish = r)));
    await ready(c);
    fireEvent.click(screen.getByRole("switch", { name: "Large Files" }));
    expect(screen.getByRole("switch", { name: "Large Files" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(screen.getByText(`Saving To ${HOST}…`)).toBeInTheDocument();
    expect(requests).toHaveLength(1);
    expect(requests[0]?.version).toBe("v1");
    expect(requests[0]?.rules.map((r) => [r.id, r.enabled])).toEqual([
      ["rnews", true],
      ["rlarge", true],
    ]);
    await act(async () => {
      finish(saved(requests[0] as FiltersSaveRequestWire));
      await Promise.resolve();
    });
    expect(await screen.findByText(`Saved On ${HOST}`)).toBeInTheDocument();
  });

  it("takes a failed change back and says it was not saved", async () => {
    const { c } = stub(view(), () => Promise.resolve(outcome("not_accepted")));
    await ready(c);
    fireEvent.click(screen.getByRole("switch", { name: "Large Files" }));
    expect(await screen.findByText("Not Saved")).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Large Files" })).toHaveAttribute(
      "aria-checked",
      "false",
    );
    expect(screen.getByText("The Mail Server Did Not Accept This Rule")).toBeInTheDocument();
  });

  it("moves a rule with Alt+Down on its handle, saves at once and says so", async () => {
    const { c, requests } = stub();
    await ready(c);
    const handle = screen.getByRole("button", { name: "Reorder Newsletters, position 1 of 2" });
    fireEvent.keyDown(handle, { key: "ArrowDown" });
    expect(requests).toHaveLength(0);
    fireEvent.keyDown(handle, { key: "ArrowDown", altKey: true });
    expect(requests[0]?.rules.map((r) => r.id)).toEqual(["rlarge", "rnews"]);
    expect(ruleNames()).toEqual(["Large Files", "Newsletters"]);
    expect(screen.getByText("Newsletters moved to position 2 of 2.")).toBeInTheDocument();
    // The save is announced once it is done.
    expect(await screen.findByText(`Saved on ${HOST}.`)).toBeInTheDocument();
    await screen.findByText(`Saved On ${HOST}`);
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "Reorder Newsletters, position 2 of 2" }),
    );
    // Already last: nothing moves.
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown", altKey: true });
    expect(requests).toHaveLength(1);
  });

  it("duplicates a rule below, turned off, from the row menu", async () => {
    const { c, requests } = stub();
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "More For Newsletters" }));
    const menu = screen.getByRole("menu", { name: "Actions For Newsletters" });
    expect(within(menu).getByRole("menuitem", { name: /Move Up/ })).toBeDisabled();
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Duplicate" }));
    const rules = requests[0]?.rules ?? [];
    expect(rules.map((r) => r.name)).toEqual(["Newsletters", "Newsletters (Copy)", "Large Files"]);
    expect(rules[1]?.enabled).toBe(false);
    expect(rules[1]?.id).not.toBe("rnews");
  });

  it("asks before deleting, with Cancel focused, and Escape changes nothing", async () => {
    const { c, requests } = stub();
    await ready(c);
    const more = screen.getByRole("button", { name: "More For Large Files" });
    fireEvent.click(more);
    fireEvent.click(screen.getByRole("menuitem", { name: "Delete…" }));
    const dialog = screen.getByRole("alertdialog", { name: "Delete Rule “Large Files”?" });
    expect(document.activeElement).toBe(within(dialog).getByRole("button", { name: "Cancel" }));
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(requests).toHaveLength(0);
    fireEvent.click(more);
    fireEvent.click(screen.getByRole("menuitem", { name: "Delete…" }));
    fireEvent.click(screen.getByRole("button", { name: "Delete Rule" }));
    expect(requests[0]?.rules.map((r) => r.id)).toEqual(["rnews"]);
    await waitFor(() => {
      expect(ruleNames()).toEqual(["Newsletters"]);
    });
  });

  it("closes the row menu on Escape and gives the focus back to its button", async () => {
    const { c } = stub();
    await ready(c);
    const more = screen.getByRole("button", { name: "More For Newsletters" });
    fireEvent.click(more);
    const first = screen.getByRole("menuitem", { name: "Edit" });
    expect(document.activeElement).toBe(first);
    fireEvent.keyDown(first, { key: "ArrowDown" });
    expect(document.activeElement).toBe(screen.getByRole("menuitem", { name: "Duplicate" }));
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    await waitFor(() => {
      expect(document.activeElement).toBe(more);
    });
  });

  it("lists forwarding rules in an amber panel and asks before turning one on", async () => {
    const { c, requests } = stub(view({ rules: [NEWS, FWD] }));
    await ready(c);
    const panel = screen.getByRole("region", { name: "Forwarding Rules" });
    expect(within(panel).getByText("1 Rule Forwards Mail To Another Address")).toBeInTheDocument();
    expect(within(panel).getByText("me@elsewhere.example")).toBeInTheDocument();
    expect(within(panel).getByRole("button", { name: "Show Rule" })).toBeInTheDocument();
    expect(within(rows()[1] as HTMLElement).getByText("Forwards Mail")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("switch", { name: "To Phone" }));
    const dialog = screen.getByRole("alertdialog", {
      name: "Forward Mail To me@elsewhere.example?",
    });
    expect(document.activeElement).toBe(
      within(dialog).getByRole("button", { name: "Keep It Off" }),
    );
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep It Off" }));
    expect(requests).toHaveLength(0);
    fireEvent.click(screen.getByRole("switch", { name: "To Phone" }));
    fireEvent.click(screen.getByRole("button", { name: "Turn On Forwarding" }));
    expect(requests[0]?.rules[1]?.enabled).toBe(true);
  });

  it("warns when more rules forward than the server allows for one message", async () => {
    const { c } = stub(view({ forwardLimit: { forwardingRules: 5, maxRedirects: 4 } }));
    await ready(c);
    expect(screen.getByText("Too Many Forwards For One Message")).toBeInTheDocument();
    expect(screen.getByText(/at most 4 times, and 5 rules forward mail/)).toBeInTheDocument();
  });

  it("marks a rule whose folder is gone", async () => {
    const gone: FilterRuleWire = { ...NEWS, actions: [{ action: "move_to", folder: "Old" }] };
    const { c } = stub(view({ rules: [gone] }));
    await ready(c);
    await screen.findByText("Folder Missing");
    expect(screen.getByText(/“Old” no longer exists/)).toBeInTheDocument();
  });

  it("notes a save the server accepted with warnings", async () => {
    const { c } = stub(view(), (req) => Promise.resolve(saved(req, true)));
    await ready(c);
    fireEvent.click(screen.getByRole("switch", { name: "Large Files" }));
    expect(await screen.findByText(/accepted them with a warning/)).toBeInTheDocument();
  });

  it("a list change the server refuses on a field says the server's problem", async () => {
    const { c } = stub(view({ rules: [NEWS, FWD] }), () =>
      Promise.reject(
        new FieldsError("Some rules need attention. Nothing was saved.", 422, "validation_failed", [
          {
            field: "rules[1].actions[0]",
            code: "too_many_forwards",
            message: "Too many rules forward mail.",
          },
        ]),
      ),
    );
    await ready(c);
    fireEvent.click(screen.getByRole("switch", { name: "To Phone" }));
    fireEvent.click(screen.getByRole("button", { name: "Turn On Forwarding" }));
    expect(await screen.findByText(/Too many rules forward mail\./)).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "To Phone" })).toHaveAttribute(
      "aria-checked",
      "false",
    );
  });
});

describe("Settings → Filters: the editor", () => {
  it("adds a rule: the title is focused, a failed check focuses the summary, Save Rule saves", async () => {
    const { c, requests } = stub();
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Add Rule" }));
    const title = screen.getByRole("heading", { level: 1, name: "New Rule" });
    expect(document.activeElement).toBe(title);
    fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
    const sum = screen.getByText("Fix 3 Things To Save This Rule").closest(".callout");
    expect(document.activeElement).toBe(sum);
    expect(screen.getAllByText(/Give the rule a name\./).length).toBeGreaterThan(0);
    expect(requests).toHaveLength(0);

    fireEvent.change(screen.getByLabelText("Rule Name"), { target: { value: "Receipts" } });
    fireEvent.change(screen.getByLabelText("Condition 1: Text"), {
      target: { value: "shop@example.test" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Action 1: Folder, None Chosen" }));
    fireEvent.click(screen.getByRole("option", { name: "Receipts" }));
    expect(screen.queryByText(/To Save This Rule/)).not.toBeInTheDocument();
    expect(document.querySelector(".flt-plain-words")?.textContent).toBe(
      "From contains shop@example.test → Move To Receipts",
    );
    fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
    expect(requests[0]?.rules.map((r) => r.name)).toEqual([
      "Newsletters",
      "Large Files",
      "Receipts",
    ]);
    expect(requests[0]?.rules[2]).toMatchObject({
      enabled: true,
      match: "all",
      conditions: [{ field: "from", op: "contains", value: "shop@example.test" }],
      actions: [{ action: "move_to", folder: "Receipts" }],
      stop: false,
    });
    await waitFor(() => {
      expect(ruleNames()).toEqual(["Newsletters", "Large Files", "Receipts"]);
    });
  });

  it("edits a rule and saves only on Save Rule", async () => {
    const { c, requests } = stub();
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Edit Large Files" }));
    expect(document.activeElement).toBe(screen.getByRole("heading", { name: "Edit Rule" }));
    fireEvent.change(screen.getByLabelText("Rule Name"), { target: { value: "Big Files" } });
    expect(requests).toHaveLength(0);
    fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
    expect(requests[0]?.rules[1]?.name).toBe("Big Files");
    expect(requests[0]?.rules[1]?.id).toBe("rlarge");
    await waitFor(() => {
      expect(ruleNames()).toEqual(["Newsletters", "Big Files"]);
    });
    await waitFor(() => {
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Edit Big Files" }));
    });
  });

  it("asks before leaving with unsaved changes", async () => {
    const { c, requests } = stub();
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Edit Newsletters" }));
    // No change: Cancel leaves at once.
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.getByRole("heading", { level: 1, name: "Filters" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Edit Newsletters" }));
    fireEvent.change(screen.getByLabelText("Rule Name"), { target: { value: "News" } });
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    const dialog = screen.getByRole("alertdialog", { name: "Discard Your Changes To This Rule?" });
    expect(document.activeElement).toBe(
      within(dialog).getByRole("button", { name: "Keep Editing" }),
    );
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep Editing" }));
    expect(screen.getByLabelText("Rule Name")).toHaveValue("News");
    fireEvent.click(screen.getByRole("button", { name: "Settings · Filters" }));
    fireEvent.click(screen.getByRole("button", { name: "Discard Changes" }));
    expect(ruleNames()).toEqual(["Newsletters", "Large Files"]);
    expect(requests).toHaveLength(0);
  });

  it("asks to confirm a new forward address before saving", async () => {
    const { c, requests } = stub();
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Add Rule" }));
    fireEvent.change(screen.getByLabelText("Rule Name"), { target: { value: "Phone" } });
    fireEvent.change(screen.getByLabelText("Condition 1: Text"), { target: { value: "boss" } });
    fireEvent.change(screen.getByRole("combobox", { name: "Action 1" }), {
      target: { value: "forward_to" },
    });
    fireEvent.change(screen.getByLabelText("Action 1: Forward To Address"), {
      target: { value: "kim@example.test" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
    // One of the person's own accounts: refused before asking.
    expect(screen.getAllByText(/one of your own accounts/).length).toBeGreaterThan(0);
    fireEvent.change(screen.getByLabelText("Action 1: Forward To Address"), {
      target: { value: "me@phone.example" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
    const dialog = screen.getByRole("alertdialog", { name: "Forward Mail To me@phone.example?" });
    // From the editor, Cancel goes back to it.
    expect(document.activeElement).toBe(
      within(dialog).getByRole("button", { name: "Keep Editing" }),
    );
    expect(within(dialog).queryByRole("button", { name: "Keep It Off" })).not.toBeInTheDocument();
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(requests).toHaveLength(0);
    expect(screen.getByLabelText("Rule Name")).toHaveValue("Phone");
    fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
    fireEvent.click(screen.getByRole("button", { name: "Turn On Forwarding" }));
    expect(requests[0]?.rules[2]?.actions).toEqual([
      { action: "forward_to", address: "me@phone.example" },
    ]);
  });

  it("does not offer Has An Attachment when the server cannot check it", async () => {
    const { c } = stub(view({ attachments: false }));
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Add Rule" }));
    const select = screen.getByRole("combobox", { name: "Condition 1: What To Check" });
    expect(within(select).getByRole("option", { name: "Has An Attachment" })).toBeDisabled();
  });

  it("changed elsewhere: keeps the rule and offers Load The New Version", async () => {
    const newer = view({ version: "v7", rules: [NEWS, LARGE, FWD] });
    const { c, requests } = stub(
      view(),
      (req, n) => Promise.resolve(n === 1 ? outcome("changed_elsewhere") : saved(req)),
      [newer],
    );
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Edit Large Files" }));
    fireEvent.change(screen.getByLabelText("Rule Name"), { target: { value: "Big Files" } });
    fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
    const notice = (
      await screen.findByText("The Rules Changed On The Server While You Were Editing")
    ).closest(".callout");
    expect(notice).toHaveClass("warn");
    await waitFor(() => {
      expect(document.activeElement).toBe(notice);
    });
    expect(screen.getByLabelText("Rule Name")).toHaveValue("Big Files");
    fireEvent.click(screen.getByRole("button", { name: "Load The New Version" }));
    await waitFor(() => {
      expect(c.filters).toHaveBeenCalledTimes(2);
    });
    await waitFor(() => {
      expect(screen.queryByText(/Changed On The Server/)).not.toBeInTheDocument();
    });
    expect(screen.getByLabelText("Rule Name")).toHaveValue("Big Files");
    fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
    expect(requests[1]?.version).toBe("v7");
    expect(requests[1]?.rules.map((r) => r.name)).toEqual(["Newsletters", "Big Files", "To Phone"]);
  });

  it.each([
    [
      outcome("not_accepted"),
      "The Mail Server Did Not Accept This Rule",
      /ask your mail administrator/,
    ],
    [outcome("no_space"), "There Is Not Enough Room On The Mail Server", /no room left/],
    [
      outcome("missing_extensions", { missingExtensions: ["imap4flags", "mime"] }),
      "The Mail Server Cannot Run This Rule",
      /: imap4flags, mime\./,
    ],
    [
      outcome("name_taken", { scriptName: "wemailit" }),
      "Another Script Is In The Way",
      /“wemailit”, made elsewhere/,
    ],
  ])(
    "a save that changes nothing (%#) keeps the editor and says why",
    async (result, title, text) => {
      const { c } = stub(view(), () => Promise.resolve(result));
      await ready(c);
      fireEvent.click(screen.getByRole("button", { name: "Edit Newsletters" }));
      fireEvent.change(screen.getByLabelText("Rule Name"), { target: { value: "News" } });
      fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
      const notice = (await screen.findByText(title)).closest(".callout");
      expect(notice).toHaveClass("bad");
      await waitFor(() => {
        expect(document.activeElement).toBe(notice);
      });
      expect(within(notice as HTMLElement).getByText(text)).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /Copy Message/ })).not.toBeInTheDocument();
      expect(screen.getByLabelText("Rule Name")).toHaveValue("News");
      // Leaving the editor: the list is as the server has it, so it says Saved again.
      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
      fireEvent.click(screen.getByRole("button", { name: "Discard Changes" }));
      expect(screen.getByText(`Saved On ${HOST}`)).toBeInTheDocument();
    },
  );

  it("puts the server's field problems on the fields of the rule", async () => {
    const { c } = stub(view(), () =>
      Promise.reject(
        new FieldsError("The rules were not saved.", 422, "validation_failed", [
          { field: "rules[1].name", code: "too_long", message: "This name is too long." },
          { field: "rules[1].conditions[0]", code: "invalid", message: "Use a smaller size." },
        ]),
      ),
    );
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Edit Large Files" }));
    fireEvent.change(screen.getByLabelText("Rule Name"), { target: { value: "Big" } });
    fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
    const sum = (await screen.findByText("Fix 2 Things To Save This Rule")).closest(".callout");
    // Focus moves in an effect after the summary is shown; on a slow machine that is later.
    await waitFor(() => {
      expect(document.activeElement).toBe(sum);
    });
    expect(screen.getByLabelText("Rule Name")).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByLabelText("Rule Name")).toHaveAccessibleDescription(
      "This name is too long.",
    );
    expect(
      within(sum as HTMLElement).getByRole("button", { name: "Condition 1" }),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("Rule Name")).toHaveValue("Big");
  });
});

describe("Settings → Filters: problem states", () => {
  it("rules made elsewhere: read only, the script text on request, no Add Rule", async () => {
    const { c } = stub(
      view({
        editable: false,
        rules: [],
        version: null,
        madeElsewhere: {
          scriptName: "sogo",
          reason: "not_wemailit",
          forwardsMail: true,
          text: 'require "fileinto";\nfileinto "Spam";',
        },
        scripts: [
          { name: "sogo", active: true },
          { name: "old", active: false },
        ],
      }),
    );
    render(<FiltersPage client={c} />);
    await screen.findByRole("heading", { name: "Rules Made Elsewhere" });
    expect(screen.getByText("Read Only")).toBeInTheDocument();
    expect(screen.getByText("Script “sogo”, active")).toBeInTheDocument();
    expect(screen.getByText(/made by another program, such as SOGo/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Add Rule" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Edit/ })).not.toBeInTheDocument();
    expect(screen.queryByText(/fileinto "Spam"/)).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Show Script Text" }));
    expect(screen.getByText(/fileinto "Spam"/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Hide Script Text" }));
    expect(screen.queryByText(/fileinto "Spam"/)).not.toBeInTheDocument();
    const panel = screen.getByRole("region", { name: "Forwarding Rules" });
    expect(within(panel).getByText("A Rule Made Elsewhere")).toBeInTheDocument();
    const table = screen.getByRole("table");
    expect(within(table).getByText("Active")).toBeInTheDocument();
    expect(within(table).getByText("Not Active")).toBeInTheDocument();
  });

  it("no scripts table with a single script", async () => {
    const { c } = stub();
    await ready(c);
    expect(screen.queryByRole("table")).not.toBeInTheDocument();
  });

  it("unavailable: names the host and port 4190 and says mail is not affected", async () => {
    const { c } = stub(view({ status: "unavailable", editable: false, rules: [] }));
    render(<FiltersPage client={c} />);
    await screen.findByRole("heading", { name: "Filters Are Not Available On This Server" });
    expect(screen.getByText(/ManageSieve\) on/).textContent).toContain(
      `${HOST} port 4190. Your mail is not affected.`,
    );
    expect(screen.getByText(/whether the port is open/)).toBeInTheDocument();
    expect(screen.getByText(/the administrator sets that/)).toBeInTheDocument();
    expect(screen.queryByText(/20 seconds/)).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Server Settings/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Add Rule" })).not.toBeInTheDocument();
  });

  it("sign-in refused: explains and reads again on Try Again", async () => {
    const { c } = stub(view({ status: "sign_in_refused", editable: false, rules: [] }));
    render(<FiltersPage client={c} />);
    await screen.findByRole("heading", { name: "The Mail Server Refused The Sign-In For Filters" });
    expect(screen.queryByRole("button", { name: /Change Password/ })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    await waitFor(() => {
      expect(c.filters).toHaveBeenCalledTimes(2);
    });
  });

  it("single sign-on: Filters Need Your Mail Account", async () => {
    const { c } = stub(new ApiError("Not allowed.", 403, "forbidden"));
    render(<FiltersPage client={c} session="single_sign_on" />);
    await screen.findByRole("heading", { name: "Filters Need Your Mail Account" });
    expect(screen.getByText(/no mailbox is connected to your account/)).toBeInTheDocument();
  });

  it("the filter service failing: its own message and Try Again", async () => {
    const { c } = stub(
      new ApiError(
        "The filter service on the mail server did not answer.",
        504,
        "filter_service_failed",
      ),
    );
    render(<FiltersPage client={c} />);
    await screen.findByRole("heading", { name: "The Filters Could Not Be Read" });
    expect(
      screen.getByText("The filter service on the mail server did not answer."),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Try Again" })).toBeInTheDocument();
  });
});

describe("Settings → Filters: navigation", () => {
  it("the web Settings offer Filters next to Mail", async () => {
    const { c } = stub();
    const sync = {
      syncSettings: vi.fn(() => new Promise<never>(() => {})),
      setSyncSettings: vi.fn(() => new Promise<never>(() => {})),
    };
    render(<WebSettings client={sync} filters={c} onBack={() => {}} />);
    const nav = screen.getByRole("navigation", { name: "Settings" });
    expect(
      within(nav)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["Mail", "Filters"]);
    fireEvent.click(within(nav).getByRole("button", { name: "Filters" }));
    expect(within(nav).getByRole("button", { name: "Filters" })).toHaveAttribute(
      "aria-current",
      "page",
    );
    expect(await screen.findByText(`Saved On ${HOST}`)).toBeInTheDocument();
  });

  it("without a filters client there is no Filters item", () => {
    const sync = {
      syncSettings: vi.fn(() => new Promise<never>(() => {})),
      setSyncSettings: vi.fn(() => new Promise<never>(() => {})),
    };
    render(<WebSettings client={sync} filters={null} onBack={() => {}} />);
    const nav = screen.getByRole("navigation", { name: "Settings" });
    expect(within(nav).queryByRole("button", { name: "Filters" })).not.toBeInTheDocument();
  });
});

// ---------- The fix pass ----------

function deferred<T>() {
  let resolve: (v: T) => void = () => {};
  let reject: (e: unknown) => void = () => {};
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

interface Held {
  req: FiltersSaveRequestWire;
  d: ReturnType<typeof deferred<FiltersSaveResultWire>>;
}

/** A client whose saves wait until the test answers them. */
function held(first: FiltersWire = view()) {
  const pending: Held[] = [];
  const { c, requests } = stub(first, (req) => {
    const d = deferred<FiltersSaveResultWire>();
    pending.push({ req, d });
    return d.promise;
  });
  const answer = async (i: number, result?: FiltersSaveResultWire | Error) => {
    const p = pending[i];
    if (!p) throw new Error(`no save ${String(i)}`);
    await act(async () => {
      if (result instanceof Error) p.d.reject(result);
      else p.d.resolve(result ?? saved(p.req));
      await Promise.resolve();
    });
  };
  return { c, requests, answer };
}

describe("Settings → Filters: one save at a time", () => {
  it("the editor does not open during a save, so Save Rule cannot replace another rule", async () => {
    const { c, requests, answer } = held();
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "More For Newsletters" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Duplicate" }));
    const editCopy = screen.getByRole("button", { name: "Edit Newsletters (Copy)" });
    expect(editCopy).toHaveAttribute("aria-disabled", "true");
    fireEvent.click(editCopy);
    expect(screen.queryByRole("heading", { level: 1, name: "Edit Rule" })).not.toBeInTheDocument();
    // The duplicate fails: the list is as it was.
    await answer(0, outcome("not_accepted"));
    expect(ruleNames()).toEqual(["Newsletters", "Large Files"]);
    // Editing a rule now saves that rule, found by its id.
    fireEvent.click(screen.getByRole("button", { name: "Edit Large Files" }));
    fireEvent.change(screen.getByLabelText("Rule Name"), { target: { value: "Big Files" } });
    fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
    expect(requests[1]?.rules.map((r) => [r.id, r.name])).toEqual([
      ["rnews", "Newsletters"],
      ["rlarge", "Big Files"],
    ]);
  });

  it("marks the list's controls unavailable while saving and ignores them", async () => {
    const { c, requests, answer } = held();
    await ready(c);
    fireEvent.click(screen.getByRole("switch", { name: "Large Files" }));
    const sw = screen.getByRole("switch", { name: "Newsletters" });
    expect(sw).toHaveAttribute("aria-disabled", "true");
    fireEvent.click(sw);
    expect(requests).toHaveLength(1);
    expect(screen.getByRole("button", { name: "Add Rule" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
    fireEvent.click(screen.getByRole("button", { name: "More For Newsletters" }));
    const menu = screen.getByRole("menu");
    for (const name of ["Edit", "Duplicate", "Delete…"])
      expect(within(menu).getByRole("menuitem", { name })).toHaveAttribute("aria-disabled", "true");
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Delete…" }));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    await answer(0);
    expect(screen.getByRole("switch", { name: "Newsletters" })).not.toHaveAttribute(
      "aria-disabled",
    );
  });

  it("queues moves made during a save and saves them together on the new version", async () => {
    const { c, requests, answer } = held(view({ rules: [NEWS, LARGE, FWD] }));
    await ready(c);
    fireEvent.click(screen.getByRole("switch", { name: "Large Files" }));
    const handle = screen.getByRole("button", { name: "Reorder Newsletters, position 1 of 3" });
    fireEvent.keyDown(handle, { key: "ArrowDown", altKey: true });
    fireEvent.keyDown(
      screen.getByRole("button", { name: "Reorder Newsletters, position 2 of 3" }),
      { key: "ArrowDown", altKey: true },
    );
    expect(ruleNames()).toEqual(["Large Files", "To Phone", "Newsletters"]);
    expect(requests).toHaveLength(1);
    expect(screen.getByText(/It is saved after the change being saved now\./)).toBeInTheDocument();
    await answer(0);
    expect(requests).toHaveLength(2);
    expect(requests[1]?.version).toBe("v2");
    expect(requests[1]?.rules.map((r) => [r.id, r.enabled])).toEqual([
      ["rlarge", true],
      ["rfwd", false],
      ["rnews", true],
    ]);
    await answer(1);
    expect(ruleNames()).toEqual(["Large Files", "To Phone", "Newsletters"]);
    expect(screen.getByText(`Saved On ${HOST}`)).toBeInTheDocument();
  });

  it("drops queued moves when the save under way fails", async () => {
    const { c, requests, answer } = held();
    await ready(c);
    fireEvent.click(screen.getByRole("switch", { name: "Large Files" }));
    fireEvent.keyDown(
      screen.getByRole("button", { name: "Reorder Newsletters, position 1 of 2" }),
      { key: "ArrowDown", altKey: true },
    );
    await answer(0, new Error("No network."));
    expect(requests).toHaveLength(1);
    expect(ruleNames()).toEqual(["Newsletters", "Large Files"]);
    expect(screen.getByText("The Change Was Not Saved")).toBeInTheDocument();
  });

  it("a second save uses the version the first one returned", async () => {
    const { c, requests } = stub();
    await ready(c);
    fireEvent.click(screen.getByRole("switch", { name: "Large Files" }));
    await screen.findByText(`Saved on ${HOST}.`);
    fireEvent.click(screen.getByRole("switch", { name: "Newsletters" }));
    expect(requests.map((r) => r.version)).toEqual(["v1", "v2"]);
  });

  it("Move Up and Move Down from the row menu", async () => {
    const { c, requests } = stub();
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "More For Large Files" }));
    expect(screen.getByRole("menuitem", { name: /Move Down/ })).toBeDisabled();
    fireEvent.click(screen.getByRole("menuitem", { name: /Move Up/ }));
    expect(requests[0]?.rules.map((r) => r.id)).toEqual(["rlarge", "rnews"]);
    await screen.findByText(`Saved on ${HOST}.`);
    fireEvent.click(screen.getByRole("button", { name: "More For Large Files" }));
    fireEvent.click(screen.getByRole("menuitem", { name: /Move Down/ }));
    expect(requests[1]?.rules.map((r) => r.id)).toEqual(["rnews", "rlarge"]);
  });
});

describe("Settings → Filters: deleting", () => {
  it("gives the focus back to the rule's menu button after Escape and after Cancel", async () => {
    const { c } = stub();
    await ready(c);
    const more = screen.getByRole("button", { name: "More For Large Files" });
    fireEvent.click(more);
    fireEvent.click(screen.getByRole("menuitem", { name: "Delete…" }));
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    await waitFor(() => {
      expect(document.activeElement).toBe(more);
    });
    fireEvent.click(more);
    fireEvent.click(screen.getByRole("menuitem", { name: "Delete…" }));
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(document.activeElement).toBe(more);
    });
  });

  it("the dialog's Delete Rule waits while a save is under way", async () => {
    const { c, requests, answer } = held();
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "More For Large Files" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Delete…" }));
    // A save starts behind the dialog.
    fireEvent.click(screen.getByRole("switch", { name: "Newsletters" }));
    const del = screen.getByRole("button", { name: "Delete Rule" });
    expect(del).toBeDisabled();
    fireEvent.click(del);
    expect(requests).toHaveLength(1);
    expect(screen.queryByText("Large Files deleted.")).not.toBeInTheDocument();
    await answer(0);
    fireEvent.click(screen.getByRole("button", { name: "Delete Rule" }));
    expect(requests[1]?.rules.map((r) => r.id)).toEqual(["rnews"]);
    expect(screen.getByText("Large Files deleted.")).toBeInTheDocument();
  });

  it("deletes from the editor", async () => {
    const { c, requests } = stub();
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Edit Large Files" }));
    fireEvent.click(screen.getByRole("button", { name: "Delete Rule" }));
    const dialog = screen.getByRole("alertdialog", { name: "Delete Rule “Large Files”?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete Rule" }));
    expect(requests[0]?.rules.map((r) => r.id)).toEqual(["rnews"]);
    expect(screen.getByRole("heading", { level: 1, name: "Filters" })).toBeInTheDocument();
    expect(screen.getByText("Large Files deleted.")).toBeInTheDocument();
    await waitFor(() => {
      expect(ruleNames()).toEqual(["Newsletters"]);
    });
  });
});

describe("Settings → Filters: forwards", () => {
  it("a copy of a forward is off; switching it on asks", async () => {
    const on = { ...FWD, enabled: true };
    const { c, requests } = stub(view({ rules: [on] }));
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "More For To Phone" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Duplicate" }));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(requests[0]?.rules[1]).toMatchObject({ name: "To Phone (Copy)", enabled: false });
    await screen.findByText(`Saved on ${HOST}.`);
    fireEvent.click(screen.getByRole("switch", { name: "To Phone (Copy)" }));
    const dialog = screen.getByRole("alertdialog", {
      name: "Forward Mail To me@elsewhere.example?",
    });
    expect(within(dialog).getByRole("button", { name: "Keep It Off" })).toBeInTheDocument();
    expect(requests).toHaveLength(1);
  });

  it("changing the address of a forward that is on asks, with Keep Editing", async () => {
    const on = { ...FWD, enabled: true };
    const { c, requests } = stub(view({ rules: [on] }));
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Edit To Phone" }));
    // The same address: no question.
    fireEvent.change(screen.getByLabelText("Rule Name"), { target: { value: "Phone" } });
    fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
    expect(requests).toHaveLength(1);
    await screen.findByText(`Phone saved on ${HOST}.`);
    fireEvent.click(screen.getByRole("button", { name: "Edit Phone" }));
    fireEvent.change(screen.getByLabelText("Action 1: Forward To Address"), {
      target: { value: "new@phone.example" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
    const dialog = screen.getByRole("alertdialog", { name: "Forward Mail To new@phone.example?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep Editing" }));
    expect(requests).toHaveLength(1);
    expect(screen.getByLabelText("Action 1: Forward To Address")).toHaveValue("new@phone.example");
  });
});

describe("Settings → Filters: the editor's details", () => {
  it("does not ask to discard after switching a condition's field back and forth", async () => {
    const { c } = stub();
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Edit Large Files" }));
    const field = screen.getByRole("combobox", { name: "Condition 1: What To Check" });
    fireEvent.change(field, { target: { value: "subject" } });
    fireEvent.change(screen.getByLabelText("Condition 1: Text"), { target: { value: "hidden" } });
    fireEvent.change(field, { target: { value: "size" } });
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 1, name: "Filters" })).toBeInTheDocument();
  });

  it("puts a too long header name's problem on the header box, and the summary goes there", async () => {
    const limits = { ...view().limits, maxHeaderNameBytes: 5 };
    const { c } = stub(view({ limits }));
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Add Rule" }));
    fireEvent.change(screen.getByLabelText("Rule Name"), { target: { value: "Lists" } });
    fireEvent.change(screen.getByRole("combobox", { name: "Condition 1: What To Check" }), {
      target: { value: "header" },
    });
    fireEvent.change(screen.getByLabelText("Condition 1: Header Name"), {
      target: { value: "List-Id" },
    });
    fireEvent.change(screen.getByLabelText("Condition 1: Text"), { target: { value: "x" } });
    fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
    const header = screen.getByLabelText("Condition 1: Header Name");
    expect(header).toHaveAttribute("aria-invalid", "true");
    expect(header).toHaveAccessibleDescription("This header name is too long.");
    expect(screen.getByLabelText("Condition 1: Text")).not.toHaveAttribute("aria-invalid");
    fireEvent.click(screen.getByRole("button", { name: "Condition 1" }));
    expect(document.activeElement).toBe(header);
  });

  it("the summary link goes to the field with the problem, not the row's first select", async () => {
    const { c } = stub();
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Add Rule" }));
    fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
    fireEvent.click(screen.getByRole("button", { name: "Condition 1" }));
    expect(document.activeElement).toBe(screen.getByLabelText("Condition 1: Text"));
    fireEvent.click(screen.getByRole("button", { name: "Action 1" }));
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "Action 1: Folder, None Chosen" }),
    );
  });

  it("the plain words are not a live region; the save line is not one either", async () => {
    const { c } = stub();
    await ready(c);
    expect(screen.getByText(`Saved On ${HOST}`).closest("[role=status]")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Add Rule" }));
    expect(document.querySelector(".flt-plain-words")).not.toHaveAttribute("aria-live");
  });

  it("folders that failed to load: Delete is allowed, and the picker offers Try Again", async () => {
    const { c, requests } = stub();
    let calls = 0;
    c.folders = vi.fn(() => {
      calls += 1;
      return calls === 1 ? Promise.reject(new Error("No.")) : Promise.resolve(FOLDERS);
    });
    await ready(c);
    fireEvent.click(screen.getByRole("button", { name: "Add Rule" }));
    fireEvent.change(screen.getByLabelText("Rule Name"), { target: { value: "Junk" } });
    fireEvent.change(screen.getByLabelText("Condition 1: Text"), { target: { value: "spam" } });
    fireEvent.change(screen.getByRole("combobox", { name: "Action 1" }), {
      target: { value: "move_to_trash" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add Action" }));
    fireEvent.change(screen.getByRole("combobox", { name: "Action 2" }), {
      target: { value: "copy_to" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Action 2: Folder, None Chosen" }));
    expect(
      screen.getByText(/The folders of this account could not be loaded\./),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    fireEvent.click(await screen.findByRole("option", { name: "Receipts" }));
    fireEvent.click(screen.getByRole("button", { name: "Save Rule" }));
    expect(screen.queryByText(/no Trash folder/)).not.toBeInTheDocument();
    expect(requests).toHaveLength(1);
  });
});

describe("Settings → Filters: leaving with unsaved changes", () => {
  const sync = () => ({
    syncSettings: vi.fn(() => new Promise<never>(() => {})),
    setSyncSettings: vi.fn(() => new Promise<never>(() => {})),
  });

  it("the Settings navigation, Back To Mail and the browser ask first", async () => {
    const { c } = stub();
    const back = vi.fn();
    render(<WebSettings client={sync()} filters={c} onBack={back} />);
    const nav = screen.getByRole("navigation", { name: "Settings" });
    fireEvent.click(within(nav).getByRole("button", { name: "Filters" }));
    await screen.findByText(`Saved On ${HOST}`);
    fireEvent.click(screen.getByRole("button", { name: "Edit Newsletters" }));
    fireEvent.change(screen.getByLabelText("Rule Name"), { target: { value: "News" } });

    const unload = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(unload);
    expect(unload.defaultPrevented).toBe(true);

    fireEvent.click(within(nav).getByRole("button", { name: "Mail" }));
    fireEvent.click(screen.getByRole("button", { name: "Keep Editing" }));
    expect(screen.getByLabelText("Rule Name")).toHaveValue("News");
    fireEvent.click(screen.getByRole("button", { name: "Back To Mail" }));
    expect(back).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Discard Changes" }));
    expect(back).toHaveBeenCalledTimes(1);
  });

  it("without changes, leaving does not ask", async () => {
    const { c } = stub();
    const back = vi.fn();
    render(<WebSettings client={sync()} filters={c} onBack={back} />);
    const nav = screen.getByRole("navigation", { name: "Settings" });
    fireEvent.click(within(nav).getByRole("button", { name: "Filters" }));
    await screen.findByText(`Saved On ${HOST}`);
    fireEvent.click(screen.getByRole("button", { name: "Edit Newsletters" }));
    const unload = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(unload);
    expect(unload.defaultPrevented).toBe(false);
    fireEvent.click(within(nav).getByRole("button", { name: "Mail" }));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Edit Rule" })).not.toBeInTheDocument();
  });
});

describe("Settings → Filters: accounts and loading", () => {
  const two = () => {
    const a2 = view({ accountId: "a2", rules: [FWD] });
    const first = deferred<FiltersWire>();
    const { c, requests } = stub();
    c.accounts = vi.fn(() =>
      Promise.resolve([
        { id: "a1", email: "kim@example.test", displayName: "Kim" },
        { id: "a2", email: "kim@work.example", displayName: "Kim" },
      ]),
    );
    c.filters = vi.fn((id: string) => (id === "a1" ? first.promise : Promise.resolve(a2)));
    return { c, requests, first };
  };

  it("drops a late answer for the account chosen before", async () => {
    const { c, first } = two();
    render(<FiltersPage client={c} />);
    const select = await screen.findByRole("combobox", { name: "Account" });
    fireEvent.change(select, { target: { value: "a2" } });
    await screen.findByText(`Saved On ${HOST}`);
    expect(ruleNames()).toEqual(["To Phone"]);
    await act(async () => {
      first.resolve(view());
      await Promise.resolve();
    });
    expect(ruleNames()).toEqual(["To Phone"]);
  });

  it("a save under way for the old account does not land on the new one", async () => {
    const { c, requests, first } = two();
    const save = deferred<FiltersSaveResultWire>();
    c.saveFilters = vi.fn((_id: string, req: FiltersSaveRequestWire) => {
      requests.push(req);
      return requests.length === 1 ? save.promise : Promise.resolve(saved(req));
    });
    first.resolve(view());
    render(<FiltersPage client={c} />);
    await screen.findByText(`Saved On ${HOST}`);
    fireEvent.click(screen.getByRole("switch", { name: "Large Files" }));
    // The click as soon as the list shows is a save (it once found the page not ready).
    expect(requests).toHaveLength(1);
    fireEvent.change(screen.getByRole("combobox", { name: "Account" }), {
      target: { value: "a2" },
    });
    await screen.findByText(`Saved On ${HOST}`);
    expect(ruleNames()).toEqual(["To Phone"]);
    await act(async () => {
      save.resolve(saved(requests[0] as FiltersSaveRequestWire));
      await Promise.resolve();
    });
    expect(ruleNames()).toEqual(["To Phone"]);
    // The new account can save at once.
    fireEvent.click(screen.getByRole("button", { name: "More For To Phone" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Duplicate" }));
    expect(c.saveFilters).toHaveBeenLastCalledWith("a2", expect.anything());
  });

  it("after the time limit: Could Not Reach with Try Again; a late answer is dropped", async () => {
    const late = deferred<FiltersWire>();
    const { c } = stub();
    let calls = 0;
    c.filters = vi.fn(() => {
      calls += 1;
      return calls === 1 ? late.promise : Promise.resolve(view());
    });
    render(<FiltersPage client={c} readTimeoutMs={20} />);
    expect(
      await screen.findByRole("heading", { name: "Could Not Reach The Mail Server" }),
    ).toBeInTheDocument();
    expect(screen.getByText(/nothing answered within 20 seconds/)).toBeInTheDocument();
    await act(async () => {
      late.resolve(view());
      await Promise.resolve();
    });
    expect(
      screen.getByRole("heading", { name: "Could Not Reach The Mail Server" }),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(await screen.findByText(`Saved On ${HOST}`)).toBeInTheDocument();
  });

  it("read only on save: says so and reads the rules again", async () => {
    const elsewhere = view({
      editable: false,
      rules: [],
      version: null,
      madeElsewhere: {
        scriptName: "sogo",
        reason: "not_wemailit",
        forwardsMail: false,
        text: null,
      },
      scripts: [
        { name: "sogo", active: true },
        { name: "wemailit", active: false },
      ],
    });
    const { c } = stub(view(), () => Promise.resolve(outcome("read_only")), [elsewhere]);
    await ready(c);
    fireEvent.click(screen.getByRole("switch", { name: "Large Files" }));
    expect(await screen.findByText("These Rules Are Now Made Elsewhere")).toBeInTheDocument();
    expect(
      await screen.findByRole("heading", { name: "Rules Made Elsewhere" }),
    ).toBeInTheDocument();
    expect(c.filters).toHaveBeenCalledTimes(2);
    expect(screen.queryByRole("button", { name: "Add Rule" })).not.toBeInTheDocument();
  });
});

describe("Settings → Filters: scripts and problem texts", () => {
  it("WeMailIt's previous version alone does not show the scripts table", async () => {
    const { c } = stub(
      view({
        scripts: [
          { name: "wemailit", active: true },
          { name: "wemailit-previous", active: false },
        ],
      }),
    );
    await ready(c);
    expect(screen.queryByRole("table")).not.toBeInTheDocument();
  });

  it("the scripts table names the previous version and says what WeMailIt activates", async () => {
    const { c } = stub(
      view({
        scripts: [
          { name: "wemailit", active: true },
          { name: "wemailit-previous", active: false },
          { name: "old", active: false },
        ],
      }),
    );
    await ready(c);
    const table = screen.getByRole("table");
    expect(within(table).getByText(/Previous Version \(Kept By WeMailIt\)/)).toBeInTheDocument();
    expect(
      screen.getByText(/makes it the active one only when no script is active/),
    ).toBeInTheDocument();
    expect(screen.queryByText(/never deletes a script or switches/)).not.toBeInTheDocument();
  });

  it("WeMailIt's own script changed by hand: not sent to SOGo as if another program made it", async () => {
    const { c } = stub(
      view({
        editable: false,
        rules: [],
        version: null,
        madeElsewhere: {
          scriptName: "wemailit",
          reason: "changed",
          forwardsMail: false,
          text: "x",
        },
      }),
    );
    render(<FiltersPage client={c} />);
    await screen.findByRole("heading", { name: "Rules Made Elsewhere" });
    expect(screen.getByText(/It is WeMailIt’s own script/)).toBeInTheDocument();
    expect(screen.queryByText(/SOGo/)).not.toBeInTheDocument();
    expect(screen.queryByText(/Server Settings/)).not.toBeInTheDocument();
  });

  it("sign-in refused: Change Password when the app can take a new password", async () => {
    const { c } = stub(view({ status: "sign_in_refused", editable: false, rules: [] }));
    const change = vi.fn((_email: string, after: () => void) => {
      after();
    });
    render(<FiltersPage client={c} onChangePassword={change} />);
    await screen.findByRole("heading", { name: "The Mail Server Refused The Sign-In For Filters" });
    fireEvent.click(screen.getByRole("button", { name: "Change Password" }));
    expect(change).toHaveBeenCalledWith("kim@example.test", expect.any(Function));
    await waitFor(() => {
      expect(c.filters).toHaveBeenCalledTimes(2);
    });
  });
});
