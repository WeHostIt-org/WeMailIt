import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FakeServer } from "../api/fake.ts";
import { createDesktopHost, type Invoke, type WindowCloseGuard } from "../api/tauri.ts";
import { memoryFirstRunStore } from "../start/firstRun.ts";
import { engineOk } from "../test/renderApp.tsx";

beforeAll(() => {
  // jsdom has no layout.
  Element.prototype.scrollIntoView = () => undefined;
});

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

const SYNC = {
  state: "finished",
  contacts: 0,
  startedAt: null,
  finding: false,
  booksDone: 0,
  booksTotal: 0,
  finishedAt: 1_700_000_000,
  outcome: "synced",
  complete: true,
  tried: [],
  reason: null,
  limit: null,
  errorCode: null,
  errorMessage: null,
  running: false,
  background: false,
  lastSyncedAt: Math.floor(Date.now() / 1000),
};

const book = (id: string, name: string, personal: boolean) => ({
  id,
  accountId: "1",
  name,
  readOnly: false,
  personal,
  contacts: 0,
  lastSyncedAt: SYNC.lastSyncedAt,
});

/**
 * The desktop app with one account and two writable address books (the second is the
 * account's own, `personal`), and a window-close guard that records what the page set.
 */
function desktop() {
  const invoke = vi.fn<Invoke>((command) => {
    switch (command) {
      case "startup_status":
        return Promise.resolve({ status: "ok", dataDir: "G:/data" });
      case "mail_accounts":
        return Promise.resolve([{ id: "1", email: "ada@example.com", displayName: "Ada" }]);
      case "account_list":
        return Promise.resolve([
          {
            id: "1",
            email: "ada@example.com",
            displayName: "Ada",
            kind: "mailcow",
            imap: { host: "mail.example.com", port: 993, security: "tls" },
            smtp: { host: "mail.example.com", port: 587, security: "starttls" },
            lastSyncedAt: null,
            state: null,
          },
        ]);
      case "mail_folders":
        return Promise.resolve([]);
      case "mail_address_books":
        return Promise.resolve({
          accounts: [
            {
              accountId: "1",
              books: [book("4", "Team Notes", false), book("5", "Adressbuch", true)],
              sync: SYNC,
            },
          ],
        });
      case "mail_contacts_sync_status":
      case "mail_contacts_sync":
        return Promise.resolve(SYNC);
      case "mail_contacts_query":
        return Promise.resolve({ items: [], total: 0, offset: 0, limit: 200 });
      default:
        // Tauri rejects with the command's error value, not an Error.
        // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
        return Promise.reject({ status: 404, code: "not_found", message: "Not found." });
    }
  });
  let onClose: (() => void) | null = null;
  const windowClose = {
    guard: vi.fn<WindowCloseGuard["guard"]>((next) => {
      onClose = next;
      return Promise.resolve();
    }),
    close: vi.fn<WindowCloseGuard["close"]>(() => Promise.resolve()),
  };
  render(
    <App
      clients={new FakeServer({ start: "unreachable" })}
      runtime="desktop"
      desktop={{ ...createDesktopHost(invoke), windowClose }}
      firstRun={memoryFirstRunStore(true)}
      loadEngineInfo={engineOk}
      initialSidebarOpen
    />,
  );
  return {
    windowClose,
    guarded: () => onClose !== null,
    /** The app's window was asked to close (title bar Close, Alt+F4). */
    requestClose: () => {
      act(() => {
        onClose?.();
      });
    },
  };
}

async function startNewContact() {
  const rail = await screen.findByRole("navigation", { name: "Modules" });
  fireEvent.click(within(rail).getByRole("button", { name: "Contacts" }));
  const button = await screen.findByRole("button", { name: "New Contact" });
  await waitFor(() => {
    expect(button).toBeEnabled();
  });
  fireEvent.click(button);
  return screen.findByRole("region", { name: "Contact Editor" });
}

describe("closing the desktop window with a contact being edited", () => {
  it("does not hold the close without changes, and asks once there are some", async () => {
    const app = desktop();
    const editor = await startNewContact();
    // New Contact starts in the account's own book (`personal`), not the first one.
    expect(within(editor).getByRole("combobox", { name: "Save In" })).toHaveValue("5");
    expect(app.guarded()).toBe(false);
    fireEvent.change(within(editor).getByLabelText("First Name"), { target: { value: "Nina" } });
    await waitFor(() => {
      expect(app.guarded()).toBe(true);
    });
    // Keep Editing: the window stays and the draft too.
    app.requestClose();
    const ask = await screen.findByRole("alertdialog", { name: "Discard Your Changes?" });
    fireEvent.click(within(ask).getByRole("button", { name: "Keep Editing" }));
    expect(app.windowClose.close).not.toHaveBeenCalled();
    expect(
      within(screen.getByRole("region", { name: "Contact Editor" })).getByLabelText("First Name"),
    ).toHaveValue("Nina");
    // Discard Changes: the window closes.
    app.requestClose();
    fireEvent.click(
      within(await screen.findByRole("alertdialog", { name: "Discard Your Changes?" })).getByRole(
        "button",
        { name: "Discard Changes" },
      ),
    );
    expect(app.windowClose.close).toHaveBeenCalledTimes(1);
    // The draft is gone: the guard is off again.
    await waitFor(() => {
      expect(app.guarded()).toBe(false);
    });
  });
});
