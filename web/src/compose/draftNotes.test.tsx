// What the composer and the send result say about drafts elsewhere (drafts.html, views 3
// and 7): the keep-both note of round one, and what became of a sent draft.

import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import type { DraftRemoval } from "./composeState.ts";
import { ElsewhereNote } from "./DraftParts.tsx";
import { SentToast } from "./SendResults.tsx";

describe("the note about a copy elsewhere", () => {
  it("offers Open The Other Copy when the server named it", () => {
    const open = vi.fn();
    render(<ElsewhereNote note="newer" onOpenOther={open} onDismiss={vi.fn()} />);
    expect(screen.getByText("A Newer Copy Was Found")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Open The Other Copy" }));
    expect(open).toHaveBeenCalledTimes(1);
  });

  it("shows without the action when the other copy is not known", () => {
    render(<ElsewhereNote note="newer" onOpenOther={null} onDismiss={vi.fn()} />);
    expect(screen.getByText("A Newer Copy Was Found")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Open The Other Copy" })).toBeNull();
    expect(screen.getByRole("button", { name: "Dismiss Note" })).toBeInTheDocument();
  });
});

describe("what the toast after Send says about the draft", () => {
  const toast = (draftRemoval: DraftRemoval | null) =>
    render(
      <SentToast
        notice={{
          kind: "sent",
          reply: false,
          accepted: 1,
          copy: "saved",
          accountId: "a1",
          idempotencyKey: "k",
          draftRemoval,
        }}
      />,
    );

  it.each([
    ["removed", "Its draft was removed from Drafts."],
    ["kept_here", "Its draft stays in Drafts as your copy, marked Sent · Kept Here."],
    [
      "removing",
      "Its draft could not be removed from Drafts yet; WeMailIt tries again at the next sync.",
    ],
    ["not_removed", "Its draft was not removed from Drafts: it was changed elsewhere meanwhile"],
  ] as const)("%s", (removal, text) => {
    toast(removal);
    expect(screen.getByRole("status")).toHaveTextContent(text);
  });

  it("says nothing about a draft without one", () => {
    toast(null);
    expect(screen.getByRole("status")).not.toHaveTextContent(/draft/i);
  });
});
