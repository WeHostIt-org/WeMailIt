// Drafts saved on the server, round two (design/mockups/drafts.html, views 7 and 8): the
// banner for a draft changed on another device, Compare Copies, Keep My Copy and Use The
// Other Copy with Undo, a copy that changed again while choosing, and Save To Sent.
//
// Fake timers throughout (they move on with the test, so nothing waits on a real sleep);
// every check of focus or of state an effect sets is inside `waitFor`. A note with Undo
// is held (the pointer on it) before anything else is done, so it never times out on a
// slow run. Answers the fake cannot give (a copy Trash does not name, a draft left in
// Drafts) come from a spy on the client.

import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import type { KeyboardEvent } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import type { DraftChosenWire, SaveDraftRequestWire } from "../api/types.ts";
import { renderApp } from "../test/renderApp.tsx";
import { changedLines, trap } from "./dialogTrap.ts";

const OWNER = FAKE_MAILBOX.email;
const BANNER = "This Draft Changed On Another Device";

beforeAll(() => {
  // jsdom has no layout.
  Element.prototype.scrollIntoView = () => undefined;
});

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
});

afterEach(() => {
  vi.useRealTimers();
});

async function openServerMail() {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  await renderApp({ source: "server", clients: fake });
  await screen.findByRole("listbox", { name: "Conversations" });
  return fake;
}

async function newMessage() {
  fireEvent.click(screen.getByRole("button", { name: "New Message" }));
  return screen.findByRole("region", { name: "New Message" });
}

function write(composer: HTMLElement, { to, subject, body }: Record<string, string | undefined>) {
  if (to !== undefined)
    fireEvent.change(within(composer).getByRole("combobox", { name: "To" }), {
      target: { value: `${to},` },
    });
  if (subject !== undefined)
    fireEvent.change(within(composer).getByLabelText("Subject"), { target: { value: subject } });
  if (body !== undefined) {
    const editor = within(composer).getByRole("textbox", { name: "Message Body" });
    editor.textContent = body;
    fireEvent.input(editor);
  }
}

const ctrlS = (composer: HTMLElement) => {
  fireEvent.keyDown(composer, { key: "s", code: "KeyS", ctrlKey: true });
};

const openDraftsFolder = () => {
  const folders = screen.getByRole("navigation", { name: "Folders" });
  fireEvent.click(within(folders).getAllByRole("button", { name: /^Drafts/ })[0] as HTMLElement);
};

/** The texts of the drafts in Drafts and in Trash. */
function texts(fake: FakeServer) {
  return {
    drafts: [...fake.savedDrafts(OWNER).values()].map((d) => d.text).sort(),
    trash: [...fake.trashedDrafts(OWNER).values()].map((d) => d.text).sort(),
  };
}

/**
 * Writes and saves a draft, has another tab save the same draft, then saves here again:
 * the banner shows. Answers the composer and the other copy's message id.
 */
async function conflict(fake: FakeServer) {
  const composer = await newMessage();
  write(composer, { to: "bea@example.net", subject: "Plans", body: "Text from here" });
  ctrlS(composer);
  await within(composer).findByRole("button", { name: /^Saved To Drafts/ });
  const [entry] = [...fake.savedDrafts(OWNER).entries()];
  if (!entry) throw new Error("no saved draft");
  const save = fake.mail.saveDraft?.bind(fake.mail);
  if (!save) throw new Error("no saveDraft");
  const request: SaveDraftRequestWire = {
    keptAttachments: [],
    to: [{ address: "bea@example.net" }],
    cc: [{ address: "cy@example.net" }],
    bcc: [],
    subject: "Plans",
    text: "Text from another tab",
    attachments: [],
    savedCopyId: entry[0],
    ...(entry[1].draftId === null ? {} : { draftId: entry[1].draftId }),
  };
  const other = await save("a1", request);
  if (other.kind !== "saved") throw new Error(`not saved: ${other.kind}`);
  write(composer, { body: "Text from here, changed" });
  ctrlS(composer);
  expect(await within(composer).findByText(BANNER)).toBeInTheDocument();
  return { composer, otherId: other.saved.messageId };
}

const toast = async (text: string) =>
  (await screen.findByText(text)).closest(".toast") as HTMLElement;

