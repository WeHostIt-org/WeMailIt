import { fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "../../App.tsx";
import { FAKE_SETUP_CODE, FakeServer, type FakeOptions } from "../../api/fake.ts";
import { engineOk } from "../../test/renderApp.tsx";

const ADMIN_PASSWORD = "correct horse battery";
const CLIENT_SECRET = "client-secret-value";
const API_KEY = "mailcow-api-key-value";

function renderSetup(options: FakeOptions = {}) {
  const fake = new FakeServer({ start: "setupRequired", ...options });
  render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} />);
  return fake;
}

const type = (label: string | RegExp, value: string) => {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
};
const click = (name: string | RegExp) => {
  fireEvent.click(screen.getByRole("button", { name }));
};
const heading = (name: string) => screen.findByRole("heading", { level: 1, name });
const stepButton = (name: RegExp) =>
  within(screen.getByRole("navigation", { name: "Setup Steps" })).getByRole("button", { name });

async function toAdmin() {
  await heading("Set Up This WeMailIt Server");
  type("Setup Code", FAKE_SETUP_CODE);
  click("Continue");
  await heading("Create The Administrator");
}

async function toMail() {
  await toAdmin();
  type("Full Name", "Ada Admin");
  type("Email Address", "ada@example.test");
  type("Password", ADMIN_PASSWORD);
  type("Confirm Password", ADMIN_PASSWORD);
  click("Continue");
  await heading("Connect Your Mail Server");
}

async function toMethods() {
  await toMail();
  type("Mailcow Host Name", "mail.example.test");
  type("Mailcow API Key (Optional)", API_KEY);
  click("Continue");
  await heading("Choose How People Sign In");
}

function fillProvider() {
  type("Button Name", "Example SSO");
  type("Issuer Or Discovery URL", "https://sso.example.test/application/o/wemailit/");
  type("Client ID", "wemailit");
  type("Client Secret", CLIENT_SECRET);
}

async function toReview() {
  await toMethods();
  fillProvider();
  click("Continue");
  await heading("Review And Finish");
}

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

describe("web setup: navigation", () => {
  it("starts on Welcome with later steps locked", async () => {
    renderSetup();
    expect(await heading("Set Up This WeMailIt Server")).toBeInTheDocument();
    expect(stepButton(/Welcome/)).toHaveAttribute("aria-current", "step");
    for (const name of [/Administrator/, /Mail Server/, /Sign-In Methods/, /Review/])
      expect(stepButton(name)).toBeDisabled();
    expect(screen.getByRole("button", { name: "Back" })).toBeDisabled();
    expect(screen.getByText("Step 1 Of 5 · Welcome")).toBeInTheDocument();
    // The order the owner decided: Mail Server before Sign-In Methods.
    const names = within(screen.getByRole("navigation", { name: "Setup Steps" }))
      .getAllByRole("button")
      .map((b) => b.querySelector(".step-name")?.textContent);
    expect(names).toEqual(["Welcome", "Administrator", "Mail Server", "Sign-In Methods", "Review"]);
  });

  it("moves focus to each step's heading and keeps values when going back", async () => {
    renderSetup();
    await toAdmin();
    expect(screen.getByRole("heading", { level: 1 })).toHaveFocus();
    type("Full Name", "Ada Admin");
    click("Back");
    expect(await heading("Set Up This WeMailIt Server")).toHaveFocus();
    expect(screen.getByLabelText("Setup Code")).toHaveValue(FAKE_SETUP_CODE);
    expect(stepButton(/Administrator/)).toBeEnabled();
    fireEvent.click(stepButton(/Administrator/));
    expect(await heading("Create The Administrator")).toBeInTheDocument();
    expect(screen.getByLabelText("Full Name")).toHaveValue("Ada Admin");
    expect(stepButton(/Welcome/)).toHaveAttribute("data-state", "done");
  });

  it("skips the mail server step", async () => {
    renderSetup();
    await toMail();
    click("Skip This Step");
    await heading("Choose How People Sign In");
    expect(stepButton(/Mail Server/)).toHaveTextContent("Skipped");
    expect(screen.getByText("Not set: the Mail Server step was skipped.")).toBeInTheDocument();
  });
});

