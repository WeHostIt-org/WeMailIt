import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { renderApp } from "../test/renderApp.tsx";
import {
  NO_OUTCOME,
  type ActionOutcome,
  type Conversation,
  type ConversationQuery,
  type ConversationSelection,
  type MoveDestination,
} from "./model.ts";
import { SampleMailSource } from "./sampleSource.ts";
import type { MailSource } from "./source.ts";

// Actions while others are under way, and what the window does when the list changes
// under the choice, the right-click menu or the Move To picker.

const list = () => screen.getByRole("listbox", { name: "Conversations" });
const options = () => within(list()).getAllByRole("option");
const row = (name: RegExp) => within(list()).getByRole("option", { name });
const listed = (name: RegExp) => within(list()).queryByRole("option", { name });
const reader = () => screen.getByRole("article");
const readerTitle = () => within(reader()).getByRole("heading", { level: 1 });
const toolbar = () => within(reader()).getByRole("toolbar", { name: "Message Actions" });
const action = (name: string) => within(toolbar()).getByRole("button", { name });
const folders = () => screen.getByRole("navigation", { name: "Folders" });
const chosenBar = () => screen.queryByRole("toolbar", { name: "Chosen Conversations" });
const wait = (ms: number) => act(() => new Promise((resolve) => setTimeout(resolve, ms)));

async function open(name: RegExp, title: string) {
  fireEvent.click(row(name));
  await waitFor(() => {
    expect(readerTitle()).toHaveTextContent(title);
  });
}

interface Held {
  /** The folder the request is for. */
  folderId: string;
  /** Does the change and answers with its outcome. */
  release: () => void;
  /** Answers with this outcome without changing anything. */
  answer: (outcome: Partial<ActionOutcome>) => void;
  refuse: (reason: string) => void;
}

/** Sample data whose moves and flag changes wait until the test answers them. */
class HeldSource extends SampleMailSource {
  holding = true;
  readonly held: Held[] = [];
  lists = 0;
  moves = 0;

  override listConversations(query: ConversationQuery): Promise<Conversation[]> {
    this.lists += 1;
    return super.listConversations(query);
  }

  private hold(
    selection: ConversationSelection,
    run: () => Promise<ActionOutcome>,
  ): Promise<ActionOutcome> {
    if (!this.holding) return run();
    return new Promise((resolve, reject) => {
      this.held.push({
        folderId: selection.folderId,
        release: () => {
          run().then(resolve, reject);
        },
        answer: (o) => {
          resolve({ ...NO_OUTCOME, ...o });
        },
        refuse: (reason) => {
          reject(new Error(reason));
        },
      });
    });
  }

  override moveConversations(
    selection: ConversationSelection,
    destination: MoveDestination,
  ): Promise<ActionOutcome> {
    this.moves += 1;
    return this.hold(selection, () => super.moveConversations(selection, destination));
  }

  override setFlags(
    selection: ConversationSelection,
    change: { seen?: boolean; flagged?: boolean },
  ): Promise<ActionOutcome> {
    return this.hold(selection, () => super.setFlags(selection, change));
  }
}

function heldAt(source: HeldSource, i: number): Held {
  const held = source.held[i];
  if (!held) throw new Error(`no request ${String(i)} under way`);
  return held;
}

const toggleSort = () => {
  fireEvent.click(screen.getByRole("button", { name: /^Sort: / }));
};