/**
 * A note with Undo, held (the pointer on it) so it stays however slow the run is: its
 * 10 seconds start again only when the pointer leaves.
 */
const heldToast = async (text: string) => {
  const note = await toast(text);
  fireEvent.pointerEnter(note);
  return note;
};

describe("the lines Compare Copies shows", () => {
  it("starts at the first line that differs, and at the start when none does", () => {
    expect(changedLines(["a", "b", "c"], ["a", "b", "x", "y"])).toEqual({
      from: 2,
      shared: "b",
      mine: ["c"],
      other: ["x", "y"],
    });
    expect(changedLines(["a"], ["a"])).toEqual({
      from: 0,
      shared: null,
      mine: ["a"],
      other: ["a"],
    });
    const long = "w".repeat(200);
    expect(changedLines([long], ["z"]).mine[0]).toBe(`${"w".repeat(160)}…`);
  });

  it("a copy whose text is the start of the other's: its last line, never None", () => {
    expect(changedLines(["a", "b"], ["a", "b", "c"])).toEqual({
      from: 2,
      shared: "b",
      mine: [],
      other: ["c"],
    });
  });
});

describe("the focus trap of the composer's dialogs", () => {
  it("Shift+Tab from the title goes to the last button, Tab to the first", () => {
    const box = document.createElement("div");
    const heading = document.createElement("h3");
    heading.tabIndex = -1;
    const [one, two, off] = ["One", "Two", "Off"].map((name) => {
      const b = document.createElement("button");
      b.textContent = name;
      return b;
    }) as [HTMLButtonElement, HTMLButtonElement, HTMLButtonElement];
    off.disabled = true;
    box.append(heading, one, two, off);
    document.body.append(box);
    const press = (shiftKey: boolean) => {
      const e = {
        key: "Tab",
        shiftKey,
        currentTarget: box,
        preventDefault: () => undefined,
        stopPropagation: () => undefined,
      } as unknown as KeyboardEvent<HTMLElement>;
      trap(e, () => undefined);
    };
    heading.focus();
    press(true);
    expect(two).toHaveFocus();
    heading.focus();
    press(false);
    expect(one).toHaveFocus();
    press(true);
    expect(two).toHaveFocus();
    box.remove();
  });
});

