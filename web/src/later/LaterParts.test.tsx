// Send Later and Snooze in the mail window (design/mockups/send-later-snooze.html): the
// Send Later menu beside Send (D1, D2, D28), Choose Date And Time (D2, D3), and Scheduled
// and Snoozed as views (D5, D21) against the fake server, with Held For Your Check, May
// Have Been Sent and a Snoozed folder that is gone (security review M3, M5, L1).

import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import type { LaterStore, ScheduledWire } from "../api/later.ts";
import type { SaveDraftRequestWire } from "../api/types.ts";
import { ChooseTimeDialog, SendLaterMenu } from "./LaterParts.tsx";
import { useLaterLists, useLaterView } from "./useLaterView.tsx";

let fake: FakeServer;
let store: LaterStore;

beforeEach(async () => {
  fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  const s = fake.mail.laterStore;
  if (!s) throw new Error("no laterStore");
  store = s;
});

const draft = (subject: string): SaveDraftRequestWire => ({
  keptAttachments: [],
  from: null,
  to: [{ name: "Bea", address: "bea@example.net" }],
  cc: [],
  bcc: [],
  subject,
  text: "Later text",
  html: null,
  attachments: [],
  link: null,
});

/** The two panes of a view, as the mail window shows them. */
function Panes({
  kind,
  onOpenSent = () => undefined,
  onNotice = () => undefined,
  onEdit,
}: {
  kind: "scheduled" | "snoozed";
  onOpenSent?: (accountId: string) => void;
  onNotice?: (text: string) => void;
  onEdit?: (item: ScheduledWire) => Promise<boolean>;
}) {
  const [reloads] = useState(0);
  const lists = useLaterLists(store, reloads);
  const panes = useLaterView({
    kind,
    store,
    lists,
    onChanged: () => undefined,
    onOpenSent,
    onNotice,
    onEdit,
  });
  return (
    <>
      <section aria-label="List">{panes.list}</section>
      <section aria-label="Reader">{panes.detail}</section>
    </>
  );
}

