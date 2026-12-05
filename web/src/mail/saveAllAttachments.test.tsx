import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { leftOutHeader, savedFiles } from "../api/http.ts";
import { TauriMailExchange } from "../api/tauri.ts";
import type {
  SaveAttachmentsProgressWire,
  SaveAttachmentsWire,
  SavedAttachmentWire,
} from "../api/types.ts";
import { fakeWindow, restoreWindow } from "../test/media.ts";
import { renderApp } from "../test/renderApp.tsx";
import { MailSourceContext } from "./mailSourceContext.ts";
import type { Attachment } from "./model.ts";
import { rowText, uniqueNames, zipBlocked } from "./saveAllText.ts";
import type { MailSource } from "./source.ts";
import { useSaveAllAttachments } from "./useSaveAllAttachments.tsx";

const reader = () => screen.getByRole("article");
const MIB = 1024 * 1024;

/** The fake's Quarterly Numbers (m3) with the mockup's five attachments. */
async function openPack({ files = 5 }: { files?: number } = {}) {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  const all = [
    { filename: "Q4 Planning.pdf", contentType: "application/pdf", size: 2_400_000 },
    { filename: "Budget 2027.xlsx", contentType: "application/vnd.ms-excel", size: 840_000 },
    { filename: "photo.jpg", contentType: "image/jpeg", size: 3_100_000 },
    { filename: "photo.jpg", contentType: "image/jpeg", size: 2_900_000 },
    { filename: "notes.txt", contentType: "text/plain", size: 4_000 },
  ];
  fake.setAttachments(FAKE_MAILBOX.email, "m3", [
    ...all.slice(0, files).map((a, index) => ({ ...a, index, inline: false, forwardable: true })),
    // A picture shown in the text: never a chip, never in the ZIP.
    {
      index: 5,
      filename: "logo.png",
      contentType: "image/png",
      size: 1_000,
      inline: true,
      forwardable: true,
      contentId: "logo@example.test",
    },
  ]);
  await renderApp({ source: "server", clients: fake });
  fireEvent.click(await screen.findByRole("option", { name: /Quarterly Numbers/ }));
  await within(reader()).findAllByRole("button", { name: /^Download / });
  return fake;
}