describe("a draft changed on another device", () => {
  it("Compare Copies shows both copies, marks what differs, and Not Now moves nothing", async () => {
    const fake = await openServerMail();
    const { composer } = await conflict(fake);
    const compare = within(composer).getByRole("button", { name: "Compare Copies" });
    fireEvent.click(compare);
    const dialog = await within(composer).findByRole("dialog", {
      name: "Which Copy Do You Want To Keep?",
    });
    await waitFor(() => {
      expect(
        within(dialog).getByRole("heading", { name: "Which Copy Do You Want To Keep?" }),
      ).toHaveFocus();
    });
    const mine = await within(dialog).findByRole("region", { name: "This Copy" });
    const other = within(dialog).getByRole("region", { name: "The Other Copy" });
    // Only the other copy has Cy, and each has its own text: marked, and said in words.
    const cc = within(other).getByText("cy@example.net");
    expect(cc.closest("ins")).toHaveTextContent("Only in this copy: cy@example.net");
    expect(within(mine).getByText("Text from here, changed").closest("ins")).not.toBeNull();
    expect(within(other).getByText("Text from another tab").closest("ins")).not.toBeNull();
    expect(within(mine).getByText("bea@example.net").closest("ins")).toBeNull();
    expect(within(other).getByText(/^Saved on another device/)).toBeInTheDocument();

    fireEvent.click(within(dialog).getByRole("button", { name: "Not Now" }));
    await waitFor(() => {
      expect(within(composer).queryByRole("dialog")).toBeNull();
    });
    await waitFor(() => {
      expect(within(composer).getByRole("button", { name: "Compare Copies" })).toHaveFocus();
    });
    expect(within(composer).getByText(BANNER)).toBeInTheDocument();
    expect(texts(fake)).toEqual({
      drafts: ["Text from another tab", "Text from here, changed"],
      trash: [],
    });
  });

  it("Keep My Copy moves the other copy to Trash, and Undo brings it back", async () => {
    const fake = await openServerMail();
    const { composer } = await conflict(fake);
    fireEvent.click(within(composer).getByRole("button", { name: "Compare Copies" }));
    const dialog = await within(composer).findByRole("dialog");
    await within(dialog).findByRole("region", { name: "The Other Copy" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep My Copy" }));
    const note = await heldToast("Your Copy Is Kept. The Other Copy Was Moved To Trash.");
    await waitFor(() => {
      expect(within(composer).queryByText(BANNER)).toBeNull();
    });
    expect(within(composer).queryByRole("dialog")).toBeNull();
    expect(texts(fake)).toEqual({
      drafts: ["Text from here, changed"],
      trash: ["Text from another tab"],
    });
    // The live words are apart from the button.
    expect(within(note).getByRole("status")).not.toContainElement(
      within(note).getByRole("button", { name: "Undo" }),
    );
    await waitFor(() => {
      expect(within(composer).getByRole("textbox", { name: "Message Body" })).toHaveFocus();
    });

    fireEvent.click(within(note).getByRole("button", { name: "Undo" }));
    expect(await screen.findByText("Draft Moved Back To Drafts")).toBeInTheDocument();
    expect(texts(fake)).toEqual({
      drafts: ["Text from another tab", "Text from here, changed"],
      trash: [],
    });
  });

  it("Use The Other Copy loads it here, moves mine to Trash, and Undo brings mine back", async () => {
    const fake = await openServerMail();
    const first = await conflict(fake);
    fireEvent.click(within(first.composer).getByRole("button", { name: "Use The Other Copy" }));
    const note = await heldToast("The Other Copy Is Open Here Now. Yours Was Moved To Trash.");
    // New Message holds another draft now: a fresh composer.
    const composer = screen.getByRole("region", { name: /^(New Message|Plans)$/ });
    await waitFor(() => {
      expect(within(composer).getByRole("textbox", { name: "Message Body" })).toHaveTextContent(
        "Text from another tab",
      );
    });
    expect(within(composer).queryByText(BANNER)).toBeNull();
    expect(texts(fake)).toEqual({
      drafts: ["Text from another tab"],
      trash: ["Text from here, changed"],
    });

    // It saves on as the other copy: replaced in place, never a third draft.
    write(composer, { body: "Text from another tab, finished here" });
    ctrlS(composer);
    await waitFor(() => {
      expect(texts(fake).drafts).toEqual(["Text from another tab, finished here"]);
    });

    fireEvent.click(within(note).getByRole("button", { name: "Undo" }));
    expect(await screen.findByText("Draft Moved Back To Drafts")).toBeInTheDocument();
    expect(texts(fake)).toEqual({
      drafts: ["Text from another tab, finished here", "Text from here, changed"],
      trash: [],
    });
  });

  it("a copy that changed again while choosing: nothing moves, and the copies are compared again", async () => {
    const fake = await openServerMail();
    const { composer, otherId } = await conflict(fake);
    fake.changeDraftAgain(OWNER, otherId);
    fireEvent.click(within(composer).getByRole("button", { name: "Keep My Copy" }));
    const dialog = await within(composer).findByRole("dialog", {
      name: "Which Copy Do You Want To Keep?",
    });
    expect(within(dialog).getByText("The Other Copy Changed Again")).toBeInTheDocument();
    await within(dialog).findByRole("region", { name: "The Other Copy" });
    expect(texts(fake).trash).toEqual([]);
    // Chosen again, against the copies as they are now: it works.
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep My Copy" }));
    await toast("Your Copy Is Kept. The Other Copy Was Moved To Trash.");
    expect(texts(fake)).toEqual({
      drafts: ["Text from here, changed"],
      trash: ["Text from another tab"],
    });
  });

  it("a choice the server refuses moves nothing and says why", async () => {
    const fake = await openServerMail();
    const { composer } = await conflict(fake);
    fake.refuseNextChoice();
    const keep = within(composer).getByRole("button", { name: "Keep My Copy" });
    keep.focus();
    fireEvent.click(keep);
    const error = await within(composer).findByText(/supports neither MOVE nor UIDPLUS/);
    expect(error).toHaveAttribute("role", "alert");
    expect(within(composer).getByText(BANNER)).toBeInTheDocument();
    expect(texts(fake).trash).toEqual([]);
    // The focus stayed on the button pressed, which works again.
    await waitFor(() => {
      expect(within(composer).getByRole("button", { name: "Keep My Copy" })).toHaveFocus();
    });
    expect(within(composer).getByRole("button", { name: "Keep My Copy" })).not.toHaveAttribute(
      "aria-disabled",
    );
  });

  it("a choice while the draft is being saved (mail_busy) says so, and moves nothing", async () => {
    const fake = await openServerMail();
    const { composer } = await conflict(fake);
    fake.busyNextChoice();
    fireEvent.click(within(composer).getByRole("button", { name: "Keep My Copy" }));
    expect(
      await within(composer).findByText(
        "This draft is being saved, or your mail is being synced. Try again in a moment.",
      ),
    ).toHaveAttribute("role", "alert");
    expect(texts(fake).trash).toEqual([]);
    expect(within(composer).getByText(BANNER)).toBeInTheDocument();
  });

  it("while a choice runs the buttons are greyed but keep the focus; a second press does nothing; Tab and Escape still work after a refusal", async () => {
    const fake = await openServerMail();
    const { composer } = await conflict(fake);
    fireEvent.click(within(composer).getByRole("button", { name: "Compare Copies" }));
    const dialog = await within(composer).findByRole("dialog");
    await within(dialog).findByRole("region", { name: "The Other Copy" });
    let refuse: (err: Error) => void = () => undefined;
    const choose = vi.spyOn(fake.mail, "chooseDraftCopy").mockImplementationOnce(
      () =>
        new Promise<DraftChosenWire>((_, reject) => {
          refuse = reject;
        }),
    );
    const keep = within(dialog).getByRole("button", { name: "Keep My Copy" });
    keep.focus();
    fireEvent.click(keep);
    const keeping = await within(dialog).findByRole("button", { name: "Keeping…" });
    await waitFor(() => {
      expect(choose).toHaveBeenCalledTimes(1);
    });
    expect(keeping).toHaveAttribute("aria-disabled", "true");
    expect(keeping).not.toBeDisabled();
    expect(keeping).toHaveFocus();
    for (const name of ["Keep Both", "Not Now", "Use The Other Copy"])
      expect(within(dialog).getByRole("button", { name })).toHaveAttribute("aria-disabled", "true");
    // Pressed again, or another choice, or Escape: nothing happens while it runs.
    fireEvent.click(keeping);
    fireEvent.click(within(dialog).getByRole("button", { name: "Use The Other Copy" }));
    fireEvent.keyDown(keeping, { key: "Escape" });
    expect(choose).toHaveBeenCalledTimes(1);
    expect(within(composer).getByRole("dialog")).toBe(dialog);

    await act(async () => {
      refuse(new Error("The mail server refused to move the copy."));
      await Promise.resolve();
    });
    expect(
      await within(dialog).findByText("The mail server refused to move the copy."),
    ).toHaveAttribute("role", "alert");
    await waitFor(() => {
      expect(within(dialog).getByRole("button", { name: "Keep My Copy" })).toHaveFocus();
    });
    expect(within(dialog).getByRole("button", { name: "Keep My Copy" })).not.toHaveAttribute(
      "aria-disabled",
    );
    expect(texts(fake).trash).toEqual([]);
    // Tab stays inside the dialog, and Escape closes it (Not Now).
    fireEvent.keyDown(within(dialog).getByRole("button", { name: "Keep My Copy" }), { key: "Tab" });
    await waitFor(() => {
      expect(dialog).toContainElement(document.activeElement as HTMLElement);
    });
    expect(within(dialog).getByRole("button", { name: "Keep My Copy" })).not.toHaveFocus();
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "Escape" });
    await waitFor(() => {
      expect(within(composer).queryByRole("dialog")).toBeNull();
    });
    await waitFor(() => {
      expect(within(composer).getByRole("button", { name: "Compare Copies" })).toHaveFocus();
    });
  });

  it("the save before the choice finds the other copy changed again: nothing is chosen, and the copies as they are now are compared", async () => {
    const fake = await openServerMail();
    const { composer } = await conflict(fake);
    fireEvent.click(within(composer).getByRole("button", { name: "Compare Copies" }));
    const dialog = await within(composer).findByRole("dialog");
    await within(dialog).findByRole("region", { name: "The Other Copy" });
    // Another tab saves over this composer's copy meanwhile.
    const mine = [...fake.savedDrafts(OWNER).entries()].find(
      ([, d]) => d.text === "Text from here, changed",
    );
    if (!mine) throw new Error("no copy of mine");
    const save = fake.mail.saveDraft?.bind(fake.mail);
    if (!save) throw new Error("no saveDraft");
    const third = await save("a1", {
      keptAttachments: [],
      to: [{ address: "bea@example.net" }],
      cc: [],
      bcc: [],
      subject: "Plans",
      text: "Text from a third tab",
      attachments: [],
      savedCopyId: mine[0],
      ...(mine[1].draftId === null ? {} : { draftId: mine[1].draftId }),
    });
    if (third.kind !== "saved") throw new Error(`not saved: ${third.kind}`);
    // A change here not saved yet: Keep My Copy saves it first, and that save finds it.
    write(composer, { body: "Text from here, changed again" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep My Copy" }));
    expect(await within(dialog).findByText("The Other Copy Changed Again")).toBeInTheDocument();
    const other = await within(dialog).findByRole("region", { name: "The Other Copy" });
    expect(await within(other).findByText("Text from a third tab")).toBeInTheDocument();
    await waitFor(() => {
      expect(
        within(dialog).getByRole("heading", { name: "Which Copy Do You Want To Keep?" }),
      ).toHaveFocus();
    });
    // Nothing went to Trash: not the copy compared, and never the one not seen.
    expect(texts(fake).trash).toEqual([]);
  });

  it("changed again with a newer copy of the other draft: that copy is compared, then chosen", async () => {
    const fake = await openServerMail();
    const { composer } = await conflict(fake);
    const save = fake.mail.saveDraft?.bind(fake.mail);
    if (!save) throw new Error("no saveDraft");
    const newer = await save("a1", {
      keptAttachments: [],
      to: [{ address: "bea@example.net" }],
      cc: [],
      bcc: [],
      subject: "Plans",
      text: "A newer copy elsewhere",
      attachments: [],
    });
    if (newer.kind !== "saved") throw new Error(`not saved: ${newer.kind}`);
    // The server names a different newest copy than the one the banner was about.
    vi.spyOn(fake.mail, "chooseDraftCopy").mockResolvedValueOnce({
      outcome: "changed_again",
      keptId: null,
      draftsFolderId: "unused",
      trashFolderId: null,
      trashed: [],
      otherCopyId: newer.saved.messageId,
    });
    fireEvent.click(within(composer).getByRole("button", { name: "Keep My Copy" }));
    const dialog = await within(composer).findByRole("dialog");
    expect(within(dialog).getByText("The Other Copy Changed Again")).toBeInTheDocument();
    const other = await within(dialog).findByRole("region", { name: "The Other Copy" });
    expect(await within(other).findByText("A newer copy elsewhere")).toBeInTheDocument();
    await waitFor(() => {
      expect(
        within(dialog).getByRole("heading", { name: "Which Copy Do You Want To Keep?" }),
      ).toHaveFocus();
    });
    expect(texts(fake).trash).toEqual([]);
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep My Copy" }));
    await toast("Your Copy Is Kept. The Other Copy Was Moved To Trash.");
    expect(texts(fake)).toEqual({
      drafts: ["Text from another tab", "Text from here, changed"],
      trash: ["A newer copy elsewhere"],
    });
  });

  it("changed again with no other copy left: the banner closes and a note says nothing was moved", async () => {
    const fake = await openServerMail();
    const { composer } = await conflict(fake);
    vi.spyOn(fake.mail, "chooseDraftCopy").mockResolvedValueOnce({
      outcome: "changed_again",
      keptId: null,
      draftsFolderId: "unused",
      trashFolderId: null,
      trashed: [],
      otherCopyId: null,
    });
    fireEvent.click(within(composer).getByRole("button", { name: "Keep My Copy" }));
    expect(
      await within(composer).findByText(
        "The other copy is no longer in Drafts, so nothing was moved. Your copy stays in Drafts.",
      ),
    ).toBeInTheDocument();
    await waitFor(() => {
      expect(within(composer).queryByText(BANNER)).toBeNull();
    });
    expect(within(composer).queryByRole("dialog")).toBeNull();
    await waitFor(() => {
      expect(within(composer).getByRole("textbox", { name: "Message Body" })).toHaveFocus();
    });
    expect(texts(fake).trash).toEqual([]);
  });

  it("changes that cannot be saved first: nothing is chosen, and it says why", async () => {
    const fake = await openServerMail();
    const { composer } = await conflict(fake);
    vi.spyOn(fake.mail, "saveDraft").mockResolvedValueOnce({
      kind: "failed",
      message: "The mail server did not answer.",
      status: 502,
    });
    const choose = vi.spyOn(fake.mail, "chooseDraftCopy");
    write(composer, { body: "Text from here, changed again" });
    const keep = within(composer).getByRole("button", { name: "Keep My Copy" });
    keep.focus();
    fireEvent.click(keep);
    expect(
      await within(composer).findByText(
        "Your latest changes are not in Drafts yet, so nothing was moved. Try again once they are saved.",
      ),
    ).toHaveAttribute("role", "alert");
    expect(choose).not.toHaveBeenCalled();
    expect(texts(fake).trash).toEqual([]);
    expect(within(composer).getByText(BANNER)).toBeInTheDocument();
    await waitFor(() => {
      expect(within(composer).getByRole("button", { name: "Keep My Copy" })).toHaveFocus();
    });
  });

  it("Keep Both from Compare Copies says both copies are in Drafts and moves nothing", async () => {
    const fake = await openServerMail();
    const { composer } = await conflict(fake);
    fireEvent.click(within(composer).getByRole("button", { name: "Compare Copies" }));
    const dialog = await within(composer).findByRole("dialog");
    await within(dialog).findByRole("region", { name: "The Other Copy" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep Both" }));
    const note = await toast("Both Copies Are In Drafts.");
    expect(note).toHaveAttribute("role", "status");
    expect(note).toHaveTextContent("This one is now a separate draft.");
    expect(within(composer).queryByRole("dialog")).toBeNull();
    expect(within(composer).queryByText(BANNER)).toBeNull();
    await waitFor(() => {
      expect(within(composer).getByRole("textbox", { name: "Message Body" })).toHaveFocus();
    });
    expect(texts(fake)).toEqual({
      drafts: ["Text from another tab", "Text from here, changed"],
      trash: [],
    });
  });

  it("no Undo when Trash does not name the copy moved, and no Trash note when nothing moved", async () => {
    const fake = await openServerMail();
    const { composer } = await conflict(fake);
    const real = fake.mail.chooseDraftCopy?.bind(fake.mail);
    if (!real) throw new Error("no chooseDraftCopy");
    const choose = vi
      .spyOn(fake.mail, "chooseDraftCopy")
      .mockImplementationOnce(async (...args) => {
        const answer = await real(...args);
        return {
          ...answer,
          trashed: answer.trashed.map((t) => ({ ...t, trashMessageId: null })),
        };
      });
    fireEvent.click(within(composer).getByRole("button", { name: "Keep My Copy" }));
    const note = await heldToast("Your Copy Is Kept. The Other Copy Was Moved To Trash.");
    expect(note).toHaveTextContent("It can be moved back from Trash.");
    expect(within(note).queryByRole("button", { name: "Undo" })).toBeNull();
    expect(choose).toHaveBeenCalledTimes(1);
  });

  it("a done choice that moved nothing does not point to Trash", async () => {
    const fake = await openServerMail();
    const { composer } = await conflict(fake);
    vi.spyOn(fake.mail, "chooseDraftCopy").mockResolvedValueOnce({
      outcome: "done",
      keptId: null,
      draftsFolderId: "unused",
      trashFolderId: "unused",
      trashed: [],
      otherCopyId: null,
    });
    fireEvent.click(within(composer).getByRole("button", { name: "Keep My Copy" }));
    const note = await heldToast("Your Copy Is Kept.");
    expect(note).toHaveTextContent(
      "The copy not kept was no longer in Drafts, so nothing was moved to Trash.",
    );
    expect(note).not.toHaveTextContent("moved back from Trash");
    expect(note).not.toHaveTextContent("Moved To Trash");
    expect(within(note).queryByRole("button", { name: "Undo" })).toBeNull();
  });
});

describe("Save To Sent", () => {
  /** Sends a saved draft whose copy in Sent fails, then shows it in Drafts. */
  async function keptHere(fake: FakeServer) {
    fake.sentCopyMode = "failed";
    const composer = await newMessage();
    write(composer, { to: "bea@example.net", subject: "Plans", body: "Text" });
    ctrlS(composer);
    await within(composer).findByRole("button", { name: /^Saved To Drafts/ });
    // Send pressed before the server's limits reach the composer is refused ("Try again in
    // a moment"); Attach states them once they are there.
    await waitFor(() => {
      expect(within(composer).getByRole("button", { name: "Attach" })).toHaveAttribute(
        "title",
        expect.stringMatching(/^Attach Files: up to /),
      );
    });
    fireEvent.click(within(composer).getByRole("button", { name: "Send" }));
    await screen.findByText("Message Sent, Copy Not Confirmed");
    openDraftsFolder();
    const list = await screen.findByRole("listbox", { name: "Conversations" });
    fireEvent.click(await within(list).findByRole("option", { name: /^Draft, Sent · Kept Here/ }));
    return screen.findByRole("article");
  }

  const requests = (fake: FakeServer) =>
    fake.exchanges.filter((e) => e.path.endsWith("/draft/save-to-sent"));

  it("a full mailbox keeps the draft; Try Again uses the same key and saves it once", async () => {
    const fake = await openServerMail();
    const reader = await keptHere(fake);
    fake.failNextSavesToSent("full");
    fireEvent.click(within(reader).getByRole("button", { name: "Save To Sent" }));
    expect(await within(reader).findByText(/Your mailbox is full/)).toHaveAttribute(
      "role",
      "alert",
    );
    expect(within(reader).getByText(/The draft stays here\./)).toBeInTheDocument();
    expect(fake.savedDrafts(OWNER).size).toBe(1);

    fireEvent.click(within(reader).getByRole("button", { name: "Try Again" }));
    const note = await toast("Saved To Sent.");
    expect(note).toHaveTextContent("Its draft was removed from Drafts.");
    expect(fake.savedDrafts(OWNER).size).toBe(0);
    const [first, second] = requests(fake);
    expect((first?.request as { idempotencyKey: string }).idempotencyKey).toBe(
      (second?.request as { idempotencyKey: string }).idempotencyKey,
    );
    expect(second?.response).toMatchObject({
      alreadySaved: false,
      draft: "removed",
      replayed: false,
    });
  });

  it("a lost answer: Try Again with the same key gets the first answer, never a second copy", async () => {
    const fake = await openServerMail();
    const reader = await keptHere(fake);
    fake.failNextSavesToSent("lost");
    fireEvent.click(within(reader).getByRole("button", { name: "Save To Sent" }));
    await waitFor(() => {
      expect(within(reader).getByRole("button", { name: "Try Again" })).toBeEnabled();
    });
    expect(within(reader).getByText(/could not be reached/)).toBeInTheDocument();
    fireEvent.click(within(reader).getByRole("button", { name: "Try Again" }));
    await toast("Saved To Sent.");
    const [first, second] = requests(fake);
    expect((second?.request as { idempotencyKey: string }).idempotencyKey).toBe(
      (first?.request as { idempotencyKey: string }).idempotencyKey,
    );
    expect(second?.response).toMatchObject({ replayed: true });
  });

  it("says it is saving, with the words apart from the button", async () => {
    const fake = await openServerMail();
    const reader = await keptHere(fake);
    fireEvent.click(within(reader).getByRole("button", { name: "Save To Sent" }));
    const button = within(reader).getByRole("button", { name: "Saving To Sent…" });
    expect(button).toBeDisabled();
    const status = within(reader).getByText("Saving to Sent…");
    expect(status).toHaveAttribute("role", "status");
    expect(status).not.toContainElement(button);
    await toast("Saved To Sent.");
    expect(requests(fake)).toHaveLength(1);
  });

  it("a draft that changed elsewhere stays, listed as Sent · Now In Sent, also after a reload", async () => {
    const fake = await openServerMail();
    const reader = await keptHere(fake);
    fake.failNextSavesToSent("not_removed");
    fireEvent.click(within(reader).getByRole("button", { name: "Save To Sent" }));
    const note = await toast("Saved To Sent.");
    expect(note).toHaveTextContent("Its draft stays in Drafts because it was changed");
    const list = screen.getByRole("listbox", { name: "Conversations" });
    expect(
      await within(list).findByRole("option", { name: /^Draft, Sent · Now In Sent/ }),
    ).toBeInTheDocument();
    expect(fake.savedDrafts(OWNER).size).toBe(1);

    // A new page (nothing remembered in the tab): the listing alone says it.
    cleanup();
    await renderApp({ source: "server", clients: fake });
    await screen.findByRole("listbox", { name: "Conversations" });
    openDraftsFolder();
    const again = await screen.findByRole("listbox", { name: "Conversations" });
    const row = await within(again).findByRole("option", { name: /^Draft, Sent · Now In Sent/ });
    const tag = within(row).getByText("Sent · Now In Sent");
    expect(tag).not.toHaveClass("tag-warn");
    fireEvent.click(row);
    const article = await screen.findByRole("article");
    const callout = (await within(article).findByText("Sent · Now In Sent")).closest(
      ".callout",
    ) as HTMLElement;
    expect(callout).toHaveTextContent(
      "The message is in Sent now. Its draft stays in Drafts because it was changed somewhere else meanwhile. Discard it when you no longer need it. Discard Draft moves it to Trash.",
    );
    expect(within(article).queryByRole("button", { name: "Save To Sent" })).toBeNull();
    expect(within(article).queryByText(/kept here as your copy/)).toBeNull();
    expect(within(article).getByRole("button", { name: "Discard Draft" })).toBeEnabled();
  });

  it.each([
    [
      "busy" as const,
      "This draft is being saved, or your mail is being synced, so the copy was not saved in Sent yet. Try again in a moment.",
    ],
    [
      "rate_limited" as const,
      "Too many draft requests in a short time, so the copy was not saved in Sent yet. Wait a moment, then try again.",
    ],
  ])("a 429 (%s) says which, and the draft stays", async (trouble, words) => {
    const fake = await openServerMail();
    const reader = await keptHere(fake);
    fake.failNextSavesToSent(trouble);
    fireEvent.click(within(reader).getByRole("button", { name: "Save To Sent" }));
    expect(await within(reader).findByText(words, { exact: false })).toHaveAttribute(
      "role",
      "alert",
    );
    expect(fake.savedDrafts(OWNER).size).toBe(1);
    expect(within(reader).getByRole("button", { name: "Try Again" })).toBeEnabled();
  });

  it.each([
    [
      "not_removed",
      "Its draft stays in Drafts because it was changed somewhere else meanwhile. Discard it when you no longer need it.",
    ],
    [
      "removing",
      "Its draft could not be removed from Drafts yet; WeMailIt tries again at the next sync.",
    ],
  ] as const)(
    "a draft left in Drafts (%s): said truthfully, and the preview no longer calls it your copy",
    async (draft, words) => {
      const fake = await openServerMail();
      const reader = await keptHere(fake);
      vi.spyOn(fake.mail, "saveDraftToSent").mockResolvedValueOnce({
        kind: "saved",
        saved: {
          sentFolderId: "unused",
          sentMessageId: null,
          alreadySaved: false,
          draft,
          replayed: false,
        },
      });
      fireEvent.click(within(reader).getByRole("button", { name: "Save To Sent" }));
      const note = await toast("Saved To Sent.");
      expect(note).toHaveTextContent(words);
      if (draft === "not_removed") expect(note).not.toHaveTextContent("next sync");
      // The preview: in Sent now, never "kept here as your copy", and no Save To Sent again.
      const preview = await screen.findByText("Sent · Now In Sent");
      const callout = preview.closest(".callout") as HTMLElement;
      expect(callout).toHaveTextContent(`The message is in Sent now. ${words}`);
      await waitFor(() => {
        expect(screen.queryByRole("button", { name: "Save To Sent" })).toBeNull();
      });
      expect(screen.queryByText(/kept here as your copy/)).toBeNull();
    },
  );
});
