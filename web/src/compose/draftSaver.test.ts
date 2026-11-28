import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  DraftSavedWire,
  MailClient,
  SaveDraftRequestWire,
  SaveDraftResult,
} from "../api/types.ts";
import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import type { Account } from "../mail/model.ts";
import { type Draft, type DraftKey, emptyDraft, NEW_DRAFT, NO_SERVER } from "./composeState.ts";
import { DraftSaver } from "./draftSaver.ts";
import {
  BIG_DRAFT_BYTES,
  FIRST_RETRY_MS,
  IDLE_MS,
  NEXT_RETRY_MS,
  SLOW_SAVE_MS,
} from "./draftTiming.ts";
import { blocksFromText } from "./editorModel.ts";

const account = {
  id: "a1",
  name: "Ada",
  address: "ada@example.org",
  serverKind: "imap",
  color: 1,
} as Account;

let seq = 0;
function savedWire(): DraftSavedWire {
  seq += 1;
  return {
    draftId: "0123456789abcdef0123456789abcdef",
    revision: seq,
    folderId: "f6",
    messageId: `m-${String(seq)}`,
    savedAt: 1_700_000_000,
    note: null,
    oldCopy: seq === 1 ? "none" : "replaced",
    attachments: [],
  };
}

/**
 * A host over a plain map, and a client whose answers the test gives (or, with `server`,
 * the fake server's own answers).
 */
function harness(server?: MailClient, owner: Account = account) {
  let drafts = new Map<DraftKey, Draft>();
  const requests: SaveDraftRequestWire[] = [];
  const answers: (SaveDraftResult | Promise<SaveDraftResult>)[] = [];
  const closed: DraftKey[] = [];
  let online = true;
  const client = {
    saveDraft: vi.fn((accountId: string, request: SaveDraftRequestWire) => {
      requests.push(request);
      const given = answers.shift();
      if (given) return Promise.resolve(given);
      if (server?.saveDraft) return server.saveDraft(accountId, request);
      return Promise.resolve({ kind: "saved", saved: savedWire() });
    }),
  } as unknown as MailClient;
  const saver = new DraftSaver({
    client: () => client,
    draft: (key) => drafts.get(key),
    keys: () => [...drafts.keys()],
    account: () => owner,
    update: (key, change) => {
      const d = drafts.get(key);
      if (!d) return;
      drafts = new Map(drafts).set(key, change(d));
      saver.sync();
    },
    online: () => online,
    now: () => Date.now(),
    savedForClose: (key) => {
      closed.push(key);
    },
  });
  const set = (change: Partial<Draft>) => {
    const d = drafts.get(NEW_DRAFT) ?? emptyDraft(NEW_DRAFT, "a1");
    drafts = new Map(drafts).set(NEW_DRAFT, { ...d, ...change });
    saver.sync();
  };
  const type = (text: string) => {
    set({ body: blocksFromText(text), editedAt: new Date(Date.now()) });
  };
  return {
    saver,
    requests,
    answers,
    closed,
    set,
    type,
    draft: () => drafts.get(NEW_DRAFT) as Draft,
    goOffline: () => {
      online = false;
    },
  };
}

/** Runs the timers up to `ms` from now and lets the saves' promises settle. */
async function wait(ms: number) {
  await vi.advanceTimersByTimeAsync(ms);
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date(2026, 10, 27, 9, 0, 0));
  seq = 0;
});
afterEach(() => {
  vi.useRealTimers();
});