describe("changes under way", () => {
  it("a move under way stays out of the list when the list is loaded again", async () => {
    const source = new HeldSource();
    await renderApp({ source });
    await open(/Invoice #4471/, "Invoice #4471");
    fireEvent.click(action("Archive"));
    await waitFor(() => {
      expect(options()).toHaveLength(13);
    });
    // The list is loaded again while the move is under way: the source still has it.
    toggleSort();
    await wait(20);
    expect(screen.getByRole("button", { name: "Sort: Oldest First" })).toBeInTheDocument();
    expect(listed(/Invoice #4471/)).toBeNull();
    expect(options()).toHaveLength(13);
    act(() => {
      heldAt(source, 0).release();
    });
    await wait(20);
    expect(listed(/Invoice #4471/)).toBeNull();
    // Loaded after the move: the source has it in Archive now.
    toggleSort();
    await wait(20);
    expect(listed(/Invoice #4471/)).toBeNull();
    expect(options()).toHaveLength(13);
  });

  it("a refused move puts its row back without undoing another change under way", async () => {
    const source = new HeldSource();
    await renderApp({ source });
    await open(/Invoice #4471/, "Invoice #4471");
    fireEvent.click(action("Archive"));
    await waitFor(() => {
      expect(readerTitle()).toHaveTextContent("Lunch Thursday?");
    });
    const flagged = /Lunch Thursday.*Flagged/;
    const wasFlagged = row(/Lunch Thursday/)
      .getAttribute("aria-label")
      ?.includes("Flagged");
    fireEvent.click(action(wasFlagged ? "Remove Flag" : "Flag"));
    const expectLunch = () => {
      if (wasFlagged) expect(row(/Lunch Thursday/)).not.toHaveAccessibleName(flagged);
      else expect(row(/Lunch Thursday/)).toHaveAccessibleName(flagged);
    };
    expectLunch();
    toggleSort();
    await wait(20);
    expectLunch();
    act(() => {
      heldAt(source, 0).refuse("The folder is read-only.");
    });
    await waitFor(() => {
      expect(listed(/Invoice #4471/)).not.toBeNull();
    });
    // The flag change is still under way, and still shown.
    expectLunch();
    act(() => {
      heldAt(source, 1).release();
    });
    await wait(20);
    expectLunch();
  });

  it("loads the list again once, when the last change that wants it has settled", async () => {
    const source = new HeldSource();
    await renderApp({ source });
    await open(/Invoice #4471/, "Invoice #4471");
    fireEvent.click(action("Archive"));
    await waitFor(() => {
      expect(readerTitle()).toHaveTextContent("Lunch Thursday?");
    });
    fireEvent.click(action("Delete"));
    await waitFor(() => {
      expect(options()).toHaveLength(12);
    });
    const before = source.lists;
    act(() => {
      heldAt(source, 0).answer({ done: 1, failed: 1 });
    });
    await wait(20);
    expect(source.lists).toBe(before);
    act(() => {
      heldAt(source, 1).answer({ done: 1, copiedNotRemoved: 1 });
    });
    await wait(20);
    expect(source.lists).toBe(before + 1);
  });
});

describe("a move refused as a whole", () => {
  it("brings the choice back while the window still shows what the move left", async () => {
    const source = new HeldSource();
    await renderApp({ source });
    await open(/Invoice #4471/, "Invoice #4471");
    fireEvent.click(action("Archive"));
    await waitFor(() => {
      expect(readerTitle()).toHaveTextContent("Lunch Thursday?");
    });
    act(() => {
      heldAt(source, 0).refuse("The folder is read-only.");
    });
    await waitFor(() => {
      expect(readerTitle()).toHaveTextContent("Invoice #4471");
    });
    expect(row(/Invoice #4471/)).toHaveAttribute("aria-selected", "true");
  });

  it("only puts the rows back once the person opened another conversation", async () => {
    const source = new HeldSource();
    await renderApp({ source });
    await open(/Invoice #4471/, "Invoice #4471");
    fireEvent.click(action("Archive"));
    await waitFor(() => {
      expect(readerTitle()).toHaveTextContent("Lunch Thursday?");
    });
    await open(/Nightly Build/, "Nightly Build");
    act(() => {
      heldAt(source, 0).refuse("The folder is read-only.");
    });
    await waitFor(() => {
      expect(listed(/Invoice #4471/)).not.toBeNull();
    });
    expect(within(reader()).getByRole("alert")).toHaveTextContent(
      "Cannot move this conversation to Archive: The folder is read-only.",
    );
    expect(readerTitle()).toHaveTextContent("Nightly Build");
    expect(row(/Invoice #4471/)).toHaveAttribute("aria-selected", "false");
    expect(row(/Nightly Build/)).toHaveAttribute("aria-selected", "true");
  });

  it("only puts the rows back once the person chose another folder", async () => {
    const source = new HeldSource();
    await renderApp({ source });
    fireEvent.click(row(/Invoice #4471/));
    fireEvent.click(row(/Nightly Build/), { ctrlKey: true });
    fireEvent.click(action("Archive"));
    await waitFor(() => {
      expect(options()).toHaveLength(12);
    });
    fireEvent.click(within(folders()).getAllByRole("button", { name: /^Trash/ })[0] as Element);
    await waitFor(() => {
      expect(document.getElementById("list-title")).toHaveTextContent("Trash");
    });
    act(() => {
      heldAt(source, 0).refuse("The folder is read-only.");
    });
    await wait(20);
    expect(chosenBar()).toBeNull();
    // Back in All Inboxes the rows are there again, but not chosen: the next action
    // must not change them without the person choosing them again.
    fireEvent.click(within(folders()).getByRole("button", { name: /^All Inboxes/ }));
    await waitFor(() => {
      expect(options()).toHaveLength(14);
    });
    expect(chosenBar()).toBeNull();
    expect(row(/Nightly Build/)).toHaveAttribute("aria-selected", "false");
  });
});

describe("the choice and a new list", () => {
  it("ends when a search changes the list, so a hidden choice never comes back", async () => {
    await renderApp();
    fireEvent.click(row(/Mailcow Cutover/));
    fireEvent.click(row(/Invoice #4471/), { ctrlKey: true });
    expect(chosenBar()).toHaveTextContent("2 Selected");
    const box = screen.getByRole("searchbox", { name: "Search All Mail" });
    fireEvent.change(box, { target: { value: "invoice" } });
    fireEvent.keyDown(box, { key: "Enter" });
    await waitFor(() => {
      expect(document.getElementById("list-title")).toHaveTextContent("Results For");
    });
    expect(chosenBar()).toBeNull();
    fireEvent.keyDown(box, { key: "Escape" });
    await waitFor(() => {
      expect(options()).toHaveLength(14);
    });
    expect(chosenBar()).toBeNull();
    expect(row(/Invoice #4471/)).toHaveAttribute("aria-selected", "false");
  });
});

describe("results over several folders", () => {
  it("names only the folder copies stayed in, not one that only failed", async () => {
    const source = new HeldSource();
    source.holding = false;
    await renderApp({ source });
    // Invoice #4471 in the Inbox and Nightly Build in Projects, both flagged.
    for (const [name, title] of [
      [/Invoice #4471/, "Invoice #4471"],
      [/Nightly Build/, "Nightly Build"],
    ] as const) {
      await open(name, title);
      if (!row(name).getAttribute("aria-label")?.includes("Flagged")) {
        fireEvent.click(action("Flag"));
        await waitFor(() => {
          expect(row(name)).toHaveAccessibleName(/Flagged/);
        });
      }
    }
    fireEvent.click(action("Move To"));
    fireEvent.click(
      within(screen.getByRole("dialog", { name: "Move To Folder" })).getByRole("option", {
        name: /^Projects$/,
      }),
    );
    await waitFor(() => {
      expect(listed(/Nightly Build/)).toBeNull();
    });
    fireEvent.click(within(folders()).getByRole("button", { name: /^Flagged/ }));
    await screen.findByRole("option", { name: /Nightly Build/ });
    fireEvent.click(row(/Invoice #4471/));
    fireEvent.click(row(/Nightly Build/), { ctrlKey: true });
    source.holding = true;
    fireEvent.click(action("Archive"));
    await waitFor(() => {
      expect(source.held.length).toBeGreaterThanOrEqual(2);
    });
    act(() => {
      for (const held of source.held)
        if (held.folderId === "work-inbox") held.answer({ failed: 1 });
        else if (held.folderId === "work-projects") held.answer({ copiedNotRemoved: 1 });
    });
    const alert = await within(reader()).findByRole("alert");
    expect(alert).toHaveTextContent("Not all of the 2 messages were moved to Archive:");
    expect(
      within(alert)
        .getAllByRole("listitem")
        .map((li) => li.textContent),
    ).toEqual([
      "1 is in both folders: it was copied to Archive but could not be removed from Projects.",
      "1 could not be moved.",
    ]);
  });
});

describe("a move into the folder it is already in", () => {
  it("is refused before any request: Archive inside Archive", async () => {
    const source = new HeldSource();
    source.holding = false;
    await renderApp({ source });
    fireEvent.click(action("Archive"));
    await waitFor(() => {
      expect(options()).toHaveLength(13);
    });
    fireEvent.click(within(folders()).getByRole("button", { name: /^Archive/ }));
    await screen.findByRole("option", { name: /Mailcow Cutover Weekend/ });
    const moves = source.moves;
    fireEvent.click(action("Archive"));
    expect(await within(reader()).findByRole("alert")).toHaveTextContent(
      "These messages are already in Archive.",
    );
    expect(source.moves).toBe(moves);
    expect(row(/Mailcow Cutover Weekend/)).toBeInTheDocument();
  });
});

describe("the menu and the picker when their conversations leave", () => {
  it("Move To closes when its conversation is moved by something else", async () => {
    await renderApp();
    fireEvent.click(action("Move To"));
    expect(screen.getByRole("dialog", { name: "Move To Folder" })).toBeInTheDocument();
    expect(action("Move To")).toHaveAttribute("aria-expanded", "true");
    // A click that is not a press outside (no pointer events in the test) archives it.
    fireEvent.click(action("Archive"));
    await waitFor(() => {
      expect(options()).toHaveLength(13);
    });
    expect(screen.queryByRole("dialog", { name: "Move To Folder" })).toBeNull();
    expect(action("Move To")).toHaveAttribute("aria-expanded", "false");
  });

  it("the menu closes when its row leaves, and the keys work again", async () => {
    await renderApp();
    await open(/Invoice #4471/, "Invoice #4471");
    fireEvent.contextMenu(row(/Invoice #4471/));
    expect(screen.getByRole("menu")).toBeInTheDocument();
    fireEvent.click(action("Archive"));
    await waitFor(() => {
      expect(listed(/Invoice #4471/)).toBeNull();
    });
    expect(screen.queryByRole("menu")).toBeNull();
    await waitFor(() => {
      expect(readerTitle()).toHaveTextContent("Lunch Thursday?");
    });
    fireEvent.keyDown(row(/Lunch Thursday/), { key: "e", code: "KeyE" });
    expect(await within(reader()).findByRole("alert")).toHaveTextContent(
      "This account has no Archive folder.",
    );
  });
});

describe("shortcuts on any keyboard layout", () => {
  it("match letters by their place, so E archives on a Cyrillic layout", async () => {
    await renderApp();
    await open(/Invoice #4471/, "Invoice #4471");
    fireEvent.keyDown(row(/Invoice #4471/), { key: "у", code: "KeyE" });
    await waitFor(() => {
      expect(options()).toHaveLength(13);
    });
  });

  it("a letter typed with AltGr is not Ctrl+Alt+J", async () => {
    await renderApp();
    await open(/Invoice #4471/, "Invoice #4471");
    fireEvent.keyDown(row(/Invoice #4471/), {
      key: "ĵ",
      code: "KeyJ",
      ctrlKey: true,
      altKey: true,
      modifierAltGraph: true,
    });
    await wait(30);
    expect(options()).toHaveLength(14);
    fireEvent.keyDown(row(/Invoice #4471/), {
      key: "j",
      code: "KeyJ",
      ctrlKey: true,
      altKey: true,
    });
    await waitFor(() => {
      expect(options()).toHaveLength(13);
    });
  });

  it("Shift+Up shrinks the choice again towards where it started", async () => {
    await renderApp();
    const first = options()[0];
    if (!first) throw new Error("no rows");
    first.focus();
    fireEvent.keyDown(first, { key: "x", code: "KeyX" });
    fireEvent.keyDown(first, { key: "ArrowDown", shiftKey: true });
    fireEvent.keyDown(row(/Invoice/), { key: "ArrowDown", shiftKey: true });
    expect(chosenBar()).toHaveTextContent("3 Selected");
    fireEvent.keyDown(row(/Lunch/), { key: "ArrowUp", shiftKey: true });
    expect(chosenBar()).toHaveTextContent("2 Selected");
    expect(row(/Lunch/)).toHaveAttribute("aria-selected", "false");
    fireEvent.keyDown(row(/Invoice/), { key: "ArrowUp", shiftKey: true });
    expect(chosenBar()).toBeNull();
    expect(row(/Mailcow Cutover/)).toHaveAttribute("aria-selected", "true");
    // Ctrl+A works by place too.
    fireEvent.keyDown(row(/Mailcow Cutover/), { key: "ф", code: "KeyA", ctrlKey: true });
    expect(chosenBar()).toHaveTextContent("14 Selected");
  });
});

describe("the right-click menu for assistive technology", () => {
  it("says how many conversations it covers in its name", async () => {
    await renderApp();
    fireEvent.click(row(/Invoice #4471/));
    fireEvent.click(row(/Nightly Build/), { shiftKey: true });
    fireEvent.contextMenu(row(/Lunch/));
    expect(
      screen.getByRole("menu", { name: "Conversation Actions, 3 Conversations" }),
    ).toBeInTheDocument();
  });

  it("closes with Escape even when none of its items can be used", async () => {
    const source = Object.assign(new SampleMailSource(), {
      setFlags: undefined,
      moveConversations: undefined,
    }) as unknown as MailSource;
    await renderApp({ source });
    row(/Invoice #4471/).focus();
    fireEvent.contextMenu(row(/Invoice #4471/));
    const menu = screen.getByRole("menu", { name: "Conversation Actions" });
    expect(
      within(menu)
        .getAllByRole("menuitem")
        .every((i) => (i as HTMLButtonElement).disabled),
    ).toBe(true);
    expect(menu).toHaveFocus();
    fireEvent.keyDown(menu, { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
    expect(row(/Invoice #4471/)).toHaveFocus();
  });
});
