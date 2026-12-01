import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FAKE_USER, FakeServer, type FakeOptions } from "../api/fake.ts";
import type { MailcowState } from "../api/peopleTypes.ts";
import { engineOk } from "../test/renderApp.tsx";

/** Signed in as the administrator, on Administration · People (the first page). */
async function openPeople(setup?: (fake: FakeServer) => void, options: FakeOptions = {}) {
  const fake = new FakeServer({ start: "signedIn", clock: () => Date.now() / 1000, ...options });
  setup?.(fake);
  render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
  fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
  const menu = screen.getByRole("menu", { name: "Account" });
  fireEvent.click(within(menu).getByRole("menuitem", { name: "Administration" }));
  const title = await screen.findByRole("heading", { level: 1, name: "People" });
  await screen.findByRole("table", { name: /^People/ });
  return { fake, title };
}

const table = () => screen.getByRole("table", { name: /^People/ });
const rows = () => within(table()).getAllByRole("row").slice(1);
const row = (name: string) => {
  const tr = within(table()).getByRole("button", { name }).closest("tr");
  if (!tr) throw new Error(`no row for ${name}`);
  return tr;
};
const panel = () => screen.getByRole("complementary", { name: /./ });
const click = (name: string | RegExp, within_?: HTMLElement) => {
  fireEvent.click((within_ ? within(within_) : screen).getByRole("button", { name }));
};

async function openPerson(name: string) {
  click(name, table());
  await screen.findByRole("heading", { level: 2, name });
  return panel();
}

async function blockDialog() {
  click("Block Person", panel());
  return screen.findByRole("dialog", { name: `Block ${FAKE_USER.name}?` });
}

