/**
 * Mail that syncs by itself (design/mockups/background-sync.html): the chip, the status
 * bar, Settings → Mail and new mail in the list, in the web client with the fake server.
 */
import {
  act,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import type { SyncStatusWire } from "../api/types.ts";
import { clock } from "../mail/format.ts";
import { MessageList } from "../mail/MessageList.tsx";
import type { Conversation } from "../mail/model.ts";
import { fakeWindow, restoreWindow } from "../test/media.ts";
import { renderApp } from "../test/renderApp.tsx";
import { STATUS_POLL_BUSY_MS, STATUS_POLL_MS, useSyncStatus } from "./useSyncStatus.ts";

beforeAll(() => {
  // jsdom has no layout.
  Element.prototype.scrollIntoView = () => undefined;
});

afterEach(() => {
  vi.useRealTimers();
  restoreWindow();
});

const at = (unix: number) => clock(new Date(unix * 1000));

/** Asks the status again now, as the tab does when it becomes visible. */
function becomeVisible() {
  act(() => {
    document.dispatchEvent(new Event("visibilitychange"));
  });
}

/**
 * Signs in with Mailbox Login, syncs once, and shows that person's mail. The fake server's
 * clock starts at the real time, so a next sync it plans is in the future, and then stands
 * still until a test moves it: a clock that ran on could pass a minute between the sync and
 * the check, and the "10:20" the test expects would no longer match.
 */
async function serverMail(setup?: (fake: FakeServer) => void) {
  const start = Math.floor(Date.now() / 1000);
  const fake = new FakeServer({ start: "signedOut", clock: () => start });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  setup?.(fake);
  await renderApp({ source: "server", clients: fake });
  await screen.findByRole("listbox", { name: "Conversations" });
  return fake;
}

const statusBar = () => screen.getByRole("contentinfo", { name: "Status" });

describe("syncing by itself, in the desktop layout", () => {
  it("shows the next sync in the status bar and the chip's tooltip", async () => {
    const fake = await serverMail();
    const last = fake.now;
    expect(
      await within(statusBar()).findByText(`Last Sync ${at(last)} · Next ${at(last + 300)}`),
    ).toBeInTheDocument();
    const chip = screen.getByRole("button", { name: `Sync Now. Synced · ${at(last)}` });
    expect(chip).toHaveAttribute(
      "title",
      `Sync Now. Syncs every 5 minutes; next at ${at(last + 300)}.`,
    );
    expect(chip).not.toHaveAttribute("aria-busy");
  });

  it("asking for the status alone loads nothing again", async () => {
    const fake = await serverMail();
    const lists = () => fake.exchanges.filter((e) => e.path.includes("/conversations")).length;
    await waitFor(() => {
      expect(fake.exchanges.some((e) => e.path.endsWith("/sync-status"))).toBe(true);
    });
    const before = lists();
    // A sync by itself that found nothing: the time moves on, the change marker does not.
    fake.now += 300;
    fake.syncedNothing(FAKE_MAILBOX.email);
    becomeVisible();
    await waitFor(() => {
      expect(fake.exchanges.filter((e) => e.path.endsWith("/sync-status"))).toHaveLength(2);
    });
    await act(async () => {
      await Promise.resolve();
    });
    expect(lists()).toBe(before);
  });

  it("only the icon turns while it syncs by itself; new mail comes when it ends", async () => {
    const fake = await serverMail();
    const last = fake.now;
    fake.backgroundSyncRunning = true;
    becomeVisible();
    const chip = await screen.findByRole("button", {
      name: `Sync Now. Synced · ${at(last)}. Syncing by itself now`,
    });
    // The words and the tooltip stay; it can still be pressed, and it is not busy.
    expect(chip).toHaveTextContent(`Synced · ${at(last)}`);
    expect(chip).not.toHaveAttribute("aria-busy");
    expect(chip).toHaveAttribute(
      "title",
      `Sync Now. Syncs every 5 minutes; next at ${at(last + 300)}.`,
    );
    expect(chip).toBeEnabled();
    expect(chip.querySelector("svg")).toHaveClass("spin");

    // Mail arrives while the sync still runs: the list waits for it to end.
    fake.now = last + 120;
    fake.deliver(FAKE_MAILBOX.email, "Firewall Change Window Tonight");
    becomeVisible();
    await waitFor(() => {
      expect(fake.exchanges.filter((e) => e.path.endsWith("/sync-status"))).toHaveLength(3);
    });
    expect(screen.queryByRole("option", { name: /Firewall Change Window Tonight/ })).toBeNull();

    fake.backgroundSyncRunning = false;
    becomeVisible();
    expect(
      await screen.findByRole("option", { name: /Firewall Change Window Tonight/ }),
    ).toBeInTheDocument();
    expect(
      await screen.findByRole("button", { name: `Sync Now. Synced · ${at(last + 120)}` }),
    ).not.toHaveAttribute("aria-busy");
    expect(
      await within(statusBar()).findByText(`Last Sync ${at(last + 120)} · Next ${at(last + 420)}`),
    ).toBeInTheDocument();
  });

  it("Only When I Press Sync shows no next sync", async () => {
    const fake = await serverMail((f) => {
      f.syncChoices.set(FAKE_MAILBOX.email, "manual");
    });
    const chip = await screen.findByRole("button", { name: `Sync Now. Synced · ${at(fake.now)}` });
    await waitFor(() => {
      expect(fake.exchanges.some((e) => e.path.endsWith("/sync-status"))).toBe(true);
    });
    expect(chip).toHaveAttribute("title", "Sync Now");
    expect(within(statusBar()).getByText(`Last Sync ${at(fake.now)}`)).toBeInTheDocument();
    expect(within(statusBar()).queryByText(/Next/)).toBeNull();
  });

  it("Settings → Mail saves the choice, and the status bar follows it", async () => {
    const fake = await serverMail();
    const last = fake.now;
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(await screen.findByRole("heading", { level: 1, name: "Mail" })).toBeInTheDocument();
    const nav = screen.getByRole("navigation", { name: "Settings" });
    expect(within(nav).getByRole("button", { name: "Mail" })).toHaveAttribute(
      "aria-current",
      "page",
    );
    fireEvent.click(await screen.findByRole("radio", { name: "Every 30 Minutes" }));
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect(fake.syncChoices.get(FAKE_MAILBOX.email)).toBe("every30");
    fireEvent.click(screen.getByRole("button", { name: "Back To Mail" }));
    expect(
      await within(statusBar()).findByText(`Last Sync ${at(last)} · Next ${at(last + 1800)}`),
    ).toBeInTheDocument();
  });

  it("without the server's mail Settings stays the planned page", async () => {
    await renderApp();
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(screen.queryByRole("radiogroup", { name: "Sync" })).toBeNull();
  });
});

describe("Send And Receive", () => {
  const syncs = (fake: Awaited<ReturnType<typeof serverMail>>) =>
    fake.exchanges.filter((e) => e.method === "POST" && e.path.endsWith("/sync")).length;

  it("the button syncs, waits while it runs, and says F9", async () => {
    const fake = await serverMail();
    const button = await screen.findByRole("button", { name: "Send And Receive" });
    expect(button).toHaveAttribute("title", expect.stringMatching(/^Send And Receive \(F9\)/));
    const before = syncs(fake);
    fireEvent.click(button);
    expect(button).toBeDisabled();
    expect(button).toHaveAttribute("aria-busy", "true");
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Send And Receive" })).toBeEnabled();
    });
    expect(syncs(fake)).toBeGreaterThan(before);
  });

  it("F9 syncs once, also with the key held, and does nothing in Settings", async () => {
    const fake = await serverMail();
    await screen.findByRole("button", { name: "Send And Receive" });
    const before = syncs(fake);
    fireEvent.keyDown(document.body, { key: "F9" });
    fireEvent.keyDown(document.body, { key: "F9", repeat: true });
    expect(screen.getByRole("button", { name: "Send And Receive" })).toBeDisabled();
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Send And Receive" })).toBeEnabled();
    });
    const after = syncs(fake);
    expect(after).toBeGreaterThan(before);

    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    fireEvent.keyDown(document.body, { key: "F9" });
    await act(async () => {
      await Promise.resolve();
    });
    expect(syncs(fake)).toBe(after);
  });
});

