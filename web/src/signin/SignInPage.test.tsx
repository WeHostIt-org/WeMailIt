import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FAKE_USER, FakeServer, type FakeOptions } from "../api/fake.ts";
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
  it("offers what the server reports, with methods not available yet inert", async () => {
    await renderSignIn();
    expect(screen.getByRole("group", { name: "Account Type" })).toBeInTheDocument();
    // Mailbox Login is on but not available yet, so WeMailIt Account is chosen.
    expect(screen.getByRole("button", { name: "WeMailIt Account" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    const sso = screen.getByRole("button", { name: "Sign In With Example SSO" });
    expect(sso).toHaveAttribute("aria-disabled", "true");
    expect(sso).toHaveAccessibleDescription("Not Available Yet");
    expect(within(form()).getByLabelText("Email Address")).toHaveAttribute(
      "autocomplete",
      "username",
    );
    expect(within(form()).getByLabelText("Password")).toHaveAttribute(
      "autocomplete",
      "current-password",
    );

    fireEvent.click(screen.getByRole("button", { name: "Mail Account" }));
    expect(screen.getByText("Mail Account sign-in is not available yet.")).toBeInTheDocument();
    expect(within(form()).getByRole("button", { name: "Sign In" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
  });

  it("does not guess Mail Account while Mailbox Login is not available", async () => {
    await renderSignIn();
    type("Email Address", "someone@example.test");
    expect(screen.getByRole("button", { name: "WeMailIt Account" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByText("Use your WeMailIt password.")).toBeInTheDocument();
  });

  it("validates the form before asking the server", async () => {
    const fake = await renderSignIn();
    submit();
    expect(screen.getByText("Enter your email address.")).toBeInTheDocument();
    expect(within(form()).getByLabelText("Email Address")).toHaveFocus();
    expect(fake.sent("/auth/login")).toEqual([]);
  });

  it("signs in and opens the mail window, then signs out", async () => {
    const fake = await renderSignIn();
    type("Email Address", FAKE_ADMIN.email);
    type("Password", FAKE_ADMIN.password);
    submit();
    expect(await screen.findByRole("listbox", { name: "Conversations" })).toBeInTheDocument();
    expect(fake.sent("/auth/login")).toEqual([
      { email: FAKE_ADMIN.email, password: FAKE_ADMIN.password },
    ]);

    fireEvent.click(screen.getByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
    const menu = screen.getByRole("menu", { name: "Account" });
    expect(within(menu).getByText(FAKE_ADMIN.email)).toBeInTheDocument();
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Sign Out" }));
    expect(await screen.findByRole("heading", { level: 1, name: "Sign In" })).toBeInTheDocument();
    // Signing out sent the session's CSRF token, which the fake checks like the server.
    expect(fake.exchanges.find((e) => e.path === "/auth/logout")?.status).toBe(204);
    expect(fake.session).toBeNull();
  });

  it("says when the password is wrong, then throttles like the server", async () => {
    await renderSignIn();
    type("Email Address", FAKE_USER.email);
    // The server allows five failures; the fifth starts a 30-second lock.
    for (let i = 0; i < 5; i++) {
      type("Password", "wrong password");
      submit();
      expect(await screen.findByRole("alert")).toHaveTextContent(
        "The email address or WeMailIt password is not right.",
      );
      expect(within(form()).getByLabelText("Password")).toHaveValue("");
      // The cleared field does not also say "Enter your password.".
      expect(screen.queryByText("Enter your password.")).not.toBeInTheDocument();
    }
    type("Password", FAKE_USER.password);
    submit();
    expect(
      await screen.findByText(/Too many sign-in attempts. Wait 30 seconds/),
    ).toBeInTheDocument();
    expect(within(form()).getByRole("button", { name: "Sign In" })).toBeDisabled();
  });

  it("says when Local Accounts is off on the server", async () => {
    await renderSignIn({
      signIn: { local: false, mailbox: true, mailboxDomains: [], sso: [] },
    });
    // Only Mailbox Login is on, and it is not available yet.
    expect(screen.queryByRole("group", { name: "Account Type" })).not.toBeInTheDocument();
    expect(screen.getByText("Mail Account sign-in is not available yet.")).toBeInTheDocument();
  });

  it("shows only single sign-on when no form method is on", async () => {
    await renderSignIn({
      signIn: {
        local: false,
        mailbox: false,
        mailboxDomains: [],
        sso: [{ slug: "only", buttonName: "Company Login" }],
      },
    });
    expect(screen.queryByRole("form", { name: "Sign In" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Sign In With Company Login" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
  });
});
