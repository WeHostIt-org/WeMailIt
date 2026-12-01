import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FAKE_USER, FakeServer, type FakeOptions } from "../api/fake.ts";
import { FAKE_LINK_PASSWORD } from "../api/fakeLinks.ts";
import { engineOk } from "../test/renderApp.tsx";

/** Signed in as the administrator, on Settings → Mail Accounts. */
async function openMailAccounts(options: FakeOptions = {}) {
  const fake = new FakeServer({ start: "signedIn", ...options });
  render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
  fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
  const menu = screen.getByRole("menu", { name: "Account" });
  fireEvent.click(within(menu).getByRole("menuitem", { name: "Account Security" }));
  await screen.findByRole("heading", { level: 1, name: "Account Security" });
  const nav = screen.getByRole("navigation", { name: "Your Settings" });
  fireEvent.click(within(nav).getByRole("button", { name: "Mail Accounts" }));
  await screen.findByRole("heading", { level: 1, name: "Mail Accounts" });
  return fake;
}

const linkCard = () => screen.getByRole("region", { name: "Link Your Mailbox" });

function typePassword(value: string) {
  fireEvent.change(within(linkCard()).getByLabelText("Mailbox Password"), {
    target: { value },
  });
  fireEvent.click(within(linkCard()).getByRole("button", { name: "Link Mailbox" }));
}

