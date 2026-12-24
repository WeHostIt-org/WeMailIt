import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FakeServer } from "../api/fake.ts";
import { createDesktopHost, type Invoke } from "../api/tauri.ts";
import { memoryFirstRunStore } from "../start/firstRun.ts";
import { engineOk } from "../test/renderApp.tsx";
import { failedSyncLine, portLabel, serverProblem, syncedLabel, syncWhen } from "./text.ts";

const PASSWORD = "mailbox-password-1";
const NEW_PASSWORD = "mailbox-password-2";

const mailcow = (host: string) => ({
  imap: { host, port: 993, security: "tls" },
  smtp: { host, port: 587, security: "starttls" },
});

function account(id: string, email: string, extra: Record<string, unknown> = {}) {
  return {
    id,
    email,
    displayName: "Dana Reyes",
    kind: "mailcow",
    ...mailcow(`mail.${email.split("@")[1] ?? ""}`),
    lastSyncedAt: null,
    state: null,
    ...extra,
  };
}

/** `account_lookup` when the domain publishes nothing. */
const nothingPublished = (domain: string) => ({
  domain,
  found: null,
  tried: [
    { source: "autoconfig_host", problem: "not_published" },
    { source: "well_known", problem: "unreachable" },
  ],
});

/** A suggested server of `account_lookup`. */
const suggested = (
  host: string,
  port: number,
  security: "tls" | "starttls",
  extra: Record<string, unknown> = {},
) => ({ host, port, security, place: "in_domain", addresses: "public", username: null, ...extra });

/** `account_lookup` when `autoconfig.<domain>` publishes settings. */
const published = (
  domain: string,
  imap: ReturnType<typeof suggested>,
  smtp: ReturnType<typeof suggested>,
  extra: Record<string, unknown> = {},
) => ({
  domain,
  found: {
    source: "autoconfig_host",
    sourceAddress: `https://autoconfig.${domain}/mail/config-v1.1.xml`,
    imap,
    smtp,
    refused: 0,
    ...extra,
  },
  tried: [],
});

type Answer = (args: Record<string, unknown>) => unknown;

/** Rejects like Tauri: with the command's error value. */
class Rejection {
  constructor(readonly error: unknown) {}
}
const reject = (error: unknown) => new Rejection(error);

/**
 * The desktop engine over a fake `invoke`: the mail commands answer an empty mailbox,
 * the account commands come from `answers` (a value, a Rejection, or a function of the
 * arguments that returns one of those or a promise).
 */
function desktop(accounts: unknown[], answers: Record<string, Answer> = {}) {
  let list = accounts;
  const invoke = vi.fn<Invoke>(async (command, args) => {
    if (command in answers) {
      const value: unknown = await answers[command]?.(args);
      // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
      if (value instanceof Rejection) return Promise.reject(value.error);
      return value;
    }
    switch (command) {
      case "startup_status":
        return { status: "ok", dataDir: "G:/data" };
      case "mail_accounts":
        return list.map((a) => {
          const { id, email, displayName } = a as {
            id: string;
            email: string;
            displayName: string;
          };
          return { id, email, displayName };
        });
      case "account_list":
        return list;
      case "mail_folders":
        return [];
      default:
        // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
        return Promise.reject({ status: 404, code: "not_found", message: "Not found." });
    }
  });
  return {
    host: createDesktopHost(invoke),
    invoke,
    setList: (next: unknown[]) => {
      list = next;
    },
  };
}

function renderDesktop(host: ReturnType<typeof desktop>["host"], firstRunDone = true) {
  const firstRun = memoryFirstRunStore(firstRunDone);
  render(
    <App
      clients={new FakeServer({ start: "unreachable" })}
      runtime="desktop"
      desktop={host}
      firstRun={firstRun}
      loadEngineInfo={engineOk}
      initialSidebarOpen
    />,
  );
  return firstRun;
}

async function openAccounts() {
  fireEvent.click(await screen.findByRole("button", { name: "Settings" }));
  return screen.findByRole("heading", { level: 1, name: "Accounts" });
}

const type = (label: string | RegExp, value: string) => {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
};
const click = (name: string | RegExp) => {
  fireEvent.click(screen.getByRole("button", { name }));
};
const calls = (invoke: ReturnType<typeof desktop>["invoke"], command: string) =>
  invoke.mock.calls.filter(([c]) => c === command).map(([, args]) => args);

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

describe("account texts", () => {
  const now = new Date(2026, 10, 22, 12, 0);
  const at = (d: Date) => d.getTime() / 1000;

  it("formats ports, last sync and failed syncs", () => {
    expect(portLabel({ host: "x", port: 993, security: "tls" })).toBe("993 · TLS");
    expect(portLabel({ host: "x", port: 587, security: "starttls" })).toBe("587 · STARTTLS");
    expect(syncedLabel(null, now)).toBe("Not Synced Yet");
    expect(syncedLabel(at(new Date(2026, 10, 22, 10, 32)), now)).toBe("Today, 10:32");
    expect(syncedLabel(at(new Date(2026, 10, 21, 17, 5)), now)).toBe("Yesterday, 17:05");
    expect(syncedLabel(at(new Date(2026, 10, 18, 9, 0)), now)).toBe("18 November 2026");
    expect(syncWhen(at(new Date(2026, 10, 22, 10, 32)), now)).toBe("today's sync at 10:32");
    expect(syncWhen(at(new Date(2026, 10, 18, 9, 0)), now)).toBe("the sync on 18 November 2026");
    expect(failedSyncLine(at(new Date(2026, 10, 22, 10, 32)), now, true)).toBe(
      "Today's sync was refused.",
    );
    expect(failedSyncLine(at(new Date(2026, 10, 20, 10, 32)), now, false)).toBe(
      "The last sync could not connect.",
    );
  });

  it("names the server and the port in connection problems", () => {
    const server = { host: "mail.example.com", port: 143, security: "starttls" as const };
    expect(serverProblem("certificate", server, "x").title).toBe(
      "WeMailIt Will Not Connect To mail.example.com.",
    );
    expect(serverProblem("not_encrypted", server, "x").paragraphs[0]).toMatch(/^On port 143/);
    expect(serverProblem("something_new", server, "Fallback.").paragraphs).toEqual(["Fallback."]);
  });
});

