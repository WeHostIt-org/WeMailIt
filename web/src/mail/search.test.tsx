import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { SEARCH_DEBOUNCE_MS } from "../shell/AppShell.tsx";
import { renderApp } from "../test/renderApp.tsx";
import type { SearchQuery } from "./model.ts";
import { SampleMailSource } from "./sampleSource.ts";

const box = () => screen.getByRole("searchbox", { name: "Search All Mail" });
/** The heading of the message list (the list pane is labelled by it). */
const listTitle = () => {
  const title = document.getElementById("list-title");
  if (!title) throw new Error("no list heading");
  return title;
};
const options = () =>
  within(screen.getByRole("listbox", { name: "Conversations" })).getAllByRole("option");
const readerTitle = () => within(screen.getByRole("article")).getByRole("heading", { level: 1 });

/** Sample data that records every search it is asked for. */
function spySource() {
  const source = new SampleMailSource();
  const calls: SearchQuery[] = [];
  const search = source.search.bind(source);
  source.search = (query) => {
    calls.push(query);
    return search(query);
  };
  return { source, calls };
}

const type = (text: string) => {
  fireEvent.change(box(), { target: { value: text } });
};

afterEach(() => {
  vi.useRealTimers();
});

describe("search", () => {
  it("waits for a pause in typing, then searches once", async () => {
    const { source, calls } = spySource();
    await renderApp({ source });
    box().focus();
    // Only the pause before the search waits on a fake clock that the test moves (as in
    // actions.test.tsx). Dates, intervals and animation frames stay real: anything else
    // the app schedules while the clock is held then still runs after it is handed back.
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    type("i");
    type("inv");
    type("invoice");
    act(() => {
      vi.advanceTimersByTime(SEARCH_DEBOUNCE_MS - 1);
    });
    expect(calls).toHaveLength(0);
    expect(listTitle()).toHaveTextContent("All Inboxes");
    act(() => {
      vi.advanceTimersByTime(1);
    });
    vi.useRealTimers();
    expect(calls.map((c) => c.text)).toEqual(["invoice"]);
    // From All Inboxes: every folder except Junk and Trash.
    expect(calls[0]?.folderId).toBeUndefined();
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("Results For “invoice”");
    });
    expect(
      screen.getByText(/^1 Conversation · All Accounts · Except Junk And Trash$/),
    ).toBeVisible();
    expect(options()).toHaveLength(1);
    // Typing never took the focus away from the box.
    expect(box()).toHaveFocus();
  });

  it("searches at once on Enter and marks the words found, as text", async () => {
    const { source, calls } = spySource();
    await renderApp({ source });
    box().focus();
    type("Invoice <b>");
    fireEvent.keyDown(box(), { key: "Enter" });
    expect(calls.map((c) => c.text)).toEqual(["Invoice <b>"]);
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("Results For “Invoice <b>”");
    });
    const row = options()[0];
    if (!row) throw new Error("no result");
    const marks = row.querySelectorAll("mark");
    expect([...marks].map((m) => m.textContent)).toContain("Invoice");
    // Highlighting builds text nodes only: no markup from the mail or the query.
    for (const m of marks) expect(m.children).toHaveLength(0);
    expect(row.querySelector("b")).toBeNull();
  });

  it("shows No Results, and Escape returns to the folder", async () => {
    await renderApp();
    box().focus();
    type("zzqx");
    fireEvent.keyDown(box(), { key: "Enter" });
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("No Results");
    });
    expect(screen.getByText("For “zzqx” · All Accounts · Except Junk And Trash")).toBeVisible();
    // What was searched, where, and what is not (D21).
    expect(screen.getByRole("heading", { name: "Nothing Found" })).toBeVisible();
    expect(
      screen.getByText(/^Nothing in your synced mail matches “zzqx” in All Accounts\. Searched:/),
    ).toBeVisible();
    expect(screen.queryByRole("listbox", { name: "Conversations" })).toBeNull();

    fireEvent.keyDown(box(), { key: "Escape" });
    expect(box()).toHaveValue("");
    expect(box()).toHaveFocus();
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("All Inboxes");
    });
    expect(options()).toHaveLength(14);
  });

  it("clearing the box returns to the folder at once", async () => {
    await renderApp();
    type("invoice");
    fireEvent.keyDown(box(), { key: "Enter" });
    await waitFor(() => {
      expect(options()).toHaveLength(1);
    });
    type("");
    await waitFor(() => {
      expect(options()).toHaveLength(14);
    });
  });

  it("opens a result in the reading pane", async () => {
    await renderApp();
    type("contract");
    fireEvent.keyDown(box(), { key: "Enter" });
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("Results For “contract”");
    });
    // The open draft and the inbox conversation both match.
    expect(options().length).toBeGreaterThanOrEqual(2);
    const draft = screen.getByRole("option", { name: /Re: Contract Draft v3/ });
    fireEvent.click(draft);
    expect(draft).toHaveAttribute("aria-selected", "true");
    await waitFor(() => {
      expect(readerTitle()).toHaveTextContent("Contract Draft v3 — Support Renewal");
    });
  });

  it("searches Junk and Trash only from inside them; choosing a folder ends the search", async () => {
    const { source, calls } = spySource();
    await renderApp({ source });
    const folders = screen.getByRole("navigation", { name: "Folders" });
    fireEvent.click(within(folders).getAllByRole("button", { name: /^Junk/ })[0] as HTMLElement);
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("Junk");
    });
    type("invoice");
    fireEvent.keyDown(box(), { key: "Enter" });
    expect(calls[0]?.folderId).toBe("work-junk");
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("No Results");
    });
    expect(screen.getByText(/^For “invoice” · Junk\b/)).toBeVisible();

    fireEvent.click(within(folders).getAllByRole("button", { name: /^Inbox/ })[0] as HTMLElement);
    expect(box()).toHaveValue("");
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("Inbox");
    });
  });

  it("refuses text over the limits with a message", async () => {
    await renderApp();
    type(Array.from({ length: 11 }, (_, i) => `w${String(i)}`).join(" "));
    fireEvent.keyDown(box(), { key: "Enter" });
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Cannot Search");
    expect(alert).toHaveTextContent("Use at most 200 characters and 10 words.");
  });

  it("searches the server's mail and shows an error when the search fails", async () => {
    const server = new FakeServer({ start: "signedOut" });
    await server.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await server.mail.syncAccount("a1");
    await renderApp({ source: "server", clients: server });
    await screen.findByRole("listbox", { name: "Conversations" });
    type("quarterly");
    fireEvent.keyDown(box(), { key: "Enter" });
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("Results For “quarterly”");
    });
    expect(options()).toHaveLength(1);
    expect(options()[0]).toHaveAccessibleName(/Quarterly Numbers/);

    server.failingSearch = true;
    type("welcome");
    fireEvent.keyDown(box(), { key: "Enter" });
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Cannot Search");
    expect(alert).toHaveTextContent(
      "Other searches of yours are still running. Wait a moment and try again.",
    );
  });

  it("typing in another module goes to Mail", async () => {
    await renderApp();
    fireEvent.keyDown(window, { key: "2", ctrlKey: true });
    await waitFor(() => {
      expect(screen.queryByRole("listbox", { name: "Conversations" })).toBeNull();
    });
    box().focus();
    type("invoice");
    fireEvent.keyDown(box(), { key: "Enter" });
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("Results For “invoice”");
    });
    expect(box()).toHaveFocus();
  });
});