describe("syncing by itself, on a phone", () => {
  it("the Sync button turns, and Settings keeps Back To Mail above the page", async () => {
    fakeWindow({ width: 390, coarse: true });
    const fake = await serverMail();
    fake.backgroundSyncRunning = true;
    becomeVisible();
    const button = await screen.findByRole("button", {
      name: "Send And Receive. Syncing by itself now",
    });
    expect(button).not.toHaveAttribute("aria-busy");
    expect(button.querySelector("svg")).toHaveClass("spin");

    fireEvent.click(screen.getByRole("button", { name: "Folders" }));
    fireEvent.click(await screen.findByRole("button", { name: "Settings" }));
    expect(await screen.findByRole("heading", { level: 1, name: "Mail" })).toBeInTheDocument();
    expect(document.querySelector(".app")).toHaveAttribute("data-layout", "phone");
    expect(screen.getByRole("button", { name: "Back To Mail" })).toBeInTheDocument();
    expect(await screen.findByRole("radio", { name: "Every 5 Minutes" })).toBeChecked();
  });
});

describe("useSyncStatus", () => {
  const answer = (over: Partial<SyncStatusWire> = {}): SyncStatusWire => ({
    running: false,
    nextSyncAt: 1_800_000_300,
    lastSyncedAt: 1_800_000_000,
    intervalMinutes: 5,
    changeMarker: "1",
    problems: [],
    ...over,
  });
  /** Fake timers, with the clock at the answers' last sync. */
  const fakeTime = () => {
    vi.useFakeTimers();
    vi.setSystemTime(1_800_000_000 * 1000);
  };

  it("asks every ten seconds, every two while a sync runs, and tells once it ends", async () => {
    fakeTime();
    const replies = [
      answer(),
      answer({ running: true }),
      // A sync that has not changed the mail yet moves the time only.
      answer({ running: true, lastSyncedAt: 1_800_000_100 }),
      answer({ running: true, lastSyncedAt: 1_800_000_110, changeMarker: "2" }),
      answer({ lastSyncedAt: 1_800_000_200, changeMarker: "2" }),
    ];
    const load = vi.fn(() =>
      Promise.resolve(
        replies.shift() ?? answer({ lastSyncedAt: 1_800_000_260, changeMarker: "2" }),
      ),
    );
    const onNewMail = vi.fn();
    const source = { load };
    const { result } = renderHook(() => useSyncStatus(source, false, onNewMail));
    await act(async () => {
      await Promise.resolve();
    });
    expect(load).toHaveBeenCalledTimes(1);
    expect(result.current.status).toEqual({
      running: false,
      next: new Date(1_800_000_300 * 1000),
      intervalMinutes: 5,
      problems: [],
    });
    // The first answer is where it starts: nothing is new yet.
    expect(onNewMail).not.toHaveBeenCalled();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(STATUS_POLL_MS - 1);
    });
    expect(load).toHaveBeenCalledTimes(1);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1);
    });
    expect(load).toHaveBeenCalledTimes(2);
    expect(result.current.status?.running).toBe(true);
    // Running: asked again after two seconds; mail synced meanwhile waits for the end.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(STATUS_POLL_BUSY_MS);
    });
    expect(load).toHaveBeenCalledTimes(3);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(STATUS_POLL_BUSY_MS);
    });
    // The marker moved, but the sync still runs: told when it ends.
    expect(load).toHaveBeenCalledTimes(4);
    expect(onNewMail).not.toHaveBeenCalled();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(STATUS_POLL_BUSY_MS);
    });
    expect(load).toHaveBeenCalledTimes(5);
    expect(onNewMail).toHaveBeenCalledTimes(1);
    // A later sync that changed nothing (only the time moved): not told again.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(STATUS_POLL_MS);
    });
    expect(load).toHaveBeenCalledTimes(6);
    expect(onNewMail).toHaveBeenCalledTimes(1);
  });

  it("an older answer that comes late never replaces a newer one", async () => {
    fakeTime();
    const resolvers: ((s: SyncStatusWire) => void)[] = [];
    const load = vi.fn(
      () =>
        new Promise<SyncStatusWire>((resolve) => {
          resolvers.push(resolve);
        }),
    );
    const { result } = renderHook(() => useSyncStatus({ load }, false));
    // A second ask while the first is still out (the tab became visible).
    becomeVisible();
    expect(load).toHaveBeenCalledTimes(2);
    await act(async () => {
      resolvers[1]?.(answer({ intervalMinutes: 15 }));
      await Promise.resolve();
    });
    expect(result.current.status?.intervalMinutes).toBe(15);
    await act(async () => {
      resolvers[0]?.(answer({ intervalMinutes: 5 }));
      await Promise.resolve();
    });
    expect(result.current.status?.intervalMinutes).toBe(15);
  });

  it("a next sync time that has passed is not shown", async () => {
    fakeTime();
    const load = vi.fn(() => Promise.resolve(answer({ nextSyncAt: 1_800_000_030 })));
    const { result } = renderHook(() => useSyncStatus({ load }, false));
    await act(async () => {
      await Promise.resolve();
    });
    expect(result.current.status?.next).toEqual(new Date(1_800_000_030 * 1000));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000);
    });
    expect(result.current.status?.next).toBeNull();
    expect(result.current.status?.intervalMinutes).toBe(5);
  });

  it("asks nothing while the tab is hidden, and nothing is told while a pressed sync runs", async () => {
    fakeTime();
    let marker = 1;
    const load = vi.fn(() => Promise.resolve(answer({ changeMarker: String(marker) })));
    const onNewMail = vi.fn();
    const source = { load };
    const { rerender } = renderHook(({ quiet }) => useSyncStatus(source, quiet, onNewMail), {
      initialProps: { quiet: false },
    });
    await act(async () => {
      await Promise.resolve();
    });
    const hidden = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    await act(async () => {
      await vi.advanceTimersByTimeAsync(STATUS_POLL_MS * 3);
    });
    expect(load).toHaveBeenCalledTimes(1);
    hidden.mockRestore();

    rerender({ quiet: true });
    marker += 1;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(STATUS_POLL_MS);
    });
    expect(load).toHaveBeenCalledTimes(2);
    expect(onNewMail).not.toHaveBeenCalled();
    rerender({ quiet: false });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(STATUS_POLL_MS);
    });
    // Seen while quiet: known, not new.
    expect(onNewMail).not.toHaveBeenCalled();
  });

  it("a failed ask keeps what was shown, and no source shows nothing", async () => {
    fakeTime();
    const load = vi
      .fn<() => Promise<SyncStatusWire>>()
      .mockResolvedValueOnce(answer())
      .mockRejectedValue(new Error("offline"));
    const source = { load };
    const { result } = renderHook(() => useSyncStatus(source, false));
    await act(async () => {
      await Promise.resolve();
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(STATUS_POLL_MS);
    });
    expect(load).toHaveBeenCalledTimes(2);
    expect(result.current.status?.intervalMinutes).toBe(5);
    const none = renderHook(() => useSyncStatus(undefined, false));
    expect(none.result.current.status).toBeNull();
  });
});