describe("the Send Later menu beside Send", () => {
  it("starts on the first choice, moves with the arrows and closes with Escape", () => {
    const onClose = vi.fn();
    render(<SendLaterMenu onPick={vi.fn()} onCustom={vi.fn()} onClose={onClose} />);
    const items = screen.getAllByRole("menuitem");
    expect(items.at(-1)?.textContent).toBe("Choose Date And Time…");
    expect(document.activeElement).toBe(items[0]);
    fireEvent.keyDown(items[0] as HTMLElement, { key: "ArrowUp" });
    expect(document.activeElement).toBe(items.at(-1));
    fireEvent.keyDown(items.at(-1) as HTMLElement, { key: "ArrowDown" });
    expect(document.activeElement).toBe(items[0]);
    fireEvent.keyDown(items[0] as HTMLElement, { key: "Escape" });
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("takes a quick choice by its number, each read with its time", () => {
    const onPick = vi.fn();
    render(<SendLaterMenu onPick={onPick} onCustom={vi.fn()} onClose={vi.fn()} />);
    const first = screen.getAllByRole("menuitem")[0] as HTMLElement;
    expect(first.getAttribute("aria-label")).toMatch(/^(Later Today|Tomorrow Morning), /);
    fireEvent.keyDown(first, { key: "1" });
    expect(onPick).toHaveBeenCalledOnce();
    expect((onPick.mock.calls[0]?.[0] as Date).getTime()).toBeGreaterThan(Date.now());
  });

  it("says that the desktop app has to run at that time", () => {
    render(
      <SendLaterMenu
        onPick={vi.fn()}
        onCustom={vi.fn()}
        onClose={vi.fn()}
        note="This computer has to be on, with WeMailIt running, at that time."
      />,
    );
    expect(screen.getByText(/This computer has to be on/)).toBeTruthy();
  });
});

describe("Choose Date And Time", () => {
  it("refuses a time too soon and keeps the dialog open", () => {
    const onChoose = vi.fn(() => Promise.resolve());
    render(
      <ChooseTimeDialog
        title="Send Later"
        action="Schedule"
        minSeconds={120}
        onChoose={onChoose}
        onClose={vi.fn()}
      />,
    );
    const field = screen.getByLabelText("Choose Date And Time");
    const soon = new Date(Date.now() + 30_000);
    const pad = (n: number) => String(n).padStart(2, "0");
    fireEvent.change(field, {
      target: {
        value: `${String(soon.getFullYear())}-${pad(soon.getMonth() + 1)}-${pad(soon.getDate())}T${pad(soon.getHours())}:${pad(soon.getMinutes())}`,
      },
    });
    fireEvent.click(screen.getByRole("button", { name: "Schedule" }));
    expect(screen.getByRole("alert").textContent).toContain("at least 2 minutes");
    expect(onChoose).not.toHaveBeenCalled();
  });

  it("shows the server's refusal and stays open", async () => {
    const onChoose = vi.fn(() => Promise.reject(new Error("It is over your sending limits.")));
    render(
      <ChooseTimeDialog
        title="Send Later"
        action="Schedule"
        minSeconds={120}
        onChoose={onChoose}
        onClose={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: /Tomorrow Morning/ }));
    expect((await screen.findByRole("alert")).textContent).toContain("over your sending limits");
  });
});

describe("Choose Date And Time on a phone", () => {
  it("uses the phone's own date and time pickers and says the result in words", () => {
    render(
      <ChooseTimeDialog
        title="Send Later"
        action="Schedule"
        minSeconds={120}
        split
        onChoose={vi.fn(() => Promise.resolve())}
        onClose={vi.fn()}
      />,
    );
    expect(screen.getByLabelText("Date").getAttribute("type")).toBe("date");
    expect(screen.getByLabelText("Time").getAttribute("type")).toBe("time");
    fireEvent.change(screen.getByLabelText("Time"), { target: { value: "08:30" } });
    expect(screen.getByText(/^That is /).textContent).toMatch(/08:30|8:30/);
  });
});

describe("the Scheduled view", () => {
  it("pauses one before opening it for editing (D6)", async () => {
    const { item } = await store.schedule("a1", draft("Edit Me"), fake.now + 3600);
    const onEdit = vi.fn(() => Promise.resolve(true));
    render(<Panes kind="scheduled" onEdit={onEdit} />);
    fireEvent.click(await screen.findByRole("button", { name: /Edit Me/ }));
    const bar = screen.getByRole("toolbar", { name: "Scheduled Message" });
    expect(
      within(bar)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["Send Now", "Edit", "Change Time", "Pause", "Keep As Draft"]);
    fireEvent.click(within(bar).getByRole("button", { name: "Edit" }));
    await waitFor(() => {
      expect(onEdit).toHaveBeenCalledOnce();
    });
    expect(fake.scheduledItems.find((s) => s.id === item.id)?.state).toBe("paused");
  });

  it("puts it back on its time when the composer did not open (E2)", async () => {
    const { item } = await store.schedule("a1", draft("Not Opened"), fake.now + 3600);
    const onEdit = vi.fn(() => Promise.resolve(false));
    render(<Panes kind="scheduled" onEdit={onEdit} />);
    fireEvent.click(await screen.findByRole("button", { name: /Not Opened/ }));
    const bar = screen.getByRole("toolbar", { name: "Scheduled Message" });
    fireEvent.click(within(bar).getByRole("button", { name: "Edit" }));
    await waitFor(() => {
      expect(onEdit).toHaveBeenCalledOnce();
    });
    await waitFor(() => {
      const back = fake.scheduledItems.find((s) => s.id === item.id);
      expect(back?.state).toBe("waiting");
      expect(back?.sendAt).toBe(item.sendAt);
    });
  });

  it("lists what waits, soonest first, and acts on the chosen one", async () => {
    const late = await store.schedule("a1", draft("Later One"), fake.now + 7200);
    await store.schedule("a1", draft("Sooner One"), fake.now + 3600);
    render(<Panes kind="scheduled" />);
    const list = await screen.findByRole("list", { name: "Scheduled Messages" });
    const rows = within(list).getAllByRole("button");
    expect(rows.map((r) => r.querySelector("strong")?.textContent)).toEqual([
      "Sooner One",
      "Later One",
    ]);
    expect(screen.getByText("Choose A Scheduled Message")).toBeTruthy();
    fireEvent.click(rows[1] as HTMLElement);
    const bar = screen.getByRole("toolbar", { name: "Scheduled Message" });
    expect(
      within(bar)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["Send Now", "Change Time", "Pause", "Keep As Draft"]);
    fireEvent.click(within(bar).getByRole("button", { name: "Pause" }));
    await waitFor(() => {
      expect(fake.scheduledItems.find((s) => s.id === late.item.id)?.state).toBe("paused");
    });
  });

  it("holds messages For Your Check, explains why, and resumes them all", async () => {
    const one = await store.schedule("a1", draft("Board Notes"), fake.now + 3600);
    await store.schedule("a1", draft("Lunch"), fake.now + 3600);
    for (const s of fake.scheduledItems)
      Object.assign(s, { state: "held", problem: "credentials_changed" });
    const onNotice = vi.fn();
    render(<Panes kind="scheduled" onNotice={onNotice} />);
    expect(await screen.findByText(/2 messages were/)).toBeTruthy();
    expect(screen.getAllByText("Held For Your Check").length).toBeGreaterThan(1);
    fireEvent.click(screen.getAllByRole("button", { name: /Board Notes/ })[0] as HTMLElement);
    expect(screen.getAllByText(/sign-in or saved mailbox password changed/).length).toBeGreaterThan(
      0,
    );
    // A held one is the person's own choice: Send Now, Change Time, Keep As Draft.
    const bar = screen.getByRole("toolbar", { name: "Scheduled Message" });
    expect(
      within(bar)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["Send Now", "Change Time", "Keep As Draft"]);
    fireEvent.click(screen.getByRole("button", { name: "Resume All" }));
    await waitFor(() => {
      expect(onNotice).toHaveBeenCalledWith("2 messages are back on the schedule.");
    });
    expect(fake.scheduledItems.find((s) => s.id === one.item.id)?.state).toBe("waiting");
    await waitFor(() => {
      expect(screen.queryByText(/2 messages were/)).toBeNull();
    });
  });

  it("offers only Open Sent Folder and Keep As Draft for one that May Have Been Sent", async () => {
    const { item } = await store.schedule("a1", draft("Maybe"), fake.now + 3600);
    const kept = fake.scheduledItems.find((s) => s.id === item.id);
    if (kept) Object.assign(kept, { state: "maybe_sent", problem: null });
    const onOpenSent = vi.fn();
    render(<Panes kind="scheduled" onOpenSent={onOpenSent} />);
    fireEvent.click(await screen.findByRole("button", { name: /Maybe/ }));
    const bar = screen.getByRole("toolbar", { name: "Scheduled Message" });
    expect(
      within(bar)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["Open Sent Folder", "Keep As Draft"]);
    expect(screen.getByText(/never sent again by itself/)).toBeTruthy();
    fireEvent.click(within(bar).getByRole("button", { name: "Open Sent Folder" }));
    expect(onOpenSent).toHaveBeenCalledWith("a1");
    // Sending it again needs the confirmation that it may go out twice (L1).
    await expect(store.sendNow(item.id)).rejects.toMatchObject({ status: 422 });
    await expect(store.sendNow(item.id, true)).resolves.toMatchObject({ outcome: "sent" });
  });

  it("says when the list could not be loaded, with Try Again", async () => {
    const failing = vi.spyOn(store, "scheduled").mockRejectedValueOnce(new Error("Not reached."));
    render(<Panes kind="scheduled" />);
    expect((await screen.findByRole("alert")).textContent).toContain("Not reached.");
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(await screen.findByText("Nothing Scheduled")).toBeTruthy();
    failing.mockRestore();
  });
});

describe("the Snoozed view", () => {
  async function snoozeOne(): Promise<string> {
    const page = await fake.mail.conversations("f1", { offset: 0, limit: 5 });
    const conv = page.items[0];
    if (!conv) throw new Error("no conversation");
    await store.createSnoozedFolder("a1");
    const r = await store.snooze(
      "f1",
      { messageIds: [], conversationIds: [conv.id] },
      fake.now + 600,
    );
    return r.snoozed[0]?.id ?? "";
  }

  it("wakes the chosen one now", async () => {
    const id = await snoozeOne();
    const onNotice = vi.fn();
    render(<Panes kind="snoozed" onNotice={onNotice} />);
    const list = await screen.findByRole("list", { name: "Snoozed" });
    fireEvent.click(within(list).getAllByRole("button")[0] as HTMLElement);
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Wake Now" }));
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(onNotice).toHaveBeenCalledWith("Back in INBOX.");
    });
    expect(fake.snoozeItems.find((s) => s.id === id)?.state).toBe("woken");
  });

  it("says when its Snoozed folder is gone, and keeps it snoozed", async () => {
    const id = await snoozeOne();
    const item = fake.snoozeItems.find((s) => s.id === id);
    if (item) item.folderMissing = true;
    render(<Panes kind="snoozed" />);
    expect(await screen.findByText("Folder Missing")).toBeTruthy();
    fireEvent.click(screen.getAllByRole("button")[0] as HTMLElement);
    expect(screen.getByText(/not on your mail server any more/)).toBeTruthy();
    expect(item?.state).toBe("snoozed");
  });
});
