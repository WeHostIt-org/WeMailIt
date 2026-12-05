import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { TagsPage } from "./TagsPage.tsx";
import {
  keywordPreview,
  nameProblem,
  tagEverywhere,
  takenOffMail,
  tagsClient,
  type TagsClient,
} from "./tagsModel.ts";

beforeEach(() => {
  takenOffMail.clear();
});

async function signedIn() {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  const accountId = (await fake.mail.accounts())[0]?.id ?? "";
  await fake.mail.syncAccount(accountId);
  const client = tagsClient(fake.mail);
  if (!client) throw new Error("the fake server has tags");
  return { fake, client, accountId };
}

/** Finance on every conversation in the Inbox; `keywordsIn` reads the Inbox's keywords. */
async function taggedInbox() {
  const { fake, client, accountId } = await signedIn();
  const made = await client.createTag("Finance", "blue");
  const tagId = made.tagId ?? "";
  const inbox = (await fake.mail.folders(accountId)).find((f) => f.role === "inbox")?.id ?? "";
  const rows = (await fake.mail.conversations(inbox, { offset: 0, limit: 50 })).items;
  await client.tagMail(inbox, { conversationIds: rows.map((c) => c.id), tagId, add: true });
  const keywordsIn = async () =>
    (await fake.mail.conversations(inbox, { offset: 0, limit: 50 })).items.map((c) =>
      [...(c.keywords ?? [])].sort().join(" "),
    );
  return { fake, client, inbox, tagId, keywordsIn };
}

describe("taking a tag off everywhere", () => {
  it("stops before the next batch once the page is left", async () => {
    const tagMail = vi.fn<TagsClient["tagMail"]>();
    const controller = new AbortController();
    controller.abort();
    const run = await tagEverywhere(
      { tagMail },
      "t1",
      false,
      [{ folderId: "f1", accountId: "a1", messageIds: ["m1"] }],
      { signal: controller.signal },
    );
    expect(run).toEqual({ done: 0, failed: 0, changed: [], aborted: true });
    expect(tagMail).not.toHaveBeenCalled();
  });

  it("remembers only the messages that had the tag and lost it", async () => {
    const tagMail = vi.fn<TagsClient["tagMail"]>().mockResolvedValue({
      folderId: "f1",
      done: 2,
      failed: 1,
      unknown: 0,
      results: [
        { messageId: "m1", outcome: "done", wasTagged: true },
        { messageId: "m2", outcome: "done", wasTagged: false },
        { messageId: "m3", outcome: "failed", wasTagged: true },
      ],
    });
    const run = await tagEverywhere({ tagMail }, "t1", false, [
      { folderId: "f1", accountId: "a1", messageIds: ["m1", "m2", "m3"] },
    ]);
    expect(run.changed).toEqual([{ folderId: "f1", accountId: "a1", messageIds: ["m1"] }]);
    expect(run.failed).toBe(1);
  });
});

describe("the tag form's checks", () => {
  it("say what is wrong with a name", () => {
    expect(nameProblem("  ", 40)).toBe("Give the tag a name.");
    expect(nameProblem("a\nb", 40)).toBe("Use letters, numbers, spaces and punctuation.");
    expect(nameProblem("x".repeat(50), 40)).toBe("Use at most 40 characters (this has 50).");
    expect(nameProblem("Board Minutes", 40)).toBeNull();
  });

  it("preview the keyword of a plain name only", () => {
    expect(keywordPreview("Board Minutes")).toBe("board_minutes");
    expect(keywordPreview("Größe")).toBeNull();
    expect(keywordPreview(" ")).toBeNull();
  });
});