describe("administration: people", () => {
  it("lists everyone, with search and the filters", async () => {
    const { title } = await openPeople();
    await waitFor(() => {
      expect(title).toHaveFocus();
    });
    const nav = screen.getByRole("navigation", { name: "Administration" });
    expect(within(nav).getByRole("button", { name: "People" })).toHaveAttribute(
      "aria-current",
      "page",
    );
    expect(rows()).toHaveLength(3);
    expect(within(row(FAKE_USER.name)).getByText("Linked")).toBeVisible();
    expect(within(row(FAKE_ADMIN.name)).getByText("Not Linked")).toBeVisible();
    expect(within(row(FAKE_ADMIN.name)).getByText("You")).toBeVisible();
    expect(within(row("Single Sign-On Person")).getByText("No Such Mailbox")).toBeVisible();
    expect(within(row("Single Sign-On Person")).getByText("Single Sign-On")).toBeVisible();

    fireEvent.change(screen.getByLabelText("Search People"), { target: { value: "sso@" } });
    expect(rows()).toHaveLength(1);
    fireEvent.change(screen.getByLabelText("Search People"), { target: { value: "" } });

    const show = screen.getByRole("group", { name: "Show" });
    fireEvent.click(within(show).getByRole("button", { name: "Administrators" }));
    expect(rows()).toHaveLength(1);
    fireEvent.click(within(show).getByRole("button", { name: "No Linked Mailbox" }));
    expect(rows()).toHaveLength(2);
    fireEvent.click(within(show).getByRole("button", { name: "Blocked" }));
    expect(rows()).toHaveLength(0);
    expect(screen.getByText("Nobody matches. Clear the search or choose All.")).toBeVisible();
  });

  it.each<[MailcowState, string, RegExp]>([
    ["not_set_up", "Not Set Up", /Optional\. Everything in WeMailIt works without it/],
    ["read_only", "Read-Only", /Block In Mailcow is not available/],
    ["changes_allowed", "Changes Allowed", /may block or allow sign-in to a mailbox/],
    ["not_answering", "Not Answering", /Mailcow did not answer the last check/],
  ])("shows the Mailcow card when Mailcow is %s", async (state, tag, text) => {
    await openPeople((fake) => {
      fake.peopleState.mailcow = state;
    });
    const card = screen.getByRole("region", { name: /^Mailcow/ });
    expect(within(card).getByText(tag)).toBeVisible();
    expect(within(card).getByText(text)).toBeVisible();
    // The API key is never shown, not even "Saved".
    expect(card.textContent).not.toMatch(/key|saved/i);
    const sync = screen.getByRole("button", { name: /Sync With Mailcow/ });
    if (state === "read_only" || state === "changes_allowed") expect(sync).toBeEnabled();
    else expect(sync).toBeDisabled();
  });

  it("works without Mailcow: no sync, no mailbox it cannot know", async () => {
    await openPeople((fake) => {
      fake.peopleState.mailcow = "not_set_up";
    });
    expect(screen.queryByRole("region", { name: "Sync With Mailcow" })).toBeNull();
    expect(within(row("Single Sign-On Person")).getByText("Not Linked")).toBeVisible();
    expect(within(row(FAKE_USER.name)).getByText("Linked")).toBeVisible();
  });

  it("opens a person's panel with their methods, mailbox and devices", async () => {
    await openPeople();
    const p = await openPerson(FAKE_USER.name);
    expect(row(FAKE_USER.name)).toHaveAttribute("aria-selected", "true");
    expect(within(p).getByText("WeMailIt Password")).toBeVisible();
    expect(within(p).getByText("Mail Account")).toBeVisible();
    expect(within(p).getByText("Password Saved")).toBeVisible();
    expect(within(p).getByText("PERSON-LAPTOP")).toBeVisible();
    expect(within(p).getByText(/2 mail accounts/)).toBeVisible();
    expect(within(p).getByRole("button", { name: "Block Person" })).toBeEnabled();
    click("Close", p);
    expect(screen.queryByRole("complementary", { name: FAKE_USER.name })).toBeNull();
  });

  it("shows two sign-in methods for a person with single sign-on", async () => {
    await openPeople();
    const p = await openPerson("Single Sign-On Person");
    expect(within(p).getByText("Single Sign-On")).toBeVisible();
    expect(within(p).getByText("No web sessions.")).toBeVisible();
  });

  it("greys Block Person on your own account, with the reason", async () => {
    await openPeople();
    const p = await openPerson(FAKE_ADMIN.name);
    const block = within(p).getByRole("button", { name: "Block Person" });
    expect(block).toBeDisabled();
    expect(block).toHaveAccessibleDescription(
      "You cannot block yourself. Another administrator can.",
    );
  });

  it("syncs with Mailcow and adds a person from a mailbox", async () => {
    const { fake } = await openPeople();
    const sync = screen.getByRole("region", { name: "Sync With Mailcow" });
    expect(
      within(sync).getByText(/WeMailIt never copies passwords and never deletes mail/),
    ).toBeVisible();
    expect(
      within(sync).getByText(/2 mailboxes have no WeMailIt account; 1 account has/),
    ).toBeVisible();
    click("Show", sync);
    const orphans = within(sync).getByRole("table");
    expect(within(orphans).getByText("mailbox@example.test")).toBeVisible();
    expect(within(sync).getByText(/Single Sign-On Person \(sso@example.test\)/)).toBeVisible();
    click("Add Person mailbox@example.test", sync);
    const dialog = await screen.findByRole("dialog", { name: "Add Mailbox Person?" });
    expect(within(dialog).getByText(/role User, with no password/)).toBeVisible();
    expect(within(dialog).getByText("Nothing changes in Mailcow.")).toBeVisible();
    fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "Mia Box" } });
    click("Add Person", dialog);
    expect(
      await screen.findByText(
        "Mia Box Was Added. They link the mailbox by signing in with Mail Account.",
      ),
    ).toBeVisible();
    expect(await screen.findByRole("heading", { level: 2, name: "Mia Box" })).toBeVisible();
    expect(rows()).toHaveLength(4);
    expect(fake.sent("/admin/people").at(-1)).toEqual({
      email: "mailbox@example.test",
      name: "Mia Box",
    });
  });
});

