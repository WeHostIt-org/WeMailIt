import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { App } from "../App.tsx";
import {
  FAKE_ADMIN,
  FAKE_SSO_PROVIDER_ID,
  FakeServer,
  type FakeSingleSignOn,
} from "../api/fake.ts";
import type { SsoTestOutcome } from "../api/types.ts";
import { engineOk } from "../test/renderApp.tsx";

const PROVIDER = FAKE_SSO_PROVIDER_ID;

/** Signed in as the administrator, on Administration · Single Sign-On. */
async function openSingleSignOn(
  singleSignOn: FakeSingleSignOn = {},
  setup?: (fake: FakeServer) => void,
  ssoAvailable = true,
  ssoTest: SsoTestOutcome = "connected",
) {
  // The page counts days with the real clock, so the fake runs on it too.
  const fake = new FakeServer({
    start: "signedIn",
    singleSignOn,
    ssoAvailable,
    ssoTest,
    clock: () => Date.now() / 1000,
  });
  setup?.(fake);
  render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
  fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
  const menu = screen.getByRole("menu", { name: "Account" });
  fireEvent.click(within(menu).getByRole("menuitem", { name: "Administration" }));
  await screen.findByRole("heading", { level: 1, name: "People" });
  const nav = screen.getByRole("navigation", { name: "Administration" });
  fireEvent.click(within(nav).getByRole("button", { name: "Single Sign-On" }));
  const title = await screen.findByRole("heading", { level: 1, name: "Single Sign-On" });
  await screen.findByRole("heading", { name: "People" });
  return { fake, title, nav };
}

const people = () => screen.getByRole("table", { name: "People" });
const row = (name: string) => {
  const cell = within(people()).getByText(name);
  const tr = cell.closest("tr");
  if (!tr) throw new Error(`no row for ${name}`);
  return tr;
};
const notice = () => screen.queryByRole("region", { name: /cannot sign in until they are linked/ });

