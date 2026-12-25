import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { App } from "../../App.tsx";
import { FAKE_ADMIN, FakeServer, type FakeOptions } from "../../api/fake.ts";
import { engineOk } from "../../test/renderApp.tsx";

type Mode = NonNullable<FakeOptions["mailcow"]>;

/** Signed in as the administrator, on Administration · Mailcow. */
async function openMailcow(mailcow: Mode, before?: (fake: FakeServer) => void) {
  const fake = new FakeServer({ start: "signedIn", mailcow });
  before?.(fake);
  render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
  fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
  const menu = screen.getByRole("menu", { name: "Account" });
  fireEvent.click(within(menu).getByRole("menuitem", { name: "Administration" }));
  await screen.findByRole("heading", { level: 1, name: "People" });
  const nav = screen.getByRole("navigation", { name: "Administration" });
  fireEvent.click(within(nav).getByRole("button", { name: "Mailcow" }));
  // The status is read first ("Loading…"), then the page shows.
  await waitFor(() => {
    expect(screen.queryByText("Loading…")).toBeNull();
  });
  const title = await screen.findByRole("heading", { level: 1, name: /^Mailcow/ });
  return { fake, title, nav };
}

const tabs = () => screen.getByRole("tablist", { name: "Mailcow" });
function openTab(name: string) {
  fireEvent.click(within(tabs()).getByRole("tab", { name: new RegExp(`^${name}`) }));
}