describe("a sync by itself while mail is open", () => {
  const asked = (fake: FakeServer, path: string) =>
    fake.exchanges.filter((e) => e.path.endsWith(path)).length;
  /** The status is asked again (the tab became visible) and its answer has come. */
  async function askStatus(fake: FakeServer) {
    const before = asked(fake, "/sync-status");
    becomeVisible();
    await waitFor(() => {
      expect(asked(fake, "/sync-status")).toBe(before + 1);
    });
  }

  it("leaves the reading pane and a reply being typed alone; a reply is added marked New", async () => {
    const fake = await serverMail();
    fireEvent.click(await screen.findByRole("option", { name: /Quarterly Numbers/ }));
    const title = await screen.findByRole("heading", { level: 1, name: "Quarterly Numbers" });
    await waitFor(() => {
      expect(asked(fake, "/conversations/c2")).toBe(1);
    });
    fireEvent.click(screen.getAllByRole("button", { name: "Reply" })[0] as HTMLElement);
    const composer = await screen.findByRole("region", { name: "Reply To Test Sender" });
    const editor = within(composer).getByRole("textbox", { name: "Message Body" });
    act(() => {
      editor.focus();
    });
    expect(editor).toHaveFocus();

    // New mail in another conversation: the list loads again, the reader does not.
    fake.now += 60;
    fake.deliver(FAKE_MAILBOX.email, "Firewall Change Window Tonight");
    await askStatus(fake);
    expect(
      await screen.findByRole("option", { name: /Firewall Change Window Tonight/ }),
    ).toBeInTheDocument();
    expect(asked(fake, "/conversations/c2")).toBe(1);
    expect(screen.getByRole("heading", { level: 1, name: "Quarterly Numbers" })).toBe(title);
    expect(editor).toHaveFocus();

    // A reply in the open conversation: added at the end, collapsed and marked New, with
    // "1 New Message Below"; the reply being typed keeps its place and the focus.
    fake.now += 60;
    fake.deliverReply(FAKE_MAILBOX.email, "c2");
    await askStatus(fake);
    const added = await screen.findByRole("region", { name: /^New message from New Sender/ });
    expect(within(added).getByText("New")).toBeInTheDocument();
    expect(within(added).getByRole("button", { expanded: false })).toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 1, name: "Quarterly Numbers" })).toBe(title);
    expect(editor).toBeInTheDocument();
    expect(editor).toHaveFocus();
    fireEvent.click(screen.getByRole("button", { name: "1 New Message Below" }));
    expect(screen.queryByRole("button", { name: /New Message Below/ })).toBeNull();
    expect(within(added).getByRole("button", { expanded: false })).toHaveFocus();
  });

  it("a conversation moved away elsewhere stays open with a note until it is left", async () => {
    const fake = await serverMail();
    fireEvent.click(await screen.findByRole("option", { name: /Quarterly Numbers/ }));
    await screen.findByRole("heading", { level: 1, name: "Quarterly Numbers" });
    fake.now += 60;
    fake.removeElsewhere(FAKE_MAILBOX.email, "c2");
    await askStatus(fake);
    await waitFor(() => {
      expect(screen.queryByRole("option", { name: /Quarterly Numbers/ })).toBeNull();
    });
    expect(
      screen.getByText("This conversation was moved or deleted in another mail program."),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { level: 1, name: "Quarterly Numbers" }),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("option", { name: /Welcome to the Test Mailbox/ }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Welcome to the Test Mailbox" }),
    ).toBeInTheDocument();
    expect(screen.queryByText(/moved or deleted in another mail program/)).toBeNull();
  });

  it("a failed reload after a sync by itself keeps the view silently; a pressed Sync says why", async () => {
    const fake = await serverMail();
    const rows = screen.getAllByRole("option").length;
    fake.failingLists = true;
    fake.now += 60;
    fake.deliver(FAKE_MAILBOX.email, "Firewall Change Window Tonight");
    const failed = () =>
      fake.exchanges.filter((e) => e.path.includes("/conversations?") && e.status === 502).length;
    await askStatus(fake);
    await waitFor(() => {
      expect(failed()).toBeGreaterThan(0);
    });
    await act(async () => {
      await Promise.resolve();
    });
    expect(screen.getAllByRole("option")).toHaveLength(rows);
    expect(screen.queryByRole("alert")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: /^Sync Now/ }));
    expect(await screen.findByText(/The mail server cannot be reached/)).toBeInTheDocument();
  });

  it("another filter while the old list is still shown starts at the top, with nothing counted", async () => {
    const fake = await serverMail();
    let release: () => void = () => undefined;
    const box = screen.getByRole("listbox", { name: "Conversations" });
    act(() => {
      box.scrollTop = 120;
      fireEvent.scroll(box);
    });
    // The new list's answer waits: the old rows stay meanwhile.
    fake.listHold = new Promise<void>((resolve) => {
      release = resolve;
    });
    fireEvent.click(screen.getByRole("button", { name: "Unread" }));
    await act(async () => {
      await Promise.resolve();
    });
    expect(screen.getByRole("option", { name: /Quarterly Numbers/ })).toBeInTheDocument();
    expect(box.scrollTop).toBe(120);
    // A sync by itself brings mail meanwhile: still nothing is counted for the new list.
    fake.now += 60;
    fake.deliver(FAKE_MAILBOX.email, "Firewall Change Window Tonight");
    await askStatus(fake);
    fake.listHold = null;
    release();
    await waitFor(() => {
      expect(screen.queryByRole("option", { name: /Quarterly Numbers/ })).toBeNull();
    });
    expect(box.scrollTop).toBe(0);
    expect(screen.queryByRole("button", { name: /^\d+ New Messages?$/ })).toBeNull();
  });
});