describe("Settings → Tags (view 5)", () => {
  it("starts empty with the five common tags, then lists them", async () => {
    const { client } = await signedIn();
    render(<TagsPage client={client} />);
    expect(screen.getByText("Loading your tags…")).toBeInTheDocument();
    expect(await screen.findByRole("heading", { name: "No Tags Yet" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Add The Five Common Tags" }));
    expect(await screen.findByText("5 Common Tags Added.")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: /Your Tags\s*5 of 20/ })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Rename To Do" })).toBeInTheDocument();
  });

  it("creates a tag, refuses a name already used and renames without changing the keyword", async () => {
    const { client } = await signedIn();
    await client.createTag("Finance", "blue");
    render(<TagsPage client={client} />);
    fireEvent.click(await screen.findByRole("button", { name: "New Tag" }));
    const name = screen.getByRole("textbox", { name: "Name" });
    expect(name).toHaveFocus();
    fireEvent.change(name, { target: { value: "Board Minutes" } });
    expect(screen.getByText("board_minutes")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("radio", { name: "Green" }));
    fireEvent.click(screen.getByRole("button", { name: "Create Tag" }));
    expect(await screen.findByText("Board Minutes Created.")).toBeInTheDocument();
    expect((await client.tags()).tags.find((t) => t.name === "Board Minutes")?.color).toBe("green");

    fireEvent.click(screen.getByRole("button", { name: "New Tag" }));
    fireEvent.change(screen.getByRole("textbox", { name: "Name" }), {
      target: { value: "finance" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Create Tag" }));
    const name2 = screen.getByRole("textbox", { name: "Name" });
    await waitFor(() => {
      expect(name2).toHaveAttribute("aria-invalid", "true");
    });
    expect(
      screen.getByText(
        "You already have a tag called Finance (upper and lower case do not count).",
      ),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    fireEvent.click(screen.getByRole("button", { name: "Rename Finance" }));
    fireEvent.change(screen.getByRole("textbox", { name: "Name" }), {
      target: { value: "Money" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Money Saved.")).toBeInTheDocument();
    const money = (await client.tags()).tags.find((t) => t.name === "Money");
    expect(money?.keyword).toBe("finance");
  });

  it("removes a tag with Keep It On The Mail chosen, keeps it 30 days, and restores it", async () => {
    const { client } = await signedIn();
    const made = await client.createTag("Finance", "blue");
    render(<TagsPage client={client} />);
    fireEvent.click(await screen.findByRole("button", { name: "Remove Finance From List" }));
    const dialog = screen.getByRole("alertdialog", { name: "Remove Finance From Your Tags?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove From List" }));
    expect(await screen.findByText("Finance Removed From Your Tags.")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Recently Removed" })).toBeInTheDocument();
    expect((await client.tags()).recentlyRemoved.map((t) => t.id)).toEqual([made.tagId]);
    fireEvent.click(screen.getByRole("button", { name: "Restore Finance" }));
    expect(await screen.findByText("Finance Is Back In Your Tags.")).toBeInTheDocument();
    expect((await client.tags()).tags.map((t) => t.name)).toEqual(["Finance"]);
  });

  it("asks what happens to tagged mail, Keep It On The Mail first, and can take it off", async () => {
    const { fake, client, accountId } = await signedIn();
    const made = await client.createTag("Finance", "blue");
    const tagId = made.tagId ?? "";
    const inbox = (await fake.mail.folders(accountId)).find((f) => f.role === "inbox")?.id ?? "";
    const first = (await fake.mail.conversations(inbox, { offset: 0, limit: 5 })).items[0];
    await client.tagMail(inbox, { conversationIds: [first?.id ?? ""], tagId, add: true });
    render(<TagsPage client={client} />);
    fireEvent.click(await screen.findByRole("button", { name: "Remove Finance From List" }));
    const dialog = screen.getByRole("alertdialog");
    const keep = within(dialog).getByRole("radio", { name: /Keep It On The Mail/ });
    expect(keep).toBeChecked();
    fireEvent.click(within(dialog).getByRole("radio", { name: /Also Take It Off 1 Conversation/ }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove And Take Off" }));
    expect(await screen.findByText(/Finance Removed And Taken Off/)).toBeInTheDocument();
    const row = (await fake.mail.conversations(inbox, { offset: 0, limit: 5 })).items.find(
      (c) => c.id === first?.id,
    );
    expect(row?.keywords ?? []).not.toContain("finance");
    expect((await client.tags()).recentlyRemoved.map((t) => t.id)).toEqual([tagId]);
  });

  it("goes on while the server says there is more, and Undo puts it back on the same mail", async () => {
    const { fake, client, keywordsIn } = await taggedInbox();
    const before = await keywordsIn();
    fake.tagPlacesLimit = 1;
    render(<TagsPage client={client} />);
    fireEvent.click(await screen.findByRole("button", { name: "Remove Finance From List" }));
    const dialog = screen.getByRole("alertdialog");
    fireEvent.click(within(dialog).getByRole("radio", { name: /Also Take It Off/ }));
    // The counts come from where the take-off goes (Junk included).
    await waitFor(() => {
      expect(fake.exchanges.some((e) => e.path.endsWith("/places"))).toBe(true);
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove And Take Off" }));
    expect(
      await screen.findByText(/^Finance Removed And Taken Off \d+ Messages?\.$/),
    ).toBeVisible();
    expect(fake.exchanges.filter((e) => e.path.endsWith("/places")).length).toBeGreaterThan(2);
    expect((await keywordsIn()).every((k) => !k.includes("finance"))).toBe(true);
    expect((await client.tags()).tags).toEqual([]);

    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(await screen.findByText(/^Finance Is Back In Your Tags And On/)).toBeVisible();
    expect(await keywordsIn()).toEqual(before);
    expect((await client.tags()).tags.map((t) => t.name)).toEqual(["Finance"]);
  });

  it("keeps the tag listed and says how much is left when a part fails", async () => {
    const { fake, client, keywordsIn } = await taggedInbox();
    fake.tagPlacesLimit = 1;
    const real = client.tagMail.bind(client);
    const tagMail = vi
      .fn<TagsClient["tagMail"]>(real)
      .mockImplementationOnce(real)
      .mockRejectedValueOnce(new Error("The mail server cannot be reached right now."));
    render(<TagsPage client={{ ...client, tagMail }} />);
    fireEvent.click(await screen.findByRole("button", { name: "Remove Finance From List" }));
    const dialog = screen.getByRole("alertdialog");
    fireEvent.click(within(dialog).getByRole("radio", { name: /Also Take It Off/ }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove And Take Off" }));
    expect(await screen.findByText(/^Finance Is Still On \d+ Messages?\.$/)).toBeVisible();
    expect(screen.getByText(/The tag stays in your list/)).toBeVisible();
    expect((await client.tags()).tags.map((t) => t.name)).toEqual(["Finance"]);
    expect((await keywordsIn()).some((k) => k.includes("finance"))).toBe(true);
  });

  it("Restore offers to put the tag back on the mail it was taken off", async () => {
    const { client, keywordsIn } = await taggedInbox();
    const before = await keywordsIn();
    render(<TagsPage client={client} />);
    fireEvent.click(await screen.findByRole("button", { name: "Remove Finance From List" }));
    const dialog = screen.getByRole("alertdialog");
    fireEvent.click(within(dialog).getByRole("radio", { name: /Also Take It Off/ }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove And Take Off" }));
    expect(await screen.findByText(/^Finance Removed And Taken Off/)).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Restore Finance" }));
    expect(await screen.findByText("Finance Is Back In Your Tags.")).toBeVisible();
    expect((await keywordsIn()).every((k) => !k.includes("finance"))).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: /^Put It Back On \d+ Messages?$/ }));
    expect(await screen.findByText(/^Finance Is Back In Your Tags And On/)).toBeVisible();
    expect(await keywordsIn()).toEqual(before);
  });

  it("says when the list cannot be loaded and tries again", async () => {
    const tags = vi
      .fn<TagsClient["tags"]>()
      .mockRejectedValueOnce(new Error("The WeMailIt server cannot be reached right now."))
      .mockResolvedValue({
        tags: [],
        recentlyRemoved: [],
        found: [],
        maxTags: 20,
        maxNameLength: 40,
      });
    const client = { tags } as unknown as TagsClient;
    render(<TagsPage client={client} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Cannot Load Your Tags");
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(await screen.findByRole("heading", { name: "No Tags Yet" })).toBeInTheDocument();
  });
});
