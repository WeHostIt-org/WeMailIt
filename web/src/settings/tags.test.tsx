import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { TagsPage } from "./TagsPage.tsx";
import { keywordPreview, nameProblem, tagsClient, type TagsClient } from "./tagsModel.ts";

async function signedIn() {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  const accountId = (await fake.mail.accounts())[0]?.id ?? "";
  await fake.mail.syncAccount(accountId);
  const client = tagsClient(fake.mail);
  if (!client) throw new Error("the fake server has tags");
  return { fake, client, accountId };
}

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
