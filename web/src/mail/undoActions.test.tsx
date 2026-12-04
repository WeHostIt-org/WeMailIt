/**
 * Undo of the last mail change, Recent Folders and nested folders in Move To
 * (design/mockups/mail-actions-more.html, D1 to D16), with the built-in sample data.
 */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { fakeWindow, restoreWindow } from "../test/media.ts";
import { renderApp } from "../test/renderApp.tsx";
import { READ_DWELL_MS } from "./MailView.tsx";
import {
  NO_OUTCOME,
  type ActionOutcome,
  type ConversationSelection,
  type MoveDestination,
} from "./model.ts";
import { rememberFolder } from "./recentFolders.ts";
import { SampleMailSource } from "./sampleSource.ts";
import { NOTE_MS, UNDONE_MS } from "./UndoNote.tsx";

beforeAll(() => {
  // jsdom has no layout.
  Element.prototype.scrollIntoView = () => undefined;
});

afterEach(() => {
  vi.useRealTimers();
  restoreWindow();
  localStorage.clear();
});

/** The app's timers wait on a fake clock that only `dwell` moves (see actions.test.tsx). */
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

const list = () => screen.getByRole("listbox", { name: "Conversations" });
const options = () => within(list()).getAllByRole("option");
const row = (name: RegExp) => within(list()).getByRole("option", { name });
const reader = () => screen.getByRole("article");
const readerTitle = () => within(reader()).getByRole("heading", { level: 1 });
const toolbar = () => within(reader()).getByRole("toolbar", { name: "Message Actions" });
const action = (name: string) => within(toolbar()).getByRole("button", { name });
const folders = () => screen.getByRole("navigation", { name: "Folders" });
const note = () => document.querySelector<HTMLElement>(".mail-note");
const undoButton = () => screen.queryByRole("button", { name: /^Undo: / });

async function open(name: RegExp, title: string) {
  fireEvent.click(row(name));
  await waitFor(() => {
    expect(readerTitle()).toHaveTextContent(title);
  });
}

async function noteSays(text: string) {
  await waitFor(() => {
    expect(note()).toHaveTextContent(text);
  });
}