describe("web setup: validation", () => {
  it("requires the Setup Code and focuses the field", async () => {
    renderSetup();
    await heading("Set Up This WeMailIt Server");
    click("Continue");
    const field = screen.getByLabelText("Setup Code");
    expect(field).toHaveAttribute("aria-invalid", "true");
    expect(field).toHaveFocus();
    expect(field).toHaveAccessibleDescription(
      /Enter the Setup Code from the server log to continue./,
    );
  });

  it("shows the server's answer for a wrong Setup Code", async () => {
    const fake = renderSetup();
    await heading("Set Up This WeMailIt Server");
    type("Setup Code", "WRONG-CODE-0000");
    click("Continue");
    expect(await screen.findByText(/That Setup Code is not right/)).toBeInTheDocument();
    expect(screen.getByLabelText("Setup Code")).toHaveFocus();
    expect(fake.sent("/setup/session")).toEqual([{ setupCode: "WRONG-CODE-0000" }]);
    type("Setup Code", "WRONG-CODE-0001");
    expect(screen.queryByText(/That Setup Code is not right/)).not.toBeInTheDocument();
  });

  it("checks every administrator rule", async () => {
    renderSetup();
    await toAdmin();
    click("Continue");
    expect(screen.getByText("Enter the administrator's full name.")).toBeInTheDocument();
    expect(screen.getByText("Enter the administrator's email address.")).toBeInTheDocument();
    expect(screen.getByText("Enter a password.")).toBeInTheDocument();
    expect(screen.getByLabelText("Full Name")).toHaveFocus();

    type("Email Address", "ada@");
    expect(screen.getByText(/Enter a full email address/)).toBeInTheDocument();
    type("Password", "short");
    expect(screen.getByText("Use at least 12 characters.")).toBeInTheDocument();
    expect(screen.getByText("Strength: Too Weak (5 Of 12 Characters)")).toBeInTheDocument();
    type("Confirm Password", "other");
    expect(screen.getByText("The passwords do not match.")).toBeInTheDocument();
    type("Password", ADMIN_PASSWORD);
    expect(screen.getByText("Strength: Strong")).toBeInTheDocument();
  });

  it("requires a Mailcow host, or IMAP and SMTP hosts", async () => {
    renderSetup();
    await toMail();
    click("Continue");
    expect(screen.getByLabelText("Mailcow Host Name")).toHaveFocus();
    expect(screen.getByText("Enter the host name of your Mailcow server.")).toBeInTheDocument();
    fireEvent.click(screen.getByLabelText(/Use A Different Mail Server/));
    click("Continue");
    expect(screen.getByText("Enter the IMAP host name.")).toBeInTheDocument();
    expect(screen.getByText("Enter the SMTP host name.")).toBeInTheDocument();
    expect(screen.getByLabelText("IMAP Host")).toHaveFocus();
  });

  it("requires the provider fields before continuing", async () => {
    renderSetup();
    await toMethods();
    click("Continue");
    expect(screen.getByText("Enter a button name.")).toBeInTheDocument();
    expect(screen.getByText("Enter the issuer URL.")).toBeInTheDocument();
    expect(screen.getByText("Enter the client ID.")).toBeInTheDocument();
    expect(screen.getByText("Paste the client secret from your provider.")).toBeInTheDocument();
    expect(screen.getByLabelText("Button Name")).toHaveFocus();
  });
});

