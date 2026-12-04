import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { renderApp } from "../test/renderApp.tsx";
import { actionQueue } from "./actionQueue.ts";
import {
  NO_OUTCOME,
  type ActionOutcome,
  type Conversation,
  type ConversationQuery,
  type ConversationSelection,
} from "./model.ts";
import { SampleMailSource } from "./sampleSource.ts";

// A change over several folders is one request per folder; the server runs two of one
// person's at a time and answers a third at once with 429 mail_busy, so the window sends
// at most two at once and the rest wait their turn.

const wait = (ms: number) => act(() => new Promise((resolve) => setTimeout(resolve, ms)));

describe("actionQueue", () => {
  it("runs at most two at once, in order, and passes on failures", async () => {
    const queue = actionQueue();
    let running = 0;
    let most = 0;
    const started: number[] = [];
    const finish: (() => void)[] = [];
    const task = (n: number, fail = false) =>
      queue.run(
        () =>
          new Promise<number>((resolve, reject) => {
            running += 1;
            most = Math.max(most, running);
            started.push(n);
            finish[n] = () => {
              running -= 1;
              if (fail) reject(new Error(`task ${String(n)} failed`));
              else resolve(n);
            };
          }),
      );
    const all = Promise.allSettled([task(0), task(1, true), task(2), task(3)]);
    await Promise.resolve();
    expect(started).toEqual([0, 1]);
    finish[1]?.();
    await wait(0);
    expect(started).toEqual([0, 1, 2]);
    finish[0]?.();
    await wait(0);
    expect(started).toEqual([0, 1, 2, 3]);
    finish[2]?.();
    finish[3]?.();
    const results = await all;
    expect(results.map((r) => r.status)).toEqual([
      "fulfilled",
      "rejected",
      "fulfilled",
      "fulfilled",
    ]);
    expect(most).toBe(2);
  });

  it("a task that throws before it starts does not block the queue", async () => {
    const queue = actionQueue();
    const failed = queue.run<number>(() => {
      throw new Error("at once");
    });
    await expect(failed).rejects.toThrow("at once");
    await expect(queue.run(() => Promise.resolve(7))).resolves.toBe(7);
  });
});

/** The work Inbox's conversations spread over three work folders, plus the personal Inbox. */
const WORK_FOLDERS = ["work-inbox", "work-projects", "work-receipts"];

interface Pending {
  folderId: string;
  conversations: number;
  answer: (outcome: Partial<ActionOutcome>) => void;
  refuse: (reason: string) => void;
}

/** Sample data listed from four folders; moves wait until the test answers them. */
class FourFolderSource extends SampleMailSource {
  readonly pending: Pending[] = [];
  running = 0;
  most = 0;
  /** Conversations a move answered as done: the source lists them no more. */
  readonly gone = new Set<string>();

  override async listConversations(query: ConversationQuery): Promise<Conversation[]> {
    const list = await super.listConversations(query);
    let work = 0;
    return list
      .filter((c) => !this.gone.has(c.id))
      .map((c) => {
        if (c.folderId !== "work-inbox") return c;
        const folderId = WORK_FOLDERS[work % WORK_FOLDERS.length] ?? "work-inbox";
        work += 1;
        return { ...c, folderId };
      });
  }

  override moveConversations(selection: ConversationSelection): Promise<ActionOutcome> {
    this.running += 1;
    this.most = Math.max(this.most, this.running);
    return new Promise((resolve, reject) => {
      this.pending.push({
        folderId: selection.folderId,
        conversations: selection.conversationIds.length,
        answer: (o) => {
          this.running -= 1;
          for (const id of selection.conversationIds) this.gone.add(id);
          resolve({ ...NO_OUTCOME, ...o });
        },
        refuse: (reason) => {
          this.running -= 1;
          reject(new Error(reason));
        },
      });
    });
  }
}

const list = () => screen.getByRole("listbox", { name: "Conversations" });
const options = () => within(list()).getAllByRole("option");

async function deleteEveryListed(source: FourFolderSource) {
  await renderApp({ source });
  const first = options()[0];
  if (!first) throw new Error("no rows");
  first.focus();
  fireEvent.keyDown(first, { key: "a", code: "KeyA", ctrlKey: true });
  expect(screen.getByRole("toolbar", { name: "Chosen Conversations" })).toHaveTextContent(
    "14 Selected",
  );
  const reader = screen.getByRole("article");
  const toolbar = within(reader).getByRole("toolbar", { name: "Message Actions" });
  fireEvent.click(within(toolbar).getByRole("button", { name: "Delete" }));
  await waitFor(() => {
    expect(source.pending).toHaveLength(2);
  });
  await wait(20);
  // Two at once: the other two folders wait.
  expect(source.pending).toHaveLength(2);
}

/** Answers the requests in the order they were sent, waiting for each next one. */
async function answerAll(source: FourFolderSource, refuseFolder?: string) {
  for (let i = 0; i < 4; i += 1) {
    await waitFor(() => {
      expect(source.pending.length).toBeGreaterThan(i);
    });
    const p = source.pending[i];
    if (!p) throw new Error("no request");
    act(() => {
      if (p.folderId === refuseFolder) p.refuse("The mail server cannot be reached right now.");
      else p.answer({ done: p.conversations });
    });
  }
  await wait(20);
}

describe("changes over several folders", () => {
  it("a choice from four folders is sent two folders at a time and all of it moves", async () => {
    const source = new FourFolderSource();
    await deleteEveryListed(source);
    await answerAll(source);
    expect(source.pending.map((p) => p.folderId).sort()).toEqual(
      ["personal-inbox", ...WORK_FOLDERS].sort(),
    );
    expect(source.most).toBe(2);
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByText(/Cannot move/)).toBeNull();
    expect(screen.queryByText(/still being made/)).toBeNull();
  });

  it("one folder that really fails still gives the refusal for its conversations only", async () => {
    const source = new FourFolderSource();
    await deleteEveryListed(source);
    await answerAll(source, "work-projects");
    expect(source.most).toBe(2);
    const refused = source.pending.find((p) => p.folderId === "work-projects");
    if (!refused) throw new Error("no request for Projects");
    await waitFor(() => {
      expect(
        screen.getByText(
          `Cannot move these ${String(refused.conversations)} conversations to Trash: The mail server cannot be reached right now.`,
        ),
      ).toBeInTheDocument();
    });
    // The refused folder's rows came back; the others left the list.
    expect(options()).toHaveLength(refused.conversations);
  });
});
