/**
 * The phone layout across layout switches, the page's back stack, focus, and the
 * desktop's untouched history (design/mockups/phone-layout.html).
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FAKE_MAILBOX, FAKE_SETUP_CODE, FakeServer } from "../api/fake.ts";
import { LONG_PRESS_MS } from "../mail/MessageList.tsx";
import { fakeWindow, resizeWindow, restoreWindow } from "../test/media.ts";
import { engineOk, renderApp } from "../test/renderApp.tsx";
import { depthOf } from "./backStack.ts";

beforeAll(() => {
  // jsdom has no layout.
  Element.prototype.scrollIntoView = () => undefined;
});

afterEach(() => {
  vi.useRealTimers();
  restoreWindow();
  window.history.replaceState(null, "");
});

const list = () => screen.getByRole("listbox", { name: "Conversations" });
const row = (name: RegExp) => within(list()).getByRole("option", { name });
const listed = (name: RegExp) => within(list()).queryByRole("option", { name });
const depth = () => depthOf(window.history.state);

async function serverMail(width: number) {
  fakeWindow({ width, coarse: width < 1100 });
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  await renderApp({ source: "server", clients: fake });
  await screen.findByRole("listbox", { name: "Conversations" });
  return fake;
}

function longPress(el: HTMLElement) {
  vi.useFakeTimers();
  fireEvent.pointerDown(el, { pointerType: "touch", button: 0, clientX: 10, clientY: 10 });
  act(() => {
    vi.advanceTimersByTime(LONG_PRESS_MS);
  });
  fireEvent.pointerUp(el, { pointerType: "touch" });
  fireEvent.click(el);
  vi.useRealTimers();
}

describe("the phone's reading screen acts only on what it shows (review 1)", () => {
  it("drops a touch choice made in two panes when the window narrows", async () => {
    fakeWindow({ width: 900, coarse: true });
    await renderApp();
    fireEvent.click(row(/Invoice #4471/));
    longPress(row(/Lunch/));
    expect(screen.getByRole("toolbar", { name: "Chosen Conversations" })).toBeInTheDocument();

    resizeWindow(390);
    const reader = screen.getByRole("article");
    expect(within(reader).getByRole("heading", { level: 1 })).toHaveTextContent(
      "Invoice #4471 for October Hosting",
    );
    fireEvent.click(within(reader).getByRole("button", { name: "Archive" }));
    await waitFor(() => {
      expect(listed(/Invoice #4471/)).toBeNull();
    });
    // The row chosen before stays where it was.
    expect(listed(/Lunch/)).not.toBeNull();
  });

  it("drops a desktop Ctrl+click choice when the window narrows", async () => {
    fakeWindow({ width: 1280 });
    await renderApp();
    fireEvent.click(row(/Invoice #4471/));
    fireEvent.click(row(/Nightly Build/), { ctrlKey: true });
    fireEvent.click(row(/Lunch/), { ctrlKey: true });

    resizeWindow(390);
    const reader = screen.getByRole("article");
    const shown = within(reader).getByRole("heading", { level: 1 }).textContent;
    expect(shown).toContain("Invoice #4471");
    fireEvent.click(within(reader).getByRole("button", { name: "Archive" }));
    await waitFor(() => {
      expect(listed(/Invoice #4471/)).toBeNull();
    });
    expect(listed(/Lunch/)).not.toBeNull();
    expect(listed(/Nightly Build/)).not.toBeNull();
  });
});

describe("the desktop Move To picker on a touch screen (review 2)", () => {
  it("stays open when only the height changes (the keyboard), and closes on a new width", async () => {
    fakeWindow({ width: 1280, coarse: true });
    await renderApp();
    const reader = screen.getByRole("article");
    fireEvent.click(within(reader).getByRole("button", { name: /^Move To/ }));
    const picker = await screen.findByRole("dialog", { name: "Move To Folder" });
    expect(within(picker).getByRole("combobox", { name: "Filter Folders" })).toHaveFocus();
    act(() => {
      window.dispatchEvent(new Event("resize"));
    });
    expect(screen.getByRole("dialog", { name: "Move To Folder" })).toBeInTheDocument();
    resizeWindow(1200);
    expect(screen.queryByRole("dialog", { name: "Move To Folder" })).toBeNull();
  });
});

describe("one back stack for the page (review 3, 4, 17)", () => {
  it("gives First Time Setup's Steps sheet a Back step", async () => {
    fakeWindow({ width: 390, coarse: true });
    render(
      <App
        clients={new FakeServer({ start: "setupRequired" })}
        runtime="web"
        loadEngineInfo={engineOk}
      />,
    );
    // Welcome is in the sign-in frame, without a step list: the sheet starts on step 2.
    await screen.findByRole("heading", { level: 1, name: "Set Up This WeMailIt Server" });
    fireEvent.change(screen.getByLabelText("Setup Code"), { target: { value: FAKE_SETUP_CODE } });
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    await screen.findByRole("heading", { level: 1, name: "Create The Administrator" });
    fireEvent.click(screen.getByRole("button", { name: "Steps" }));
    await screen.findByRole("dialog", { name: "Server Setup" });
    await waitFor(() => {
      expect(depth()).toBe(1);
    });
    act(() => {
      window.history.back();
    });
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Server Setup" })).toBeNull();
    });
    // Still in setup, on the same step.
    expect(
      screen.getByRole("heading", { level: 1, name: "Create The Administrator" }),
    ).toBeInTheDocument();
  });

  it("gives the drawer's entry back when the drawer leaves with the mail window", async () => {
    fakeWindow({ width: 390, coarse: true });
    await renderApp();
    fireEvent.click(screen.getByRole("button", { name: "Folders" }));
    const drawer = await screen.findByRole("dialog", { name: "Folders And Settings" });
    await waitFor(() => {
      expect(depth()).toBe(1);
    });
    fireEvent.click(within(drawer).getByRole("button", { name: /Account Security/ }));
    await screen.findByRole("heading", { level: 1, name: /Account Security/ });
    await waitFor(() => {
      expect(depth()).toBe(0);
    });
  });

  it("pushes no history on the desktop: on start, for menus and for the composer", async () => {
    const before = window.history.length;
    await serverMail(1280);
    fireEvent.contextMenu(within(list()).getAllByRole("option")[0] as HTMLElement);
    await screen.findByRole("menu");
    fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" });
    fireEvent.click(screen.getByRole("button", { name: "New Message" }));
    await screen.findByRole("region", { name: "New Message" });
    await act(async () => {
      await Promise.resolve();
    });
    expect(window.history.length).toBe(before);
    expect(window.history.state).toBeNull();
  });

  it("closes the phone composer with the system Back and keeps the draft", async () => {
    await serverMail(390);
    fireEvent.click(screen.getByRole("button", { name: "New Message" }));
    const composer = await screen.findByRole("region", { name: "New Message" });
    fireEvent.change(within(composer).getByRole("textbox", { name: "Subject" }), {
      target: { value: "Still here" },
    });
    await waitFor(() => {
      expect(depth()).toBe(1);
    });
    act(() => {
      window.history.back();
    });
    await waitFor(() => {
      expect(screen.queryByRole("region", { name: "New Message" })).toBeNull();
    });
    fireEvent.click(screen.getByRole("button", { name: "New Message" }));
    const again = await screen.findByRole("region", { name: "New Message" });
    expect(within(again).getByRole("textbox", { name: "Subject" })).toHaveValue("Still here");
  });

  it("steps back from Move To to the conversation, then to the list", async () => {
    fakeWindow({ width: 390, coarse: true });
    await renderApp();
    fireEvent.click(row(/Invoice #4471/));
    const reader = await screen.findByRole("article");
    fireEvent.click(within(reader).getByRole("button", { name: "More" }));
    const more = await screen.findByRole("dialog", { name: "Invoice #4471 for October Hosting" });
    fireEvent.click(within(more).getByRole("button", { name: "Move To…" }));
    await screen.findByRole("dialog", { name: "Move 1 Conversation" });
    // More closed and Move To opened in one click: still one step above the reading one.
    await waitFor(() => {
      expect(depth()).toBe(2);
    });
    act(() => {
      window.history.back();
    });
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Move 1 Conversation" })).toBeNull();
    });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("article")).toBeInTheDocument();
    await waitFor(() => {
      expect(depth()).toBe(1);
    });
    act(() => {
      window.history.back();
    });
    await waitFor(() => {
      expect(screen.queryByRole("article")).toBeNull();
    });
  });
});

describe("turning a phone on its side (review 5, 6)", () => {
  it("closes the More sheet, and it does not come back later", async () => {
    fakeWindow({ width: 390, coarse: true });
    await renderApp();
    fireEvent.click(row(/Invoice #4471/));
    fireEvent.click(
      within(await screen.findByRole("article")).getByRole("button", { name: "More" }),
    );
    await screen.findByRole("dialog", { name: "Invoice #4471 for October Hosting" });
    resizeWindow(900);
    expect(screen.queryByRole("dialog")).toBeNull();
    resizeWindow(390);
    expect(screen.getByRole("article")).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("closes Move To instead of showing the desktop picker in a corner", async () => {
    fakeWindow({ width: 390, coarse: true });
    await renderApp();
    fireEvent.click(row(/Invoice #4471/));
    fireEvent.click(
      within(await screen.findByRole("article")).getByRole("button", { name: "More" }),
    );
    const more = await screen.findByRole("dialog", { name: "Invoice #4471 for October Hosting" });
    fireEvent.click(within(more).getByRole("button", { name: "Move To…" }));
    await screen.findByRole("dialog", { name: "Move 1 Conversation" });
    resizeWindow(900);
    expect(screen.queryByRole("dialog", { name: "Move 1 Conversation" })).toBeNull();
    expect(screen.queryByRole("dialog", { name: "Move To Folder" })).toBeNull();
  });

  it("closes the row menu sheet", async () => {
    fakeWindow({ width: 390, coarse: true });
    await renderApp();
    fireEvent.contextMenu(row(/Invoice #4471/));
    await screen.findByRole("dialog", { name: "Conversation Actions" });
    resizeWindow(900);
    expect(screen.queryByRole("dialog", { name: "Conversation Actions" })).toBeNull();
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("asks the composer's question again in the wider layout", async () => {
    await serverMail(390);
    fireEvent.click(screen.getByRole("button", { name: "New Message" }));
    const composer = await screen.findByRole("region", { name: "New Message" });
    fireEvent.change(within(composer).getByRole("textbox", { name: "Subject" }), {
      target: { value: "Half written" },
    });
    // Back asks whether to save it (drafts.html, view 8), in a sheet.
    fireEvent.click(within(composer).getByRole("button", { name: "Back" }));
    const sheet = await screen.findByRole("alertdialog", { name: "Save This Draft?" });
    expect(sheet.closest(".sheet")).not.toBeNull();

    resizeWindow(900);
    const ask = await screen.findByRole("alertdialog", { name: "Save This Draft?" });
    // Now the composer's own dialog, not a sheet.
    expect(ask.closest(".sheet")).toBeNull();
    fireEvent.click(within(ask).getByRole("button", { name: "Keep Writing" }));
    expect(screen.getByRole("region", { name: "New Message" })).toBeInTheDocument();
  });
});

describe("a popped-out composer keeps its dialogs (review 7)", () => {
  it("does not ask in a sheet when the main window is narrow", async () => {
    await serverMail(1280);
    fireEvent.click(screen.getByRole("button", { name: "New Message" }));
    const composer = await screen.findByRole("region", { name: "New Message" });
    fireEvent.change(within(composer).getByRole("textbox", { name: "Subject" }), {
      target: { value: "Popped" },
    });
    fireEvent.keyDown(composer, { key: "O", ctrlKey: true, shiftKey: true });
    const win = await screen.findByRole("dialog", { name: /— WeMailIt$/ });
    resizeWindow(390);
    const popped = within(win).getByRole("region", { name: "New Message" });
    fireEvent.click(within(popped).getByRole("button", { name: "Close" }));
    const ask = await within(win).findByRole("alertdialog", { name: "Save This Draft?" });
    expect(ask.closest(".sheet")).toBeNull();
    await act(async () => {
      await Promise.resolve();
    });
    expect(depth()).toBe(0);
  });
});

describe("focus on the phone and in two panes (review 8)", () => {
  it("moves to the conversation's heading, and back to its row", async () => {
    fakeWindow({ width: 390, coarse: true });
    await renderApp();
    fireEvent.click(row(/Invoice #4471/));
    const reader = await screen.findByRole("article");
    expect(within(reader).getByRole("heading", { level: 1 })).toHaveFocus();
    fireEvent.click(within(reader).getByRole("button", { name: "Back" }));
    await waitFor(() => {
      expect(row(/Invoice #4471/)).toHaveFocus();
    });
  });

  it("returns to More after Contact Details on the phone", async () => {
    fakeWindow({ width: 390, coarse: true });
    await renderApp();
    fireEvent.click(row(/Invoice #4471/));
    const reader = await screen.findByRole("article");
    fireEvent.click(within(reader).getByRole("button", { name: "More" }));
    const more = await screen.findByRole("dialog", { name: "Invoice #4471 for October Hosting" });
    fireEvent.click(within(more).getByRole("button", { name: /^Contact Details/ }));
    const page = document.querySelector(".contact-page");
    expect(page).not.toBeNull();
    fireEvent.click(within(page as HTMLElement).getByRole("button", { name: "Back" }));
    await waitFor(() => {
      expect(document.querySelector(".contact-page")).toBeNull();
    });
    expect(within(screen.getByRole("article")).getByRole("button", { name: "More" })).toHaveFocus();
  });

  it("returns to More after Contact Details in two panes", async () => {
    fakeWindow({ width: 900 });
    await renderApp();
    fireEvent.click(within(screen.getByRole("article")).getByRole("button", { name: "More" }));
    const menu = await screen.findByRole("menu", { name: "More Actions" });
    fireEvent.click(within(menu).getByRole("menuitem", { name: /^Contact Details/ }));
    const page = document.querySelector(".contact-page");
    fireEvent.click(within(page as HTMLElement).getByRole("button", { name: "Back" }));
    await waitFor(() => {
      expect(document.querySelector(".contact-page")).toBeNull();
    });
    expect(within(screen.getByRole("article")).getByRole("button", { name: "More" })).toHaveFocus();
  });
});

describe("the row menu after a pen or a key (review 10)", () => {
  it("opens the menu for a pen's barrel-button right-click", async () => {
    fakeWindow({ width: 1280, coarse: true });
    await renderApp();
    const invoice = row(/Invoice #4471/);
    fireEvent.pointerDown(invoice, { pointerType: "pen", button: 2 });
    fireEvent.contextMenu(invoice);
    expect(await screen.findByRole("menu")).toBeInTheDocument();
  });

  it("opens the menu for the Menu key right after a tap", async () => {
    fakeWindow({ width: 1280 });
    await renderApp();
    const invoice = row(/Invoice #4471/);
    fireEvent.pointerDown(invoice, { pointerType: "touch", button: 0 });
    fireEvent.pointerUp(invoice, { pointerType: "touch" });
    fireEvent.click(invoice);
    fireEvent.keyDown(invoice, { key: "ContextMenu" });
    fireEvent.contextMenu(invoice);
    expect(await screen.findByRole("menu")).toBeInTheDocument();
    expect(screen.queryByRole("toolbar", { name: "Chosen Conversations" })).toBeNull();
  });
});
