import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FAKE_MAILBOX, FakeServer, type FakeOptions } from "../api/fake.ts";
import { engineOk } from "../test/renderApp.tsx";

async function renderSignIn(options: FakeOptions = {}) {
  const fake = new FakeServer({ start: "signedOut", ...options });
  render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
  await screen.findByRole("heading", { level: 1, name: "Sign In" });
  return fake;
}

const form = () => screen.getByRole("form", { name: "Sign In" });
const type = (label: string, value: string) => {
  fireEvent.change(within(form()).getByLabelText(label), { target: { value } });
};
const submit = () => {
  fireEvent.click(within(form()).getByRole("button", { name: "Sign In" }));
};

describe("sign-in page", () => {
  it("offers the account types and one button per provider", async () => {
    await renderSignIn();
    expect(screen.getByRole("group", { name: "Account Type" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Mail Account" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByRole("button", { name: "Sign In With Example SSO" })).toBeInTheDocument();
    expect(within(form()).getByLabelText("Email Address")).toHaveAttribute(
      "autocomplete",
      "username",
    );
    expect(within(form()).getByLabelText("Password")).toHaveAttribute(
      "autocomplete",
      "current-password",
    );
  });

  it("guesses the account type from the domain", async () => {
    await renderSignIn();
    type("Email Address", "someone@elsewhere.test");
    expect(screen.getByRole("button", { name: "WeMailIt Account" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByText(/Use your WeMailIt password. Not right\?/)).toBeInTheDocument();
    type("Email Address", "someone@example.test");
    expect(screen.getByText(/Mail account at example.test/)).toBeInTheDocument();
  });

  it("validates the form before asking the server", async () => {
    const fake = await renderSignIn();
    submit();
    expect(screen.getByText("Enter your email address.")).toBeInTheDocument();
    expect(within(form()).getByLabelText("Email Address")).toHaveFocus();
    expect(fake.calls.logins).toEqual([]);
  });

  it("signs in and opens the mail window, then signs out", async () => {
    const fake = await renderSignIn();
    fireEvent.click(screen.getByRole("button", { name: "WeMailIt Account" }));
    type("Email Address", FAKE_ADMIN.email);
    type("Password", FAKE_ADMIN.password);
    submit();
    expect(await screen.findByRole("listbox", { name: "Conversations" })).toBeInTheDocument();
    expect(fake.calls.logins).toEqual([{ kind: "local", email: FAKE_ADMIN.email }]);

    fireEvent.click(screen.getByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
    const menu = screen.getByRole("menu", { name: "Account" });
    expect(within(menu).getByText(FAKE_ADMIN.email)).toBeInTheDocument();
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Sign Out" }));
    expect(await screen.findByRole("heading", { level: 1, name: "Sign In" })).toBeInTheDocument();
    expect(fake.calls.logouts).toBe(1);
    expect(fake.session).toBeNull();
  });

  it("signs in with a mailbox", async () => {
    await renderSignIn();
    type("Email Address", FAKE_MAILBOX.email);
    type("Password", FAKE_MAILBOX.password);
    submit();
    expect(await screen.findByRole("listbox", { name: "Conversations" })).toBeInTheDocument();
  });

  it("says when the password is wrong, then throttles", async () => {
    await renderSignIn();
    type("Email Address", FAKE_MAILBOX.email);
    for (let i = 0; i < 4; i++) {
      type("Password", "wrong password");
      submit();
      expect(await screen.findByRole("alert")).toHaveTextContent(
        "The email address or mailbox password is not right.",
      );
      expect(within(form()).getByLabelText("Password")).toHaveValue("");
      // The cleared field does not also say "Enter your password.".
      expect(screen.queryByText("Enter your password.")).not.toBeInTheDocument();
    }
    type("Password", "wrong password");
    submit();
    expect(
      await screen.findByText(/Too many sign-in attempts. Wait 30 seconds/),
    ).toBeInTheDocument();
    expect(within(form()).getByRole("button", { name: "Sign In" })).toBeDisabled();
  });

  it("starts single sign-on and keeps unavailable methods inert", async () => {
    const fake = await renderSignIn({
      methods: {
        local: "on",
        mailbox: "notAvailable",
        mailboxDomains: [],
        sso: [
          { id: "example-sso", name: "Example SSO", available: true },
          { id: "later", name: "Later SSO", available: false },
        ],
      },
    });
    fireEvent.click(screen.getByRole("button", { name: "Sign In With Example SSO" }));
    expect(fake.calls.ssoStarted).toEqual(["example-sso"]);

    const later = screen.getByRole("button", { name: "Sign In With Later SSO" });
    expect(later).toHaveAttribute("aria-disabled", "true");
    expect(later).toHaveAccessibleDescription("Not Available Yet");
    fireEvent.click(later);
    expect(fake.calls.ssoStarted).toEqual(["example-sso"]);

    // Mailbox Login is on but not available yet: its Sign In does nothing.
    expect(screen.getByText("Mail Account sign-in is not available yet.")).toBeInTheDocument();
    expect(within(form()).getByRole("button", { name: "Sign In" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
  });

  it("shows only single sign-on when no form method is on", async () => {
    await renderSignIn({
      methods: {
        local: "off",
        mailbox: "off",
        mailboxDomains: [],
        sso: [{ id: "only", name: "Company Login", available: true }],
      },
    });
    expect(screen.queryByRole("form", { name: "Sign In" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Sign In With Company Login" })).toBeInTheDocument();
  });
});
