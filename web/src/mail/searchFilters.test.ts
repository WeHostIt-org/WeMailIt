import { describe, expect, it } from "vitest";

import {
  chipLabels,
  dateRange,
  filterCount,
  filtersProblem,
  fromSavedQuery,
  NO_FILTERS,
  readShortcuts,
  savedQuery,
  searchParams,
  serverSearchProblem,
  suggestName,
  type FilterContext,
  type SearchFilters,
} from "./searchFilters.ts";

const context: FilterContext = {
  tags: [{ id: "t1", name: "Finance", keyword: "finance" }],
  folders: [
    { id: "f1", name: "Inbox", accountId: "a1", role: "inbox" },
    { id: "f2", name: "Projects", accountId: "a1", role: null },
  ],
};

const with_ = (f: Partial<SearchFilters>): SearchFilters => ({ ...NO_FILTERS, ...f });

describe("typed shortcuts (D10)", () => {
  it("turns the ten shortcuts into filters and keeps the rest as words", () => {
    const r = readShortcuts(
      "budget from:priya to:sam subject:plan tag:finance in:projects after:2026-01-31 before:2026-03-01 has:attachment is:unread is:flagged",
      NO_FILTERS,
      context,
    );
    expect(r.text).toBe("budget");
    expect(r.filters).toMatchObject({
      from: "priya",
      sentTo: "sam",
      subject: "plan",
      tagIds: ["t1"],
      folderIds: ["f2"],
      date: "between",
      after: "2026-01-31",
      // `before:` names the first day not included.
      before: "2026-02-28",
      hasAttachment: true,
      unread: true,
      flagged: true,
    });
    expect(r.added).toHaveLength(10);
  });

  it("leaves unknown names, bad days and query syntax as plain words", () => {
    const r = readShortcuts(
      'tag:nothing in:nowhere after:2026-02-30 OR "x" NOT y* has:pdf',
      NO_FILTERS,
      context,
    );
    expect(r.text).toBe('tag:nothing in:nowhere after:2026-02-30 OR "x" NOT y* has:pdf');
    expect(filterCount(r.filters)).toBe(0);
  });
});

describe("the request (D7, D9)", () => {
  it("sends fields and plain words, never syntax", () => {
    const now = new Date(2026, 5, 15, 12, 0, 0);
    const params = searchParams(
      " budget ",
      { scope: "folder", accountId: "a1", folderId: "f1" },
      with_({ from: "priya", tagIds: ["t1"], unread: true, date: "last7Days" }),
      context,
      now,
    );
    expect(params).toEqual({
      q: "budget",
      folderId: "f1",
      from: "priya",
      unread: true,
      keywords: ["finance"],
      after: Math.floor(new Date(2026, 5, 8).getTime() / 1000),
    });
    expect(
      searchParams("", { scope: "account", accountId: "a1" }, NO_FILTERS, context, now),
    ).toEqual({ accountId: "a1" });
  });

  it("includes the last day of Between and checks the days", () => {
    const f = with_({ date: "between", after: "2026-01-01", before: "2026-01-31" });
    const range = dateRange(f, new Date());
    expect(range.after).toBe(Math.floor(new Date(2026, 0, 1).getTime() / 1000));
    expect(range.before).toBe(Math.floor(new Date(2026, 1, 1).getTime() / 1000));
    expect(filtersProblem(f)).toBeNull();
    expect(
      filtersProblem(with_({ date: "between", after: "2026-02-01", before: "2026-01-01" })),
    ).toBe("The first day must come before the last day.");
    expect(filtersProblem(with_({ date: "between", after: "31/01/2026" }))).toBe(
      "Use a day as YYYY-MM-DD.",
    );
  });

  it("says why the mail server cannot be asked (D23)", () => {
    expect(serverSearchProblem(with_({ hasAttachment: true }))).toMatch(/attachments/);
    expect(serverSearchProblem(with_({ tagIds: ["t1"] }))).toMatch(/tags/);
    expect(serverSearchProblem(with_({ unread: true }))).toBeNull();
  });
});

describe("saved searches (D24)", () => {
  it("keeps words, filters and scope, and reads them back", () => {
    const filters = with_({ from: "priya", date: "last30Days", tagIds: ["t1"], folderIds: ["f2"] });
    const query = savedQuery(
      "budget",
      { scope: "folder", accountId: "a1", folderId: "f1" },
      filters,
      context,
    );
    expect(query).toEqual({
      text: "budget",
      scope: "folder",
      accountId: "a1",
      folderId: "f1",
      from: "priya",
      datePreset: "last30Days",
      tags: ["finance"],
      folders: ["f2"],
    });
    const back = fromSavedQuery(query, context);
    expect(back.text).toBe("budget");
    expect(back.scope).toEqual({ scope: "folder", accountId: "a1", folderId: "f1" });
    expect(back.filters).toEqual(filters);
    expect(back.missing).toBe(false);
  });

  it("runs on what is left when an account, folder or tag is gone", () => {
    const back = fromSavedQuery(
      {
        text: "x",
        scope: "folder",
        accountId: "a9",
        folderId: "f9",
        tags: ["gone"],
        folders: ["f9"],
      },
      context,
    );
    expect(back.scope).toEqual({ scope: "all" });
    expect(back.filters.tagIds).toEqual([]);
    expect(back.missing).toBe(true);
  });

  it("suggests a name from the words and filters", () => {
    expect(suggestName("budget", with_({ from: "priya", hasAttachment: true }), context)).toBe(
      "Budget From Priya With Attachment",
    );
    expect(suggestName("", NO_FILTERS, context)).toBe("Saved Search");
    expect(Array.from(suggestName("x".repeat(80), NO_FILTERS, context))).toHaveLength(60);
  });
});

it("names each set chip", () => {
  expect(
    chipLabels(
      with_({ from: "priya", date: "last7Days", tagIds: ["t1"], folderIds: ["f1"] }),
      context,
    ),
  ).toEqual(["From: priya", "Date: Last 7 Days", "Tag: Finance", "Folder: Inbox"]);
});
