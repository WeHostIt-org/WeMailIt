/**
 * Parts of mail search (design/mockups/search.html): the people suggested as From and Sent
 * To (D5), More Filters as a panel under the box (D10), the note of how much of an account
 * is listed (D20), and opening a mail-server hit that is not downloaded (D22).
 */
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import type { ServerSearchHitWire } from "../api/types.ts";
import { renderApp } from "../test/renderApp.tsx";
import { SearchNotes, ServerSearch } from "./MailSearch.tsx";
import type { Conversation, MailboxOverview } from "./model.ts";
import { forgetAllRecentSearches } from "./recentSearches.ts";
import { SampleMailSource } from "./sampleSource.ts";
import { NO_FILTERS } from "./searchFilters.ts";
import { MAX_PEOPLE, optionsFor } from "./useMailSearchShell.tsx";

afterEach(() => {
  forgetAllRecentSearches();
});

describe("people suggested while typing (D5)", () => {
  it("offers From for everyone and Sent To for people written to, at most four rows", () => {
    const people = [
      { name: "Priya Nair", address: "priya@example.com", sentTo: true },
      { name: "Priyanka Das", address: "priyanka@example.com" },
      { name: "Prisha Rao", address: "prisha@example.com", sentTo: true },
    ];
    const rows = optionsFor("budget pri", "me", people, false, false);
    expect(rows.map((r) => (r.kind === "person" ? `${r.as} ${r.address}` : r.kind))).toEqual([
      "from priya@example.com",
      "sentTo priya@example.com",
      "from priyanka@example.com",
      "from prisha@example.com",
    ]);
    expect(rows).toHaveLength(MAX_PEOPLE);
    // One letter suggests nobody; a shortcut is never a person.
    expect(optionsFor("p", "me", people, false, false)).toEqual([]);
    expect(optionsFor("from:pri", "me", people, false, false)).toEqual([]);
  });
});

describe("More Filters (D10)", () => {
  it("opens under the search box, not as a modal, with Search In", async () => {
    await renderApp({ source: new SampleMailSource() });
    fireEvent.click(screen.getByRole("button", { name: "More Filters" }));
    const panel = screen.getByRole("dialog", { name: "More Filters" });
    expect(panel).not.toHaveAttribute("aria-modal");
    expect(panel.closest(".search-wrap")).not.toBeNull();
    expect(within(panel).getByLabelText("Words")).toHaveFocus();
    const searchIn = within(panel).getByLabelText("Search In");
    expect(within(searchIn).getByRole("option", { name: "All Accounts" })).toBeInTheDocument();
    // Escape closes it and gives the focus back to the box.
    fireEvent.keyDown(within(panel).getByLabelText("From"), { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "More Filters" })).toBeNull();
    expect(screen.getByRole("searchbox", { name: "Search All Mail" })).toHaveFocus();
  });
});

async function overviewOf(): Promise<{ source: SampleMailSource; overview: MailboxOverview }> {
  const source = new SampleMailSource();
  return { source, overview: await source.getOverview() };
}

describe("how much of an account is listed (D20)", () => {
  it("says N of about M while the first sync runs, and nothing once it is close", async () => {
    const { overview } = await overviewOf();
    const account = overview.accounts[0];
    if (!account) throw new Error("no account");
    const base = {
      accountId: account.id,
      folders: 6,
      unsyncedFolders: 2,
      syncedUpTo: null,
      lastSynced: null,
      syncState: "connected",
    };
    const { rerender } = render(
      <SearchNotes
        accounts={[{ ...base, storedMessages: 12_400, serverMessages: 30_000 }]}
        overview={overview}
      />,
    );
    expect(screen.getByRole("status")).toHaveTextContent(
      `${account.address} is still on its first sync: 12,400 of about 30,000 messages listed. Older mail from this account is not found yet.`,
    );
    // Synced, a few apart (marked deleted, just arrived): no note.
    rerender(
      <SearchNotes
        accounts={[{ ...base, unsyncedFolders: 0, storedMessages: 29_990, serverMessages: 30_000 }]}
        overview={overview}
      />,
    );
    expect(screen.queryByRole("status")).toBeNull();
    // Count unknown (an older server): the folders note as before.
    rerender(<SearchNotes accounts={[base]} overview={overview} />);
    expect(screen.getByRole("status")).toHaveTextContent("2 of 6 folders are not synced yet");
  });
});

