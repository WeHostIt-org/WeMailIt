import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FAKE_USER, FakeServer, type FakeOptions } from "../api/fake.ts";
import { engineOk } from "../test/renderApp.tsx";

const SHARED = "info@example.test";

/** Signed in as the administrator, on Administration → Shared Mailboxes. */
async function openPage(
  options: FakeOptions = {},
  prepare: (fake: FakeServer) => void = () => undefined,
) {
  const fake = new FakeServer({ start: "signedIn", mailcow: "readWrite", ...options });
  prepare(fake);
  render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
  fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
  fireEvent.click(
    within(screen.getByRole("menu", { name: "Account" })).getByRole("menuitem", {
      name: "Administration",
    }),
  );
  const nav = await screen.findByRole("navigation", { name: "Administration" });
  fireEvent.click(within(nav).getByRole("button", { name: "Shared Mailboxes" }));
  await screen.findByRole("heading", { level: 1, name: "Shared Mailboxes" });
  return fake;
}

async function confirm() {
  const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
  fireEvent.change(within(dialog).getByLabelText("Password"), {
    target: { value: FAKE_ADMIN.password },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Continue" }));
}

describe("administration: shared mailboxes", () => {
  it("shares a mailbox with the people picked, after Confirm It Is You", async () => {
    const fake = await openPage();
    expect(await screen.findByText("No mailbox is shared yet.")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Share A Mailbox" }));
    const dialog = screen.getByRole("dialog", { name: "Share A Mailbox" });
    const share = within(dialog).getByRole("button", { name: "Share Mailbox" });
    expect(share).toBeDisabled();
    // Somebody's own mailbox is refused; what was typed stays.
    fireEvent.change(within(dialog).getByLabelText("Mailbox"), {
      target: { value: FAKE_USER.email },
    });
    fireEvent.click(within(dialog).getByRole("checkbox", { name: new RegExp(FAKE_USER.name) }));
    fireEvent.click(share);
    await confirm();
    expect(
      await screen.findByText(/own mailbox\. Only mailboxes that are nobody's own/),
    ).toBeVisible();
    expect(fake.sharedMailboxes.shared).toHaveLength(0);

    const again = screen.getByRole("dialog", { name: "Share A Mailbox" });
    expect(within(again).getByRole("checkbox", { name: new RegExp(FAKE_USER.name) })).toBeChecked();
    fireEvent.change(within(again).getByLabelText("Mailbox"), { target: { value: SHARED } });
    fireEvent.click(within(again).getByRole("button", { name: "Share Mailbox" }));
    expect(await screen.findByText("Mailbox Shared.")).toBeVisible();
    expect(fake.sharedMailboxes.shared).toMatchObject([
      { address: SHARED, people: [FAKE_USER.email] },
    ]);
    expect(screen.getByText("1 Person")).toBeVisible();
    expect(
      screen.getByText(`${FAKE_USER.name}. ${FAKE_USER.name} has not added it yet.`),
    ).toBeVisible();
  });

  it("takes somebody off the list, which ends their link", async () => {
    const fake = await openPage({}, (f) => {
      f.sharedMailboxes.share(SHARED, [FAKE_ADMIN.email, FAKE_USER.email]);
      f.sharedMailboxes.link(FAKE_USER.email, SHARED);
    });
    fireEvent.click(await screen.findByRole("button", { name: `People for ${SHARED}` }));
    const dialog = screen.getByRole("dialog", { name: `People For ${SHARED}` });
    expect(
      within(dialog).getByText(/ends their access at once\. No mail is deleted\./),
    ).toBeVisible();
    // Nothing changed yet: nothing to save.
    expect(within(dialog).getByRole("button", { name: "Save People" })).toBeDisabled();
    fireEvent.click(within(dialog).getByRole("checkbox", { name: new RegExp(FAKE_USER.name) }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Save People" }));
    await confirm();
    expect(await screen.findByText("People Saved.")).toBeVisible();
    expect(fake.sharedMailboxes.shared[0]?.people).toEqual([FAKE_ADMIN.email]);
    expect(fake.sharedMailboxes.links).toHaveLength(0);
  });

  it("stops sharing after a question, and Cancel changes nothing", async () => {
    const fake = await openPage({}, (f) => {
      f.sharedMailboxes.share(SHARED, [FAKE_USER.email]);
    });
    const stop = await screen.findByRole("button", { name: `Stop sharing ${SHARED}` });
    fireEvent.click(stop);
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(fake.sharedMailboxes.shared).toHaveLength(1);
    fireEvent.click(stop);
    fireEvent.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: "Stop Sharing" }),
    );
    await confirm();
    await waitFor(() => {
      expect(fake.sharedMailboxes.shared).toHaveLength(0);
    });
    expect(await screen.findByText("No mailbox is shared yet.")).toBeVisible();
  });
});
