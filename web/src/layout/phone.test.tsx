/**
 * The phone and two-pane layouts (design/mockups/phone-layout.html), with the window's
 * width and pointer faked through `matchMedia` (test/media.ts).
 */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { LONG_PRESS_MS } from "../mail/MessageList.tsx";
import { forgetAllRecentSearches } from "../mail/recentSearches.ts";
import { fakeWindow, resizeWindow, restoreWindow } from "../test/media.ts";
import { renderApp } from "../test/renderApp.tsx";
import { TOUCH_TIP_MS } from "../ui/inertProps.ts";

beforeAll(() => {
  // jsdom has no layout.
  Element.prototype.scrollIntoView = () => undefined;
});

afterEach(() => {
  vi.useRealTimers();
  restoreWindow();
  // Each test starts on the page's own history entry.
  window.history.replaceState(null, "");
});

const app = () => {
  const el = document.querySelector(".app");
  if (!(el instanceof HTMLElement)) throw new Error("no app");
  return el;
};
const list = () => screen.getByRole("listbox", { name: "Conversations" });
const row = (name: RegExp) => within(list()).getByRole("option", { name });
const listTitle = () => {
  const title = document.getElementById("list-title");
  if (!title) throw new Error("no list heading");
  return title;
};
const choiceBar = () => screen.queryByRole("toolbar", { name: "Chosen Conversations" });

async function phone(options: { coarse?: boolean } = {}) {
  fakeWindow({ width: 390, coarse: options.coarse ?? true });
  await renderApp();
}

/** Signs in with Mailbox Login on a fake server and shows that person's mail. */
async function phoneWithServerMail() {
  fakeWindow({ width: 390, coarse: true });
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  await renderApp({ source: "server", clients: fake });
  await screen.findByRole("listbox", { name: "Conversations" });
  return fake;
}

describe("layout modes", () => {
  it("switches between one pane, two panes and the desktop as the window is resized", async () => {
    fakeWindow({ width: 1280 });
    await renderApp();
    expect(app()).toHaveAttribute("data-layout", "desktop");
    expect(screen.getByRole("navigation", { name: "Modules" })).toBeInTheDocument();
    expect(screen.getByRole("article")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Folders" })).not.toBeInTheDocument();

    resizeWindow(900);
    expect(app()).toHaveAttribute("data-layout", "two");
    // The rail and the folder pane go into the drawer; the reading pane stays.
    expect(screen.queryByRole("navigation", { name: "Modules" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Folders" })).toBeInTheDocument();
    expect(screen.getByRole("article")).toBeInTheDocument();
    expect(screen.queryByRole("complementary", { name: /Contact/ })).not.toBeInTheDocument();

    resizeWindow(390);
    expect(app()).toHaveAttribute("data-layout", "phone");
    // One screen: the list, with no conversation opened for the person.
    expect(screen.queryByRole("article")).not.toBeInTheDocument();
    expect(list()).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "New Message" })).toHaveClass("fab");

    resizeWindow(1280);
    expect(app()).toHaveAttribute("data-layout", "desktop");
    expect(screen.getByRole("navigation", { name: "Modules" })).toBeInTheDocument();
    expect(screen.getByRole("article")).toBeInTheDocument();
  });
});

describe("the drawer", () => {
  it("opens from Folders, takes the focus, and gives it back when it closes", async () => {
    await phone();
    const button = screen.getByRole("button", { name: "Folders" });
    expect(button).toHaveAttribute("aria-expanded", "false");
    button.focus();
    fireEvent.click(button);
    const drawer = await screen.findByRole("dialog", { name: "Folders And Settings" });
    expect(button).toHaveAttribute("aria-expanded", "true");
    expect(drawer).toHaveAttribute("aria-modal", "true");
    expect(drawer.contains(document.activeElement)).toBe(true);
    // The folder pane is in the drawer.
    expect(within(drawer).getByRole("navigation", { name: "Folders" })).toBeInTheDocument();

    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "Escape" });
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Folders And Settings" })).toBeNull();
    });
    expect(button).toHaveFocus();
  });

  it("closes when a folder is chosen, and the list shows that folder", async () => {
    await phone();
    fireEvent.click(screen.getByRole("button", { name: "Folders" }));
    const drawer = await screen.findByRole("dialog", { name: "Folders And Settings" });
    const folders = within(drawer).getByRole("navigation", { name: "Folders" });
    const other = within(folders)
      .getAllByRole("button")
      .find((b) => b.classList.contains("folder") && b.getAttribute("aria-current") !== "page");
    expect(other).toBeDefined();
    const name = other?.querySelector(".folder-name")?.textContent ?? "";
    fireEvent.click(other as HTMLElement);
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Folders And Settings" })).toBeNull();
    });
    if (name) expect(listTitle()).toHaveTextContent(name);
  });

  it("closes with the phone's Back", async () => {
    await phone();
    fireEvent.click(screen.getByRole("button", { name: "Folders" }));
    await screen.findByRole("dialog", { name: "Folders And Settings" });
    await waitFor(() => {
      expect(window.history.state).toEqual({ wemailitDepth: 1 });
    });
    act(() => {
      window.history.back();
    });
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Folders And Settings" })).toBeNull();
    });
  });
});

