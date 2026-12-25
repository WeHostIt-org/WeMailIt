import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { App } from "../App.tsx";
import {
  FAKE_ADMIN,
  FAKE_SSO_PROVIDER_ID,
  FakeServer,
  type FakeSingleSignOn,
} from "../api/fake.ts";
import { engineOk } from "../test/renderApp.tsx";
import adminCss from "./admin.css?raw";

const PROVIDER = FAKE_SSO_PROVIDER_ID;
const EDIT = `/admin/single-sign-on/providers/${PROVIDER}`;
const CHECK = `${EDIT}/check`;
const ISSUER = "https://login.example.test/realms/example";

/** Signed in as the administrator, on Change Provider for the fake's provider. */
async function openForm(singleSignOn: FakeSingleSignOn = {}) {
  const fake = new FakeServer({
    start: "signedIn",
    singleSignOn,
    clock: () => Date.now() / 1000,
  });
  render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
  fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
  const menu = screen.getByRole("menu", { name: "Account" });
  fireEvent.click(within(menu).getByRole("menuitem", { name: "Administration" }));
  await screen.findByRole("heading", { level: 1, name: "People" });
  const nav = screen.getByRole("navigation", { name: "Administration" });
  fireEvent.click(within(nav).getByRole("button", { name: "Single Sign-On" }));
  await screen.findByRole("heading", { name: "People" });
  fireEvent.click(screen.getByRole("button", { name: "Change Provider" }));
  const title = await screen.findByRole("heading", { level: 1, name: "Change Provider" });
  // The first dry run (nothing changed yet).
  await waitFor(() => {
    expect(fake.sent(CHECK).length).toBeGreaterThan(0);
  });
  return { fake, title };
}

const form = () => screen.getByRole("form", { name: "Change Provider" });
const field = (label: string | RegExp) => within(form()).getByLabelText(label);
const type = (label: string | RegExp, value: string) => {
  fireEvent.change(field(label), { target: { value } });
};
const save = () => {
  fireEvent.click(within(form()).getByRole("button", { name: "Save" }));
};
const puts = (fake: FakeServer) =>
  fake.exchanges.filter((e) => e.method === "PUT" && e.path === EDIT);

