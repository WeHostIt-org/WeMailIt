/**
 * The tag list's Read-Only Folder state (design/mockups/tags.html, view 1): in a folder the
 * mail server opens read-only, Tag is greyed with the reason as its tooltip and the reason
 * shows in a muted strip; the right-click menu, the More menus, the phone's sheet, the T
 * key and the chips under the subject change nothing there. A choice across writable and
 * read-only folders is not blocked: the read-only folders' part is refused with the reason
 * (view 4, Partly Done).
 */
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { FOLDER_READ_ONLY } from "../api/http.ts";
import { fakeWindow, restoreWindow } from "../test/media.ts";
import { renderApp } from "../test/renderApp.tsx";

beforeAll(() => {
  // jsdom has no layout.
  Element.prototype.scrollIntoView = () => undefined;
});

afterEach(() => {
  restoreWindow();
});

const list = () => screen.getByRole("listbox", { name: "Conversations" });
const row = (name: RegExp) => within(list()).getByRole("option", { name });
const reader = () => screen.getByRole("article");
const action = (name: string) => within(reader()).getByRole("button", { name });
const folders = () => screen.getByRole("navigation", { name: "Folders" });
/** Where each fake's exchanges made by the window begin (after the set-up's own). */
const madeBySetUp = new WeakMap<FakeServer, number>();
/** The tag changes the window sent. */
const tagPosts = (fake: FakeServer) =>
  fake.exchanges
    .slice(madeBySetUp.get(fake) ?? 0)
    .filter(
      (e) => e.method === "POST" && e.path.startsWith("/mail/folders/") && e.path.endsWith("/tags"),
    );

/** Ada's mail on the fake, with Finance on the Inbox's first conversation. */
async function mailWithFinance() {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  const tagId = (await fake.mail.createTag?.("Finance", "blue"))?.tagId ?? "";
  await fake.mail.tagMail?.("f1", { conversationIds: ["c1"], tagId, add: true });
  return { fake, tagId };
}

async function showServerMail(fake: FakeServer) {
  madeBySetUp.set(fake, fake.exchanges.length);
  await renderApp({ source: "server", clients: fake });
  await screen.findByRole("option", { name: /Welcome to the Test Mailbox/ });
}

describe("a folder the mail server opens read-only", () => {
  it("greys Tag with the reason and shows it in a muted strip", async () => {
    const { fake } = await mailWithFinance();
    fake.readOnlyFolders.add("f1");
    await showServerMail(fake);

    await waitFor(() => {
      expect(action("Tag")).toHaveAttribute("aria-disabled", "true");
    });
    expect(action("Tag")).toHaveAttribute("title", FOLDER_READ_ONLY);
    expect(action("Tag")).toHaveAccessibleDescription(FOLDER_READ_ONLY);
    const strip = within(reader()).getByRole("note");
    expect(strip).toHaveTextContent(FOLDER_READ_ONLY);
    expect(strip).toHaveClass("is-muted");
    // Nothing to dismiss: the state stays while the folder is read-only.
    expect(within(strip).queryByRole("button")).toBeNull();
    expect(within(reader()).queryByRole("alert")).toBeNull();

    // Pressing it opens nothing.
    fireEvent.click(action("Tag"));
    expect(screen.queryByRole("combobox")).toBeNull();
    expect(tagPosts(fake)).toHaveLength(0);
  });

  it("keeps the chips but without × and Add Tag", async () => {
    const { fake } = await mailWithFinance();
    fake.readOnlyFolders.add("f1");
    await showServerMail(fake);
    await waitFor(() => {
      expect(action("Tag")).toHaveAttribute("aria-disabled", "true");
    });
    const tags = within(reader()).getByRole("list", { name: "Tags" });
    expect(within(tags).getByText("Finance")).toBeInTheDocument();
    expect(within(reader()).queryByRole("button", { name: "Remove Tag Finance" })).toBeNull();
    expect(within(reader()).queryByRole("button", { name: /Add Tag/ })).toBeNull();
  });

  it("the T key and the right-click menu's Tag… change nothing", async () => {
    const { fake } = await mailWithFinance();
    fake.readOnlyFolders.add("f1");
    await showServerMail(fake);
    const welcome = row(/Welcome to the Test Mailbox/);
    fireEvent.click(welcome);
    await waitFor(() => {
      expect(action("Tag")).toHaveAttribute("aria-disabled", "true");
    });

    fireEvent.keyDown(welcome, { key: "t", code: "KeyT" });
    expect(screen.queryByRole("combobox")).toBeNull();

    fireEvent.contextMenu(welcome);
    const menu = await screen.findByRole("menu");
    const tag = within(menu).getByRole("menuitem", { name: "Tag…" });
    expect(tag).toBeDisabled();
    expect(tag).toHaveAttribute("title", FOLDER_READ_ONLY);
    // The other actions are not this state's: they stay as they are.
    expect(within(menu).getByRole("menuitem", { name: "Archive" })).toBeEnabled();
    expect(tagPosts(fake)).toHaveLength(0);
  });

  it("a writable folder keeps Tag as it is, without the strip", async () => {
    const { fake } = await mailWithFinance();
    await showServerMail(fake);
    await waitFor(() => {
      expect(fake.exchanges.some((e) => e.path === "/mail/folders/f1/tag-rules")).toBe(true);
    });
    expect(action("Tag")).not.toHaveAttribute("aria-disabled");
    expect(within(reader()).queryByRole("note")).toBeNull();
    expect(within(reader()).getByRole("button", { name: "Remove Tag Finance" })).toBeEnabled();
    fireEvent.click(action("Tag"));
    expect(await screen.findByRole("combobox")).toBeInTheDocument();
  });

  it("found read-only only when a change is refused: says why, then greys Tag", async () => {
    const { fake } = await mailWithFinance();
    await showServerMail(fake);
    await waitFor(() => {
      expect(fake.exchanges.some((e) => e.path === "/mail/folders/f1/tag-rules")).toBe(true);
    });
    fireEvent.click(action("Tag"));
    const field = await screen.findByRole("combobox");
    // The folder became read-only since WeMailIt last looked.
    fake.readOnlyFolders.add("f1");
    fireEvent.keyDown(field, { key: "Enter" });

    expect(await within(reader()).findByRole("alert")).toHaveTextContent(
      `Cannot take Finance off this conversation: ${FOLDER_READ_ONLY}`,
    );
    expect(tagPosts(fake).map((e) => e.status)).toEqual([422]);
    // The chip is back: nothing changed.
    expect(within(reader()).getByRole("list", { name: "Tags" })).toHaveTextContent("Finance");
    await waitFor(() => {
      expect(action("Tag")).toHaveAttribute("aria-disabled", "true");
    });
    expect(within(reader()).getByRole("note")).toHaveTextContent(FOLDER_READ_ONLY);
  });
});