describe("reading on a phone", () => {
  it("opens a conversation full screen, and Back returns to the list", async () => {
    await phone();
    fireEvent.click(row(/Invoice #4471/));
    const reader = await screen.findByRole("article");
    expect(reader).toHaveClass("reader--phone");
    expect(within(reader).getByRole("heading", { level: 1 })).toHaveTextContent(
      "Invoice #4471 for October Hosting",
    );
    fireEvent.click(within(reader).getByRole("button", { name: "Back" }));
    await waitFor(() => {
      expect(screen.queryByRole("article")).toBeNull();
    });
    // Nothing opens by itself: the list stays.
    expect(list()).toBeInTheDocument();
  });

  it("goes back to the list with the phone's Back button", async () => {
    await phone();
    fireEvent.click(row(/Invoice #4471/));
    await screen.findByRole("article");
    await waitFor(() => {
      expect(window.history.state).toEqual({ wemailitDepth: 1 });
    });
    act(() => {
      window.history.back();
    });
    await waitFor(() => {
      expect(screen.queryByRole("article")).toBeNull();
    });
  });

  it("returns to the list after Archive, with the conversation gone", async () => {
    await phone();
    fireEvent.click(row(/Invoice #4471/));
    const reader = await screen.findByRole("article");
    fireEvent.click(within(reader).getByRole("button", { name: "Archive" }));
    await waitFor(() => {
      expect(screen.queryByRole("article")).toBeNull();
    });
    await waitFor(() => {
      expect(within(list()).queryByRole("option", { name: /Invoice #4471/ })).toBeNull();
    });
  });
});

describe("choosing by touch", () => {
  it("starts with a long press, then a tap adds a row", async () => {
    await phone();
    const invoice = row(/Invoice #4471/);
    vi.useFakeTimers();
    fireEvent.pointerDown(invoice, { pointerType: "touch", button: 0, clientX: 20, clientY: 20 });
    act(() => {
      vi.advanceTimersByTime(LONG_PRESS_MS);
    });
    fireEvent.pointerUp(invoice, { pointerType: "touch" });
    // The click after a long press is not a tap: nothing opens.
    fireEvent.click(invoice);
    vi.useRealTimers();
    expect(screen.queryByRole("article")).toBeNull();
    const bar = choiceBar();
    expect(bar).not.toBeNull();
    expect(within(bar as HTMLElement).getByRole("status")).toHaveTextContent("1 Selected");

    // While choosing, a tap adds (or removes) a row instead of opening it.
    const lunch = row(/Lunch/);
    fireEvent.pointerDown(lunch, { pointerType: "touch", button: 0 });
    fireEvent.pointerUp(lunch, { pointerType: "touch" });
    fireEvent.click(lunch);
    expect(within(choiceBar() as HTMLElement).getByRole("status")).toHaveTextContent("2 Selected");
    expect(screen.queryByRole("article")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Clear Choice" }));
    expect(choiceBar()).toBeNull();
  });

  it("does not start when the finger moves (a scroll)", async () => {
    await phone();
    const invoice = row(/Invoice #4471/);
    vi.useFakeTimers();
    fireEvent.pointerDown(invoice, { pointerType: "touch", button: 0, clientX: 20, clientY: 20 });
    fireEvent.pointerMove(invoice, { pointerType: "touch", clientX: 20, clientY: 60 });
    act(() => {
      vi.advanceTimersByTime(LONG_PRESS_MS);
    });
    vi.useRealTimers();
    expect(choiceBar()).toBeNull();
  });

  it("starts with a tap on the avatar", async () => {
    await phone();
    const invoice = row(/Invoice #4471/);
    const avatar = invoice.querySelector(".avatar");
    expect(avatar).not.toBeNull();
    fireEvent.click(avatar as Element);
    expect(screen.queryByRole("article")).toBeNull();
    expect(within(choiceBar() as HTMLElement).getByRole("status")).toHaveTextContent("1 Selected");
  });

  it("starts from Android's contextmenu after a touch", async () => {
    await phone();
    const invoice = row(/Invoice #4471/);
    fireEvent.pointerDown(invoice, { pointerType: "touch", button: 0 });
    fireEvent.contextMenu(invoice);
    // No desktop menu: choosing starts.
    expect(screen.queryByRole("menu")).toBeNull();
    expect(within(choiceBar() as HTMLElement).getByRole("status")).toHaveTextContent("1 Selected");
  });

  it("moves the chosen conversations to Trash from the choice bar and ends choosing", async () => {
    await phone();
    fireEvent.click(row(/Invoice #4471/).querySelector(".avatar") as Element);
    fireEvent.click(row(/Lunch/));
    fireEvent.click(within(choiceBar() as HTMLElement).getByRole("button", { name: "Delete" }));
    await waitFor(() => {
      expect(within(list()).queryByRole("option", { name: /Invoice #4471/ })).toBeNull();
    });
    expect(within(list()).queryByRole("option", { name: /Lunch/ })).toBeNull();
    expect(choiceBar()).toBeNull();
  });
});

describe("Move To on a phone", () => {
  it("is a sheet that stays open when the window is resized", async () => {
    await phone();
    fireEvent.click(row(/Invoice #4471/));
    const reader = await screen.findByRole("article");
    fireEvent.click(within(reader).getByRole("button", { name: "More" }));
    const more = await screen.findByRole("dialog", { name: "Invoice #4471 for October Hosting" });
    fireEvent.click(within(more).getByRole("button", { name: "Move To…" }));
    const sheet = await screen.findByRole("dialog", { name: "Move 1 Conversation" });
    expect(sheet).toHaveAttribute("aria-modal", "true");

    // The keyboard opening or the phone turning resizes the window: the sheet stays.
    resizeWindow(360);
    act(() => {
      window.dispatchEvent(new Event("resize"));
    });
    expect(screen.getByRole("dialog", { name: "Move 1 Conversation" })).toBeInTheDocument();

    fireEvent.keyDown(sheet, { key: "Escape" });
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Move 1 Conversation" })).toBeNull();
    });
  });
});

describe("Create Rule From This Message on a phone", () => {
  it("is in the reading screen's More sheet and opens the dialog", async () => {
    await phoneWithServerMail();
    fireEvent.click(row(/Welcome to the Test Mailbox/));
    const reader = await screen.findByRole("article");
    fireEvent.click(within(reader).getByRole("button", { name: "More" }));
    const more = await screen.findByRole("dialog", { name: /Welcome to the Test Mailbox/ });
    fireEvent.click(within(more).getByRole("button", { name: "Create Rule From This Message…" }));
    const dialog = await screen.findByRole("dialog", { name: "Create Rule From This Message" });
    expect(
      await within(dialog).findByRole("checkbox", { name: /Is From sender@example.test/ }),
    ).toBeChecked();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Create Rule From This Message" })).toBeNull();
    });
  });
});

describe("the composer on a phone", () => {
  it("is full screen, and Back asks to save the draft to Drafts", async () => {
    const fake = await phoneWithServerMail();
    fireEvent.click(screen.getByRole("button", { name: "New Message" }));
    const composer = await screen.findByRole("region", { name: "New Message" });
    const subject = within(composer).getByRole("textbox", { name: "Subject" });
    fireEvent.change(subject, { target: { value: "Keep this" } });

    // Back asks first (drafts.html, view 8); Keep Writing stays.
    fireEvent.click(within(composer).getByRole("button", { name: "Back" }));
    let ask = await screen.findByRole("alertdialog", { name: "Save This Draft?" });
    expect(within(ask).getByRole("button", { name: "Save Draft" })).toHaveFocus();
    fireEvent.click(within(ask).getByRole("button", { name: "Keep Writing" }));
    expect(screen.getByRole("region", { name: "New Message" })).toBeInTheDocument();

    fireEvent.click(within(composer).getByRole("button", { name: "Back" }));
    ask = await screen.findByRole("alertdialog", { name: "Save This Draft?" });
    fireEvent.click(within(ask).getByRole("button", { name: "Save Draft" }));
    await waitFor(() => {
      expect(screen.queryByRole("region", { name: "New Message" })).toBeNull();
    });
    expect(list()).toBeInTheDocument();
    expect(await screen.findByText(/Saved To Drafts: “Keep this”/)).toBeInTheDocument();
    const saved = [...fake.savedDrafts(FAKE_MAILBOX.email).values()];
    expect(saved.map((d) => d.subject)).toEqual(["Keep this"]);
  });

  it("offers Plain Text and Discard Draft in More, which moves it to Trash with Undo", async () => {
    const fake = await phoneWithServerMail();
    fireEvent.click(screen.getByRole("button", { name: "New Message" }));
    const composer = await screen.findByRole("region", { name: "New Message" });
    fireEvent.change(within(composer).getByRole("textbox", { name: "Subject" }), {
      target: { value: "Gone soon" },
    });
    fireEvent.click(within(composer).getByRole("button", { name: "More" }));
    const more = await screen.findByRole("dialog", { name: "Message Options" });
    expect(within(more).getByRole("button", { name: "Plain Text" })).toBeInTheDocument();
    // No question: the draft goes to Trash, and Undo is offered (drafts.html, view 4).
    fireEvent.click(within(more).getByRole("button", { name: "Discard Draft" }));
    await waitFor(() => {
      expect(screen.queryByRole("region", { name: "New Message" })).toBeNull();
    });
    expect(await screen.findByText("Draft Moved To Trash.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Undo" })).toBeInTheDocument();
    // A never-saved draft was saved first, then moved: it is in Trash, not in Drafts.
    await waitFor(() => {
      expect([...fake.trashedDrafts(FAKE_MAILBOX.email).values()].map((d) => d.subject)).toEqual([
        "Gone soon",
      ]);
    });
    expect(fake.savedDrafts(FAKE_MAILBOX.email).size).toBe(0);
  });

  it("says so when a tapped draft cannot be opened", async () => {
    const fake = await phoneWithServerMail();
    fake.storeOtherDraft(FAKE_MAILBOX.email, { subject: "Budget", text: "Numbers" });
    fake.mail.openDraft = () => Promise.reject(new Error("The draft is no longer in Drafts."));
    fireEvent.click(screen.getByRole("button", { name: "Folders" }));
    const drawer = await screen.findByRole("dialog", { name: "Folders And Settings" });
    const folders = within(drawer).getByRole("navigation", { name: "Folders" });
    fireEvent.click(within(folders).getAllByRole("button", { name: /^Drafts/ })[0] as HTMLElement);
    fireEvent.click(await within(list()).findByRole("option", { name: /Budget/ }));
    expect(
      await screen.findByText("Could not open this draft: The draft is no longer in Drafts."),
    ).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Budget" })).toBeNull();
  });
});

describe("search on a phone", () => {
  it("opens a search screen, searches on the keyboard's Search key, and Back ends it", async () => {
    await phone();
    expect(listTitle()).toHaveTextContent("All Inboxes");
    fireEvent.click(screen.getByRole("button", { name: "Search" }));
    const box = await screen.findByRole("searchbox", { name: "Search All Mail" });
    expect(box).toHaveFocus();
    fireEvent.change(box, { target: { value: "invoice" } });
    fireEvent.keyDown(box, { key: "Enter" });
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("Results For “invoice”");
    });
    expect(within(list()).getAllByRole("option")).toHaveLength(1);

    fireEvent.click(within(screen.getByRole("search")).getByRole("button", { name: "Back" }));
    await waitFor(() => {
      expect(screen.queryByRole("searchbox")).toBeNull();
    });
    await waitFor(() => {
      expect(listTitle()).toHaveTextContent("All Inboxes");
    });
  });

  it("shows suggestions under the bar and filters in a Filters sheet (search.html D30)", async () => {
    await phone();
    fireEvent.click(screen.getByRole("button", { name: "Search" }));
    const box = await screen.findByRole("searchbox", { name: "Search All Mail" });
    // The suggestions open under the bar, as in the wide window: here a recent search.
    fireEvent.change(box, { target: { value: "invoice" } });
    fireEvent.keyDown(box, { key: "Enter" });
    fireEvent.focus(box);
    fireEvent.change(box, { target: { value: "" } });
    const pop = screen.getByRole("listbox", { name: "Search Suggestions" });
    expect(within(pop).getByRole("option", { name: /invoice/ })).toBeInTheDocument();
    expect(box).toHaveAttribute("aria-controls", "search-pop");
    fireEvent.keyDown(box, { key: "Escape" });
    expect(screen.queryByRole("listbox", { name: "Search Suggestions" })).toBeNull();

    const bar = screen.getByRole("search");
    fireEvent.click(within(bar).getByRole("button", { name: "Filters" }));
    const sheet = await screen.findByRole("dialog", { name: "Filters" });
    expect(sheet).toHaveAttribute("aria-modal", "true");
    expect(within(sheet).getByLabelText("Sent To")).toBeInTheDocument();
    fireEvent.change(within(sheet).getByLabelText("From"), { target: { value: "priya" } });
    fireEvent.click(within(sheet).getByLabelText("Unread"));
    fireEvent.click(within(sheet).getByRole("button", { name: "Show Results" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Filters" })).toBeNull();
    });
    const chips = screen.getByRole("toolbar", { name: "Search Filters" });
    expect(
      within(chips).getByRole("button", { name: "From: priya, Remove Filter" }),
    ).toBeInTheDocument();
    expect(within(chips).getByRole("button", { name: "Unread" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    forgetAllRecentSearches();
  });
});

describe("greyed controls on a touch screen", () => {
  it("explain themselves on a tap, out loud, for a few seconds", async () => {
    await phone();
    // The sample data cannot send: New Message is greyed (More Filters works now).
    const write = screen.getByRole("button", { name: "New Message" });
    vi.useFakeTimers();
    fireEvent.pointerDown(write, { pointerType: "touch", button: 0 });
    fireEvent.click(write);
    const tip = document.querySelector(".inert-tooltip");
    expect(tip).toHaveTextContent("New MessageNot Available Yet");
    expect(screen.getByText("New Message: Not Available Yet")).toHaveAttribute(
      "aria-live",
      "polite",
    );
    act(() => {
      vi.advanceTimersByTime(TOUCH_TIP_MS);
    });
    vi.useRealTimers();
    expect(document.querySelector(".inert-tooltip")).toBeNull();
  });
});

describe("two panes", () => {
  it("has a working More with Contact Details in the reading pane's place", async () => {
    fakeWindow({ width: 900 });
    await renderApp();
    const reader = screen.getByRole("article");
    const more = within(reader).getByRole("button", { name: "More" });
    expect(more).toHaveAttribute("aria-haspopup", "menu");
    fireEvent.click(more);
    const menu = await screen.findByRole("menu", { name: "More Actions" });
    fireEvent.click(within(menu).getByRole("menuitem", { name: /^Contact Details/ }));
    const page = await screen.findByRole("article", { name: /./ });
    expect(page).toHaveClass("contact-page");
    fireEvent.click(within(page).getByRole("button", { name: "Back" }));
    await waitFor(() => {
      expect(document.querySelector(".contact-page")).toBeNull();
    });
    expect(screen.getByRole("article")).toHaveAttribute("data-mail-reader");
  });
});