describe("the sync chip's notices", () => {
  it("an account that did not sync: the chip, its notice and the mark on its heading", async () => {
    const fake = await serverMail((f) => {
      f.syncProblems = [{ accountId: "a1", problem: "not_synced", nextTryAt: f.now + 120 }];
    });
    const chip = await screen.findByRole("button", { name: "1 Account Not Synced" });
    fireEvent.click(chip);
    const notice = screen.getByRole("region", { name: "1 Account Not Synced" });
    expect(notice).toHaveTextContent(
      `${FAKE_MAILBOX.email}: could not connect to the mail server. WeMailIt tries again at ${at(fake.syncProblems[0]?.nextTryAt ?? 0)}.`,
    );
    // A code only: never the mail server's own words.
    expect(
      screen.getByRole("button", {
        name: new RegExp(
          `^${FAKE_MAILBOX.email}, .*Not Synced: the mail server could not be reached`,
        ),
      }),
    ).toBeInTheDocument();
    fake.syncProblems = [];
    fireEvent.click(within(notice).getByRole("button", { name: "Sync Again" }));
    expect(
      await screen.findByRole("button", { name: new RegExp(`^Sync Now\\. Synced`) }),
    ).toBeInTheDocument();
  });

  it("a password the mail server refused: Sign In Again, also while another account syncs", async () => {
    await serverMail((f) => {
      f.syncProblems = [{ accountId: "a1", problem: "password_refused", nextTryAt: null }];
    });
    fireEvent.click(await screen.findByRole("button", { name: "Sign In Again" }));
    expect(screen.getByRole("region", { name: "Sign In Again" })).toHaveTextContent(
      `The mail server no longer accepts the saved password for ${FAKE_MAILBOX.email}`,
    );
    expect(
      screen.getByRole("button", { name: new RegExp(`^${FAKE_MAILBOX.email}, .*Password Needed`) }),
    ).toBeInTheDocument();
  });

  it("a pressed sync that failed: Sync Failed, with the reason and Sync Again", async () => {
    const fake = await serverMail();
    const last = fake.now;
    fake.unreachable = true;
    fireEvent.click(screen.getByRole("button", { name: /^Sync Now/ }));
    const chip = await screen.findByRole("button", { name: `Sync Failed · ${at(last)}` });
    fireEvent.click(chip);
    const notice = screen.getByRole("region", { name: "Sync Failed" });
    expect(notice).toHaveTextContent(`Your mail last synced at ${at(last)}.`);
    fake.unreachable = false;
    fireEvent.click(within(notice).getByRole("button", { name: "Sync Again" }));
    expect(
      await screen.findByRole("button", { name: `Sync Now. Synced · ${at(last)}` }),
    ).toBeInTheDocument();
  });

  it("offline: Offline · Synced 10:20, pressing tries once, and back online it syncs at once", async () => {
    const fake = await serverMail();
    const last = fake.now;
    const online = vi.spyOn(navigator, "onLine", "get").mockReturnValue(false);
    try {
      act(() => {
        window.dispatchEvent(new Event("offline"));
      });
      const chip = await screen.findByRole("button", {
        name: `Sync Now. Offline · Synced ${at(last)}`,
      });
      expect(chip).toBeEnabled();
      const syncs = () =>
        fake.exchanges.filter((e) => e.method === "POST" && /\/sync$/.test(e.path)).length;
      const before = syncs();
      online.mockReturnValue(true);
      act(() => {
        window.dispatchEvent(new Event("online"));
      });
      await waitFor(() => {
        expect(syncs()).toBeGreaterThan(before);
      });
    } finally {
      online.mockRestore();
    }
  });

  it("back online in a window nobody used for 31 minutes: only the status is asked", async () => {
    const fake = await serverMail();
    const realNow = Date.now.bind(Date);
    const later = vi.spyOn(Date, "now").mockImplementation(() => realNow() + 31 * 60 * 1000);
    const syncs = () =>
      fake.exchanges.filter((e) => e.method === "POST" && /\/sync$/.test(e.path)).length;
    const statuses = () => fake.exchanges.filter((e) => e.path.endsWith("/sync-status")).length;
    try {
      const before = { syncs: syncs(), statuses: statuses() };
      act(() => {
        window.dispatchEvent(new Event("online"));
      });
      await waitFor(() => {
        expect(statuses()).toBeGreaterThan(before.statuses);
      });
      await act(async () => {
        await Promise.resolve();
      });
      expect(syncs()).toBe(before.syncs);

      // Used again (a key, a pointer or the window's focus): back online it syncs at once.
      fireEvent.pointerDown(document.body);
      act(() => {
        window.dispatchEvent(new Event("online"));
      });
      await waitFor(() => {
        expect(syncs()).toBeGreaterThan(before.syncs);
      });
    } finally {
      later.mockRestore();
    }
  });
});

