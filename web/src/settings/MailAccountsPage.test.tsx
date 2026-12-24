import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FAKE_USER, FakeServer, type FakeOptions } from "../api/fake.ts";
import { FAKE_LINK_PASSWORD } from "../api/fakeLinks.ts";
import { engineOk } from "../test/renderApp.tsx";

/** Signed in as the administrator, on Settings → Mail Accounts. */
async function openMailAccounts(options: FakeOptions = {}) {
  const fake = new FakeServer({ start: "signedIn", ...options });
  return showMailAccounts(fake);
}

async function showMailAccounts(fake: FakeServer) {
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

/** As openMailAccounts, with a fresh Confirm It Is You already given. */
async function openConfirmed(options: FakeOptions = {}) {
  const fake = await openMailAccounts(options);
  await fake.account.confirm({ password: FAKE_ADMIN.password });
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

    // Linking needs a fresh Confirm It Is You first; the mailbox password is kept for the
    // retry. Then a wrong password: the mail server refuses it, nothing is saved and the
    // field empties.
    typePassword("not-the-password");
    const confirm = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    expect(fake.linksState.audit).toHaveLength(0);
    fireEvent.change(within(confirm).getByLabelText("Password"), {
      target: { value: FAKE_ADMIN.password },
    });
    fireEvent.click(within(confirm).getByRole("button", { name: "Continue" }));
    expect(
      await within(linkCard()).findByText(/The mail server did not accept this password/),
    ).toBeVisible();
    const password = within(linkCard()).getByLabelText("Mailbox Password");
    expect(password).toHaveValue("");
    expect(password).toHaveAttribute("aria-invalid", "true");
    expect(fake.linksState.mailboxes).toHaveLength(0);

    typePassword(FAKE_LINK_PASSWORD);
    expect(await screen.findByText("Mailbox Linked. Your mail starts syncing.")).toBeVisible();
    const linked = await screen.findByRole("region", { name: "Your Mailbox" });
    expect(within(linked).getByText(FAKE_ADMIN.email)).toBeVisible();
    expect(within(linked).getByText("Main Mailbox")).toBeVisible();
    expect(within(linked).getByText("Linked")).toBeVisible();
    expect(within(linked).getByText(/never shown again/)).toBeVisible();
    expect(screen.queryByText(FAKE_LINK_PASSWORD)).toBeNull();
    expect(fake.linksState.audit.map((a) => a.action)).toEqual(["mail.mailbox_linked"]);
  });

  it("unlinks without touching the mail server and shows the mailbox again on a new link", async () => {
    const fake = await openConfirmed();
    typePassword(FAKE_LINK_PASSWORD);
    const linked = await screen.findByRole("region", { name: "Your Mailbox" });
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
    const fake = await openConfirmed();
    typePassword(FAKE_LINK_PASSWORD);
    const linked = await screen.findByRole("region", { name: "Your Mailbox" });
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
    const fake = await openConfirmed();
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

  it("lists the mailboxes you linked as administrator and unlinks one", async () => {
    const fake = new FakeServer({ start: "signedIn", mailcow: "readWrite" });
    const link = (mailbox: string, accountId: string) => {
      fake.mailcowServer.administratorLinks.push({
        owner: FAKE_ADMIN.email,
        mailbox,
        accountId,
        linkedAt: Math.floor(Date.now() / 1000) - 60 * 86_400,
        appPasswordId: 0,
        stopped: false,
      });
    };
    link("info@example.test", "901");
    link(FAKE_USER.email, "902");
    render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
    fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
    fireEvent.click(
      within(screen.getByRole("menu", { name: "Account" })).getByRole("menuitem", {
        name: "Account Security",
      }),
    );
    const nav = await screen.findByRole("navigation", { name: "Your Settings" });
    fireEvent.click(within(nav).getByRole("button", { name: "Mail Accounts" }));
    const card = await screen.findByRole("region", {
      name: "Mailboxes You Linked As Administrator",
    });
    expect(within(card).getByText(/^Shared mailbox\. Linked on /)).toBeVisible();
    expect(within(card).getByText(/can see that you have access\./)).toBeVisible();
    // They do not take the place of your own mailbox.
    expect(linkCard()).toBeVisible();

    fireEvent.click(within(card).getByRole("button", { name: "Unlink info@example.test" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Unlink info@example.test From You?",
    });
    expect(
      within(dialog).getByText(/WeMailIt turns off its app password in Mailcow/),
    ).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Unlink Mailbox" }));
    const confirm = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    fireEvent.change(within(confirm).getByLabelText("Password"), {
      target: { value: FAKE_ADMIN.password },
    });
    fireEvent.click(within(confirm).getByRole("button", { name: "Continue" }));
    expect(
      await screen.findByText(
        "Done: info@example.test is unlinked from you, and its app password is turned off in Mailcow.",
      ),
    ).toBeVisible();
    await waitFor(() => {
      expect(screen.queryByText("info@example.test")).toBeNull();
    });
    expect(screen.getByText(FAKE_USER.email)).toBeVisible();
  });

  it("tells a person which administrator can open their mailbox", async () => {
    const fake = new FakeServer({ start: "signedIn", mailcow: "readWrite" });
    fake.mailcowServer.administratorLinks.push({
      owner: FAKE_ADMIN.email,
      mailbox: FAKE_USER.email,
      accountId: "901",
      linkedAt: Math.floor(Date.now() / 1000) - 60 * 86_400,
      appPasswordId: 0,
      stopped: false,
    });
    await fake.auth.getSession();
    await fake.auth.logout();
    await fake.auth.login("local", FAKE_USER.email, FAKE_USER.password);
    render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
    fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_USER.name}` }));
    fireEvent.click(
      within(screen.getByRole("menu", { name: "Account" })).getByRole("menuitem", {
        name: "Account Security",
      }),
    );
    const nav = await screen.findByRole("navigation", { name: "Your Settings" });
    fireEvent.click(within(nav).getByRole("button", { name: "Mail Accounts" }));
    expect(await screen.findByText(`${FAKE_ADMIN.name} Can Also Open This Mailbox`)).toBeVisible();
    expect(screen.getByText(/They can read this mailbox and send from it\./)).toBeVisible();
    expect(screen.queryByText("Mailboxes You Linked As Administrator")).toBeNull();
  });

  it("refuses another person's address, even with the right password", async () => {
    // Signed in as a person who is not an administrator: they may type an address.
    const fake = new FakeServer({ start: "signedIn" });
    await fake.auth.getSession();
    await fake.auth.logout();
    await fake.auth.login("local", FAKE_USER.email, FAKE_USER.password);
    render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
    fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_USER.name}` }));
    fireEvent.click(
      within(screen.getByRole("menu", { name: "Account" })).getByRole("menuitem", {
        name: "Account Security",
      }),
    );
    const nav = await screen.findByRole("navigation", { name: "Your Settings" });
    fireEvent.click(within(nav).getByRole("button", { name: "Mail Accounts" }));
    await screen.findByRole("heading", { level: 1, name: "Mail Accounts" });
    await fake.account.confirm({ password: FAKE_USER.password });

    const email = within(linkCard()).getByLabelText("Email Address");
    expect(email).not.toHaveAttribute("readonly");
    fireEvent.change(email, { target: { value: FAKE_ADMIN.email } });
    typePassword(FAKE_LINK_PASSWORD);
    expect(
      await within(linkCard()).findByText(/This mailbox belongs to another WeMailIt account/),
    ).toBeVisible();
    expect(fake.linksState.mailboxes).toHaveLength(0);
  });

  it("adds a shared mailbox with one press, connects it again and unlinks it", async () => {
    const shared = "info@example.test";
    const fake = await openMailAccounts();
    const other = () => screen.getByRole("region", { name: "Other Mailboxes" });
    // Nothing was given to you: the button is off and the card says whom to ask.
    expect(await screen.findByText(/No shared mailbox has been given to you\./)).toBeVisible();
    expect(within(other()).getByRole("button", { name: "Add Another Mailbox" })).toBeDisabled();

    fake.sharedMailboxes.share(shared, [FAKE_ADMIN.email, FAKE_USER.email]);
    fake.sharedMailboxes.link(FAKE_USER.email, shared);
    fake.sharedMailboxes.addFails = true;
    const nav = screen.getByRole("navigation", { name: "Your Settings" });
    fireEvent.click(within(nav).getByRole("button", { name: "Account Security" }));
    fireEvent.click(within(nav).getByRole("button", { name: "Mail Accounts" }));
    await screen.findByText("Shared mailboxes an administrator has given you.");
    fireEvent.click(within(other()).getByRole("button", { name: "Add Another Mailbox" }));
    const dialog = screen.getByRole("dialog", { name: "Add Another Mailbox" });
    expect(within(dialog).getByText(`Also used by ${FAKE_USER.name}.`)).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: `Add ${shared}` }));
    expect(await within(dialog).findByText("The Mailbox Was Not Added.")).toBeVisible();
    fake.sharedMailboxes.addFails = false;
    fireEvent.click(await within(dialog).findByRole("button", { name: `Add ${shared}` }));
    expect(await screen.findByText("Mailbox Added. Its mail starts syncing.")).toBeVisible();
    expect(screen.getByRole("button", { name: "Open Mail" })).toBeVisible();
    expect(await within(other()).findByText("Linked")).toBeVisible();
    expect(within(other()).getByText(/you all see and change the same mail\./)).toBeVisible();

    // Unlink is for you alone.
    fireEvent.click(within(other()).getByRole("button", { name: `Unlink ${shared}` }));
    const unlink = screen.getByRole("dialog", { name: `Unlink ${shared}?` });
    expect(within(unlink).getByText(`${FAKE_USER.name} keeps it.`)).toBeVisible();
    fireEvent.click(within(unlink).getByRole("button", { name: "Unlink Mailbox" }));
    expect(await screen.findByText(`${shared} Unlinked.`)).toBeVisible();
    expect(fake.sharedMailboxes.links.map((l) => l.owner)).toEqual([FAKE_USER.email]);

    // A link the mail server no longer accepts.
    fake.sharedMailboxes.link(FAKE_ADMIN.email, shared);
    for (const l of fake.sharedMailboxes.links) l.connected = false;
    fireEvent.click(within(nav).getByRole("button", { name: "Account Security" }));
    fireEvent.click(within(nav).getByRole("button", { name: "Mail Accounts" }));
    expect(await screen.findByText("Not Connected")).toBeVisible();
    fireEvent.click(within(other()).getByRole("button", { name: "Connect Again" }));
    await waitFor(() => {
      expect(within(other()).getByText("Linked")).toBeVisible();
    });
  });

  it("shows a mailbox connected through single sign-on, disconnects and connects it", async () => {
    const fake = new FakeServer({ start: "signedIn", singleSignOn: { allowAdministrators: true } });
    await fake.auth.getSession();
    const pid = (await fake.people.signInMethods()).providers[0]?.id ?? "";
    await fake.people.linkSso(pid, { password: FAKE_ADMIN.password });
    fake.ssoMail.connect(FAKE_ADMIN.email, "automatic");
    await showMailAccounts(fake);
    const card = await screen.findByRole("region", { name: "Your Mailbox" });
    expect(within(card).getByText("Connected")).toBeVisible();
    expect(within(card).getByText(/No password was typed/)).toBeVisible();
    // There is nothing to link with a password.
    expect(screen.queryByRole("region", { name: "Link Your Mailbox" })).toBeNull();

    fireEvent.click(within(card).getByRole("button", { name: "Disconnect" }));
    const dialog = await screen.findByRole("dialog", { name: `Disconnect ${FAKE_ADMIN.email}?` });
    fireEvent.click(within(dialog).getByRole("button", { name: "Disconnect Mailbox" }));
    expect(await screen.findByText(`${FAKE_ADMIN.email} Disconnected.`)).toBeVisible();
    expect(await screen.findByText("Not Connected")).toBeVisible();

    fireEvent.click(await screen.findByRole("button", { name: "Connect Mailbox" }));
    expect(await screen.findByText(`${FAKE_ADMIN.email} Connected.`)).toBeVisible();
    expect(await screen.findByText("Connected")).toBeVisible();
  });
});
