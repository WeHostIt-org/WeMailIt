import { fireEvent, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { renderApp } from "../test/renderApp.tsx";

async function openWith(marks: { answered?: boolean; forwarded?: boolean }) {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  // Marked by another mail program: the server reads the flags at sync.
  fake.markElsewhere(FAKE_MAILBOX.email, "m3", marks);
  await renderApp({ source: "server", clients: fake });
  return screen.findByRole("listbox", { name: "Conversations" });
}

describe("replied and forwarded marks (server mail)", () => {
  it("shows Replied and Forwarded in the list and the reading pane", async () => {
    const list = await openWith({ answered: true, forwarded: true });
    const row = within(list).getByRole("option", { name: /Quarterly Numbers/ });
    expect(row).toHaveAccessibleName(/Replied/);
    expect(row).toHaveAccessibleName(/Forwarded/);
    expect(within(row).getByTitle("Replied")).toBeInTheDocument();
    expect(within(row).getByTitle("Forwarded")).toBeInTheDocument();
    fireEvent.click(row);
    const reader = await screen.findByRole("article");
    expect(await within(reader).findByTitle("Replied")).toBeInTheDocument();
    expect(within(reader).getByTitle("Forwarded")).toBeInTheDocument();
  });

  it("shows no mark on mail that was neither replied to nor forwarded", async () => {
    const list = await openWith({});
    for (const row of within(list).getAllByRole("option")) {
      expect(row).not.toHaveAccessibleName(/Replied|Forwarded/);
      expect(within(row).queryByTitle("Replied")).toBeNull();
      expect(within(row).queryByTitle("Forwarded")).toBeNull();
    }
  });

  it("shows only the mark that is set", async () => {
    const list = await openWith({ forwarded: true });
    const row = within(list).getByRole("option", { name: /Quarterly Numbers/ });
    expect(within(row).getByTitle("Forwarded")).toBeInTheDocument();
    expect(within(row).queryByTitle("Replied")).toBeNull();
  });
});
