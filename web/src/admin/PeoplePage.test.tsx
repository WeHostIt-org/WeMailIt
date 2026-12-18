import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FAKE_USER, FakeServer, type FakeOptions } from "../api/fake.ts";
import type { MailcowState } from "../api/peopleTypes.ts";
import { engineOk } from "../test/renderApp.tsx";

/**
 * Signed in as the administrator, on Administration · People (the first page). Mailcow is
 * set up with changes allowed, and this session already confirmed for Mailcow changes
 * (Administration · Mailcow's gate asks once per session; its own test is below).
 */
async function openPeople(
  setup?: (fake: FakeServer) => void,
  options: FakeOptions = {},
  confirmedForMailcow = true,
) {
  const fake = new FakeServer({
    start: "signedIn",
    clock: () => Date.now() / 1000,
    mailcow: "readWrite",
    ...options,
  });
  if (confirmedForMailcow) fake.confirmMailcowForSession();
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
    expect(
      within(row(FAKE_USER.name)).getByRole("button", { name: FAKE_USER.name }),
    ).toHaveAttribute("aria-current", "true");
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
      within(sync).getByText(/5 mailboxes have no WeMailIt account; 1 account has/),
    ).toBeVisible();
    click("Show", sync);
    const orphans = within(sync).getByRole("table");
    expect(within(orphans).getByText("mailbox@example.test")).toBeVisible();
    // Mailcow gave no creation dates: no column of "Unknown" for every row.
    expect(within(orphans).queryByRole("columnheader", { name: "In Mailcow Since" })).toBeNull();
    expect(within(orphans).queryByText("Unknown")).toBeNull();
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

const SSO = "Single Sign-On Person";
const idOf = (fake: FakeServer, name: string) => {
  const p = fake.peopleState.hostPeople().find((x) => x.name === name);
  if (!p) throw new Error(`no person ${name}`);
  return p.id;
};
const statuses = (fake: FakeServer, path: string) =>
  fake.exchanges.filter((e) => e.path === path).map((e) => e.status);

describe("administration: people, recovery sign-in", () => {
  /** Test Person blocked by the administrator, then the session counts as a recovery one. */
  const blockedThenRecovery = (f: FakeServer) => {
    const people = f.peopleState.hostPeople();
    const admin = people.find((p) => p.name === FAKE_ADMIN.name);
    const user = people.find((p) => p.name === FAKE_USER.name);
    if (!admin || !user) throw new Error("no seeded people");
    const answer = f.peopleState.adminRoute(
      "POST",
      `/admin/people/${user.id}/block`,
      { blockSignIn: true, blockMailcow: false },
      { person: admin, recovery: false, proofFresh: true, sessionId: "setup" },
    );
    expect(answer.status).toBe(200);
    f.sessionsFromRecovery();
  };

  it("reads People and offers only Unblock of someone else, after Confirm It Is You", async () => {
    const { fake } = await openPeople(blockedThenRecovery);
    expect(within(row(FAKE_USER.name)).getByText("Blocked")).toBeVisible();
    const p = await openPerson(FAKE_USER.name);
    // An administrator can always recover another person's account (2026-12-05).
    expect(within(p).getByRole("button", { name: "Unblock" })).toBeVisible();
    // Nothing else that changes people or devices is offered there.
    for (const name of [
      "Block Person",
      "Allow Sign-In In Mailcow Again",
      "Try Again: Block In Mailcow",
      "Lock Device",
      "Unlock Device",
      "Unlink Device",
    ])
      expect(within(p).queryByRole("button", { name })).toBeNull();
    click("Unblock", p);
    const dialog = await screen.findByRole("dialog", { name: `Unblock ${FAKE_USER.name}?` });
    click("Unblock", dialog);
    // From the recovery sign-in a fresh proof is always asked.
    const confirm = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    fireEvent.change(within(confirm).getByLabelText("Password"), {
      target: { value: FAKE_ADMIN.password },
    });
    click("Continue", confirm);
    expect(await screen.findByText(/^Test Person Is Unblocked\./)).toBeVisible();
    expect(within(panel()).getByText("Active")).toBeVisible();
    expect(within(panel()).queryByRole("button", { name: "Block Person" })).toBeNull();
    const path = `/admin/people/${idOf(fake, FAKE_USER.name)}/unblock`;
    expect(statuses(fake, path)).toEqual([403, 200]);
  });

  it("offers nothing on your own panel", async () => {
    await openPeople(blockedThenRecovery);
    const p = await openPerson(FAKE_ADMIN.name);
    for (const name of ["Block Person", "Unblock"])
      expect(within(p).queryByRole("button", { name })).toBeNull();
  });
});