async function confirmWithPassword() {
  const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
  fireEvent.change(within(dialog).getByLabelText("Password"), {
    target: { value: FAKE_ADMIN.password },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Continue" }));
}

describe("administration: single sign-on", () => {
  it("says why nobody can sign in when the public address is not set", async () => {
    await openSingleSignOn({}, undefined, false);
    const provider = screen.getByRole("region", { name: "Provider" });
    expect(within(provider).getByText("Nobody can sign in with this provider yet.")).toBeVisible();
    expect(within(provider).getByText("WEMAILIT_PUBLIC_URL")).toBeVisible();
  });

  it("tests the saved provider and shows what was found", async () => {
    const { fake } = await openSingleSignOn();
    const provider = screen.getByRole("region", { name: "Provider" });
    const result = within(provider).getByRole("status", { name: "Test Result" });
    expect(result).toBeEmptyDOMElement();
    const button = within(provider).getByRole("button", { name: "Test Connection" });
    fireEvent.click(button);
    expect(result).toHaveTextContent("Testing the connection to sso.example.test…");
    expect(button).toHaveAttribute("aria-disabled", "true");
    // A second press while it runs does nothing.
    fireEvent.click(button);
    expect(await within(result).findByText("Connected.")).toBeVisible();
    expect(within(result).queryByText("This Server Needs Its Public Address.")).toBeNull();
    expect(button).toHaveAttribute("aria-disabled", "false");
    const test = `/admin/single-sign-on/providers/${PROVIDER}/test`;
    expect(fake.exchanges.filter((e) => e.path === test)).toHaveLength(1);
  });

  it("says what is wrong with the provider, in words for this page", async () => {
    await openSingleSignOn({}, undefined, false, "address_not_allowed");
    const provider = screen.getByRole("region", { name: "Provider" });
    fireEvent.click(within(provider).getByRole("button", { name: "Test Connection" }));
    const result = within(provider).getByRole("status", { name: "Test Result" });
    expect(await within(result).findByText("Address Not Allowed.")).toBeVisible();
    expect(result).toHaveTextContent(/turn on This Provider Is On A Private Network/);
    expect(result).not.toHaveTextContent(/finish setup/);
    expect(within(result).getByText("This Server Needs Its Public Address.")).toBeVisible();
  });

  it("shows the provider, never its secret, and opens Change Provider", async () => {
    const { fake, title, nav } = await openSingleSignOn({ people: "mixed" });
    await waitFor(() => {
      expect(title).toHaveFocus();
    });
    expect(within(nav).getByRole("button", { name: "Single Sign-On" })).toHaveAttribute(
      "aria-current",
      "page",
    );
    const provider = screen.getByRole("region", { name: "Provider" });
    expect(within(provider).getByText("https://login.example.test/realms/example")).toBeVisible();
    expect(within(provider).getByText("wemailit")).toBeVisible();
    expect(within(provider).getByText("Set")).toBeVisible();
    expect(within(provider).getByText("Never shown.")).toBeVisible();
    expect(within(provider).getByText("Create Automatically")).toBeVisible();
    expect(
      within(provider).getByText(
        "For administrators who are not in the group. A server setting, the same for every provider.",
      ),
    ).toBeVisible();
    expect(within(provider).getByText(/^Changed /)).toBeVisible();
    expect(within(provider).getByText("Private Network")).toBeVisible();
    // Nothing in the answer is a secret or a subject.
    const body = JSON.stringify(
      fake.exchanges.filter((e) => e.path === "/admin/single-sign-on").map((e) => e.response),
    );
    expect(body).not.toMatch(/secret"\s*:\s*"/i);
    expect(body).not.toMatch(/subject/i);
    const change = within(provider).getByRole("button", { name: /Change Provider/ });
    expect(change).not.toHaveAttribute("aria-disabled");
    fireEvent.click(change);
    const heading = await screen.findByRole("heading", { level: 1, name: "Change Provider" });
    await waitFor(() => {
      expect(heading).toHaveFocus();
    });
  });

  it("lists linked, allowed and not linked people with the right actions", async () => {
    await openSingleSignOn({ people: "mixed" });
    expect(screen.getByText("3 linked · 3 not linked · 1 may re-link")).toBeVisible();
    expect(within(row("Lee Chen")).getByText("Linked")).toBeVisible();
    expect(within(row("Lee Chen")).getByText(/^Re-linked /)).toBeVisible();
    // Re-linked yesterday: the tag shows for 7 days.
    expect(within(row("Lee Chen")).getByText("Re-Linked")).toBeVisible();
    expect(
      within(row("Lee Chen")).getByRole("button", { name: "Remove Link For Lee Chen" }),
    ).toBeEnabled();
    expect(
      within(row("Priya Nair")).getByText("Re-Link Allowed · expires in 6 days"),
    ).toBeVisible();
    expect(
      within(row("Priya Nair")).getByRole("button", { name: "Cancel Re-Link For Priya Nair" }),
    ).toBeEnabled();
    expect(within(row("Jamie Ross")).getByText("Not Linked")).toBeVisible();
    expect(
      within(row("Jamie Ross")).getByRole("button", { name: "Allow Re-Link For Jamie Ross" }),
    ).toBeEnabled();
    // An administrator while "Allow Administrators" is off: disabled, with the reason.
    const casey = within(row("Casey Ford")).getByRole("button", {
      name: "Allow Re-Link For Casey Ford",
    });
    expect(casey).toBeDisabled();
    expect(casey).toHaveAccessibleDescription("Administrators cannot use single sign-on here");
    // The notice while anyone is not linked.
    expect(notice()).not.toBeNull();
  });

  it("from a recovery sign-in only Allow Re-Link for a person who is not an administrator stays", async () => {
    await openSingleSignOn({ people: "mixed", allowAdministrators: true }, (fake) => {
      fake.sessionsFromRecovery();
    });
    const provider = screen.getByRole("region", { name: "Provider" });
    expect(within(provider).queryByRole("button", { name: /Change Provider/ })).toBeNull();
    expect(within(provider).queryByRole("button", { name: "Test Connection" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Add Person" })).toBeNull();
    expect(screen.queryByRole("button", { name: /Allow Re-Link For All/ })).toBeNull();
    expect(
      within(row("Lee Chen")).queryByRole("button", { name: "Remove Link For Lee Chen" }),
    ).toBeNull();
    // An administrator: never from the recovery sign-in, even with "Allow Administrators" on.
    const casey = within(row("Casey Ford")).getByRole("button", {
      name: "Allow Re-Link For Casey Ford",
    });
    expect(casey).toBeDisabled();
    expect(casey).toHaveAccessibleDescription("Not from the recovery sign-in.");
    // A person who is not an administrator can still be allowed.
    expect(
      within(row("Jamie Ross")).getByRole("button", { name: "Allow Re-Link For Jamie Ross" }),
    ).toBeEnabled();
  });

  it("asks Confirm It Is You before Allow Re-Link, then allows one person", async () => {
    const { fake } = await openSingleSignOn({ people: "mixed" });
    fireEvent.click(screen.getByRole("button", { name: "Allow Re-Link For Jamie Ross" }));
    await confirmWithPassword();
    const dialog = await screen.findByRole("dialog", { name: "Allow Jamie Ross To Re-Link?" });
    expect(within(dialog).getByText("jamie.ross@example.test")).toBeVisible();
    expect(within(dialog).getByText(/It expires after 7 days, on /)).toBeVisible();
    expect(within(dialog).getByText(/Only do this if you trust Example SSO/)).toBeVisible();
    // Nothing was allowed before the dialog's own button.
    expect(
      fake.sent(`/admin/single-sign-on/providers/${PROVIDER}/people/u-jr/allow-relink`),
    ).toEqual([]);
    fireEvent.click(within(dialog).getByRole("button", { name: "Allow Re-Link" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(
      await within(row("Jamie Ross")).findByText("Re-Link Allowed · expires in 7 days"),
    ).toBeVisible();
    expect(within(row("Jamie Ross")).getByText("Allowed by you today")).toBeVisible();
    const cancel = within(row("Jamie Ross")).getByRole("button", {
      name: "Cancel Re-Link For Jamie Ross",
    });
    await waitFor(() => {
      expect(cancel).toHaveFocus();
    });
    expect(
      await screen.findByText(/Jamie Ross can re-link through Example SSO until/),
    ).toBeVisible();
  });

  it("does nothing when Confirm It Is You is cancelled", async () => {
    const { fake } = await openSingleSignOn({ people: "mixed" });
    fireEvent.click(screen.getByRole("button", { name: "Allow Re-Link For Jamie Ross" }));
    const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(
      fake.sent(`/admin/single-sign-on/providers/${PROVIDER}/people/u-jr/allow-relink`),
    ).toEqual([]);
    expect(within(row("Jamie Ross")).getByText("Not Linked")).toBeVisible();
  });

  it("cancels a re-link without asking to confirm", async () => {
    await openSingleSignOn({ people: "mixed" });
    fireEvent.click(screen.getByRole("button", { name: "Cancel Re-Link For Priya Nair" }));
    expect(await within(row("Priya Nair")).findByText("Not Linked")).toBeVisible();
    expect(within(row("Priya Nair")).getByText("Re-link cancelled by you today")).toBeVisible();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(await screen.findByText(/Re-link cancelled for Priya Nair/)).toBeVisible();
  });

  it("allows everyone not linked at once, leaving the administrator out", async () => {
    const { fake } = await openSingleSignOn({ people: "after" });
    const n = notice();
    expect(n).not.toBeNull();
    expect(
      within(n as HTMLElement).getByText(/was changed today, which removed their links/),
    ).toBeVisible();
    // Go To People moves focus to the People card.
    fireEvent.click(within(n as HTMLElement).getByRole("button", { name: "Go To People" }));
    expect(screen.getByRole("heading", { name: "People" })).toHaveFocus();

    const bulk = screen.getByRole("button", { name: "Allow Re-Link For All Not Linked (6)" });
    expect(bulk).toHaveClass("btn-primary");
    expect(bulk).toHaveAccessibleDescription(/Casey Ford is left out: administrators/);
    fireEvent.click(bulk);
    await confirmWithPassword();
    const dialog = await screen.findByRole("dialog", { name: "Allow 6 People To Re-Link?" });
    const list = within(dialog).getByRole("list", { name: "People" });
    expect(within(list).getAllByRole("listitem")).toHaveLength(6);
    expect(within(list).queryByText("Casey Ford")).toBeNull();
    expect(within(dialog).getByText(/Casey Ford is left out/)).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Allow Re-Link" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(fake.sent(`/admin/single-sign-on/providers/${PROVIDER}/allow-relink-all`)).toHaveLength(
      1,
    );
    await waitFor(() => {
      expect(within(people()).getAllByText(/Re-Link Allowed/)).toHaveLength(6);
    });
    expect(within(row("Casey Ford")).getByText("Not Linked")).toBeVisible();
    expect(screen.getByRole("heading", { name: "People" })).toHaveFocus();
    // Casey is still not linked, so the notice stays.
    expect(notice()).not.toBeNull();
  });

  it("offers administrators while Allow Administrators is on", async () => {
    await openSingleSignOn({ people: "mixed", allowAdministrators: true });
    expect(
      within(row("Casey Ford")).getByRole("button", { name: "Allow Re-Link For Casey Ford" }),
    ).toBeEnabled();
    expect(
      screen.getByRole("button", { name: "Allow Re-Link For All Not Linked (3)" }),
    ).toBeVisible();
  });

  it("shows no notice and only Remove Link when everyone is linked", async () => {
    await openSingleSignOn({ people: "everyone" });
    expect(screen.getByText(/^\d+ linked$/)).toBeVisible();
    expect(notice()).toBeNull();
    const buttons = within(people()).getAllByRole("button");
    expect(buttons.length).toBeGreaterThan(0);
    for (const b of buttons) expect(b).toHaveTextContent("Remove Link");
    expect(screen.queryByRole("button", { name: /Allow Re-Link For All/ })).toBeNull();
    // Nobody was re-linked lately and this provider creates accounts automatically.
    expect(within(people()).queryByText("Re-Linked")).toBeNull();
    expect(screen.queryByRole("button", { name: "Add Person" })).toBeNull();
  });

  it("removes one person's link after Confirm It Is You", async () => {
    const { fake } = await openSingleSignOn({ people: "mixed" });
    const path = `/admin/single-sign-on/providers/${PROVIDER}/people/`;
    fireEvent.click(screen.getByRole("button", { name: "Remove Link For Lee Chen" }));
    await confirmWithPassword();
    const dialog = await screen.findByRole("dialog", { name: "Remove The Link For Lee Chen?" });
    expect(within(dialog).getByText(/Lee can no longer sign in with Example SSO/)).toBeVisible();
    expect(within(dialog).getByText("Their single sign-on sessions end now.")).toBeVisible();
    // Cancel is the safe default.
    await waitFor(() => {
      expect(within(dialog).getByRole("button", { name: "Cancel" })).toHaveFocus();
    });
    expect(
      fake.exchanges.filter((e) => e.path.startsWith(path) && e.path.endsWith("/remove-link")),
    ).toEqual([]);
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove Link" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(await within(row("Lee Chen")).findByText("Not Linked")).toBeVisible();
    expect(within(row("Lee Chen")).getByText("Link removed today")).toBeVisible();
    const allow = within(row("Lee Chen")).getByRole("button", {
      name: "Allow Re-Link For Lee Chen",
    });
    await waitFor(() => {
      expect(allow).toHaveFocus();
    });
    expect(
      await screen.findByText(/Link removed for Lee Chen\. Their single sign-on sessions ended/),
    ).toBeVisible();
  });

  it("removes no link when the Remove Link dialog is cancelled", async () => {
    const { fake } = await openSingleSignOn({ people: "mixed" });
    fireEvent.click(screen.getByRole("button", { name: "Remove Link For Lee Chen" }));
    await confirmWithPassword();
    const dialog = await screen.findByRole("dialog", { name: "Remove The Link For Lee Chen?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(fake.exchanges.filter((e) => e.path.endsWith("/remove-link"))).toEqual([]);
    expect(within(row("Lee Chen")).getByText("Linked")).toBeVisible();
  });

  it("adds a person, shows them until they sign in, and cancels them", async () => {
    const { fake } = await openSingleSignOn({
      people: "everyone",
      newPeople: "administrator_added_only",
      invitations: 1,
    });
    const provider = screen.getByRole("region", { name: "Provider" });
    expect(within(provider).getByText("Administrator Added Only")).toBeVisible();
    expect(screen.getByText(/ · 1 added, not signed in yet$/)).toBeVisible();
    expect(within(people()).getByText("Added · Not Signed In Yet")).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Add Person" }));
    await confirmWithPassword();
    const dialog = await screen.findByRole("dialog", { name: "Add A Person For Example SSO" });
    const name = within(dialog).getByLabelText("Name");
    await waitFor(() => {
      expect(name).toHaveFocus();
    });
    const email = within(dialog).getByLabelText("Email Address");
    // The server's errors, inline.
    fireEvent.click(within(dialog).getByRole("button", { name: "Add Person" }));
    expect(await within(dialog).findByText("Enter a name.")).toBeVisible();
    expect(name).toHaveAttribute("aria-invalid", "true");
    await waitFor(() => {
      expect(name).toHaveFocus();
    });
    fireEvent.change(name, { target: { value: "Morgan Diaz" } });
    fireEvent.change(email, { target: { value: "mórgan@example.test" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Add Person" }));
    expect(await within(dialog).findByText(/without accented letters/)).toBeVisible();
    expect(email).toHaveAccessibleDescription(/without accented letters/);
    fireEvent.change(email, { target: { value: FAKE_ADMIN.email } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Add Person" }));
    expect(await within(dialog).findByText(/Someone already has this address/)).toBeVisible();
    fireEvent.change(email, { target: { value: "morgan.diaz@example.test" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Add Person" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    const added = row("Morgan Diaz");
    expect(within(added).getByText("Added · Not Signed In Yet")).toBeVisible();
    expect(within(added).getByText("Expires in 7 days · Added by you today")).toBeVisible();
    const cancel = within(added).getByRole("button", { name: "Cancel Adding Morgan Diaz" });
    await waitFor(() => {
      expect(cancel).toHaveFocus();
    });
    expect(
      await screen.findByText(/Morgan Diaz can sign in once through Example SSO until/),
    ).toBeVisible();
    expect(screen.getByText(/ · 2 added, not signed in yet$/)).toBeVisible();

    // Cancel needs no proof.
    fireEvent.click(cancel);
    await waitFor(() => {
      expect(within(people()).queryByText("Morgan Diaz")).toBeNull();
    });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(
      await screen.findByText(/Invitation cancelled for Morgan Diaz\. Nobody was created/),
    ).toBeVisible();
    expect(fake.exchanges.filter((e) => e.path.endsWith("/cancel"))).toHaveLength(1);
  });

  it("goes back to Two-Step Verification from the side navigation", async () => {
    const { nav } = await openSingleSignOn();
    fireEvent.click(within(nav).getByRole("button", { name: "Two-Step Verification" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Two-Step Verification" }),
    ).toBeVisible();
  });

  it("shows who has mail and why not, and connects and disconnects a mailbox", async () => {
    const { fake } = await openSingleSignOn({ people: "mixed" }, (f) => {
      f.ssoMail.people.set("lee.chen@example.test", {
        state: "waiting",
        reason: "ask_an_administrator",
      });
    });
    expect(screen.getByRole("region", { name: "1 Person Is Waiting For Mail." })).toBeVisible();
    expect(within(row("Lee Chen")).getByText("Waiting For You")).toBeVisible();
    fireEvent.click(
      within(row("Lee Chen")).getByRole("button", { name: "Connect Mailbox For Lee Chen" }),
    );
    await confirmWithPassword();
    const connect = await screen.findByRole("dialog", {
      name: "Connect lee.chen@example.test To Lee Chen?",
    });
    expect(within(connect).getByText(/does not mark it as verified/)).toBeVisible();
    fireEvent.click(within(connect).getByRole("button", { name: "Connect Mailbox" }));
    expect(
      await screen.findByText(
        "Done: lee.chen@example.test is connected to Lee Chen. Recorded under Changes.",
      ),
    ).toBeVisible();
    expect(within(row("Lee Chen")).getByText("Connected")).toBeVisible();
    expect(
      within(row("Lee Chen")).getByText(`Connected by ${FAKE_ADMIN.name} today`, { exact: false }),
    ).toBeVisible();
    expect(screen.queryByRole("region", { name: /Waiting For Mail/ })).toBeNull();

    fireEvent.click(
      within(row("Lee Chen")).getByRole("button", { name: "Disconnect Mailbox Of Lee Chen" }),
    );
    const disconnect = await screen.findByRole("dialog", {
      name: "Disconnect lee.chen@example.test From Lee Chen?",
    });
    fireEvent.click(within(disconnect).getByRole("button", { name: "Disconnect Mailbox" }));
    await screen.findByText(
      "Done: lee.chen@example.test is disconnected from Lee Chen. Recorded under Changes.",
    );
    expect(within(row("Lee Chen")).getByText("Not Connected")).toBeVisible();
    expect(fake.ssoMail.people.get("lee.chen@example.test")?.by).toBe("administrator");
  });

  it("makes a person's own disconnect final", async () => {
    const { fake } = await openSingleSignOn({ people: "mixed" }, (f) => {
      f.ssoMail.people.set("lee.chen@example.test", {
        state: "disconnected",
        reason: "disconnected_by_person",
        by: "person",
        at: 1,
      });
    });
    const name = "Keep Mailbox Disconnected For Lee Chen";
    fireEvent.click(within(row("Lee Chen")).getByRole("button", { name }));
    await confirmWithPassword();
    const dialog = await screen.findByRole("dialog", {
      name: "Keep lee.chen@example.test Disconnected?",
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep Disconnected" }));
    await screen.findByText(/^Done: lee.chen@example.test is disconnected/);
    expect(fake.ssoMail.people.get("lee.chen@example.test")?.by).toBe("administrator");
    expect(within(row("Lee Chen")).queryByRole("button", { name })).toBeNull();
  });

  it("says when mailboxes cannot be connected, and opens Mailcow or the other person", async () => {
    await openSingleSignOn({ people: "mixed" }, (f) => {
      f.ssoMail.mailcow = "changes_off";
      f.ssoMail.people.set("lee.chen@example.test", { state: "waiting", reason: "changes_off" });
      f.ssoMail.people.set("morgan.hale@example.test", {
        state: "not_connected",
        reason: "belongs_to_other",
        other: { id: "u-pn", name: "Priya Nair" },
      });
    });
    const region = screen.getByRole("region", {
      name: "1 Person Has No Mail Because Mailcow Changes Are Off.",
    });
    expect(
      within(row("Lee Chen")).getByRole("button", { name: "Connect Mailbox For Lee Chen" }),
    ).toBeDisabled();
    expect(
      within(row("Morgan Hale")).getByText("The address belongs to Priya Nair in WeMailIt"),
    ).toBeVisible();
    expect(
      within(row("Morgan Hale")).getByRole("button", { name: "Open Priya Nair" }),
    ).toBeVisible();
    fireEvent.click(within(region).getByRole("button", { name: "Open Mailcow" }));
    await waitFor(() => {
      expect(screen.getByRole("heading", { level: 1, name: "Mailcow" })).toBeVisible();
    });
  });
});