describe("web setup: sign-in methods", () => {
  it("keeps at least one method on", async () => {
    renderSetup();
    await toMethods();
    const local = screen.getByRole("switch", { name: "Local Accounts" });
    const mailbox = screen.getByRole("switch", { name: "Mailbox Login" });
    const sso = screen.getByRole("switch", { name: "Single Sign-On" });
    fireEvent.click(local);
    fireEvent.click(mailbox);
    expect(screen.getByText("1 of 3 methods on. At least one is required.")).toBeInTheDocument();
    expect(stepButton(/Sign-In Methods/)).toHaveTextContent("1 Of 3 On");
    fireEvent.click(sso);
    expect(sso).toHaveAttribute("aria-checked", "true");
    expect(screen.getByRole("alert")).toHaveTextContent(
      "At least one sign-in method must stay on.",
    );
    fireEvent.click(local);
    expect(local).toHaveAttribute("aria-checked", "true");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("refers Mailbox Login to the mail server entered before", async () => {
    renderSetup();
    await toMethods();
    expect(screen.getByLabelText("Same As The Mail Server Step")).toHaveAccessibleDescription(
      "Currently mail.example.test, checked over IMAP on port 993 with TLS.",
    );
  });

  it("adds and removes providers and domains", async () => {
    renderSetup();
    await toMethods();
    expect(screen.queryByRole("button", { name: /^Remove/ })).not.toBeInTheDocument();
    click("Add Another Provider");
    expect(screen.getAllByLabelText("Button Name")).toHaveLength(2);
    expect(screen.getAllByLabelText("Button Name")[1]).toHaveFocus();
    const second = screen.getAllByLabelText("Button Name")[1];
    if (second) fireEvent.change(second, { target: { value: "Second Login" } });
    expect(screen.getByDisplayValue(/auth\/oidc\/second-login\/callback$/)).toBeInTheDocument();
    click("Remove Second Login");
    expect(screen.getAllByLabelText("Button Name")).toHaveLength(1);

    type("Add A Domain", "not a domain");
    click("Add Domain");
    expect(screen.getByText(/Enter a domain such as example.com/)).toBeInTheDocument();
    type("Add A Domain", "@Example.TEST");
    click("Add Domain");
    expect(screen.getByText("example.test")).toBeInTheDocument();
    click("Remove example.test");
    expect(screen.queryByText("example.test")).not.toBeInTheDocument();
  });

  it("reports honestly when testing a provider is not available yet", async () => {
    const fake = renderSetup();
    await toMethods();
    click("Test Connection");
    expect(await screen.findByText(/Enter the issuer URL first/)).toBeInTheDocument();
    fillProvider();
    click("Test Connection");
    expect(await screen.findByText("Testing Is Not Available Yet.")).toBeInTheDocument();
    expect(fake.sent("/setup/sso/test")).toEqual([
      { type: "authentik", issuer: "https://sso.example.test/application/o/wemailit/" },
    ]);
  });

  it("shows the server's message for an issuer it refuses", async () => {
    renderSetup();
    await toMethods();
    type("Issuer Or Discovery URL", "http://sso.example.test");
    click("Test Connection");
    expect(await screen.findByText("Check The Issuer.")).toBeInTheDocument();
    expect(screen.getByText(/full https:\/\/ address/)).toBeInTheDocument();
  });
});

describe("web setup: mail server detection", () => {
  it("is honest when detection is not available yet", async () => {
    renderSetup();
    await toMail();
    type("Mailcow Host Name", "mail.example.test");
    click("Detect Settings");
    expect(await screen.findByText("Detection Is Not Available Yet.")).toBeInTheDocument();
  });

  it("shows the server's message for a host it refuses", async () => {
    const fake = renderSetup();
    await toMail();
    type("Mailcow Host Name", "https://not a host/");
    click("Detect Settings");
    expect(await screen.findByText("Check The Host Name.")).toBeInTheDocument();
    expect(fake.sent("/setup/mail-server/detect")).toEqual([{ host: "not a host" }]);
  });
});

describe("web setup: private network", () => {
  const PRIVATE = "This Mail Server Is On A Private Network";

  it("is off by default and explains when to tick it", async () => {
    renderSetup();
    await toMail();
    const box = screen.getByRole("checkbox", { name: PRIVATE });
    expect(box).not.toBeChecked();
    expect(box).toHaveAccessibleDescription(/same private network as WeMailIt/);
    fireEvent.click(screen.getByLabelText(/Use A Different Mail Server/));
    expect(screen.getByRole("checkbox", { name: PRIVATE })).not.toBeChecked();
  });

  it("sends false when left unticked and shows No on the Review step", async () => {
    const fake = renderSetup();
    await toReview();
    const mail = screen.getByRole("region", { name: "3 Mail Server" });
    expect(within(mail).getByText("Private Network")).toBeInTheDocument();
    expect(within(mail).getByText("No")).toBeInTheDocument();
    click("Finish Setup");
    await heading("Setup Is Complete");
    expect(fake.sent("/setup/complete")[0]).toMatchObject({
      mailServer: { kind: "mailcow", privateNetwork: false },
    });
  });

  it("carries a ticked box to the Review step and the setup request", async () => {
    const fake = renderSetup();
    await toMail();
    fireEvent.click(screen.getByRole("checkbox", { name: PRIVATE }));
    type("Mailcow Host Name", "mail.example.test");
    click("Continue");
    await heading("Choose How People Sign In");
    fillProvider();
    click("Continue");
    await heading("Review And Finish");
    const mail = screen.getByRole("region", { name: "3 Mail Server" });
    expect(
      within(mail).getByText("Yes, private addresses allowed for this server"),
    ).toBeInTheDocument();
    click("Finish Setup");
    await heading("Setup Is Complete");
    expect(fake.sent("/setup/complete")[0]).toMatchObject({
      mailServer: { kind: "mailcow", host: "mail.example.test", privateNetwork: true },
    });
  });
});

describe("web setup: review and finish", () => {
  it("summarises the choices and previews the sign-in page", async () => {
    renderSetup();
    await toReview();
    expect(screen.queryByText(/Need(s)? Attention/)).not.toBeInTheDocument();
    const admin = screen.getByRole("region", { name: "2 Administrator" });
    expect(within(admin).getByText("ada@example.test")).toBeInTheDocument();
    expect(within(admin).getByText("Set")).toBeInTheDocument();
    const mail = screen.getByRole("region", { name: "3 Mail Server" });
    expect(within(mail).getByText("mail.example.test")).toBeInTheDocument();
    expect(within(mail).getByText("Added")).toBeInTheDocument();
    const preview = screen.getByRole("complementary", { name: "Sign-In Page Preview" });
    expect(
      within(preview).getByRole("button", { name: "Sign In With Example SSO" }),
    ).toBeInTheDocument();
    expect(within(preview).getByRole("button", { name: "Mail Account" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Finish Setup" })).toBeEnabled();
  });

  it("lists things that need attention, links to them and blocks Finish", async () => {
    renderSetup();
    await toReview();
    click("Edit Administrator");
    await heading("Create The Administrator");
    type("Confirm Password", "something else entirely");
    fireEvent.click(stepButton(/Review/));
    await heading("Review And Finish");
    expect(screen.getByText("1 Thing Needs Attention")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Finish Setup" })).toBeDisabled();
    click(/^Fix: Administrator password/);
    expect(await heading("Create The Administrator")).toHaveFocus();
    type("Confirm Password", ADMIN_PASSWORD);
    fireEvent.click(stepButton(/Review/));
    await heading("Review And Finish");
    expect(screen.getByRole("button", { name: "Finish Setup" })).toBeEnabled();
  });

  it("asks for the set-up the administrator chose, even when two-step verification is optional", async () => {
    const fake = renderSetup();
    await toReview();
    fireEvent.click(stepButton(/Sign-In Methods/));
    await heading("Choose How People Sign In");
    fireEvent.click(screen.getByLabelText("Optional For Everyone"));
    fireEvent.click(stepButton(/Review/));
    await heading("Review And Finish");
    click("Finish Setup");
    expect(await heading("Setup Is Complete")).toHaveFocus();
    expect(fake.session).toBeNull();
    expect(fake.pendingSignIn).toBe(true);
    click("Open WeMailIt");
    expect(await heading("Set Up Two-Step Verification")).toHaveFocus();
    expect(screen.getByText("You chose this during setup.")).toBeInTheDocument();
    // Sign Out ends the pending sign-in and returns to the sign-in page.
    click("Sign Out");
    expect(await heading("Sign In")).toBeInTheDocument();
    expect(fake.pendingSignIn).toBe(false);
  });

  it("sends the setup to the server; the administrator then sets up two-step verification", async () => {
    const fake = renderSetup();
    await toReview();
    click("Finish Setup");
    expect(await heading("Setup Is Complete")).toHaveFocus();
    const sent = fake.sent("/setup/complete");
    expect(sent).toHaveLength(1);
    expect(sent[0]).toMatchObject({
      general: { language: "en-US", theme: "system" },
      administrator: {
        name: "Ada Admin",
        email: "ada@example.test",
        password: ADMIN_PASSWORD,
        twoStepAtFirstSignIn: true,
      },
      mailServer: { kind: "mailcow", host: "mail.example.test", apiKey: API_KEY },
      signInMethods: {
        localAccounts: { enabled: true, twoStepPolicy: "administrators_only" },
        mailboxLogin: { enabled: true, server: "mail_server", allowedDomains: [] },
        singleSignOn: {
          enabled: true,
          providers: [
            expect.objectContaining({
              type: "authentik",
              buttonName: "Example SSO",
              clientSecret: CLIENT_SECRET,
            }),
          ],
        },
      },
    });
    // Steps are locked after setup is saved.
    expect(stepButton(/Review/)).toBeDisabled();
    // Required for administrators: no session yet, only the pending sign-in.
    expect(fake.session).toBeNull();
    expect(fake.pendingSignIn).toBe(true);
    expect(screen.getByText(/Next you set up two-step verification/)).toBeInTheDocument();

    click("Open WeMailIt");
    expect(await heading("Set Up Two-Step Verification")).toHaveFocus();
    expect(
      screen.getByText(/requires two-step verification for administrators/),
    ).toBeInTheDocument();
    type("6-Digit Code", fake.codeFor("ada@example.test", { setup: true }));
    click("Verify Code");
    expect(await heading("Save Your Recovery Codes")).toHaveFocus();
    fireEvent.click(screen.getByLabelText("I Have Saved These Codes"));
    click("Continue");
    expect(await heading("Two-Step Verification Is On")).toHaveFocus();
    expect(fake.session?.email).toBe("ada@example.test");
    click("Continue To Mail");
    expect(await screen.findByRole("heading", { name: "No Mailbox Yet" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Account: Ada Admin" })).toBeInTheDocument();
  });

  it("shows the server's field errors on the step and field that fix them", async () => {
    renderSetup({
      rejectComplete: [
        { field: "administrator.password", code: "policy", message: "The server says no." },
      ],
    });
    await toReview();
    click("Finish Setup");
    expect(await heading("Create The Administrator")).toBeInTheDocument();
    const password = screen.getByLabelText("Password");
    expect(password).toHaveFocus();
    expect(password).toHaveAccessibleDescription(/The server says no./);
    fireEvent.click(stepButton(/Review/));
    await heading("Review And Finish");
    expect(screen.getByText(/Administrator: The server says no./)).toBeInTheDocument();
    click("Fix: The server says no.");
    await heading("Create The Administrator");
    type("Password", `${ADMIN_PASSWORD}!`);
    expect(screen.queryByText("The server says no.")).not.toBeInTheDocument();
  });

  it("explains when the setup session has ended", async () => {
    renderSetup({ expireSetupSession: true });
    await toReview();
    click("Finish Setup");
    expect(await screen.findByText("Setup Was Not Saved.")).toBeInTheDocument();
    expect(screen.getByText(/The setup session has ended/)).toBeInTheDocument();
    expect(screen.getByText("1 Thing Needs Attention")).toBeInTheDocument();
  });
});

describe("web setup: secrets", () => {
  it("never writes secrets to storage, the URL or the console", async () => {
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const logs = [
      vi.spyOn(console, "log"),
      vi.spyOn(console, "info"),
      vi.spyOn(console, "warn"),
      vi.spyOn(console, "error"),
      vi.spyOn(console, "debug"),
    ];
    renderSetup();
    await toReview();
    click("Finish Setup");
    await heading("Setup Is Complete");

    const secrets = [FAKE_SETUP_CODE, ADMIN_PASSWORD, CLIENT_SECRET, API_KEY];
    const written = setItem.mock.calls.map((c) => c.join("="));
    const stored = [localStorage, sessionStorage].flatMap((s) =>
      Object.keys(s).map((k) => `${k}=${s.getItem(k) ?? ""}`),
    );
    const logged = logs.flatMap((spy) => spy.mock.calls.map((c) => c.map(String).join(" ")));
    for (const secret of secrets) {
      for (const text of [...written, ...stored, ...logged, window.location.href, document.cookie])
        expect(text).not.toContain(secret);
    }
    // The completion screen keeps no secret in the page either.
    for (const secret of secrets) expect(document.body.innerHTML).not.toContain(secret);
  });
});