describe("reads made by itself", () => {
  /** The mail reads since `from` (GET accounts, folders, lists and conversations). */
  const readsSince = (fake: FakeServer, from: number) =>
    fake.exchanges
      .slice(from)
      .filter(
        (e) =>
          e.method === "GET" &&
          /^\/mail\/(accounts|accounts\/[^/]+\/folders|folders\/[^/]+\/conversations\?.*|conversations\/[^/]+)$/.test(
            e.path,
          ),
      );
  const kinds = (reads: { path: string }[]) =>
    new Set(
      reads.map((e) =>
        /\/folders$/.test(e.path)
          ? "folders"
          : /\/conversations\?/.test(e.path)
            ? "list"
            : /^\/mail\/conversations\//.test(e.path)
              ? "conversation"
              : "accounts",
      ),
    );

  it("the reloads after a sync by itself carry X-Passive-Request; a pressed Sync's and a click's do not", async () => {
    const fake = await serverMail();
    // The first load is ordinary (the sender check of the list is always a read the
    // window makes by itself, and so is the calendar reminders' check).
    expect(
      fake.exchanges.filter(
        (e) =>
          e.byItself &&
          e.path !== "/mail/contacts/senders" &&
          !e.path.startsWith("/mail/calendars/reminders?"),
      ),
    ).toEqual([]);
    const opened = fake.exchanges.length;
    fireEvent.click(await screen.findByRole("option", { name: /Quarterly Numbers/ }));
    await screen.findByRole("heading", { level: 1, name: "Quarterly Numbers" });
    await waitFor(() => {
      expect(readsSince(fake, opened).some((e) => e.path === "/mail/conversations/c2")).toBe(true);
    });
    expect(readsSince(fake, opened).every((e) => !e.byItself)).toBe(true);

    // A reply in the open conversation, synced by itself: the overview, the list and the
    // conversation load again, every one of them marked.
    const synced = fake.exchanges.length;
    fake.now += 60;
    fake.deliverReply(FAKE_MAILBOX.email, "c2");
    becomeVisible();
    await screen.findByRole("region", { name: /^New message from New Sender/ });
    const background = readsSince(fake, synced);
    expect(kinds(background)).toEqual(new Set(["accounts", "folders", "list", "conversation"]));
    expect(background.filter((e) => !e.byItself)).toEqual([]);
    // Only reads are marked (the sender check of the list is a read sent as a POST, so
    // its words travel in the body); the status poll is passive by itself.
    expect(
      fake.exchanges
        .slice(synced)
        .filter((e) => e.byItself && e.method !== "GET" && e.path !== "/mail/contacts/senders"),
    ).toEqual([]);

    // A pressed Sync: everything it loads again is ordinary.
    const pressed = fake.exchanges.length;
    fireEvent.click(screen.getByRole("button", { name: /^Sync Now/ }));
    await waitFor(() => {
      expect(kinds(readsSince(fake, pressed)).has("list")).toBe(true);
    });
    await screen.findByRole("heading", { level: 1, name: "Quarterly Numbers" });
    await act(async () => {
      await Promise.resolve();
    });
    expect(readsSince(fake, pressed).filter((e) => e.byItself)).toEqual([]);

    // A folder click: ordinary.
    const clicked = fake.exchanges.length;
    const folders = screen.getByRole("navigation", { name: "Folders" });
    fireEvent.click(within(folders).getAllByRole("button", { name: /^Sent/ })[0] as HTMLElement);
    await waitFor(() => {
      expect(kinds(readsSince(fake, clicked)).has("list")).toBe(true);
    });
    expect(readsSince(fake, clicked).filter((e) => e.byItself)).toEqual([]);
  });
});

