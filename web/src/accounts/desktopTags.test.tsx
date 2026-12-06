/**
 * Settings → Tags in the desktop app (design/mockups/tags.html, D5): the same page as on
 * the web, reached through the desktop API adapter (`TauriMailClient`), the list kept on
 * this computer.
 */

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { TauriMailClient, type Invoke } from "../api/tauri.ts";
import type { DesktopAccountsClient } from "../api/tauriAccounts.ts";
import type { PreferencesApi } from "../preferences/usePreferences.ts";
import { tagsClient } from "../settings/tagsModel.ts";
import { DesktopSettings } from "./DesktopSettings.tsx";

const EMPTY = { tags: [], recentlyRemoved: [], found: [], maxTags: 20, maxNameLength: 40 };
// The five common tags (D3) as the app answers them, by name: the keywords and colours
// of `COMMON_TAGS` in crates/wemailit-core/src/tags.rs.
const COMMON = [
  { name: "Important", keyword: "$label1", color: "pink" },
  { name: "Later", keyword: "$label5", color: "grey" },
  { name: "Personal", keyword: "$label3", color: "green" },
  { name: "To Do", keyword: "$label4", color: "blue" },
  { name: "Work", keyword: "$label2", color: "amber" },
].map((t, i) => ({ id: String(i + 1), ...t, conversationCount: 0, messageCount: 0 }));

function app() {
  const calls: string[] = [];
  let list: unknown = EMPTY;
  const invoke = vi.fn<Invoke>((command) => {
    calls.push(command);
    if (command === "mail_tags") return Promise.resolve(list);
    if (command === "mail_tags_common") {
      list = { ...EMPTY, tags: COMMON };
      return Promise.resolve({ added: 5, list });
    }
    return Promise.reject(new Error(`unexpected ${command}`));
  });
  const tags = tagsClient(new TauriMailClient(invoke));
  if (!tags) throw new Error("the desktop client has tags");
  const accounts = {
    list: () => Promise.resolve([]),
  } as unknown as DesktopAccountsClient;
  const prefs = {} as PreferencesApi;
  return { calls, tags, accounts, prefs };
}

describe("Settings → Tags in the desktop app", () => {
  it("opens from Manage Tags and adds the common tags through the app", async () => {
    const { calls, tags, accounts, prefs } = app();
    render(
      <DesktopSettings
        client={accounts}
        prefs={prefs}
        toast={() => {}}
        onBack={() => {}}
        onAccountsChanged={() => {}}
        tags={tags}
        startPage="tags"
      />,
    );
    expect(await screen.findByRole("heading", { name: "No Tags Yet" })).toBeInTheDocument();
    const nav = screen.getByRole("navigation", { name: "Settings" });
    expect(within(nav).getByRole("button", { name: "Tags" })).toHaveAttribute(
      "aria-current",
      "page",
    );
    fireEvent.click(screen.getByRole("button", { name: "Add The Five Common Tags" }));
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: /Your Tags\s*5 of 20/ })).toBeInTheDocument();
    });
    for (const name of ["Important", "Later", "Personal", "To Do", "Work"]) {
      expect(screen.getByRole("button", { name: `Rename ${name}` })).toBeInTheDocument();
    }
    expect(calls).toContain("mail_tags_common");
  });

  it("has no Tags item without a tag client (no engine running)", () => {
    const { accounts, prefs } = app();
    render(
      <DesktopSettings
        client={accounts}
        prefs={prefs}
        toast={() => {}}
        onBack={() => {}}
        onAccountsChanged={() => {}}
      />,
    );
    const nav = screen.getByRole("navigation", { name: "Settings" });
    expect(within(nav).queryByRole("button", { name: "Tags" })).not.toBeInTheDocument();
  });
});