describe("the draft saver", () => {
  it("never saves an empty message", async () => {
    const h = harness();
    h.set({ editedAt: new Date() });
    await wait(IDLE_MS * 20);
    expect(h.requests).toHaveLength(0);
  });

  it("saves 5 seconds after typing stops, and then replaces that copy", async () => {
    const h = harness();
    h.type("Hello");
    await wait(IDLE_MS - 1);
    expect(h.requests).toHaveLength(0);
    await wait(1);
    expect(h.requests).toHaveLength(1);
    expect(h.draft().server).toMatchObject({ state: "saved", savedCopyId: "m-1" });
    // No change since: nothing more is saved.
    await wait(60_000);
    expect(h.requests).toHaveLength(1);
    h.type("Hello again");
    await wait(IDLE_MS);
    expect(h.requests).toHaveLength(2);
    expect(h.requests[1]).toMatchObject({
      draftId: "0123456789abcdef0123456789abcdef",
      savedCopyId: "m-1",
    });
  });

  it("saves at least once a minute while typing goes on", async () => {
    const h = harness();
    for (let i = 0; i < 16; i++) {
      h.type(`word ${String(i)}`);
      await wait(4_000);
    }
    // 64 seconds of typing with no 5-second pause: one save at the minute.
    expect(h.requests).toHaveLength(1);
  });

  it("runs one save at a time per draft", async () => {
    const h = harness();
    let release: (r: SaveDraftResult) => void = () => undefined;
    h.answers.push(
      new Promise<SaveDraftResult>((resolve) => {
        release = resolve;
      }),
    );
    h.type("One");
    await wait(IDLE_MS);
    expect(h.requests).toHaveLength(1);
    h.type("Two");
    h.saver.saveNow(NEW_DRAFT, { announce: true });
    await wait(IDLE_MS * 3);
    expect(h.requests).toHaveLength(1);
    release({ kind: "saved", saved: savedWire() });
    await wait(0);
    await wait(0);
    expect(h.requests).toHaveLength(2);
  });

  it("shows Saving… only after half a second", async () => {
    const h = harness();
    let release: (r: SaveDraftResult) => void = () => undefined;
    h.answers.push(
      new Promise<SaveDraftResult>((resolve) => {
        release = resolve;
      }),
    );
    h.type("Slow");
    await wait(IDLE_MS + SLOW_SAVE_MS - 1);
    expect(h.requests).toHaveLength(1);
    expect(h.draft().server.slow).toBe(false);
    await wait(1);
    expect(h.draft().server.slow).toBe(true);
    release({ kind: "saved", saved: savedWire() });
    await wait(0);
    expect(h.draft().server.slow).toBe(false);
  });

  it("retries after 30 seconds, then every 2 minutes, and says Could Not Save once", async () => {
    const h = harness();
    h.answers.push({ kind: "network" }, { kind: "network" }, { kind: "network" });
    h.type("Hello");
    await wait(IDLE_MS);
    expect(h.draft().server.state).toBe("failed");
    expect(h.draft().server.announce).toEqual({ text: "Could Not Save", n: 1 });
    await wait(FIRST_RETRY_MS);
    expect(h.requests).toHaveLength(2);
    await wait(FIRST_RETRY_MS);
    expect(h.requests).toHaveLength(2);
    await wait(NEXT_RETRY_MS - FIRST_RETRY_MS);
    expect(h.requests).toHaveLength(3);
    // Still said once only.
    expect(h.draft().server.announce?.n).toBe(1);
    // The failure clears: "Saved To Drafts" is said.
    await wait(NEXT_RETRY_MS);
    expect(h.draft().server.state).toBe("saved");
    expect(h.draft().server.announce).toEqual({ text: "Saved To Drafts", n: 2 });
  });

  it("does not say Saved To Drafts for an ordinary save, but does on Ctrl+S", async () => {
    const h = harness();
    h.type("Hello");
    await wait(IDLE_MS);
    expect(h.draft().server.announce).toBeNull();
    h.saver.saveNow(NEW_DRAFT, { announce: true });
    expect(h.draft().server.announce?.text).toBe("Saved To Drafts");
  });

  it("treats 429 mail_busy as try later, not an error", async () => {
    const h = harness();
    h.answers.push({ kind: "busy", retryAfterSeconds: 20, throttled: false });
    h.type("Hello");
    await wait(IDLE_MS);
    expect(h.draft().server.state).not.toBe("failed");
    expect(h.draft().server.announce).toBeNull();
    await wait(19_000);
    expect(h.requests).toHaveLength(1);
    await wait(1_000);
    expect(h.requests).toHaveLength(2);
    expect(h.draft().server.state).toBe("saved");
  });

  it("keeps a draft on this device when the account has no Drafts folder", async () => {
    const h = harness();
    h.answers.push({ kind: "folderMissing" });
    h.type("Hello");
    await wait(IDLE_MS);
    expect(h.draft().server).toMatchObject({ folderMissing: true, state: "local" });
    h.type("More");
    await wait(IDLE_MS * 5);
    // Nothing more is tried until the question is answered.
    expect(h.requests).toHaveLength(1);
  });

  it("saves again without a saved copy that is gone, once", async () => {
    const h = harness();
    h.type("Hello");
    await wait(IDLE_MS);
    h.answers.push({
      kind: "invalid",
      fields: [{ field: "savedCopyId", code: "not_found", message: "Not found." }],
    });
    h.type("Changed");
    await wait(IDLE_MS);
    await wait(10);
    expect(h.requests).toHaveLength(3);
    // Saved as a NEW draft: neither the old copy nor the old draft id is named again.
    expect(h.requests[2]).not.toHaveProperty("savedCopyId");
    expect(h.requests[2]).not.toHaveProperty("draftId");
    expect(h.draft().server).toMatchObject({ state: "saved", note: "removed" });
  });

  it("marks a file only the saved copy had, and stops, when the server no longer has it", async () => {
    const h = harness();
    h.set({
      server: {
        ...NO_SERVER,
        draftId: "0123456789abcdef0123456789abcdef",
        savedCopyId: "m-3",
        files: [
          { index: 4, name: "plan.pdf", size: 9, contentType: "application/pdf", origin: "remote" },
        ],
      },
    });
    h.answers.push({
      kind: "invalid",
      fields: [
        { field: "keptAttachments[0]", code: "kept_file_missing", message: "Not in the copy." },
      ],
    });
    h.type("Hello");
    await wait(IDLE_MS);
    expect(h.requests).toHaveLength(1);
    expect(h.requests[0]?.keptAttachments).toEqual([4]);
    // Still listed, marked; the draft says which file and what to do.
    expect(h.draft().server.files).toEqual([
      expect.objectContaining({ name: "plan.pdf", lost: true }),
    ]);
    expect(h.draft().server.state).toBe("failed");
    expect(h.draft().server.reason).toMatch(/^plan\.pdf could not be included/);
    // Nothing more is saved until the file is attached again or removed.
    await wait(NEXT_RETRY_MS * 3);
    expect(h.requests).toHaveLength(1);
  });

  it("starts a new draft, with its files marked, when the saved copy is gone with them", async () => {
    const h = harness();
    h.set({
      server: {
        ...NO_SERVER,
        draftId: "0123456789abcdef0123456789abcdef",
        savedCopyId: "m-3",
        files: [
          { index: 4, name: "plan.pdf", size: 9, contentType: "application/pdf", origin: "remote" },
        ],
      },
    });
    h.answers.push({
      kind: "invalid",
      fields: [
        { field: "savedCopyId", code: "not_found", message: "Not found." },
        { field: "keptAttachments[0]", code: "kept_file_missing", message: "Gone." },
      ],
    });
    h.type("Hello");
    await wait(IDLE_MS);
    expect(h.draft().server).toMatchObject({
      draftId: null,
      savedCopyId: null,
      state: "failed",
      files: [expect.objectContaining({ name: "plan.pdf", lost: true })],
    });
    await wait(NEXT_RETRY_MS * 3);
    expect(h.requests).toHaveLength(1);
  });

  it("tells the server which saves the person asked for", async () => {
    const h = harness();
    h.type("Hello");
    await wait(IDLE_MS);
    expect(h.requests[0]).not.toHaveProperty("manual");
    h.type("Ctrl+S");
    h.saver.saveNow(NEW_DRAFT, { announce: true });
    await wait(10);
    expect(h.requests[1]).toMatchObject({ manual: true });
    h.type("Close");
    h.saver.saveNow(NEW_DRAFT, { close: true });
    await wait(10);
    expect(h.requests[2]).toMatchObject({ manual: true });
    h.type("Hidden");
    h.saver.saveAllNow();
    await wait(10);
    expect(h.requests[3]).toMatchObject({ manual: true });
  });

  it("applies an answer only to the draft that sent it", async () => {
    const h = harness();
    let release: (r: SaveDraftResult) => void = () => undefined;
    h.answers.push(
      new Promise<SaveDraftResult>((resolve) => {
        release = resolve;
      }),
    );
    h.type("First message");
    await wait(IDLE_MS);
    expect(h.requests).toHaveLength(1);
    // The composer is given another draft while that save runs.
    const other = emptyDraft(NEW_DRAFT, "a1");
    h.set({ ...other, body: blocksFromText("Second message"), editedAt: null });
    release({ kind: "saved", saved: savedWire() });
    await wait(0);
    await wait(0);
    expect(h.draft().uid).toBe(other.uid);
    expect(h.draft().server.savedCopyId).toBeNull();
    expect(h.draft().server.draftId).toBeNull();
  });

  it("waits once for a short 429 on close, then closes", async () => {
    const h = harness();
    h.answers.push({ kind: "busy", retryAfterSeconds: 3, throttled: false });
    h.type("Hello");
    h.saver.saveNow(NEW_DRAFT, { close: true });
    await wait(0);
    expect(h.closed).toEqual([]);
    await wait(3_000);
    expect(h.requests).toHaveLength(2);
    expect(h.closed).toEqual([NEW_DRAFT]);
  });

  it("does not hang the close on a long 429: it asks, and saves later by itself", async () => {
    const h = harness();
    h.answers.push({ kind: "busy", retryAfterSeconds: 90, throttled: false });
    h.type("Hello");
    h.saver.saveNow(NEW_DRAFT, { close: true });
    await wait(0);
    expect(h.closed).toEqual([]);
    expect(h.draft().question).toBe("closeFailed");
    expect(h.draft().server.reason).toMatch(
      /^The mail server is busy\. WeMailIt saves this draft by itself in 90 seconds/,
    );
    // The automatic save comes once the wait is over, not before.
    await wait(89_000);
    expect(h.requests).toHaveLength(1);
    await wait(1_000);
    expect(h.requests).toHaveLength(2);
  });

  it("a long 429 of WeMailIt's own limit (rate_limited) says so on close", async () => {
    const h = harness();
    h.answers.push({ kind: "busy", retryAfterSeconds: 90, throttled: true });
    h.type("Hello");
    h.saver.saveNow(NEW_DRAFT, { close: true });
    await wait(0);
    expect(h.draft().question).toBe("closeFailed");
    expect(h.draft().server.reason).toMatch(
      /^Too many drafts were saved in a short time\. WeMailIt saves this draft by itself in 90 seconds/,
    );
  });

  it("asks again when Save Draft on close did not work", async () => {
    const h = harness();
    h.answers.push({ kind: "network" });
    h.type("Hello");
    h.saver.saveNow(NEW_DRAFT, { close: true });
    await wait(0);
    expect(h.closed).toEqual([]);
    expect(h.draft().question).toBe("closeFailed");
  });

  it("after Try Again fails, waits 30 seconds again, then 2 minutes", async () => {
    const h = harness();
    h.answers.push(
      { kind: "network" },
      { kind: "network" },
      { kind: "network" },
      { kind: "network" },
    );
    h.type("Hello");
    await wait(IDLE_MS);
    await wait(FIRST_RETRY_MS);
    expect(h.requests).toHaveLength(2);
    // Try Again, which fails too: the next try is 30 seconds on, not 2 minutes.
    h.saver.saveNow(NEW_DRAFT);
    await wait(0);
    expect(h.requests).toHaveLength(3);
    await wait(FIRST_RETRY_MS - 1);
    expect(h.requests).toHaveLength(3);
    await wait(1);
    expect(h.requests).toHaveLength(4);
    await wait(NEXT_RETRY_MS - 1);
    expect(h.requests).toHaveLength(4);
    await wait(1);
    expect(h.requests).toHaveLength(5);
  });

  it("closes only after Save Draft worked", async () => {
    const h = harness();
    h.answers.push({ kind: "network" });
    h.type("Hello");
    h.saver.saveNow(NEW_DRAFT, { close: true });
    await wait(0);
    expect(h.closed).toEqual([]);
    h.saver.saveNow(NEW_DRAFT, { close: true });
    await wait(0);
    expect(h.closed).toEqual([NEW_DRAFT]);
  });

  it("saves nothing while offline or while sending", async () => {
    const h = harness();
    h.goOffline();
    h.type("Hello");
    await wait(IDLE_MS * 3);
    expect(h.requests).toHaveLength(0);

    const g = harness();
    g.type("Hello");
    g.set({ status: "sending" });
    await wait(IDLE_MS * 3);
    expect(g.requests).toHaveLength(0);
  });

  it("does not save a draft opened to read only", async () => {
    const h = harness();
    h.type("Encrypted");
    h.set({ opened: { messageId: "m-9", link: null, editable: false } });
    await wait(IDLE_MS * 3);
    expect(h.requests).toHaveLength(0);
  });

  it("waits a short 429 on Ctrl+S once and says so, then saves", async () => {
    const h = harness();
    h.answers.push({ kind: "busy", retryAfterSeconds: 10, throttled: false });
    h.type("Hello");
    h.saver.saveNow(NEW_DRAFT, { announce: true });
    await wait(0);
    expect(h.draft().server).toMatchObject({
      state: "idle",
      waitSeconds: 10,
      announce: { text: "Saving In 10 Seconds", n: 1 },
    });
    await wait(9_999);
    expect(h.requests).toHaveLength(1);
    await wait(1);
    expect(h.requests).toHaveLength(2);
    expect(h.requests[1]).toMatchObject({ manual: true });
    expect(h.draft().server).toMatchObject({ state: "saved", waitSeconds: null });
    expect(h.draft().server.announce?.text).toBe("Saved To Drafts");
  });

  it("waits a 10-second 429 on close once, then closes", async () => {
    const h = harness();
    h.answers.push({ kind: "busy", retryAfterSeconds: 10, throttled: false });
    h.type("Hello");
    h.saver.saveNow(NEW_DRAFT, { close: true });
    await wait(0);
    expect(h.draft().question ?? null).toBeNull();
    expect(h.draft().server.waitSeconds).toBe(10);
    await wait(10_000);
    expect(h.closed).toEqual([NEW_DRAFT]);
  });

  it("keeps the other copy's id with a newer copy elsewhere, and none without it", async () => {
    const h = harness();
    h.answers.push({
      kind: "saved",
      saved: { ...savedWire(), note: "newer_copy_elsewhere", otherCopyId: "m-other" },
    });
    h.type("Hello");
    await wait(IDLE_MS);
    expect(h.draft().server).toMatchObject({ note: "newer", otherCopyId: "m-other" });
    h.answers.push({ kind: "saved", saved: { ...savedWire(), note: "newer_copy_elsewhere" } });
    h.type("Again");
    await wait(IDLE_MS);
    expect(h.draft().server).toMatchObject({ note: "newer", otherCopyId: null });
  });

  it("saves every changed draft when the page is hidden", async () => {
    const h = harness();
    h.type("Hello");
    h.saver.saveAllNow();
    await wait(0);
    expect(h.requests).toHaveLength(1);
  });
});

