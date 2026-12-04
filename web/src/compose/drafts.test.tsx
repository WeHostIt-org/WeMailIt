// Drafts saved on the server, round one (design/mockups/drafts.html): the indicator, Ctrl+S,
// the close question, Discard with Undo, the Drafts folder's rows and preview, Edit Draft,
// "This Draft Is Already Open", read-only drafts and the folder's states.

import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import type { SaveDraftRequestWire, SendRequestWire } from "../api/types.ts";
import { renderApp } from "../test/renderApp.tsx";

const OWNER = FAKE_MAILBOX.email;

beforeAll(() => {
  // jsdom has no layout.
  Element.prototype.scrollIntoView = () => undefined;
});

async function openServerMail(options: { noDraftsFolder?: boolean; plainFolder?: boolean } = {}) {
  const fake = new FakeServer({ start: "signedOut" });
  fake.noDraftsFolder = options.noDraftsFolder ?? false;
  // "Notes", a folder with no special use, is added at sign-in.
  fake.plainFolder = options.plainFolder ?? false;
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  await renderApp({ source: "server", clients: fake });
  await screen.findByRole("listbox", { name: "Conversations" });
  return fake;
}

/** The browser going offline or back online. */
function setOnline(online: boolean) {
  Object.defineProperty(navigator, "onLine", { configurable: true, get: () => online });
  act(() => {
    window.dispatchEvent(new Event(online ? "online" : "offline"));
  });
}

afterEach(() => {
  Object.defineProperty(navigator, "onLine", { configurable: true, get: () => true });
});