describe("Save All on the web: one ZIP from the server", () => {
  const names: string[] = [];
  beforeEach(() => {
    names.length = 0;
    URL.createObjectURL = vi.fn(() => "blob:local-1");
    URL.revokeObjectURL = vi.fn();
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      names.push(this.download);
    });
  });
  afterEach(() => {
    vi.restoreAllMocks();
    restoreWindow();
  });

  it("downloads attachments.zip and says which names were made unique", async () => {
    const fake = await openPack();
    const button = within(reader()).getByRole("button", {
      name: "Save All 5 Attachments As One ZIP File",
    });
    expect(button).toHaveTextContent("Save All");
    // In the attachments' heading, next to the count.
    expect(button.closest(".attachments-head")).not.toBeNull();
    fireEvent.click(button);
    const done = await within(reader()).findByText(/attachments\.zip downloaded:/);
    expect(done.closest(".save-status")).toHaveTextContent(
      "attachments.zip downloaded: 5 files, 8.8 MB.Two attachments were both named photo.jpg; in the ZIP the second is photo (2).jpg.",
    );
    expect(done.closest(".save-status")).toHaveAttribute("role", "status");
    expect(names).toEqual(["attachments.zip"]);
    // Only the message travels: one GET, no names, no indexes.
    const asked = fake.exchanges.filter((e) => e.path.includes("attachment-archive"));
    expect(asked.map((e) => [e.method, e.path])).toEqual([
      ["GET", "/mail/messages/m3/attachment-archive"],
    ]);
  });

  it("names the attachments left out of the ZIP", async () => {
    const fake = await openPack();
    fake.unreadableAttachments.add("m3/4");
    fireEvent.click(
      within(reader()).getByRole("button", { name: "Save All 5 Attachments As One ZIP File" }),
    );
    const line = await within(reader()).findByText(/downloaded with 4 of 5 files/);
    expect(line.closest(".save-status")).toHaveTextContent(
      "attachments.zip downloaded with 4 of 5 files. notes.txt could not be read from the message and is not in it. Press its chip above to try it on its own.",
    );
    expect(names).toEqual(["attachments.zip"]);
  });

  it("says what failed, downloads nothing, and focuses Try Again", async () => {
    const fake = await openPack();
    fake.nextDownloads.push("unavailable");
    fireEvent.click(
      within(reader()).getByRole("button", { name: "Save All 5 Attachments As One ZIP File" }),
    );
    const alert = await within(reader()).findByRole("alert");
    expect(alert).toHaveTextContent("The ZIP could not be prepared.");
    expect(alert).toHaveTextContent("Nothing was downloaded.");
    expect(names).toEqual([]);
    const again = within(alert).getByRole("button", { name: "Try Again" });
    await waitFor(() => {
      expect(again).toHaveFocus();
    });
    fireEvent.click(again);
    await within(reader()).findByText(/attachments\.zip downloaded:/);
    expect(names).toEqual(["attachments.zip"]);
  });

  it("says when other downloads are still running", async () => {
    const fake = await openPack();
    fake.nextDownloads.push("busy");
    fireEvent.click(
      within(reader()).getByRole("button", { name: "Save All 5 Attachments As One ZIP File" }),
    );
    expect(await within(reader()).findByRole("alert")).toHaveTextContent(
      "Other downloads are still running. Wait for them to finish and try again.",
    );
  });

  it("is greyed without a connection, with the reason", async () => {
    vi.spyOn(navigator, "onLine", "get").mockReturnValue(false);
    await openPack();
    const button = within(reader()).getByRole("button", {
      name: "Save All 5 Attachments As One ZIP File",
    });
    expect(button).toBeDisabled();
    expect(button).toHaveAccessibleDescription(
      "Needs A Connection: attachments come from the WeMailIt server.",
    );
  });

  it("is not there with one attachment: its chip saves it", async () => {
    await openPack({ files: 1 });
    expect(within(reader()).queryByRole("button", { name: /^Save All/ })).toBeNull();
  });

  it("on a phone is a full-width button under the attachments", async () => {
    fakeWindow({ width: 390, coarse: true });
    await openPack();
    expect(reader()).toHaveClass("reader--phone");
    const button = await within(reader()).findByRole("button", {
      name: "Save All 5 Attachments As One ZIP File",
    });
    expect(button.closest(".attachments-head")).toBeNull();
    expect(button.parentElement).toHaveClass("save-all-row");
    fireEvent.click(button);
    const line = await within(reader()).findByText(/attachments\.zip downloaded:/);
    // Its line is under it.
    const row = button.parentElement as HTMLElement;
    expect(row.compareDocumentPosition(line) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("the fake answers like the server: 404 without attachments, 413 above one ZIP", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await fake.mail.syncAccount("a1");
    await expect(fake.mail.attachmentArchive?.("m1")).rejects.toMatchObject({ status: 404 });
    // m3 as it comes: 60 MB together.
    await expect(fake.mail.attachmentArchive?.("m3")).rejects.toMatchObject({
      status: 413,
      message:
        "These attachments are larger together than one ZIP file holds. Download them one at a time.",
    });
  });
});

