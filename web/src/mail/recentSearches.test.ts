import { afterEach, describe, expect, it } from "vitest";

import {
  addRecentSearch,
  clearRecentSearches,
  forgetAllRecentSearches,
  MAX_RECENT_SEARCHES,
  recentSearches,
  recentSearchesOn,
  removeRecentSearch,
  setRecentSearchesOn,
} from "./recentSearches.ts";

afterEach(() => {
  window.localStorage.clear();
});

describe("recent searches (D4)", () => {
  it("keeps the last 8 per person, newest first, each once", () => {
    for (let i = 1; i <= 10; i += 1) addRecentSearch("p1", `word${String(i)}`);
    addRecentSearch("p1", "WORD9");
    const texts = recentSearches("p1").map((r) => r.text);
    expect(texts).toHaveLength(MAX_RECENT_SEARCHES);
    expect(texts[0]).toBe("WORD9");
    expect(texts).not.toContain("word9");
    expect(recentSearches("p2")).toEqual([]);
  });

  it("removes one, clears all, and is forgotten at Sign Out", () => {
    addRecentSearch("p1", "budget");
    addRecentSearch("p1", "invoice");
    removeRecentSearch("p1", "budget");
    expect(recentSearches("p1").map((r) => r.text)).toEqual(["invoice"]);
    clearRecentSearches("p1");
    expect(recentSearches("p1")).toEqual([]);
    addRecentSearch("p1", "a");
    addRecentSearch("p2", "b");
    forgetAllRecentSearches();
    expect(recentSearches("p1")).toEqual([]);
    expect(recentSearches("p2")).toEqual([]);
  });

  it("keeps nothing when turned off", () => {
    addRecentSearch("p1", "budget");
    setRecentSearchesOn("p1", false);
    expect(recentSearchesOn("p1")).toBe(false);
    expect(recentSearches("p1")).toEqual([]);
    addRecentSearch("p1", "again");
    expect(recentSearches("p1")).toEqual([]);
    setRecentSearchesOn("p1", true);
    addRecentSearch("p1", "again");
    expect(recentSearches("p1").map((r) => r.text)).toEqual(["again"]);
  });

  it("never fails on stored rubbish", () => {
    window.localStorage.setItem("wemailit.recentSearches.p1", "{not json");
    expect(recentSearches("p1")).toEqual([]);
    window.localStorage.setItem("wemailit.recentSearches.p1", JSON.stringify([1, "ok", ""]));
    expect(recentSearches("p1").map((r) => r.text)).toEqual(["ok"]);
  });
});
