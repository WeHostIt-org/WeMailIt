import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { renderApp } from "../test/renderApp.tsx";
import type { SearchQuery } from "./model.ts";
import { forgetAllRecentSearches } from "./recentSearches.ts";
import { SampleMailSource } from "./sampleSource.ts";

const box = () => screen.getByRole("searchbox", { name: "Search All Mail" });
const listTitle = () => {
  const title = document.getElementById("list-title");
  if (!title) throw new Error("no list heading");
  return title;
};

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
const enter = () => {
  fireEvent.keyDown(box(), { key: "Enter" });
};
/** Every recent search kept in this browser, whoever signed in. */
const storedRecent = () =>
  Object.keys(localStorage)
    .filter((k) => k.startsWith("wemailit.recentSearches."))
    .flatMap((k) => JSON.parse(localStorage.getItem(k) ?? "[]") as string[]);

afterEach(() => {
  forgetAllRecentSearches();
});

describe("mail search (search.html)", () => {
  it("reads a typed shortcut into a chip and sends a field, never the syntax", async () => {
    const { source, calls } = spySource();
    await renderApp({ source });
    box().focus();
    type("is:unread ");
    // The shortcut left the box and became a filter.
    expect(box()).toHaveValue("");
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("Filtered Results");
    });
    const last = calls.at(-1);
    expect(last?.text).toBe("");
    expect(last?.params?.unread).toBe(true);
    expect(JSON.stringify(last?.params)).not.toContain("is:unread");
    const chips = screen.getByRole("toolbar", { name: "Search Filters" });
    expect(within(chips).getByRole("button", { name: "Unread" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByText(/^Filter added: unread$/)).toBeInTheDocument();
    // Removing the only filter with no words ends the search.
    fireEvent.click(within(chips).getByRole("button", { name: "Unread" }));
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("All Inboxes");
    });
  });

  it("searches All Accounts by default and narrows with the scope button", async () => {
    const { source, calls } = spySource();
    await renderApp({ source });
    const scope = screen.getByRole("button", { name: /^Search In: All Accounts/ });
    fireEvent.click(scope);
    const menu = screen.getByRole("menu");
    // Nothing is open yet: This Folder and This Account name no place.
    expect(within(menu).getByRole("menuitemradio", { name: /^This Folder/ })).toBeDisabled();
    expect(within(menu).getByRole("menuitemradio", { name: "All Accounts" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    fireEvent.keyDown(menu, { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
    box().focus();
    type("invoice");
    enter();
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("Results For “invoice”");
    });
    expect(calls.at(-1)?.accountId).toBeUndefined();
    expect(calls.at(-1)?.folderId).toBeUndefined();
    expect(screen.getByText(/All Accounts · Except Junk And Trash$/)).toBeVisible();
  });

  it("keeps recent searches on this device only, each removable", async () => {
    const { source } = spySource();
    await renderApp({ source });
    box().focus();
    type("invoice");
    enter();
    expect(storedRecent()).toEqual(["invoice"]);
    // Escape closes the suggestions first, then ends the search.
    fireEvent.keyDown(box(), { key: "Escape" });
    fireEvent.keyDown(box(), { key: "Escape" });
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("All Inboxes");
    });
    fireEvent.blur(box());
    fireEvent.focus(box());
    const pop = screen.getByRole("listbox", { name: "Search Suggestions" });
    expect(within(pop).getByRole("option", { name: /invoice/ })).toBeInTheDocument();
    fireEvent.click(
      within(pop).getByRole("button", { name: "Remove invoice From Recent Searches" }),
    );
    expect(storedRecent()).toEqual([]);
  });

  it("No Results says what was searched and offers Junk And Trash", async () => {
    const { source, calls } = spySource();
    await renderApp({ source });
    box().focus();
    type("zzzznothing");
    enter();
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("No Results");
    });
    expect(screen.getByRole("heading", { name: "Nothing Found" })).toBeVisible();
    expect(screen.getByText(/Not searched: the rest of messages never opened/)).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Search Junk And Trash Too" }));
    await waitFor(() => {
      expect(calls.at(-1)?.params?.includeJunkAndTrash).toBe(true);
    });
  });

  it("More Filters fills several filters at once", async () => {
    const { source, calls } = spySource();
    await renderApp({ source });
    fireEvent.click(screen.getByRole("button", { name: "More Filters" }));
    const dialog = screen.getByRole("dialog", { name: "More Filters" });
    fireEvent.change(within(dialog).getByLabelText("From"), { target: { value: "priya" } });
    fireEvent.click(within(dialog).getByLabelText("Flagged"));
    fireEvent.click(within(dialog).getByRole("button", { name: "Search" }));
    await waitFor(() => {
      expect(calls.at(-1)?.params).toMatchObject({ from: "priya", flagged: true });
    });
    const chips = screen.getByRole("toolbar", { name: "Search Filters" });
    expect(
      within(chips).getByRole("button", { name: "From: priya, Remove Filter" }),
    ).toBeInTheDocument();
  });
});