/** Holds `person(id)` answers for `slow` until `release()`. */
function slowPerson(fake: FakeServer, slow: string) {
  const real = fake.people.person.bind(fake.people);
  const waiting: (() => void)[] = [];
  vi.spyOn(fake.people, "person").mockImplementation(async (id: string) => {
    if (id === slow)
      await new Promise<void>((resolve) => {
        waiting.push(resolve);
      });
    return real(id);
  });
  return {
    release: () => {
      for (const r of waiting.splice(0)) r();
    },
  };
}

describe("administration: people, answers out of order", () => {
  it("keeps the Block dialog on the person it was opened for (H1)", async () => {
    let slow: { release: () => void } = { release: () => undefined };
    const { fake } = await openPeople((f) => {
      slow = slowPerson(f, idOf(f, SSO));
    });
    await openPerson(FAKE_USER.name);
    // Open someone else; their answer is slow, so Test Person's panel still shows.
    click(SSO, table());
    const dialog = await blockDialog();
    slow.release();
    expect(await screen.findByRole("heading", { level: 2, name: SSO })).toBeVisible();
    // The dialog still names Test Person, and blocks Test Person.
    expect(within(dialog).getByRole("heading", { name: `Block ${FAKE_USER.name}?` })).toBeVisible();
    click("Block Person", dialog);
    expect(await screen.findByText(/^Test Person Is Blocked\./)).toBeVisible();
    expect(fake.sent(`/admin/people/${idOf(fake, FAKE_USER.name)}/block`)).toHaveLength(1);
    expect(fake.sent(`/admin/people/${idOf(fake, SSO)}/block`)).toHaveLength(0);
    // The panel stays on the person who is selected; only Test Person's row changed.
    expect(within(panel()).getByRole("heading", { level: 2, name: SSO })).toBeVisible();
    expect(within(row(FAKE_USER.name)).getByText("Blocked")).toBeVisible();
  });

  it("ignores a late answer for a person no longer selected (M1)", async () => {
    let slow: { release: () => void } = { release: () => undefined };
    await openPeople((f) => {
      slow = slowPerson(f, idOf(f, FAKE_USER.name));
    });
    click(FAKE_USER.name, table());
    click(SSO, table());
    expect(await screen.findByRole("heading", { level: 2, name: SSO })).toBeVisible();
    slow.release();
    // Give the late answer its turn.
    await new Promise((r) => setTimeout(r, 0));
    expect(within(panel()).getByRole("heading", { level: 2, name: SSO })).toBeVisible();
    expect(within(row(SSO)).getByRole("button", { name: SSO })).toHaveAttribute(
      "aria-current",
      "true",
    );
    expect(
      within(row(FAKE_USER.name)).getByRole("button", { name: FAKE_USER.name }),
    ).not.toHaveAttribute("aria-current");
  });
});

