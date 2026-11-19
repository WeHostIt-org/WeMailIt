import { describe, expect, it, vi } from "vitest";

import { createHttpClients } from "./http.ts";
import { ApiError, type SetupCompleteRequest } from "./types.ts";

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
  user: { id: "u1", name: "Ada", email: "ada@x.test", role, twoStepSetupRequired: false },
  session: { kind, expiresAt: 2, idleExpiresAt: 1 },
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
        : apiError(501, "not_available_yet"),
    );
    await clients.setup.startSession("code");
    await clients.setup.detectMailServer("mail.example.test");
    await clients.auth.login("local", "a@x.test", "pw").catch(() => undefined);
    expect(header(fetchMock.mock.calls[0]?.[1], "X-CSRF-Token")).toBeUndefined();
    expect(header(fetchMock.mock.calls[1]?.[1], "X-CSRF-Token")).toBe("csrf-setup");
    expect(header(fetchMock.mock.calls[2]?.[1], "X-CSRF-Token")).toBeUndefined();
  });

  it("reports checks the server cannot do yet, and refused input", async () => {
    const replies = [
      apiError(501, "not_available_yet"),
      apiError(422, "validation_failed", {
        fields: [{ field: "issuer", code: "invalid", message: "Enter the issuer's address." }],
      }),
    ];
    const { clients, fetchMock } = setup(() => replies.shift() ?? json(500, {}));
    await expect(clients.setup.detectMailServer("mail.example.test")).resolves.toEqual({
      kind: "notAvailable",
      message: "Message for not_available_yet.",
    });
    await expect(clients.setup.testSso({ type: "generic", issuer: "x" })).resolves.toEqual({
      kind: "invalid",
      message: "Enter the issuer's address.",
    });
    expect(fetchMock.mock.calls[1]?.[1]?.body).toBe(
      JSON.stringify({ type: "generic", issuer: "x" }),
    );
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
      user: { name: "Ada", email: "ada@x.test", administrator: true, recovery: false },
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
      user: { name: "Ada", email: "ada@x.test", administrator: false, recovery: false },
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

  it("does not send Mailbox Login, which the server cannot do yet", async () => {
    const { clients, fetchMock } = setup(() => json(500, {}));
    await expect(clients.auth.login("mailbox", "a@x.test", "pw")).resolves.toEqual({
      kind: "notAvailable",
    });
    expect(fetchMock).not.toHaveBeenCalled();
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
