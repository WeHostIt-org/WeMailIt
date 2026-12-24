import { describe, expect, it, vi } from "vitest";

import { createHttpClients } from "./http.ts";
import { ApiError, SERVER_BUSY, signInFailureText, type SetupCompleteRequest } from "./types.ts";

type Handler = (path: string, init: RequestInit) => Response | Promise<Response>;

function json(status: number, body: unknown, headers: Record<string, string> = {}) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json", ...headers },
  });
}

/** The server's error body. */
const apiError = (status: number, code: string, extra: Record<string, unknown> = {}) =>
  json(status, { code, message: `Message for ${code}.`, ...extra });

function setup(handler: Handler) {
  const fetchMock = vi.fn<typeof fetch>((input, init) =>
    Promise.resolve(
      handler(
        typeof input === "string" ? input : input instanceof URL ? input.href : input.url,
        init ?? {},
      ),
    ),
  );
  const clients = createHttpClients({ fetch: fetchMock, origin: "https://webmail.example.test" });
  return { clients, fetchMock };
}

const header = (init: RequestInit | undefined, name: string) =>
  (init?.headers as Record<string, string> | undefined)?.[name];

const session = (kind = "standard", role = "administrator", csrfToken = "csrf-session") => ({
  user: { id: "u1", name: "Ada", email: "ada@x.test", role, twoStepEnabled: true },
  session: {
    kind,
    method: kind === "recovery" ? "recovery" : "local_accounts",
    secondStep: "code",
    expiresAt: 2,
    idleExpiresAt: 1,
  },
  csrfToken,
});

const COMPLETE: SetupCompleteRequest = {
  general: { language: "en-US", theme: "system" },
  administrator: {
    name: "A",
    email: "a@x.test",
    password: "a long password",
    twoStepAtFirstSignIn: true,
  },
  mailServer: null,
  signInMethods: {
    localAccounts: {
      enabled: true,
      selfRegistration: false,
      selfRegistrationDomains: [],
      twoStepPolicy: "administrators_only",
    },
    mailboxLogin: {
      enabled: false,
      server: "mail_server",
      customImap: null,
      allowedDomains: [],
      autoAddMailbox: true,
    },
    singleSignOn: { enabled: false, providers: [] },
  },
};