describe("desktop settings: accounts", () => {
  it("lists the accounts with their servers and status", async () => {
    const synced = Math.floor(Date.now() / 1000);
    const engine = desktop([
      account("1", "dana@example.com", {
        lastSyncedAt: synced,
        state: { status: "connected", at: synced },
      }),
      account("2", "dana.reyes@example.org", { state: { status: "password_needed", at: synced } }),
      account("3", "family@example.net", {
        kind: "imap",
        imap: { host: "imap.example.net", port: 993, security: "tls" },
        smtp: { host: "smtp.example.net", port: 465, security: "tls" },
        state: { status: "cannot_connect", at: synced },
      }),
      account("4", "new@example.com"),
    ]);
    renderDesktop(engine.host);
    await openAccounts();

    const card = (email: string) => screen.getByRole("region", { name: email });
    await screen.findByRole("heading", { level: 2, name: "dana@example.com" });
    expect(within(card("dana@example.com")).getByText("Connected")).toBeInTheDocument();
    expect(
      within(card("dana@example.com")).getByText("Sent As Dana Reyes · Mailcow"),
    ).toBeInTheDocument();
    expect(within(card("dana@example.com")).getByText(/^Today, /)).toBeInTheDocument();

    const pw = card("dana.reyes@example.org");
    expect(within(pw).getByText("Password Needed")).toBeInTheDocument();
    expect(within(pw).getByText(/no longer accepts the saved password/)).toBeInTheDocument();
    expect(within(pw).getByRole("button", { name: /^Change Password For/ })).toHaveClass(
      "btn-primary",
    );

    const down = card("family@example.net");
    expect(within(down).getByText("Cannot Connect")).toBeInTheDocument();
    expect(within(down).getByText(/Could not reach imap\.example\.net/)).toBeInTheDocument();
    expect(within(down).getByText("Port 465 · TLS")).toBeInTheDocument();
    expect(within(down).getByText("Sent As Dana Reyes · IMAP")).toBeInTheDocument();

    // Never synced or checked: no status, no last sync.
    const fresh = card("new@example.com");
    expect(within(fresh).queryByText(/Connected|Password Needed|Cannot Connect/)).toBeNull();
    expect(within(fresh).getByText("Not Synced Yet")).toBeInTheDocument();

    expect(
      within(fresh).getByRole("button", { name: "Server Settings For new@example.com" }),
    ).not.toHaveAttribute("aria-disabled");

    click("Back To Mail");
    expect(await screen.findByRole("search")).toBeInTheDocument();
  });

  it("shows the empty state and the Appearance page", async () => {
    const engine = desktop([]);
    renderDesktop(engine.host);
    await openAccounts();
    expect(
      await screen.findByRole("heading", { name: "No Mail Accounts Yet" }),
    ).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Add Account" })).toHaveLength(1);

    click("Appearance");
    fireEvent.click(await screen.findByLabelText(/^Dark/));
    expect(document.documentElement).toHaveAttribute("data-theme", "dark");
  });

  it("changes a password only after the mail server accepts it", async () => {
    const synced = Math.floor(Date.now() / 1000);
    const dana = account("2", "dana@example.org", {
      state: { status: "password_needed", at: synced },
    });
    let refuse = true;
    const engine = desktop([dana], {
      account_change_password: () =>
        refuse
          ? reject({
              status: 422,
              code: "mail_authentication_failed",
              message: "The mail server did not accept this password. Check it and try again.",
              fields: [
                {
                  field: "password",
                  code: "rejected",
                  message: "The mail server did not accept this password. Check it and try again.",
                },
              ],
            })
          : { ...dana, state: { status: "connected", at: synced } },
    });
    renderDesktop(engine.host);
    await openAccounts();
    fireEvent.click(
      await screen.findByRole("button", { name: "Change Password For dana@example.org" }),
    );

    const dialog = await screen.findByRole("dialog", { name: "Change Password" });
    click("Save And Check");
    expect(
      within(dialog).getByText("Enter your mailbox password or an app password."),
    ).toBeInTheDocument();
    expect(calls(engine.invoke, "account_change_password")).toEqual([]);

    type("New Password", PASSWORD);
    click("Save And Check");
    expect(
      await within(dialog).findByText(
        "The mail server did not accept this password. Check it and try again.",
      ),
    ).toBeInTheDocument();
    expect(within(dialog).getByText(/Nothing was changed/)).toBeInTheDocument();
    // The password is not kept once the check settled.
    expect(screen.getByLabelText("New Password")).toHaveValue("");
    // Focus moves in an effect after the message is shown; under load that is later.
    await waitFor(() => {
      expect(screen.getByLabelText("New Password")).toHaveFocus();
    });

    refuse = false;
    fireEvent.click(within(dialog).getByLabelText("Use A Different Password For Sending"));
    type("New Password", NEW_PASSWORD);
    type("Outgoing Password", "sending-password");
    click("Save And Check");
    expect(
      await screen.findByText(
        "Password saved for dana@example.org. Press Send And Receive in the mail window to download new mail.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(calls(engine.invoke, "account_change_password")).toEqual([
      { accountId: 2, password: PASSWORD, smtpPassword: null },
      { accountId: 2, password: NEW_PASSWORD, smtpPassword: "sending-password" },
    ]);
  });

  it("removes an account after asking, and says nothing on the server changed", async () => {
    const engine = desktop([account("3", "family@example.net")], {
      account_remove: () => {
        engine.setList([]);
        return null;
      },
    });
    renderDesktop(engine.host);
    await openAccounts();
    fireEvent.click(
      await screen.findByRole("button", { name: "Remove Account family@example.net" }),
    );
    const dialog = await screen.findByRole("alertdialog", { name: "Remove family@example.net?" });
    await waitFor(() => {
      expect(within(dialog).getByRole("button", { name: "Cancel" })).toHaveFocus();
    });
    expect(within(dialog).getByText(/Nothing is deleted on the mail server/)).toBeInTheDocument();

    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(calls(engine.invoke, "account_remove")).toEqual([]);

    fireEvent.click(screen.getByRole("button", { name: "Remove Account family@example.net" }));
    fireEvent.click(
      within(await screen.findByRole("alertdialog")).getByRole("button", {
        name: "Remove Account",
      }),
    );
    expect(
      await screen.findByText(
        "family@example.net was removed from this computer. Nothing was deleted on the mail server.",
      ),
    ).toBeInTheDocument();
    expect(calls(engine.invoke, "account_remove")).toEqual([{ accountId: 3 }]);
    expect(
      await screen.findByRole("heading", { name: "No Mail Accounts Yet" }),
    ).toBeInTheDocument();
  });

  it("keeps the account when removing fails", async () => {
    const engine = desktop([account("3", "family@example.net")], {
      account_remove: () =>
        reject({
          status: 500,
          code: "internal",
          message: "Something went wrong on the server.",
        }),
    });
    renderDesktop(engine.host);
    await openAccounts();
    fireEvent.click(
      await screen.findByRole("button", { name: "Remove Account family@example.net" }),
    );
    const dialog = await screen.findByRole("alertdialog");
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove Account" }));
    expect(
      await within(dialog).findByText("Something went wrong on the server."),
    ).toBeInTheDocument();
    expect(screen.queryByText(/was removed from this computer/)).toBeNull();
  });
});

