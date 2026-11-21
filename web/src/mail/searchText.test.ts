import { describe, expect, it } from "vitest";

import { SampleMailSource } from "./sampleSource.ts";
import { highlight, matches, parseSearch, searchProblem } from "./searchText.ts";

const hit = (fields: string[], text: string) => matches(fields, parseSearch(text));

describe("search text rules", () => {
  it("needs every word; the last may be the start of a longer word", () => {
    expect(hit(["Quarterly Numbers"], "quarterly numbers")).toBe(true);
    expect(hit(["Quarterly Numbers"], "quarterly numb")).toBe(true);
    expect(hit(["Quarterly Numbers"], "quart numbers")).toBe(false);
    expect(hit(["Quarterly Numbers"], "quarterly budget")).toBe(false);
    // Words may come from different fields.
    expect(hit(["Quarterly", "ada@example.com"], "quarterly ada")).toBe(true);
  });

  it("ignores case and accents, and treats syntax and punctuation as text", () => {
    expect(hit(["Grüße von Müller"], "GRUSSE")).toBe(false);
    expect(hit(["Grüße von Müller"], "muller")).toBe(true);
    expect(hit(["Café Crème"], "cafe creme")).toBe(true);
    expect(hit(["bob@example.org"], "bob@example.org")).toBe(true);
    expect(hit(["a or b"], "a OR b")).toBe(true);
    expect(hit(["apples"], "apples OR pears")).toBe(false);
    expect(hit(["anything"], "-- ** ()")).toBe(false);
    expect(parseSearch('NEAR(a b) "c"').phrases).toEqual([["near", "a"], ["b"], ["c"]]);
  });

  it("refuses text over the server's limits", () => {
    expect(searchProblem("a ".repeat(10))).toBeNull();
    expect(searchProblem("a ".repeat(11))).toMatch(/at most 200 characters and 10 words/);
    expect(searchProblem("x".repeat(200))).toBeNull();
    expect(searchProblem("x".repeat(201))).not.toBeNull();
    // Punctuation-only words do not count.
    expect(searchProblem(`${"- ".repeat(30)}a`)).toBeNull();
  });

  it("marks whole words as plain text pieces", () => {
    expect(highlight("Re: Quarterly <b>numbers</b>", parseSearch("quarterly numb"))).toEqual([
      { text: "Re: ", hit: false },
      { text: "Quarterly", hit: true },
      { text: " <b>", hit: false },
      { text: "numbers", hit: true },
      { text: "</b>", hit: false },
    ]);
    expect(highlight("Müller", parseSearch("muller"))).toEqual([{ text: "Müller", hit: true }]);
    expect(highlight("nothing", parseSearch("---"))).toEqual([{ text: "nothing", hit: false }]);
  });
});

describe("SampleMailSource search", () => {
  const source = new SampleMailSource();
  const base = { filter: "all", sort: "newest" } as const;

  it("finds conversations by subject, people and message text", async () => {
    const bySubject = await source.search({ ...base, text: "invoice 4471" });
    expect(bySubject.conversations.map((c) => c.id)).toEqual(["invoice"]);
    const byBody = await source.search({ ...base, text: "net 30" });
    expect(byBody.conversations.map((c) => c.id)).toContain("invoice");
    expect(byBody).toMatchObject({ total: byBody.returned });
  });

  it("leaves Junk and Trash out unless searched from inside them", async () => {
    const all = await source.search({ ...base, text: "contract" });
    expect(all.conversations.length).toBeGreaterThanOrEqual(2);
    const junk = await source.search({ ...base, text: "contract", folderId: "work-junk" });
    expect(junk.conversations).toEqual([]);
    const drafts = await source.search({ ...base, text: "contract", folderId: "work-drafts" });
    expect(drafts.conversations.every((c) => c.folderId === "work-drafts")).toBe(true);
  });

  it("applies the list filter and sort, and refuses long text", async () => {
    const unread = await source.search({ ...base, text: "contract", filter: "unread" });
    expect(unread.conversations.every((c) => c.unread)).toBe(true);
    const oldest = await source.search({ ...base, text: "the", sort: "oldest" });
    const times = oldest.conversations.map((c) => c.lastDate.getTime());
    expect(times).toEqual([...times].sort((a, b) => a - b));
    await expect(source.search({ ...base, text: "a ".repeat(11) })).rejects.toThrow(/10 words/);
  });
});