async function confirmWithPassword() {
  const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
  fireEvent.change(within(dialog).getByLabelText("Password"), {
    target: { value: FAKE_ADMIN.password },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Continue" }));
  await waitFor(() => {
    expect(screen.queryByRole("dialog", { name: "Confirm It Is You" })).toBeNull();
  });
}

/** Everything the browser received from the Mailcow routes, as text. */
function mailcowAnswers(fake: FakeServer): string {
  return JSON.stringify(
    fake.exchanges.filter((e) => e.path.startsWith("/admin/mailcow")).map((e) => e.response),
  );
}

/** An open mailbox stands in the list's place: back to the list. */
function backToList() {
  const back = screen.queryByRole("button", { name: "Back To Mailboxes" });
  if (back) fireEvent.click(back);
}

async function openMailbox(name: string) {
  openTab("Mailboxes");
  backToList();
  const list = await screen.findByRole("list", { name: "Mailboxes" });
  const words = name.replace(/[()]/g, "\\$&");
  fireEvent.click(within(list).getByRole("button", { name: new RegExp(words) }));
  return screen.findByRole("heading", { level: 2, name });
}

describe("administration: mailcow, before setup", () => {
  it("explains Mailcow Control and offers Set Up, with the First Time Setup key", async () => {
    const { title, nav } = await openMailcow("notSetUp");
    expect(within(nav).getByRole("button", { name: "Mailcow" })).toHaveAttribute(
      "aria-current",
      "page",
    );
    await waitFor(() => {
      expect(title).toHaveFocus();
    });
    expect(screen.getByText("mail.example.test · Mailcow Control is off")).toBeVisible();
    expect(screen.getByRole("heading", { name: "Control Mailcow From WeMailIt" })).toBeVisible();
    expect(screen.getByText(/An API key was saved during First Time Setup/)).toBeVisible();
    expect(screen.getByText(/deleting a mailbox, a domain or any mail/)).toBeVisible();
    const about = screen.getByRole("button", { name: "About Mailcow API Keys" });
    expect(about).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(about);
    expect(about).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText(/never shows it again/)).toBeVisible();
  });

  it("tests the setup key, then saves with changes on after Confirm It Is You", async () => {
    const { fake } = await openMailcow("notSetUp");
    fireEvent.click(screen.getByRole("button", { name: "Set Up Mailcow Control" }));
    const heading = await screen.findByRole("heading", {
      level: 1,
      name: "Set Up Mailcow Control",
    });
    await waitFor(() => {
      expect(heading).toHaveFocus();
    });
    expect(screen.getByLabelText("Mailcow Address")).toHaveValue("mail.example.test");
    expect(screen.getByText(/From First Time Setup/)).toBeVisible();
    // Save and the switch wait for a test.
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    const sw = screen.getByRole("switch", { name: "Let WeMailIt Change Things In Mailcow" });
    expect(sw).toBeDisabled();
    expect(sw).toHaveAccessibleDescription(/Test the connection first\./);

    fireEvent.click(screen.getByRole("button", { name: "Test Connection" }));
    expect(await screen.findByText("Connected: Read-Write Key.")).toBeVisible();
    // The test changed nothing in Mailcow.
    expect(fake.mailcowServer.mailcowCalls).toEqual(["get version"]);
    expect(fake.mailcowServer.connection).toBeNull();
    expect(sw).toBeEnabled();
    fireEvent.click(sw);
    expect(sw).toHaveAttribute("aria-checked", "true");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    expect(within(dialog).getByText(/To allow WeMailIt to change things in Mailcow/)).toBeVisible();
    await confirmWithPassword();
    expect(
      await screen.findByText(
        "Mailcow connection saved. Changes are allowed; each one asks first.",
      ),
    ).toBeVisible();
    expect(await screen.findByText("Changes Allowed.")).toBeVisible();
    expect(fake.mailcowServer.connection?.changesAllowed).toBe(true);
    // The key never comes back to the browser.
    expect(mailcowAnswers(fake)).not.toContain("rw-setup-key");
  });

  it("a read-only key: the switch stays off with the reason, and Save asks once", async () => {
    const { fake } = await openMailcow("notSetUp");
    fireEvent.click(screen.getByRole("button", { name: "Set Up Mailcow Control" }));
    fireEvent.click(await screen.findByRole("button", { name: "Replace" }));
    const key = screen.getByLabelText("API Key");
    expect(key).toHaveAttribute("type", "password");
    fireEvent.click(screen.getByRole("button", { name: "Test Connection" }));
    expect(await screen.findByText("Paste the API key from Mailcow.")).toBeVisible();
    fireEvent.change(key, { target: { value: "ro-new-key" } });
    fireEvent.click(screen.getByRole("button", { name: "Test Connection" }));
    expect(await screen.findByText("Connected: Read-Only Key.")).toBeVisible();
    const sw = screen.getByRole("switch", { name: "Let WeMailIt Change Things In Mailcow" });
    expect(sw).toBeDisabled();
    expect(sw).toHaveAccessibleDescription(/Needs a read-write key\. This key is read-only\./);
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    expect(within(dialog).getByText(/To save a Mailcow API key/)).toBeVisible();
    await confirmWithPassword();
    expect(
      await screen.findByText("Mailcow connection saved. WeMailIt only reads from Mailcow."),
    ).toBeVisible();
    expect(await screen.findByText(/View Only: Read-Only Key\./)).toBeVisible();
    expect(fake.mailcowServer.connection?.keyAccess).toBe("read_only");
    expect(mailcowAnswers(fake)).not.toContain("ro-new-key");
  });

  it("says when Mailcow refuses the key or cannot be reached, and saves nothing", async () => {
    const { fake } = await openMailcow("notSetUp");
    fireEvent.click(screen.getByRole("button", { name: "Set Up Mailcow Control" }));
    fireEvent.click(await screen.findByRole("button", { name: "Replace" }));
    fireEvent.change(screen.getByLabelText("API Key"), { target: { value: "bad-key" } });
    fireEvent.click(screen.getByRole("button", { name: "Test Connection" }));
    expect(await screen.findByText("Mailcow Refused The Key.")).toBeVisible();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();

    fireEvent.change(screen.getByLabelText("API Key"), { target: { value: "rw-new-key" } });
    fake.mailcowServer.nextTroubles.push("unreachable");
    fireEvent.click(screen.getByRole("button", { name: "Test Connection" }));
    expect(await screen.findByText("Mailcow Could Not Be Reached.")).toBeVisible();
    expect(fake.mailcowServer.connection).toBeNull();
    // Try Again tests once more, and Mailcow answers this time.
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(await screen.findByText("Connected: Read-Write Key.")).toBeVisible();
  });
});

describe("administration: mailcow, connected", () => {
  it("changes allowed: the overview, the banner and Turn Off Changes", async () => {
    const { fake } = await openMailcow("readWrite");
    expect(screen.getByText(/mail\.example\.test · Mailcow 2026-10/)).toBeVisible();
    expect(await screen.findByRole("heading", { name: "Needs Attention" })).toBeVisible();
    const banner = screen.getByText("Changes Allowed.").closest(".mc-state");
    if (!(banner instanceof HTMLElement)) throw new Error("no banner");
    expect(within(banner).getByText(/Nothing is deleted from here\./)).toBeVisible();
    // Said once: not beside the title too.
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent(/^Mailcow$/);
    fireEvent.click(within(banner).getByRole("button", { name: "Turn Off Changes" }));
    expect(
      await screen.findByText("Changes turned off. WeMailIt only reads from Mailcow now."),
    ).toBeVisible();
    expect(fake.mailcowServer.connection?.changesAllowed).toBe(false);
    // Turning them on asks Confirm It Is You every time.
    fireEvent.click(await screen.findByRole("button", { name: "Allow Changes" }));
    await confirmWithPassword();
    expect(
      await screen.findByText(
        "Changes allowed. Each change asks first and is listed under Changes.",
      ),
    ).toBeVisible();
    expect(fake.mailcowServer.connection?.changesAllowed).toBe(true);
  });

  it("changes off: change buttons are greyed with the reason", async () => {
    await openMailcow("changesOff");
    expect(
      await screen.findByText(/WeMailIt reads from Mailcow and changes nothing/),
    ).toBeVisible();
    await openMailbox("Lee Chen");
    const block = screen.getByRole("button", { name: "Block Sign-In" });
    expect(block).toBeDisabled();
    expect(block).toHaveAccessibleDescription(/Changes are switched off/);
    backToList();
    expect(screen.getByRole("button", { name: "Add Mailbox" })).toBeDisabled();
  });

  it("a read-only key: View Only, with Replace Key", async () => {
    await openMailcow("readOnly");
    expect(await screen.findByText("View Only: Read-Only Key.")).toBeVisible();
    await openMailbox("Lee Chen");
    expect(screen.getByRole("button", { name: "Reset Password" })).toHaveAccessibleDescription(
      /read-only/,
    );
    fireEvent.click(screen.getByRole("button", { name: "Replace Key" }));
    expect(await screen.findByRole("heading", { name: "API Key" })).toBeVisible();
  });

  it("a refused key: an alert, and nothing is tried again by itself", async () => {
    const { fake } = await openMailcow("keyRefused");
    expect(await screen.findByText("Mailcow Refused The Saved Key.")).toBeVisible();
    await screen.findByText("Mailcow Could Not Be Read.");
    // The refused key was not sent to Mailcow again.
    expect(fake.mailcowServer.mailcowCalls).toEqual([]);
    fireEvent.click(screen.getByRole("button", { name: "Open Connection" }));
    expect(await screen.findByText(/refused by Mailcow/)).toBeVisible();
  });

  it("Mailcow not answering: the read says so, and Try Again reads once more", async () => {
    await openMailcow("readWrite", (fake) => {
      // The first for People (the first Administration page reads the mailbox list),
      // the second for this page's first read.
      fake.mailcowServer.nextTroubles.push("unreachable", "unreachable");
    });
    expect(await screen.findByText("Mailcow Is Not Answering.")).toBeVisible();
    expect(screen.getByText(/Not answering since/)).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(await screen.findByRole("heading", { name: "Needs Attention" })).toBeVisible();
    await waitFor(() => {
      expect(screen.queryByText(/Not answering since/)).toBeNull();
    });
  });

  it("a recovery session can look but not change", async () => {
    await openMailcow("readWrite", (fake) => {
      fake.sessionsFromRecovery();
    });
    expect(await screen.findByText("Recovery Session.")).toBeVisible();
    await openMailbox("Lee Chen");
    expect(screen.getByRole("button", { name: "Block Sign-In" })).toHaveAccessibleDescription(
      /recovery sign-in/,
    );
  });

  it("the recovery banner says what can still be done there", async () => {
    await openMailcow("readWrite", (fake) => {
      fake.sessionsFromRecovery();
    });
    expect(
      await screen.findByText(/reset the password of a person who is not an administrator/),
    ).toBeVisible();
    expect(screen.queryByText(/viewed but not changed/)).toBeNull();
  });

  it("a recovery session can still make a Reset Password link for another person", async () => {
    const { fake } = await openMailcow("readWrite", (f) => {
      f.sessionsFromRecovery();
    });
    expect(await screen.findByText("Recovery Session.")).toBeVisible();
    await openMailbox("Test Person");
    // An administrator can always recover another person's account (2026-12-05).
    const reset = screen.getByRole("button", { name: "Reset Password" });
    expect(reset).toBeEnabled();
    expect(reset).not.toHaveAccessibleDescription(/recovery sign-in/);
    fireEvent.click(reset);
    const dialog = await screen.findByRole("dialog", { name: "Reset Password For Test Person?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Make Reset Link" }));
    await confirmWithPassword();
    const once = await screen.findByRole("dialog", {
      name: "Password Link For person@example.test",
    });
    expect(within(once).getByLabelText("Reset link").textContent).toMatch(
      /\/mailbox-password#[A-Za-z0-9_-]{20,}$/,
    );
    const box = fake.mailcowServer.mailboxes.find((b) => b.address === "person@example.test");
    expect(box?.state).toBe("sign_in_blocked");
    // Withdraw Link works there too (security review L2), with a fresh proof.
    expect(
      fake.mailcowServer.adminRoute(
        "POST",
        "/admin/mailcow/mailboxes/person%40example.test/password-link/withdraw",
        { ...RECOVERY_CALLER, proofOk: false },
        {},
      ).status,
    ).toBe(403);
    expect(
      fake.mailcowServer.adminRoute(
        "POST",
        "/admin/mailcow/mailboxes/person%40example.test/password-link/withdraw",
        RECOVERY_CALLER,
        {},
      ).status,
    ).toBe(200);
    // Never the administrator's own mailbox, a shared one or one without a person
    // (security review M1), and nothing else changes.
    for (const address of [RECOVERY_CALLER.email, "info@example.test", "lee.chen@example.test"])
      for (const route of ["password-link", "password-link/withdraw"])
        expect(
          fake.mailcowServer.adminRoute(
            "POST",
            `/admin/mailcow/mailboxes/${encodeURIComponent(address)}/${route}`,
            RECOVERY_CALLER,
            { blockSignIn: false },
          ).status,
        ).toBe(409);
    expect(
      fake.mailcowServer.adminRoute(
        "POST",
        "/admin/mailcow/mailboxes/person%40example.test/password-link",
        { ...RECOVERY_CALLER, proofOk: false },
        { blockSignIn: false },
      ).status,
    ).toBe(403);
    expect(
      fake.mailcowServer.adminRoute(
        "POST",
        "/admin/mailcow/mailboxes/person%40example.test/state",
        RECOVERY_CALLER,
        { state: "allowed" },
      ).status,
    ).toBe(403);
  });

  it("from a recovery session Reset Password is greyed for a mailbox without a person or of an administrator", async () => {
    await openMailcow("readWrite", (f) => {
      f.sessionsFromRecovery();
    });
    for (const name of ["Lee Chen", "Mailbox Person", "Test Administrator"]) {
      await openMailbox(name);
      const reset = screen.getByRole("button", { name: "Reset Password" });
      expect(reset).toBeDisabled();
      expect(reset).toHaveAccessibleDescription(/only for a person who is not an administrator/);
    }
  });
});

