import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FakeServer } from "../api/fake.ts";
import { createDesktopHost, type Invoke } from "../api/tauri.ts";
import { memoryFirstRunStore } from "../start/firstRun.ts";
import { engineOk } from "../test/renderApp.tsx";
import { HTML_FRAME_SANDBOX } from "./htmlFrame.ts";

const reader = () => screen.getByRole("article");

type Internals = { convertFileSrc?: (path: string, protocol: string) => string };

/** The desktop engine over a fake `invoke`, with one message: HTML and an attachment. */
function desktop(save: () => Promise<unknown>) {
  const invoke = vi.fn<Invoke>((command) => {
    switch (command) {
      case "startup_status":
        return Promise.resolve({ status: "ok", dataDir: "G:/data" });
      case "mail_accounts":
        return Promise.resolve([{ id: "1", email: "ada@example.com", displayName: "Ada" }]);
      case "mail_folders":
        return Promise.resolve([
          {
            id: "2",
            accountId: "1",
            name: "INBOX",
            delimiter: "/",
            role: "inbox",
            selectable: true,
            totalCount: 1,
            unreadCount: 0,
            lastSyncedAt: 1_700_000_000,
          },
        ]);
      case "mail_conversations":
        return Promise.resolve({
          items: [
            {
              id: "9",
              subject: "Holiday Photos",
              participants: [{ name: "Bea", address: "bea@example.net" }],
              messageCount: 1,
              unreadCount: 0,
              flagged: false,
              hasAttachments: true,
              latestDate: 1_700_000_000,
              snippet: "See attached.",
            },
          ],
          total: 1,
          offset: 0,
          limit: 100,
        });
      case "mail_conversation":
        return Promise.resolve({
          id: "9",
          accountId: "1",
          messages: [
            {
              id: "11",
              folderId: "2",
              date: 1_700_000_000,
              subject: "Holiday Photos",
              from: [{ name: "Bea", address: "bea@example.net" }],
              to: [{ name: "Ada", address: "ada@example.com" }],
              cc: [],
              flags: { seen: true, answered: false, flagged: false, draft: false },
              hasAttachments: true,
              snippet: "See attached.",
              size: 2048,
            },
          ],
        });
      case "mail_body":
        return Promise.resolve({
          messageId: "11",
          text: "See attached.",
          hasHtml: true,
          html: { status: "ready", remoteImagesBlocked: 0, imagesRemoved: 0 },
          attachments: [
            { index: 0, filename: "a.pdf", contentType: "application/pdf", size: 9, inline: false },
          ],
        });
      case "mail_pictures":
        return Promise.resolve({
          messageId: "11",
          inJunk: false,
          pictures: [],
          sender: {
            address: null,
            verified: false,
            canAlwaysLoad: false,
            alwaysLoad: false,
            trustedId: null,
          },
        });
      case "mail_save_attachment":
        return save();
      default:
        // Tauri rejects with the command's error value, not an Error.
        // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
        return Promise.reject({ status: 404, code: "not_found", message: "Not found." });
    }
  });
  render(
    <App
      clients={new FakeServer({ start: "unreachable" })}
      runtime="desktop"
      desktop={createDesktopHost(invoke)}
      firstRun={memoryFirstRunStore(false)}
      loadEngineInfo={engineOk}
      initialSidebarOpen
    />,
  );
  return invoke;
}

async function openMessage() {
  fireEvent.click(await screen.findByRole("option", { name: /Holiday Photos/ }));
  return within(reader()).findByRole("button", { name: /^Download a\.pdf, / });
}

describe("the desktop app's mail window", () => {
  const blobs: Blob[] = [];
  beforeEach(() => {
    blobs.length = 0;
    // Tauri's own `convertFileSrc` on Windows.
    (window as { __TAURI_INTERNALS__?: Internals }).__TAURI_INTERNALS__ = {
      convertFileSrc: (path, protocol) =>
        `http://${protocol}.localhost/${encodeURIComponent(path)}`,
    };
    URL.createObjectURL = vi.fn((blob: Blob) => {
      blobs.push(blob);
      return "blob:local-1";
    });
    URL.revokeObjectURL = vi.fn();
  });
  afterEach(() => {
    delete (window as { __TAURI_INTERNALS__?: Internals }).__TAURI_INTERNALS__;
    vi.restoreAllMocks();
  });

  it("shows HTML mail in the sandboxed frame from the app's mail scheme", async () => {
    desktop(() => Promise.resolve({ status: "saved" }));
    await openMessage();
    const frame = reader().querySelector("iframe");
    expect(frame).not.toBeNull();
    expect(frame).toHaveAttribute("src", "http://wemailit-mail.localhost/11");
    expect(frame).toHaveAttribute("sandbox", HTML_FRAME_SANDBOX);
    expect(frame?.getAttribute("sandbox")).not.toMatch(/allow-scripts|allow-same-origin/);
    expect(frame).toHaveAttribute("referrerpolicy", "no-referrer");
  });

  it("saves an attachment through the app, with only the two ids", async () => {
    const invoke = desktop(() => Promise.resolve({ status: "saved" }));
    const chip = await openMessage();
    expect(chip).not.toHaveAttribute("aria-disabled");
    fireEvent.click(chip);
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("mail_save_attachment", { messageId: 11, index: 0 });
    });
    await waitFor(() => {
      expect(chip).not.toHaveAttribute("aria-busy", "true");
    });
    // The page never gets the bytes, and saving is no failure.
    expect(blobs).toEqual([]);
    expect(within(reader()).queryByRole("alert")).toBeNull();
  });

  it("treats a closed Save dialog as nothing, and shows a failure in the usual place", async () => {
    let answer: () => Promise<unknown> = () => Promise.resolve({ status: "cancelled" });
    desktop(() => answer());
    const chip = await openMessage();
    fireEvent.click(chip);
    await waitFor(() => {
      expect(chip).not.toHaveAttribute("aria-busy", "true");
    });
    expect(within(reader()).queryByRole("alert")).toBeNull();

    answer = () =>
      // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
      Promise.reject({
        status: 500,
        code: "internal",
        message: "The attachment could not be saved there. Choose another folder and try again.",
      });
    fireEvent.click(chip);
    expect(await within(reader()).findByRole("alert")).toHaveTextContent(
      "Cannot download a.pdf: The attachment could not be saved there. Choose another folder and try again.",
    );
    expect(blobs).toEqual([]);
  });
});