describe("Search On The Mail Server hits (D22)", () => {
  it("opens a hit that is not downloaded after a short fetch", async () => {
    const { source, overview } = await overviewOf();
    const folder = overview.folders.find((f) => f.role === "inbox");
    if (!folder) throw new Error("no inbox");
    const hit: ServerSearchHitWire = {
      accountId: folder.accountId,
      folderId: folder.id,
      uidvalidity: 7,
      uid: 42,
      messageId: null,
      conversationId: null,
      subject: "Budget 2019",
      from: [{ name: "Priya Nair", address: "priya@example.com" }],
      to: [],
      unread: true,
      flagged: false,
      hasAttachments: false,
    };
    const asked: unknown[] = [];
    Object.assign(source, {
      searchServer: () =>
        Promise.resolve({
          hits: [hit],
          matched: 1,
          more: false,
          complete: true,
          folders: [{ folderId: folder.id, outcome: "searched", matched: 1 }],
        }),
      openServerHit: (params: unknown) => {
        asked.push(params);
        return Promise.resolve({ messageId: "m9", conversationId: "c9" });
      },
    });
    const opened: Conversation[] = [];
    render(
      <ServerSearch
        source={source}
        overview={overview}
        text="budget"
        scope={{ scope: "account", accountId: folder.accountId }}
        filters={NO_FILTERS}
        offline={false}
        listed={new Set()}
        onOpen={(c) => opened.push(c)}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Search On The Mail Server" }));
    const row = await screen.findByRole("button", {
      name: /^Budget 2019, from Priya Nair, in .*, on the mail server, not downloaded yet$/,
    });
    expect(within(row).getByText("On Server")).toBeInTheDocument();
    expect(screen.getByText(/they open after a short fetch/)).toBeInTheDocument();
    fireEvent.click(row);
    await waitFor(() => {
      expect(opened).toHaveLength(1);
    });
    expect(asked).toEqual([{ folderId: folder.id, uidvalidity: 7, uid: 42 }]);
    expect(opened[0]).toMatchObject({ id: "c9", subject: "Budget 2019", folderId: folder.id });
    // Stored now: the tag goes, and opening again fetches nothing.
    const stored = screen.getByRole("button", { name: /^Budget 2019, from Priya Nair, in [^,]*$/ });
    expect(within(stored).queryByText("On Server")).toBeNull();
    fireEvent.click(stored);
    await waitFor(() => {
      expect(opened).toHaveLength(2);
    });
    expect(asked).toHaveLength(1);
  });

  it("says why a hit cannot open", async () => {
    const { source, overview } = await overviewOf();
    const folder = overview.folders.find((f) => f.role === "inbox");
    if (!folder) throw new Error("no inbox");
    Object.assign(source, {
      searchServer: () =>
        Promise.resolve({
          hits: [
            {
              accountId: folder.accountId,
              folderId: folder.id,
              uidvalidity: 7,
              uid: 42,
              subject: "Gone",
              from: [],
              to: [],
              unread: false,
              flagged: false,
              hasAttachments: false,
            },
          ],
          matched: 1,
          more: false,
          complete: true,
          folders: [],
        }),
      openServerHit: () =>
        Promise.reject(new Error("This message is no longer on the mail server.")),
    });
    render(
      <ServerSearch
        source={source}
        overview={overview}
        text="gone"
        scope={{ scope: "account", accountId: folder.accountId }}
        filters={NO_FILTERS}
        offline={false}
        listed={new Set()}
        onOpen={() => undefined}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Search On The Mail Server" }));
    fireEvent.click(await screen.findByRole("button", { name: /^Gone,/ }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "This message is no longer on the mail server.",
    );
  });
});
