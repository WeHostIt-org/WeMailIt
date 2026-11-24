import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { renderApp } from "../test/renderApp.tsx";
import type { Conversation, MailboxOverview, Message, Person } from "./model.ts";
import type { MailSource } from "./source.ts";

const options = () =>
  within(screen.getByRole("listbox", { name: "Conversations" })).getAllByRole("option");
const reader = () => screen.getByRole("article");
const readerTitle = () => within(reader()).getByRole("heading", { level: 1 });
/** The open conversation's messages (not the toolbar, whose Move To also expands). */
const thread = () => {
  const el = reader().querySelector(".thread");
  if (!(el instanceof HTMLElement)) throw new Error("no thread");
  return el;
};

describe("mail view with sample data", () => {
  it("opens the newest conversation and shows its thread", async () => {
    await renderApp();
    expect(options()).toHaveLength(14);
    expect(options()[0]).toHaveAttribute("aria-selected", "true");
    expect(readerTitle()).toHaveTextContent("Mailcow Cutover Weekend — Final Checklist");
    // Three messages; the two newest start expanded.
    await within(reader()).findAllByRole("region");
    // (The sender's name buttons say whether their card is open too.)
    const heads = (expanded: boolean) =>
      within(thread())
        .getAllByRole("button", { expanded })
        .filter((b) => b.classList.contains("head-toggle"));
    expect(heads(true)).toHaveLength(2);
    expect(heads(false)).toHaveLength(1);
    expect(screen.getByText("3 Attachments · 1.4 MB")).toBeInTheDocument();
  });

  it("groups the list by date", async () => {
    await renderApp();
    const groups = within(screen.getByRole("listbox")).getAllByRole("group");
    expect(
      groups.map(
        (g) => g.getAttribute("aria-labelledby") && within(g).getAllByRole("option").length,
      ),
    ).toEqual([4, 4, 4, 2]);
    expect(screen.getByRole("group", { name: "Earlier This Week" })).toBeInTheDocument();
  });

  it("selects a conversation on click", async () => {
    await renderApp();
    const invoice = screen.getByRole("option", { name: /Invoice #4471/ });
    fireEvent.click(invoice);
    expect(invoice).toHaveAttribute("aria-selected", "true");
    expect(options()[0]).toHaveAttribute("aria-selected", "false");
    await waitFor(() => {
      expect(readerTitle()).toHaveTextContent("Invoice #4471 for October Hosting");
    });
    expect(screen.getByText("1 of 14 Selected")).toBeInTheDocument();
  });

  it("expands and collapses messages in a thread", async () => {
    await renderApp();
    await within(reader()).findAllByRole("region");
    const [collapsed] = within(thread())
      .getAllByRole("button", { expanded: false })
      .filter((b) => b.classList.contains("head-toggle"));
    if (!collapsed) throw new Error("no collapsed message");
    // Collapsed, the name still comes with the address.
    const head = collapsed.closest(".mail-head");
    expect(head?.querySelector(".addr")?.textContent).toMatch(/^ <[^>]+@[^>]+>$/);
    expect(collapsed.getAttribute("aria-label")).toMatch(/^[^,]+, [^,]+@[^,]+, /);
    expect(within(reader()).queryByText(/Freeze mailbox changes/)).not.toBeInTheDocument();
    fireEvent.click(collapsed);
    expect(collapsed).toHaveAttribute("aria-expanded", "true");
    expect(within(reader()).getByText("Freeze mailbox changes Friday 18:00")).toBeInTheDocument();
    fireEvent.click(collapsed);
    expect(collapsed).toHaveAttribute("aria-expanded", "false");
  });

  it("moves through the list with arrow keys and J/K, and opens with Enter", async () => {
    await renderApp();
    const list = screen.getByRole("listbox");
    const first = options()[0];
    if (!first) throw new Error("no rows");
    first.focus();
    fireEvent.keyDown(list, { key: "ArrowDown" });
    expect(options()[1]).toHaveFocus();
    fireEvent.keyDown(list, { key: "j", code: "KeyJ" });
    expect(options()[2]).toHaveFocus();
    fireEvent.keyDown(list, { key: "k", code: "KeyK" });
    expect(options()[1]).toHaveFocus();
    // Moving focus does not open the conversation…
    expect(options()[0]).toHaveAttribute("aria-selected", "true");
    // …Enter does.
    fireEvent.keyDown(list, { key: "Enter" });
    expect(options()[1]).toHaveAttribute("aria-selected", "true");
    await waitFor(() => {
      expect(readerTitle()).toHaveTextContent("Invoice #4471");
    });
    fireEvent.keyDown(list, { key: "End" });
    expect(options()[13]).toHaveFocus();
    // Only one row is in the tab order.
    expect(options().filter((o) => o.tabIndex === 0)).toHaveLength(1);
  });

  it("filters the list", async () => {
    await renderApp();
    fireEvent.click(screen.getByRole("button", { name: "Unread" }));
    await waitFor(() => {
      expect(options()).toHaveLength(6);
    });
    expect(screen.getByRole("button", { name: "Unread" })).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(screen.getByRole("button", { name: "Files" }));
    await waitFor(() => {
      expect(options()).toHaveLength(4);
    });
  });

  it("switches folders and shows an honest empty state", async () => {
    await renderApp();
    const folders = screen.getByRole("navigation", { name: "Folders" });
    fireEvent.click(within(folders).getByRole("button", { name: "Drafts, 2" }));
    await waitFor(() => {
      expect(options()).toHaveLength(2);
    });
    expect(screen.getByRole("heading", { level: 2, name: "Drafts" })).toBeInTheDocument();
    fireEvent.click(within(folders).getAllByRole("button", { name: "Sent" })[0] as HTMLElement);
    expect(
      await screen.findByText("The sample data has nothing in this folder."),
    ).toBeInTheDocument();
    fireEvent.click(within(folders).getByRole("button", { name: /Quarantine, 3 Held/ }));
    expect(
      await screen.findByText(/Reviewing and releasing them from WeMailIt is planned/),
    ).toBeInTheDocument();
  });

  it("marks unbuilt actions as not available", async () => {
    await renderApp();
    for (const name of ["Reply", "Tag", "Open in New Window", "More Actions", "Send"]) {
      // Scoped to the reading pane: the folder pane also has an "Archive" folder.
      const button = within(reader()).getByRole("button", { name });
      expect(button, name).toHaveAttribute("aria-disabled", "true");
      expect(button, name).toHaveAccessibleDescription("Not Available Yet");
    }
    expect(screen.getByRole("button", { name: "New Message" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
    // The sample data can be searched; More Filters (advanced search) cannot yet.
    expect(screen.getByRole("searchbox", { name: "Search All Mail" })).not.toHaveAttribute(
      "aria-disabled",
    );
    expect(screen.getByRole("button", { name: "More Filters" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
    // Hovering shows the tooltip.
    fireEvent.pointerOver(screen.getByRole("button", { name: "Reply" }));
    expect(
      await screen.findByText("Not Available Yet", { selector: ".inert-tooltip span" }),
    ).toBeVisible();
  });

  it("shows the contact sidebar and collapses it", async () => {
    await renderApp();
    const sidebar = screen.getByRole("complementary", { name: "Contact and Agenda" });
    expect(
      await within(sidebar).findByText("Systems Engineer · Infrastructure"),
    ).toBeInTheDocument();
    expect(await within(sidebar).findByText("Sprint Planning")).toBeInTheDocument();
    fireEvent.click(within(sidebar).getByRole("button", { name: "Collapse Sidebar" }));
    expect(within(sidebar).queryByText("Sprint Planning")).not.toBeInTheDocument();
    expect(within(sidebar).getByRole("button", { name: "Expand Sidebar" })).toHaveAttribute(
      "aria-expanded",
      "false",
    );
  });

  it("labels the sample data in the status bar", async () => {
    await renderApp();
    const status = screen.getByRole("contentinfo", { name: "Status" });
    expect(within(status).getByText("Sample Data")).toBeInTheDocument();
    expect(screen.getByText("Sample Data · Not Synced")).toBeInTheDocument();
  });
});

describe("mail view with another MailSource", () => {
  it("renders whatever the source returns, through the interface only", async () => {
    const ann: Person = { name: "Ann Example", address: "ann@example.com", avatarColor: 2 };
    const now = new Date(2030, 0, 15, 12, 0);
    const conversation: Conversation = {
      id: "c1",
      accountId: "a1",
      folderId: "f1",
      subject: "Hello From a Stub",
      participants: [ann],
      lastDate: new Date(2030, 0, 15, 8, 30),
      snippet: "Just checking the interface.",
      messageCount: 1,
      unread: true,
      flagged: false,
      hasAttachments: false,
      tagIds: [],
    };
    const message: Message = {
      id: "m1",
      conversationId: "c1",
      from: ann,
      to: [],
      cc: [],
      date: conversation.lastDate,
      unread: true,
      bodyText: "Body from the stub source.",
      attachments: [],
    };
    const overview: MailboxOverview = {
      owner: { name: "Owner", address: "owner@example.com", avatarColor: 1 },
      accounts: [
        { id: "a1", name: "Owner", address: "owner@example.com", serverKind: "imap", color: 1 },
      ],
      folders: [
        { id: "f1", accountId: "a1", name: "Inbox", role: "inbox", totalCount: 1, unreadCount: 1 },
      ],
      tags: [],
      quarantine: [],
      flaggedCount: 0,
      status: {
        state: "connected",
        server: "imap.example.com",
        serverKind: "imap",
        protocolDetail: "IMAP IDLE",
        tls: "TLS 1.3",
        lastSync: now,
        storageUsedBytes: 1e9,
        storageQuotaBytes: 4e9,
      },
    };
    const stub: MailSource = {
      kind: "engine",
      now: () => now,
      getOverview: () => Promise.resolve(overview),
      listConversations: () => Promise.resolve([conversation]),
      getMessages: () => Promise.resolve([message]),
      getBody: () => Promise.reject(new Error("Bodies come with the messages here")),
      getContact: () => Promise.resolve(null),
      getAgenda: () => Promise.resolve([]),
      getRecentConversations: () => Promise.resolve([]),
    };

    await renderApp({ source: stub });
    expect(options()).toHaveLength(1);
    expect(screen.getByRole("group", { name: "Today" })).toBeInTheDocument();
    expect(await screen.findByText("Body from the stub source.")).toBeInTheDocument();
    expect(screen.queryByText("Sample Data")).not.toBeInTheDocument();
    expect(screen.getByText(/Connected · imap\.example\.com/)).toBeInTheDocument();
    expect(await screen.findByText("Not In Your Contacts")).toBeInTheDocument();
    // A source without search leaves the search box "Not Available Yet".
    const box = screen.getByRole("searchbox", { name: "Search All Mail" });
    expect(box).toHaveAttribute("aria-disabled", "true");
    expect(box).toHaveAccessibleDescription("Not Available Yet");
  });
});
