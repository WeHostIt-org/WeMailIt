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

const PROVIDER = FAKE_SSO_PROVIDER_ID;

/** Signed in as the administrator, on Administration · Single Sign-On. */
async function openSingleSignOn(singleSignOn: FakeSingleSignOn = {}) {
  // The page counts days with the real clock, so the fake runs on it too.
  const fake = new FakeServer({
    start: "signedIn",
    singleSignOn,
    clock: () => Date.now() / 1000,
  });
  render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
  fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
  const menu = screen.getByRole("menu", { name: "Account" });
  fireEvent.click(within(menu).getByRole("menuitem", { name: "Administration" }));
  await screen.findByRole("heading", { level: 1, name: "Two-Step Verification" });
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
  it("shows the provider read-only, never its secret, with Change Provider not available", async () => {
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
      within(provider).getByText("A server setting, the same for every provider."),
    ).toBeVisible();
    expect(within(provider).getByText(/^Changed /)).toBeVisible();
    const change = within(provider).getByRole("button", { name: /Change Provider/ });
    expect(change).toHaveAttribute("aria-disabled", "true");
    fireEvent.click(change);
    expect(screen.queryByRole("dialog")).toBeNull();
    // Nothing in the answer is a secret or a subject.
    const body = JSON.stringify(
      fake.exchanges.filter((e) => e.path === "/admin/single-sign-on").map((e) => e.response),
    );
    expect(body).not.toMatch(/secret"\s*:\s*"/i);
    expect(body).not.toMatch(/subject/i);
  });

  it("lists linked, allowed and not linked people with the right actions", async () => {
    await openSingleSignOn({ people: "mixed" });
    expect(
      screen.getByText(
        /7 people sign in with Example SSO · 3 cannot sign in until they are linked/,
      ),
    ).toBeVisible();
    expect(within(row("Lee Chen")).getByText("Linked")).toBeVisible();
    expect(within(row("Lee Chen")).getByText(/^Re-linked /)).toBeVisible();
    expect(within(row("Lee Chen")).queryByRole("button")).toBeNull();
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

  it("shows no notice and no actions when everyone is linked", async () => {
    await openSingleSignOn({ people: "everyone" });
    expect(screen.getByText(/sign in with Example SSO · all are linked/)).toBeVisible();
    expect(notice()).toBeNull();
    expect(within(people()).queryAllByRole("button")).toHaveLength(0);
    expect(screen.queryByRole("button", { name: /Allow Re-Link For All/ })).toBeNull();
  });

  it("goes back to Two-Step Verification from the side navigation", async () => {
    const { nav } = await openSingleSignOn();
    fireEvent.click(within(nav).getByRole("button", { name: "Two-Step Verification" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Two-Step Verification" }),
    ).toBeVisible();
  });
});