describe("Save All: the rules in the page", () => {
  it("makes names unique as the server does, ignoring case", () => {
    expect(uniqueNames(["photo.jpg", "Photo.JPG", "photo.jpg", "notes"])).toEqual([
      "photo.jpg",
      "Photo (2).JPG",
      "photo (3).jpg",
      "notes",
    ]);
  });

  it("greys Save All above 40 MB together, above 100 files, or offline", () => {
    expect(zipBlocked([20 * MIB, 20 * MIB], true)).toBeNull();
    expect(zipBlocked([20 * MIB, 20 * MIB + 1], true)).toBe(
      "These attachments are 40.0 MB together, more than one ZIP holds (40 MB). Download them one at a time above.",
    );
    expect(zipBlocked(new Array<number>(101).fill(1), true)).toBe(
      "This message has 101 attachments, more than one ZIP holds (100). Download them one at a time above.",
    );
    expect(zipBlocked([1, 1], false)).toBe(
      "Needs A Connection: attachments come from the WeMailIt server.",
    );
  });

  it("reads the left-out header strictly", () => {
    const h = (v: string) => new Headers({ "x-attachments-left-out": v });
    expect(leftOutHeader(new Headers())).toEqual([]);
    expect(leftOutHeader(h("4"))).toEqual([4]);
    expect(leftOutHeader(h("1, 3,x,-2,1e3"))).toEqual([1, 3]);
  });

  it("reads the desktop app's file list, dropping what is not one", () => {
    expect(
      savedFiles([
        {
          index: 0,
          name: "a.pdf",
          size: 3,
          state: "saved",
          savedAs: "a (2).pdf",
          note: "already_there",
        },
        { index: 1, name: "b.pdf", size: 3, state: "failed", note: "made_up" },
        { index: -1, name: "c.pdf", size: 3, state: "saved" },
        { index: 2, name: "", size: 3, state: "saved" },
        { index: 3, name: "d.pdf", size: 3, state: "exploded" },
        "e.pdf",
      ]),
    ).toEqual([
      {
        index: 0,
        name: "a.pdf",
        size: 3,
        state: "saved",
        savedAs: "a (2).pdf",
        note: "already_there",
      },
      { index: 1, name: "b.pdf", size: 3, state: "failed" },
    ]);
    expect(savedFiles({})).toBeNull();
  });

  it("words each row of the desktop list as the mockup does", () => {
    const row = (f: Partial<SavedAttachmentWire>) =>
      rowText({ index: 0, name: "notes.txt", size: 1, state: "saved", ...f });
    expect(row({})).toBe("Saved");
    expect(row({ savedAs: "notes (2).txt", note: "already_there" })).toBe(
      "Saved as notes (2).txt: notes.txt was already there.",
    );
    expect(
      row({
        name: "photo (2).jpg",
        savedAs: "photo (2).jpg",
        note: "same_name",
        sameNameAs: "photo.jpg",
      }),
    ).toBe("Saved as photo (2).jpg: two attachments are named photo.jpg.");
    expect(row({ state: "failed", note: "unreadable" })).toBe(
      "Not saved: it could not be read from the message.",
    );
    expect(row({ state: "failed", note: "timed_out" })).toBe("Not saved: saving took too long.");
    expect(row({ state: "waiting" })).toBe("Waiting");
    expect(row({ state: "saving" })).toBe("Saving…");
  });
});

describe("Save All in the desktop app: the commands", () => {
  it("sends only the message (and which folder for Try Again)", async () => {
    const invoke = vi.fn((command: string, args?: Record<string, unknown>) => {
      expect(command.startsWith("mail_save_attachments")).toBe(true);
      expect(args).toBeDefined();
      return Promise.resolve({ status: "cancelled", files: [], retried: 0 });
    });
    const exchange = new TauriMailExchange(invoke);
    await exchange.saveAttachments("12");
    await exchange.saveAttachments("12", "same_folder");
    await exchange.saveAttachments("12", "other_folder");
    await exchange.saveAttachmentsProgress("12");
    await exchange.stopSavingAttachments("12");
    expect(invoke.mock.calls.map((c) => [c[0], c[1]])).toEqual([
      ["mail_save_attachments", { messageId: 12 }],
      ["mail_save_attachments", { messageId: 12, again: "same_folder" }],
      ["mail_save_attachments", { messageId: 12, again: "other_folder" }],
      ["mail_save_attachments_progress", { messageId: 12 }],
      ["mail_save_attachments_stop", { messageId: 12 }],
    ]);
    // A folder of files, never a ZIP.
    expect((await exchange.attachmentArchive()).status).toBe(501);
  });
});

const FILES: Attachment[] = [
  "Q4 Planning.pdf",
  "Budget 2027.xlsx",
  "photo.jpg",
  "photo.jpg",
  "notes.txt",
].map((fileName, i) => ({ id: String(i), fileName, mimeType: "", sizeBytes: 1_000 }));

function file(
  index: number,
  name: string,
  extra: Partial<SavedAttachmentWire> = {},
): SavedAttachmentWire {
  return { index, name, size: 1_000, state: "saved", ...extra };
}

const ALL_SAVED: SaveAttachmentsWire = {
  status: "done",
  folder: "Downloads",
  retried: 0,
  files: [
    file(0, "Q4 Planning.pdf", { savedAs: "Q4 Planning (2).pdf", note: "already_there" }),
    file(1, "Budget 2027.xlsx", { savedAs: "Budget 2027.xlsx" }),
    file(2, "photo.jpg", { savedAs: "photo.jpg" }),
    file(3, "photo (2).jpg", {
      savedAs: "photo (2).jpg",
      sameNameAs: "photo.jpg",
      note: "same_name",
    }),
    file(4, "notes.txt", { savedAs: "notes.txt" }),
  ],
};

