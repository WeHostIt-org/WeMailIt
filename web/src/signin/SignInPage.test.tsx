import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FAKE_MAILBOX, FAKE_USER, FakeServer, type FakeOptions } from "../api/fake.ts";
import type { LoginResult } from "../api/types.ts";
import { fakeWindow, restoreWindow } from "../test/media.ts";
import { engineOk } from "../test/renderApp.tsx";

afterEach(() => {
  vi.restoreAllMocks();
});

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
    await renderSignIn({ mailboxAvailable: false, ssoAvailable: false });
    expect(screen.getByRole("group", { name: "Account Type" })).toBeInTheDocument();
    // Mailbox Login is on but not available (no IMAP server), so WeMailIt Account is chosen.
    expect(screen.getByRole("button", { name: "WeMailIt Account" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    const sso = screen.getByRole("button", { name: "Sign In With Example SSO" });
    expect(sso).toHaveAttribute("aria-disabled", "true");
    expect(sso).toHaveAccessibleDescription("Not Available Yet");
    expect(screen.getByText(/Single sign-on is not finished on this server/)).toBeInTheDocument();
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
    await renderSignIn({ mailboxAvailable: false });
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
    fireEvent.click(screen.getByRole("button", { name: "WeMailIt Account" }));
    type("Password", FAKE_ADMIN.password);
    submit();
    // The administrator has no mailbox: the window says so instead of showing sample mail.
    expect(await screen.findByRole("heading", { name: "No Mailbox Yet" })).toBeInTheDocument();
    expect(screen.queryByText("Sample Data")).not.toBeInTheDocument();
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
    fireEvent.click(screen.getByRole("button", { name: "WeMailIt Account" }));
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
      mailboxAvailable: false,
    });
    // Only Mailbox Login is on, and it is not available (no IMAP server).
    expect(screen.queryByRole("group", { name: "Account Type" })).not.toBeInTheDocument();
    expect(screen.getByText("Mail Account sign-in is not available yet.")).toBeInTheDocument();
  });

  it("signs in with a Mail Account and reads the server's mail as text", async () => {
    const fake = await renderSignIn();
    type("Email Address", FAKE_MAILBOX.email);
    // The domain is a Mailbox Login domain, so Mail Account is chosen.
    expect(screen.getByRole("button", { name: "Mail Account" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    type("Password", "wrong password");
    submit();
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "The email address or mailbox password is not right.",
    );
    type("Password", FAKE_MAILBOX.password);
    submit();

    // Nothing is synced yet: the window says so, and the chip is the Sync button.
    expect(await screen.findByRole("heading", { name: "Not Synced Yet" })).toBeInTheDocument();
    expect(fake.sent("/auth/login").at(-1)).toEqual({
      email: FAKE_MAILBOX.email,
      password: FAKE_MAILBOX.password,
      method: "mailbox_login",
    });
    expect(screen.queryByText("Sample Data")).not.toBeInTheDocument();
    expect(screen.queryByText(/Sample Data · Not Synced/)).not.toBeInTheDocument();
    expect(screen.getByText(/Mail Synced by WeMailIt Server/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /^Sync Now\. Not Synced Yet/ }));
    const list = await screen.findByRole("listbox", { name: "Conversations" });
    expect(screen.getByRole("button", { name: /^Sync Now\. Synced · / })).toBeInTheDocument();
    expect(within(list).getByText("Welcome to the Test Mailbox")).toBeInTheDocument();

    // Bodies are text: markup in a message stays visible text, never elements.
    expect(await screen.findByText("<b>Tags stay text</b>")).toBeInTheDocument();
    expect(document.querySelector(".mail-body b")).toBeNull();
    // A message that is HTML only, where no frame document can be served (the fake), says
    // so instead of rendering it.
    expect(
      await screen.findByText(/formatted \(HTML\) only, and its formatting cannot be shown here/),
    ).toBeInTheDocument();
    expect(document.querySelector("iframe")).toBeNull();
    // The sync went out with the session's CSRF token, which the fake checks.
    expect(fake.exchanges.find((e) => e.path === "/mail/accounts/a1/sync")?.status).toBe(200);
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
    expect(screen.getByRole("button", { name: "Sign In With Company Login" })).not.toHaveAttribute(
      "aria-disabled",
    );
  });

  it("starts single sign-on with a full-page visit to the provider's start address", async () => {
    const fake = await renderSignIn();
    fireEvent.click(screen.getByRole("button", { name: "Sign In With Example SSO" }));
    expect(fake.navigations).toEqual(["/auth/oidc/example-sso/start"]);
  });

  it("shows a spinner in the button while the server checks, and says so aloud", async () => {
    const fake = await renderSignIn();
    let answer: (result: LoginResult) => void = () => undefined;
    const login = vi.spyOn(fake.auth, "login").mockReturnValue(
      new Promise<LoginResult>((resolve) => {
        answer = resolve;
      }),
    );
    type("Email Address", FAKE_USER.email);
    fireEvent.click(screen.getByRole("button", { name: "WeMailIt Account" }));
    type("Password", "wrong password");
    const status = within(form()).getByRole("status");
    expect(status).toHaveTextContent("");
    submit();
    const busy = within(form()).getByRole("button", { name: "Signing In…" });
    expect(busy).toBeDisabled();
    expect(busy).toHaveAttribute("aria-busy", "true");
    expect(form()).toHaveAttribute("aria-busy", "true");
    expect(busy.querySelector(".signin-spin")).not.toBeNull();
    expect(status).toHaveTextContent("Signing in.");
    // Pressing again (Enter in the field) sends nothing more.
    fireEvent.submit(form());
    expect(login).toHaveBeenCalledTimes(1);
    answer({ kind: "invalid" });
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "The email address or WeMailIt password is not right.",
    );
    const ready = within(form()).getByRole("button", { name: "Sign In" });
    expect(ready.querySelector(".signin-spin")).toBeNull();
    expect(ready).toHaveAttribute("aria-busy", "false");
    expect(status).toHaveTextContent("");
  });

  it("leaves the story panel out in a short window too", async () => {
    fakeWindow({ width: 1280, height: 500 });
    try {
      await renderSignIn();
      expect(
        screen.queryByRole("complementary", { name: "About WeMailIt" }),
      ).not.toBeInTheDocument();
      expect(document.querySelector("canvas")).toBeNull();
      const main = screen.getByRole("main", { name: "Sign In" });
      expect(within(main).getByText("Mail", { selector: ".signin-wordmark__mail" })).toBeVisible();
    } finally {
      restoreWindow();
    }
  });

  it("keeps the story panel in a wide window of ordinary height", async () => {
    fakeWindow({ width: 1280, height: 800 });
    try {
      await renderSignIn();
      expect(screen.getByRole("complementary", { name: "About WeMailIt" })).toBeInTheDocument();
    } finally {
      restoreWindow();
    }
  });

  it("shows the story panel and its field of points beside the form", async () => {
    await renderSignIn();
    const story = screen.getByRole("complementary", { name: "About WeMailIt" });
    expect(within(story).getByText("On Your Own Server.")).toBeInTheDocument();
    // The animated background is decorative.
    expect(story.querySelector("canvas")).toHaveAttribute("aria-hidden", "true");
    expect(screen.getByText("Welcome Back", { selector: ".signin-step" })).not.toHaveClass(
      "signin-step--warn",
    );
  });

  it("leaves the story panel and its animation out on a phone", async () => {
    fakeWindow({ width: 390, coarse: true });
    try {
      await renderSignIn();
      expect(
        screen.queryByRole("complementary", { name: "About WeMailIt" }),
      ).not.toBeInTheDocument();
      expect(document.querySelector("canvas")).toBeNull();
      // The wordmark moves above the form.
      const main = screen.getByRole("main", { name: "Sign In" });
      expect(within(main).getByText("Mail", { selector: ".signin-wordmark__mail" })).toBeVisible();
      // The form works as on a computer.
      expect(within(form()).getByLabelText("Email Address")).toBeInTheDocument();
    } finally {
      restoreWindow();
    }
  });

  it("says once that the provider's groups do not let someone in", async () => {
    window.history.replaceState(null, "", "/?sso=no_access");
    await renderSignIn();
    expect(screen.getByRole("alert")).toHaveTextContent(
      /You Do Not Have Access Yet\. .* signed you in, but your account there is not allowed to use WeMailIt/,
    );
    await waitFor(() => {
      expect(window.location.search).toBe("");
    });
  });

  it("says once that single sign-on did not work", async () => {
    window.history.replaceState(null, "", "/?sso=failed");
    await renderSignIn();
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Single sign-on did not work. Try again, or ask your administrator for help.",
    );
    // The address no longer says so: a reload does not repeat the message.
    await waitFor(() => {
      expect(window.location.search).toBe("");
    });
  });
});
