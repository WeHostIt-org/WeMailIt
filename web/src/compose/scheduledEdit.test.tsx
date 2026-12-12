// Editing a scheduled message in the composer (send-later-snooze.html, D6) and the third
// review's Edit points: Send failing after the save (E1), closing while it is paused (E2)
// and recipients typed but not yet committed (E3).

import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { beforeAll, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import type { SaveDraftRequestWire } from "../api/types.ts";
import { renderApp } from "../test/renderApp.tsx";

beforeAll(() => {
  // jsdom has no layout.
  Element.prototype.scrollIntoView = () => undefined;
});

const request = (subject: string): SaveDraftRequestWire => ({
  keptAttachments: [],
  from: null,
  to: [{ name: "Bea", address: "bea@example.net" }],
  cc: [],
  bcc: [],
  subject,
  text: "Later text",
  html: null,
  attachments: [],
  link: null,
});

/** Signs in, schedules `subject` an hour ahead and opens it from Drafts in the composer. */
async function editScheduled(subject: string) {
  // The real clock: Send saves with a time 10 minutes ahead of the browser's clock.
  const fake = new FakeServer({ start: "signedOut", clock: () => Date.now() / 1000 });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  const store = fake.mail.laterStore;
  if (!store) throw new Error("no laterStore");
  const { item } = await store.schedule("a1", request(subject), fake.now + 3600);
  await renderApp({ source: "server", clients: fake });
  await screen.findByRole("listbox", { name: "Conversations" });
  const folders = screen.getByRole("navigation", { name: "Folders" });
  fireEvent.click(within(folders).getAllByRole("button", { name: /^Drafts/ })[0] as HTMLElement);
  const list = await screen.findByRole("listbox", { name: "Conversations" });
  fireEvent.click(await within(list).findByRole("option", { name: new RegExp(subject) }));
  fireEvent.click(
    within(await screen.findByRole("article")).getByRole("button", { name: "Edit Draft" }),
  );
  const composer = await screen.findByRole("region", { name: subject });
  // Opened for editing: paused, and the note says so.
  await within(composer).findByText(/It is not sent while you edit/);
  const stored = () => fake.scheduledItems.find((s) => s.id === item.id);
  expect(stored()?.state).toBe("paused");
  return { fake, composer, stored, item };
}

describe("editing a scheduled message", () => {
  it("pauses it again when Send fails after the save (E1)", async () => {
    const { fake, composer, stored } = await editScheduled("Send Fails");
    fake.failNextSendNow = true;
    fireEvent.click(within(composer).getByRole("button", { name: "Send" }));
    expect(
      await screen.findByText(/It was not sent, and it is paused: nothing goes out/),
    ).toBeInTheDocument();
    expect(stored()?.state).toBe("paused");
    expect(stored()?.sentAt).toBeNull();
  });

  it("asks before closing while it is paused, and can leave it paused (E2)", async () => {
    const { composer, stored } = await editScheduled("Close Paused");
    fireEvent.click(within(composer).getByRole("button", { name: "Close" }));
    const ask = await screen.findByRole("alertdialog", { name: "Keep It Scheduled?" });
    fireEvent.click(within(ask).getByRole("button", { name: "Leave It Paused" }));
    await waitFor(() => {
      expect(screen.queryByRole("alertdialog", { name: "Keep It Scheduled?" })).toBeNull();
    });
    expect(stored()?.state).toBe("paused");
  });

  it("Keep Schedule from the close question puts it back on its time (E2)", async () => {
    const { composer, stored, item } = await editScheduled("Close Keep");
    fireEvent.click(within(composer).getByRole("button", { name: "Close" }));
    const ask = await screen.findByRole("alertdialog", { name: "Keep It Scheduled?" });
    fireEvent.click(within(ask).getByRole("button", { name: "Keep Schedule" }));
    await waitFor(() => {
      expect(stored()?.state).toBe("waiting");
    });
    expect(stored()?.sendAt).toBe(item.sendAt);
  });

  it("keeps a recipient typed but not yet committed (E3)", async () => {
    const { composer, stored } = await editScheduled("Typed Recipient");
    // Typed, no comma or Enter yet: Keep Schedule commits it and saves it with the copy.
    fireEvent.change(within(composer).getByRole("combobox", { name: "To" }), {
      target: { value: "cy@example.net" },
    });
    fireEvent.click(within(composer).getByRole("button", { name: "Keep Schedule" }));
    await waitFor(() => {
      expect(stored()?.state).toBe("waiting");
    });
    expect(stored()?.to.map((a) => a.address)).toEqual(["bea@example.net", "cy@example.net"]);
  });
});