describe("HTTP setup client", () => {
  it("reads the setup status", async () => {
    const { clients, fetchMock } = setup(() => json(200, { setupRequired: true }));
    await expect(clients.setup.getStatus()).resolves.toEqual({ setupRequired: true });
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/setup/status",
      expect.objectContaining({ method: "GET", credentials: "same-origin" }),
    );
  });

  it("throws on 404, so the app fails safe", async () => {
    const { clients } = setup(() => new Response("not found", { status: 404 }));
    await expect(clients.setup.getStatus()).rejects.toMatchObject({ status: 404 });
  });

  it("throws status 0 when the server cannot be reached", async () => {
    const clients = createHttpClients({
      fetch: () => Promise.reject(new TypeError("Failed to fetch")),
      origin: "https://x.test",
    });
    const err: unknown = await clients.setup.getStatus().catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiError);
    expect((err as ApiError).status).toBe(0);
  });

  it("says the server is busy on 503, never the bare status", async () => {
    const { clients } = setup(() => apiError(503, "server_busy", { retryAfterSeconds: 5 }));
    // A read the app starts with, a sign-in, an account change and a mail read.
    const failures = await Promise.all([
      clients.setup.getStatus().catch((e: unknown) => e),
      clients.auth.login("local", "ada@x.test", "pw").catch((e: unknown) => e),
      clients.auth.changePassword("old", "a new long password").catch((e: unknown) => e),
      clients.mail.accounts().catch((e: unknown) => e),
    ]);
    for (const err of failures) {
      expect(err).toBeInstanceOf(ApiError);
      expect(err).toMatchObject({
        status: 503,
        code: "server_busy",
        message: SERVER_BUSY,
      });
    }
    // A proxy's own 503 page (no WeMailIt body) reads the same.
    const proxy = setup(() => new Response("<html>busy</html>", { status: 503 }));
    await expect(proxy.clients.setup.getStatus()).rejects.toMatchObject({
      status: 503,
      message: SERVER_BUSY,
    });
    expect(signInFailureText(failures[1])).toBe(SERVER_BUSY);
    expect(signInFailureText(new ApiError("x", 0))).toMatch(/^Cannot reach the server/);
  });

  it("maps Setup Code answers", async () => {
    const replies = [
      json(200, { csrfToken: "csrf-setup", expiresAt: 1 }),
      apiError(401, "invalid_setup_code"),
      apiError(401, "setup_code_replaced"),
      apiError(429, "rate_limited", { retryAfterSeconds: 120 }),
      apiError(409, "setup_completed"),
    ];
    const { clients, fetchMock } = setup(() => replies.shift() ?? json(500, {}));
    await expect(clients.setup.startSession("ABCD")).resolves.toEqual({ kind: "ok" });
    await expect(clients.setup.startSession("x")).resolves.toEqual({ kind: "invalid" });
    await expect(clients.setup.startSession("x")).resolves.toEqual({ kind: "replaced" });
    await expect(clients.setup.startSession("x")).resolves.toEqual({
      kind: "throttled",
      retryAfterSeconds: 120,
    });
    await expect(clients.setup.startSession("x")).resolves.toEqual({ kind: "alreadyComplete" });
    const first = fetchMock.mock.calls[0]?.[1];
    expect(first?.body).toBe(JSON.stringify({ setupCode: "ABCD" }));
    expect(header(first, "Content-Type")).toBe("application/json");
  });

  it("sends the setup session's CSRF token on setup requests only", async () => {
    const { clients, fetchMock } = setup((path) =>
      path.endsWith("/setup/session")
        ? json(200, { csrfToken: "csrf-setup", expiresAt: 1 })
        : json(path.endsWith("/setup/sso/test") ? 200 : 501, { outcome: "connected" }),
    );
    await clients.setup.startSession("code");
    await clients.setup.testSso({ type: "google" });
    await clients.auth.login("local", "a@x.test", "pw").catch(() => undefined);
    expect(header(fetchMock.mock.calls[0]?.[1], "X-CSRF-Token")).toBeUndefined();
    expect(header(fetchMock.mock.calls[1]?.[1], "X-CSRF-Token")).toBe("csrf-setup");
    expect(header(fetchMock.mock.calls[2]?.[1], "X-CSRF-Token")).toBeUndefined();
  });

  it("maps every Test Connection answer", async () => {
    const replies = [
      json(200, { outcome: "no_signing_keys", publicUrlSet: false }),
      apiError(422, "validation_failed", {
        fields: [{ field: "issuer", code: "invalid", message: "Enter the issuer's address." }],
      }),
      apiError(429, "rate_limited", { retryAfterSeconds: 5 }),
      apiError(401, "setup_session_required"),
      apiError(409, "setup_completed"),
      json(200, { outcome: "something else" }),
    ];
    const { clients, fetchMock } = setup(() => replies.shift() ?? json(500, {}));
    await expect(clients.setup.testSso({ type: "google" })).resolves.toEqual({
      kind: "done",
      outcome: "no_signing_keys",
      publicUrlSet: false,
    });
    await expect(clients.setup.testSso({ type: "generic", issuer: "x" })).resolves.toEqual({
      kind: "invalid",
      message: "Enter the issuer's address.",
    });
    expect(fetchMock.mock.calls[1]?.[1]?.body).toBe(
      JSON.stringify({ type: "generic", issuer: "x" }),
    );
    await expect(clients.setup.testSso({ type: "google" })).resolves.toEqual({
      kind: "throttled",
      retryAfterSeconds: 5,
      message: "Message for rate_limited.",
    });
    await expect(clients.setup.testSso({ type: "google" })).resolves.toEqual({
      kind: "sessionExpired",
    });
    await expect(clients.setup.testSso({ type: "google" })).resolves.toEqual({
      kind: "alreadyComplete",
    });
    await expect(clients.setup.testSso({ type: "google" })).rejects.toThrow();
  });

  it("maps every Detect Settings answer", async () => {
    const service = (port: number, security: string, result: string) => ({
      port,
      security,
      result,
    });
    const found = {
      host: "mail.example.test",
      outcome: "checked",
      imap: service(993, "tls", "found"),
      smtp: service(587, "starttls", "not_reachable"),
      sieve: service(4190, "starttls", "certificate_problem"),
      dav: service(443, "https", "not_offered"),
    };
    const replies = [
      json(200, found),
      apiError(422, "validation_failed", {
        fields: [{ field: "host", code: "invalid", message: "Enter a host name." }],
      }),
      apiError(429, "rate_limited", { retryAfterSeconds: 5 }),
      apiError(401, "setup_session_required"),
      apiError(403, "csrf_rejected"),
      apiError(409, "setup_completed"),
      json(200, { ...found, outcome: "anything_else" }),
    ];
    const { clients, fetchMock } = setup(() => replies.shift() ?? json(500, {}));
    await expect(clients.setup.detectMailServer("mail.example.test", true)).resolves.toEqual({
      kind: "done",
      detection: found,
    });
    expect(fetchMock.mock.calls[0]?.[1]?.body).toBe(
      JSON.stringify({ host: "mail.example.test", privateNetwork: true }),
    );
    await expect(clients.setup.detectMailServer("x", false)).resolves.toEqual({
      kind: "invalid",
      message: "Enter a host name.",
    });
    await expect(clients.setup.detectMailServer("x", false)).resolves.toEqual({
      kind: "throttled",
      retryAfterSeconds: 5,
      message: "Message for rate_limited.",
    });
    await expect(clients.setup.detectMailServer("x", false)).resolves.toEqual({
      kind: "sessionExpired",
    });
    await expect(clients.setup.detectMailServer("x", false)).resolves.toEqual({
      kind: "sessionExpired",
    });
    await expect(clients.setup.detectMailServer("x", false)).resolves.toEqual({
      kind: "alreadyComplete",
    });
    // An answer that is not a detection is not shown as one.
    await expect(clients.setup.detectMailServer("x", false)).rejects.toThrow();
  });

  it("maps every Look Up answer and refuses one that is not a lookup", async () => {
    const server = (host: string, port: number, security: string) => ({
      host,
      port,
      security,
      place: "in_domain",
      addresses: "public",
      username: null,
    });
    const found = {
      domain: "example.test",
      found: {
        source: "autoconfig_host",
        sourceAddress: "https://autoconfig.example.test/mail/config-v1.1.xml",
        imap: server("Mail.Example.Test", 993, "tls"),
        smtp: server("mail.example.test", 465, "tls"),
        refused: 1,
      },
      tried: [],
    };
    const replies = [
      json(200, found),
      apiError(422, "validation_failed", {
        fields: [{ field: "email", code: "invalid", message: "Enter a full email address." }],
      }),
      apiError(429, "rate_limited", { retryAfterSeconds: 60 }),
      apiError(401, "setup_session_required"),
      apiError(409, "setup_completed"),
      // An unencrypted port, a host with a space, an unknown problem: not a lookup.
      json(200, {
        ...found,
        found: { ...found.found, imap: server("mail.example.test", 110, "tls") },
      }),
      json(200, { ...found, found: { ...found.found, smtp: server("mail example", 465, "tls") } }),
      json(200, { ...found, tried: [{ source: "well_known", problem: "anything" }] }),
    ];
    const { clients, fetchMock } = setup(() => replies.shift() ?? json(500, {}));
    const done = await clients.setup.lookUpMailSettings("priya@example.test");
    expect(fetchMock.mock.calls[0]?.[0]).toMatch(/\/api\/v1\/setup\/mail-server\/look-up$/);
    expect(fetchMock.mock.calls[0]?.[1]?.body).toBe(
      JSON.stringify({ email: "priya@example.test" }),
    );
    // Host names are shown in lower case, as they are used.
    expect(done).toMatchObject({
      kind: "done",
      lookup: { found: { imap: { host: "mail.example.test" }, refused: 1 } },
    });
    await expect(clients.setup.lookUpMailSettings("x")).resolves.toEqual({
      kind: "invalid",
      message: "Enter a full email address.",
    });
    await expect(clients.setup.lookUpMailSettings("x")).resolves.toMatchObject({
      kind: "throttled",
      retryAfterSeconds: 60,
    });
    await expect(clients.setup.lookUpMailSettings("x")).resolves.toEqual({
      kind: "sessionExpired",
    });
    await expect(clients.setup.lookUpMailSettings("x")).resolves.toEqual({
      kind: "alreadyComplete",
    });
    for (let i = 0; i < 3; i += 1)
      await expect(clients.setup.lookUpMailSettings("x")).rejects.toThrow();
  });

  it("reads the newer Detect Settings outcomes and findings", async () => {
    const service = (port: number, security: string, result: string) => ({
      port,
      security,
      result,
    });
    const tls = {
      host: "mail.example.test",
      outcome: "checked",
      imap: service(993, "tls", "not_encrypted"),
      smtp: service(587, "starttls", "tls_failed"),
      sieve: service(4190, "starttls", "trust_store_unavailable"),
      dav: service(443, "https", "found"),
    };
    const nothing = (outcome: string) => ({
      ...tls,
      outcome,
      imap: service(993, "tls", "not_checked"),
      smtp: service(587, "starttls", "not_checked"),
      sieve: service(4190, "starttls", "not_checked"),
      dav: service(443, "https", "not_checked"),
    });
    const replies = [
      json(200, tls),
      json(200, nothing("too_many_addresses")),
      json(200, nothing("not_allowed_by_policy")),
    ];
    const { clients } = setup(() => replies.shift() ?? json(500, {}));
    await expect(clients.setup.detectMailServer("x", false)).resolves.toEqual({
      kind: "done",
      detection: tls,
    });
    await expect(clients.setup.detectMailServer("x", false)).resolves.toMatchObject({
      detection: { outcome: "too_many_addresses" },
    });
    await expect(clients.setup.detectMailServer("x", false)).resolves.toMatchObject({
      detection: { outcome: "not_allowed_by_policy" },
    });
  });

  it("passes the abort signal of Detect Settings to fetch, and says it was aborted", async () => {
    const { clients, fetchMock } = setup((_url, init) => {
      const signal = init.signal;
      return new Promise<Response>((_resolve, reject) => {
        signal?.addEventListener("abort", () => {
          reject(new DOMException("The operation was aborted.", "AbortError"));
        });
      });
    });
    const controller = new AbortController();
    const pending = clients.setup.detectMailServer("x", false, controller.signal);
    controller.abort();
    await expect(pending).rejects.toMatchObject({ status: 0, code: "aborted" });
    expect(fetchMock.mock.calls[0]?.[1]?.signal).toBe(controller.signal);
    // Without a signal, a network failure is "cannot reach", not "aborted".
    const down = setup(() => Promise.reject(new TypeError("Failed to fetch")));
    await expect(down.clients.setup.detectMailServer("x", false)).rejects.toMatchObject({
      status: 0,
      code: undefined,
    });
  });

  it("maps Finish answers, including the field list", async () => {
    const fields = [{ field: "administrator.password", code: "policy", message: "Too short." }];
    const replies = [
      json(200, session()),
      apiError(401, "setup_session_required"),
      apiError(403, "csrf_rejected"),
      apiError(409, "setup_completed"),
      apiError(422, "validation_failed", { fields }),
    ];
    const { clients, fetchMock } = setup(() => replies.shift() ?? json(500, {}));
    await expect(clients.setup.complete(COMPLETE)).resolves.toEqual({
      kind: "ok",
      user: {
        name: "Ada",
        email: "ada@x.test",
        administrator: true,
        recovery: false,
        twoStepEnabled: true,
        method: "local_accounts",
        secondStep: "code",
      },
    });
    expect(fetchMock.mock.calls[0]?.[1]?.body).toBe(JSON.stringify(COMPLETE));
    await expect(clients.setup.complete(COMPLETE)).resolves.toEqual({ kind: "sessionExpired" });
    await expect(clients.setup.complete(COMPLETE)).resolves.toEqual({ kind: "sessionExpired" });
    await expect(clients.setup.complete(COMPLETE)).resolves.toEqual({ kind: "alreadyComplete" });
    await expect(clients.setup.complete(COMPLETE)).resolves.toEqual({
      kind: "invalid",
      message: "Message for validation_failed.",
      fields,
    });
  });

  it("uses the session's CSRF token after setup signs the administrator in", async () => {
    const { clients, fetchMock } = setup((path) =>
      path.endsWith("/setup/complete")
        ? json(200, session("standard", "administrator", "csrf-after-setup"))
        : new Response(null, { status: 204 }),
    );
    await clients.setup.complete(COMPLETE);
    await clients.auth.logout();
    expect(header(fetchMock.mock.calls[1]?.[1], "X-CSRF-Token")).toBe("csrf-after-setup");
  });

  it("builds redirect URLs on this origin, like the server's redirectPath", () => {
    const { clients } = setup(() => json(200, {}));
    expect(clients.setup.ssoRedirectUrl("example-sso")).toBe(
      "https://webmail.example.test/auth/oidc/example-sso/callback",
    );
  });
});

