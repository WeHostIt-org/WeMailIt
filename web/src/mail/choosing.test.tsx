import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { renderApp } from "../test/renderApp.tsx";
import { MOVE_TWO_ACCOUNTS, READ_DWELL_MS } from "./MailView.tsx";

// The mail actions of design/mockups/mail-actions.html: the toolbar, choosing several
// conversations, Move To, the right-click menu, Not Junk, the results and the shortcuts.

const list = () => screen.getByRole("listbox", { name: "Conversations" });
const options = () => within(list()).getAllByRole("option");
const row = (name: RegExp) => within(list()).getByRole("option", { name });
const reader = () => screen.getByRole("article");
const readerTitle = () => within(reader()).getByRole("heading", { level: 1 });
const toolbar = () => within(reader()).getByRole("toolbar", { name: "Message Actions" });
const action = (name: string) => within(toolbar()).getByRole("button", { name });
const folders = () => screen.getByRole("navigation", { name: "Folders" });
const wait = (ms: number) => act(() => new Promise((resolve) => setTimeout(resolve, ms)));

afterEach(() => {
  vi.useRealTimers();
});

/**
 * From here on the app's timers (the moment before a conversation is marked read among
 * them) wait on a fake clock that only `dwell` moves, so a busy machine cannot eat the
 * waits' budget. `vi.useRealTimers()` hands back to the real clock afterwards.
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

async function open(name: RegExp, title: string) {
  fireEvent.click(row(name));
  await waitFor(() => {
    expect(readerTitle()).toHaveTextContent(title);
  });
}

describe("the toolbar", () => {
  it("has Junk and Move To after Archive and Delete, and one read toggle beside Flag", async () => {
    await renderApp();
    const names = within(toolbar())
      .getAllByRole("button")
      .map((b) => b.getAttribute("aria-label") ?? b.textContent);
    const at = (n: string) => names.indexOf(n);
    expect(at("Archive")).toBeLessThan(at("Delete"));
    expect(at("Delete")).toBeLessThan(at("Junk"));
    expect(at("Junk")).toBeLessThan(at("Move To"));
    const toggle = names.find((n) => n === "Mark Read" || n === "Mark Unread") ?? "";
    expect(at(toggle)).toBe(at("Flag") - 1);
    expect(action("Junk")).toHaveAttribute("title", "Junk (Ctrl+Alt+J)");
    expect(action("Junk")).toHaveAttribute("aria-keyshortcuts", "Control+Alt+J");
    expect(action("Move To")).toHaveAttribute("title", "Move To (V)");
    expect(action("Move To")).toHaveAttribute("aria-haspopup", "dialog");
    expect(action("Move To")).toHaveAttribute("aria-expanded", "false");
  });

  it("Mark Unread keeps the open conversation unread, and Mark Read reads it", async () => {
    await renderApp();
    // The moment before it is marked read passes on a fake clock (see `holdTime`).
    holdTime();
    fireEvent.click(row(/Invoice #4471/));
    await dwell(READ_DWELL_MS);
    vi.useRealTimers();
    await waitFor(() => {
      expect(readerTitle()).toHaveTextContent("Invoice #4471");
    });
    await waitFor(() => {
      expect(action("Mark Unread")).toHaveAttribute("title", "Mark Unread (Shift+U)");
    });
    fireEvent.click(action("Mark Unread"));
    await waitFor(() => {
      expect(row(/Invoice #4471/)).toHaveAccessibleName(/Unread/);
    });
    expect(action("Mark Read")).toHaveAttribute("aria-keyshortcuts", "Shift+I");
    // It stays open and unread: the read timer does not mark it again.
    holdTime();
    await dwell(READ_DWELL_MS * 1.5);
    vi.useRealTimers();
    expect(row(/Invoice #4471/)).toHaveAccessibleName(/Unread/);
    fireEvent.click(action("Mark Read"));
    await waitFor(() => {
      expect(row(/Invoice #4471/)).not.toHaveAccessibleName(/Unread/);
    });
  });
});

describe("choosing several conversations", () => {
  it("Ctrl+click chooses, the list header counts, and Clear ends the choice", async () => {
    await renderApp();
    fireEvent.click(row(/Mailcow Cutover/));
    fireEvent.click(row(/Invoice #4471/), { ctrlKey: true });
    expect(list()).toHaveAttribute("aria-multiselectable", "true");
    expect(list()).toHaveAttribute("data-checking", "true");
    const bar = screen.getByRole("toolbar", { name: "Chosen Conversations" });
    expect(within(bar).getByRole("status")).toHaveTextContent("2 Selected");
    expect(within(bar).getByRole("button", { name: "Select All 14" })).toBeInTheDocument();
    expect(row(/Mailcow Cutover/)).toHaveAttribute("aria-selected", "true");
    expect(row(/Invoice #4471/)).toHaveAttribute("aria-selected", "true");
    expect(row(/Lunch Thursday/)).toHaveAttribute("aria-selected", "false");
    // The reading pane sums them up.
    expect(readerTitle()).toHaveTextContent("2 Conversations Selected");
    expect(reader()).toHaveTextContent("The toolbar above and the right-click menu change all 2.");

    fireEvent.click(within(bar).getByRole("button", { name: "Clear" }));
    expect(screen.queryByRole("toolbar", { name: "Chosen Conversations" })).toBeNull();
    // Back to the conversation clicked last.
    await waitFor(() => {
      expect(readerTitle()).toHaveTextContent("Invoice #4471");
    });
    expect(row(/Invoice #4471/)).toHaveFocus();
  });

  it("Shift+click chooses a range; Ctrl+click on a chosen row takes it out", async () => {
    await renderApp();
    fireEvent.click(row(/Invoice #4471/));
    fireEvent.click(row(/DKIM Key Rotation/), { shiftKey: true });
    expect(screen.getByRole("toolbar", { name: "Chosen Conversations" })).toHaveTextContent(
      "4 Selected",
    );
    for (const name of [/Invoice/, /Lunch/, /Nightly Build/, /DKIM/])
      expect(row(name)).toHaveAttribute("aria-selected", "true");
    expect(row(/Mailcow Cutover/)).toHaveAttribute("aria-selected", "false");
    fireEvent.click(row(/Lunch/), { ctrlKey: true });
    expect(screen.getByRole("toolbar", { name: "Chosen Conversations" })).toHaveTextContent(
      "3 Selected",
    );
    expect(row(/Lunch/)).toHaveAttribute("aria-selected", "false");
  });

  it("X, Shift+Down, Ctrl+A and Escape work from the keyboard", async () => {
    await renderApp();
    const first = options()[0];
    if (!first) throw new Error("no rows");
    first.focus();
    fireEvent.keyDown(first, { key: "x", code: "KeyX" });
    fireEvent.keyDown(first, { key: "ArrowDown", shiftKey: true });
    const bar = () => screen.getByRole("toolbar", { name: "Chosen Conversations" });
    expect(bar()).toHaveTextContent("2 Selected");
    expect(row(/Invoice/)).toHaveFocus();
    fireEvent.keyDown(row(/Invoice/), { key: "a", code: "KeyA", ctrlKey: true });
    expect(bar()).toHaveTextContent("14 Selected");
    expect(within(bar()).getByRole("button", { name: "Unchoose All" })).toBeInTheDocument();
    expect(reader()).toHaveTextContent("And 9 More");
    fireEvent.keyDown(row(/Invoice/), { key: "Escape" });
    expect(screen.queryByRole("toolbar", { name: "Chosen Conversations" })).toBeNull();
  });

  it("Archive changes every chosen conversation and opens the next one", async () => {
    await renderApp();
    fireEvent.click(row(/Mailcow Cutover/));
    fireEvent.click(row(/Invoice #4471/), { ctrlKey: true });
    fireEvent.click(action("Archive"));
    await waitFor(() => {
      expect(options()).toHaveLength(12);
    });
    expect(screen.queryByRole("toolbar", { name: "Chosen Conversations" })).toBeNull();
    await waitFor(() => {
      expect(readerTitle()).toHaveTextContent("Lunch Thursday?");
    });
    expect(row(/Lunch/)).toHaveFocus();
    expect(within(reader()).queryByRole("alert")).toBeNull();
  });

  it("says which account has no Archive folder, and changes nothing", async () => {
    await renderApp();
    fireEvent.click(row(/Mailcow Cutover/));
    fireEvent.click(row(/Lunch Thursday/), { ctrlKey: true });
    fireEvent.click(action("Archive"));
    expect(await within(reader()).findByRole("alert")).toHaveTextContent(
      "dana@example.org has no Archive folder.",
    );
    expect(options()).toHaveLength(14);
  });

  it("E and Delete change the chosen conversations, Shift+U marks them unread", async () => {
    await renderApp();
    fireEvent.click(row(/Invoice #4471/));
    fireEvent.click(row(/Nightly Build/), { ctrlKey: true });
    fireEvent.keyDown(row(/Nightly Build/), { key: "U", code: "KeyU", shiftKey: true });
    await waitFor(() => {
      expect(row(/Invoice #4471/)).toHaveAccessibleName(/Unread/);
    });
    expect(row(/Nightly Build/)).toHaveAccessibleName(/Unread/);
    fireEvent.keyDown(row(/Nightly Build/), { key: "Delete" });
    await waitFor(() => {
      expect(options()).toHaveLength(12);
    });
    fireEvent.click(within(folders()).getAllByRole("button", { name: /^Trash/ })[0] as Element);
    expect(await screen.findByRole("option", { name: /Invoice #4471/ })).toBeInTheDocument();
    expect(screen.getByRole("option", { name: /Nightly Build/ })).toBeInTheDocument();
  });
});

describe("Move To", () => {
  it("filters the account's folders and moves to the one chosen with Enter", async () => {
    await renderApp();
    fireEvent.click(action("Move To"));
    const picker = screen.getByRole("dialog", { name: "Move To Folder" });
    expect(action("Move To")).toHaveAttribute("aria-expanded", "true");
    expect(picker).toHaveTextContent("Move 1 Conversation To");
    expect(picker).toHaveTextContent("dana.reyes@example.com");
    const filter = within(picker).getByRole("combobox", { name: "Filter Folders" });
    expect(filter).toHaveFocus();
    // The hints of the folders that are the same as another action.
    expect(within(picker).getByRole("option", { name: /Inbox/ })).toHaveTextContent(
      "Current Folder",
    );
    expect(within(picker).getByRole("option", { name: /Inbox/ })).toBeDisabled();
    expect(within(picker).getByRole("option", { name: /Junk/ })).toHaveTextContent("Same As Junk");
    expect(within(picker).getByRole("option", { name: /Trash/ })).toHaveTextContent(
      "Same As Delete",
    );

    fireEvent.change(filter, { target: { value: "proj" } });
    // Projects, and the two folders inside it (shown as "Projects / Harbor Migration").
    expect(within(picker).getAllByRole("option")).toHaveLength(3);
    expect(within(picker).getByRole("option", { name: /Harbor Migration/ })).toHaveTextContent(
      "Projects / Harbor Migration",
    );
    expect(within(picker).getByRole("option", { name: /^Projects$/ })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    fireEvent.change(filter, { target: { value: "zzz" } });
    expect(within(picker).getByRole("status")).toHaveTextContent(
      /^No folder matches “zzz”.s*Check the spelling, or clear the filter.$/,
    );
    fireEvent.change(filter, { target: { value: "proj" } });
    fireEvent.keyDown(filter, { key: "Enter" });
    await waitFor(() => {
      expect(options()).toHaveLength(13);
    });
    expect(screen.queryByRole("dialog", { name: "Move To Folder" })).toBeNull();
    fireEvent.click(within(folders()).getByRole("button", { name: /^Projects/ }));
    expect(
      await screen.findByRole("option", { name: /Mailcow Cutover Weekend/ }),
    ).toBeInTheDocument();
  });

  it("V opens it; Escape closes it and the focus goes back to the button", async () => {
    await renderApp();
    fireEvent.click(row(/Invoice #4471/));
    fireEvent.keyDown(row(/Invoice #4471/), { key: "v", code: "KeyV" });
    const filter = within(screen.getByRole("dialog", { name: "Move To Folder" })).getByRole(
      "combobox",
    );
    expect(filter).toHaveFocus();
    // Typing in the filter is not a shortcut.
    fireEvent.keyDown(filter, { key: "e", code: "KeyE" });
    expect(options()).toHaveLength(14);
    fireEvent.keyDown(filter, { key: "ArrowDown" });
    expect(filter).toHaveAttribute("aria-activedescendant");
    fireEvent.keyDown(filter, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "Move To Folder" })).toBeNull();
    expect(action("Move To")).toHaveFocus();
    expect(options()).toHaveLength(14);
  });

  it("is not available for conversations of two accounts, and says why", async () => {
    await renderApp();
    fireEvent.click(row(/Mailcow Cutover/));
    fireEvent.click(row(/Lunch Thursday/), { ctrlKey: true });
    const button = action("Move To");
    expect(button).toHaveAttribute("aria-disabled", "true");
    expect(button).toHaveAccessibleDescription(MOVE_TWO_ACCOUNTS);
    expect(MOVE_TWO_ACCOUNTS).toBe(
      "Choose conversations from one account to move them to a folder.",
    );
    fireEvent.click(button);
    expect(screen.queryByRole("dialog", { name: "Move To Folder" })).toBeNull();
  });
});

describe("the right-click menu", () => {
  it("acts on the row only, without opening it, and works by keyboard", async () => {
    await renderApp();
    expect(readerTitle()).toHaveTextContent("Mailcow Cutover Weekend");
    fireEvent.contextMenu(row(/Invoice #4471/), { clientX: 40, clientY: 40 });
    const menu = screen.getByRole("menu", { name: "Conversation Actions" });
    const items = within(menu).getAllByRole("menuitem");
    expect(items.map((i) => i.textContent)).toEqual([
      "Reply",
      "Reply All",
      "Forward",
      expect.stringMatching(/^Mark (Read|Unread)Shift\+[IU]$/),
      expect.stringMatching(/^(Flag|Remove Flag)$/),
      "ArchiveE",
      "DeleteDel",
      "JunkCtrl+Alt+J",
      "Move To…V",
    ]);
    // The sample data cannot reply: the focus starts on the first item that works.
    const enabled = items.filter((i) => !(i as HTMLButtonElement).disabled);
    expect(enabled[0]).toHaveFocus();
    expect(readerTitle()).toHaveTextContent("Mailcow Cutover Weekend");
    // Up wraps round to the last item; Escape gives the focus back to the row.
    fireEvent.keyDown(enabled[0] as Element, { key: "ArrowUp" });
    expect(items[items.length - 1]).toHaveFocus();
    fireEvent.keyDown(menu, { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
    expect(row(/Invoice #4471/)).toHaveFocus();

    // The Menu key opens it too; Archive changes that row only.
    fireEvent.keyDown(row(/Invoice #4471/), { key: "ContextMenu" });
    fireEvent.click(within(screen.getByRole("menu")).getByRole("menuitem", { name: /^Archive/ }));
    await waitFor(() => {
      expect(options()).toHaveLength(13);
    });
    expect(screen.queryByRole("option", { name: /Invoice #4471/ })).toBeNull();
    expect(readerTitle()).toHaveTextContent("Mailcow Cutover Weekend");
  });

  it("on a chosen row it changes every chosen conversation", async () => {
    await renderApp();
    fireEvent.click(row(/Invoice #4471/));
    fireEvent.click(row(/Nightly Build/), { shiftKey: true });
    fireEvent.contextMenu(row(/Lunch/));
    const menu = screen.getByRole("menu");
    expect(menu).toHaveTextContent("3 Conversations");
    expect(within(menu).getByRole("menuitem", { name: /^Reply$/ })).toBeDisabled();
    // Two accounts: Move To is greyed.
    expect(within(menu).getByRole("menuitem", { name: /^Move To/ })).toBeDisabled();
    fireEvent.click(within(menu).getByRole("menuitem", { name: /^Delete/ }));
    await waitFor(() => {
      expect(options()).toHaveLength(11);
    });
  });
});

describe("inside the Junk folder", () => {
  it("Junk becomes Not Junk, which moves back to the Inbox", async () => {
    await renderApp();
    fireEvent.click(row(/Invoice #4471/));
    fireEvent.keyDown(row(/Invoice #4471/), {
      key: "j",
      code: "KeyJ",
      ctrlKey: true,
      altKey: true,
    });
    await waitFor(() => {
      expect(options()).toHaveLength(13);
    });
    fireEvent.click(within(folders()).getAllByRole("button", { name: /^Junk/ })[0] as Element);
    await screen.findByRole("option", { name: /Invoice #4471/ });
    await open(/Invoice #4471/, "Invoice #4471");
    const notJunk = action("Not Junk");
    expect(notJunk).toHaveAttribute("title", "Not Junk: Move To Inbox (Ctrl+Alt+J)");
    expect(within(toolbar()).queryByRole("button", { name: "Junk" })).toBeNull();
    fireEvent.click(notJunk);
    await waitFor(() => {
      expect(screen.queryByRole("option", { name: /Invoice #4471/ })).toBeNull();
    });
    fireEvent.click(within(folders()).getByRole("button", { name: /^All Inboxes/ }));
    expect(await screen.findByRole("option", { name: /Invoice #4471/ })).toBeInTheDocument();
  });
});

describe("shortcuts", () => {
  it("do nothing while typing in a box", async () => {
    await renderApp();
    await open(/Invoice #4471/, "Invoice #4471");
    const search = screen.getByRole("searchbox");
    search.focus();
    for (const key of [
      { key: "U", code: "KeyU", shiftKey: true },
      { key: "v", code: "KeyV" },
      { key: "Delete" },
      { key: "j", code: "KeyJ", ctrlKey: true, altKey: true },
    ])
      fireEvent.keyDown(search, key);
    await wait(50);
    expect(options()).toHaveLength(14);
    expect(screen.queryByRole("dialog", { name: "Move To Folder" })).toBeNull();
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

describe("results from the mail server", () => {
  it("says when messages were copied but not removed", async () => {
    const fake = await serverMail();
    fake.nextActions.push("copied");
    fireEvent.click(action("Archive"));
    expect(await within(reader()).findByRole("alert")).toHaveTextContent(
      "1 of 2 messages was copied to Archive but could not be removed from INBOX, so it is in both folders now. The list shows them as they are now.",
    );
  });

  it("says when a message is still marked deleted in the folder it left", async () => {
    const fake = await serverMail();
    fake.nextActions.push("marked");
    fireEvent.click(action("Archive"));
    expect(await within(reader()).findByRole("alert")).toHaveTextContent(
      "1 of 2 messages is now in both INBOX and Archive, and the one in INBOX is still marked deleted on the mail server, so another mail program could remove it from INBOX. The copy in Archive stays. The list shows them as they are now.",
    );
  });

  it("lists each kind of outcome when there are several", async () => {
    const fake = await serverMail();
    fake.nextActions.push("mixed");
    fireEvent.click(action("Archive"));
    const alert = await within(reader()).findByRole("alert");
    expect(alert).toHaveTextContent("Not all of the 2 messages were moved to Archive:");
    expect(
      within(alert)
        .getAllByRole("listitem")
        .map((li) => li.textContent),
    ).toEqual([
      "1 is in both folders: it was copied to Archive but could not be removed from INBOX.",
      "1 is in both folders and still marked deleted in INBOX. Another mail program could remove it from INBOX; the copy in Archive stays.",
    ]);
    expect(alert).toHaveTextContent("The list shows them as they are now.");
  });

  it("moves to a folder by its id", async () => {
    const fake = await serverMail();
    fireEvent.click(action("Move To"));
    const picker = screen.getByRole("dialog", { name: "Move To Folder" });
    fireEvent.click(within(picker).getByRole("option", { name: /Sent/ }));
    await waitFor(() => {
      expect(options()).toHaveLength(1);
    });
    expect(fake.exchanges.find((e) => e.path === "/mail/folders/f1/move")).toMatchObject({
      request: { conversationIds: ["c1"], targetFolderId: "f2" },
    });
  });
});
