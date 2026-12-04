import { describe, expect, it, vi } from "vitest";

import { createDesktopHost } from "./tauri.ts";
import { AccountError, TauriAccountsClient, type AccountInvoke } from "./tauriAccounts.ts";

/** An `invoke` that answers each command from `answers` (a value, or a Rejection). */
function fakeInvoke(answers: Record<string, unknown>) {
  const calls: { command: string; args: Record<string, unknown> }[] = [];
  const invoke = vi.fn<AccountInvoke>((command, args) => {
    calls.push({ command, args });
    if (!(command in answers)) return Promise.reject(new Error(`unexpected ${command}`));
    const value = answers[command];
    // Tauri rejects with the command's error value, not an Error.
    // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
    return value instanceof Rejection ? Promise.reject(value.error) : Promise.resolve(value);
  });
  return { invoke, calls };
}

class Rejection {
  constructor(readonly error: unknown) {}
}
const reject = (error: unknown) => new Rejection(error);

const imap = { host: "mail.example.com", port: 993, security: "tls" };
const smtp = { host: "mail.example.com", port: 587, security: "starttls" };
const ada = {
  id: "7",
  email: "ada@example.com",
  displayName: "Ada",
  kind: "mailcow",
  imap,
  smtp,
  lastSyncedAt: null,
  state: { status: "connected", at: 1_700_000_000 },
  filterServer: null,
};

