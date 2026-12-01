import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { ClientsContext } from "../api/clientsContext.ts";
import { FAKE_ADMIN, FakeServer, type FakeOptions } from "../api/fake.ts";
import { engineOk } from "../test/renderApp.tsx";
import { ssoReturnOf, type SsoReturn } from "./ownPages.ts";
import { SignInMethodsPage } from "./SignInMethodsPage.tsx";

const ALLOW_ADMINS: FakeOptions = { singleSignOn: { allowAdministrators: true } };

/** The page alone, signed in as the administrator, with a fake browser navigation. */
async function renderPage(
  options: FakeOptions = ALLOW_ADMINS,
  returned: SsoReturn | null = null,
  linked = false,
) {
  const fake = new FakeServer({ start: "signedIn", ...options });
  if (linked) fake.linksState.ssoLinks.set(FAKE_ADMIN.email, new Set(["example-sso"]));
  // As App does first: the session (and its CSRF token) before any change.
  await fake.auth.getSession();
  const navigate = vi.fn<(url: string) => void>();
  const toast = vi.fn<(message: string) => void>();
  render(
    <ClientsContext.Provider value={fake}>
      <SignInMethodsPage toast={toast} navigate={navigate} returned={returned} />
    </ClientsContext.Provider>,
  );
  return { fake, navigate, toast };
}

const provider = () => screen.getByRole("region", { name: /^Single Sign-On · Example SSO/ });

describe("settings: sign-in methods", () => {
  afterEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("reads the return address of the provider, never an address in it", () => {
    expect(ssoReturnOf("?sso=linked")).toEqual({ outcome: "linked", why: "failed" });
    expect(ssoReturnOf("?sso=link_failed&why=mismatch")).toEqual({
      outcome: "link_failed",
      why: "mismatch",
    });
    expect(ssoReturnOf("?sso=link_failed&why=whatever")).toEqual({
      outcome: "link_failed",
      why: "failed",
    });
    expect(ssoReturnOf("?other=1")).toBeNull();
  });

  it("opens from Account Security and shows every way to sign in", async () => {
    const fake = new FakeServer({ start: "signedIn", ...ALLOW_ADMINS });
    render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
    fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
    fireEvent.click(
      within(screen.getByRole("menu", { name: "Account" })).getByRole("menuitem", {
        name: "Account Security",
      }),
    );
    const nav = await screen.findByRole("navigation", { name: "Your Settings" });
    fireEvent.click(within(nav).getByRole("button", { name: "Sign-In Methods" }));
    await screen.findByRole("heading", { level: 1, name: "Sign-In Methods" });
    expect(await screen.findByRole("region", { name: /^WeMailIt Password/ })).toHaveTextContent(
      "On",
    );
    expect(screen.getByRole("region", { name: /^Mail Account/ })).toHaveTextContent("Not Linked");
    expect(provider()).toHaveTextContent(`Its address must be ${FAKE_ADMIN.email}`);
  });

  it("links after Confirm It Is You and sends the browser to the provider", async () => {
    const { fake, navigate } = await renderPage();
    fireEvent.click(
      await within(await screen.findByRole("region", { name: /^Single Sign-On/ })).findByRole(
        "button",
        { name: "Link Example SSO" },
      ),
    );
    const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    expect(navigate).not.toHaveBeenCalled();
    fireEvent.change(within(dialog).getByLabelText("Password"), {
      target: { value: FAKE_ADMIN.password },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Continue" }));
    await waitFor(() => {
      expect(navigate).toHaveBeenCalledWith("/settings/sign-in-methods?sso=linked");
    });
    expect(fake.linksState.audit.map((a) => a.action)).toEqual(["sso.self_linked"]);
  });

  it("says once that the link worked when the provider sends the browser back", async () => {
    const { toast } = await renderPage(ALLOW_ADMINS, { outcome: "linked", why: "failed" }, true);
    await waitFor(() => {
      expect(toast).toHaveBeenCalledWith(
        "Example SSO Linked. You can now use Sign In With Example SSO.",
      );
    });
    expect(toast).toHaveBeenCalledTimes(1);
    expect(within(provider()).getByText("Linked")).toBeVisible();
  });

  it("explains a refused link without naming the provider's address", async () => {
    await renderPage(ALLOW_ADMINS, { outcome: "link_failed", why: "mismatch" });
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/Address Differs\./);
    expect(alert).toHaveTextContent(`did not confirm the address ${FAKE_ADMIN.email}`);
    expect(alert).toHaveTextContent(/Nothing was changed/);
  });

  it("does not offer the link to administrators unless they are allowed", async () => {
    await renderPage({});
    await screen.findByRole("region", { name: /^Single Sign-On/ });
    expect(provider()).toHaveTextContent(/Administrators Do Not Use Single Sign-On/);
    expect(within(provider()).queryByRole("button")).toBeNull();
  });

  it("refuses to unlink the only way in, and unlinks otherwise", async () => {
    const { fake, toast } = await renderPage(
      {
        ...ALLOW_ADMINS,
        signIn: {
          local: false,
          mailbox: false,
          mailboxDomains: [],
          sso: [{ slug: "example-sso", buttonName: "Example SSO" }],
        },
      },
      null,
      true,
    );
    await screen.findByRole("region", { name: /^Single Sign-On/ });
    fireEvent.click(await within(provider()).findByRole("button", { name: "Unlink" }));
    let dialog = await screen.findByRole("dialog", { name: "Unlink Example SSO?" });
    expect(within(dialog).getByText(/Sessions signed in with it end now/)).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Unlink Example SSO" }));
    expect(await within(dialog).findByText(/This is your only way to sign in/)).toBeVisible();
    expect(fake.linksState.ssoLinks.get(FAKE_ADMIN.email)?.has("example-sso")).toBe(true);
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));

    // With password sign-in on again, the same unlink goes through.
    fake.signIn.local = true;
    fireEvent.click(within(provider()).getByRole("button", { name: "Unlink" }));
    dialog = await screen.findByRole("dialog", { name: "Unlink Example SSO?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Unlink Example SSO" }));
    await waitFor(() => {
      expect(toast).toHaveBeenCalledWith("Example SSO Unlinked.");
    });
    expect(fake.linksState.audit.map((a) => a.action)).toEqual(["sso.self_unlinked"]);
  });
});
