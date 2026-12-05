import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { renderApp } from "../test/renderApp.tsx";
import fileNameVectors from "../../../api/file-name-vectors.json?raw";
import { safeFileName } from "./saveFile.ts";

const reader = () => screen.getByRole("article");

async function openQuarterlyNumbers() {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  await renderApp({ source: "server", clients: fake });
  fireEvent.click(await screen.findByRole("option", { name: /Quarterly Numbers/ }));
  await within(reader()).findByRole("button", { name: /^Download numbers\.csv, / });
  return fake;
}

describe("attachment download (server mail)", () => {
  const blobs: Blob[] = [];
  const names: string[] = [];
  beforeEach(() => {
    blobs.length = 0;
    names.length = 0;
    URL.createObjectURL = vi.fn((blob: Blob) => {
      blobs.push(blob);
      return "blob:local-1";
    });
    URL.revokeObjectURL = vi.fn();
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      // Saving is the browser's job; only the name it is offered is checked.
      names.push(this.download);
    });
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("downloads an attachment as an inert file with its size shown", async () => {
    const fake = await openQuarterlyNumbers();
    const chip = within(reader()).getByRole("button", { name: /^Download numbers\.csv, / });
    expect(chip).toHaveTextContent("numbers.csv");
    expect(chip).toHaveTextContent(/\d+ B$/);
    expect(chip).not.toHaveAttribute("aria-disabled");
    fireEvent.click(chip);
    await waitFor(() => {
      expect(names).toEqual(["numbers.csv"]);
    });
    expect(blobs[0]?.type).toBe("application/octet-stream");
    expect(await blobs[0]?.text()).toMatch(/^Quarter,Revenue\n/);
    const at = fake.exchanges.findIndex((e) => e.path === "/mail/messages/m3/attachments/0");
    expect(fake.exchanges[at]).toMatchObject({ method: "GET", status: 200, response: undefined });
    // Downloading is a GET only: nothing is changed on the server.
    expect(fake.exchanges.slice(at).every((e) => e.method === "GET")).toBe(true);
    expect(within(reader()).queryByRole("alert")).toBeNull();
    // Save All is greyed: these are more than one ZIP holds (60 MB together).
    const saveAll = within(reader()).getByRole("button", {
      name: "Save All 3 Attachments As One ZIP File",
    });
    // Greyed but focusable, so it can be read with its reason.
    expect(saveAll).toHaveAttribute("aria-disabled", "true");
    expect(saveAll).toHaveAccessibleDescription(/more than one ZIP holds \(40 MB\)/);
  });

  it("says clearly when an attachment is too large or downloads are busy", async () => {
    const fake = await openQuarterlyNumbers();
    fireEvent.click(
      within(reader()).getByRole("button", { name: "Download all-quarters.zip, 60.0 MB" }),
    );
    expect(await within(reader()).findByRole("alert")).toHaveTextContent(
      "Cannot download all-quarters.zip: This attachment is larger than the server allows for downloads.",
    );
    expect(names).toEqual([]);

    fake.nextDownloads.push("busy");
    fireEvent.click(within(reader()).getByRole("button", { name: /^Download numbers\.csv, / }));
    await waitFor(() => {
      expect(within(reader()).getByRole("alert")).toHaveTextContent(
        "Cannot download numbers.csv: Other downloads are still running.",
      );
    });
    expect(names).toEqual([]);

    // The next try works and clears the message.
    fireEvent.click(within(reader()).getByRole("button", { name: /^Download numbers\.csv, / }));
    await waitFor(() => {
      expect(names).toEqual(["numbers.csv"]);
    });
    expect(within(reader()).queryByRole("alert")).toBeNull();
  });
});

describe("attachments with sample data", () => {
  it("stay not available yet", async () => {
    await renderApp();
    const chip = await within(reader()).findByRole("button", {
      name: /^Open cutover-checklist-v4\.pdf, /,
    });
    expect(chip).toHaveAttribute("aria-disabled", "true");
    expect(chip).toHaveAccessibleDescription("Not Available Yet");
    expect(within(reader()).queryByRole("button", { name: /^Download / })).toBeNull();
  });
});

describe("the name offered for saving", () => {
  it("is made safe like the server's", () => {
    expect(safeFileName("report.pdf")).toBe("report.pdf");
    expect(safeFileName("../../etc/passwd")).toBe("_.._etc_passwd");
    expect(safeFileName("a\r\nContent-Type: text/html.txt")).toBe("a__Content-Type_ text_html.txt");
    expect(safeFileName("invoice‮fdp.exe")).toBe("invoice_fdp.exe");
    expect(safeFileName("Résumé — 2026.pdf")).toBe("Résumé — 2026.pdf");
    expect(safeFileName("...")).toBe("attachment");
    expect(safeFileName("///")).toBe("attachment");
    expect(safeFileName("")).toBe("attachment");
    const long = safeFileName(`${"x".repeat(400)}.pdf`);
    expect(Array.from(long)).toHaveLength(120);
    expect(long.endsWith(".pdf")).toBe(true);
  });

  it("gives what the shared vectors say, as the server's safe_filename does", () => {
    const { cases } = JSON.parse(fileNameVectors) as { cases: [string | null, string][] };
    expect(cases.length).toBeGreaterThan(50);
    const wrong = cases
      .map(([raw, expected]) => ({ raw, expected, got: safeFileName(raw) }))
      .filter((c) => c.got !== c.expected);
    expect(wrong).toEqual([]);
    for (const [raw] of cases)
      expect(Array.from(safeFileName(raw)).length).toBeLessThanOrEqual(120);
  });
});

describe("a disguised attachment name", () => {
  beforeEach(() => {
    URL.createObjectURL = vi.fn(() => "blob:local-1");
    URL.revokeObjectURL = vi.fn();
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("is shown, labelled and saved only as made safe", async () => {
    const names: string[] = [];
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      names.push(this.download);
    });
    await openQuarterlyNumbers();
    const chip = within(reader()).getByRole("button", { name: "Download invoice_fdp.exe, 3 B" });
    expect(chip).toHaveTextContent("invoice_fdp.exe");
    expect(reader().textContent).not.toContain("‮");
    fireEvent.click(chip);
    await waitFor(() => {
      expect(names).toEqual(["invoice_fdp.exe"]);
    });
  });
});