describe("TauriAccountsClient", () => {
  it("sets the filter server of an account, or clears it", async () => {
    const custom = { ...ada, filterServer: { host: "sieve.example.com", port: 4191 } };
    const { invoke, calls } = fakeInvoke({ account_set_filter_server: custom });
    const accounts = new TauriAccountsClient(invoke);
    expect(await accounts.setFilterServer("7", { host: "sieve.example.com", port: 4191 })).toEqual(
      custom,
    );
    await accounts.setFilterServer("7", null);
    expect(calls).toEqual([
      {
        command: "account_set_filter_server",
        args: { accountId: 7, server: { host: "sieve.example.com", port: 4191 } },
      },
      { command: "account_set_filter_server", args: { accountId: 7, server: null } },
    ]);
    await expect(accounts.setFilterServer("x", null)).rejects.toMatchObject({ status: 404 });
  });

  it("calls one command per method, with integer ids", async () => {
    const { invoke, calls } = fakeInvoke({
      account_list: [ada],
      account_detect: { found: true, imap, smtp },
      account_add: ada,
      account_add_cancel: null,
      account_change_password: ada,
      account_remove: null,
      account_update_servers: { account: ada, mailRemoved: true },
    });
    const accounts = new TauriAccountsClient(invoke);

    expect(await accounts.list()).toEqual([ada]);
    expect(await accounts.detect("ada@example.com")).toEqual({ found: true, imap, smtp });
    expect(
      await accounts.add({ displayName: "Ada", email: "ada@example.com", password: "pw-1" }),
    ).toEqual(ada);
    await accounts.add({
      displayName: "Ada",
      email: "ada@example.com",
      password: "pw-2",
      servers: { imap: { ...imap, security: "tls" }, smtp: { ...smtp, security: "starttls" } },
    });
    await accounts.add({
      displayName: "Ada",
      email: "ada@example.com",
      password: "pw-3",
      smtpPassword: "send-3",
    });
    await accounts.cancelAdd();
    await accounts.changePassword("7", "new-pw", null);
    await accounts.changePassword("7", "new-pw", "send-pw");
    await accounts.remove("7");
    expect(
      await accounts.updateServers(
        "7",
        { host: "imap.example.org", port: 143, security: "starttls" },
        smtp as { host: string; port: number; security: "starttls" },
      ),
    ).toEqual({ account: ada, mailRemoved: true });

    expect(calls).toEqual([
      { command: "account_list", args: {} },
      { command: "account_detect", args: { email: "ada@example.com" } },
      {
        command: "account_add",
        args: {
          displayName: "Ada",
          email: "ada@example.com",
          password: "pw-1",
          smtpPassword: null,
        },
      },
      {
        command: "account_add",
        args: {
          displayName: "Ada",
          email: "ada@example.com",
          password: "pw-2",
          smtpPassword: null,
          imap,
          smtp,
        },
      },
      {
        command: "account_add",
        args: {
          displayName: "Ada",
          email: "ada@example.com",
          password: "pw-3",
          smtpPassword: "send-3",
        },
      },
      { command: "account_add_cancel", args: {} },
      {
        command: "account_change_password",
        args: { accountId: 7, password: "new-pw", smtpPassword: null },
      },
      {
        command: "account_change_password",
        args: { accountId: 7, password: "new-pw", smtpPassword: "send-pw" },
      },
      { command: "account_remove", args: { accountId: 7 } },
      {
        command: "account_update_servers",
        args: {
          accountId: 7,
          imap: { host: "imap.example.org", port: 143, security: "starttls" },
          smtp,
        },
      },
    ]);
  });

  it("looks up settings and sends a login name with the servers (account_lookup, D8)", async () => {
    const suggested = {
      host: "mail.example.com",
      port: 993,
      security: "tls",
      place: "in_domain",
      addresses: "not_public",
      username: "ada",
    };
    const lookup = {
      domain: "example.com",
      found: {
        source: "autoconfig_host",
        sourceAddress: "https://autoconfig.example.com/mail/config-v1.1.xml",
        imap: suggested,
        smtp: { ...suggested, port: 587, security: "starttls" },
        refused: 0,
      },
      tried: [],
    };
    const { invoke, calls } = fakeInvoke({ account_lookup: lookup, account_add: ada });
    const accounts = new TauriAccountsClient(invoke);
    expect(await accounts.lookup("ada@example.com")).toEqual(lookup);
    await accounts.add({
      displayName: "Ada",
      email: "ada@example.com",
      password: "pw-1",
      servers: { imap: { ...imap, security: "tls" }, smtp: { ...smtp, security: "starttls" } },
      username: "ada",
    });
    expect(calls).toEqual([
      { command: "account_lookup", args: { email: "ada@example.com" } },
      {
        command: "account_add",
        args: {
          displayName: "Ada",
          email: "ada@example.com",
          password: "pw-1",
          smtpPassword: null,
          imap,
          smtp,
          username: "ada",
        },
      },
    ]);
    const malformed = fakeInvoke({
      account_lookup: { domain: "example.com", found: {}, tried: [] },
    });
    await expect(
      new TauriAccountsClient(malformed.invoke).lookup("a@example.com"),
    ).rejects.toMatchObject({
      status: 500,
      code: "internal",
    });
  });

  it("reads a missing status and last sync as null", async () => {
    const { invoke } = fakeInvoke({
      account_list: [{ ...ada, kind: "imap", state: null, lastSyncedAt: 1_700_000_100 }],
    });
    const [only] = await new TauriAccountsClient(invoke).list();
    expect(only).toMatchObject({ kind: "imap", state: null, lastSyncedAt: 1_700_000_100 });
  });

  it("turns a command's error into an AccountError with its fields", async () => {
    const { invoke } = fakeInvoke({
      account_add: reject({
        status: 422,
        code: "mail_authentication_failed",
        message: "Refused.",
        fields: [{ field: "password", code: "rejected", message: "Refused." }, { bad: 1 }],
      }),
      account_change_password: reject({
        status: 429,
        code: "rate_limited",
        message: "Wait.",
        retryAfterSeconds: 30,
      }),
    });
    const accounts = new TauriAccountsClient(invoke);
    const err = await accounts
      .add({ displayName: "Ada", email: "ada@example.com", password: "pw" })
      .catch((e: unknown) => e);
    expect(err).toBeInstanceOf(AccountError);
    const failure = err as AccountError;
    expect(failure.status).toBe(422);
    expect(failure.code).toBe("mail_authentication_failed");
    expect(failure.fields).toEqual([{ field: "password", code: "rejected", message: "Refused." }]);
    expect(failure.field("password")?.code).toBe("rejected");
    expect(failure.message).not.toContain("pw");

    const limited = await accounts.changePassword("7", "pw", null).catch((e: unknown) => e);
    expect(limited).toMatchObject({ status: 429, code: "rate_limited", retryAfterSeconds: 30 });
  });

  it("answers a rejection that is not a command's error, or a malformed result, as internal", async () => {
    const { invoke } = fakeInvoke({
      account_remove: reject(new Error("closing")),
      account_list: [{ id: 7 }],
      account_detect: { found: "yes" },
      account_update_servers: { account: ada },
    });
    const accounts = new TauriAccountsClient(invoke);
    for (const call of [
      () => accounts.remove("7"),
      () => accounts.list(),
      () => accounts.detect("a@example.com"),
      () =>
        accounts.updateServers(
          "7",
          { host: "a", port: 993, security: "tls" },
          {
            host: "a",
            port: 587,
            security: "starttls",
          },
        ),
    ]) {
      await expect(call()).rejects.toMatchObject({ status: 500, code: "internal" });
    }
  });

  it("answers an unreadable id as not found without calling the app", async () => {
    const { invoke, calls } = fakeInvoke({});
    const accounts = new TauriAccountsClient(invoke);
    await expect(accounts.remove("abc")).rejects.toMatchObject({ status: 404, code: "not_found" });
    await expect(accounts.changePassword("0", "pw", null)).rejects.toMatchObject({
      code: "not_found",
    });
    expect(calls).toEqual([]);
  });

  it("is part of the desktop host", async () => {
    const { invoke } = fakeInvoke({ account_list: [] });
    expect(await createDesktopHost(invoke).accounts.list()).toEqual([]);
  });
});