describe("new mail in a list that is open", () => {
  const ROW = 60;
  const now = new Date(2026, 10, 23, 12, 0);
  const conv = (id: string, minutesAgo: number): Conversation => ({
    id,
    accountId: "a",
    folderId: "f",
    subject: `Subject ${id}`,
    participants: [{ name: `Sender ${id}`, address: `${id}@example.test`, avatarColor: 1 }],
    lastDate: new Date(now.getTime() - minutesAgo * 60_000),
    snippet: "",
    messageCount: 1,
    unread: false,
    flagged: false,
    hasAttachments: false,
    tagIds: [],
  });
  const rows = Array.from({ length: 20 }, (_, i) => conv(`c${String(i)}`, i + 10));

  /** Rows laid out ROW px apart; the list's box at the top of the page. */
  beforeAll(() => {
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      const box = this.closest(".msg-scroll");
      if (this.classList.contains("msg-scroll") || !box)
        return DOMRect.fromRect({ x: 0, y: 0, width: 300, height: 400 });
      const options = Array.from(box.querySelectorAll('[role="option"]'));
      const top = options.indexOf(this) * ROW - box.scrollTop;
      return DOMRect.fromRect({ x: 0, y: top, width: 300, height: ROW });
    });
  });

  function list(conversations: Conversation[], listId = "inbox") {
    return (
      <MessageList
        conversations={conversations}
        selectedId={null}
        onOpen={() => undefined}
        accounts={[]}
        tags={[]}
        now={now}
        listId={listId}
      />
    );
  }
  const box = () => screen.getByRole("listbox", { name: "Conversations" });
  const scrollTo = (top: number) => {
    act(() => {
      box().scrollTop = top;
      fireEvent.scroll(box());
    });
  };

  it("keeps the rows in view where they are and says how many arrived above", () => {
    const view = render(list(rows));
    scrollTo(5 * ROW + 10);
    view.rerender(list([conv("new1", 1), conv("new2", 2), ...rows]));
    // Two rows went in above: the row that was in view is still at the same place.
    expect(box().scrollTop).toBe(7 * ROW + 10);
    const pill = screen.getByRole("button", { name: "2 New Messages" });
    expect(
      screen.getAllByRole("status").some((s) => s.textContent === "2 New Messages above"),
    ).toBe(true);
    // A reply moves an older conversation up: one more.
    const moved = rows.filter((c) => c.id !== "c12");
    view.rerender(list([conv("c12", 0), conv("new1", 1), conv("new2", 2), ...moved]));
    expect(screen.getByRole("button", { name: "3 New Messages" })).toBe(pill);

    fireEvent.click(pill);
    expect(box().scrollTop).toBe(0);
    expect(screen.queryByRole("button", { name: /New Message/ })).toBeNull();
    expect(screen.getByRole("option", { name: /Subject c12/ })).toHaveFocus();
  });

  it("at the top new rows simply appear; scrolling up removes the hint", () => {
    const view = render(list(rows));
    view.rerender(list([conv("new1", 1), ...rows]));
    expect(box().scrollTop).toBe(0);
    expect(screen.queryByRole("button", { name: /New Message/ })).toBeNull();

    scrollTo(3 * ROW);
    view.rerender(list([conv("new2", 0), conv("new1", 1), ...rows]));
    expect(screen.getByRole("button", { name: "1 New Message" })).toBeInTheDocument();
    scrollTo(0);
    expect(screen.queryByRole("button", { name: /New Message/ })).toBeNull();
  });

  it("another folder starts afresh: nothing is counted or kept", () => {
    const view = render(list(rows));
    scrollTo(4 * ROW);
    view.rerender(list([conv("x1", 1), ...rows], "archive"));
    // Another list starts at its top, with nothing counted.
    expect(screen.queryByRole("button", { name: /New Message/ })).toBeNull();
    expect(box().scrollTop).toBe(0);
  });

  it("a row in view that moved up or went away does not hold the place", () => {
    const view = render(list(rows));
    const topOf = (id: string) =>
      screen.getByRole("option", { name: new RegExp(`Subject ${id}\\b`) }).getBoundingClientRect()
        .top;
    // c5 to c11 in view, c5 at the top of the box and c6 one row below.
    scrollTo(5 * ROW);
    // c5 is deleted elsewhere and c8 gets a reply: c6 holds its place.
    const first = [conv("c8", 0), ...rows.filter((c) => c.id !== "c5" && c.id !== "c8")];
    view.rerender(list(first));
    expect(topOf("c6")).toBe(ROW);
    expect(box().scrollTop).toBe(5 * ROW);
    expect(screen.getByRole("button", { name: "1 New Message" })).toBeInTheDocument();
    // Now c4 is at the top of the box and gets a reply: it moved up, so the next row in
    // view (c6) holds the place.
    expect(topOf("c4")).toBe(0);
    view.rerender(list([conv("c4", 0), ...first.filter((c) => c.id !== "c4")]));
    expect(topOf("c6")).toBe(ROW);
    expect(box().scrollTop).toBe(5 * ROW);
  });

  it("keyboard moves while scrolled do not move the list by themselves", () => {
    render(list(rows));
    scrollTo(5 * ROW);
    const c5 = screen.getByRole("option", { name: /Subject c5/ });
    // focus() scrolls the row into view, as a browser does; nothing scrolls it back.
    const focus = vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (
      this: HTMLElement,
    ) {
      const options = Array.from(box().querySelectorAll('[role="option"]'));
      const top = options.indexOf(this) * ROW;
      if (top < box().scrollTop) box().scrollTop = top;
      if (top + ROW > box().scrollTop + 400) box().scrollTop = top + ROW - 400;
    });
    try {
      fireEvent.focus(c5);
      fireEvent.keyDown(c5, { key: "ArrowUp" });
      expect(screen.getByRole("option", { name: /Subject c4\b/ })).toHaveAttribute("tabindex", "0");
      expect(box().scrollTop).toBe(4 * ROW);
      fireEvent.keyDown(c5, { key: "ArrowDown" });
      fireEvent.keyDown(c5, { key: "ArrowDown" });
      expect(box().scrollTop).toBe(4 * ROW);
      expect(screen.queryByRole("button", { name: /New Message/ })).toBeNull();
    } finally {
      focus.mockRestore();
    }
  });
});