describe("administration: people, risky paths", () => {
  it("sends Block first and asks Confirm It Is You only after a 403; Cancel blocks nothing", async () => {
    const { fake } = await openPeople(undefined, { twoStep: { enabledFor: [FAKE_ADMIN.email] } });
    await openPerson(FAKE_USER.name);
    const path = `/admin/people/${idOf(fake, FAKE_USER.name)}/block`;
    const dialog = await blockDialog();
    click("Block Person", dialog);
    let confirm = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    // The first POST went out before the question, and was refused.
    expect(statuses(fake, path)).toEqual([403]);
    click("Cancel", confirm);
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Confirm It Is You" })).toBeNull();
    });
    // Nothing blocked, no error, the Block dialog is still open.
    expect(within(dialog).queryByRole("alert")).toBeNull();
    expect(screen.getByRole("dialog", { name: `Block ${FAKE_USER.name}?` })).toBeVisible();
    expect(within(row(FAKE_USER.name)).getByText("Active")).toBeVisible();
    expect(statuses(fake, path)).toEqual([403]);

    click("Block Person", dialog);
    confirm = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    fireEvent.change(within(confirm).getByLabelText("6-Digit Code"), {
      target: { value: fake.codeFor(FAKE_ADMIN.email) },
    });
    click("Continue", confirm);
    expect(await screen.findByText(/^Test Person Is Blocked\./)).toBeVisible();
    // Exactly one more 403, then one 200.
    expect(statuses(fake, path)).toEqual([403, 403, 200]);
  });

  it("blocks in WeMailIt without the Mailcow confirmation, then asks for it before the Mailcow half; Cancel changes nothing", async () => {
    const { fake } = await openPeople(undefined, {}, false);
    await openPerson(FAKE_USER.name);
    const path = `/admin/people/${idOf(fake, FAKE_USER.name)}/block`;
    click("Block Person", await blockDialog());
    // Mailcow never stops the WeMailIt block: Partly Done, nothing sent to Mailcow.
    expect(await screen.findByText("Partly Done.")).toBeVisible();
    expect(statuses(fake, path)).toEqual([200]);
    expect(fake.peopleState.mailcowCalls).toEqual([]);
    const p = panel();
    expect(within(p).getByText(/Not Blocked In Mailcow:/).parentElement).toHaveTextContent(
      "Confirm It Is You is needed before WeMailIt changes Mailcow",
    );
    expect(within(row(FAKE_USER.name)).getByText("Blocked")).toBeVisible();
    // Try Again asks for the confirmation; Cancel sends nothing.
    click("Try Again: Block In Mailcow", p);
    let confirm = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    click("Cancel", confirm);
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Confirm It Is You" })).toBeNull();
    });
    expect(fake.peopleState.mailcowCalls).toEqual([]);
    // Confirmed once: the Mailcow block goes through, and Allow asks nothing more.
    click("Try Again: Block In Mailcow", panel());
    confirm = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    fireEvent.change(within(confirm).getByLabelText("Password"), {
      target: { value: FAKE_ADMIN.password },
    });
    click("Continue", confirm);
    expect(
      await screen.findByText(`Sign-in to ${FAKE_USER.email} is blocked in Mailcow.`),
    ).toBeVisible();
    fake.now += 301;
    click("Allow Sign-In In Mailcow Again", panel());
    expect(
      await screen.findByText(`Sign-in to ${FAKE_USER.email} is allowed in Mailcow again.`),
    ).toBeVisible();
    expect(screen.queryByRole("dialog", { name: "Confirm It Is You" })).toBeNull();
    expect(fake.peopleState.mailcowCalls).toEqual([
      [FAKE_USER.email, true],
      [FAKE_USER.email, false],
    ]);
  });
  it("locks, unlocks and unlinks a device from a person's panel", async () => {
    const { fake } = await openPeople();
    const p = await openPerson(FAKE_USER.name);
    click("Lock Device", p);
    const lock = await screen.findByRole("dialog", { name: "Lock PERSON-LAPTOP?" });
    click("Lock Device", lock);
    expect(await screen.findByText("PERSON-LAPTOP Locks At Its Next Check-In.")).toBeVisible();
    expect(await within(panel()).findByText("Lock At Next Check-In")).toBeVisible();
    const unlock = within(panel()).getByRole("button", { name: "Unlock Device" });
    await waitFor(() => {
      expect(unlock).toHaveFocus();
    });
    click("Unlock Device", panel());
    expect(await screen.findByText("PERSON-LAPTOP Is Unlocked.")).toBeVisible();
    expect(await within(panel()).findByRole("button", { name: "Lock Device" })).toBeVisible();
    await waitFor(() => {
      expect(within(panel()).getByRole("button", { name: "Lock Device" })).toHaveFocus();
    });
    click("Unlink Device", panel());
    const unlink = await screen.findByRole("dialog", { name: "Unlink PERSON-LAPTOP?" });
    click("Unlink Device", unlink);
    expect(await screen.findByText(/^PERSON-LAPTOP Unlinks At Its Next Check-In\./)).toBeVisible();
    expect(await within(panel()).findByText("Unlink At Next Check-In")).toBeVisible();
    expect(
      fake.peopleState.devices.find((d) => d.name === "PERSON-LAPTOP")?.unlinkRequestedAt,
    ).not.toBeNull();
  });

  it("disables Try Again while it runs, and a Try Again after Not Known can succeed", async () => {
    const { fake } = await openPeople((f) => {
      f.peopleState.mailcowFails = "not_answering";
    });
    await openPerson(FAKE_USER.name);
    click("Block Person", await blockDialog());
    expect(await screen.findByText("Partly Done.")).toBeVisible();
    fake.peopleState.mailcowFails = null;
    const retry = within(panel()).getByRole("button", { name: "Try Again: Block In Mailcow" });
    fireEvent.click(retry);
    expect(retry).toBeDisabled();
    fireEvent.click(retry);
    expect(
      await screen.findByText(`Sign-in to ${FAKE_USER.email} is blocked in Mailcow.`),
    ).toBeVisible();
    expect(screen.queryByText("Partly Done.")).toBeNull();
    // Sent once, not twice.
    expect(fake.peopleState.mailcowCalls).toEqual([
      [FAKE_USER.email, true],
      [FAKE_USER.email, true],
    ]);
  });

  it("keeps the WeMailIt half of Partly Done after a failed Try Again", async () => {
    const { fake } = await openPeople((f) => {
      f.peopleState.mailcowFails = "refused";
    });
    await openPerson(FAKE_USER.name);
    click("Block Person", await blockDialog());
    expect(await screen.findByText("Partly Done.")).toBeVisible();
    // Recent Activity already says "Blocking sign-in in Mailcow did not work (asked by …)"
    // from Block Person: wait for the Try Again's own answer, its alert, by its whole text.
    click("Try Again: Block In Mailcow", panel());
    const failed = await screen.findByText(
      "Blocking sign-in in Mailcow did not work. Mailcow refused the change.",
    );
    expect(failed).toHaveAttribute("role", "alert");
    expect(failed).toBeVisible();
    expect(fake.peopleState.mailcowCalls).toEqual([
      [FAKE_USER.email, true],
      [FAKE_USER.email, true],
    ]);
    expect(within(panel()).getByText("Partly Done.")).toBeVisible();
    expect(within(panel()).getByText(/Blocked In WeMailIt:/)).toBeVisible();
  });

  it("offers no Mailcow block for a person without a Mailcow mailbox", async () => {
    const { fake } = await openPeople();
    await openPerson(SSO);
    click("Block Person", panel());
    const dialog = await screen.findByRole("dialog", { name: `Block ${SSO}?` });
    const mailcow = within(dialog).getByLabelText("Block Sign-In To The Mailbox In Mailcow");
    expect(mailcow).not.toBeChecked();
    expect(mailcow).toBeDisabled();
    expect(mailcow).toHaveAccessibleDescription(/Mailcow has no mailbox with this address/);
    click("Block Person", dialog);
    expect(await screen.findByText(/^Single Sign-On Person Is Blocked\./)).toBeVisible();
    expect(screen.queryByText("Partly Done.")).toBeNull();
    expect(within(panel()).queryByRole("button", { name: /Try Again/ })).toBeNull();
    expect(fake.peopleState.mailcowCalls).toEqual([]);
  });

  it("says Partly Done honestly when Mailcow turns out to have no mailbox", async () => {
    await openPeople((f) => {
      f.peopleState.mailcowFails = "no_such_mailbox";
    });
    await openPerson(FAKE_USER.name);
    click("Block Person", await blockDialog());
    expect(await screen.findByText("Partly Done.")).toBeVisible();
    const p = panel();
    expect(within(p).getByText(/Not Blocked In Mailcow:/).parentElement).toHaveTextContent(
      "Mailcow has no mailbox with this address. There is nothing to block there.",
    );
    expect(within(p).queryByText(/can still sign in to the mailbox/)).toBeNull();
    expect(within(p).queryByRole("button", { name: /Try Again/ })).toBeNull();
  });

  it("shows the last-administrator refusal in the panel", async () => {
    const message = "This is the only administrator who can sign in, so they cannot be blocked.";
    await openPeople((f) => {
      const real = f.people.person.bind(f.people);
      vi.spyOn(f.people, "person").mockImplementation(async (id: string) => {
        const r = await real(id);
        return r.kind === "ok"
          ? { ...r, panel: { ...r.panel, detail: { ...r.panel.detail, blockRefusal: message } } }
          : r;
      });
    });
    const p = await openPerson(FAKE_USER.name);
    const block = within(p).getByRole("button", { name: "Block Person" });
    expect(block).toBeDisabled();
    expect(block).toHaveAccessibleDescription(message);
  });

  it("shows In Mailcow Since when Mailcow gives a date for some mailbox", async () => {
    await openPeople((fake) => {
      const read = fake.people.people.bind(fake.people);
      vi.spyOn(fake.people, "people").mockImplementation(async () => {
        const page = await read();
        if (!page.sync) return page;
        const [first, ...rest] = page.sync.withoutAccount;
        if (!first) return page;
        return {
          ...page,
          sync: {
            ...page.sync,
            withoutAccount: [{ ...first, createdAt: Date.now() / 1000 - 86400 * 400 }, ...rest],
          },
        };
      });
    });
    const sync = screen.getByRole("region", { name: "Sync With Mailcow" });
    click("Show", sync);
    const orphans = within(sync).getByRole("table");
    expect(within(orphans).getByRole("columnheader", { name: "In Mailcow Since" })).toBeVisible();
    expect(within(orphans).getAllByText("Unknown")).toHaveLength(
      within(orphans).getAllByRole("row").length - 2,
    );
  });

  it("says when Sync Now fails, and marks it busy while it reads", async () => {
    const { fake } = await openPeople();
    let fail: (e: Error) => void = () => undefined;
    vi.spyOn(fake.people, "people").mockImplementation(
      () =>
        new Promise((_resolve, reject) => {
          fail = reject;
        }),
    );
    const sync = screen.getByRole("region", { name: "Sync With Mailcow" });
    click("Sync Now", sync);
    const busy = within(sync).getByRole("button", { name: "Reading…" });
    expect(busy).toHaveAttribute("aria-disabled", "true");
    fail(new Error("offline"));
    expect(await screen.findByText(/Reading the list again did not work/)).toBeVisible();
    // The list is still there.
    expect(rows()).toHaveLength(3);
  });

  it("says Read From Mailcow after Sync Now", async () => {
    await openPeople();
    click("Sync Now", screen.getByRole("region", { name: "Sync With Mailcow" }));
    expect(await screen.findByText("Read From Mailcow.")).toBeVisible();
  });

  it("shows the refusal when adding a person whose address is taken", async () => {
    const { fake } = await openPeople();
    const sync = screen.getByRole("region", { name: "Sync With Mailcow" });
    click("Show", sync);
    click("Add Person mailbox@example.test", sync);
    const dialog = await screen.findByRole("dialog", { name: "Add Mailbox Person?" });
    // Someone else adds the address meanwhile.
    expect((await fake.people.addPerson("mailbox@example.test", "First")).kind).toBe("ok");
    click("Add Person", dialog);
    expect(await within(dialog).findByText("Someone already has this address.")).toBeVisible();
  });

  it("gives the reason for a greyed Sync With Mailcow as text, by Mailcow's state", async () => {
    await openPeople((f) => {
      f.peopleState.mailcow = "not_answering";
    });
    const sync = screen.getByRole("button", { name: /Sync With Mailcow/ });
    expect(sync).toBeDisabled();
    expect(sync).toHaveAccessibleDescription("Mailcow is not answering. Try again later.");
    expect(screen.getByText("Mailcow is not answering. Try again later.")).toBeVisible();
  });
});

