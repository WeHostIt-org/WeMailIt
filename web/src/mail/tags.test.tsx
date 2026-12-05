import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import type { Conversation, Tag } from "./model.ts";
import { ServerMailSource } from "./serverSource.ts";
import { TagFilter } from "./TagFilter.tsx";
import { TagPicker } from "./TagPicker.tsx";
import { tagHeading, tagStates } from "./tagStates.ts";
import { planTagUndo, tagTitle, taggingTitle } from "./undo.ts";

const TAGS: Tag[] = [
  { id: "t1", name: "Finance", color: "blue", conversationCount: 3 },
  { id: "t2", name: "Project Harbor", color: "cyan", conversationCount: 1 },
  { id: "t3", name: "Later", color: "grey", conversationCount: 0 },
];

const conv = (id: string, tagIds: string[]) => ({ id, tagIds }) as unknown as Conversation;

function picker(extra: Partial<Parameters<typeof TagPicker>[0]> = {}) {
  const onToggle = vi.fn();
  const onClose = vi.fn();
  const onCreate = vi.fn();
  const states = tagStates(TAGS, [conv("a", ["t1"]), conv("b", ["t1", "t2"])]);
  render(
    <TagPicker
      at={{ x: 0, y: 0 }}
      tags={TAGS}
      states={states}
      count={2}
      where="Messages in Inbox"
      maxTags={20}
      maxNameLength={40}
      onToggle={onToggle}
      onCreate={onCreate}
      onClose={onClose}
      {...extra}
    />,
  );
  return { onToggle, onClose, onCreate, field: screen.getByRole("combobox") };
}

describe("a tag's state over the chosen conversations", () => {
  it("is on, on some or off", () => {
    const states = tagStates(TAGS, [conv("a", ["t1"]), conv("b", ["t1", "t2"])]);
    expect(states.get("t1")).toBe("on");
    expect(states.get("t2")).toBe("mixed");
    expect(states.get("t3")).toBe("off");
    expect(tagHeading(1)).toBe("Tag 1 Conversation");
    expect(tagHeading(3)).toBe("Tag 3 Conversations");
  });
});