describe("desktop settings: add account", () => {
  it("detects the settings, shows where a check failed, and adds the account", async () => {
    let attempt = 0;
    const engine = desktop([], {
      account_lookup: () => nothingPublished("example.com"),
      account_detect: () => ({ found: true, ...mailcow("mail.example.com") }),
      account_add: (args) => {
        attempt += 1;
        if (attempt === 1)
          return reject({
            status: 502,
            code: "mail_server_unavailable",
            message: "x",
            fields: [{ field: "imap.host", code: "certificate", message: "x" }],
          });
        const added = account("5", args.email as string);
        engine.setList([added]);
        return added;
      },
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    const title = await screen.findByRole("heading", { level: 1, name: "Add Account" });
    await waitFor(() => {
      expect(title).toHaveFocus();
    });

    // Detect Settings needs a full address first.
    click("Detect Settings");
    expect(screen.getByText(EMAIL_TEXT)).toBeInTheDocument();
    type("Email Address", "dana@example.com");
    click("Detect Settings");
    expect(await screen.findByText("Mailcow Server Detected")).toBeInTheDocument();
    expect(screen.getByText("mail.example.com:587")).toBeInTheDocument();
    // D1: the published settings first, then the Mailcow layout.
    expect(calls(engine.invoke, "account_lookup")).toEqual([{ email: "dana@example.com" }]);
    expect(calls(engine.invoke, "account_detect")).toEqual([{ email: "dana@example.com" }]);
    expect(screen.getByText(/example\.com publishes no mail settings/)).toBeInTheDocument();

    type("Your Name", "Dana Reyes");
    type("Password", PASSWORD);
    click("Add Account");
    expect(
      await screen.findByText("WeMailIt Will Not Connect To mail.example.com."),
    ).toBeInTheDocument();
    expect(screen.getByText("Nothing was saved.")).toBeInTheDocument();
    expect(screen.getByLabelText("IMAP Host")).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByLabelText("Password")).toHaveValue("");

    type("Password", PASSWORD);
    click("Add Account");
    expect(
      await screen.findByText(
        "dana@example.com was added. Press Send And Receive in the mail window to download its mail.",
      ),
    ).toBeInTheDocument();
    expect(
      await screen.findByRole("heading", { level: 2, name: "dana@example.com" }),
    ).toBeInTheDocument();
    const adds = calls(engine.invoke, "account_add");
    // The manual settings were open after the failure: sent as they were.
    expect(adds[1]).toEqual({
      displayName: "Dana Reyes",
      email: "dana@example.com",
      password: PASSWORD,
      smtpPassword: null,
      ...mailcow("mail.example.com"),
    });
  });

  it("uses published settings only after both host names are confirmed (D4, D8, condition 1)", async () => {
    const engine = desktop([], {
      account_lookup: () =>
        published(
          "example.com",
          suggested("imap.example.com", 993, "tls", { username: "dana" }),
          suggested("smtp.example.com", 465, "tls", { username: "dana" }),
          { refused: 2 },
        ),
      account_add: (args) => {
        const added = account("6", args.email as string);
        engine.setList([added]);
        return added;
      },
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    // D3: what Detect Settings sends, and to whom.
    type("Email Address", "dana@example.com");
    expect(
      screen.getByText(/Your address is sent to that domain only, never your password\./),
    ).toBeInTheDocument();
    click("Detect Settings");
    expect(await screen.findByText("Settings Found")).toBeInTheDocument();
    // The Mailcow layout is not tried when settings are published.
    expect(calls(engine.invoke, "account_detect")).toEqual([]);
    // D4: the source in the head and in full under the table.
    expect(screen.getByText(/Published by autoconfig\.example\.com\./)).toBeInTheDocument();
    expect(
      screen.getByText("https://autoconfig.example.com/mail/config-v1.1.xml"),
    ).toBeInTheDocument();
    // D7: one quiet line with the count.
    expect(
      screen.getByText("2 other settings in this file were left out (unencrypted or unusual)."),
    ).toBeInTheDocument();
    // D8: the login name is shown.
    expect(screen.getByText("Sign In As")).toBeInTheDocument();
    // Both names in full, no part of them emphasised (who owns a name is not guessed).
    const table = screen.getByRole("table");
    expect(within(table).getByText("imap.example.com")).toHaveClass("host-name");
    expect(within(table).getByText("smtp.example.com")).toHaveClass("host-name");
    expect(table.querySelector("strong, b")).toBeNull();

    type("Your Name", "Dana Reyes");
    type("Password", PASSWORD);
    // Condition 1: nothing signs in before the names are confirmed.
    expect(screen.getByRole("button", { name: "Use These Settings" })).toBeDisabled();
    click("Add Account");
    expect(
      await screen.findByText(/press Use These Settings, or enter the settings yourself/),
    ).toBeInTheDocument();
    expect(calls(engine.invoke, "account_add")).toEqual([]);

    fireEvent.click(screen.getByLabelText("I Have Checked Both Server Names"));
    click("Use These Settings");
    // D5: the settings can be changed afterwards.
    expect(screen.getByRole("button", { name: "Change Settings" })).toBeInTheDocument();
    type("Password", PASSWORD);
    click("Add Account");
    expect(
      await screen.findByRole("heading", { level: 2, name: "dana@example.com" }),
    ).toBeInTheDocument();
    expect(calls(engine.invoke, "account_add")).toEqual([
      {
        displayName: "Dana Reyes",
        email: "dana@example.com",
        password: PASSWORD,
        smtpPassword: null,
        imap: { host: "imap.example.com", port: 993, security: "tls" },
        smtp: { host: "smtp.example.com", port: 465, security: "tls" },
        username: "dana",
        // Sec L2: the desktop app refuses a private address for these without the tick.
        lookedUp: { hosts: ["imap.example.com", "smtp.example.com"], privateHosts: [] },
      },
    ]);
  });

  it("asks a separate confirmation for servers elsewhere and on a private network (conditions 2, 3)", async () => {
    const engine = desktop([], {
      account_lookup: () => ({
        domain: "example.com",
        found: {
          source: "well_known",
          sourceAddress: "https://example.com/.well-known/autoconfig/mail/config-v1.1.xml",
          imap: suggested("imap.provider.example.net", 993, "tls", { place: "elsewhere" }),
          smtp: suggested("mail.example.com", 587, "starttls", { addresses: "not_public" }),
          refused: 0,
        },
        tried: [{ source: "autoconfig_host", problem: "not_published" }],
      }),
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    type("Email Address", "dana@example.com");
    click("Detect Settings");
    expect(await screen.findByText("Settings Found")).toBeInTheDocument();
    // From the web site: the stronger wording.
    expect(screen.getByText(/Published on example\.com's web site/)).toBeInTheDocument();
    expect(screen.getByText(/Whoever runs that web site can name any server/)).toBeInTheDocument();
    expect(screen.getByText(/\(not in example\.com\)/)).toBeInTheDocument();
    expect(screen.getByText(/\(private network\)/)).toBeInTheDocument();

    const use = screen.getByRole("button", { name: "Use These Settings" });
    fireEvent.click(screen.getByLabelText("I Have Checked Both Server Names"));
    expect(use).toBeDisabled();
    fireEvent.click(screen.getByLabelText("Use Servers Outside example.com"));
    expect(use).toBeDisabled();
    fireEvent.click(screen.getByLabelText("Use A Server On A Private Network"));
    expect(use).toBeEnabled();

    // Sec N5: the tick names only mail.example.com, so only that host is freed; the IMAP
    // host shown as public is still held to public addresses at add.
    const tick = screen.getByLabelText("Use A Server On A Private Network");
    const help = document.getElementById(tick.getAttribute("aria-describedby") ?? "");
    expect(help?.textContent).toContain("mail.example.com points to a private network");
    expect(help?.textContent).not.toContain("imap.provider.example.net");
    click("Use These Settings");
    type("Your Name", "Dana Reyes");
    type("Password", PASSWORD);
    click("Add Account");
    await waitFor(() => {
      expect(calls(engine.invoke, "account_add")).toHaveLength(1);
    });
    expect(calls(engine.invoke, "account_add")[0]).toMatchObject({
      lookedUp: {
        hosts: ["imap.provider.example.net", "mail.example.com"],
        privateHosts: ["mail.example.com"],
      },
    });
  });

  it("keeps the looked-up mark per host after other edits (sec N1)", async () => {
    const engine = desktop([], {
      account_lookup: () =>
        published(
          "example.com",
          suggested("imap.example.com", 993, "tls", { username: "dana-in" }),
          suggested("smtp.example.com", 465, "tls", { username: "dana-out" }),
        ),
      account_add: () => {
        throw new Error("refused");
      },
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    type("Email Address", "dana@example.com");
    click("Detect Settings");
    expect(await screen.findByText("Settings Found")).toBeInTheDocument();
    fireEvent.click(screen.getByLabelText("I Have Checked Both Server Names"));
    click("Use These Settings");
    type("Your Name", "Dana Reyes");
    type("Password", PASSWORD);
    // Different login names: none is filled in, so the person types one (Changed By You).
    click("Change Settings");
    type("Login Name", "dana");
    click("Add Account");
    await waitFor(() => {
      expect(calls(engine.invoke, "account_add")).toHaveLength(1);
    });
    expect(calls(engine.invoke, "account_add")[0]).toMatchObject({
      username: "dana",
      lookedUp: { hosts: ["imap.example.com", "smtp.example.com"], privateHosts: [] },
    });

    // Changing one host drops the mark for that host only.
    type("IMAP Host", "imap.typed.example.com");
    type("Password", PASSWORD);
    click("Add Account");
    await waitFor(() => {
      expect(calls(engine.invoke, "account_add")).toHaveLength(2);
    });
    expect(calls(engine.invoke, "account_add")[1]).toMatchObject({
      imap: { host: "imap.typed.example.com" },
      lookedUp: { hosts: ["smtp.example.com"], privateHosts: [] },
    });

    // Both hosts typed: nothing is marked as looked up.
    type("SMTP Host", "smtp.typed.example.com");
    type("Password", PASSWORD);
    click("Add Account");
    await waitFor(() => {
      expect(calls(engine.invoke, "account_add")).toHaveLength(3);
    });
    expect(calls(engine.invoke, "account_add")[2]).not.toHaveProperty("lookedUp");
  });

  it("names the servers elsewhere plainly when autoconfig published them", async () => {
    const engine = desktop([], {
      account_lookup: () =>
        published(
          "example.com",
          suggested("imap.provider.example.net", 993, "tls", { place: "elsewhere" }),
          suggested("smtp.provider.example.net", 465, "tls", { place: "elsewhere" }),
        ),
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    type("Email Address", "dana@example.com");
    click("Detect Settings");
    expect(await screen.findByText("Settings Found")).toBeInTheDocument();
    const tick = screen.getByLabelText("Use Servers Outside example.com");
    const help = document.getElementById(tick.getAttribute("aria-describedby") ?? "");
    // The full host names, not a guessed owner domain, and nothing in bold but the lead.
    expect(help?.textContent).toContain(
      "imap.provider.example.net and smtp.provider.example.net are not in example.com.",
    );
    expect(help?.textContent).toContain(
      "only if you expect your mail to be at exactly imap.provider.example.net and smtp.provider.example.net.",
    );
    expect([...(help?.querySelectorAll("strong") ?? [])].map((e) => e.textContent)).toEqual([
      "Servers elsewhere.",
    ]);
    expect(screen.queryByText(/Whoever runs that web site/)).toBeNull();
    expect(tick).not.toBeChecked();
  });

  it("shows what was tried when nothing is found, and refuses unencrypted settings (D7, D11)", async () => {
    let answer: unknown = nothingPublished("example.com");
    const engine = desktop([], {
      account_lookup: () => answer,
      account_detect: () => ({ found: false, ...mailcow("mail.example.com") }),
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    type("Email Address", "dana@example.com");
    click("Detect Settings");
    expect(await screen.findByText("What WeMailIt Tried")).toBeInTheDocument();
    expect(screen.getByText("autoconfig.example.com")).toBeInTheDocument();
    expect(screen.getByText("nothing published there")).toBeInTheDocument();
    expect(screen.getByText("example.com/.well-known/autoconfig")).toBeInTheDocument();
    expect(screen.getByText("no mail server answered")).toBeInTheDocument();
    // Server Settings is open, with the focus on IMAP Host.
    await waitFor(() => {
      expect(screen.getByLabelText("IMAP Host")).toHaveFocus();
    });

    answer = {
      domain: "example.com",
      found: null,
      tried: [{ source: "autoconfig_host", problem: "no_secure_settings" }],
    };
    click("Detect Settings");
    expect(await screen.findByText("No Encrypted Settings Found.")).toBeInTheDocument();
    // No Mailcow-layout fallback after unencrypted-only settings.
    expect(calls(engine.invoke, "account_detect")).toHaveLength(1);
  });

  it("stops a lookup with Stop and ignores an answer for an old address (D10)", async () => {
    // Each lookup waits until the test answers it; Stop answers nothing.
    const pending: ((value: unknown) => void)[] = [];
    const engine = desktop([], {
      account_lookup: () =>
        new Promise((resolve) => {
          pending.push(resolve);
        }),
      account_add_cancel: () => null,
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    type("Email Address", "dana@example.com");
    click("Detect Settings");
    expect(
      await screen.findByText(
        "Asking autoconfig.example.com for the mail settings of example.com, then its web site if it has none…",
      ),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Detect Settings" })).toBeDisabled();
    click("Stop");
    await waitFor(() => {
      expect(calls(engine.invoke, "account_add_cancel")).toEqual([{}]);
    });
    expect(screen.queryByText(/Asking autoconfig/)).toBeNull();
    // CR L5: the focus goes back to Detect Settings, not to the page.
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Detect Settings" })).toHaveFocus();
    });
    // The stopped lookup answers late: nothing of it is shown.
    await act(async () => {
      pending[0]?.(
        published(
          "example.com",
          suggested("imap.example.com", 993, "tls"),
          suggested("smtp.example.com", 465, "tls"),
        ),
      );
      await Promise.resolve();
    });
    expect(screen.queryByText("Settings Found")).toBeNull();

    // Another lookup, then the address changes while it runs: it is stopped too, and its
    // answer (for the old address) is dropped.
    click("Detect Settings");
    await screen.findByText(/Asking autoconfig\.example\.com/);
    type("Email Address", "dana@example.org");
    await waitFor(() => {
      expect(calls(engine.invoke, "account_add_cancel")).toHaveLength(2);
    });
    expect(screen.queryByText(/Asking autoconfig/)).toBeNull();
    await act(async () => {
      pending[1]?.(
        published(
          "example.com",
          suggested("imap.example.com", 993, "tls"),
          suggested("smtp.example.com", 465, "tls"),
        ),
      );
      await Promise.resolve();
    });
    expect(screen.queryByText("Settings Found")).toBeNull();
    expect(screen.getByRole("button", { name: "Detect Settings" })).toBeEnabled();
  });

  it("says where failing settings came from (D12)", async () => {
    const engine = desktop([], {
      account_lookup: () =>
        published(
          "example.com",
          suggested("imap.example.com", 993, "tls"),
          suggested("imap.example.com", 587, "starttls"),
        ),
      account_add: () =>
        reject({
          status: 502,
          code: "mail_server_unavailable",
          message: "x",
          fields: [{ field: "imap.host", code: "certificate", message: "x" }],
        }),
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    type("Your Name", "Dana Reyes");
    type("Email Address", "dana@example.com");
    type("Password", PASSWORD);
    click("Detect Settings");
    fireEvent.click(await screen.findByLabelText("I Have Checked Both Server Names"));
    click("Use These Settings");
    click("Add Account");
    expect(
      await screen.findByText(
        "These settings were published by autoconfig.example.com and may be out of date. Check them with your mail provider.",
      ),
    ).toBeInTheDocument();
    // The found values stay in the fields.
    expect(screen.getByLabelText("IMAP Host")).toHaveValue("imap.example.com");
  });

  it("clears what a lookup filled in when Detect Settings runs again or the address changes (sec L1)", async () => {
    let publishes = true;
    const engine = desktop([], {
      account_lookup: (args) => {
        const domain = String(args.email).split("@")[1] ?? "";
        return publishes && domain === "example.com"
          ? published(
              "example.com",
              suggested("imap.example.com", 993, "tls", { username: "priya" }),
              suggested("smtp.example.com", 465, "tls", { username: "priya" }),
            )
          : nothingPublished(domain);
      },
      account_detect: (args) => {
        const domain = String(args.email).split("@")[1] ?? "";
        return { found: domain === "example.org", ...mailcow(`mail.${domain}`) };
      },
      account_add: (args) => account("8", args.email as string),
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    const useFor = async (email: string) => {
      type("Email Address", email);
      click("Detect Settings");
      fireEvent.click(await screen.findByLabelText("I Have Checked Both Server Names"));
      click("Use These Settings");
    };

    // Use, then Detect Settings again for the same address: what the first run filled in
    // goes, also the Login Name.
    await useFor("priya@example.com");
    publishes = false;
    click("Detect Settings");
    expect(await screen.findByText(/No Settings Found\./)).toBeInTheDocument();
    expect(screen.getByLabelText("IMAP Host")).toHaveValue("");
    expect(screen.getByLabelText("SMTP Host")).toHaveValue("");
    expect(screen.getByLabelText("Login Name")).toHaveValue("");
    expect(screen.getByLabelText("SMTP Port And Security")).toHaveValue("587-starttls");

    // Use for one address, then change it: the other address's servers and login name go.
    publishes = true;
    click("Enter Settings Manually");
    await useFor("priya@example.com");
    type("Email Address", "dana@example.org");
    click("Enter Settings Manually");
    expect(screen.getByLabelText("IMAP Host")).toHaveValue("");
    expect(screen.getByLabelText("SMTP Host")).toHaveValue("");
    expect(screen.getByLabelText("Login Name")).toHaveValue("");
    // Then Detect Settings for the new address: only its own servers are used.
    click("Detect Settings");
    expect(await screen.findByText("Mailcow Server Detected")).toBeInTheDocument();
    type("Your Name", "Dana Reyes");
    type("Password", PASSWORD);
    click("Add Account");
    await waitFor(() => {
      expect(calls(engine.invoke, "account_add")).toHaveLength(1);
    });
    expect(calls(engine.invoke, "account_add")[0]).toEqual({
      displayName: "Dana Reyes",
      email: "dana@example.org",
      password: PASSWORD,
      smtpPassword: null,
      ...mailcow("mail.example.org"),
    });
  });

  it("shows Changed By You once a used setting is edited, without the ticks or the published-by line (D5)", async () => {
    const engine = desktop([], {
      account_lookup: () =>
        published(
          "example.com",
          suggested("imap.example.com", 993, "tls"),
          suggested("smtp.example.com", 465, "tls"),
        ),
      account_add: () =>
        reject({
          status: 502,
          code: "mail_server_unavailable",
          message: "x",
          fields: [{ field: "imap.host", code: "certificate", message: "x" }],
        }),
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    type("Your Name", "Dana Reyes");
    type("Email Address", "dana@example.com");
    click("Detect Settings");
    fireEvent.click(await screen.findByLabelText("I Have Checked Both Server Names"));
    click("Use These Settings");
    click("Change Settings");
    type("IMAP Host", "imap2.example.com");
    expect(
      screen.getByText(
        "Settings changed by you. They were found at autoconfig.example.com; WeMailIt checks them when you add the account.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText("Settings Found")).toBeNull();
    expect(screen.queryByLabelText("I Have Checked Both Server Names")).toBeNull();
    type("Password", PASSWORD);
    click("Add Account");
    expect(await screen.findByText("Nothing was saved.")).toBeInTheDocument();
    // The changed IMAP host is the person's own now; the unchanged SMTP host is still
    // sent as looked up (sec N1). No D12 line.
    expect(calls(engine.invoke, "account_add")[0]).toEqual({
      displayName: "Dana Reyes",
      email: "dana@example.com",
      password: PASSWORD,
      smtpPassword: null,
      imap: { host: "imap2.example.com", port: 993, security: "tls" },
      smtp: { host: "smtp.example.com", port: 465, security: "tls" },
      lookedUp: { hosts: ["smtp.example.com"], privateHosts: [] },
    });
    expect(screen.queryByText(/These settings were published by/)).toBeNull();
  });

  it("goes on to the Mailcow layout for an address the lookup does not take (CR M4)", async () => {
    const engine = desktop([], {
      account_lookup: () =>
        reject({
          status: 422,
          code: "validation_failed",
          message: "Some values need attention.",
          fields: [{ field: "email", code: "invalid", message: EMAIL_TEXT }],
        }),
      account_detect: () => ({ found: true, ...mailcow("mail.example.com") }),
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    type("Email Address", "pri%ya@example.com");
    click("Detect Settings");
    expect(await screen.findByText("Mailcow Server Detected")).toBeInTheDocument();
    expect(calls(engine.invoke, "account_detect")).toEqual([{ email: "pri%ya@example.com" }]);
    expect(screen.queryByText(EMAIL_TEXT)).toBeNull();
    // Nothing was published to say so: the plain Mailcow line, not "publishes no settings".
    expect(screen.queryByText(/publishes no mail settings/)).toBeNull();
  });

  it("stops the Mailcow-layout step with Stop too (CR M1)", async () => {
    let finish: (value: unknown) => void = () => undefined;
    const engine = desktop([], {
      account_lookup: () => nothingPublished("example.com"),
      account_detect: () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
      account_add_cancel: () => null,
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    type("Email Address", "dana@example.com");
    click("Detect Settings");
    expect(
      await screen.findByText("Trying the usual Mailcow layout at mail.example.com…"),
    ).toBeInTheDocument();
    click("Stop");
    await waitFor(() => {
      expect(calls(engine.invoke, "account_add_cancel")).toEqual([{}]);
    });
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Detect Settings" })).toHaveFocus();
    });
    await act(async () => {
      finish({ found: true, ...mailcow("mail.example.com") });
      await Promise.resolve();
    });
    expect(screen.queryByText("Mailcow Server Detected")).toBeNull();
    expect(screen.queryByText(/Trying the usual Mailcow layout/)).toBeNull();
  });

  it("tells a busy check from too many lookups (CR L3)", async () => {
    let answer: unknown = reject({
      status: 429,
      code: "mail_busy",
      message: "WeMailIt is busy looking up mail settings. Try again in a moment.",
      retryAfterSeconds: 5,
    });
    const engine = desktop([], { account_lookup: () => answer });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    type("Email Address", "dana@example.com");
    click("Detect Settings");
    expect(await screen.findByText("WeMailIt Is Busy.")).toBeInTheDocument();
    expect(screen.queryByText("Too Many Lookups.")).toBeNull();
    expect(screen.queryByText(EMAIL_TEXT)).toBeNull();
    expect(screen.getByRole("button", { name: "Enter Settings Manually" })).toHaveAttribute(
      "aria-expanded",
      "false",
    );

    answer = reject({
      status: 429,
      code: "rate_limited",
      message: "Too many lookups in a short time.",
      retryAfterSeconds: 600,
    });
    click("Detect Settings");
    expect(await screen.findByText("Too Many Lookups.")).toBeInTheDocument();
    expect(screen.queryByText("WeMailIt Is Busy.")).toBeNull();
    // Server Settings opens to enter them by hand.
    expect(screen.getByLabelText("IMAP Host")).toBeInTheDocument();
  });

  it("stops when the provider's own source is busy: no Mailcow layout, no web site", async () => {
    const engine = desktop([], {
      account_lookup: () => ({
        domain: "example.com",
        found: null,
        tried: [{ source: "autoconfig_host", problem: "busy" }],
      }),
      account_detect: () => ({ found: true, ...mailcow("mail.example.com") }),
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    type("Email Address", "dana@example.com");
    click("Detect Settings");
    expect(await screen.findByText("Try Again Shortly.")).toBeInTheDocument();
    expect(
      screen.getByText("asked too often just now, or it asked WeMailIt to wait"),
    ).toBeInTheDocument();
    expect(calls(engine.invoke, "account_detect")).toEqual([]);
  });
  it("checks the Login Name only when it is sent, and shows the problem where it is (CR L1)", async () => {
    const engine = desktop([], {
      account_add: (args) => account("9", args.email as string),
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    type("Your Name", "Dana Reyes");
    type("Email Address", "dana@example.com");
    type("Password", PASSWORD);
    click("Enter Settings Manually");
    type("IMAP Host", "imap.example.com");
    type("SMTP Host", "smtp.example.com");
    type("Login Name", "two words");
    click("Add Account");
    expect(
      await screen.findByText("Use at most 256 letters, digits or symbols, without spaces."),
    ).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByLabelText("Login Name")).toHaveFocus();
    });
    expect(calls(engine.invoke, "account_add")).toEqual([]);

    // Closed, the server settings (and the Login Name) are not sent: nothing blocks.
    click("Enter Settings Manually");
    click("Add Account");
    await waitFor(() => {
      expect(calls(engine.invoke, "account_add")).toHaveLength(1);
    });
    expect(calls(engine.invoke, "account_add")[0]).toEqual({
      displayName: "Dana Reyes",
      email: "dana@example.com",
      password: PASSWORD,
      smtpPassword: null,
    });
  });

  it("stops a running check with Cancel", async () => {
    let finish: (value: unknown) => void = () => undefined;
    const engine = desktop([], {
      account_add: () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
      account_add_cancel: () => {
        finish(
          reject({
            status: 409,
            code: "conflict",
            message: "The check was stopped. Nothing was saved.",
          }),
        );
        return null;
      },
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    type("Your Name", "Dana Reyes");
    type("Email Address", "dana@example.com");
    type("Password", PASSWORD);
    click("Add Account");
    expect(await screen.findByRole("button", { name: /Checking The Mail Server/ })).toBeDisabled();
    expect(
      screen.getByText(
        "Signing in to mail.example.com, then checking that it can send. Nothing is saved yet.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("Your Name")).toBeDisabled();

    click("Cancel");
    expect(await screen.findByText("Check stopped. Nothing was saved.")).toBeInTheDocument();
    expect(calls(engine.invoke, "account_add_cancel")).toEqual([{}]);
    expect(screen.getByLabelText("Your Name")).toBeEnabled();
    expect(screen.getByLabelText("Password")).toHaveValue("");
    expect(screen.queryByText("Nothing was saved.")).toBeNull();
  });

  it("refuses a duplicate address and shows a wait message", async () => {
    const engine = desktop([], {
      account_add: (args) =>
        args.email === "dup@example.com"
          ? reject({
              status: 422,
              code: "validation_failed",
              message: "x",
              fields: [
                {
                  field: "email",
                  code: "duplicate",
                  message: "This account is already on this computer.",
                },
              ],
            })
          : reject({
              status: 502,
              code: "mail_server_unavailable",
              message: "x",
              fields: [{ field: "form", code: "try_later", message: "Wait a few minutes." }],
            }),
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    type("Your Name", "Dana Reyes");
    type("Email Address", "dup@example.com");
    type("Password", PASSWORD);
    click("Add Account");
    const slow = { timeout: 5000 };
    expect(
      await screen.findByText("This account is already on this computer.", {}, slow),
    ).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByLabelText("Email Address")).toHaveFocus();
    }, slow);

    type("Email Address", "busy@example.com");
    type("Password", PASSWORD);
    click("Add Account");
    expect(
      await screen.findByText("The Mail Server Is Asking WeMailIt To Wait.", {}, slow),
    ).toBeInTheDocument();
    click("Cancel");
    expect(
      await screen.findByRole("heading", { level: 1, name: "Accounts" }, slow),
    ).toBeInTheDocument();
  });
});

const EMAIL_TEXT = "Enter a full email address, such as name@example.com.";

describe("desktop first run with the engine", () => {
  it("adds the account on Continue and opens its mail", async () => {
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const engine = desktop([], {
      account_add: (args) => {
        const added = account("1", args.email as string);
        engine.setList([added]);
        return added;
      },
    });
    const firstRun = renderDesktop(engine.host, false);
    await screen.findByRole("heading", { level: 1, name: "Welcome To WeMailIt" });
    expect(screen.queryByText(/Early version/)).toBeNull();
    click("Continue");

    await screen.findByRole("heading", { level: 1, name: "Add Your Mail Account" });
    expect(screen.queryByLabelText("Also Sync Calendars And Contacts")).toBeNull();
    type("Your Name", "Ada Person");
    type("Email Address", "ada@example.com");
    type("Password", PASSWORD);
    click("Enter Settings Manually");
    expect(screen.getByLabelText("SMTP Port And Security")).toHaveValue("587-starttls");
    click("Enter Settings Manually");
    await act(async () => {
      click("Continue");
      await Promise.resolve();
    });

    await screen.findByRole("heading", { level: 1, name: "Link To A WeMailIt Server" });
    expect(calls(engine.invoke, "account_add")).toEqual([
      {
        displayName: "Ada Person",
        email: "ada@example.com",
        password: PASSWORD,
        smtpPassword: null,
      },
    ]);
    // Back, then Continue: not added twice.
    click("Back");
    await screen.findByRole("heading", { level: 1, name: "Add Your Mail Account" });
    expect(screen.getByLabelText("Password")).toHaveValue("");
    click("Continue");
    await screen.findByRole("heading", { level: 1, name: "Link To A WeMailIt Server" });
    expect(calls(engine.invoke, "account_add")).toHaveLength(1);

    click("Skip This Step");
    await screen.findByRole("heading", { level: 1, name: "Choose The Look" });
    click("Continue");
    await screen.findByRole("heading", { level: 1, name: "WeMailIt Is Ready" });
    expect(screen.getByText("ada@example.com · Added, not synced yet")).toBeInTheDocument();
    expect(screen.queryByText("Calendars And Contacts")).toBeNull();

    click("Open WeMailIt");
    await waitFor(() => {
      expect(firstRun.isDone()).toBe(true);
    });
    // The engine's (empty) mail, with the Sync button: not the sample data.
    expect(await screen.findByRole("button", { name: /^Sync Now/ })).toBeInTheDocument();
    for (const call of setItem.mock.calls) expect(call.join("=")).not.toContain(PASSWORD);
  });

  it("stays on the step and says what to fix when the check fails", async () => {
    const engine = desktop([], {
      account_add: () =>
        reject({
          status: 422,
          code: "mail_authentication_failed",
          message: "x",
          fields: [
            {
              field: "password",
              code: "rejected",
              message: "The mail server did not accept this email address and password.",
            },
          ],
        }),
    });
    renderDesktop(engine.host, false);
    await screen.findByRole("heading", { level: 1, name: "Welcome To WeMailIt" });
    click("Continue");
    await screen.findByRole("heading", { level: 1, name: "Add Your Mail Account" });
    type("Your Name", "Ada Person");
    type("Email Address", "ada@example.com");
    type("Password", PASSWORD);
    click("Continue");
    expect(
      await screen.findByText("The mail server did not accept this email address and password."),
    ).toBeInTheDocument();
    expect(screen.getByText("Nothing was saved.")).toBeInTheDocument();
    expect(screen.getByLabelText("Password")).toHaveValue("");
    await waitFor(() => {
      expect(screen.getByLabelText("Password")).toHaveFocus();
    });
    expect(
      screen.getByRole("heading", { level: 1, name: "Add Your Mail Account" }),
    ).toBeInTheDocument();
  });
});

const SMTP_REFUSED =
  "Reading mail works with your password, but the outgoing server (SMTP) did not accept it. If your mail server uses a separate password for sending, enter it here.";

describe("the sending password", () => {
  it("shows Outgoing Password after the outgoing server refused the password", async () => {
    let attempt = 0;
    const engine = desktop([], {
      account_add: (args) => {
        attempt += 1;
        if (attempt === 1)
          return reject({
            status: 422,
            code: "mail_authentication_failed",
            message: SMTP_REFUSED,
            fields: [{ field: "smtpPassword", code: "rejected", message: SMTP_REFUSED }],
          });
        const added = account("5", args.email as string);
        engine.setList([added]);
        return added;
      },
    });
    renderDesktop(engine.host);
    await openAccounts();
    click("Add Account");
    await screen.findByRole("heading", { level: 1, name: "Add Account" });
    expect(screen.queryByLabelText("Outgoing Password")).toBeNull();
    type("Your Name", "Dana Reyes");
    type("Email Address", "dana@example.com");
    type("Password", PASSWORD);
    click("Add Account");

    expect(await screen.findByText(SMTP_REFUSED)).toBeInTheDocument();
    const outgoing = screen.getByLabelText("Outgoing Password");
    // Focus moves in an effect after the error is drawn, so wait for it.
    await waitFor(() => {
      expect(outgoing).toHaveFocus();
    });
    expect(outgoing).toHaveAttribute("aria-invalid", "true");
    expect(
      screen.getByText("Only for sending. Also stored in Windows Credential Manager."),
    ).toBeInTheDocument();
    expect(screen.getByText("Nothing was saved.")).toBeInTheDocument();
    expect(screen.getByLabelText("Password")).toHaveValue("");

    type("Password", PASSWORD);
    type("Outgoing Password", "sending-password");
    click("Add Account");
    expect(
      await screen.findByRole("heading", { level: 2, name: "dana@example.com" }),
    ).toBeInTheDocument();
    expect(calls(engine.invoke, "account_add")[1]).toEqual({
      displayName: "Dana Reyes",
      email: "dana@example.com",
      password: PASSWORD,
      smtpPassword: "sending-password",
    });
  });

  it("ticks the separate sending password when Change Password is refused for sending", async () => {
    const message =
      "Reading mail works with the new password, but the outgoing server (SMTP) did not accept it. Enter the password for sending below.";
    const engine = desktop([account("2", "dana@example.org")], {
      account_change_password: () =>
        reject({
          status: 422,
          code: "mail_authentication_failed",
          message,
          fields: [{ field: "smtpPassword", code: "rejected", message }],
        }),
    });
    renderDesktop(engine.host);
    await openAccounts();
    fireEvent.click(
      await screen.findByRole("button", { name: "Change Password For dana@example.org" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Change Password" });
    type("New Password", NEW_PASSWORD);
    click("Save And Check");
    expect(await within(dialog).findByText(message)).toBeInTheDocument();
    expect(within(dialog).getByLabelText("Use A Different Password For Sending")).toBeChecked();
    expect(within(dialog).queryByText(/Only if your mail server uses/)).toBeNull();
    // The focus moves in an effect after the message is shown; on a slow machine that is later.
    await waitFor(() => {
      expect(screen.getByLabelText("Outgoing Password")).toHaveFocus();
    });
    expect(within(dialog).getByText(/Nothing was changed/)).toBeInTheDocument();
  });
});

describe("server settings", () => {
  const dana = account("4", "dana@example.org", {
    lastSyncedAt: Math.floor(Date.now() / 1000),
  });

  it("keeps the downloaded mail when only the port changes", async () => {
    const engine = desktop([dana], {
      account_update_servers: (args) => ({
        account: { ...dana, imap: args.imap, smtp: args.smtp },
        mailRemoved: false,
      }),
    });
    renderDesktop(engine.host);
    await openAccounts();
    fireEvent.click(
      await screen.findByRole("button", { name: "Server Settings For dana@example.org" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Server Settings" });
    expect(within(dialog).getByLabelText("IMAP Host")).toHaveValue("mail.example.org");
    fireEvent.change(within(dialog).getByLabelText("IMAP Port And Security"), {
      target: { value: "143-starttls" },
    });
    click("Save And Check");
    expect(
      await screen.findByText(
        "Server settings saved for dana@example.org. The downloaded mail was kept.",
      ),
    ).toBeInTheDocument();
    expect(calls(engine.invoke, "account_update_servers")).toEqual([
      {
        accountId: 4,
        imap: { host: "mail.example.org", port: 143, security: "starttls" },
        smtp: { host: "mail.example.org", port: 587, security: "starttls" },
      },
    ]);
    // No password anywhere in the arguments.
    expect(JSON.stringify(calls(engine.invoke, "account_update_servers"))).not.toMatch(/password/i);
  });

  it("asks before a new incoming server, and changes nothing when the check fails", async () => {
    let refuse = true;
    const engine = desktop([dana], {
      account_update_servers: (args) =>
        refuse
          ? reject({
              status: 422,
              code: "mail_authentication_failed",
              message: "The mail server no longer accepts the saved password.",
              fields: [
                {
                  field: "password",
                  code: "saved_rejected",
                  message: "The mail server no longer accepts the saved password.",
                },
              ],
            })
          : { account: { ...dana, imap: args.imap }, mailRemoved: true },
    });
    renderDesktop(engine.host);
    await openAccounts();
    fireEvent.click(
      await screen.findByRole("button", { name: "Server Settings For dana@example.org" }),
    );
    expect(await screen.findByRole("dialog", { name: "Server Settings" })).toBeInTheDocument();
    type("IMAP Host", "imap.example.com");
    click("Save And Check");
    const confirm = await screen.findByRole("alertdialog", {
      name: "Changing The Incoming Server Removes Downloaded Mail For This Account",
    });
    expect(within(confirm).getByRole("button", { name: "Cancel" })).toHaveFocus();
    expect(calls(engine.invoke, "account_update_servers")).toEqual([]);

    // Cancel: back to Server Settings, the new host still typed in.
    click("Cancel");
    let dialog = await screen.findByRole("dialog", { name: "Server Settings" });
    expect(within(dialog).getByLabelText("IMAP Host")).toHaveValue("imap.example.com");

    click("Save And Check");
    click("Change Server And Check");
    dialog = await screen.findByRole("dialog", { name: "Server Settings" });
    expect(
      await within(dialog).findByText("The mail server no longer accepts the saved password."),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText("Nothing was changed. The downloaded mail is still here."),
    ).toBeInTheDocument();

    // Change Password from there.
    fireEvent.click(within(dialog).getByRole("button", { name: "Change Password" }));
    expect(await screen.findByRole("dialog", { name: "Change Password" })).toBeInTheDocument();
    click("Cancel");

    fireEvent.click(screen.getByRole("button", { name: "Server Settings For dana@example.org" }));
    await screen.findByRole("dialog", { name: "Server Settings" });
    refuse = false;
    type("IMAP Host", "imap.example.com");
    click("Save And Check");
    click("Change Server And Check");
    expect(
      await screen.findByText(
        "Server settings saved for dana@example.org. Its downloaded mail was removed; press Send And Receive to download it from imap.example.com.",
      ),
    ).toBeInTheDocument();
  });
});

describe("main window: password needed", () => {
  it("says Password Needed and opens Change Password over the mail window", async () => {
    const synced = Math.floor(new Date(2026, 10, 22, 10, 32).getTime() / 1000);
    const engine = desktop(
      [
        account("1", "dana@example.com", {
          lastSyncedAt: synced,
          state: { status: "connected", at: synced },
        }),
        account("2", "dana.reyes@example.org", {
          state: { status: "password_needed", at: synced },
        }),
      ],
      {
        mail_sync_account: () => ({
          status: "completed",
          newMessages: 0,
          failedFolders: 0,
          partial: false,
        }),
      },
    );
    renderDesktop(engine.host);
    const chip = await screen.findByRole("button", { name: "Password Needed" });
    expect(chip).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(chip);
    const notice = screen.getByRole("region", { name: "Password Needed" });
    expect(notice).toHaveTextContent(
      "The mail server no longer accepts the saved password for dana.reyes@example.org. Your other accounts synced at 10:32. Mail already downloaded is still here.",
    );

    // Escape closes the notice.
    fireEvent.keyDown(notice, { key: "Escape" });
    expect(screen.queryByRole("region", { name: "Password Needed" })).toBeNull();
    expect(chip).toHaveFocus();

    fireEvent.click(chip);
    click("Change Password");
    const dialog = await screen.findByRole("dialog", { name: "Change Password" });
    expect(within(dialog).getByText("dana.reyes@example.org")).toBeInTheDocument();
    click("Cancel");

    fireEvent.click(screen.getByRole("button", { name: "Password Needed" }));
    click("Sync Again");
    await waitFor(() => {
      expect(calls(engine.invoke, "mail_sync_account")).toHaveLength(2);
    });
  });
});

describe("desktop sync with a refused password", () => {
  it("syncs the other accounts and says Password Needed", async () => {
    let refused = false;
    const engine = desktop(
      [account("2", "dana.reyes@example.org"), account("1", "dana@example.com")],
      {
        mail_sync_account: (args) => {
          if (args.accountId === 2) {
            refused = true;
            engine.setList([
              account("2", "dana.reyes@example.org", {
                state: { status: "password_needed", at: 1_700_000_000 },
              }),
              account("1", "dana@example.com"),
            ]);
            return reject({
              status: 422,
              code: "mail_authentication_failed",
              message: "The mail server did not accept the saved password.",
            });
          }
          return { status: "completed", newMessages: 0, failedFolders: 0, partial: false };
        },
      },
    );
    renderDesktop(engine.host);
    fireEvent.click(await screen.findByRole("button", { name: /^Sync Now/ }));
    expect(await screen.findByRole("button", { name: "Password Needed" })).toBeInTheDocument();
    expect(refused).toBe(true);
    expect(calls(engine.invoke, "mail_sync_account")).toEqual([{ accountId: 2 }, { accountId: 1 }]);
    expect(screen.queryByText("Sync Failed")).toBeNull();
  });
});

describe("desktop settings: mail", () => {
  const settings = (choice: string) => ({
    choice,
    choices: [
      { choice: "every5", minutes: 5 },
      { choice: "every15", minutes: 15 },
      { choice: "every30", minutes: 30 },
      { choice: "manual", minutes: null },
    ],
    serverMinutes: 5,
  });

  it("sits between Accounts and Appearance and saves the choice in the app", async () => {
    const engine = desktop([account("1", "dana@example.com")], {
      mail_sync_settings: () => settings("every5"),
      mail_set_sync_settings: (args) => settings((args.request as { choice: string }).choice),
      mail_sync_status: () => ({
        running: false,
        nextSyncAt: null,
        lastSyncedAt: null,
        intervalMinutes: 5,
      }),
    });
    renderDesktop(engine.host);
    await openAccounts();
    const nav = screen.getByRole("navigation", { name: "Settings" });
    expect(
      within(nav)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual([
      "Accounts",
      "WeMailIt Server",
      "Mail",
      "Filters",
      "Tags",
      "Calendar",
      "Vacation Reply",
      "Signatures",
      "Templates",
      "Appearance",
    ]);
    fireEvent.click(within(nav).getByRole("button", { name: "Mail" }));
    expect(await screen.findByRole("heading", { level: 1, name: "Mail" })).toBeInTheDocument();
    expect(
      screen.getByText(
        "How WeMailIt shows and syncs your mail, for all accounts on this computer.",
      ),
    ).toBeInTheDocument();
    fireEvent.click(await screen.findByRole("radio", { name: "Every 15 Minutes" }));
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect(calls(engine.invoke, "mail_set_sync_settings")).toEqual([
      { request: { choice: "every15" } },
    ]);
  });

  it("opens Filters, read with the integer account id", async () => {
    const engine = desktop([account("1", "dana@example.com")], {
      mail_sync_status: () => ({
        running: false,
        nextSyncAt: null,
        lastSyncedAt: null,
        intervalMinutes: 5,
      }),
      mail_filters: () => ({
        accountId: "1",
        host: "imap.example.com",
        status: "ready",
        version: "v1",
        editable: true,
        rules: [],
        madeElsewhere: null,
        scripts: [],
        attachments: true,
        maxRedirects: null,
        forwardLimit: null,
        limits: {
          maxRules: 500,
          maxNameChars: 100,
          maxValueBytes: 1000,
          maxHeaderNameBytes: 100,
          maxFolderBytes: 1000,
          maxAddressBytes: 254,
        },
      }),
    });
    renderDesktop(engine.host);
    await openAccounts();
    const nav = screen.getByRole("navigation", { name: "Settings" });
    fireEvent.click(within(nav).getByRole("button", { name: "Filters" }));
    expect(await screen.findByRole("heading", { name: "No Rules Yet" })).toBeInTheDocument();
    // No save line on the empty page (the mockup's empty state).
    expect(screen.queryByText("Saved On imap.example.com")).not.toBeInTheDocument();
    expect(calls(engine.invoke, "mail_filters")).toEqual([{ accountId: 1 }]);
  });

  const filtersView = (over: Record<string, unknown> = {}) => ({
    accountId: "1",
    host: "imap.example.com",
    status: "ready",
    version: "v1",
    editable: true,
    rules: [
      {
        id: "r1",
        name: "Receipts",
        enabled: true,
        match: "all",
        conditions: [{ field: "from", op: "contains", value: "shop" }],
        actions: [{ action: "flag" }],
        stop: false,
      },
    ],
    madeElsewhere: null,
    scripts: [],
    attachments: true,
    maxRedirects: null,
    forwardLimit: null,
    limits: {
      maxRules: 500,
      maxNameChars: 100,
      maxValueBytes: 1000,
      maxHeaderNameBytes: 100,
      maxFolderBytes: 1000,
      maxAddressBytes: 254,
    },
    ...over,
  });
  const syncStatus = () => ({
    running: false,
    nextSyncAt: null,
    lastSyncedAt: null,
    intervalMinutes: 5,
  });

  it("asks before the Settings navigation or Back To Mail drops an edited rule", async () => {
    const engine = desktop([account("1", "dana@example.com")], {
      mail_sync_status: syncStatus,
      mail_filters: () => filtersView(),
    });
    renderDesktop(engine.host);
    await openAccounts();
    const nav = screen.getByRole("navigation", { name: "Settings" });
    fireEvent.click(within(nav).getByRole("button", { name: "Filters" }));
    fireEvent.click(await screen.findByRole("button", { name: "Edit Receipts" }));
    type("Rule Name", "Shops");
    fireEvent.click(within(nav).getByRole("button", { name: "Accounts" }));
    fireEvent.click(screen.getByRole("button", { name: "Keep Editing" }));
    expect(screen.getByLabelText("Rule Name")).toHaveValue("Shops");
    click("Back To Mail");
    expect(
      screen.getByRole("alertdialog", { name: "Discard Your Changes To This Rule?" }),
    ).toBeInTheDocument();
    click("Discard Changes");
    expect(screen.queryByRole("navigation", { name: "Settings" })).not.toBeInTheDocument();
  });

  it("sign-in refused for filters: Change Password opens the password dialog", async () => {
    const engine = desktop([account("1", "dana@example.com")], {
      mail_sync_status: syncStatus,
      mail_filters: () => filtersView({ status: "sign_in_refused", editable: false, rules: [] }),
    });
    renderDesktop(engine.host);
    await openAccounts();
    const nav = screen.getByRole("navigation", { name: "Settings" });
    fireEvent.click(within(nav).getByRole("button", { name: "Filters" }));
    await screen.findByRole("heading", { name: "The Mail Server Refused The Sign-In For Filters" });
    click("Change Password");
    expect(await screen.findByRole("dialog", { name: "Change Password" })).toBeInTheDocument();
  });

  it("has no Mail page without accounts (the sample data)", async () => {
    const engine = desktop([]);
    renderDesktop(engine.host);
    fireEvent.click(await screen.findByRole("button", { name: "Settings" }));
    const nav = await screen.findByRole("navigation", { name: "Settings" });
    expect(within(nav).queryByRole("button", { name: "Mail" })).toBeNull();
  });
});