async function confirmWithPassword() {
  const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
  fireEvent.change(within(dialog).getByLabelText("Password"), {
    target: { value: FAKE_ADMIN.password },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Continue" }));
}

async function backOnPage() {
  return screen.findByRole("heading", { level: 1, name: "Single Sign-On" });
}

describe("administration: change provider", () => {
  it("opens with the stored values, never the secret, and Cancel changes nothing", async () => {
    const { fake, title } = await openForm({ people: "mixed" });
    await waitFor(() => {
      expect(title).toHaveFocus();
    });
    expect(field("Button Name")).toHaveValue("Example SSO");
    expect(field("Client ID")).toHaveValue("wemailit");
    expect(field("Issuer Or Discovery URL")).toHaveValue(ISSUER);
    expect(field("Scopes")).toHaveValue("openid email profile");
    expect(field("Email Claim")).toHaveValue("email");
    expect(field("Redirect URI")).toHaveAttribute("readonly");
    expect(
      within(form()).getByRole("radio", { name: "Create An Account Automatically" }),
    ).toBeChecked();
    expect(
      within(form()).getByRole("checkbox", { name: "Require A Verified Email Address" }),
    ).toBeChecked();
    expect(within(form()).getByText("Stored encrypted. Never shown.")).toBeVisible();
    expect(within(form()).queryByLabelText("New Client Secret")).toBeNull();
    // The dry run never carries a secret.
    for (const body of fake.sent(CHECK)) expect(JSON.stringify(body)).not.toMatch(/clientSecret/);
    expect(
      screen.getByText(/Removes Example SSO and its 3 links, and signs out everyone using it/),
    ).toBeVisible();

    fireEvent.click(within(form()).getByRole("button", { name: "Cancel" }));
    await backOnPage();
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Change Provider" })).toHaveFocus();
    });
    expect(puts(fake)).toEqual([]);
  });

  it("lets only people in a group in: needs its name, says who is kept out, and shows it", async () => {
    const { fake } = await openForm();
    expect(within(form()).queryByLabelText("Users Group")).toBeNull();
    fireEvent.click(within(form()).getByRole("radio", { name: "Only People In A Group" }));
    save();
    expect(await within(form()).findByText("Enter the group's name.")).toBeVisible();
    type("Users Group", " wemailit-users ");
    expect(within(form()).getByText(/People In Neither Group Cannot Sign In/)).toBeVisible();
    expect(
      await screen.findByText("Saving asks Confirm It Is You, because you changed who can get in."),
    ).toBeVisible();
    save();
    await confirmWithPassword();
    await backOnPage();
    const provider = screen.getByRole("region", { name: "Provider" });
    expect(within(provider).getByText("Only People In A Group")).toBeVisible();
    expect(within(provider).getByText("wemailit-users")).toBeVisible();
    expect(within(provider).queryByText(/Sends No Groups/)).toBeNull();
    expect(puts(fake).at(-1)?.request).toMatchObject({
      newPeople: "group_members",
      usersGroup: "wemailit-users",
    });
  });

  it("sets the administrators group after Confirm It Is You, and warns before it changes", async () => {
    const { fake } = await openForm();
    const group = "Administrators Group (Optional)";
    expect(field(group)).toHaveValue("");
    type(group, " wemailit-admins ");
    expect(within(form()).queryByText(/Loses That Role When You Save/)).toBeNull();
    expect(
      await screen.findByText("Saving asks Confirm It Is You, because you changed who can get in."),
    ).toBeVisible();
    save();
    await confirmWithPassword();
    await backOnPage();
    const provider = screen.getByRole("region", { name: "Provider" });
    expect(within(provider).getByText("wemailit-admins")).toBeVisible();
    expect(
      within(provider).getByText(
        "People in this group are administrators, except those with a WeMailIt password.",
      ),
    ).toBeVisible();
    expect(puts(fake).at(-1)?.request).toMatchObject({ adminGroup: "wemailit-admins" });

    fireEvent.click(screen.getByRole("button", { name: "Change Provider" }));
    await screen.findByRole("heading", { level: 1, name: "Change Provider" });
    expect(field(group)).toHaveValue("wemailit-admins");
    type(group, "staff");
    expect(field(group)).toHaveAccessibleDescription(
      /Everyone Who Is An Administrator Through “wemailit-admins” Loses That Role When You Save\. People in the new group get it at their next sign-in\./,
    );
    type(group, "");
    expect(field(group)).toHaveAccessibleDescription(
      /With no group, single sign-on makes nobody an administrator\./,
    );
    save();
    await backOnPage();
    expect(
      within(screen.getByRole("region", { name: "Provider" })).getByText(
        "Example SSO makes nobody an administrator.",
      ),
    ).toBeVisible();
  });

  it("shows the server's field errors inline with a summary, and nothing is saved", async () => {
    const { fake } = await openForm();
    type("Client ID", "");
    type("Scopes", "email profile");
    type("Issuer Or Discovery URL", "http://login.example.test/realms/example");
    save();
    expect(await screen.findByText("3 fields need attention.")).toBeVisible();
    expect(screen.getByText("Enter the client id.")).toBeVisible();
    expect(screen.getByText("The address must start with https://.")).toBeVisible();
    expect(screen.getByText("The scopes must include openid.")).toBeVisible();
    expect(field("Client ID")).toHaveAttribute("aria-invalid", "true");
    expect(field("Client ID")).toHaveAccessibleDescription(/Enter the client id\./);
    // The first field in the form's order gets the focus.
    await waitFor(() => {
      expect(field("Client ID")).toHaveFocus();
    });
    expect(puts(fake)).toHaveLength(1);
    expect(puts(fake)[0]?.status).toBe(422);
  });

  it("checks an empty email claim and an empty new secret before asking the server", async () => {
    const { fake } = await openForm();
    type("Email Claim", " ");
    fireEvent.click(within(form()).getByRole("button", { name: "Replace Secret" }));
    const secret = await within(form()).findByLabelText("New Client Secret");
    await waitFor(() => {
      expect(secret).toHaveFocus();
    });
    save();
    expect(await screen.findByText("2 fields need attention.")).toBeVisible();
    expect(
      screen.getByText("Paste the new client secret, or choose Keep Current Secret."),
    ).toBeVisible();
    expect(
      screen.getByText("Enter the claim that holds the email address, such as email."),
    ).toBeVisible();
    await waitFor(() => {
      expect(secret).toHaveFocus();
    });
    expect(puts(fake)).toEqual([]);
  });

  it("saves a plain change without Confirm It Is You", async () => {
    const { fake } = await openForm({ people: "mixed" });
    type("Button Name", "Company SSO");
    save();
    await backOnPage();
    expect(
      await screen.findByText(/Company SSO saved\. Recorded in the audit log\./),
    ).toBeVisible();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(puts(fake)).toHaveLength(1);
    expect(puts(fake)[0]?.request).not.toHaveProperty("clientSecret");
    expect(screen.getByText(/Company SSO, shown on the sign-in page/)).toBeVisible();
  });

  it("refuses to save over a change someone else saved after the form opened", async () => {
    const { fake } = await openForm({ people: "mixed" });
    // Another administrator (here: another tab) renames the provider meanwhile.
    const page = await fake.admin.singleSignOn();
    const p = page.providers[0];
    if (!p) throw new Error("no provider");
    expect(
      await fake.admin.changeProvider(p.id, {
        type: p.type,
        buttonName: "Renamed Elsewhere",
        issuer: p.issuer,
        clientId: p.clientId,
        scopes: p.scopes,
        emailClaim: p.emailClaim,
        newPeople: p.newPeople,
        requireVerifiedEmail: p.requireVerifiedEmail,
        privateNetwork: p.privateNetwork,
        allowAdministrators: page.allowAdministrators,
      }),
    ).toMatchObject({ kind: "ok" });
    type("Button Name", "Company SSO");
    save();
    expect(
      await within(form()).findByText(
        /This provider was changed by someone else after you opened the form, so nothing was saved./,
      ),
    ).toBeVisible();
    expect(puts(fake).at(-1)).toMatchObject({ status: 409 });
    expect(puts(fake).at(-1)?.request).toMatchObject({ version: p.version });
    expect(screen.getByRole("heading", { level: 1, name: "Change Provider" })).toBeInTheDocument();
  });

  it("keeps the links when only the '/' at the end of the issuer changes", async () => {
    const { fake } = await openForm({ people: "mixed" });
    type("Issuer Or Discovery URL", `${ISSUER}/`);
    expect(
      await within(form()).findByText("Only the “/” at the end changed. Links stay."),
    ).toBeVisible();
    save();
    await backOnPage();
    expect(await screen.findByText(/Example SSO saved\./)).toBeVisible();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(puts(fake)).toHaveLength(1);
  });

  it("asks Confirm It Is You when who can get in changes, saying so before Save", async () => {
    const { fake } = await openForm({ people: "mixed" });
    fireEvent.click(
      within(form()).getByRole("radio", { name: "Only People An Administrator Has Added" }),
    );
    expect(
      await screen.findByText("Saving asks Confirm It Is You, because you changed who can get in."),
    ).toBeVisible();
    save();
    await confirmWithPassword();
    await backOnPage();
    expect(
      await screen.findByText(/Example SSO saved\. Recorded in the audit log\./),
    ).toBeVisible();
    // Two tries: the first answered "confirm it is you".
    expect(puts(fake).map((e) => e.status)).toEqual([403, 200]);
    expect(screen.getByText("Administrator Added Only")).toBeVisible();
    expect(screen.getByRole("button", { name: "Add Person" })).toBeVisible();
  });

  it("does not save when Confirm It Is You is cancelled", async () => {
    const { fake } = await openForm();
    fireEvent.click(
      within(form()).getByRole("checkbox", { name: "Require A Verified Email Address" }),
    );
    expect(
      await within(form()).findByText(
        /New people could then sign in with an address nobody checked/,
      ),
    ).toBeVisible();
    save();
    const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(screen.getByRole("heading", { level: 1, name: "Change Provider" })).toBeVisible();
    expect(puts(fake).map((e) => e.status)).toEqual([403]);
  });

  it("changes the issuer: the secret again, the warning with the real people, then proof", async () => {
    const { fake } = await openForm({ people: "mixed" });
    type("Issuer Or Discovery URL", "https://sso.example.test/realms/new");
    // What saving will do, from the server's dry run.
    expect(
      await within(form()).findByText("Changing the issuer removes all 3 links."),
    ).toBeVisible();
    expect(
      screen.getByText("Saving removes 3 links. You will see who before anything changes."),
    ).toBeVisible();
    expect(within(form()).getByText(/Changing the issuer cancels 1 re-link\./)).toBeVisible();

    // Without the secret the server refuses, on the secret.
    save();
    expect(await screen.findByText(/Enter the client secret again/)).toBeVisible();
    const replace = within(form()).getByRole("button", { name: "Replace Secret" });
    await waitFor(() => {
      expect(replace).toHaveFocus();
    });
    expect(replace).toHaveAccessibleDescription(/Enter the client secret again/);

    fireEvent.click(replace);
    const secret = await within(form()).findByLabelText("New Client Secret");
    expect(secret).toHaveAttribute("type", "password");
    fireEvent.click(within(form()).getByRole("button", { name: "Show Client Secret" }));
    expect(secret).toHaveAttribute("type", "text");
    fireEvent.click(within(form()).getByRole("button", { name: "Hide Client Secret" }));
    expect(secret).toHaveAttribute("type", "password");
    fireEvent.change(secret, { target: { value: "test-only-new-secret" } });
    save();

    const dialog = await screen.findByRole("dialog", {
      name: "Changing The Issuer Removes 3 Links",
    });
    const list = within(dialog).getByRole("list", { name: "People Who Lose Their Link" });
    expect(within(list).getAllByRole("listitem")).toHaveLength(3);
    expect(within(list).getByText("Lee Chen")).toBeVisible();
    expect(within(dialog).getByText(ISSUER)).toBeVisible();
    expect(within(dialog).getByText("https://sso.example.test/realms/new")).toBeVisible();
    await waitFor(() => {
      expect(within(dialog).getByRole("button", { name: "Cancel" })).toHaveFocus();
    });
    const go = within(dialog).getByRole("button", { name: "Change Provider" });
    expect(go).toBeDisabled();
    fireEvent.click(
      within(dialog).getByRole("checkbox", {
        name: "I Understand 3 People Will Need To Be Linked Again",
      }),
    );
    expect(go).toBeEnabled();
    // 422 (no secret), then 409 (not acknowledged): nothing was saved so far.
    expect(puts(fake).map((e) => e.status)).toEqual([422, 409]);
    fireEvent.click(go);
    await confirmWithPassword();
    await backOnPage();
    expect(
      await screen.findByText(
        /Example SSO saved and 3 links removed\. Recorded in the audit log\./,
      ),
    ).toBeVisible();
    expect(puts(fake).map((e) => e.status)).toEqual([422, 409, 403, 200]);
    expect(puts(fake)[3]?.request).toMatchObject({
      removeIdentityLinks: true,
      clientSecret: "test-only-new-secret",
    });
    // The secret never went to the dry run, and never comes back.
    for (const body of fake.sent(CHECK)) expect(JSON.stringify(body)).not.toContain("test-only");
    for (const e of fake.exchanges)
      expect(JSON.stringify(e.response)).not.toContain("test-only-new-secret");
    expect(
      screen.getByRole("region", { name: /cannot sign in until they are linked again/ }),
    ).toBeVisible();
  });

  it("keeps the form unsaved when the warning is cancelled", async () => {
    const { fake } = await openForm({ people: "mixed" });
    type("Client ID", "wemailit-2");
    expect(
      await within(form()).findByText("Changing the client id removes all 3 links."),
    ).toBeVisible();
    save();
    const dialog = await screen.findByRole("dialog", {
      name: "Changing The Client ID Removes 3 Links",
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(field("Client ID")).toHaveValue("wemailit-2");
    expect(puts(fake).map((e) => e.status)).toEqual([409]);
  });

  it("Keep Current Secret closes the new secret field", async () => {
    await openForm();
    fireEvent.click(within(form()).getByRole("button", { name: "Replace Secret" }));
    const secret = await within(form()).findByLabelText("New Client Secret");
    fireEvent.change(secret, { target: { value: "x" } });
    fireEvent.click(within(form()).getByRole("button", { name: "Keep Current Secret" }));
    const replace = await within(form()).findByRole("button", { name: "Replace Secret" });
    await waitFor(() => {
      expect(replace).toHaveFocus();
    });
    expect(within(form()).queryByLabelText("New Client Secret")).toBeNull();
  });

  it("removes the provider after the real people, the acknowledgement and proof", async () => {
    const { fake } = await openForm({ people: "mixed" });
    fireEvent.click(screen.getByRole("button", { name: "Remove Provider" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Remove Example SSO And Its 3 Links?",
    });
    const list = within(dialog).getByRole("list", { name: "People Who Lose Their Link" });
    expect(within(list).getAllByRole("listitem")).toHaveLength(3);
    expect(within(dialog).getByText("The re-link for Priya Nair is cancelled.")).toBeVisible();
    expect(
      within(dialog).getByText("Single sign-on is turned off, because this is the only provider."),
    ).toBeVisible();
    const remove = within(dialog).getByRole("button", { name: "Remove Provider" });
    expect(remove).toBeDisabled();
    fireEvent.click(
      within(dialog).getByRole("checkbox", { name: "I Understand 3 People Will Lose Their Link" }),
    );
    fireEvent.click(remove);
    await confirmWithPassword();
    await backOnPage();
    expect(
      await screen.findByText(
        /Example SSO removed\. 3 links removed and their sessions ended\. Nobody was deleted\./,
      ),
    ).toBeVisible();
    expect(screen.getByRole("heading", { name: "Single Sign-On Is Not Set Up" })).toBeVisible();
    // Asked first without agreeing; the links go only after the server named them, and
    // only for exactly the people the box was ticked for (the server compares).
    const sent = fake.sent(`${EDIT}/remove`) as {
      removeIdentityLinks: boolean;
      expectedLinkedPeople?: string[];
    }[];
    // The second was refused until Confirm It Is You, then sent again the same.
    expect(sent).toHaveLength(3);
    expect(sent[0]).toEqual({ removeIdentityLinks: false });
    expect(sent[2]).toEqual(sent[1]);
    expect(sent[1]?.removeIdentityLinks).toBe(true);
    expect([...(sent[1]?.expectedLinkedPeople ?? [])].sort()).toEqual(["u-lc", "u-mh", "u3"]);
  });

  it("does not remove links when someone links between the check and the removal", async () => {
    const { fake } = await openForm({ people: "mixed" });
    fireEvent.click(screen.getByRole("button", { name: "Remove Provider" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Remove Example SSO And Its 3 Links?",
    });
    fireEvent.click(
      within(dialog).getByRole("checkbox", { name: "I Understand 3 People Will Lose Their Link" }),
    );
    // Someone links after the dialog re-read who is linked, before the removal itself.
    const original = fake.admin.singleSignOn.bind(fake.admin);
    let reads = 0;
    fake.admin.singleSignOn = async () => {
      const page = await original();
      reads += 1;
      if (reads === 1) fake.linkSsoPerson("Jamie Ross");
      return page;
    };
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove Provider" }));
    expect(await within(dialog).findByText(/4 people are linked to Example SSO now/)).toBeVisible();
    expect(
      within(dialog).getByRole("checkbox", { name: "I Understand 4 People Will Lose Their Link" }),
    ).not.toBeChecked();
    const sent = fake.exchanges.filter((e) => e.path === `${EDIT}/remove`);
    expect(sent.map((e) => e.status)).toEqual([409, 409]);
    expect(screen.getByRole("dialog")).toBeVisible();
  });

  it("shows who is linked now when someone linked after the page loaded, and asks again", async () => {
    const { fake } = await openForm({ people: "mixed" });
    fireEvent.click(screen.getByRole("button", { name: "Remove Provider" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Remove Example SSO And Its 3 Links?",
    });
    fireEvent.click(
      within(dialog).getByRole("checkbox", { name: "I Understand 3 People Will Lose Their Link" }),
    );
    // Someone signs in with the provider while the dialog is open.
    fake.linkSsoPerson("Jamie Ross");
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove Provider" }));
    expect(
      await within(dialog).findByText(
        "4 people are linked to Example SSO now. Check who loses their link, then tick the box again.",
      ),
    ).toBeVisible();
    const list = within(dialog).getByRole("list", { name: "People Who Lose Their Link" });
    expect(within(list).getAllByRole("listitem")).toHaveLength(4);
    expect(within(list).getByText("Jamie Ross")).toBeVisible();
    expect(
      within(dialog).getByRole("heading", { name: "Remove Example SSO And Its 4 Links?" }),
    ).toBeVisible();
    const remove = within(dialog).getByRole("button", { name: "Remove Provider" });
    expect(remove).toBeDisabled();
    // Nothing was removed and no link was agreed to.
    expect(fake.sent(`${EDIT}/remove`)).toEqual([{ removeIdentityLinks: false }]);
    fireEvent.click(
      within(dialog).getByRole("checkbox", { name: "I Understand 4 People Will Lose Their Link" }),
    );
    fireEvent.click(remove);
    await confirmWithPassword();
    await backOnPage();
    expect(
      await screen.findByText(/Example SSO removed. 4 links removed and their sessions ended./),
    ).toBeVisible();
  });

  it("tells an administrator who signed in with the provider that removing it signs them out", async () => {
    const fake = new FakeServer({
      start: "signedIn",
      singleSignOn: { people: "after" },
      clock: () => Date.now() / 1000,
    });
    fake.sessionsFromSingleSignOn();
    render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
    fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
    fireEvent.click(
      within(screen.getByRole("menu", { name: "Account" })).getByRole("menuitem", {
        name: "Administration",
      }),
    );
    const nav = await screen.findByRole("navigation", { name: "Administration" });
    fireEvent.click(within(nav).getByRole("button", { name: "Single Sign-On" }));
    fireEvent.click(await screen.findByRole("button", { name: "Change Provider" }));
    fireEvent.click(await screen.findByRole("button", { name: "Remove Provider" }));
    const dialog = await screen.findByRole("dialog", { name: /^Remove Example SSO/ });
    expect(
      within(dialog).getByText("You are signed out too, because you signed in with Example SSO."),
    ).toBeVisible();
  });

  it("says why the provider cannot be removed when it is the only way to sign in", async () => {
    const fake = new FakeServer({
      start: "signedIn",
      singleSignOn: { people: "linked" },
      signIn: {
        local: false,
        mailbox: false,
        mailboxDomains: [],
        sso: [{ slug: "example-sso", buttonName: "Example SSO" }],
      },
      clock: () => Date.now() / 1000,
    });
    render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
    fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
    fireEvent.click(
      within(screen.getByRole("menu", { name: "Account" })).getByRole("menuitem", {
        name: "Administration",
      }),
    );
    const nav = await screen.findByRole("navigation", { name: "Administration" });
    fireEvent.click(within(nav).getByRole("button", { name: "Single Sign-On" }));
    fireEvent.click(await screen.findByRole("button", { name: "Change Provider" }));
    fireEvent.click(await screen.findByRole("button", { name: "Remove Provider" }));
    const dialog = await screen.findByRole("dialog", { name: /^Remove Example SSO/ });
    const ok = within(dialog).queryByRole("checkbox");
    if (ok) fireEvent.click(ok);
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove Provider" }));
    expect(
      await within(dialog).findByText(/Single sign-on is the only way to sign in that is on/),
    ).toBeVisible();
    expect(screen.getByRole("heading", { level: 1, name: "Change Provider" })).toBeInTheDocument();
  });

  it("works at phone width: no inline styles, stacking rules and row labels in place", async () => {
    await openForm({ people: "mixed" });
    // Strict CSP: nothing is styled inline.
    expect(document.querySelector("[style]")).toBeNull();
    // The two-column fields, the danger card and the dialog people list stack.
    expect(adminCss).toMatch(
      /@container card \(max-width: 560px\) \{[^}]*\.fields\.two \{\s*grid-template-columns: minmax\(0, 1fr\);/,
    );
    expect(adminCss).toMatch(
      /@media \(max-width: 600px\) \{\s*\.dlg-people\.two \{\s*grid-template-columns: minmax\(0, 1fr\);/,
    );
    fireEvent.click(within(form()).getByRole("button", { name: "Cancel" }));
    await backOnPage();
    expect(document.querySelector("[style]")).toBeNull();
    // Stacked people rows keep their label.
    const table = screen.getByRole("table", { name: "People" });
    for (const cell of table.querySelectorAll("tbody td:nth-child(3)"))
      expect(cell).toHaveAttribute("data-label", "Mail");
    for (const cell of table.querySelectorAll("tbody td:nth-child(4)"))
      expect(cell).toHaveAttribute("data-label", "Last Sign-In");
  });

  it("connects mailboxes automatically only after the tick and Confirm It Is You", async () => {
    const { fake } = await openForm();
    const card = screen.getByRole("region", { name: "Mail" });
    expect(within(card).getByRole("radio", { name: "Ask An Administrator" })).toBeChecked();
    fireEvent.click(within(card).getByRole("radio", { name: "Automatically" }));
    expect(within(card).getByText(/Whoever Has The Address Gets The Mailbox/)).toBeVisible();
    const button = within(form()).getByRole("button", { name: "Save" });
    expect(button).toBeDisabled();
    fireEvent.click(within(card).getByRole("checkbox"));
    expect(button).toBeEnabled();
    save();
    await confirmWithPassword();
    await backOnPage();
    expect(puts(fake).at(-1)?.request).toMatchObject({
      mailAccess: "automatic",
      mailAddressesTrusted: true,
    });
  });
});