const PARTLY: SaveAttachmentsWire = {
  status: "done",
  folder: "Projects",
  retried: 0,
  files: [
    file(0, "Q4 Planning.pdf", { savedAs: "Q4 Planning.pdf" }),
    file(1, "Budget 2027.xlsx", { state: "failed", note: "unreadable" }),
    file(2, "photo.jpg", { savedAs: "photo.jpg" }),
    file(3, "photo (2).jpg", {
      savedAs: "photo (2).jpg",
      sameNameAs: "photo.jpg",
      note: "same_name",
    }),
    file(4, "notes.txt", { state: "failed", note: "timed_out" }),
  ],
};

function Harness({ attachments }: { attachments: Attachment[] }) {
  const { button, status } = useSaveAllAttachments("12", attachments);
  return (
    <article>
      {button}
      {status}
    </article>
  );
}

function desk(answers: (SaveAttachmentsWire | Error | Promise<SaveAttachmentsWire>)[]) {
  const saveAllAttachments = vi.fn(async () => {
    const next = answers.shift();
    if (next === undefined) throw new Error("no answer");
    if (next instanceof Error) throw next;
    return { kind: "saved" as const, result: await next };
  });
  const source = {
    saveAllAttachmentsBy: "folder",
    saveAllAttachments,
    saveAllAttachmentsProgress: vi.fn((): Promise<SaveAttachmentsProgressWire> =>
      Promise.resolve({ running: false, files: [] }),
    ),
    stopSavingAttachments: vi.fn(() => Promise.resolve(true)),
  };
  return source;
}

function show(source: ReturnType<typeof desk>, attachments = FILES) {
  render(
    <MailSourceContext.Provider value={source as unknown as MailSource}>
      <Harness attachments={attachments} />
    </MailSourceContext.Provider>,
  );
  return screen.getByRole("button", {
    name: `Save All ${String(attachments.length)} Attachments Into A Folder`,
  });
}