describe("the draft saver against the fake server", () => {
  it("paces a large draft's automatic save by the server's real wait, and says no error", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await fake.mail.syncAccount("a1");
    fake.limits = {
      ...fake.limits,
      maxMessageBytes: 30_000_000,
      maxRequestBytes: 40_000_000,
    };
    const big = "B".repeat(BIG_DRAFT_BYTES + 100_000);
    // A large draft of this account was saved just now (another one): the account's pace.
    const first = await fake.mail.saveDraft?.("a1", {
      keptAttachments: [],
      to: [],
      cc: [],
      bcc: [],
      subject: "Other",
      text: big,
      attachments: [],
    });
    expect(first?.kind).toBe("saved");
    const h = harness(fake.mail, { ...account, address: FAKE_MAILBOX.email });
    h.type(big);
    await wait(IDLE_MS);
    expect(h.requests).toHaveLength(1);
    // About two minutes, the server's own seconds: not a failure.
    expect(h.draft().server).toMatchObject({ state: "idle", big: true, waitSeconds: null });
    expect(h.draft().server.announce).toBeNull();
    await wait(119_000);
    expect(h.requests).toHaveLength(1);
    fake.now += 120;
    await wait(1_000);
    expect(h.requests).toHaveLength(2);
    expect(h.draft().server.state).toBe("saved");
    expect(fake.draftManualSaves).toEqual([false, false, false]);
  });
});