describe("administration: mailcow, the page", () => {
  it("nine tabs, a number only when there is something, and the arrow keys", async () => {
    await openMailcow("readWrite", (f) => {
      f.mailcowServer.quarantine.length = 0;
    });
    const names = () =>
      within(tabs())
        .getAllByRole("tab")
        .map((t) => t.textContent.replace(/\(.*/, ""));
    expect(names()).toEqual([
      "Overview",
      "Mailboxes",
      "Aliases",
      "Domains",
      "App Passwords",
      "Quarantine",
      "Mail Queue",
      "Logs",
      "Changes",
    ]);
    await waitFor(() => {
      expect(within(tabs()).getByRole("tab", { name: /^Mailboxes/ })).toHaveTextContent("7");
    });
    expect(within(tabs()).getByRole("tab", { name: "Quarantine" })).toHaveTextContent(
      /^Quarantine$/,
    );
    const press = (key: string, name: RegExp) => {
      fireEvent.keyDown(document.activeElement ?? document.body, { key });
      const tab = within(tabs()).getByRole("tab", { name });
      expect(tab).toHaveAttribute("aria-selected", "true");
      expect(tab).toHaveFocus();
      expect(screen.getByRole("tabpanel", { name })).toBeInTheDocument();
    };
    within(tabs()).getByRole("tab", { name: "Overview" }).focus();
    press("ArrowLeft", /^Changes/);
    press("ArrowRight", /^Overview/);
    press("ArrowRight", /^Mailboxes/);
    press("End", /^Changes/);
    press("Home", /^Overview/);
    expect(await screen.findByRole("heading", { name: "Needs Attention" })).toBeVisible();
  });

  it("Connection is a header button, and Back To Mailcow returns to the open tab", async () => {
    await openMailcow("readWrite");
    openTab("Logs");
    fireEvent.click(screen.getByRole("button", { name: "Connection" }));
    const title = await screen.findByRole("heading", { level: 1, name: "Connection" });
    expect(title).toHaveFocus();
    expect(screen.queryByRole("tablist")).toBeNull();
    // The full list of what can change is beside the switch.
    expect(
      screen.getByRole("switch", { name: "Let WeMailIt Change Things In Mailcow" }),
    ).toHaveAccessibleDescription(/mailboxes, aliases and app passwords, and release quarantined/);
    fireEvent.click(screen.getByRole("button", { name: "Back To Mailcow" }));
    expect(within(tabs()).getByRole("tab", { name: "Logs" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByRole("heading", { level: 1, name: "Mailcow" })).toHaveFocus();
  });

  it("Changes: the note is under the change, and Result holds only the tag", async () => {
    await openMailcow("readWrite", (f) => {
      f.mailcowServer.changes.push({
        id: 900,
        at: Math.floor(Date.now() / 1000),
        actor: "admin@example.test",
        action: "mailcow.connection.saved",
        clientIp: null,
        details: { result: "done" },
      });
    });
    openTab("Changes");
    const note = await screen.findByText("Key value not recorded");
    const row = note.closest("tr");
    if (!row) throw new Error("no row");
    expect(note.closest("td")).toHaveAttribute("data-label", "What");
    expect(within(row).getByText("Done").closest("td")).toHaveTextContent(/^Done$/);
  });
});

describe("administration: mailcow, mailboxes", () => {
  it("a row says the quota and the person; a mailbox without a limit has no bar", async () => {
    await openMailcow("readWrite", (f) => {
      const lee = f.mailcowServer.mailboxes.find((b) => b.address === "lee.chen@example.test");
      if (lee) lee.quotaBytes = 0;
    });
    openTab("Mailboxes");
    const list = await screen.findByRole("list", { name: "Mailboxes" });
    const lee = within(list).getByRole("button", { name: /Lee Chen/ });
    expect(within(lee).getByText(/, No Limit$/)).toBeVisible();
    expect(within(lee).queryByRole("img")).toBeNull();
    expect(within(lee).getByText("No Person Linked")).toBeVisible();
    const near = within(list).getByRole("button", { name: /person@example\.test/ });
    expect(within(near).getByText("Near Quota")).toBeVisible();
    expect(screen.getByText(/^7 mailboxes in \d+ domains?, read /)).toBeVisible();
  });

  it("in a narrow window a mailbox opens in the list's place, with Back To Mailboxes", async () => {
    await openMailcow("readWrite");
    openTab("Mailboxes");
    const list = await screen.findByRole("list", { name: "Mailboxes" });
    // The narrow layout itself is CSS: this class says which of the two is shown.
    const both = list.closest(".mc-ld");
    expect(both).not.toHaveClass("open");
    fireEvent.change(screen.getByRole("searchbox", { name: "Search Mailboxes" }), {
      target: { value: "lee" },
    });
    fireEvent.click(within(list).getByRole("button", { name: /Lee Chen/ }));
    expect(both).toHaveClass("open");
    fireEvent.click(screen.getByRole("button", { name: "Back To Mailboxes", hidden: true }));
    expect(both).not.toHaveClass("open");
    expect(screen.getByRole("searchbox", { name: "Search Mailboxes" })).toHaveValue("lee");
    expect(within(list).getByRole("button", { name: /Lee Chen/ })).toHaveFocus();
  });

  it("lists mailboxes with filters and search", async () => {
    await openMailcow("readWrite");
    openTab("Mailboxes");
    const list = await screen.findByRole("list", { name: "Mailboxes" });
    expect(within(list).getAllByRole("button")).toHaveLength(7);
    // The page gets the count from the list after the list has shown, a render later.
    await waitFor(() => {
      expect(within(tabs()).getByRole("tab", { name: /^Mailboxes/ })).toHaveTextContent("7");
    });
    fireEvent.click(screen.getByRole("button", { name: "Sign-In Blocked" }));
    expect(within(list).getAllByRole("button")).toHaveLength(1);
    expect(within(list).getByText("Priya Nair")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Near Quota" }));
    expect(within(list).getAllByRole("button")).toHaveLength(1);
    expect(within(list).getByRole("button", { name: /Test Person/ })).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "All" }));
    fireEvent.change(screen.getByRole("searchbox", { name: "Search Mailboxes" }), {
      target: { value: "intern" },
    });
    expect(within(list).getAllByRole("button")).toHaveLength(1);
    expect(within(list).getByText("Former Intern")).toBeVisible();
  });

  it("blocks sign-in after Confirm It Is You once, then allows it again without asking", async () => {
    const { fake } = await openMailcow("readWrite");
    await openMailbox("Lee Chen");
    fireEvent.click(screen.getByRole("button", { name: "Block Sign-In" }));
    const dialog = await screen.findByRole("dialog", { name: "Block Sign-In For Lee Chen?" });
    expect(within(dialog).getByText(/within about 5 minutes/)).toBeVisible();
    expect(within(dialog).getByText(/Mail keeps arriving\. Nothing is deleted\./)).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Block Sign-In" }));
    await confirmWithPassword();
    expect(
      await screen.findByText(/Done: sign-in blocked for lee\.chen@example\.test/),
    ).toBeVisible();
    const box = () =>
      fake.mailcowServer.mailboxes.find((b) => b.address === "lee.chen@example.test");
    expect(box()?.state).toBe("sign_in_blocked");
    // The session is confirmed now: the next change does not ask again.
    fireEvent.click(await screen.findByRole("button", { name: "Allow Sign-In Again" }));
    expect(await screen.findByText(/Done: sign-in allowed again/)).toBeVisible();
    expect(screen.queryByRole("dialog", { name: "Confirm It Is You" })).toBeNull();
    expect(box()?.state).toBe("allowed");
  });

  it("a refused change says Mailcow refused it; a lost answer says it cannot tell", async () => {
    const { fake } = await openMailcow("readWrite");
    await openMailbox("Lee Chen");
    fake.mailcowServer.nextTroubles.push("refused");
    fireEvent.click(screen.getByRole("button", { name: "Block Sign-In" }));
    let dialog = await screen.findByRole("dialog", { name: "Block Sign-In For Lee Chen?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Block Sign-In" }));
    await confirmWithPassword();
    expect(await within(dialog).findByText("Mailcow Refused The Change.")).toBeVisible();
    expect(within(dialog).getByText(/Nothing was changed\./)).toBeVisible();

    fake.mailcowServer.nextTroubles.push("lost");
    fireEvent.click(within(dialog).getByRole("button", { name: "Try Again" }));
    dialog = await screen.findByRole("dialog", { name: "Block Sign-In For Lee Chen?" });
    expect(await within(dialog).findByText("Mailcow Did Not Answer.")).toBeVisible();
    expect(within(dialog).getByText(/cannot tell yet whether sign-in was blocked/)).toBeVisible();
  });

  it("Reset Password shows a one-time link once, with sign-in blocked by default", async () => {
    const { fake } = await openMailcow("readWrite");
    await openMailbox("Lee Chen");
    fireEvent.click(screen.getByRole("button", { name: "Reset Password" }));
    const dialog = await screen.findByRole("dialog", { name: "Reset Password For Lee Chen?" });
    expect(
      within(dialog).getByRole("checkbox", { name: "Block Sign-In Until The New Password Is Set" }),
    ).toBeChecked();
    expect(within(dialog).getByText(/valid for 24 hours/)).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Make Reset Link" }));
    await confirmWithPassword();
    const once = await screen.findByRole("dialog", {
      name: "Password Link For lee.chen@example.test",
    });
    const link = within(once).getByLabelText("Reset link").textContent;
    expect(link).toMatch(/\/mailbox-password#[A-Za-z0-9_-]{20,}$/);
    expect(within(once).getByText(/Shown once\./)).toBeVisible();
    expect(within(once).getByRole("button", { name: "Copy" })).toBeVisible();
    fireEvent.click(within(once).getByRole("button", { name: "Done, I Have Passed It On" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(document.body.textContent).not.toContain(link);
    const box = fake.mailcowServer.mailboxes.find((b) => b.address === "lee.chen@example.test");
    expect(box?.state).toBe("sign_in_blocked");
    // The token is not in the audit list.
    const token = link.split("#")[1] ?? "-";
    expect(JSON.stringify(fake.mailcowServer.changes)).not.toContain(token);

    // Withdraw Link stops the open link at once and writes nothing to Mailcow
    // (the page only reads the list again afterwards).
    const writes = () => fake.mailcowServer.mailcowCalls.filter((c) => !c.startsWith("get"));
    const before = writes().length;
    fireEvent.click(await screen.findByRole("button", { name: "Withdraw Link" }));
    expect(
      await screen.findByText(/the password link for lee\.chen@example\.test no longer works/),
    ).toBeVisible();
    expect(writes()).toHaveLength(before);
    expect(
      fake.mailcowServer.changes.some(
        (c) => c.action === "mailcow.mailbox.password_link_withdrawn",
      ),
    ).toBe(true);
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Withdraw Link" })).toBeNull();
    });
  });

  it("Add Mailbox adds a WeMailIt person by default and refuses a quota of 0", async () => {
    const { fake } = await openMailcow("readWrite");
    openTab("Mailboxes");
    fireEvent.click(await screen.findByRole("button", { name: "Add Mailbox" }));
    const dialog = await screen.findByRole("dialog", { name: "Add Mailbox" });
    expect(
      within(dialog).getByRole("checkbox", { name: "Also Add A WeMailIt Person" }),
    ).toBeChecked();
    fireEvent.change(within(dialog).getByRole("textbox", { name: "Address" }), {
      target: { value: "sam.new" },
    });
    fireEvent.change(within(dialog).getByRole("textbox", { name: "Name" }), {
      target: { value: "Sam New" },
    });
    fireEvent.change(within(dialog).getByRole("textbox", { name: "Quota" }), {
      target: { value: "0" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Add Mailbox" }));
    expect(within(dialog).getByText("Enter the quota in GB, more than 0.")).toBeVisible();
    expect(fake.mailcowServer.mailcowCalls.some((c) => c.includes("added"))).toBe(false);
    fireEvent.change(within(dialog).getByRole("textbox", { name: "Quota" }), {
      target: { value: "2" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Add Mailbox" }));
    await confirmWithPassword();
    const once = await screen.findByRole("dialog", {
      name: "Password Link For sam.new@example.test",
    });
    expect(
      within(once).getByText(/also added to WeMailIt as a person with role User/),
    ).toBeVisible();
    expect(fake.mailcowServer.mailboxes.some((b) => b.address === "sam.new@example.test")).toBe(
      true,
    );
  });

  it("Turn Off keeps the mail, and Delete only points to Mailcow", async () => {
    const { fake } = await openMailcow("readWrite");
    await openMailbox("Lee Chen");
    fireEvent.click(screen.getByRole("button", { name: "Delete…" }));
    const del = await screen.findByRole("dialog", { name: "Delete lee.chen@example.test?" });
    expect(
      within(del).getByText(/WeMailIt does not delete mailboxes, domains or mail\./),
    ).toBeVisible();
    const link = within(del).getByRole("link", { name: "Open Mailcow Admin Page" });
    expect(link).toHaveAttribute("href", "https://mail.example.test/admin");
    expect(link).toHaveAttribute("target", "_blank");
    expect(within(del).queryByRole("button", { name: /^Delete/ })).toBeNull();
    fireEvent.click(within(del).getByRole("button", { name: "Close" }));

    fireEvent.click(screen.getByRole("button", { name: "Turn Off Mailbox" }));
    const off = await screen.findByRole("dialog", { name: "Turn Off lee.chen@example.test?" });
    expect(within(off).getByText(/Nothing is deleted\./)).toBeVisible();
    fireEvent.click(within(off).getByRole("button", { name: "Turn Off Mailbox" }));
    await confirmWithPassword();
    expect(
      await screen.findByText(/is turned off in Mailcow\. Its messages are kept\./),
    ).toBeVisible();
    // No request to Mailcow was ever a delete.
    expect(fake.mailcowServer.mailcowCalls.join(" ")).not.toMatch(/delete/i);
  });
});

describe("administration: mailcow, other sections", () => {
  it("App Passwords: a new one is shown once and never again", async () => {
    const { fake } = await openMailcow("readWrite");
    openTab("App Passwords");
    expect(await screen.findByText("Phone Mail App")).toBeVisible();
    expect(screen.getByRole("button", { name: "Turn On Old Tablet" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "Create App Password" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Create App Password For Test Administrator",
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Create" }));
    expect(
      within(dialog).getByText("Give it a name, so it can be told apart later."),
    ).toBeVisible();
    fireEvent.change(within(dialog).getByRole("textbox", { name: "Name" }), {
      target: { value: "Work Laptop" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Create" }));
    await confirmWithPassword();
    const once = await screen.findByRole("dialog", { name: 'App Password "Work Laptop"' });
    const password = within(once).getByLabelText("App password").textContent;
    expect(password.length).toBeGreaterThanOrEqual(16);
    fireEvent.click(within(once).getByRole("button", { name: "Done, I Have Passed It On" }));
    expect(await screen.findByText(/The password was not recorded\./)).toBeVisible();
    expect(document.body.textContent).not.toContain(password);
    expect(JSON.stringify(fake.mailcowServer.changes)).not.toContain(password);
  });

  it("Quarantine: who, what and why; Release says it trains the filter and leaves", async () => {
    const { fake } = await openMailcow("readWrite");
    openTab("Quarantine");
    expect(await screen.findByText("Your account is on hold")).toBeVisible();
    expect(screen.getByText("18.4")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: 'Release "Your account is on hold"' }));
    const dialog = await screen.findByRole("dialog", {
      name: "Release This Message To person@example.test?",
    });
    expect(within(dialog).getByText(/teaches its spam filter/)).toBeVisible();
    expect(within(dialog).getByText(/removes it from\s+the quarantine/)).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Release Message" }));
    await confirmWithPassword();
    expect(await screen.findByText(/The spam filter learned it is not spam/)).toBeVisible();
    expect(fake.mailcowServer.quarantine).toHaveLength(1);

    fireEvent.click(screen.getByRole("button", { name: "About Deleting Quarantined Mail" }));
    const about = await screen.findByRole("dialog", { name: "Deleting Quarantined Mail" });
    expect(within(about).getByText(/WeMailIt never\s+permanently deletes mail/)).toBeVisible();
  });

  it("Mail Queue, Domains, Logs, Changes and Overview read without changing", async () => {
    const { fake } = await openMailcow("readWrite");
    openTab("Mail Queue");
    expect(await screen.findByText(/Waiting \(deferred\): connection timed out/)).toBeVisible();
    expect(screen.getByRole("button", { name: "Retry 4A7F21C9E3" })).toBeEnabled();
    openTab("Domains");
    expect(await screen.findByText(/^Read-only in WeMailIt\./)).toBeVisible();
    fireEvent.change(screen.getByRole("searchbox", { name: "Search Domains" }), {
      target: { value: "no such domain" },
    });
    expect(screen.getByText("Nothing matches.")).toBeVisible();
    openTab("Logs");
    expect(await screen.findByRole("log", { name: "Log lines" })).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Spam Filter" }));
    expect(screen.getByRole("button", { name: "Spam Filter" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByText(/^Spam filter \(Rspamd\)/)).toBeVisible();
    // What is left to Mailcow's own admin page is a panel on Overview.
    openTab("Overview");
    expect(
      await screen.findByRole("heading", { name: "Done In Mailcow's Admin Page" }),
    ).toBeVisible();
    expect(screen.getByText("DKIM Keys")).toBeVisible();
    openTab("Changes");
    expect(await screen.findByText("No changes yet.")).toBeVisible();
    // Reads only: nothing was recorded as a change.
    expect(fake.mailcowServer.changes).toHaveLength(0);
  });
});

/** The link shown once, then closed with Done. */
async function takeLink(address: string): Promise<string> {
  const once = await screen.findByRole("dialog", { name: `Password Link For ${address}` });
  const link = within(once).getByLabelText("Reset link").textContent;
  fireEvent.click(within(once).getByRole("button", { name: "Done, I Have Passed It On" }));
  await waitFor(() => {
    expect(screen.queryByRole("dialog")).toBeNull();
  });
  return link;
}

function useLink(fake: FakeServer, link: string) {
  const token = link.split("#")[1] ?? "";
  return fake.mailcowServer.publicRoute("POST", "/mailbox-password/set", {
    token,
    password: "A-New-Pa55phrase-Harbor",
  });
}

const stateOf = (fake: FakeServer, address: string) =>
  fake.mailcowServer.mailboxes.find((b) => b.address === address)?.state;

describe("administration: mailcow, code review", () => {
  it("a newer link carries a block WeMailIt set, and never lifts an administrator's", async () => {
    const { fake } = await openMailcow("readWrite");
    await openMailbox("Lee Chen");
    fireEvent.click(screen.getByRole("button", { name: "Reset Password" }));
    let dialog = await screen.findByRole("dialog", { name: "Reset Password For Lee Chen?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Make Reset Link" }));
    await confirmWithPassword();
    await takeLink("lee.chen@example.test");
    expect(stateOf(fake, "lee.chen@example.test")).toBe("sign_in_blocked");
    // A second link: the block is carried and the dialog says so.
    fireEvent.click(await screen.findByRole("button", { name: "Reset Password" }));
    dialog = await screen.findByRole("dialog", { name: "Reset Password For Lee Chen?" });
    expect(within(dialog).queryByRole("checkbox")).toBeNull();
    expect(within(dialog).getByText("Sign-in stays blocked until the link is used.")).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Make Reset Link" }));
    const once = await screen.findByRole("dialog", {
      name: "Password Link For lee.chen@example.test",
    });
    expect(within(once).getByText(/setting it allows sign-in again/)).toBeVisible();
    const link = await takeLink("lee.chen@example.test");
    expect(useLink(fake, link).status).toBe(204);
    expect(stateOf(fake, "lee.chen@example.test")).toBe("allowed");

    // Priya was blocked by an administrator: the link never lifts that.
    await openMailbox("Priya Nair");
    fireEvent.click(screen.getByRole("button", { name: "Reset Password" }));
    dialog = await screen.findByRole("dialog", { name: "Reset Password For Priya Nair?" });
    expect(
      within(dialog).getByText("Sign-in stays blocked after the new password is set."),
    ).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Make Reset Link" }));
    const priya = await screen.findByRole("dialog", {
      name: "Password Link For priya.nair@example.net",
    });
    expect(within(priya).getByText(/an administrator blocked it/)).toBeVisible();
    const second = await takeLink("priya.nair@example.net");
    expect(useLink(fake, second).status).toBe(204);
    expect(stateOf(fake, "priya.nair@example.net")).toBe("sign_in_blocked");
    // Changes says what happened, in words.
    openTab("Changes");
    expect(
      await screen.findByText(
        /Made a password reset link for priya\.nair@example\.net \(sign-in stays blocked\)/,
      ),
    ).toBeVisible();
    expect(
      screen.getAllByText(/a newer link replaced it|Made a password reset link for lee/).length,
    ).toBeGreaterThan(0);
  });

  it("a link made after an administrator's block, and one on the server's public address", async () => {
    const { fake } = await openMailcow("readWrite", (f) => {
      f.mailcowServer.linkBase = "https://wemailit.example.test/";
    });
    await openMailbox("Lee Chen");
    fireEvent.click(screen.getByRole("button", { name: "Reset Password" }));
    let dialog = await screen.findByRole("dialog", { name: "Reset Password For Lee Chen?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Make Reset Link" }));
    await confirmWithPassword();
    const first = await takeLink("lee.chen@example.test");
    expect(first).toMatch(/^https:\/\/wemailit\.example\.test\/mailbox-password#/);
    // The administrator blocks sign-in themselves: the block is theirs now.
    fireEvent.click(await screen.findByRole("button", { name: "Reset Password" }));
    dialog = await screen.findByRole("dialog", { name: "Reset Password For Lee Chen?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(
      fake.mailcowServer.adminRoute(
        "POST",
        "/admin/mailcow/mailboxes/lee.chen%40example.test/state",
        ADMIN_CALLER,
        { state: "sign_in_blocked" },
      ).status,
    ).toBe(200);
    openTab("Overview");
    await openMailbox("Lee Chen");
    fireEvent.click(await screen.findByRole("button", { name: "Reset Password" }));
    dialog = await screen.findByRole("dialog", { name: "Reset Password For Lee Chen?" });
    expect(
      within(dialog).getByText("Sign-in stays blocked after the new password is set."),
    ).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Make Reset Link" }));
    const link = await takeLink("lee.chen@example.test");
    expect(useLink(fake, link).status).toBe(204);
    expect(stateOf(fake, "lee.chen@example.test")).toBe("sign_in_blocked");
  });

  it("Add Mailbox after a lost answer: Try Again goes on to the link, never adds twice", async () => {
    const { fake } = await openMailcow("readWrite");
    openTab("Mailboxes");
    fireEvent.click(await screen.findByRole("button", { name: "Add Mailbox" }));
    const dialog = await screen.findByRole("dialog", { name: "Add Mailbox" });
    fireEvent.change(within(dialog).getByRole("textbox", { name: "Address" }), {
      target: { value: "sam.new" },
    });
    fireEvent.change(within(dialog).getByRole("textbox", { name: "Name" }), {
      target: { value: "Sam New" },
    });
    fake.mailcowServer.nextTroubles.push("lost");
    fireEvent.click(within(dialog).getByRole("button", { name: "Add Mailbox" }));
    await confirmWithPassword();
    expect(await within(dialog).findByText("Mailcow Did Not Answer.")).toBeVisible();
    expect(within(dialog).getByText(/it is not added twice/)).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Try Again" }));
    const link = await takeLink("sam.new@example.test");
    const adds = fake.mailcowServer.mailcowCalls.filter((c) =>
      c.startsWith("mailcow.mailbox.added"),
    );
    expect(adds).toHaveLength(1);
    expect(
      fake.mailcowServer.mailboxes.filter((b) => b.address === "sam.new@example.test"),
    ).toHaveLength(1);
    expect(useLink(fake, link).status).toBe(204);
    expect(stateOf(fake, "sam.new@example.test")).toBe("allowed");
  });

  it("Create App Password after a lost answer reads first and offers Turn Off", async () => {
    const { fake } = await openMailcow("readWrite");
    openTab("App Passwords");
    expect(await screen.findByText("Phone Mail App")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Create App Password" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Create App Password For Test Administrator",
    });
    fireEvent.change(within(dialog).getByRole("textbox", { name: "Name" }), {
      target: { value: "Work Laptop" },
    });
    fake.mailcowServer.nextTroubles.push("lost");
    fireEvent.click(within(dialog).getByRole("button", { name: "Create" }));
    await confirmWithPassword();
    expect(await within(dialog).findByText("Mailcow Did Not Answer.")).toBeVisible();
    expect(within(dialog).queryByRole("button", { name: "Create" })).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "Check In Mailcow" }));
    expect(
      await within(dialog).findByText("It Was Made, But Nobody Has Its Password."),
    ).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Turn It Off" }));
    expect(await within(dialog).findByText("Turned Off.")).toBeVisible();
    const laptops = () =>
      (fake.mailcowServer.appPasswords.get("admin@example.test") ?? []).filter(
        (p) => p.name === "Work Laptop",
      );
    expect(laptops()).toHaveLength(1);
    expect(laptops()[0]?.active).toBe(false);
    // Create now makes a new one, shown once.
    fireEvent.click(within(dialog).getByRole("button", { name: "Create" }));
    expect(await screen.findByRole("dialog", { name: 'App Password "Work Laptop"' })).toBeVisible();
    expect(laptops()).toHaveLength(2);
  });

  it("Create App Password after a lost answer that made nothing creates on the next press", async () => {
    const { fake } = await openMailcow("readWrite");
    openTab("App Passwords");
    expect(await screen.findByText("Phone Mail App")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Create App Password" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Create App Password For Test Administrator",
    });
    fireEvent.change(within(dialog).getByRole("textbox", { name: "Name" }), {
      target: { value: "Tablet" },
    });
    fake.mailcowServer.nextTroubles.push("timeout");
    fireEvent.click(within(dialog).getByRole("button", { name: "Create" }));
    await confirmWithPassword();
    expect(await within(dialog).findByText("Mailcow Could Not Be Reached.")).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Create" }));
    expect(await screen.findByRole("dialog", { name: 'App Password "Tablet"' })).toBeVisible();
  });

  it("App Passwords never shows the previous mailbox's rows while the next loads", async () => {
    await openMailcow("readWrite");
    openTab("App Passwords");
    expect(await screen.findByText("Phone Mail App")).toBeVisible();
    fireEvent.change(screen.getByRole("combobox"), { target: { value: "person@example.test" } });
    expect(screen.queryByText("Phone Mail App")).toBeNull();
    expect(await screen.findByText("This mailbox has no app passwords.")).toBeVisible();
  });

  it("Access By Protocol sends only what changed, and refuses when Mailcow moved", async () => {
    const { fake } = await openMailcow("readWrite");
    await openMailbox("Lee Chen");
    const lee = () =>
      fake.mailcowServer.mailboxes.find((b) => b.address === "lee.chen@example.test");
    fireEvent.click(screen.getByRole("checkbox", { name: "IMAP" }));
    // Changed in Mailcow meanwhile, on a setting the administrator left alone.
    const box = lee();
    if (!box) throw new Error("no mailbox");
    box.protocols.pop3 = true;
    fireEvent.click(screen.getByRole("button", { name: "Save Access" }));
    await confirmWithPassword();
    expect(await screen.findByText(/access by protocol saved/)).toBeVisible();
    expect(box.protocols.imap).toBe(false);
    expect(box.protocols.pop3).toBe(true);
    // Refresh shows what Mailcow has now.
    await waitFor(() => {
      expect(screen.getByRole("checkbox", { name: "POP3" })).toBeChecked();
    });
    // The administrator changes a setting that was then changed in Mailcow too.
    fireEvent.click(screen.getByRole("checkbox", { name: "SMTP (Sending)" }));
    box.protocols.smtp = false;
    const writes = fake.mailcowServer.mailcowCalls.filter((c) => !c.startsWith("get")).length;
    fireEvent.click(screen.getByRole("button", { name: "Save Access" }));
    expect(await screen.findByText(/changed in Mailcow since this page read them/)).toBeVisible();
    expect(fake.mailcowServer.mailcowCalls.filter((c) => !c.startsWith("get"))).toHaveLength(
      writes,
    );
  });

  it("an alias with a special target can be pointed at addresses", async () => {
    const { fake } = await openMailcow("readWrite", (f) => {
      f.mailcowServer.aliases.push({
        id: 9,
        address: "void@example.test",
        goto: [],
        special: "discard",
        active: true,
      });
      f.mailcowServer.aliases.push({
        id: 10,
        address: "partner@example.test",
        goto: ["someone@elsewhere.example"],
        special: null,
        active: true,
      });
    });
    openTab("Aliases");
    const partner = await screen.findByRole("row", { name: /partner@example\.test/ });
    expect(await within(partner).findByText("not a mailbox in Mailcow")).toBeVisible();
    expect(within(partner).queryByRole("button", { name: /^Open Mailbox/ })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Change Where void@example.test Goes" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Change Where void@example.test Goes",
    });
    expect(within(dialog).getByText(/Addresses entered here replace that/)).toBeVisible();
    fireEvent.change(within(dialog).getByRole("textbox", { name: "Mail Goes To" }), {
      target: { value: "info@example.test" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Save Change" }));
    await confirmWithPassword();
    expect(await screen.findByText(/now goes where you set/)).toBeVisible();
    const alias = fake.mailcowServer.aliases.find((a) => a.id === 9);
    expect(alias?.special).toBeNull();
    expect(alias?.goto).toEqual(["info@example.test"]);
  });

  it("a shown-once link asks before Escape closes it uncopied", async () => {
    await openMailcow("readWrite");
    await openMailbox("Lee Chen");
    fireEvent.click(screen.getByRole("button", { name: "Reset Password" }));
    const dialog = await screen.findByRole("dialog", { name: "Reset Password For Lee Chen?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Make Reset Link" }));
    await confirmWithPassword();
    const once = await screen.findByRole("dialog", {
      name: "Password Link For lee.chen@example.test",
    });
    fireEvent.keyDown(once, { key: "Escape" });
    expect(within(once).getByText("Close without the link?")).toBeVisible();
    fireEvent.click(within(once).getByRole("button", { name: "Keep It Open" }));
    expect(within(once).queryByText("Close without the link?")).toBeNull();
    expect(once).toBeInTheDocument();
    fireEvent.keyDown(once, { key: "Escape" });
    fireEvent.click(within(once).getByRole("button", { name: "Close Without It" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
  });

  it("No Limit, partly read pages, skipped mailboxes, and Withdraw Link in recovery", async () => {
    const { fake } = await openMailcow("readWrite", (f) => {
      const lee = f.mailcowServer.mailboxes.find((b) => b.address === "lee.chen@example.test");
      if (lee) lee.quotaBytes = 0;
      f.mailcowServer.skippedMailboxes = 2;
      const q = f.mailcowServer.quarantine[0];
      if (q) {
        q.reasons = null;
        q.reasonsFailed = true;
      }
      expect(
        f.mailcowServer.adminRoute(
          "POST",
          "/admin/mailcow/mailboxes/lee.chen%40example.test/password-link",
          ADMIN_CALLER,
          { blockSignIn: false },
        ).status,
      ).toBe(200);
      f.sessionsFromRecovery();
    });
    await openMailbox("Lee Chen");
    expect(screen.getAllByText(/No Limit/).length).toBeGreaterThan(0);
    backToList();
    expect(screen.getByText(/2 more mailboxes in Mailcow are not shown/)).toBeVisible();
    await openMailbox("Lee Chen");
    const withdraw = screen.getByRole("button", { name: "Withdraw Link" });
    expect(withdraw).toBeDisabled();
    expect(withdraw).toHaveAccessibleDescription(/recovery sign-in/);
    openTab("Quarantine");
    expect(await screen.findByText("Partly Read.")).toBeVisible();
    expect(screen.getByText("Could not be read (Try Again)")).toBeVisible();
    expect(fake.mailcowServer.changes.length).toBeGreaterThan(0);
  });
});

const ADMIN_CALLER = {
  email: "admin@example.test",
  administrator: true,
  recovery: false,
  proofOk: true,
  sessionId: "test-session",
};

const RECOVERY_CALLER = { ...ADMIN_CALLER, recovery: true, sessionId: "recovery-session" };

describe("administration: mailcow, Link To Me", () => {
  const access = () => screen.getByRole("region", { name: "Your Access" });
  const ask = (address: string) => screen.findByRole("dialog", { name: `Link ${address} To You?` });

  it("links a shared mailbox after its own Confirm It Is You, then unlinks it", async () => {
    const { fake } = await openMailcow("readWrite");
    await openMailbox("Info (Shared)");
    expect(within(access()).getByText(/^Read and send from this mailbox/)).toBeVisible();
    fireEvent.click(within(access()).getByRole("button", { name: "Link To Me" }));
    const dialog = await ask("info@example.test");
    // Shared: no tick needed.
    expect(within(dialog).queryByRole("checkbox")).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "Link Mailbox" }));
    const confirm = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    expect(within(confirm).getByText(/To link info@example\.test to you/)).toBeVisible();
    await confirmWithPassword();
    const toast = await screen.findByText(
      "Done: info@example.test is linked to you. Its mail is being downloaded. Recorded under Changes.",
    );
    expect(toast).toBeVisible();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(await within(access()).findByText("Linked to you")).toBeVisible();
    expect(screen.getAllByText("Linked To You").length).toBeGreaterThan(1);
    // What it allows: reading, sending, filters and calendars; not POP3 or ActiveSync.
    const app = fake.mailcowServer.appPasswords.get("info@example.test")?.at(-1);
    expect(app).toMatchObject({ active: true, protocols: ["imap", "smtp", "dav", "sieve"] });

    // The filter shows it alone.
    backToList();
    fireEvent.click(screen.getByRole("button", { name: "Linked To You" }));
    expect(
      within(screen.getByRole("list", { name: "Mailboxes" })).getAllByRole("button"),
    ).toHaveLength(1);

    await openMailbox("Info (Shared)");
    fireEvent.click(within(access()).getByRole("button", { name: "Unlink" }));
    const unlink = await screen.findByRole("dialog", {
      name: "Unlink info@example.test From You?",
    });
    fireEvent.click(within(unlink).getByRole("button", { name: "Unlink Mailbox" }));
    // The confirmation was used up by the link.
    await confirmWithPassword();
    expect(await screen.findByText(/its app password is turned off in Mailcow\./)).toBeVisible();
    expect(await within(access()).findByRole("button", { name: "Link To Me" })).toBeEnabled();
    expect(app?.active).toBe(false);

    openTab("Changes");
    expect(await screen.findByText(/^Linked info@example\.test to /)).toBeVisible();
    expect(screen.getByText("App password made; value not recorded")).toBeVisible();
    expect(screen.getByText(/^Unlinked info@example\.test from /)).toBeVisible();
    expect(screen.getByText("App password turned off in Mailcow")).toBeVisible();
  });

  it("a person's mailbox needs the tick, and every link asks again", async () => {
    const { fake } = await openMailcow("readWrite");
    fake.confirmMailcowForSession();
    await openMailbox("Test Person");
    fireEvent.click(within(access()).getByRole("button", { name: "Link To Me" }));
    const dialog = await ask("person@example.test");
    expect(within(dialog).getByText(/^This Is .*s Mailbox\.$/)).toBeVisible();
    const go = within(dialog).getByRole("button", { name: "Link Mailbox" });
    expect(go).toBeDisabled();
    fireEvent.click(within(dialog).getByLabelText("I am allowed to open this mailbox"));
    expect(go).toBeEnabled();
    fireEvent.click(go);
    await confirmWithPassword();
    expect(await within(access()).findByText("Linked to you")).toBeVisible();

    await openMailbox("Info (Shared)");
    fireEvent.click(await within(access()).findByRole("button", { name: "Link To Me" }));
    fireEvent.click(
      within(await ask("info@example.test")).getByRole("button", { name: "Link Mailbox" }),
    );
    expect(await screen.findByRole("dialog", { name: "Confirm It Is You" })).toBeVisible();
  });

  it("says why a link failed, and Try Again links it", async () => {
    const { fake } = await openMailcow("readWrite");
    await openMailbox("Info (Shared)");
    fake.mailcowServer.linkNotAccepted = true;
    fireEvent.click(within(access()).getByRole("button", { name: "Link To Me" }));
    fireEvent.click(
      within(await ask("info@example.test")).getByRole("button", { name: "Link Mailbox" }),
    );
    await confirmWithPassword();
    expect(await within(access()).findByText("Not Linked.")).toBeVisible();
    expect(within(access()).getByRole("alert")).toHaveTextContent(
      /turned it off again and kept nothing/,
    );
    expect(fake.mailcowServer.administratorLinks).toHaveLength(0);

    fake.mailcowServer.linkNotAccepted = false;
    fake.mailcowServer.nextTroubles.push("lost");
    fireEvent.click(within(access()).getByRole("button", { name: "Try Again" }));
    await confirmWithPassword();
    expect(await within(access()).findByText("Mailcow Did Not Answer.")).toBeVisible();
    fireEvent.click(within(access()).getByRole("button", { name: "Try Again" }));
    await confirmWithPassword();
    expect(await within(access()).findByText("Linked to you")).toBeVisible();
  });

  it("a link that stopped working offers Link Again and Unlink", async () => {
    await openMailcow("readWrite", (fake) => {
      fake.mailcowServer.administratorLinks.push({
        owner: FAKE_ADMIN.email,
        mailbox: "info@example.test",
        accountId: "901",
        linkedAt: 1,
        appPasswordId: 0,
        stopped: true,
      });
    });
    await openMailbox("Info (Shared)");
    expect(within(access()).getByText("The Link Stopped Working.")).toBeVisible();
    fireEvent.click(within(access()).getByRole("button", { name: "Link Again" }));
    fireEvent.click(
      within(await ask("info@example.test")).getByRole("button", { name: "Link Mailbox" }),
    );
    await confirmWithPassword();
    expect(await within(access()).findByText("Linked to you")).toBeVisible();
  });

  it("with changes off: Link To Me says why, and Unlink still works", async () => {
    const { fake } = await openMailcow("changesOff", (f) => {
      f.mailcowServer.administratorLinks.push({
        owner: FAKE_ADMIN.email,
        mailbox: "info@example.test",
        accountId: "901",
        linkedAt: 1,
        appPasswordId: 0,
        stopped: false,
      });
    });
    await openMailbox("Lee Chen");
    expect(within(access()).getByRole("button", { name: "Link To Me" })).toBeDisabled();
    expect(
      within(access()).getByText("Changes are off. Allow them in the line above."),
    ).toBeVisible();
    await openMailbox("Info (Shared)");
    fireEvent.click(within(access()).getByRole("button", { name: "Unlink" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Unlink info@example.test From You?",
    });
    expect(within(dialog).getByText("The App Password Stays On In Mailcow.")).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Unlink Mailbox" }));
    await confirmWithPassword();
    expect(await screen.findByText(/still on in Mailcow, but nobody has it\./)).toBeVisible();
    expect(fake.mailcowServer.administratorLinks).toHaveLength(0);
  });

  it("your own mailbox has no Link To Me", async () => {
    await openMailcow("readWrite");
    await openMailbox("Test Administrator");
    expect(within(access()).getByText("This is your own mailbox.")).toBeVisible();
    expect(within(access()).queryByRole("button")).toBeNull();
  });
});