describe("Save All in the desktop app: the result", () => {
  it("lists every file saved, saying which got a new name", async () => {
    const button = show(desk([ALL_SAVED]));
    expect(button).toHaveTextContent("Save All…");
    fireEvent.click(button);
    const done = await screen.findByText("5 attachments saved to Downloads.");
    const box = done.closest(".save-status") as HTMLElement;
    expect(box).toHaveAttribute("role", "status");
    const rows = within(box)
      .getAllByRole("listitem")
      .map((r) => r.textContent);
    expect(rows[0]).toContain("Saved as Q4 Planning (2).pdf: Q4 Planning.pdf was already there.");
    expect(rows[3]).toContain("Saved as photo (2).jpg: two attachments are named photo.jpg.");
    expect(rows[4]).toContain("notes.txtSaved");
  });

  it("partly saved: Try Again For The Other 2 into the same folder", async () => {
    const source = desk([
      PARTLY,
      { status: "done", folder: "Projects", retried: 2, files: ALL_SAVED.files },
    ]);
    fireEvent.click(show(source));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("3 of 5 attachments saved to Projects. 2 could not be saved.");
    expect(alert).toHaveTextContent("Not saved: it could not be read from the message.");
    expect(alert).toHaveTextContent("Not saved: saving took too long.");
    expect(
      within(alert).getByRole("button", { name: "Choose Another Folder…" }),
    ).toBeInTheDocument();
    fireEvent.click(within(alert).getByRole("button", { name: "Try Again For The Other 2" }));
    const after = await screen.findByText("All 5 attachments are now in Projects.");
    expect(after.closest(".save-status")).toHaveTextContent(
      "All 5 attachments are now in Projects. The 2 that were not saved were saved on the second try; the other 3 were not saved again.",
    );
    expect(source.saveAllAttachments.mock.calls).toEqual([
      ["12", undefined],
      ["12", "same_folder"],
    ]);
  });

  it("nothing saved: the folder cannot be written to, Choose Another Folder…", async () => {
    const failed: SaveAttachmentsWire = {
      status: "folder_failed",
      folder: "Projects",
      retried: 0,
      files: FILES.map((a, i) =>
        file(i, a.fileName, i === 0 ? { state: "failed", note: "folder" } : { state: "waiting" }),
      ),
    };
    const source = desk([failed, { status: "cancelled", files: [], retried: 0 }]);
    fireEvent.click(show(source));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(
      "Nothing was saved. WeMailIt cannot write to the folder Projects (it may be full, read only, or no longer there). Choose another folder and try again.",
    );
    fireEvent.click(within(alert).getByRole("button", { name: "Choose Another Folder…" }));
    await waitFor(() => {
      expect(source.saveAllAttachments).toHaveBeenCalledTimes(2);
    });
    expect(source.saveAllAttachments.mock.calls[1]).toEqual(["12", "other_folder"]);
    // Closing the dialog again keeps what was said.
    expect(await screen.findByText(/Nothing was saved\./)).toBeInTheDocument();
  });

  it("cancelled the first time: nothing is shown, not an error", async () => {
    const button = show(desk([{ status: "cancelled", files: [], retried: 0 }]));
    fireEvent.click(button);
    await waitFor(() => {
      expect(button).not.toBeDisabled();
    });
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("an error: said, with Try Again focused", async () => {
    fireEvent.click(show(desk([new Error("Other files are still being saved.")])));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(
      "The attachments were not saved. Other files are still being saved.",
    );
    await waitFor(() => {
      expect(within(alert).getByRole("button", { name: "Try Again" })).toHaveFocus();
    });
  });

  it("is greyed above 100 attachments, with the reason", () => {
    const many = Array.from({ length: 101 }, (_, i) => ({
      id: String(i),
      fileName: `f${String(i)}.txt`,
      mimeType: "",
      sizeBytes: 1,
    }));
    const button = show(desk([]), many);
    expect(button).toBeDisabled();
    expect(button).toHaveAccessibleDescription(
      "This message has 101 attachments, more than WeMailIt saves at once (100). Save them one at a time above.",
    );
  });
});

describe("Save All in the desktop app: saving and Stop", () => {
  it("shows the bar and the list as the app saves, and Stop keeps what is saved", async () => {
    let finish: (r: SaveAttachmentsWire) => void = () => undefined;
    const running = new Promise<SaveAttachmentsWire>((resolve) => {
      finish = resolve;
    });
    const source = desk([running]);
    source.saveAllAttachmentsProgress.mockImplementation(() =>
      Promise.resolve({
        running: true,
        folder: "Downloads",
        files: [
          file(0, "Q4 Planning.pdf", { savedAs: "Q4 Planning (2).pdf", note: "already_there" }),
          file(1, "Budget 2027.xlsx", { savedAs: "Budget 2027.xlsx" }),
          file(2, "photo.jpg", { state: "saving" }),
          file(3, "photo (2).jpg", { state: "waiting" }),
          file(4, "notes.txt", { state: "waiting" }),
        ],
      }),
    );
    const button = show(source);
    fireEvent.click(button);
    expect(button).toBeDisabled();
    expect(button).toHaveTextContent("Saving…");
    const bar = await screen.findByRole("progressbar", { name: "Saving attachments" });
    expect(bar).toHaveAttribute("aria-valuetext", "2 of 5 saved");
    expect(screen.getByRole("status")).toHaveTextContent("Saving 3 of 5 to Downloads…");
    expect(
      screen.getAllByRole("listitem").map((r) => r.querySelector(".why")?.textContent),
    ).toEqual([
      "Saved as Q4 Planning (2).pdf: Q4 Planning.pdf was already there.",
      "Saved",
      "Saving…",
      "Waiting",
      "Waiting",
    ]);
    fireEvent.click(screen.getByRole("button", { name: "Stop" }));
    expect(source.stopSavingAttachments).toHaveBeenCalledWith("12");
    await act(async () => {
      finish({
        status: "stopped",
        folder: "Downloads",
        retried: 0,
        files: [
          file(0, "Q4 Planning.pdf", { savedAs: "Q4 Planning (2).pdf", note: "already_there" }),
          file(1, "Budget 2027.xlsx", { savedAs: "Budget 2027.xlsx" }),
          file(2, "photo.jpg", { state: "waiting" }),
          file(3, "photo (2).jpg", { state: "waiting" }),
          file(4, "notes.txt", { state: "waiting" }),
        ],
      });
      await running;
    });
    const stopped = await screen.findByText(/Stopped: 2 of 5 attachments saved to Downloads\./);
    expect(stopped.closest(".save-status")).toHaveTextContent(
      "The other 3 were not saved; no half-written file is left.",
    );
    fireEvent.click(screen.getByRole("button", { name: "Save The Other 3" }));
    await waitFor(() => {
      expect(source.saveAllAttachments).toHaveBeenLastCalledWith("12", "same_folder");
    });
  });
});
