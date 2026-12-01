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
  await screen.findByRole("heading", { level: 1, name: "Two-Step Verification" });
  const nav = screen.getByRole("navigation", { name: "Administration" });
  fireEvent.click(within(nav).getByRole("button", { name: "Mailcow" }));
  // The status is read first ("Loading…"), then the page shows.
  await waitFor(() => {
    expect(screen.queryByText("Loading…")).toBeNull();
  });
  const title = await screen.findByRole("heading", { level: 1, name: /^Mailcow/ });
  return { fake, title, nav };
}

const tabs = () => screen.getByRole("navigation", { name: "Mailcow" });
function openTab(name: string) {
  fireEvent.click(within(tabs()).getByRole("button", { name: new RegExp(`^${name}`) }));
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

async function openMailbox(name: string) {
  openTab("Mailboxes");
  const list = await screen.findByRole("list", { name: "Mailboxes" });
  fireEvent.click(within(list).getByRole("button", { name: new RegExp(name) }));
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
    expect(await screen.findByRole("heading", { level: 1, name: /Changes Allowed/ })).toBeVisible();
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
    const banner = screen.getByText("Changes Allowed.").closest(".callout");
    if (!(banner instanceof HTMLElement)) throw new Error("no banner");
    expect(within(banner).getByText(/Nothing is ever deleted from here\./)).toBeVisible();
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
    expect(await screen.findByText(/The saved\s+key could make changes/)).toBeVisible();
    await openMailbox("Lee Chen");
    const block = screen.getByRole("button", { name: "Block Sign-In" });
    expect(block).toBeDisabled();
    expect(block).toHaveAccessibleDescription(/Changes are switched off/);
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
      fake.mailcowServer.nextTroubles.push("unreachable");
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
    expect(await screen.findByText("Recovery session.")).toBeVisible();
    await openMailbox("Lee Chen");
    expect(screen.getByRole("button", { name: "Block Sign-In" })).toHaveAccessibleDescription(
      /recovery sign-in/,
    );
  });
});

describe("administration: mailcow, mailboxes", () => {
  it("lists mailboxes with filters and search", async () => {
    await openMailcow("readWrite");
    openTab("Mailboxes");
    const list = await screen.findByRole("list", { name: "Mailboxes" });
    expect(within(list).getAllByRole("button")).toHaveLength(6);
    expect(within(tabs()).getByRole("button", { name: /^Mailboxes/ })).toHaveTextContent("6");
    fireEvent.click(screen.getByRole("button", { name: "Sign-In Blocked" }));
    expect(within(list).getAllByRole("button")).toHaveLength(1);
    expect(within(list).getByText("Priya Nair")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Near Quota" }));
    expect(within(list).getByText("Test Person")).toBeVisible();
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

  it("Mail Queue, Domains, Logs, Changes and More In Mailcow read without changing", async () => {
    const { fake } = await openMailcow("readWrite");
    openTab("Mail Queue");
    expect(await screen.findByText(/Waiting \(deferred\): connection timed out/)).toBeVisible();
    expect(screen.getByRole("button", { name: "Retry 4A7F21C9E3" })).toBeEnabled();
    openTab("Domains");
    expect(await screen.findByText("Read-only in WeMailIt")).toBeVisible();
    expect(screen.getByRole("link", { name: "Change In Mailcow" })).toBeVisible();
    openTab("Logs");
    expect(await screen.findByRole("log", { name: "Log lines" })).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Spam Filter" }));
    expect(screen.getByRole("button", { name: "Spam Filter" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    openTab("More In Mailcow");
    expect(await screen.findByText("DKIM Keys")).toBeVisible();
    openTab("Changes");
    expect(await screen.findByText("No changes yet.")).toBeVisible();
    // Reads only: nothing was recorded as a change.
    expect(fake.mailcowServer.changes).toHaveLength(0);
  });
});