/** Opens a draft stored in Drafts (by another program) in the composer. */
async function editStoredDraft(subject: string) {
  openDraftsFolder();
  const list = await screen.findByRole("listbox", { name: "Conversations" });
  fireEvent.click(await within(list).findByRole("option", { name: new RegExp(subject) }));
  fireEvent.click(
    within(await screen.findByRole("article")).getByRole("button", { name: "Edit Draft" }),
  );
  return screen.findByRole("region", { name: subject });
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

/**
 * Waits until the composer has the server's message limits (Attach then states them). Send
 * pressed before they come is refused with "Try again in a moment", so every Send here
 * waits for them first; on a busy machine they can come after the composer is shown.
 */
async function limitsLoaded(composer: HTMLElement) {
  await waitFor(() => {
    expect(within(composer).getByRole("button", { name: "Attach" })).toHaveAttribute(
      "title",
      expect.stringMatching(/^Attach Files: up to /),
    );
  });
}

const ctrlS = (composer: HTMLElement) => {
  fireEvent.keyDown(composer, { key: "s", code: "KeyS", ctrlKey: true });
};

const folders = () => screen.getByRole("navigation", { name: "Folders" });
const openFolder = (name: RegExp) => {
  fireEvent.click(within(folders()).getAllByRole("button", { name })[0] as HTMLElement);
};
const openDraftsFolder = () => {
  openFolder(/^Drafts/);
};

/** The draft saved last (Ctrl+S): its message id and draft id in the fake. */
function savedCopy(fake: FakeServer) {
  const [entry] = [...fake.savedDrafts(OWNER).entries()];
  if (!entry) throw new Error("no saved draft");
  return { messageId: entry[0], draftId: entry[1].draftId };
}

/** Another tab, browser or device saves the same draft (as WeMailIt does there). */
async function saveFromElsewhere(fake: FakeServer, change: Partial<SaveDraftRequestWire>) {
  const save = fake.mail.saveDraft?.bind(fake.mail);
  if (!save) throw new Error("no saveDraft");
  const result = await save("a1", {
    keptAttachments: [],
    to: [],
    cc: [],
    bcc: [],
    subject: "Plans",
    text: "Changed in another tab",
    attachments: [],
    ...change,
  });
  if (result.kind !== "saved") throw new Error(`not saved: ${result.kind}`);
  return result.saved;
}

/** A file of a stored draft, as the fake keeps it (another program attached it). */
const PLAN_PDF = {
  index: 0,
  filename: "plan.pdf",
  contentType: "application/pdf",
  size: 9,
  inline: false,
  forwardable: true,
};

/** A draft stored by another program, with plan.pdf; answers its message id. */
function storeDraftWithFile(fake: FakeServer, subject: string) {
  const id = fake.storeOtherDraft(OWNER, { subject, text: "See the plan" });
  fake
    .savedDrafts(OWNER)
    .get(id)
    ?.files.push({ ...PLAN_PDF });
  return id;
}

describe("saving a draft", () => {
  it("saves on Ctrl+S, says so, and keeps the text out of the browser's storage", async () => {
    const fake = await openServerMail();
    const composer = await newMessage();
    write(composer, { to: "bea@example.net", subject: "Plans", body: "Secret plans" });
    ctrlS(composer);
    expect(
      await within(composer).findByRole("button", { name: /^Saved To Drafts/ }),
    ).toBeInTheDocument();
    // Ctrl+S is announced; ordinary saves are not.
    expect(composer.querySelector(".draft-announce")).toHaveTextContent("Saved To Drafts");
    const saved = [...fake.savedDrafts(OWNER).values()];
    expect(saved).toHaveLength(1);
    expect(saved[0]).toMatchObject({ subject: "Plans", text: "Secret plans" });
    const stored = [localStorage, sessionStorage].flatMap((s) =>
      Array.from({ length: s.length }, (_, i) => s.getItem(s.key(i) ?? "") ?? ""),
    );
    expect(stored.join(" ")).not.toMatch(/secret/i);

    // The details: where it is, with Open Drafts Folder.
    fireEvent.click(within(composer).getByRole("button", { name: /^Saved To Drafts/ }));
    const details = within(composer).getByRole("dialog", { name: "Draft Details" });
    expect(within(details).getByText(/In Drafts on example\.test/)).toBeInTheDocument();
    // The folder by its own name (a chosen folder shows its name, not "Drafts").
    expect(within(details).getByText("Drafts", { selector: "dd" })).toBeInTheDocument();
    expect(within(details).getByRole("button", { name: "Open Drafts Folder" })).toBeInTheDocument();
  });

  it("says Could Not Save once, and Saved To Drafts when Try Again works", async () => {
    const fake = await openServerMail();
    fake.nextDraftSaves.push("unavailable");
    const composer = await newMessage();
    write(composer, { subject: "Plans", body: "Text" });
    ctrlS(composer);
    expect(
      await within(composer).findByRole("button", { name: "Could Not Save" }),
    ).toBeInTheDocument();
    expect(composer.querySelector(".draft-announce")).toHaveTextContent("Could Not Save");
    const retry = within(composer).getAllByRole("button", { name: "Try Again" })[0] as HTMLElement;
    fireEvent.click(retry);
    expect(
      await within(composer).findByRole("button", { name: /^Saved To Drafts/ }),
    ).toBeInTheDocument();
    expect(composer.querySelector(".draft-announce")).toHaveTextContent("Saved To Drafts");
  });

  it("asks for a Drafts folder in the composer and saves once one is made", async () => {
    const fake = await openServerMail({ noDraftsFolder: true });
    const composer = await newMessage();
    write(composer, { subject: "Plans", body: "Text" });
    ctrlS(composer);
    expect(
      await within(composer).findByRole("button", { name: "Saved On This Device Only" }),
    ).toBeInTheDocument();
    fireEvent.click(await within(composer).findByRole("button", { name: "Create Drafts Folder" }));
    expect(
      await within(composer).findByRole("button", { name: /^Saved To Drafts/ }),
    ).toBeInTheDocument();
    expect(fake.savedDrafts(OWNER).size).toBe(1);
  });

  it("sends a saved draft with its id, and the draft leaves Drafts", async () => {
    const fake = await openServerMail();
    const composer = await newMessage();
    write(composer, { to: "bea@example.net", subject: "Plans", body: "Text" });
    ctrlS(composer);
    await within(composer).findByRole("button", { name: /^Saved To Drafts/ });
    const { messageId, draftId } = savedCopy(fake);
    await limitsLoaded(composer);
    fireEvent.click(within(composer).getByRole("button", { name: "Send" }));
    const toast = (await screen.findByText("Message Sent")).closest(".toast") as HTMLElement;
    expect(toast).toHaveTextContent("Its draft was removed from Drafts.");
    const [request] = fake.sent("/mail/accounts/a1/send") as SendRequestWire[];
    // The copy, and the draft's id (a mismatch is answered like a missing draft).
    expect(request?.draft).toEqual({ messageId, draftId, keptAttachments: [] });
    expect(fake.savedDrafts(OWNER).size).toBe(0);
  });

  it("sends a draft of another program with a null draft id", async () => {
    const fake = await openServerMail();
    const id = fake.storeOtherDraft(OWNER, {
      subject: "Budget",
      text: "Numbers",
      to: ["bea@example.net"],
    });
    const composer = await editStoredDraft("Budget");
    await limitsLoaded(composer);
    fireEvent.click(within(composer).getByRole("button", { name: "Send" }));
    await screen.findByText("Message Sent");
    const [request] = fake.sent("/mail/accounts/a1/send") as SendRequestWire[];
    expect(request?.draft).toEqual({ messageId: id, draftId: null, keptAttachments: [] });
  });
});

describe("closing and discarding", () => {
  it("asks before closing unsaved changes; Save Draft saves and closes", async () => {
    const fake = await openServerMail();
    const composer = await newMessage();
    write(composer, { to: "bea@example.net", subject: "Plans", body: "Text" });
    fireEvent.click(within(composer).getByRole("button", { name: "Close" }));
    const ask = within(composer).getByRole("alertdialog", { name: "Save This Draft?" });
    expect(ask).toHaveTextContent("“Plans” to bea@example.net.");
    expect(ask).toHaveTextContent(
      "Save Draft keeps it in Drafts on example.test, for every device.",
    );
    expect(within(ask).getByRole("button", { name: "Save Draft" })).toHaveFocus();
    fireEvent.click(within(ask).getByRole("button", { name: "Save Draft" }));
    await waitFor(() => {
      expect(screen.queryByRole("region", { name: "New Message" })).toBeNull();
    });
    expect(await screen.findByText("Saved To Drafts: “Plans”.")).toBeInTheDocument();
    expect(fake.savedDrafts(OWNER).size).toBe(1);
    // Open Drafts shows the Drafts folder.
    fireEvent.click(screen.getByRole("button", { name: "Open Drafts" }));
    expect(await screen.findByRole("heading", { name: /^Drafts/ })).toBeInTheDocument();
  });

  it("closes a saved draft without asking", async () => {
    await openServerMail();
    const composer = await newMessage();
    write(composer, { subject: "Plans", body: "Text" });
    ctrlS(composer);
    await within(composer).findByRole("button", { name: /^Saved To Drafts/ });
    fireEvent.click(within(composer).getByRole("button", { name: "Close" }));
    await waitFor(() => {
      expect(screen.queryByRole("region", { name: "New Message" })).toBeNull();
    });
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  it("moves a discarded draft to Trash, and Undo brings it back", async () => {
    const fake = await openServerMail();
    const composer = await newMessage();
    write(composer, { subject: "Plans", body: "Text" });
    ctrlS(composer);
    await within(composer).findByRole("button", { name: /^Saved To Drafts/ });
    fireEvent.click(within(composer).getByRole("button", { name: "Discard" }));
    expect(await screen.findByText("Draft Moved To Trash.")).toBeInTheDocument();
    await waitFor(() => {
      expect(fake.trashedDrafts(OWNER).size).toBe(1);
    });
    expect(fake.savedDrafts(OWNER).size).toBe(0);
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(await screen.findByText("Draft Moved Back To Drafts")).toBeInTheDocument();
    expect([...fake.savedDrafts(OWNER).values()].map((d) => d.subject)).toEqual(["Plans"]);
  });

  it("saves a never-saved draft first, then moves it to Trash", async () => {
    const fake = await openServerMail();
    const composer = await newMessage();
    write(composer, { subject: "Never saved", body: "Text" });
    fireEvent.click(within(composer).getByRole("button", { name: "Discard" }));
    await waitFor(() => {
      expect([...fake.trashedDrafts(OWNER).values()].map((d) => d.subject)).toEqual([
        "Never saved",
      ]);
    });
  });
});

describe("the Drafts folder", () => {
  it("lists drafts with whom they are to and a Draft tag, and Edit Draft opens one", async () => {
    const fake = await openServerMail();
    fake.storeOtherDraft(OWNER, { subject: "Budget", text: "Numbers", to: ["leo@example.net"] });
    fake.storeOtherDraft(OWNER, { subject: "", text: "Nobody yet" });
    openDraftsFolder();
    const list = await screen.findByRole("listbox", { name: "Conversations" });
    const budget = await within(list).findByRole("option", {
      name: /^Draft, To: leo@example\.net, Budget/,
    });
    expect(within(budget).getByText("Draft")).toHaveClass("tag-draft");
    expect(
      within(list).getByRole("option", { name: /^Draft, No Recipients Yet, \(No Subject\)/ }),
    ).toBeInTheDocument();

    fireEvent.click(budget);
    const reader = await screen.findByRole("article");
    expect(within(reader).getByText("Draft, Not Sent")).toBeInTheDocument();
    // Reply and Forward are not offered for a draft.
    expect(within(reader).queryByRole("button", { name: "Reply" })).toBeNull();
    fireEvent.click(within(reader).getByRole("button", { name: "Edit Draft" }));
    const composer = await screen.findByRole("region", { name: "Budget" });
    expect(within(composer).getByLabelText("Subject")).toHaveValue("Budget");
    expect(within(composer).getByText("leo@example.net")).toBeInTheDocument();

    // Back to the row: the draft is open already; Go To It brings the composer back.
    fireEvent.click(budget);
    const again = await screen.findByRole("article");
    fireEvent.click(within(again).getByRole("button", { name: "Edit Draft" }));
    expect(await within(again).findByText("This Draft Is Already Open")).toBeInTheDocument();
    fireEvent.click(within(again).getByRole("button", { name: "Go To It" }));
    expect(await screen.findByRole("region", { name: "Budget" })).toBeInTheDocument();
  });

  it("opens a draft on Enter and on double-click", async () => {
    const fake = await openServerMail();
    fake.storeOtherDraft(OWNER, { subject: "Budget", text: "Numbers" });
    openDraftsFolder();
    const list = await screen.findByRole("listbox", { name: "Conversations" });
    const row = await within(list).findByRole("option", { name: /Budget/ });
    row.focus();
    fireEvent.keyDown(row, { key: "Enter" });
    expect(await screen.findByRole("region", { name: "Budget" })).toBeInTheDocument();
    fireEvent.click(
      within(screen.getByRole("region", { name: "Budget" })).getByRole("button", { name: "Close" }),
    );
    await waitFor(() => {
      expect(screen.queryByRole("region", { name: "Budget" })).toBeNull();
    });
    fireEvent.doubleClick(within(list).getByRole("option", { name: /Budget/ }));
    expect(await screen.findByRole("region", { name: "Budget" })).toBeInTheDocument();
  });

  it("opens a draft it cannot rebuild to read only, and keeps scripts out", async () => {
    const fake = await openServerMail();
    fake.storeOtherDraft(OWNER, {
      subject: "Locked",
      text: "Encrypted",
      html: '<p>Hello</p><script>window.hacked = true</script><img src="x" onerror="window.hacked = true">',
      editable: false,
    });
    openDraftsFolder();
    const list = await screen.findByRole("listbox", { name: "Conversations" });
    fireEvent.click(await within(list).findByRole("option", { name: /Locked/ }));
    fireEvent.click(
      within(await screen.findByRole("article")).getByRole("button", { name: "Edit Draft" }),
    );
    const composer = await screen.findByRole("region", { name: "Locked" });
    expect(within(composer).getByText("This Draft Opens To Read Only")).toBeInTheDocument();
    expect(composer.querySelector("script, img[onerror]")).toBeNull();
    expect((window as unknown as { hacked?: boolean }).hacked).toBeUndefined();
    // Nothing is saved over it.
    ctrlS(composer);
    expect(fake.draftSaveStarts).toBe(0);
  });

  it("says No Drafts when the folder is empty", async () => {
    await openServerMail();
    openDraftsFolder();
    expect(await screen.findByRole("heading", { name: "No Drafts" })).toBeInTheDocument();
    expect(screen.getByText(/so you can finish them on any device/)).toBeInTheDocument();
  });
});

describe("round one fixes", () => {
  it("tells the server which saves were asked for: Ctrl+S and Save Draft", async () => {
    const fake = await openServerMail();
    const composer = await newMessage();
    write(composer, { subject: "Plans", body: "Text" });
    ctrlS(composer);
    await within(composer).findByRole("button", { name: /^Saved To Drafts/ });
    write(composer, { body: "More text" });
    fireEvent.click(within(composer).getByRole("button", { name: "Close" }));
    fireEvent.click(
      within(within(composer).getByRole("alertdialog")).getByRole("button", { name: "Save Draft" }),
    );
    await waitFor(() => {
      expect(screen.queryByRole("region", { name: "New Message" })).toBeNull();
    });
    expect(fake.draftManualSaves).toEqual([true, true]);
  });

  it("says when Ctrl+S is told to wait a few seconds, rather than failing", async () => {
    const fake = await openServerMail();
    fake.nextDraftSaves.push("busy");
    const composer = await newMessage();
    write(composer, { subject: "Plans", body: "Text" });
    ctrlS(composer);
    expect(
      await within(composer).findByRole("button", { name: "Saving In 5 Seconds" }),
    ).toBeInTheDocument();
    expect(composer.querySelector(".draft-announce")).toHaveTextContent("Saving In 5 Seconds");
    expect(within(composer).queryByRole("button", { name: "Could Not Save" })).toBeNull();
  });

  it("says when Save Draft did not work, and Try Again saves and closes", async () => {
    const fake = await openServerMail();
    fake.nextDraftSaves.push("unavailable");
    const composer = await newMessage();
    write(composer, { subject: "Plans", body: "Text" });
    fireEvent.click(within(composer).getByRole("button", { name: "Close" }));
    fireEvent.click(
      within(within(composer).getByRole("alertdialog")).getByRole("button", { name: "Save Draft" }),
    );
    const failed = await within(composer).findByRole("alertdialog", {
      name: "Could Not Save This Draft",
    });
    expect(failed).toHaveTextContent("Your text is still here, on this device.");
    expect(within(failed).getByRole("button", { name: "Discard Draft" })).toBeInTheDocument();
    expect(within(failed).getByRole("button", { name: "Keep Writing" })).toBeInTheDocument();
    fireEvent.click(within(failed).getByRole("button", { name: "Try Again" }));
    await waitFor(() => {
      expect(screen.queryByRole("region", { name: "New Message" })).toBeNull();
    });
    expect(fake.savedDrafts(OWNER).size).toBe(1);
  });

  it("offline, Save Draft keeps the draft here and saves it once back online", async () => {
    const fake = await openServerMail();
    const composer = await newMessage();
    write(composer, { subject: "Offline plans", body: "Text" });
    setOnline(false);
    expect(
      await within(composer).findByRole("button", { name: "Saved On This Device Only" }),
    ).toBeInTheDocument();
    fireEvent.click(within(composer).getByRole("button", { name: "Close" }));
    const ask = within(composer).getByRole("alertdialog", { name: "Save This Draft?" });
    expect(ask).toHaveTextContent("You are offline.");
    expect(ask).toHaveTextContent("on this device until you are online");
    fireEvent.click(within(ask).getByRole("button", { name: "Save Draft" }));
    await waitFor(() => {
      expect(screen.queryByRole("region", { name: "New Message" })).toBeNull();
    });
    expect(await screen.findByText("Saved On This Device.")).toBeInTheDocument();
    expect(fake.savedDrafts(OWNER).size).toBe(0);
    setOnline(true);
    await waitFor(() => {
      expect([...fake.savedDrafts(OWNER).values()].map((d) => d.subject)).toEqual([
        "Offline plans",
      ]);
    });
    expect(await screen.findByText("Saved To Drafts: “Offline plans”.")).toBeInTheDocument();
  });

  it("discarding a draft never saved on the server says Draft Discarded, and Undo brings it back", async () => {
    const fake = await openServerMail();
    const composer = await newMessage();
    setOnline(false);
    write(composer, { subject: "Gone", body: "Text" });
    fireEvent.click(within(composer).getByRole("button", { name: /^Discard/ }));
    expect(await screen.findByText("Draft Discarded.")).toBeInTheDocument();
    expect(screen.queryByText("Draft Moved To Trash.")).toBeNull();
    expect(fake.trashedDrafts(OWNER).size).toBe(0);
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    const back = await screen.findByRole("region", { name: "New Message" });
    expect(within(back).getByLabelText("Subject")).toHaveValue("Gone");
  });

  it("keeps a file the saved draft no longer has listed and marked, and sends nothing", async () => {
    const fake = await openServerMail();
    const id = storeDraftWithFile(fake, "With file");
    const composer = await editStoredDraft("With file");
    expect(within(composer).getByText(/In Drafts$/)).toBeInTheDocument();
    // Another program takes the file out of the stored draft: the server answers
    // `keptAttachments[0] kept_file_missing`.
    fake.savedDrafts(OWNER).get(id)?.files.splice(0);
    write(composer, { to: "bea@example.net", body: "See the new plan" });
    ctrlS(composer);
    const note = await within(composer).findByRole("alert");
    expect(note).toHaveTextContent("A File Could Not Be Included");
    expect(note).toHaveTextContent(
      "plan.pdf could not be included: it was only in the saved draft on the server",
    );
    // Still listed, marked.
    expect(within(composer).getByText("plan.pdf")).toBeInTheDocument();
    expect(within(composer).getByText(/Not In Drafts Any More/)).toBeInTheDocument();
    // Send does not go out without it.
    await limitsLoaded(composer);
    fireEvent.click(within(composer).getByRole("button", { name: "Send" }));
    expect(await within(composer).findByText(/^Nothing was sent\. plan\.pdf/)).toBeInTheDocument();
    expect(fake.sent("/mail/accounts/a1/send")).toHaveLength(0);
    // Removing it lets the draft save again.
    fireEvent.click(within(composer).getByRole("button", { name: "Remove plan.pdf" }));
    ctrlS(composer);
    expect(
      await within(composer).findByRole("button", { name: /^Saved To Drafts/ }),
    ).toBeInTheDocument();
  });

  it("says the saved copy is gone, with the file only it held marked, and saves as a new draft", async () => {
    const fake = await openServerMail();
    const id = storeDraftWithFile(fake, "With file");
    const composer = await editStoredDraft("With file");
    // Sent or discarded on another device: `savedCopyId not_found` and the kept file
    // `kept_file_missing`; nothing is saved.
    fake.removeDraftElsewhere(OWNER, id);
    write(composer, { body: "See the new plan" });
    ctrlS(composer);
    const alert = await within(composer).findByRole("alert");
    expect(alert).toHaveTextContent("A File Could Not Be Included");
    expect(within(composer).getByText("Removed From Drafts Elsewhere")).toBeInTheDocument();
    expect(fake.savedDrafts(OWNER).size).toBe(0);
    fireEvent.click(within(composer).getByRole("button", { name: "Remove plan.pdf" }));
    ctrlS(composer);
    await within(composer).findByRole("button", { name: /^Saved To Drafts/ });
    const saved = [...fake.savedDrafts(OWNER).values()];
    expect(saved.map((d) => d.text)).toEqual(["See the new plan"]);
    expect(saved[0]?.files).toEqual([]);
  });

  it("offers Open Original on a reopened reply", async () => {
    await openServerMail();
    const list = screen.getByRole("listbox", { name: "Conversations" });
    fireEvent.click(
      await within(list).findByRole("option", { name: /Welcome to the Test Mailbox/ }),
    );
    const reader = await screen.findByRole("article");
    fireEvent.click(within(reader).getAllByRole("button", { name: "Reply" })[0] as HTMLElement);
    const reply = await screen.findByRole("region", { name: /^Reply/ });
    write(reply, { body: "Thanks!" });
    ctrlS(reply);
    await within(reply).findByRole("button", { name: /^Saved To Drafts/ });
    fireEvent.click(within(reply).getByRole("button", { name: "Close" }));
    await waitFor(() => {
      expect(screen.queryByRole("region", { name: /^Reply/ })).toBeNull();
    });
    // Reopened from Drafts: the link line names the original, which opens from there.
    const nav = document.querySelector<HTMLElement>("nav[aria-label='Folders']") as HTMLElement;
    fireEvent.click(
      within(nav).getAllByRole("button", { name: /^Drafts/, hidden: true })[0] as HTMLElement,
    );
    const drafts = await screen.findByRole("listbox", { name: "Conversations" });
    fireEvent.click(await within(drafts).findByRole("option", { name: /^Draft,/ }));
    fireEvent.click(
      within(await screen.findByRole("article")).getByRole("button", { name: "Edit Draft" }),
    );
    const composer = await screen.findByRole("region", { name: /Welcome to the Test Mailbox/ });
    const line = within(composer).getByRole("note");
    expect(line).toHaveTextContent(/^Reply To/);
    fireEvent.click(within(line).getByRole("button", { name: "Open Original" }));
    const original = await screen.findByRole("alertdialog", { name: "Original Message" });
    // The reply answers the newest message, which is formatted (HTML) only.
    expect(
      await within(original).findByText(/The original message is formatted \(HTML\) only/),
    ).toBeInTheDocument();
  });

  it("signing out saves the open draft first, and asks only when that does not work", async () => {
    const fake = await openServerMail();
    const composer = await newMessage();
    write(composer, { subject: "Before leaving", body: "Text" });
    fake.nextDraftSaves.push("unavailable");
    fireEvent.click(screen.getByRole("button", { name: /^Account:/ }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Sign Out" }));
    const ask = await screen.findByRole("alertdialog", { name: "Draft Not Saved" });
    expect(ask).toHaveTextContent("“Before leaving”");
    expect(fake.exchanges.some((e) => e.path.includes("logout"))).toBe(false);
    fireEvent.click(within(ask).getByRole("button", { name: "Keep Writing" }));
    expect(screen.getByRole("region", { name: "New Message" })).toBeInTheDocument();
    // This time the save works: no question, and the draft is in Drafts.
    fireEvent.click(screen.getByRole("button", { name: /^Account:/ }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Sign Out" }));
    await waitFor(() => {
      expect(fake.exchanges.some((e) => e.path.includes("logout"))).toBe(true);
    });
    expect([...fake.savedDrafts(OWNER).values()].map((d) => d.subject)).toEqual(["Before leaving"]);
  });

  it("Sign Out Anyway leaves without the draft", async () => {
    const fake = await openServerMail();
    const composer = await newMessage();
    write(composer, { subject: "Left behind", body: "Text" });
    fake.nextDraftSaves.push("unavailable");
    fireEvent.click(screen.getByRole("button", { name: /^Account:/ }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Sign Out" }));
    const ask = await screen.findByRole("alertdialog", { name: "Draft Not Saved" });
    fireEvent.click(within(ask).getByRole("button", { name: "Sign Out Anyway" }));
    await waitFor(() => {
      expect(fake.exchanges.some((e) => e.path.includes("logout"))).toBe(true);
    });
  });
});

describe("a Drafts folder the person chose", () => {
  it("never offers Inbox, Sent, Trash, Junk or Archive, and asks for the folder chosen", async () => {
    const fake = await openServerMail({ noDraftsFolder: true, plainFolder: true });
    const composer = await newMessage();
    write(composer, { to: "bea@example.net", subject: "Chosen", body: "Text" });
    ctrlS(composer);
    fireEvent.click(await within(composer).findByRole("button", { name: "Choose A Folder" }));
    const select = await within(composer).findByRole("combobox", { name: "Folder For Drafts" });
    const offered = within(select)
      .getAllByRole("option")
      .map((o) => o.textContent);
    expect(offered).toEqual(["Choose A Folder", "Notes"]);
    fireEvent.change(select, { target: { value: "f9" } });
    fireEvent.click(within(composer).getByRole("button", { name: "Use This Folder" }));
    await waitFor(() => {
      expect(fake.sent("/mail/accounts/a1/drafts-folder")).toEqual([
        { action: "choose", folderId: "f9" },
      ]);
    });
  });

  it("works as the Drafts folder: saves there, lists, opens and saves again", async () => {
    const fake = await openServerMail({ noDraftsFolder: true, plainFolder: true });
    const composer = await newMessage();
    write(composer, { to: "bea@example.net", subject: "Chosen", body: "First text" });
    ctrlS(composer);
    fireEvent.click(await within(composer).findByRole("button", { name: "Choose A Folder" }));
    fireEvent.change(await within(composer).findByRole("combobox", { name: "Folder For Drafts" }), {
      target: { value: "f9" },
    });
    fireEvent.click(within(composer).getByRole("button", { name: "Use This Folder" }));
    // The details name the folder chosen, by its own name.
    fireEvent.click(await within(composer).findByRole("button", { name: /^Saved To Drafts/ }));
    const details = within(composer).getByRole("dialog", { name: "Draft Details" });
    expect(within(details).getByText("Notes", { selector: "dd" })).toBeInTheDocument();
    expect(within(details).queryByText("Drafts", { selector: "dd" })).toBeNull();
    fireEvent.click(within(details).getByRole("button", { name: "Close" }));
    fireEvent.click(within(composer).getByRole("button", { name: "Close" }));
    await waitFor(() => {
      expect(screen.queryByRole("region", { name: "New Message" })).toBeNull();
    });

    // Notes lists it as a draft, and Edit Draft opens it.
    openFolder(/^Notes/);
    const list = await screen.findByRole("listbox", { name: "Conversations" });
    const row = await within(list).findByRole("option", {
      name: /^Draft, To: bea@example\.net, Chosen/,
    });
    fireEvent.click(row);
    const reader = await screen.findByRole("article");
    expect(within(reader).getByText("Draft, Not Sent")).toBeInTheDocument();
    fireEvent.click(within(reader).getByRole("button", { name: "Edit Draft" }));
    const opened = await screen.findByRole("region", { name: "Chosen" });
    expect(within(opened).getByRole("textbox", { name: "Message Body" })).toHaveTextContent(
      "First text",
    );
    write(opened, { body: "Second text" });
    ctrlS(opened);
    await within(opened).findByRole("button", { name: /^Saved To Drafts/ });
    // Replaced in Notes: one draft, the newest text.
    const saved = [...fake.savedDrafts(OWNER).values()];
    expect(saved.map((d) => d.text)).toEqual(["Second text"]);
    const answers = fake.exchanges.filter((e) => e.path === "/mail/accounts/a1/drafts");
    expect(answers.at(-1)?.response).toMatchObject({ folderId: "f9", oldCopy: "removed" });
  });
});

describe("a draft changed or removed elsewhere", () => {
  it("saves a draft whose copy was removed elsewhere as a new one, and says so", async () => {
    const fake = await openServerMail();
    const composer = await newMessage();
    write(composer, { subject: "Plans", body: "Text" });
    ctrlS(composer);
    await within(composer).findByRole("button", { name: /^Saved To Drafts/ });
    fake.removeDraftElsewhere(OWNER, savedCopy(fake).messageId);
    write(composer, { body: "Text, changed" });
    ctrlS(composer);
    expect(await within(composer).findByText("Removed From Drafts Elsewhere")).toBeInTheDocument();
    expect(within(composer).queryByRole("button", { name: "Open The Other Copy" })).toBeNull();
    expect([...fake.savedDrafts(OWNER).values()].map((d) => d.text)).toEqual(["Text, changed"]);
  });

  it("keeps both copies when another tab saved a newer one, and Keep Both leaves them", async () => {
    const fake = await openServerMail();
    const composer = await newMessage();
    write(composer, { subject: "Plans", body: "Text from here" });
    ctrlS(composer);
    await within(composer).findByRole("button", { name: /^Saved To Drafts/ });
    const mine = savedCopy(fake);
    const other = await saveFromElsewhere(fake, {
      ...(mine.draftId === null ? {} : { draftId: mine.draftId }),
      savedCopyId: mine.messageId,
      text: "Text from another tab",
    });
    write(composer, { body: "Text from here, changed" });
    ctrlS(composer);
    // Round two's banner (drafts round two has its own tests in draftsRoundTwo.test.tsx).
    expect(
      await within(composer).findByText("This Draft Changed On Another Device"),
    ).toBeInTheDocument();
    // Both are in Drafts; this one is a separate draft now.
    const saved = [...fake.savedDrafts(OWNER).values()];
    expect(saved.map((d) => d.text).sort()).toEqual([
      "Text from another tab",
      "Text from here, changed",
    ]);
    expect(new Set(saved.map((d) => d.draftId)).size).toBe(2);
    fireEvent.click(within(composer).getByRole("button", { name: "Keep Both" }));
    await waitFor(() => {
      expect(within(composer).queryByText("This Draft Changed On Another Device")).toBeNull();
    });
    expect(fake.savedDrafts(OWNER).size).toBe(2);
    expect(fake.exchanges.some((e) => e.path.endsWith("/draft/choose"))).toBe(false);
    expect(other.messageId).toMatch(/^m-draft-/);
  });
});

describe("a draft that was sent", () => {
  /** Writes and saves a draft to Bea, then sends it. */
  async function saveAndSend() {
    const composer = await newMessage();
    write(composer, { to: "bea@example.net", subject: "Plans", body: "Text" });
    ctrlS(composer);
    await within(composer).findByRole("button", { name: /^Saved To Drafts/ });
    await limitsLoaded(composer);
    fireEvent.click(within(composer).getByRole("button", { name: "Send" }));
  }

  it("not removed yet: says so after Send, and tags the row Sent · Removing", async () => {
    const fake = await openServerMail();
    fake.draftRemovalTrouble = true;
    await saveAndSend();
    const toast = (await screen.findByText("Message Sent")).closest(".toast") as HTMLElement;
    expect(toast).toHaveTextContent(
      "Its draft could not be removed from Drafts yet; WeMailIt tries again at the next sync.",
    );
    openDraftsFolder();
    const list = await screen.findByRole("listbox", { name: "Conversations" });
    const row = await within(list).findByRole("option", {
      name: /^Draft, Sent · Removing, To: bea@example\.net, Plans/,
    });
    expect(within(row).getByText("Sent · Removing")).toHaveClass("tag-sent");
    fireEvent.click(row);
    const reader = await screen.findByRole("article");
    expect(within(reader).getByText("Sent · Removing From Drafts")).toBeInTheDocument();
  });

  it("copy in Sent failed: the draft is kept, in its row and above it", async () => {
    const fake = await openServerMail();
    fake.sentCopyMode = "failed";
    await saveAndSend();
    const toast = (await screen.findByText("Message Sent, Copy Not Confirmed")).closest(
      ".toast",
    ) as HTMLElement;
    expect(toast).toHaveTextContent(
      "Its draft stays in Drafts as your copy, marked Sent · Kept Here.",
    );
    openDraftsFolder();
    const list = await screen.findByRole("listbox", { name: "Conversations" });
    const row = await within(list).findByRole("option", {
      name: /^Draft, Sent · Kept Here, To: bea@example\.net, Plans/,
    });
    expect(within(row).getByText("Sent · Kept Here")).toHaveClass("tag-warn");
    fireEvent.click(row);
    const reader = await screen.findByRole("article");
    expect(within(reader).getByText("Sent, But The Copy In Sent Is Missing")).toBeInTheDocument();
    // Round two: Save To Sent (its states are in draftsRoundTwo.test.tsx).
    expect(within(reader).getByRole("button", { name: "Save To Sent" })).toBeInTheDocument();
  });
});

describe("a reply saved as a draft", () => {
  it("is already open: Go To It brings the reply composer forward", async () => {
    await openServerMail();
    const list = screen.getByRole("listbox", { name: "Conversations" });
    fireEvent.click(
      await within(list).findByRole("option", { name: /Welcome to the Test Mailbox/ }),
    );
    const reader = await screen.findByRole("article");
    fireEvent.click(within(reader).getAllByRole("button", { name: "Reply" })[0] as HTMLElement);
    const reply = await screen.findByRole("region", { name: /^Reply/ });
    write(reply, { body: "Thanks!" });
    ctrlS(reply);
    await within(reply).findByRole("button", { name: /^Saved To Drafts/ });

    // In a window this narrow the folders are hidden while writing; they are still there.
    const nav = document.querySelector<HTMLElement>("nav[aria-label='Folders']") as HTMLElement;
    fireEvent.click(
      within(nav).getAllByRole("button", { name: /^Drafts/, hidden: true })[0] as HTMLElement,
    );
    const drafts = await screen.findByRole("listbox", { name: "Conversations" });
    fireEvent.click(await within(drafts).findByRole("option", { name: /^Draft,/ }));
    const preview = await screen.findByRole("article");
    fireEvent.click(within(preview).getByRole("button", { name: "Edit Draft" }));
    expect(await within(preview).findByText("This Draft Is Already Open")).toBeInTheDocument();
    fireEvent.click(within(preview).getByRole("button", { name: "Go To It" }));
    // The reply composer, not a New Message one.
    const window = await screen.findByRole("dialog", { name: /— WeMailIt$/ });
    const composer = within(window).getByRole("region", { name: /^Reply/ });
    expect(within(composer).getByRole("textbox", { name: "Message Body" })).toHaveTextContent(
      "Thanks!",
    );
    expect(screen.queryByRole("region", { name: "New Message" })).toBeNull();
  });
});