describe("HTTP auth client", () => {
  it("parses sign-in methods: enabled is the choice, available is what works", async () => {
    const { clients } = setup(() =>
      json(200, {
        setupRequired: false,
        localAccounts: {
          enabled: true,
          available: true,
          selfRegistration: { enabled: false, available: false },
        },
        mailboxLogin: { enabled: true, available: false, allowedDomains: ["example.test", 3] },
        singleSignOn: {
          enabled: true,
          providers: [
            { slug: "a", buttonName: "Example SSO", type: "authentik", available: false },
          ],
        },
      }),
    );
    await expect(clients.auth.getMethods()).resolves.toEqual({
      local: "on",
      mailbox: "notAvailable",
      mailboxDomains: ["example.test"],
      sso: [{ id: "a", name: "Example SSO", available: false }],
    });
  });

  it("reads the session and its CSRF token; 401 means signed out", async () => {
    const replies = [
      json(200, session("recovery", "administrator", "csrf-1")),
      new Response(null, { status: 204 }),
      apiError(401, "unauthenticated"),
    ];
    const { clients, fetchMock } = setup(() => replies.shift() ?? json(500, {}));
    await expect(clients.auth.getSession()).resolves.toEqual({
      name: "Ada",
      email: "ada@x.test",
      administrator: true,
      recovery: true,
      twoStepEnabled: true,
      method: "recovery",
      secondStep: "code",
    });
    await clients.auth.logout();
    expect(header(fetchMock.mock.calls[1]?.[1], "X-CSRF-Token")).toBe("csrf-1");
    await expect(clients.auth.getSession()).resolves.toBeNull();
  });

  it("maps sign-in answers", async () => {
    const replies = [
      json(200, session("standard", "user")),
      apiError(401, "invalid_credentials"),
      apiError(429, "rate_limited", { retryAfterSeconds: 90 }),
      json(429, {}, { "Retry-After": "45" }),
      apiError(403, "method_disabled"),
    ];
    const { clients, fetchMock } = setup(() => replies.shift() ?? json(500, {}));
    await expect(clients.auth.login("local", "ada@x.test", "pw")).resolves.toEqual({
      kind: "ok",
      user: {
        name: "Ada",
        email: "ada@x.test",
        administrator: false,
        recovery: false,
        twoStepEnabled: true,
        method: "local_accounts",
        secondStep: "code",
      },
    });
    expect(fetchMock.mock.calls[0]?.[0]).toBe("/api/v1/auth/login");
    expect(fetchMock.mock.calls[0]?.[1]?.body).toBe(
      JSON.stringify({ email: "ada@x.test", password: "pw" }),
    );
    await expect(clients.auth.login("local", "a@x.test", "pw")).resolves.toEqual({
      kind: "invalid",
    });
    await expect(clients.auth.login("local", "a@x.test", "pw")).resolves.toEqual({
      kind: "throttled",
      retryAfterSeconds: 90,
    });
    await expect(clients.auth.login("local", "a@x.test", "pw")).resolves.toEqual({
      kind: "throttled",
      retryAfterSeconds: 45,
    });
    await expect(clients.auth.login("local", "a@x.test", "pw")).resolves.toEqual({
      kind: "notAvailable",
    });
  });

  it("sends Mailbox Login as its own method, and maps its uniform failure", async () => {
    let reply = json(200, session("standard", "user"));
    const { clients, fetchMock } = setup(() => reply.clone());
    await expect(clients.auth.login("mailbox", "a@x.test", "pw")).resolves.toMatchObject({
      kind: "ok",
      user: { administrator: false },
    });
    expect(fetchMock.mock.calls[0]?.[0]).toBe("/api/v1/auth/login");
    expect(JSON.parse(fetchMock.mock.calls[0]?.[1]?.body as string)).toEqual({
      email: "a@x.test",
      password: "pw",
      method: "mailbox_login",
    });
    // A local sign-in does not name a method (the server's default).
    await clients.auth.login("local", "a@x.test", "pw");
    expect(JSON.parse(fetchMock.mock.calls[1]?.[1]?.body as string)).toEqual({
      email: "a@x.test",
      password: "pw",
    });
    reply = apiError(401, "invalid_credentials");
    await expect(clients.auth.login("mailbox", "a@x.test", "pw")).resolves.toEqual({
      kind: "invalid",
    });
  });

  it("reads mail and maps the mail errors to plain words", async () => {
    let reply: Response = json(200, [{ id: "1", email: "a@x.test", displayName: "A" }]);
    const { clients, fetchMock } = setup(() => reply.clone());
    await expect(clients.mail.accounts()).resolves.toHaveLength(1);
    reply = json(200, {
      items: [],
      total: 0,
      offset: 50,
      limit: 25,
    });
    await clients.mail.conversations("f/1", { offset: 50, limit: 25 });
    expect(fetchMock.mock.calls[1]?.[0]).toBe(
      "/api/v1/mail/folders/f%2F1/conversations?offset=50&limit=25",
    );
    for (const [status, code, text] of [
      [401, "unauthenticated", /session has ended/],
      [403, "forbidden", /No mailbox is connected to your account yet/],
      [403, "csrf_rejected", /Reload the page/],
      [404, "not_found", /no longer available/],
      [413, "message_too_large", /too large/],
      [422, "mail_authentication_failed", /no longer accepts the saved password/],
      [502, "mail_server_unavailable", /cannot be reached/],
      [504, "mail_server_timeout", /did not answer in time/],
    ] as const) {
      reply = apiError(status, code);
      await expect(clients.mail.body("1")).rejects.toMatchObject({ status, message: text });
    }
    // The server's words tell the recovery sign-in apart (`authorize` in api/mail.rs).
    reply = json(403, {
      code: "forbidden",
      message: "The recovery sign-in cannot open mail. Sign in normally to read your mail.",
    });
    await expect(clients.mail.body("1")).rejects.toMatchObject({
      status: 403,
      message: /recovery sign-in cannot open mail/,
    });
  });

  it("syncs with the session's CSRF token and reports every outcome", async () => {
    let reply: Response = json(200, session());
    const { clients, fetchMock } = setup(() => reply.clone());
    await clients.auth.getSession();
    reply = json(200, { status: "completed", newMessages: 3, failedFolders: 0, partial: false });
    await expect(clients.mail.syncAccount("1")).resolves.toEqual({
      kind: "completed",
      newMessages: 3,
      failedFolders: 0,
      partial: false,
    });
    expect(header(fetchMock.mock.calls[1]?.[1], "X-CSRF-Token")).toBe("csrf-session");
    reply = json(202, { status: "running", newMessages: 0, failedFolders: 0, partial: false });
    await expect(clients.mail.syncAccount("1")).resolves.toEqual({ kind: "running" });
    reply = apiError(409, "sync_in_progress");
    await expect(clients.mail.syncAccount("1")).resolves.toEqual({ kind: "busy" });
    reply = apiError(429, "rate_limited", { retryAfterSeconds: 30 });
    await expect(clients.mail.syncAccount("1")).resolves.toEqual({
      kind: "throttled",
      retryAfterSeconds: 30,
    });
    reply = apiError(502, "mail_server_unavailable");
    await expect(clients.mail.syncAccount("1")).resolves.toMatchObject({ kind: "failed" });
    reply = apiError(401, "unauthenticated");
    await expect(clients.mail.syncAccount("1")).rejects.toBeInstanceOf(ApiError);
  });

  it("uses the recovery endpoint for the recovery sign-in", async () => {
    const { clients, fetchMock } = setup(() => json(200, session("recovery")));
    await expect(clients.auth.recover("ada@x.test", "pw")).resolves.toMatchObject({
      kind: "ok",
      user: { recovery: true, administrator: true },
    });
    expect(fetchMock.mock.calls[0]?.[0]).toBe("/api/v1/auth/recovery");
  });
});