describe("Undo of a move (D1, D2, D3, D7, D8)", () => {
  it("Archive, then Undo: the row comes back, the open conversation stays", async () => {
    await renderApp();
    await open(/Mailcow Cutover/, "Mailcow Cutover Weekend");
    fireEvent.click(action("Archive"));
    await noteSays("1 Conversation Moved To Archive.");
    const note1 = note();
    await waitFor(() => {
      expect(within(note1 as HTMLElement).getByRole("status")).toHaveTextContent(
        "1 Conversation Moved To Archive.",
      );
    });
    const undo = undoButton();
    expect(undo).toHaveAccessibleName("Undo: Move 1 Conversation Back To Inbox");
    expect(undo).toHaveAttribute("aria-keyshortcuts", "Z Control+Z");
    expect(options()).toHaveLength(13);
    // The next conversation opened (as built).
    await waitFor(() => {
      expect(readerTitle()).toHaveTextContent("Invoice #4471");
    });

    fireEvent.click(undo as HTMLElement);
    await waitFor(() => {
      expect(options()).toHaveLength(14);
    });
    await noteSays("1 Conversation Moved Back To Inbox.");
    // No Undo of an Undo.
    expect(undoButton()).toBeNull();
    // The open conversation is not changed (D7); the restored row has the focus.
    expect(readerTitle()).toHaveTextContent("Invoice #4471");
    await waitFor(() => {
      expect(row(/Mailcow Cutover/)).toHaveFocus();
    });
    // It is no longer in Archive.
    fireEvent.click(within(folders()).getByRole("button", { name: /^Archive/ }));
    await waitFor(() => {
      expect(screen.queryByRole("option", { name: /Mailcow Cutover/ })).toBeNull();
    });
  });

  it("Undo of Delete moves the mail back out of Trash; nothing is deleted", async () => {
    await renderApp();
    await open(/Invoice #4471/, "Invoice #4471");
    fireEvent.click(action("Delete"));
    await noteSays("1 Conversation Moved To Trash.");
    expect(note()?.textContent ?? "").not.toMatch(/deleted/i);
    fireEvent.click(undoButton() as HTMLElement);
    await noteSays("1 Conversation Moved Back To Inbox.");
    expect(
      await within(list()).findByRole("option", { name: /Invoice #4471/ }),
    ).toBeInTheDocument();
    const trash = within(folders()).getAllByRole("button", { name: /^Trash/ })[0];
    fireEvent.click(trash as HTMLElement);
    await waitFor(() => {
      expect(screen.queryByRole("option", { name: /Invoice #4471/ })).toBeNull();
    });
  });

  it("Junk says the spam filter is told, and Undo takes it out of Junk", async () => {
    await renderApp();
    await open(/Invoice #4471/, "Invoice #4471");
    fireEvent.click(action("Junk"));
    await noteSays("1 Conversation Moved To Junk.");
    expect(note()).toHaveTextContent("The mail server’s spam filter is told they are junk");
    fireEvent.click(undoButton() as HTMLElement);
    await noteSays("1 Conversation Moved Back To Inbox.");
    expect(
      await within(list()).findByRole("option", { name: /Invoice #4471/ }),
    ).toBeInTheDocument();
  });

  it("several chosen: Undo brings them back chosen again", async () => {
    await renderApp();
    fireEvent.click(row(/Mailcow Cutover/));
    fireEvent.click(row(/Invoice #4471/), { ctrlKey: true });
    fireEvent.click(row(/Nightly Build/), { ctrlKey: true });
    fireEvent.click(action("Archive"));
    await noteSays("3 Conversations Moved To Archive.");
    expect(undoButton()).toHaveAccessibleName("Undo: Move 3 Conversations Back To Inbox");
    expect(screen.queryByRole("toolbar", { name: "Chosen Conversations" })).toBeNull();
    fireEvent.click(undoButton() as HTMLElement);
    await noteSays("3 Conversations Moved Back To Inbox.");
    await waitFor(() => {
      const bar = screen.getByRole("toolbar", { name: "Chosen Conversations" });
      expect(within(bar).getByRole("status")).toHaveTextContent("3 Selected");
    });
    expect(options()).toHaveLength(14);
  });

  it("a server that does not say where mail went: no Undo, and where it is (D3)", async () => {
    class NoIds extends SampleMailSource {
      override async moveConversations(
        selection: ConversationSelection,
        destination: MoveDestination,
      ): Promise<ActionOutcome> {
        const done = await super.moveConversations(selection, destination);
        return { ...NO_OUTCOME, done: done.done };
      }
    }
    await renderApp({ source: new NoIds() });
    await open(/Invoice #4471/, "Invoice #4471");
    fireEvent.click(action("Archive"));
    await noteSays("1 Conversation Moved To Archive.");
    expect(note()).toHaveTextContent(
      "Undo is not possible: the mail server did not say where they went. Open Archive to move them back.",
    );
    expect(undoButton()).toBeNull();
    fireEvent.click(within(note() as HTMLElement).getByRole("button", { name: "Open Archive" }));
    expect(await screen.findByRole("option", { name: /Invoice #4471/ })).toBeInTheDocument();
  });

  it("an Undo the server refuses says why and where the mail is", async () => {
    class RefusesUndo extends SampleMailSource {
      moves = 0;
      override moveConversations(
        selection: ConversationSelection,
        destination: MoveDestination,
      ): Promise<ActionOutcome> {
        this.moves += 1;
        if (this.moves > 1)
          return Promise.reject(new Error("The mail server cannot be reached right now."));
        return super.moveConversations(selection, destination);
      }
    }
    await renderApp({ source: new RefusesUndo() });
    await open(/Invoice #4471/, "Invoice #4471");
    fireEvent.click(action("Archive"));
    await noteSays("1 Conversation Moved To Archive.");
    fireEvent.click(undoButton() as HTMLElement);
    await noteSays(
      "Cannot move this conversation back to Inbox: The mail server cannot be reached right now.",
    );
    expect(note()).toHaveTextContent("They are in Archive.");
    expect(undoButton()).toBeNull();
    expect(
      within(note() as HTMLElement).getByRole("button", { name: "Open Archive" }),
    ).toBeVisible();
  });
});

describe("Undo of read and flag changes (D1, D5)", () => {
  it("Mark Unread, then Undo: read again, and the note says so", async () => {
    await renderApp();
    holdTime();
    fireEvent.click(row(/Invoice #4471/));
    await dwell(READ_DWELL_MS);
    vi.useRealTimers();
    await waitFor(() => {
      expect(row(/Invoice #4471/)).not.toHaveAccessibleName(/Unread/);
    });
    fireEvent.click(action("Mark Unread"));
    await noteSays("1 Conversation Marked Unread.");
    expect(undoButton()).toHaveAccessibleName("Undo: Put 1 Conversation Back As They Were");
    expect(row(/Invoice #4471/)).toHaveAccessibleName(/Unread/);
    fireEvent.click(undoButton() as HTMLElement);
    await noteSays("1 Conversation Put Back As They Were.");
    await waitFor(() => {
      expect(row(/Invoice #4471/)).not.toHaveAccessibleName(/Unread/);
    });
  });

  it("Flag, then Undo with Z: the flag goes again", async () => {
    await renderApp();
    await open(/Invoice #4471/, "Invoice #4471");
    const wasFlagged = action("Flag").getAttribute("aria-pressed") === "true";
    fireEvent.click(action("Flag"));
    await noteSays(wasFlagged ? "Flag Removed." : "1 Conversation Flagged.");
    fireEvent.keyDown(document.body, { key: "z", code: "KeyZ" });
    await noteSays("1 Conversation Put Back As They Were.");
    await waitFor(() => {
      expect(action("Flag")).toHaveAttribute("aria-pressed", String(wasFlagged));
    });
  });

  it("the automatic mark-read gets no note (it is not a change made by hand)", async () => {
    await renderApp();
    holdTime();
    fireEvent.click(row(/Invoice #4471/));
    await dwell(READ_DWELL_MS * 2);
    vi.useRealTimers();
    expect(note()).toBeNull();
  });
});

describe("Z and Ctrl+Z (D6)", () => {
  it("undo only while the note shows, and never while typing", async () => {
    await renderApp();
    // Nothing to undo: Z does nothing.
    fireEvent.keyDown(document.body, { key: "z", code: "KeyZ" });
    expect(options()).toHaveLength(14);
    await open(/Invoice #4471/, "Invoice #4471");
    fireEvent.click(action("Archive"));
    await noteSays("1 Conversation Moved To Archive.");
    // In a field, Ctrl+Z keeps undoing typing.
    const search = screen.getByRole("searchbox", { name: "Search All Mail" });
    fireEvent.keyDown(search, { key: "z", code: "KeyZ", ctrlKey: true });
    fireEvent.keyDown(search, { key: "z", code: "KeyZ" });
    expect(options()).toHaveLength(13);
    // Ctrl+Z from anywhere else undoes.
    fireEvent.keyDown(document.body, { key: "z", code: "KeyZ", ctrlKey: true });
    await noteSays("1 Conversation Moved Back To Inbox.");
    await waitFor(() => {
      expect(options()).toHaveLength(14);
    });
    // And once more does nothing: no Undo of an Undo.
    fireEvent.keyDown(document.body, { key: "z", code: "KeyZ" });
    expect(options()).toHaveLength(14);
  });

  it("the note goes after 10 seconds, is kept under the pointer, and then Z does nothing", async () => {
    await renderApp();
    await open(/Invoice #4471/, "Invoice #4471");
    holdTime();
    fireEvent.click(action("Archive"));
    await dwell(0);
    expect(note()).toHaveTextContent("1 Conversation Moved To Archive.");
    // Kept while the pointer is on it.
    fireEvent.pointerEnter(note() as HTMLElement, { pointerType: "mouse" });
    await dwell(NOTE_MS + 1000);
    expect(note()).toHaveTextContent("1 Conversation Moved To Archive.");
    fireEvent.pointerLeave(note() as HTMLElement);
    await dwell(NOTE_MS - 100);
    expect(note()).not.toBeNull();
    await dwell(200);
    expect(note()).toBeNull();
    vi.useRealTimers();
    fireEvent.keyDown(document.body, { key: "z", code: "KeyZ" });
    await act(() => new Promise((resolve) => setTimeout(resolve, 30)));
    expect(options()).toHaveLength(13);
  });

  it("after Undo the note stays 4 seconds", async () => {
    await renderApp();
    await open(/Invoice #4471/, "Invoice #4471");
    holdTime();
    fireEvent.click(action("Archive"));
    await dwell(0);
    fireEvent.click(undoButton() as HTMLElement);
    await dwell(0);
    expect(note()).toHaveTextContent("1 Conversation Moved Back To Inbox.");
    await dwell(UNDONE_MS + 100);
    expect(note()).toBeNull();
  });
});

describe("partly done (D15, D16)", () => {
  /** Moves all but one message of each request: that one is copied and stays too. */
  class PartlyMoves extends SampleMailSource {
    undoFails = false;
    calls = 0;
    override async moveConversations(
      selection: ConversationSelection,
      destination: MoveDestination,
    ): Promise<ActionOutcome> {
      this.calls += 1;
      if (this.calls > 1 && this.undoFails) {
        const back = await super.moveConversations(selection, destination);
        const [first, ...rest] = back.results ?? [];
        return {
          ...NO_OUTCOME,
          done: rest.length,
          failed: first ? 1 : 0,
          results: [...(first ? [{ ...first, done: false }] : []), ...rest],
        };
      }
      const out = await super.moveConversations(selection, destination);
      if (this.calls > 1) return out;
      const [first, ...rest] = out.results ?? [];
      return {
        ...NO_OUTCOME,
        done: rest.length,
        copiedNotRemoved: first ? 1 : 0,
        results: [...(first ? [{ messageId: first.messageId, done: false }] : []), ...rest],
      };
    }
  }

  it("Undo sits in the red strip, moves back what moved, and says what stayed", async () => {
    const source = new PartlyMoves();
    source.undoFails = true;
    await renderApp({ source });
    fireEvent.click(row(/Mailcow Cutover/));
    fireEvent.click(row(/Invoice #4471/), { ctrlKey: true });
    fireEvent.click(row(/Nightly Build/), { ctrlKey: true });
    fireEvent.click(action("Archive"));
    const strip = await within(reader()).findByRole("alert");
    // No second note: one message, in the strip.
    await waitFor(() => {
      expect(note()).toBeNull();
    });
    const stripUndo = within(strip).getByRole("button", { name: /^Undo The \d+ That Moved/ });
    expect(stripUndo).toHaveAccessibleName(/: Move Them Back To Inbox$/);
    expect(stripUndo).toHaveAttribute("aria-keyshortcuts", "Z Control+Z");
    fireEvent.click(stripUndo);
    const after = await within(reader()).findByRole("alert");
    await waitFor(() => {
      expect(after).toHaveTextContent(/^1 of \d+ messages? could not be moved back to Inbox\./);
    });
    expect(after).toHaveTextContent(
      "They are still in Archive. The list shows them as they are now.",
    );
    // Nothing more is offered.
    expect(within(after).queryByRole("button", { name: /^Undo/ })).toBeNull();
  });
});

describe("Move To: Recent Folders and nesting (D9 to D12)", () => {
  it("shows Recent Folders first, remembers Move To choices, and the full path", async () => {
    rememberFolder("work", "work-receipts");
    await renderApp();
    await open(/Invoice #4471/, "Invoice #4471");
    fireEvent.click(action("Move To"));
    const picker = await screen.findByRole("dialog", { name: "Move To Folder" });
    const recent = within(picker).getByRole("group", { name: "Recent Folders" });
    expect(
      within(recent)
        .getAllByRole("option")
        .map((o) => o.getAttribute("aria-label")),
    ).toEqual(["Receipts"]);
    const all = within(picker).getByRole("group", { name: "All Folders" });
    const harbor = within(all).getByRole("option", { name: "Harbor Migration, in Projects" });
    expect(harbor).toHaveClass("lvl");
    expect(harbor.style.getPropertyValue("--depth")).toBe("1");
    expect(within(all).getByRole("option", { name: "Inbox, current folder" })).toBeDisabled();
    expect(within(all).getByRole("option", { name: "Junk, same as junk" })).toBeInTheDocument();
    // The first offered folder is the recent one: Enter moves there.
    const filter = within(picker).getByRole("combobox", { name: "Filter Folders" });
    expect(filter.getAttribute("aria-activedescendant")).toMatch(/r-work-receipts$/);

    // Filtering matches any part of the path and shows it.
    fireEvent.change(filter, { target: { value: "projects" } });
    expect(within(picker).queryByRole("group", { name: "Recent Folders" })).toBeNull();
    const shownNames = within(picker)
      .getAllByRole("option")
      .map((o) => o.textContent);
    expect(shownNames).toContain("Projects / Harbor Migration");
    expect(shownNames).toContain("Projects / Vendor Contracts");
    fireEvent.click(within(picker).getByRole("option", { name: "Vendor Contracts, in Projects" }));
    await noteSays("1 Conversation Moved To Projects / Vendor Contracts.");

    // It is now the newest recent folder.
    await open(/Nightly Build/, "Nightly Build");
    fireEvent.click(action("Move To"));
    const again = await screen.findByRole("dialog", { name: "Move To Folder" });
    expect(
      within(within(again).getByRole("group", { name: "Recent Folders" }))
        .getAllByRole("option")
        .map((o) => o.getAttribute("aria-label")),
    ).toEqual(["Vendor Contracts, in Projects", "Receipts"]);
  });

  it("the folder pane shows nested folders indented, with their level", async () => {
    await renderApp();
    const harbor = within(folders()).getByRole("button", { name: /^Harbor Migration/ });
    expect(harbor).toHaveClass("lvl");
    expect(harbor).toHaveAccessibleName(/, level 2$/);
    expect(within(folders()).getByRole("button", { name: /^Projects/ })).not.toHaveClass("lvl");
  });
});

describe("after the review", () => {
  it("Undo by keyboard: the focus goes to the restored row and the next note still goes (M2)", async () => {
    await renderApp();
    await open(/Invoice #4471/, "Invoice #4471");
    holdTime();
    fireEvent.click(action("Archive"));
    await dwell(0);
    const undo = undoButton() as HTMLElement;
    // Tab to it (the note is kept while a button of it has the focus), then Enter.
    undo.focus();
    fireEvent.click(undo);
    // While under way, the focus stays in the note, not on the page.
    expect(note()).toContainElement(document.activeElement as HTMLElement);
    await dwell(0);
    expect(note()).toHaveTextContent("1 Conversation Moved Back To Inbox.");
    expect(row(/Invoice #4471/)).toHaveFocus();
    await dwell(UNDONE_MS + 100);
    expect(note()).toBeNull();
  });

  it("the choice after Undo is not made later in another folder (M3)", async () => {
    await renderApp();
    holdTime();
    fireEvent.click(row(/Mailcow Cutover/));
    fireEvent.click(row(/Invoice #4471/), { ctrlKey: true });
    fireEvent.click(row(/Nightly Build/), { ctrlKey: true });
    fireEvent.click(action("Archive"));
    await dwell(0);
    // Open Archive (the note stays), then Z.
    fireEvent.click(within(folders()).getByRole("button", { name: /^Archive/ }));
    await dwell(0);
    expect(row(/Invoice #4471/)).toBeInTheDocument();
    fireEvent.keyDown(document.body, { key: "z", code: "KeyZ" });
    await dwell(0);
    expect(note()).toHaveTextContent("3 Conversations Moved Back To Inbox.");
    const inboxButton = within(folders()).getAllByRole("button", { name: /^Inbox/ })[0];
    inboxButton?.focus();
    fireEvent.click(inboxButton as HTMLElement);
    await dwell(0);
    expect(row(/Invoice #4471/)).toBeInTheDocument();
    // Nothing chosen by surprise, and the focus was not taken.
    expect(screen.queryByRole("toolbar", { name: "Chosen Conversations" })).toBeNull();
    expect(row(/Invoice #4471/)).not.toHaveFocus();
    expect(row(/Mailcow Cutover/)).not.toHaveFocus();
  });

  it("Undo of Mark Read on the open conversation keeps it unread (M4)", async () => {
    await renderApp();
    holdTime();
    fireEvent.click(row(/Invoice #4471/));
    await dwell(0);
    expect(row(/Invoice #4471/)).toHaveAccessibleName(/Unread/);
    // Within the moment before it is marked read by itself: Mark Read, then Undo.
    fireEvent.click(action("Mark Read"));
    await dwell(0);
    expect(row(/Invoice #4471/)).not.toHaveAccessibleName(/Unread/);
    fireEvent.keyDown(document.body, { key: "z", code: "KeyZ" });
    await dwell(0);
    expect(note()).toHaveTextContent("1 Conversation Put Back As They Were.");
    expect(row(/Invoice #4471/)).toHaveAccessibleName(/Unread/);
    // Not read again by itself, as after Mark Unread.
    await dwell(READ_DWELL_MS * 3);
    expect(row(/Invoice #4471/)).toHaveAccessibleName(/Unread/);
  });

  it("Undo moves back from the folder the answer names, even one the window does not list (M5)", async () => {
    /** The window's list has the Archive folder under an id the source no longer uses. */
    class StaleArchive extends SampleMailSource {
      undoFrom: string[] = [];
      override async getOverview() {
        const o = await super.getOverview();
        return {
          ...o,
          folders: o.folders.map((f) =>
            f.id === "work-archive" ? { ...f, id: "stale-archive" } : f,
          ),
        };
      }
      override moveConversations(selection: ConversationSelection, destination: MoveDestination) {
        if (typeof destination !== "string") this.undoFrom.push(selection.folderId);
        return super.moveConversations(selection, destination);
      }
    }
    const source = new StaleArchive();
    await renderApp({ source });
    await open(/Invoice #4471/, "Invoice #4471");
    fireEvent.click(action("Archive"));
    await noteSays("1 Conversation Moved To Archive.");
    fireEvent.click(undoButton() as HTMLElement);
    await noteSays("1 Conversation Moved Back To Inbox.");
    expect(source.undoFrom).toEqual(["work-archive"]);
    expect(
      await within(list()).findByRole("option", { name: /Invoice #4471/ }),
    ).toBeInTheDocument();
  });

  it("a change answered after a newer one offers no Undo for itself", async () => {
    class SlowMove extends SampleMailSource {
      release: (() => void) | null = null;
      override async moveConversations(
        selection: ConversationSelection,
        destination: MoveDestination,
      ): Promise<ActionOutcome> {
        await new Promise<void>((resolve) => {
          this.release = resolve;
        });
        return super.moveConversations(selection, destination);
      }
    }
    const source = new SlowMove();
    await renderApp({ source });
    await open(/Invoice #4471/, "Invoice #4471");
    fireEvent.click(action("Archive"));
    await noteSays("Moving 1 Conversation To Archive…");
    // A second change before the first is answered.
    await open(/Nightly Build/, "Nightly Build");
    const wasFlagged = action("Flag").getAttribute("aria-pressed") === "true";
    fireEvent.click(action("Flag"));
    await noteSays(wasFlagged ? "Flag Removed." : "1 Conversation Flagged.");
    act(() => {
      source.release?.();
    });
    await waitFor(() => {
      expect(screen.queryByRole("option", { name: /Invoice #4471/ })).toBeNull();
    });
    // The note and its Undo are still the flag's.
    expect(note()).toHaveTextContent(wasFlagged ? "Flag Removed." : "1 Conversation Flagged.");
    expect(undoButton()).toHaveAccessibleName("Undo: Put 1 Conversation Back As They Were");
  });

  it("the note is read out from a live region that is there before its words (L4)", async () => {
    await renderApp();
    await open(/Invoice #4471/, "Invoice #4471");
    holdTime();
    fireEvent.click(action("Archive"));
    // Under way: the region is there, empty.
    const region = within(note() as HTMLElement).getByRole("status");
    expect(region.textContent).toBe("");
    await dwell(0);
    expect(within(note() as HTMLElement).getByRole("status")).toBe(region);
    expect(region).toHaveTextContent("1 Conversation Moved To Archive.");
  });

  it("Recent Folders of an account that is no longer there are forgotten (L6)", async () => {
    rememberFolder("gone", "gone-folder");
    rememberFolder("work", "work-receipts");
    await renderApp();
    await waitFor(() => {
      expect(localStorage.getItem("wemailit.mail.recentFolders")).toBe(
        JSON.stringify({ work: ["work-receipts"] }),
      );
    });
  });
});

describe("Undo with server mail", () => {
  it("Delete, then Undo: the conversation comes back out of Trash", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await fake.mail.syncAccount("a1");
    await renderApp({ source: "server", clients: fake });
    await screen.findByRole("option", { name: /Welcome to the Test Mailbox/ });
    const rows = options().length;
    fireEvent.click(action("Delete"));
    await noteSays("1 Conversation Moved To Trash.");
    expect(options()).toHaveLength(rows - 1);
    fireEvent.click(undoButton() as HTMLElement);
    // The folder's name as the server and the folder pane have it.
    await noteSays("1 Conversation Moved Back To INBOX.");
    expect(
      await screen.findByRole("option", { name: /Welcome to the Test Mailbox/ }),
    ).toBeInTheDocument();
    const back = fake.exchanges.filter((e) => e.path.endsWith("/move"));
    expect(back).toHaveLength(2);
    expect(back[1]).toMatchObject({ method: "POST", status: 200 });
    expect(back[1]?.path).not.toBe(back[0]?.path);
  });
});

describe("on a phone (D13, D14)", () => {
  it("the note is across the bottom with New Message above it, and Undo works", async () => {
    fakeWindow({ width: 390, coarse: true });
    await renderApp();
    fireEvent.click(row(/Invoice #4471/));
    await screen.findByRole("article");
    fireEvent.click(within(reader()).getByRole("button", { name: "Archive" }));
    await noteSays("1 Conversation Moved To Archive.");
    const dock = document.querySelector(".phone-dock");
    expect(dock).not.toBeNull();
    expect(dock?.querySelector(".fab")).not.toBeNull();
    expect(dock?.querySelector(".mail-note.phone")).not.toBeNull();
    // New Message comes before the note: above it.
    const children = [...(dock?.children ?? [])];
    expect(children.indexOf(dock?.querySelector(".fab") as Element)).toBeLessThan(
      children.indexOf(note() as Element),
    );
    fireEvent.click(undoButton() as HTMLElement);
    await noteSays("1 Conversation Moved Back To Inbox.");
    expect(
      await within(list()).findByRole("option", { name: /Invoice #4471/ }),
    ).toBeInTheDocument();
  });

  it("the Move To sheet has Recent Folders too", async () => {
    rememberFolder("work", "work-harbor");
    fakeWindow({ width: 390, coarse: true });
    await renderApp();
    fireEvent.click(row(/Invoice #4471/));
    await screen.findByRole("article");
    fireEvent.click(within(reader()).getByRole("button", { name: "More" }));
    fireEvent.click(await screen.findByRole("button", { name: /^Move To/ }));
    const sheet = await screen.findByRole("dialog", { name: /^Move 1 Conversation/ });
    expect(within(sheet).getByRole("heading", { name: "Recent Folders" })).toBeInTheDocument();
    const recent = within(sheet).getByRole("list", { name: "Recent Folders" });
    expect(
      within(recent).getByRole("button", { name: "Harbor Migration, in Projects" }),
    ).toHaveTextContent("Projects / Harbor Migration");
  });
});