describe("the tag popover (view 1)", () => {
  it("opens with the focus in its field and says each tag's state", () => {
    const { field } = picker();
    expect(field).toHaveFocus();
    expect(screen.getByRole("dialog", { name: /Tag 2 Conversations/ })).toBeInTheDocument();
    expect(screen.getByRole("option", { name: "Finance, on" })).toBeInTheDocument();
    expect(
      screen.getByRole("option", { name: "Project Harbor, on some of the 2 conversations" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("option", { name: "Later, off" })).toBeInTheDocument();
  });

  it("Enter turns the highlighted tag off and closes; Down moves", () => {
    const { field, onToggle } = picker();
    fireEvent.keyDown(field, { key: "Enter" });
    expect(onToggle).toHaveBeenLastCalledWith(TAGS[0], false, false);
    fireEvent.keyDown(field, { key: "ArrowDown" });
    fireEvent.keyDown(field, { key: "Enter" });
    // On some: Enter puts it on all of them.
    expect(onToggle).toHaveBeenLastCalledWith(TAGS[1], true, false);
  });

  it("1 to 9 and Space keep the list open", () => {
    const { field, onToggle } = picker();
    fireEvent.keyDown(field, { key: "3" });
    expect(onToggle).toHaveBeenLastCalledWith(TAGS[2], true, true);
    fireEvent.keyDown(field, { key: " " });
    expect(onToggle).toHaveBeenLastCalledWith(TAGS[0], false, true);
  });

  it("typing finds a tag or offers Create Tag, and Escape closes", () => {
    const { field, onCreate, onClose } = picker();
    fireEvent.change(field, { target: { value: "Board" } });
    expect(screen.queryByRole("option", { name: /Finance/ })).toBeNull();
    fireEvent.keyDown(field, { key: "Enter" });
    expect(onCreate).toHaveBeenCalledWith("Board");
    fireEvent.keyDown(field, { key: "Escape" });
    expect(onClose).toHaveBeenCalledWith(true);
  });

  it("greys a tag the folder does not accept and Create at 20 tags", () => {
    picker({ notAccepted: new Set(["t3"]), maxTags: 3 });
    expect(
      screen.getByRole("option", { name: "Later, off, not accepted in this folder" }),
    ).toBeDisabled();
    fireEvent.change(screen.getByRole("combobox"), { target: { value: "New One" } });
    expect(screen.getByRole("option", { name: /Create Tag/ })).toBeDisabled();
    expect(screen.getByText("3 Tags Is The Most")).toBeInTheDocument();
  });
});

describe("the Tag filter chip (view 3)", () => {
  it("offers one tag at a time and clears with its ×", () => {
    const onChoose = vi.fn();
    const onOpen = vi.fn();
    const { rerender } = render(
      <TagFilter
        tags={TAGS}
        chosen={null}
        open={false}
        onOpen={onOpen}
        onClose={vi.fn()}
        onChoose={onChoose}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Tag" }));
    expect(onOpen).toHaveBeenCalled();
    rerender(
      <TagFilter
        tags={TAGS}
        chosen={null}
        open
        onOpen={onOpen}
        onClose={vi.fn()}
        onChoose={onChoose}
      />,
    );
    fireEvent.click(screen.getByRole("option", { name: "Finance" }));
    expect(onChoose).toHaveBeenLastCalledWith("t1");
    rerender(
      <TagFilter
        tags={TAGS}
        chosen="t1"
        open={false}
        onOpen={onOpen}
        onClose={vi.fn()}
        onChoose={onChoose}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Tag Filter: Finance. Clear" }));
    expect(onChoose).toHaveBeenLastCalledWith(null);
  });
});

describe("the note's words", () => {
  it("say what was tagged", () => {
    expect(tagTitle("Finance", 3, true)).toBe("Finance Added To 3 Conversations.");
    expect(tagTitle("Board", 1, true, true)).toBe("New Tag Board Added To 1 Conversation.");
    expect(tagTitle("Finance", 2, false)).toBe("Finance Taken Off 2 Conversations.");
    expect(taggingTitle("Finance", 3, true)).toBe("Adding Finance To 3 Conversations…");
  });
});

describe("tagging through the server", () => {
  it("adds a tag by id, shows it on the row, and Undo takes it off the same messages", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    const accountId = (await fake.mail.accounts())[0]?.id ?? "";
    await fake.mail.syncAccount(accountId);
    const made = await fake.mail.createTag?.("Finance", "blue");
    const tagId = made?.tagId ?? "";

    const source = new ServerMailSource(fake.mail, null);
    if (!source.setTag) throw new Error("the server source tags");
    const overview = await source.getOverview();
    expect(overview.tags.map((t) => t.name)).toEqual(["Finance"]);
    expect(overview.tags[0]?.keyword).toBe("finance");
    const inbox = overview.folders.find((f) => f.role === "inbox");
    if (!inbox) throw new Error("an inbox");
    const query = { view: { kind: "folder", folderId: inbox.id }, filter: "all", sort: "newest" };
    const before = await source.listConversations(query as never);
    const first = before[0];
    if (!first) throw new Error("mail in the inbox");
    expect(first.tagIds).toEqual([]);

    const outcome = await source.setTag(
      { folderId: inbox.id, conversationIds: [first.id] },
      tagId,
      true,
    );
    expect(outcome.done).toBeGreaterThan(0);
    const after = await source.listConversations(query as never);
    expect(after.find((c) => c.id === first.id)?.tagIds).toEqual([tagId]);
    // The tag's own list holds it.
    const own = await source.listConversations({
      view: { kind: "tag", tagId },
      filter: "all",
      sort: "newest",
    });
    expect(own.map((c) => c.id)).toContain(first.id);

    const plan = planTagUndo(
      [{ folderId: inbox.id, conversationIds: [first.id], outcome }],
      tagId,
      true,
      new Map([[first.id, false]]),
    );
    expect(plan?.kind).toBe("tags");
    const request = plan?.requests[0];
    if (request?.kind !== "tags") throw new Error("a tag request");
    expect(request.add).toBe(false);
    await source.setTag(
      {
        folderId: request.folderId,
        conversationIds: request.conversationIds,
        messageIds: request.messageIds,
      },
      request.tagId,
      request.add,
    );
    const undone = await source.listConversations(query as never);
    expect(undone.find((c) => c.id === first.id)?.tagIds).toEqual([]);
  });
});
