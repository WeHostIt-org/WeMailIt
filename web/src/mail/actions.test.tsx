import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { renderApp } from "../test/renderApp.tsx";
import { READ_DWELL_MS } from "./MailView.tsx";

afterEach(() => {
  vi.useRealTimers();
});

/**
 * From here on the app's timers (the moment before a conversation is marked read among
 * them) wait on a fake clock that only `dwell` moves. Once the timer under test has fired,
 * `vi.useRealTimers()` hands back to the real clock for the answer that follows, so a busy
 * machine can neither fire the timer early in the test's eyes nor eat the wait's budget.
 */
function holdTime() {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
}

/** Moves the fake clock on by `ms` and lets the promises that follow settle. */
async function dwell(ms: number) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
  for (let i = 0; i < 5; i += 1)
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
}

const options = () =>
  within(screen.getByRole("listbox", { name: "Conversations" })).getAllByRole("option");
const reader = () => screen.getByRole("article");
const readerTitle = () => within(reader()).getByRole("heading", { level: 1 });
const action = (name: string) => within(reader()).getByRole("button", { name });
const folders = () => screen.getByRole("navigation", { name: "Folders" });

describe("mail actions with sample data", () => {
  it("archives the open conversation, opens the next one and moves focus to it", async () => {
    await renderApp();
    expect(readerTitle()).toHaveTextContent("Mailcow Cutover Weekend");
    const archive = action("Archive");
    expect(archive).not.toHaveAttribute("aria-disabled");
    expect(archive).toHaveAttribute("aria-keyshortcuts", "E");
    // The sample source answers with promises only: the fake clock's turns settle the
    // whole chain (the move, the list, the next conversation's body), however busy the
    // machine is, so everything after is checked at once.
    holdTime();
    fireEvent.click(archive);
    await dwell(0);
    expect(options()).toHaveLength(13);
    expect(options()[0]).toHaveAttribute("aria-selected", "true");
    expect(options()[0]).toHaveAccessibleName(/Invoice #4471/);
    expect(options()[0]).toHaveFocus();
    expect(readerTitle()).toHaveTextContent("Invoice #4471");
    expect(within(reader()).queryByRole("alert")).toBeNull();
    // It is in the work account's Archive folder now.
    fireEvent.click(within(folders()).getByRole("button", { name: /^Archive/ }));
    await dwell(0);
    expect(screen.getByRole("option", { name: /Mailcow Cutover Weekend/ })).toBeInTheDocument();
    vi.useRealTimers();
  });

  it("moves to Trash with the Delete key, and never deletes from Trash", async () => {
    await renderApp();
    const first = options()[0];
    if (!first) throw new Error("no rows");
    holdTime();
    fireEvent.click(first);
    first.focus();
    fireEvent.keyDown(first, { key: "Delete" });
    await dwell(0);
    expect(options()).toHaveLength(13);
    expect(screen.queryByRole("option", { name: /Mailcow Cutover Weekend/ })).toBeNull();
    // In Trash, Delete is refused with a reason; nothing is removed.
    const trash = within(folders()).getAllByRole("button", { name: /^Trash/ })[0];
    if (!trash) throw new Error("no Trash folder");
    fireEvent.click(trash);
    await dwell(0);
    expect(screen.getByRole("option", { name: /Mailcow Cutover Weekend/ })).toBeInTheDocument();
    fireEvent.click(action("Delete"));
    await dwell(0);
    vi.useRealTimers();
    expect(within(reader()).getByRole("alert")).toHaveTextContent(
      "These messages are already in Trash. WeMailIt does not delete mail permanently.",
    );
    expect(screen.getByRole("option", { name: /Mailcow Cutover Weekend/ })).toBeInTheDocument();
  });

  it("explains an account without an Archive folder, and E does nothing while typing", async () => {
    await renderApp();
    fireEvent.click(screen.getByRole("option", { name: /Lunch Thursday/ }));
    await waitFor(() => {
      expect(readerTitle()).toHaveTextContent("Lunch Thursday?");
    });
    const search = screen.getByRole("searchbox", { name: "Search All Mail" });
    fireEvent.keyDown(search, { key: "e", code: "KeyE" });
    expect(within(reader()).queryByRole("alert")).toBeNull();
    fireEvent.keyDown(reader(), { key: "e", code: "KeyE" });
    expect(await within(reader()).findByRole("alert")).toHaveTextContent(
      "This account has no Archive folder.",
    );
    expect(options()).toHaveLength(14);
    fireEvent.click(within(reader()).getByRole("button", { name: "Dismiss" }));
    expect(within(reader()).queryByRole("alert")).toBeNull();
  });

  it("E and Delete act on the open conversation, wherever the focus is in the list", async () => {
    await renderApp();
    fireEvent.click(screen.getByRole("option", { name: /Invoice #4471/ }));
    await waitFor(() => {
      expect(readerTitle()).toHaveTextContent("Invoice #4471");
    });
    // The focus moves on to another row; Delete still changes the open conversation.
    const build = screen.getByRole("option", { name: /Nightly Build/ });
    build.focus();
    holdTime();
    fireEvent.keyDown(build, { key: "Delete" });
    await dwell(0);
    vi.useRealTimers();
    expect(options()).toHaveLength(13);
    expect(screen.queryByRole("option", { name: /Invoice #4471/ })).toBeNull();
    expect(screen.getByRole("option", { name: /Nightly Build/ })).toBeInTheDocument();
    // The conversation below it opened, with the focus on it.
    expect(readerTitle()).toHaveTextContent("Lunch Thursday?");
    expect(screen.getByRole("option", { name: /Lunch Thursday/ })).toHaveFocus();
  });

  it("shortcuts do nothing outside the list and reading pane, or before a choice", async () => {
    await renderApp();
    // The first conversation is shown, but nobody chose it.
    expect(readerTitle()).toHaveTextContent("Mailcow Cutover Weekend");
    fireEvent.keyDown(document.body, { key: "Delete" });
    fireEvent.keyDown(reader(), { key: "Delete" });
    fireEvent.keyDown(folders(), { key: "e", code: "KeyE" });
    // In the list, but not on a row (the filter buttons).
    const allFilter = screen.getByRole("button", { name: "All" });
    fireEvent.keyDown(allFilter, { key: "Delete" });
    await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
    expect(options()).toHaveLength(14);
    expect(within(reader()).queryByRole("alert")).toBeNull();

    // With a dialog open, nothing either.
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    document.body.append(dialog);
    const first = options()[0];
    if (!first) throw new Error("no rows");
    first.focus();
    fireEvent.keyDown(first, { key: "Delete" });
    await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
    expect(options()).toHaveLength(14);
    dialog.remove();

    // Chosen, the reading pane's shortcut works.
    holdTime();
    fireEvent.click(first);
    fireEvent.keyDown(reader(), { key: "Delete" });
    await dwell(0);
    vi.useRealTimers();
    expect(options()).toHaveLength(13);
    expect(screen.queryByRole("option", { name: /Mailcow Cutover Weekend/ })).toBeNull();
  });

  it("does not mark the conversation opened after Archive read until it is chosen", async () => {
    await renderApp();
    holdTime();
    fireEvent.click(action("Archive"));
    await dwell(0);
    expect(readerTitle()).toHaveTextContent("Invoice #4471");
    await dwell(READ_DWELL_MS * 1.5);
    const invoice = screen.getByRole("option", { name: /Invoice #4471/ });
    expect(invoice).toHaveAccessibleName(/Unread/);
    // Chosen (Enter on its row), it is marked read after the usual moment.
    fireEvent.keyDown(invoice, { key: "Enter" });
    await dwell(READ_DWELL_MS);
    vi.useRealTimers();
    await waitFor(() => {
      expect(screen.getByRole("option", { name: /Invoice #4471/ })).not.toHaveAccessibleName(
        /Unread/,
      );
    });
  });

  it("flags and unflags the open conversation", async () => {
    await renderApp();
    const flag = action("Flag");
    expect(flag).toHaveAttribute("aria-pressed", "true");
    expect(options()[0]).toHaveAccessibleName(/Flagged/);
    fireEvent.click(flag);
    await waitFor(() => {
      expect(action("Flag")).toHaveAttribute("aria-pressed", "false");
    });
    expect(options()[0]).not.toHaveAccessibleName(/Flagged/);
    fireEvent.click(action("Flag"));
    await waitFor(() => {
      expect(action("Flag")).toHaveAttribute("aria-pressed", "true");
    });
  });

  it("marks a conversation read after it stayed open a moment, not at once", async () => {
    await renderApp();
    const invoice = screen.getByRole("option", { name: /Invoice #4471/ });
    expect(invoice).toHaveAccessibleName(/Unread/);
    holdTime();
    fireEvent.click(invoice);
    expect(invoice).toHaveAccessibleName(/Unread/);
    await dwell(READ_DWELL_MS / 2);
    expect(screen.getByRole("option", { name: /Invoice #4471/ })).toHaveAccessibleName(/Unread/);
    await dwell(READ_DWELL_MS / 2);
    vi.useRealTimers();
    await waitFor(() => {
      expect(screen.getByRole("option", { name: /Invoice #4471/ })).not.toHaveAccessibleName(
        /Unread/,
      );
    });
  });

  it("does not mark a conversation read that was opened only briefly", async () => {
    await renderApp();
    holdTime();
    fireEvent.click(screen.getByRole("option", { name: /Invoice #4471/ }));
    fireEvent.click(screen.getByRole("option", { name: /Nightly Build/ }));
    await dwell(READ_DWELL_MS * 1.5);
    expect(screen.getByRole("option", { name: /Invoice #4471/ })).toHaveAccessibleName(/Unread/);
  });
});

async function serverMail() {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  await renderApp({ source: "server", clients: fake });
  await screen.findByRole("option", { name: /Welcome to the Test Mailbox/ });
  return fake;
}

describe("mail actions with server mail", () => {
  it("moves to Trash on the server and updates the folder counts", async () => {
    const fake = await serverMail();
    expect(readerTitle()).toHaveTextContent("Welcome to the Test Mailbox");
    fireEvent.click(action("Delete"));
    await waitFor(() => {
      expect(options()).toHaveLength(1);
    });
    const move = fake.exchanges.find((e) => e.path === "/mail/folders/f1/move");
    expect(move).toMatchObject({
      method: "POST",
      status: 200,
      request: { conversationIds: ["c1"], target: "trash" },
    });
    await waitFor(() => {
      expect(within(folders()).getByRole("button", { name: /^Trash, 1/ })).toBeInTheDocument();
    });
  });

  it("takes an action back when the server refuses it, and says why", async () => {
    const fake = await serverMail();
    fake.nextActions.push("refused");
    fireEvent.click(action("Delete"));
    expect(await within(reader()).findByRole("alert")).toHaveTextContent(
      "Cannot move this conversation to Trash: The mail server does not allow changes in this folder (it is read-only).",
    );
    expect(options()).toHaveLength(2);
    expect(readerTitle()).toHaveTextContent("Welcome to the Test Mailbox");

    fake.nextActions.push("unavailable");
    const flagged = action("Flag").getAttribute("aria-pressed");
    fireEvent.click(action("Flag"));
    await waitFor(() => {
      expect(within(reader()).getByRole("alert")).toHaveTextContent(
        "Cannot change this conversation: The mail server cannot be reached right now.",
      );
    });
    expect(action("Flag")).toHaveAttribute("aria-pressed", flagged ?? "false");
  });

  it("says honestly when only some messages moved", async () => {
    const fake = await serverMail();
    fake.nextActions.push("partial");
    fireEvent.click(action("Archive"));
    expect(await within(reader()).findByRole("alert")).toHaveTextContent(
      "1 of 2 messages could not be moved to Archive. The list shows them as they are now.",
    );
    // The conversation is listed again with the message that stayed.
    expect(
      await screen.findByRole("option", { name: /Welcome to the Test Mailbox/ }),
    ).toBeInTheDocument();
  });

  it("says honestly when a move was cut off", async () => {
    const fake = await serverMail();
    fake.nextActions.push("cut");
    fireEvent.click(action("Delete"));
    expect(await within(reader()).findByRole("alert")).toHaveTextContent(
      "The connection to the mail server was lost while 1 of 2 messages were being moved to Trash: they may still be here. The next sync shows where they are.",
    );
    expect(
      await screen.findByRole("option", { name: /Welcome to the Test Mailbox/ }),
    ).toBeInTheDocument();
  });

  it("a failed automatic mark-read shows no message", async () => {
    const fake = await serverMail();
    const unread = screen
      .getAllByRole("option")
      .find((o) => /Unread/.test(o.getAttribute("aria-label") ?? ""));
    if (!unread) throw new Error("no unread conversation");
    fake.nextActions.push("unavailable");
    holdTime();
    fireEvent.click(unread);
    await dwell(READ_DWELL_MS);
    vi.useRealTimers();
    await waitFor(() => {
      expect(fake.exchanges.some((e) => e.path.endsWith("/flags") && e.status === 502)).toBe(true);
    });
    await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
    expect(within(reader()).queryByRole("alert")).toBeNull();
  });

  it("closes the tag list and gives the focus back when the Tag filter hides its rows", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await fake.mail.syncAccount("a1");
    const tagId = (await fake.mail.createTag?.("Finance", "blue"))?.tagId ?? "";
    const inbox = (await fake.mail.folders("a1")).find((f) => f.role === "inbox")?.id ?? "";
    const ids = (await fake.mail.conversations(inbox, { offset: 0, limit: 50 })).items.map(
      (c) => c.id,
    );
    await fake.mail.tagMail?.(inbox, { conversationIds: ids, tagId, add: true });
    await renderApp({ source: "server", clients: fake });
    await screen.findByRole("option", { name: /Welcome to the Test Mailbox/ });

    const chip = screen
      .getAllByRole("button", { name: "Tag" })
      .find((b) => b.getAttribute("aria-haspopup") === "listbox");
    if (!chip) throw new Error("no Tag filter chip");
    fireEvent.click(chip);
    fireEvent.click(
      within(screen.getByRole("listbox", { name: "Show Only One Tag" })).getByRole("option", {
        name: "Finance",
      }),
    );
    expect(options()).toHaveLength(ids.length);
    const open = readerTitle().textContent;
    fireEvent.click(action("Tag"));
    const field = await screen.findByRole("combobox");
    // 1 takes Finance off and keeps the list open; the filter hides the row at once.
    fireEvent.keyDown(field, { key: "1" });
    await waitFor(() => {
      expect(screen.queryByRole("combobox")).toBeNull();
    });
    expect(options()).toHaveLength(ids.length - 1);
    expect(readerTitle().textContent).not.toBe(open);
    expect(document.activeElement).not.toBe(document.body);
    expect(document.activeElement).not.toBeNull();
    // Shortcuts work again: Delete moves the conversation now open to Trash.
    const row = options()[0];
    if (!row) throw new Error("no row left");
    fireEvent.click(row);
    fireEvent.keyDown(row, { key: "Delete" });
    await waitFor(() => {
      expect(fake.exchanges.some((e) => e.path.endsWith("/move"))).toBe(true);
    });
  });

  it("sends two quick changes of one tag in the order they were made", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await fake.mail.syncAccount("a1");
    await fake.mail.createTag?.("Finance", "blue");
    await renderApp({ source: "server", clients: fake });
    await screen.findByRole("option", { name: /Welcome to the Test Mailbox/ });
    fireEvent.click(action("Tag"));
    const field = await screen.findByRole("combobox");
    fireEvent.keyDown(field, { key: "1" });
    fireEvent.keyDown(field, { key: "1" });
    const tagging = () =>
      fake.exchanges.filter((e) => e.path.startsWith("/mail/folders/") && e.path.endsWith("/tags"));
    await waitFor(() => {
      expect(tagging()).toHaveLength(2);
    });
    const sent = tagging().map((e) => (e.request as { add: boolean }).add);
    expect(sent).toEqual([true, false]);
  });

  it("the actions without a route stay not available", async () => {
    await serverMail();
    for (const name of ["Open in New Window"]) {
      expect(action(name), name).toHaveAttribute("aria-disabled", "true");
      expect(action(name), name).toHaveAccessibleDescription("Not Available Yet");
    }
    // Tag has its routes now (design/mockups/tags.html).
    expect(action("Tag")).not.toHaveAttribute("aria-disabled", "true");
  });

  it("More: Create Rule From This Message saves a rule from the open message", async () => {
    const fake = await serverMail();
    fireEvent.click(action("More Actions"));
    const menu = screen.getByRole("menu", { name: "More Actions" });
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Create Rule From This Message…" }));
    const dialog = await screen.findByRole("dialog", { name: "Create Rule From This Message" });
    expect(
      await within(dialog).findByRole("checkbox", { name: /Is From sender@example.test/ }),
    ).toBeChecked();
    expect(within(dialog).getByRole("textbox", { name: "Subject Text" })).toHaveValue(
      "Welcome to the Test Mailbox",
    );
    fireEvent.change(within(dialog).getByRole("combobox", { name: "Move It To" }), {
      target: { value: "Archive" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Create Rule" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Create Rule From This Message" })).toBeNull();
    });
    expect(
      within(reader()).getByText(/was saved on .*, switched on, as your last rule/),
    ).toBeInTheDocument();
    const put = fake.exchanges.filter((e) => e.method === "PUT" && e.path.endsWith("/filters"));
    expect(put).toHaveLength(1);
    const rules = (put[0]?.request as { rules: { enabled: boolean; conditions: unknown[] }[] })
      .rules;
    expect(rules[rules.length - 1]).toMatchObject({
      enabled: true,
      conditions: [{ field: "from", op: "is", value: "sender@example.test" }],
      actions: [{ action: "move_to", folder: "Archive" }],
    });
  });

  it("the right-click menu ends with Create Rule From This Message", async () => {
    await serverMail();
    const first = options()[0];
    if (!first) throw new Error("a row");
    fireEvent.contextMenu(first, { clientX: 40, clientY: 40 });
    const menu = screen.getByRole("menu", { name: /Conversation Actions/ });
    const items = within(menu).getAllByRole("menuitem");
    expect(items[items.length - 1]).toHaveAccessibleName("Create Rule From This Message…");
    fireEvent.click(items[items.length - 1] as HTMLElement);
    expect(
      await screen.findByRole("dialog", { name: "Create Rule From This Message" }),
    ).toBeInTheDocument();
  });

  it("sample data has no Create Rule From This Message", async () => {
    await renderApp();
    expect(action("More Actions")).toHaveAttribute("aria-disabled", "true");
    const first = options()[0];
    if (!first) throw new Error("a row");
    fireEvent.contextMenu(first, { clientX: 40, clientY: 40 });
    expect(screen.queryByRole("menuitem", { name: /Create Rule/ })).toBeNull();
  });
});