describe("administration: people, focus and activity", () => {
  it("focuses the panel title after Block and Unblock; Close and Escape return to the row", async () => {
    await openPeople();
    await openPerson(FAKE_USER.name);
    click("Block Person", await blockDialog());
    await screen.findByText(/^Test Person Is Blocked\./);
    const title = () => within(panel()).getByRole("heading", { level: 2, name: FAKE_USER.name });
    await waitFor(() => {
      expect(title()).toHaveFocus();
    });
    click("Unblock", panel());
    click("Unblock", await screen.findByRole("dialog", { name: `Unblock ${FAKE_USER.name}?` }));
    await screen.findByText(/^Test Person Is Unblocked\./);
    await waitFor(() => {
      expect(title()).toHaveFocus();
    });
    click("Close", panel());
    const name = within(row(FAKE_USER.name)).getByRole("button", { name: FAKE_USER.name });
    await waitFor(() => {
      expect(name).toHaveFocus();
    });
    await openPerson(FAKE_USER.name);
    fireEvent.keyDown(title(), { key: "Escape" });
    await waitFor(() => {
      expect(screen.queryByRole("complementary")).toBeNull();
    });
    await waitFor(() => {
      expect(
        within(row(FAKE_USER.name)).getByRole("button", { name: FAKE_USER.name }),
      ).toHaveFocus();
    });
  });

  it("words Recent Activity from the panel person's side, with the server's action names", async () => {
    const { fake } = await openPeople();
    await openPerson(FAKE_USER.name);
    click("Block Person", await blockDialog());
    await screen.findByText(/^Test Person Is Blocked\./);
    expect(within(panel()).getByText(`Blocked by ${FAKE_ADMIN.email}`)).toBeVisible();
    // The fake records only the server's names.
    expect(fake.peopleState.audit.map((a) => a.action)).toEqual([
      "person.blocked",
      "person.mailcow_blocked",
    ]);
    click(FAKE_ADMIN.name, table());
    const mine = await screen.findByRole("heading", { level: 2, name: FAKE_ADMIN.name });
    const p = mine.closest("aside");
    if (!p) throw new Error("no panel");
    expect(within(p).getByText(`Blocked ${FAKE_USER.email}`)).toBeVisible();
    expect(within(p).getByText(`Blocked sign-in in Mailcow for ${FAKE_USER.email}`)).toBeVisible();
    expect(within(p).queryByText(/Blocked by/)).toBeNull();
  });

  it("shows how each session signed in", async () => {
    await openPeople();
    const p = await openPerson(FAKE_ADMIN.name);
    expect(
      within(p).getAllByText(
        /^(WeMailIt Password|Mail Account|Single Sign-On|Recovery Sign-In) · last active/,
      )[0],
    ).toBeVisible();
  });
});
