import { afterEach, describe, expect, it, vi } from "vitest";

import {
  forgetRecentFolders,
  keepRecentFoldersOf,
  RECENT_FOLDERS,
  recentFolders,
  rememberFolder,
} from "./recentFolders.ts";

afterEach(() => {
  localStorage.clear();
  vi.restoreAllMocks();
});

describe("Recent Folders (D9)", () => {
  it("keeps the last three per account, newest first, as folder ids", () => {
    rememberFolder("work", "a");
    rememberFolder("work", "b");
    rememberFolder("work", "c");
    rememberFolder("work", "a");
    rememberFolder("work", "d");
    expect(RECENT_FOLDERS).toBe(3);
    expect(recentFolders("work")).toEqual(["d", "a", "c"]);
    expect(recentFolders("personal")).toEqual([]);
    rememberFolder("personal", "x");
    expect(recentFolders("personal")).toEqual(["x"]);
    expect(recentFolders("work")).toEqual(["d", "a", "c"]);
    // Ids only, never names.
    expect(localStorage.getItem("wemailit.mail.recentFolders")).toBe(
      JSON.stringify({ work: ["d", "a", "c"], personal: ["x"] }),
    );
  });

  it("ignores what it cannot read", () => {
    localStorage.setItem("wemailit.mail.recentFolders", "{not json");
    expect(recentFolders("work")).toEqual([]);
    localStorage.setItem("wemailit.mail.recentFolders", JSON.stringify({ work: [1, "a", null] }));
    expect(recentFolders("work")).toEqual(["a"]);
  });

  it("works without storage: no recent folders, nothing else changes", () => {
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    vi.spyOn(Storage.prototype, "removeItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    expect(() => {
      rememberFolder("work", "a");
      keepRecentFoldersOf([]);
      forgetRecentFolders();
    }).not.toThrow();
    expect(recentFolders("work")).toEqual([]);
  });

  it("works when the browser has no site storage at all", () => {
    const real = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    Object.defineProperty(globalThis, "localStorage", {
      configurable: true,
      get() {
        throw new Error("SecurityError");
      },
    });
    try {
      expect(() => {
        rememberFolder("work", "a");
      }).not.toThrow();
      expect(recentFolders("work")).toEqual([]);
    } finally {
      if (real) Object.defineProperty(globalThis, "localStorage", real);
    }
  });
});

describe("forgetting Recent Folders (L6)", () => {
  it("an account no longer listed (removed or unlinked) takes its folders with it", () => {
    rememberFolder("work", "a");
    rememberFolder("gone", "b");
    keepRecentFoldersOf(["work", "personal"]);
    expect(recentFolders("gone")).toEqual([]);
    expect(recentFolders("work")).toEqual(["a"]);
    keepRecentFoldersOf([]);
    expect(localStorage.getItem("wemailit.mail.recentFolders")).toBeNull();
  });

  it("sign-out forgets them all", () => {
    rememberFolder("work", "a");
    forgetRecentFolders();
    expect(localStorage.getItem("wemailit.mail.recentFolders")).toBeNull();
  });
});