describe("administration: block person", () => {
  it("ticks both by default and greys Block Person when neither is ticked", async () => {
    await openPeople();
    await openPerson(FAKE_USER.name);
    const dialog = await blockDialog();
    const signIn = within(dialog).getByLabelText("Block WeMailIt Sign-In");
    const mailcow = within(dialog).getByLabelText("Block Sign-In To The Mailbox In Mailcow");
    expect(signIn).toBeChecked();
    expect(mailcow).toBeChecked();
    expect(
      within(dialog).getByText("No mail is deleted, in Mailcow or in WeMailIt."),
    ).toBeVisible();
    expect(within(dialog).getByText(/install it again as standalone/)).toBeVisible();
    expect(within(dialog).getByText(/within about 5 minutes/)).toBeVisible();
    fireEvent.click(signIn);
    fireEvent.click(mailcow);
    expect(within(dialog).getByRole("button", { name: "Block Person" })).toBeDisabled();
    click("Cancel", dialog);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("blocks in WeMailIt and in Mailcow; the person can no longer sign in", async () => {
    const { fake } = await openPeople();
    await openPerson(FAKE_USER.name);
    const dialog = await blockDialog();
    click("Block Person", dialog);
    expect(await screen.findByText(/^Test Person Is Blocked\./)).toBeVisible();
    const p = panel();
    expect(within(p).getByText("Blocked")).toBeVisible();
    expect(within(p).getAllByText("Refused While Blocked").length).toBeGreaterThan(0);
    expect(within(p).getByText("Removed when blocked")).toBeVisible();
    expect(within(p).getByText("Sign-In Blocked In Mailcow")).toBeVisible();
    expect(within(p).getByText("Locked · Person Blocked")).toBeVisible();
    expect(within(p).getByRole("button", { name: "Unblock" })).toBeVisible();
    expect(within(p).getByRole("button", { name: "Allow Sign-In In Mailcow Again" })).toBeVisible();
    expect(within(row(FAKE_USER.name)).getByText("Blocked")).toBeVisible();
    expect(fake.peopleState.mailcowCalls).toEqual([[FAKE_USER.email, true]]);
    expect(within(p).getByText(/Blocked by admin@example.test/)).toBeVisible();

    // What they see: the same answer as a wrong password.
    const res = await fake.fetch("/api/v1/auth/login", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ email: FAKE_USER.email, password: FAKE_USER.password }),
    });
    expect(res.status).toBe(401);
    expect(await res.json()).toMatchObject({ code: "invalid_credentials" });
  });

  it("offers only WeMailIt when Mailcow is read-only, and says why", async () => {
    const { fake } = await openPeople((f) => {
      f.peopleState.mailcow = "read_only";
    });
    await openPerson(FAKE_USER.name);
    const dialog = await blockDialog();
    const mailcow = within(dialog).getByLabelText("Block Sign-In To The Mailbox In Mailcow");
    expect(mailcow).toBeDisabled();
    expect(mailcow).not.toBeChecked();
    expect(mailcow).toHaveAccessibleDescription(/Mailcow is set up read-only/);
    click("Block Person", dialog);
    expect(await screen.findByText(/^Test Person Is Blocked\./)).toBeVisible();
    expect(fake.peopleState.mailcowCalls).toEqual([]);
    expect(fake.sent(`/admin/people/u2/block`).at(-1)).toEqual({
      blockSignIn: true,
      blockMailcow: false,
    });
  });

  it("says what is missing when Mailcow is not set up", async () => {
    await openPeople((f) => {
      f.peopleState.mailcow = "not_set_up";
    });
    await openPerson(FAKE_USER.name);
    const dialog = await blockDialog();
    expect(
      within(dialog).getByLabelText("Block Sign-In To The Mailbox In Mailcow"),
    ).toHaveAccessibleDescription(/Mailcow is not set up\. Without it/);
  });

  it("asks Confirm It Is You when two-step verification is on", async () => {
    const { fake } = await openPeople(undefined, { twoStep: { enabledFor: [FAKE_ADMIN.email] } });
    await openPerson(FAKE_USER.name);
    const dialog = await blockDialog();
    click("Block Person", dialog);
    const confirm = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    fireEvent.change(within(confirm).getByLabelText("6-Digit Code"), {
      target: { value: fake.codeFor(FAKE_ADMIN.email) },
    });
    click("Continue", confirm);
    expect(await screen.findByText(/^Test Person Is Blocked\./)).toBeVisible();
  });

  it("shows Partly Done when Mailcow fails, and tries again", async () => {
    const { fake } = await openPeople((f) => {
      f.peopleState.mailcowFails = "refused";
    });
    await openPerson(FAKE_USER.name);
    click("Block Person", await blockDialog());
    expect(await screen.findByText("Partly Done.")).toBeVisible();
    const p = panel();
    expect(within(p).getByText(/Not Blocked In Mailcow:/).parentElement).toHaveTextContent(
      "Mailcow refused the change. Test can still sign in to the mailbox from other mail apps.",
    );
    expect(within(p).getByText(/Blocked In WeMailIt:/)).toBeVisible();
    expect(within(row(FAKE_USER.name)).getByText("Mailcow Block Failed")).toBeVisible();
    fake.peopleState.mailcowFails = null;
    click("Try Again: Block In Mailcow", p);
    expect(
      await screen.findByText(`Sign-in to ${FAKE_USER.email} is blocked in Mailcow.`),
    ).toBeVisible();
    expect(screen.queryByText("Partly Done.")).toBeNull();
    expect(fake.peopleState.mailcowCalls).toEqual([
      [FAKE_USER.email, true],
      [FAKE_USER.email, true],
    ]);
  });

  it("shows Not Known In Mailcow when Mailcow does not answer in time", async () => {
    await openPeople((f) => {
      f.peopleState.mailcowFails = "not_answering";
    });
    await openPerson(FAKE_USER.name);
    click("Block Person", await blockDialog());
    expect(await screen.findByText("Partly Done.")).toBeVisible();
    const p = panel();
    expect(within(p).getByText(/Not Known In Mailcow:/).parentElement).toHaveTextContent(
      "Mailcow did not answer in time, so it may or may not have blocked sign-in.",
    );
    expect(within(p).queryByText(/Not Blocked In Mailcow:/)).toBeNull();
    expect(within(p).getByRole("button", { name: "Try Again: Block In Mailcow" })).toBeVisible();
  });

  it("unblocks, leaving Mailcow to its own button", async () => {
    const { fake } = await openPeople();
    await openPerson(FAKE_USER.name);
    click("Block Person", await blockDialog());
    await screen.findByText(/^Test Person Is Blocked\./);
    click("Unblock", panel());
    const dialog = await screen.findByRole("dialog", { name: `Unblock ${FAKE_USER.name}?` });
    expect(within(dialog).getByText(/stays blocked in Mailcow/)).toBeVisible();
    expect(within(dialog).getByText(/The mail password is not restored/)).toBeVisible();
    click("Unblock", dialog);
    expect(await screen.findByText(/^Test Person Is Unblocked\./)).toBeVisible();
    expect(within(panel()).getByText("Active")).toBeVisible();
    click("Allow Sign-In In Mailcow Again", panel());
    expect(
      await screen.findByText(`Sign-in to ${FAKE_USER.email} is allowed in Mailcow again.`),
    ).toBeVisible();
    expect(fake.peopleState.mailcowCalls.at(-1)).toEqual([FAKE_USER.email, false]);
  });
});
