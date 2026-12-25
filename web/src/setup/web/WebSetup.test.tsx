import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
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
  it("starts on Welcome in the sign-in frame, then shows the steps with later ones locked", async () => {
    renderSetup();
    expect(await heading("Set Up This WeMailIt Server")).toBeInTheDocument();
    // Welcome is in the sign-in frame (design/mockups/sign-in.html, decision 7): no step
    // list and nothing to go back to, the step named above the title.
    expect(
      screen.getByText("Step 1 Of 5 · Welcome", { selector: ".signin-step" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("complementary", { name: "About WeMailIt" })).toBeInTheDocument();
    expect(screen.queryByRole("navigation", { name: "Setup Steps" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Back" })).not.toBeInTheDocument();
    type("Setup Code", FAKE_SETUP_CODE);
    click("Continue");
    await heading("Create The Administrator");
    expect(stepButton(/Administrator/)).toHaveAttribute("aria-current", "step");
    expect(stepButton(/Welcome/)).toHaveAttribute("data-state", "done");
    for (const name of [/Mail Server/, /Sign-In Methods/, /Review/])
      expect(stepButton(name)).toBeDisabled();
    expect(screen.getByText("Step 2 Of 5 · Administrator")).toBeInTheDocument();
    // The order the owner decided: Mail Server before Sign-In Methods.
    const names = within(screen.getByRole("navigation", { name: "Setup Steps" }))
      .getAllByRole("button")
      .map((b) => b.querySelector(".step-name")?.textContent);
    expect(names).toEqual(["Welcome", "Administrator", "Mail Server", "Sign-In Methods", "Review"]);
  });

  it("Welcome has the code, language, theme and the plan, then Continue at the end", async () => {
    renderSetup();
    await heading("Set Up This WeMailIt Server");
    const welcome = screen.getByRole("region", { name: "Set Up This WeMailIt Server" });
    expect(within(welcome).getByLabelText("Setup Code")).toBeInTheDocument();
    expect(within(welcome).getByRole("combobox", { name: "Language" })).toBeInTheDocument();
    const theme = within(welcome).getByRole("group", { name: "Theme" });
    expect(within(theme).getAllByRole("radio")).toHaveLength(3);
    expect(
      within(welcome).getByRole("region", { name: "Where Is The Setup Code?" }),
    ).toBeInTheDocument();
    const plan = within(welcome).getByRole("heading", { level: 2, name: "What Setup Will Do" });
    const go = within(welcome).getByRole("button", { name: "Continue" });
    // What setup will do is read before Continue, not after it.
    expect(plan.compareDocumentPosition(go) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // Nothing reached yet: no way to jump ahead.
    expect(
      screen.queryByRole("button", { name: "Continue Where You Left Off" }),
    ).not.toBeInTheDocument();
  });

  it("Continue shows the spinner while the Setup Code is checked and checks it once", async () => {
    const fake = renderSetup();
    await heading("Set Up This WeMailIt Server");
    const startSession = vi
      .spyOn(fake.setup, "startSession")
      .mockReturnValue(new Promise<never>(() => undefined));
    type("Setup Code", FAKE_SETUP_CODE);
    click("Continue");
    const busy = await screen.findByRole("button", { name: "Checking The Setup Code…" });
    expect(busy).toBeDisabled();
    expect(busy).toHaveAttribute("aria-busy", "true");
    expect(busy.querySelector(".signin-spin")).not.toBeNull();
    expect(screen.getByRole("status")).toHaveTextContent("Checking the Setup Code");
    // Enter in the field again while it is checked sends nothing more.
    fireEvent.submit(busy.closest("form") ?? document.body);
    expect(startSession).toHaveBeenCalledTimes(1);
  });

  it("from Welcome, goes back to the furthest step already reached", async () => {
    renderSetup();
    await toMethods();
    click("Back");
    click("Back");
    await heading("Create The Administrator");
    click("Back");
    expect(await heading("Set Up This WeMailIt Server")).toHaveFocus();
    expect(screen.getByText("Step 4 Of 5 · Sign-In Methods")).toBeInTheDocument();
    click("Continue Where You Left Off");
    expect(await heading("Choose How People Sign In")).toHaveFocus();
  });

  it("moves focus to each step's heading and keeps values when going back", async () => {
    renderSetup();
    await toAdmin();
    expect(screen.getByRole("heading", { level: 1 })).toHaveFocus();
    type("Full Name", "Ada Admin");
    click("Back");
    expect(await heading("Set Up This WeMailIt Server")).toHaveFocus();
    expect(screen.getByLabelText("Setup Code")).toHaveValue(FAKE_SETUP_CODE);
    // The code is still accepted: Continue goes straight on.
    click("Continue");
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

  it("tests a provider's connection", async () => {
    const fake = renderSetup();
    await toMethods();
    click("Test Connection");
    expect(await screen.findByText(/Enter the issuer URL first/)).toBeInTheDocument();
    fillProvider();
    click("Test Connection");
    expect(await screen.findByText("Connected.")).toBeInTheDocument();
    expect(fake.sent("/setup/sso/test")).toEqual([
      { type: "authentik", issuer: "https://sso.example.test/application/o/wemailit/" },
    ]);
  });

  it("says when the server's public address is missing", async () => {
    renderSetup({ ssoAvailable: false });
    await toMethods();
    fillProvider();
    click("Test Connection");
    expect(await screen.findByText("Connected.")).toBeInTheDocument();
    expect(screen.getByText("This Server Needs Its Public Address.")).toBeInTheDocument();
  });

  it("says what is wrong with a provider that cannot be used", async () => {
    renderSetup({ ssoTest: "issuer_differs" });
    await toMethods();
    fillProvider();
    click("Test Connection");
    expect(await screen.findByText("The Issuer Does Not Match.")).toBeInTheDocument();
    // Changing the issuer clears the old answer.
    type("Issuer Or Discovery URL", "https://sso.example.test/other/");
    expect(screen.queryByText("The Issuer Does Not Match.")).not.toBeInTheDocument();
  });

  it("asks for the Setup Code again when the setup session ended before the test", async () => {
    const fake = renderSetup();
    vi.spyOn(fake.setup, "testSso").mockResolvedValue({ kind: "sessionExpired" });
    await toMethods();
    fillProvider();
    click("Test Connection");
    expect(await screen.findByText("The Setup Session Has Ended.")).toBeInTheDocument();
    click(/Welcome/);
    expect(await screen.findByLabelText("Setup Code")).toBeInTheDocument();
  });

  it("shows the server's message for an issuer it refuses", async () => {
    renderSetup();
    await toMethods();
    type("Issuer Or Discovery URL", "http://sso.example.test");
    click("Test Connection");
    expect(await screen.findByText("Check The Issuer.")).toBeInTheDocument();
    expect(screen.getByText(/must start with https:\/\//)).toBeInTheDocument();
  });
});

describe("web setup: mail server detection", () => {
  const status = () => {
    const live = document.querySelector(".detect-status");
    if (!(live instanceof HTMLElement)) throw new Error("no detection status");
    return within(live);
  };

  it("shows every Mailcow service found at the normalised host, keeping the field as typed", async () => {
    const fake = renderSetup();
    await toMail();
    type("Mailcow Host Name", "https://Mail.Example.Test/");
    click("Detect Settings");
    expect(await screen.findByText("Mailcow Detected At mail.example.test")).toBeInTheDocument();
    const table = within(screen.getByRole("table"));
    expect(table.getByText("mail.example.test:993")).toBeInTheDocument();
    expect(table.getByText("mail.example.test:587")).toBeInTheDocument();
    expect(table.getByText("mail.example.test:4190")).toBeInTheDocument();
    expect(table.getByText("https://mail.example.test/SOGo/dav/")).toBeInTheDocument();
    expect(table.getAllByText("STARTTLS")).toHaveLength(2);
    // What was typed stays; the answer names the host as the server reads it.
    expect(screen.getByLabelText("Mailcow Host Name")).toHaveValue("https://Mail.Example.Test/");
    expect(fake.sent("/setup/mail-server/detect")).toEqual([
      { host: "Mail.Example.Test", privateNetwork: false },
    ]);
    // The Review step says what was found.
    click("Continue");
    await heading("Choose How People Sign In");
    fillProvider();
    click("Continue");
    await heading("Review And Finish");
    const mail = screen.getByRole("region", { name: "3 Mail Server" });
    expect(
      within(mail).getByText("Detected: IMAP, SMTP, Sieve, CalDAV And CardDAV"),
    ).toBeInTheDocument();
  });

  it("lists what was found and says plainly what was not", async () => {
    renderSetup();
    await toMail();
    type("Mailcow Host Name", "partial.example.test");
    click("Detect Settings");
    expect(await screen.findByText("Mailcow Found At partial.example.test")).toBeInTheDocument();
    expect(within(screen.getByRole("table")).getAllByRole("row")).toHaveLength(3);
    expect(status().getByText("Not Found.")).toBeInTheDocument();
    expect(status().getByText(/Sieve: no answer on port 4190\./)).toBeInTheDocument();
    expect(
      status().getByText(/CalDAV And CardDAV: no contacts and calendars service/),
    ).toBeInTheDocument();
  });

  it("says when nothing was found, and the host can still be saved", async () => {
    const fake = renderSetup();
    await toMail();
    type("Mailcow Host Name", "nothing.example.test");
    click("Detect Settings");
    expect(
      await screen.findByText("No Mailcow Services Found At nothing.example.test."),
    ).toBeInTheDocument();
    expect(screen.queryByRole("table")).not.toBeInTheDocument();
    click("Continue");
    await heading("Choose How People Sign In");
    fillProvider();
    click("Continue");
    await heading("Review And Finish");
    const mail = screen.getByRole("region", { name: "3 Mail Server" });
    expect(within(mail).getByText("Nothing detected, saved as entered")).toBeInTheDocument();
    click("Finish Setup");
    await heading("Setup Is Complete");
    expect(fake.sent("/setup/complete")[0]).toMatchObject({
      mailServer: { kind: "mailcow", host: "nothing.example.test" },
    });
  });

  it("reports certificate problems and unknown names", async () => {
    renderSetup();
    await toMail();
    type("Mailcow Host Name", "badcert.example.test");
    click("Detect Settings");
    expect(
      await screen.findByText(/IMAP: its certificate could not be verified\./),
    ).toBeInTheDocument();
    type("Mailcow Host Name", "unknown.example.test");
    expect(screen.queryByText(/certificate could not be verified/)).not.toBeInTheDocument();
    click("Detect Settings");
    expect(await screen.findByText("Host Not Found.")).toBeInTheDocument();
  });

  it("refuses local and reserved addresses without contacting them", async () => {
    renderSetup();
    await toMail();
    for (const host of ["127.0.0.1", "169.254.169.254"]) {
      type("Mailcow Host Name", host);
      click("Detect Settings");
      expect(
        await screen.findByText("WeMailIt Does Not Connect To This Address."),
      ).toBeInTheDocument();
    }
  });

  it("asks for the private-network box for a private address, then detects with it", async () => {
    const fake = renderSetup();
    await toMail();
    type("Mailcow Host Name", "10.0.0.5");
    click("Detect Settings");
    expect(await screen.findByText("10.0.0.5 Is On A Private Network.")).toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("checkbox", { name: "This Mail Server Is On A Private Network" }),
    );
    // The answer was for the other setting.
    await waitFor(() => {
      expect(screen.queryByText("10.0.0.5 Is On A Private Network.")).not.toBeInTheDocument();
    });
    click("Detect Settings");
    expect(await screen.findByText("Mailcow Detected At 10.0.0.5")).toBeInTheDocument();
    expect(fake.sent("/setup/mail-server/detect")).toEqual([
      { host: "10.0.0.5", privateNetwork: false },
      { host: "10.0.0.5", privateNetwork: true },
    ]);
  });

  it("shows the lookup while it runs and locks the button", async () => {
    const fake = renderSetup();
    let finish: (r: Awaited<ReturnType<typeof fake.setup.detectMailServer>>) => void = () => {
      throw new Error("not started");
    };
    vi.spyOn(fake.setup, "detectMailServer").mockReturnValue(
      new Promise((resolve) => {
        finish = resolve;
      }),
    );
    await toMail();
    type("Mailcow Host Name", "mail.example.test");
    click("Detect Settings");
    expect(await screen.findByText("Looking up mail.example.test…")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Detect Settings" })).toBeDisabled();
    finish({ kind: "invalid", message: "Enter a host name." });
    expect(await screen.findByText("Check The Host Name.")).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Detect Settings" })).toBeEnabled();
    });
  });

  it("says when another detection is running or too many were run", async () => {
    renderSetup({ detectBusy: true });
    await toMail();
    type("Mailcow Host Name", "mail.example.test");
    click("Detect Settings");
    expect(await screen.findByText("Try Again Shortly.")).toBeInTheDocument();
    expect(status().getByText(/already running/)).toBeInTheDocument();
    expect(status().getByText(/5 seconds/)).toBeInTheDocument();
  });

  it("shows the server's message for a host it refuses", async () => {
    const fake = renderSetup();
    await toMail();
    type("Mailcow Host Name", "https://not a host/");
    click("Detect Settings");
    expect(await screen.findByText("Check The Host Name.")).toBeInTheDocument();
    expect(fake.sent("/setup/mail-server/detect")).toEqual([
      { host: "not a host", privateNetwork: false },
    ]);
  });

  it("says how long to wait in minutes when the wait is long", async () => {
    const fake = renderSetup();
    vi.spyOn(fake.setup, "detectMailServer").mockResolvedValue({
      kind: "throttled",
      retryAfterSeconds: 900,
      message: "Too many attempts. Wait and try again.",
    });
    await toMail();
    type("Mailcow Host Name", "mail.example.test");
    click("Detect Settings");
    expect(await screen.findByText("Try Again Later.")).toBeInTheDocument();
    expect(status().getByText(/try again in 15 minutes\./)).toBeInTheDocument();
  });

  it("names the new outcomes and findings in plain words", async () => {
    renderSetup();
    await toMail();
    type("Mailcow Host Name", "many.example.test");
    click("Detect Settings");
    expect(await screen.findByText("Too Many Addresses.")).toBeInTheDocument();
    type("Mailcow Host Name", "policy.example.test");
    click("Detect Settings");
    expect(
      await screen.findByText("Not Allowed By This Server's Connection Rules."),
    ).toBeInTheDocument();
    type("Mailcow Host Name", "plaintext.example.test");
    click("Detect Settings");
    expect(
      await screen.findByText(/IMAP: port 993 answered without encryption\./),
    ).toBeInTheDocument();
    expect(
      status().getByText(/SMTP: the encrypted connection could not be set up\./),
    ).toBeInTheDocument();
    expect(status().getByText(/Sieve: this WeMailIt server could not load/)).toBeInTheDocument();
  });

  it("writes an IPv6 address in brackets", async () => {
    renderSetup();
    await toMail();
    type("Mailcow Host Name", "2001:4860:0:0::0:8888");
    click("Detect Settings");
    expect(await screen.findByText("Mailcow Detected At 2001:4860::8888")).toBeInTheDocument();
    const table = within(screen.getByRole("table"));
    expect(table.getByText("[2001:4860::8888]:993")).toBeInTheDocument();
    expect(table.getByText("https://[2001:4860::8888]/SOGo/dav/")).toBeInTheDocument();
  });

  it("says when the WeMailIt server cannot be reached", async () => {
    const fake = renderSetup();
    await toMail();
    type("Mailcow Host Name", "mail.example.test");
    fake.nextDetectTrouble = "network";
    click("Detect Settings");
    expect(await screen.findByText(/Cannot reach the WeMailIt server\./)).toBeInTheDocument();
  });

  it("says when the WeMailIt server answers with an unexpected status", async () => {
    const fake = renderSetup();
    await toMail();
    type("Mailcow Host Name", "mail.example.test");
    fake.nextDetectTrouble = 500;
    click("Detect Settings");
    expect(
      await screen.findByText(/answered with an unexpected error \(HTTP 500\)/),
    ).toBeInTheDocument();
    expect(screen.queryByText(/Cannot reach/)).not.toBeInTheDocument();
  });

  it("sends the administrator back to Welcome when the setup session ended, keeping entries", async () => {
    const fake = renderSetup();
    vi.spyOn(fake.setup, "detectMailServer").mockResolvedValue({ kind: "sessionExpired" });
    await toMail();
    type("Mailcow Host Name", "mail.example.test");
    click("Detect Settings");
    expect(await screen.findByText("The Setup Session Has Ended.")).toBeInTheDocument();
    expect(status().getByText(/Go back to Welcome and enter the Setup Code again/)).toBeVisible();
    expect(screen.queryByText(/Reload/)).not.toBeInTheDocument();
    // The code is asked again; the host name stays as entered.
    click("Back");
    await heading("Create The Administrator");
    click("Back");
    await heading("Set Up This WeMailIt Server");
    expect(screen.queryByText("The server accepted this Setup Code.")).not.toBeInTheDocument();
    click("Continue");
    await heading("Create The Administrator");
    click("Continue");
    await heading("Connect Your Mail Server");
    expect(screen.getByLabelText("Mailcow Host Name")).toHaveValue("mail.example.test");
  });

  it("says when setup was finished by someone else", async () => {
    const fake = renderSetup();
    vi.spyOn(fake.setup, "detectMailServer").mockResolvedValue({ kind: "alreadyComplete" });
    await toMail();
    type("Mailcow Host Name", "mail.example.test");
    click("Detect Settings");
    expect(await screen.findByText("Setup Is Already Complete.")).toBeInTheDocument();
  });

  it("stops a running detection when the host changes and never shows its answer", async () => {
    const fake = renderSetup();
    let release = () => {};
    fake.detectHold = new Promise((resolve) => {
      release = resolve;
    });
    await toMail();
    type("Mailcow Host Name", "badcert.example.test");
    click("Detect Settings");
    expect(await screen.findByText("Looking up badcert.example.test…")).toBeInTheDocument();
    type("Mailcow Host Name", "mail.example.test");
    await waitFor(() => {
      expect(fake.detectAborts).toBe(1);
    });
    expect(screen.queryByText(/Looking up/)).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Detect Settings" })).toBeEnabled();
    fake.detectHold = null;
    release();
    click("Detect Settings");
    expect(await screen.findByText("Mailcow Detected At mail.example.test")).toBeInTheDocument();
    expect(screen.queryByText(/certificate could not be verified/)).not.toBeInTheDocument();
  });

  it("stops a running detection when the Private Network box changes", async () => {
    const fake = renderSetup();
    let release = () => {};
    fake.detectHold = new Promise((resolve) => {
      release = resolve;
    });
    await toMail();
    type("Mailcow Host Name", "10.0.0.5");
    click("Detect Settings");
    expect(await screen.findByText("Looking up 10.0.0.5…")).toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("checkbox", { name: "This Mail Server Is On A Private Network" }),
    );
    await waitFor(() => {
      expect(fake.detectAborts).toBe(1);
    });
    release();
    fake.detectHold = null;
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(screen.queryByText("10.0.0.5 Is On A Private Network.")).not.toBeInTheDocument();
    click("Detect Settings");
    expect(await screen.findByText("Mailcow Detected At 10.0.0.5")).toBeInTheDocument();
  });

  it("never shows a late answer for a host that was changed", async () => {
    const fake = renderSetup();
    let finish: (r: Awaited<ReturnType<typeof fake.setup.detectMailServer>>) => void = () => {
      throw new Error("not started");
    };
    // A client that ignores the abort: the answer still arrives, and is dropped.
    vi.spyOn(fake.setup, "detectMailServer").mockReturnValueOnce(
      new Promise((resolve) => {
        finish = resolve;
      }),
    );
    await toMail();
    type("Mailcow Host Name", "old.example.test");
    click("Detect Settings");
    expect(await screen.findByText("Looking up old.example.test…")).toBeInTheDocument();
    type("Mailcow Host Name", "new.example.test");
    finish({
      kind: "done",
      detection: {
        host: "old.example.test",
        outcome: "name_not_found",
        imap: { port: 993, security: "tls", result: "not_checked" },
        smtp: { port: 587, security: "starttls", result: "not_checked" },
        sieve: { port: 4190, security: "starttls", result: "not_checked" },
        dav: { port: 443, security: "https", result: "not_checked" },
      },
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(screen.queryByText("Host Not Found.")).not.toBeInTheDocument();
    expect(status().queryByText(/old\.example\.test/)).not.toBeInTheDocument();
  });

  it("shows Not Detected on Review for a refused or unknown host", async () => {
    renderSetup();
    await toMail();
    type("Mailcow Host Name", "unknown.example.test");
    click("Detect Settings");
    expect(await screen.findByText("Host Not Found.")).toBeInTheDocument();
    click("Continue");
    await heading("Choose How People Sign In");
    fillProvider();
    click("Continue");
    await heading("Review And Finish");
    const mail = screen.getByRole("region", { name: "3 Mail Server" });
    expect(within(mail).getByText("unknown.example.test")).toBeInTheDocument();
    expect(within(mail).getByText("Not detected, saved as entered")).toBeInTheDocument();
    expect(within(mail).queryByText(/^Detected:/)).not.toBeInTheDocument();
    // A refused address reads the same.
    click("Edit Mail Server");
    await heading("Connect Your Mail Server");
    type("Mailcow Host Name", "127.0.0.1");
    click("Detect Settings");
    expect(
      await screen.findByText("WeMailIt Does Not Connect To This Address."),
    ).toBeInTheDocument();
    fireEvent.click(stepButton(/Review/));
    await heading("Review And Finish");
    expect(
      within(screen.getByRole("region", { name: "3 Mail Server" })).getByText(
        "Not detected, saved as entered",
      ),
    ).toBeInTheDocument();
  });

  it("asks for a host name first and focuses the field", async () => {
    const fake = renderSetup();
    await toMail();
    click("Detect Settings");
    expect(
      await screen.findByText("Enter the host name of your Mailcow server first."),
    ).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByLabelText("Mailcow Host Name")).toHaveFocus();
    });
    expect(fake.sent("/setup/mail-server/detect")).toEqual([]);
  });
});

describe("web setup: look up settings from an email address (D2)", () => {
  const LOOKUP = /Find The Settings From An Email Address/;
  const PRIVATE = "This Mail Server Is On A Private Network";

  async function toOther() {
    await toMail();
    fireEvent.click(screen.getByLabelText(/Use A Different Mail Server/));
  }

  it("is offered only under Use A Different Mail Server", async () => {
    renderSetup();
    await toMail();
    expect(screen.queryByLabelText(LOOKUP)).toBeNull();
    fireEvent.click(screen.getByLabelText(/Use A Different Mail Server/));
    expect(screen.getByLabelText(LOOKUP)).toHaveAccessibleDescription(
      /the address is sent to that domain only\. No password is needed\./,
    );
  });

  it("fills the servers in only after both names are confirmed, and never keeps the private-network allowance (conditions 1, 3)", async () => {
    const fake = renderSetup();
    await toOther();
    fireEvent.click(screen.getByRole("checkbox", { name: PRIVATE }));
    type(LOOKUP, "priya@example.test");
    click("Look Up");
    expect(await screen.findByText("Settings Found")).toBeInTheDocument();
    expect(fake.sent("/setup/mail-server/look-up")).toEqual([{ email: "priya@example.test" }]);
    // Nothing is filled in yet.
    expect(screen.getByLabelText("IMAP Host")).toHaveValue("");
    const use = screen.getByRole("button", { name: "Use These Settings" });
    expect(use).toBeDisabled();
    fireEvent.click(screen.getByLabelText("I Have Checked Both Server Names"));
    expect(screen.getByLabelText("I Have Checked Both Server Names")).toHaveAccessibleDescription(
      /Mailbox Login sends people's passwords to these servers/,
    );
    click("Use These Settings");
    expect(screen.getByLabelText("IMAP Host")).toHaveValue("mail.example.test");
    expect(screen.getByLabelText("SMTP Host")).toHaveValue("mail.example.test");
    expect(screen.getByLabelText("SMTP Port And Security")).toHaveValue("587-starttls");
    expect(screen.getByRole("checkbox", { name: PRIVATE })).not.toBeChecked();
    // No login name on the web: each person signs in as themselves.
    expect(screen.queryByText("Sign In As")).toBeNull();
  });

  it("asks a separate, stronger confirmation for servers elsewhere named by a web site (condition 2)", async () => {
    renderSetup();
    await toOther();
    type(LOOKUP, "priya@elsewhere.test");
    click("Look Up");
    expect(await screen.findByText("Settings Found")).toBeInTheDocument();
    expect(screen.getByText(/Whoever runs that web site can name any server/)).toBeInTheDocument();
    fireEvent.click(screen.getByLabelText("I Have Checked Both Server Names"));
    expect(screen.getByRole("button", { name: "Use These Settings" })).toBeDisabled();
    fireEvent.click(screen.getByLabelText("Use Servers Outside elsewhere.test"));
    click("Use These Settings");
    expect(screen.getByLabelText("IMAP Host")).toHaveValue("imap.mailhost.example");
  });

  it("says what was tried when nothing is published (D11)", async () => {
    renderSetup();
    await toOther();
    type(LOOKUP, "priya@nothing.test");
    click("Look Up");
    expect(await screen.findByText("No Settings Found.")).toBeInTheDocument();
    expect(screen.getByText("What WeMailIt Tried")).toBeInTheDocument();
    expect(screen.getByText("autoconfig.nothing.test")).toBeInTheDocument();
    expect(screen.getByText("nothing.test/.well-known/autoconfig")).toBeInTheDocument();
  });

  it("never continues with found servers that were not used (condition 1)", async () => {
    renderSetup();
    await toOther();
    type(LOOKUP, "priya@example.test");
    click("Look Up");
    expect(await screen.findByText("Settings Found")).toBeInTheDocument();
    // Neither ticked nor used: the servers are not in the fields, so Continue stops.
    click("Continue");
    expect(screen.getByText("Enter the IMAP host name.")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Connect Your Mail Server" })).toBeInTheDocument();
    // Ticked but not used: the same.
    fireEvent.click(screen.getByLabelText("I Have Checked Both Server Names"));
    click("Continue");
    expect(screen.getByText("Enter the IMAP host name.")).toBeInTheDocument();
    expect(screen.getByLabelText("IMAP Host")).toHaveValue("");
    expect(screen.getByRole("heading", { name: "Connect Your Mail Server" })).toBeInTheDocument();
  });

  it("stops when the provider's own source is busy, without asking the web site", async () => {
    const fake = renderSetup();
    await toOther();
    fake.nextLookup = {
      domain: "example.test",
      found: null,
      tried: [{ source: "autoconfig_host", problem: "busy" }],
    };
    type(LOOKUP, "priya@example.test");
    click("Look Up");
    expect(await screen.findByText("Try Again Shortly.")).toBeInTheDocument();
    expect(
      screen.getByText("asked too often just now, or it asked WeMailIt to wait"),
    ).toBeInTheDocument();
    expect(screen.queryByText("No Settings Found.")).toBeNull();
  });
  it("refuses an address that is not one, without asking", async () => {
    const fake = renderSetup();
    await toOther();
    type(LOOKUP, "not an address");
    click("Look Up");
    expect(
      await screen.findByText("Enter a full email address, such as name@example.com."),
    ).toBeInTheDocument();
    expect(fake.sent("/setup/mail-server/look-up")).toEqual([]);
  });

  it("stops a running lookup with Stop and when the address changes (D10)", async () => {
    const fake = renderSetup();
    let release: () => void = () => undefined;
    fake.lookupHold = new Promise((resolve) => {
      release = resolve;
    });
    await toOther();
    type(LOOKUP, "priya@example.test");
    click("Look Up");
    expect(
      await screen.findByText(
        "Asking autoconfig.example.test for the mail settings of example.test, then its web site if it has none…",
      ),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Look Up" })).toBeDisabled();
    click("Stop");
    await waitFor(() => {
      expect(fake.detectAborts).toBe(1);
    });
    expect(screen.queryByText(/Asking autoconfig/)).toBeNull();
    // CR L5: the focus goes back to Look Up.
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Look Up" })).toHaveFocus();
    });

    click("Look Up");
    await screen.findByText(/Asking autoconfig\.example\.test/);
    type(LOOKUP, "priya@other.test");
    await waitFor(() => {
      expect(fake.detectAborts).toBe(2);
    });
    expect(screen.queryByText(/Asking autoconfig/)).toBeNull();
    // A lookup for the new address, answered once the hold ends: only its answer is
    // shown, never the stopped one's for example.test.
    click("Look Up");
    await screen.findByText(/Asking autoconfig\.other\.test/);
    release();
    expect(await screen.findByText("Settings Found")).toBeInTheDocument();
    expect(screen.getAllByText("mail.other.test").length).toBeGreaterThan(0);
    expect(screen.queryByText("mail.example.test")).toBeNull();
    // The two stopped requests ended unanswered; only the third was answered.
    expect(fake.sent("/setup/mail-server/look-up")).toEqual([{ email: "priya@other.test" }]);
  });

  it("clears the servers a lookup filled in when the address changes or Look Up runs again (sec L1)", async () => {
    renderSetup();
    await toOther();
    const useFor = async (email: string) => {
      type(LOOKUP, email);
      click("Look Up");
      fireEvent.click(await screen.findByLabelText("I Have Checked Both Server Names"));
      click("Use These Settings");
      expect(screen.getByLabelText("IMAP Host")).toHaveValue(`mail.${email.split("@")[1] ?? ""}`);
    };
    await useFor("priya@example.test");
    // A typed value is the administrator's own and stays.
    type("SMTP Host", "smtp.typed.test");
    type(LOOKUP, "priya@other.test");
    expect(screen.getByLabelText("IMAP Host")).toHaveValue("");
    expect(screen.getByLabelText("IMAP Port And Security")).toHaveValue("993-tls");
    expect(screen.getByLabelText("SMTP Host")).toHaveValue("smtp.typed.test");

    type("SMTP Host", "");
    await useFor("priya@other.test");
    click("Look Up");
    expect(screen.getByLabelText("IMAP Host")).toHaveValue("");
    expect(screen.getByLabelText("SMTP Host")).toHaveValue("");
    expect(screen.getByLabelText("SMTP Port And Security")).toHaveValue("465-tls");
    expect(await screen.findByText("Settings Found")).toBeInTheDocument();
  });

  it("shows Changed By You once a used server is edited (D5)", async () => {
    renderSetup();
    await toOther();
    type(LOOKUP, "priya@example.test");
    click("Look Up");
    fireEvent.click(await screen.findByLabelText("I Have Checked Both Server Names"));
    click("Use These Settings");
    expect(screen.getByText(/The servers were filled in below\./)).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("SMTP Port And Security"), {
      target: { value: "465-tls" },
    });
    expect(
      screen.getByText(
        "Settings changed by you. They were found at autoconfig.example.test; WeMailIt checks them when you add the account.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText("Settings Found")).toBeNull();
    expect(screen.queryByLabelText("I Have Checked Both Server Names")).toBeNull();
    expect(screen.queryByText(/Published by/)).toBeNull();
    expect(screen.getByLabelText("IMAP Host")).toHaveValue("mail.example.test");
  });

  it("never says looked-up servers are public once the private-network box is ticked (sec N4)", async () => {
    renderSetup();
    await toOther();
    type(LOOKUP, "priya@example.test");
    click("Look Up");
    fireEvent.click(await screen.findByLabelText("I Have Checked Both Server Names"));
    click("Use These Settings");
    expect(screen.getByText(/looked-up servers are public\./)).toBeInTheDocument();
    // Ticked after Use These Settings: a change by the administrator (D5).
    fireEvent.click(screen.getByRole("checkbox", { name: PRIVATE }));
    expect(screen.getByRole("checkbox", { name: PRIVATE })).toBeChecked();
    expect(screen.queryByText(/looked-up servers are public/)).toBeNull();
    expect(screen.queryByText("Settings Found")).toBeNull();
    expect(
      screen.getByText(
        "Settings changed by you. They were found at autoconfig.example.test; WeMailIt checks them when you add the account.",
      ),
    ).toBeInTheDocument();
    // The servers stay as filled in; unticking does not bring the found box back.
    expect(screen.getByLabelText("IMAP Host")).toHaveValue("mail.example.test");
    fireEvent.click(screen.getByRole("checkbox", { name: PRIVATE }));
    expect(screen.queryByText(/looked-up servers are public/)).toBeNull();
    expect(screen.queryByText("Settings Found")).toBeNull();
  });

  it("writes the security under each address for the phone layout (view 7)", async () => {
    renderSetup();
    await toOther();
    type(LOOKUP, "priya@example.test");
    click("Look Up");
    const table = (await screen.findByText("Settings Found")).closest(".detected");
    const cells = [...(table?.querySelectorAll("td.addr") ?? [])];
    expect(cells.map((c) => c.getAttribute("data-sec"))).toEqual(["TLS", "STARTTLS"]);
    expect(document.querySelector(".panel.mail-step")).not.toBeNull();
  });

  it("says when too many lookups were run (D13)", async () => {
    renderSetup();
    await toOther();
    for (let i = 0; i < 10; i += 1) {
      type(LOOKUP, `priya${String(i)}@example.test`);
      click("Look Up");
      await screen.findByText("Settings Found");
    }
    type(LOOKUP, "priya@example.test");
    click("Look Up");
    expect(await screen.findByText("Too Many Lookups.")).toBeInTheDocument();
    expect(screen.getByText(/Too many lookups in a short time\./)).toBeInTheDocument();
  });

  it("says a lookup is already running apart from too many lookups (CR L3)", async () => {
    const fake = renderSetup();
    await toOther();
    fake.nextLookupBusy = true;
    type(LOOKUP, "priya@example.test");
    click("Look Up");
    expect(await screen.findByText("Try Again Shortly.")).toBeInTheDocument();
    expect(screen.getByText(/A lookup or detection is already running\./)).toBeInTheDocument();
    expect(screen.queryByText("Too Many Lookups.")).toBeNull();
    expect(screen.queryByText(/Enter a full email address/)).toBeNull();
  });

  it("is never offered for linking a mailbox (condition 4)", () => {
    // Link Mailbox (Settings → Mail Accounts) takes no server from the person: its client
    // has no way to send one, and the lookup lives on the setup client only.
    const fake = new FakeServer({ start: "setupRequired" });
    expect("lookUpMailSettings" in fake.account).toBe(false);
    expect(typeof fake.setup.lookUpMailSettings).toBe("function");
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
    // The new page in miniature: the frame with its story, not operable.
    expect(preview.querySelector(".signin-preview[inert] .signin-frame--preview")).not.toBeNull();
    expect(within(preview).getByText("On Your Own Server.")).toBeInTheDocument();
    expect(within(preview).getByText("Welcome Back")).toBeInTheDocument();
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
    click("Edit Administrator");
    await heading("Create The Administrator");
    fireEvent.click(screen.getByLabelText("Set Up Two-Step Verification At First Sign-In"));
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
    click("Edit Administrator");
    await heading("Create The Administrator");
    fireEvent.click(screen.getByLabelText("Set Up Two-Step Verification At First Sign-In"));
    fireEvent.click(stepButton(/Review/));
    await heading("Review And Finish");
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
        localAccounts: { enabled: true, twoStepPolicy: "optional" },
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
    // After setup is saved there are no steps to go back to: the completion screen is in
    // the sign-in frame.
    expect(screen.queryByRole("navigation", { name: "Setup Steps" })).not.toBeInTheDocument();
    expect(screen.getByText("All Steps Done", { selector: ".signin-step" })).toBeInTheDocument();
    // Asked for in setup: no session yet, only the pending sign-in.
    expect(fake.session).toBeNull();
    expect(fake.pendingSignIn).toBe(true);
    expect(screen.getByText(/Next you set up two-step verification/)).toBeInTheDocument();

    click("Open WeMailIt");
    expect(await heading("Set Up Two-Step Verification")).toHaveFocus();
    expect(screen.getByText("You chose this during setup.")).toBeInTheDocument();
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