describe("a choice across a writable and a read-only folder", () => {
  it("is not blocked; the read-only folder's part is refused with the reason", async () => {
    const { fake, tagId } = await mailWithFinance();
    // The second conversation moves to Archive and gets Finance there too.
    await fake.mail.moveMessages("f1", { conversationIds: ["c2"], targetFolderId: "f3" });
    const archived = (await fake.mail.conversations("f3", { offset: 0, limit: 50 })).items;
    const inArchive = archived[0]?.id ?? "";
    await fake.mail.tagMail?.("f3", { conversationIds: [inArchive], tagId, add: true });
    fake.readOnlyFolders.add("f3");
    await showServerMail(fake);

    // Finance's own list (the folder pane's Tags) holds both.
    fireEvent.click(within(folders()).getByRole("button", { name: /^Finance/ }));
    await waitFor(() => {
      expect(within(list()).getAllByRole("option")).toHaveLength(2);
    });
    const [first, second] = within(list()).getAllByRole("option");
    if (!first || !second) throw new Error("two rows");
    fireEvent.click(first);
    fireEvent.click(second, { ctrlKey: true });
    await waitFor(() => {
      expect(fake.exchanges.some((e) => e.path === "/mail/folders/f3/tag-rules")).toBe(true);
    });
    await waitFor(() => {
      expect(fake.exchanges.some((e) => e.path === "/mail/folders/f1/tag-rules")).toBe(true);
    });
    expect(action("Tag")).not.toHaveAttribute("aria-disabled");
    expect(within(reader()).queryByRole("note")).toBeNull();

    fireEvent.click(action("Tag"));
    const field = await screen.findByRole("combobox");
    fireEvent.keyDown(field, { key: "Enter" });
    expect(await within(reader()).findByRole("alert")).toHaveTextContent(FOLDER_READ_ONLY);
    const sent = tagPosts(fake).map((e) => [e.path, e.status]);
    expect(sent).toContainEqual(["/mail/folders/f1/tags", 200]);
    expect(sent).toContainEqual(["/mail/folders/f3/tags", 422]);
  });
});

describe("the phone's More sheet in a read-only folder", () => {
  it("shows Tag greyed with the reason", async () => {
    fakeWindow({ width: 390, coarse: true });
    const { fake } = await mailWithFinance();
    fake.readOnlyFolders.add("f1");
    madeBySetUp.set(fake, fake.exchanges.length);
    await renderApp({ source: "server", clients: fake });
    await screen.findByRole("listbox", { name: "Conversations" });
    fireEvent.click(row(/Welcome to the Test Mailbox/));
    const article = await screen.findByRole("article");
    await waitFor(() => {
      expect(within(article).getByRole("note")).toHaveTextContent(FOLDER_READ_ONLY);
    });
    fireEvent.click(within(article).getByRole("button", { name: "More" }));
    const more = await screen.findByRole("dialog", { name: /Welcome to the Test Mailbox/ });
    const tag = within(more).getByRole("button", { name: /^Tag/ });
    expect(tag).toHaveAttribute("aria-disabled", "true");
    expect(tag).toHaveAttribute("title", FOLDER_READ_ONLY);
    fireEvent.click(tag);
    expect(screen.queryByRole("combobox")).toBeNull();
    expect(tagPosts(fake)).toHaveLength(0);
  });
});