describe("settings: mail accounts", () => {
  it("links your own mailbox after the mail server accepts the password", async () => {
    const fake = await openMailAccounts();
    const nav = screen.getByRole("navigation", { name: "Your Settings" });
    expect(within(nav).getByRole("button", { name: "Mail Accounts" })).toHaveAttribute(
      "aria-current",
      "page",
    );
    // An administrator links only their own address: it is prefilled and read-only.
    const email = within(linkCard()).getByLabelText("Email Address");
    expect(email).toHaveValue(FAKE_ADMIN.email);
    expect(email).toHaveAttribute("readonly");
    expect(within(linkCard()).getByLabelText("Mail Server")).toHaveValue(
      "mail.example.test · port 993",
    );
    expect(within(linkCard()).getByText(/You Are An Administrator\./)).toBeVisible();

    // Empty: said at once, nothing is sent.
    fireEvent.click(within(linkCard()).getByRole("button", { name: "Link Mailbox" }));
    expect(await within(linkCard()).findByText("Enter the mailbox password.")).toBeVisible();
    expect(fake.linksState.audit).toHaveLength(0);

    // A wrong password: the mail server refuses it; nothing is saved and the field empties.
    typePassword("not-the-password");
    expect(
      await within(linkCard()).findByText(/The mail server did not accept this password/),
    ).toBeVisible();
    const password = within(linkCard()).getByLabelText("Mailbox Password");
    expect(password).toHaveValue("");
    expect(password).toHaveAttribute("aria-invalid", "true");
    expect(fake.linksState.mailboxes).toHaveLength(0);

    typePassword(FAKE_LINK_PASSWORD);
    expect(await screen.findByText("Mailbox Linked. Your mail starts syncing.")).toBeVisible();
    const linked = await screen.findByRole("region", { name: /^admin@example\.test/ });
    expect(within(linked).getByText("Main Mailbox")).toBeVisible();
    expect(within(linked).getByText("Password Saved")).toBeVisible();
    expect(within(linked).getByText(/Never shown again/)).toBeVisible();
    expect(screen.queryByText(FAKE_LINK_PASSWORD)).toBeNull();
    expect(fake.linksState.audit.map((a) => a.action)).toEqual(["mail.mailbox_linked"]);
  });

  it("unlinks without touching the mail server and shows the mailbox again on a new link", async () => {
    const fake = await openMailAccounts();
    typePassword(FAKE_LINK_PASSWORD);
    const linked = await screen.findByRole("region", { name: /^admin@example\.test/ });
    fireEvent.click(within(linked).getByRole("button", { name: "Unlink" }));
    const dialog = await screen.findByRole("dialog", { name: `Unlink ${FAKE_ADMIN.email}?` });
    expect(within(dialog).getByText("The mail on the mail server is not touched.")).toBeVisible();
    expect(within(dialog).getByText(/hidden, not deleted/)).toBeVisible();
    // Cancel is the safe default.
    await waitFor(() => {
      expect(within(dialog).getByRole("button", { name: "Cancel" })).toHaveFocus();
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Unlink Mailbox" }));
    expect(await screen.findByText(`${FAKE_ADMIN.email} Unlinked.`)).toBeVisible();
    await screen.findByRole("region", { name: "Link Your Mailbox" });
    expect(fake.linksState.mailboxes[0]?.hidden).toBe(true);
    expect(fake.linksState.mailboxes[0]?.passwordSaved).toBe(false);

    typePassword(FAKE_LINK_PASSWORD);
    expect(
      await screen.findByText("Mailbox Linked. Your earlier mail is shown again."),
    ).toBeVisible();
    expect(fake.linksState.mailboxes).toHaveLength(1);
  });

  it("replaces the password only when the mail server accepts the new one", async () => {
    const fake = await openMailAccounts();
    typePassword(FAKE_LINK_PASSWORD);
    const linked = await screen.findByRole("region", { name: /^admin@example\.test/ });
    fireEvent.click(within(linked).getByRole("button", { name: "Replace Password" }));
    const dialog = await screen.findByRole("dialog", { name: "Replace Password" });
    const input = within(dialog).getByLabelText("New Mailbox Password");
    fireEvent.change(input, { target: { value: "wrong" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Replace Password" }));
    expect(
      await within(dialog).findByText(/The mail server did not accept this password/),
    ).toBeVisible();
    fireEvent.change(input, { target: { value: FAKE_LINK_PASSWORD } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Replace Password" }));
    expect(await screen.findByText("Password Replaced.")).toBeVisible();
    expect(fake.linksState.audit.map((a) => a.action)).toEqual([
      "mail.mailbox_linked",
      "mail.password_replaced",
    ]);
  });

  it("says so when the mail server cannot be reached and saves nothing", async () => {
    const fake = await openMailAccounts();
    fake.linksState.mailServerDown = true;
    typePassword(FAKE_LINK_PASSWORD);
    const alert = await within(linkCard()).findByRole("alert");
    expect(alert).toHaveTextContent(/Mail Server Not Reachable\./);
    expect(alert).toHaveTextContent(/Nothing was saved/);
    expect(fake.linksState.mailboxes).toHaveLength(0);
  });

  it("shows only a note when no mail server is set up", async () => {
    const fake = new FakeServer({ start: "signedIn" });
    fake.linksState.mailServer = null;
    render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
    fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
    fireEvent.click(
      within(screen.getByRole("menu", { name: "Account" })).getByRole("menuitem", {
        name: "Account Security",
      }),
    );
    const nav = await screen.findByRole("navigation", { name: "Your Settings" });
    fireEvent.click(within(nav).getByRole("button", { name: "Mail Accounts" }));
    expect(
      await screen.findByText(/Your administrator has not set up a mail server yet/),
    ).toBeVisible();
    expect(screen.queryByLabelText("Mailbox Password")).toBeNull();
  });

  it("refuses another person's address, even with the right password", () => {
    const fake = new FakeServer({ start: "signedIn" });
    // As the server: the person is not an administrator, so they may type an address.
    const answer = fake.linksState.route(
      "POST",
      "/account/mailbox",
      { email: FAKE_ADMIN.email, password: FAKE_LINK_PASSWORD },
      {
        email: FAKE_USER.email,
        administrator: false,
        method: "local_accounts",
        recovery: false,
        proofFresh: false,
        hasPassword: true,
        passwordSignInOn: true,
        mailboxLoginOn: true,
        allowedDomains: ["example.test"],
        ssoProviders: [],
        administratorsMayUseSso: false,
        otherAddresses: [FAKE_ADMIN.email],
      },
    );
    expect(answer.status).toBe(409);
    expect(fake.linksState.mailboxes).toHaveLength(0);
  });
});
