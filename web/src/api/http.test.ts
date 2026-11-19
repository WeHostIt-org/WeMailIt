import { describe, expect, it, vi } from "vitest";

import { createHttpClients } from "./http.ts";
import { ApiError } from "./types.ts";

type Handler = (path: string, init: RequestInit) => Response | Promise<Response>;

function json(status: number, body: unknown, headers: Record<string, string> = {}) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json", ...headers },
  });
}

function setup(handler: Handler, cookies = "") {
  const fetchMock = vi.fn<typeof fetch>((input, init) =>
    Promise.resolve(
      handler(
        typeof input === "string" ? input : input instanceof URL ? input.href : input.url,
        init ?? {},
      ),
    ),
  );
  const navigate = vi.fn<(url: string) => void>();
  const clients = createHttpClients({
    fetch: fetchMock,
    origin: "https://webmail.example.test",
    navigate,
    readCookies: () => cookies,
  });
  return { clients, fetchMock, navigate };
}

const header = (init: RequestInit | undefined, name: string) =>
  (init?.headers as Record<string, string> | undefined)?.[name];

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
      new Response(null, { status: 204 }),
      json(401, { error: { code: "invalid_setup_code" } }),
      json(429, { error: { code: "too_many_attempts" } }),
      json(409, {}),
    ];
    const { clients, fetchMock } = setup(() => replies.shift() ?? json(500, {}));
    await expect(clients.setup.startSession("ABCD")).resolves.toEqual({ kind: "ok" });
    await expect(clients.setup.startSession("x")).resolves.toEqual({ kind: "invalid" });
    await expect(clients.setup.startSession("x")).resolves.toEqual({ kind: "tooManyAttempts" });
    await expect(clients.setup.startSession("x")).resolves.toEqual({ kind: "alreadyComplete" });
    expect(fetchMock.mock.calls[0]?.[1]?.body).toBe(JSON.stringify({ setupCode: "ABCD" }));
  });

  it("sends the CSRF token from an earlier response on state-changing requests", async () => {
    const { clients, fetchMock } = setup((path) =>
      path.endsWith("/setup/status")
        ? json(200, { setupRequired: true, csrfToken: "tok-1" })
        : new Response(null, { status: 204 }),
    );
    await clients.setup.getStatus();
    await clients.setup.startSession("code");
    expect(header(fetchMock.mock.calls[0]?.[1], "X-CSRF-Token")).toBeUndefined();
    expect(header(fetchMock.mock.calls[1]?.[1], "X-CSRF-Token")).toBe("tok-1");
  });

  it("falls back to the CSRF cookie", async () => {
    const { clients, fetchMock } = setup(
      () => new Response(null, { status: 204 }),
      "other=1; wemailit_csrf=cookie-tok",
    );
    await clients.auth.logout();
    expect(header(fetchMock.mock.calls[0]?.[1], "X-CSRF-Token")).toBe("cookie-tok");
  });

  it("treats missing detect and test endpoints as not available yet", async () => {
    const { clients } = setup(() => new Response(null, { status: 501 }));
    await expect(clients.setup.detectMailServer("mail.example.test")).resolves.toEqual({
      kind: "notAvailable",
    });
    await expect(
      clients.setup.testSso({ preset: "generic", issuer: "https://sso.test", clientId: "c" }),
    ).resolves.toEqual({ kind: "notAvailable" });
  });

  it("parses detected endpoints", async () => {
    const { clients } = setup(() =>
      json(200, {
        status: "detected",
        source: "Mailcow autodiscover",
        endpoints: [
          { service: "imap", address: "mail.example.test:993", security: "tls" },
          { service: "bogus", address: "x", security: "tls" },
        ],
      }),
    );
    await expect(clients.setup.detectMailServer("mail.example.test")).resolves.toEqual({
      kind: "detected",
      source: "Mailcow autodiscover",
      endpoints: [{ service: "imap", address: "mail.example.test:993", security: "tls" }],
    });
  });

  it("maps Finish answers", async () => {
    const replies = [
      new Response(null, { status: 204 }),
      json(403, {}),
      json(422, { error: { code: "invalid", message: "Bad issuer." } }),
    ];
    const { clients } = setup(() => replies.shift() ?? json(500, {}));
    const body = {
      administrator: {
        name: "A",
        email: "a@x.test",
        password: "p",
        setUpTwoStepAtFirstSignIn: true,
      },
      mailServer: null,
      signIn: { local: null, mailbox: null, sso: null },
    };
    await expect(clients.setup.complete(body)).resolves.toEqual({ kind: "ok" });
    await expect(clients.setup.complete(body)).resolves.toEqual({ kind: "sessionExpired" });
    await expect(clients.setup.complete(body)).resolves.toEqual({
      kind: "rejected",
      message: "Bad issuer.",
    });
  });

  it("builds redirect URLs on this origin", () => {
    const { clients } = setup(() => json(200, {}));
    expect(clients.setup.ssoRedirectUrl("example-sso")).toBe(
      "https://webmail.example.test/auth/oidc/example-sso/callback",
    );
  });
});

describe("HTTP auth client", () => {
  it("parses sign-in methods, including ones not available yet", async () => {
    const { clients } = setup(() =>
      json(200, {
        local: { enabled: true },
        mailbox: { enabled: true, available: false, domains: ["example.test", 3] },
        sso: {
          providers: [
            { id: "a", name: "Example SSO" },
            { id: "b", name: "Other", available: false },
          ],
        },
      }),
    );
    await expect(clients.auth.getMethods()).resolves.toEqual({
      local: "on",
      mailbox: "notAvailable",
      mailboxDomains: ["example.test"],
      sso: [
        { id: "a", name: "Example SSO", available: true },
        { id: "b", name: "Other", available: false },
      ],
    });
  });

  it("reads the session; 401 means signed out", async () => {
    const replies = [
      json(200, { user: { name: "Ada", email: "ada@x.test", administrator: true } }),
      json(401, {}),
    ];
    const { clients } = setup(() => replies.shift() ?? json(500, {}));
    await expect(clients.auth.getSession()).resolves.toEqual({
      name: "Ada",
      email: "ada@x.test",
      administrator: true,
    });
    await expect(clients.auth.getSession()).resolves.toBeNull();
  });

  it("maps sign-in answers", async () => {
    const replies = [
      json(200, { user: { name: "Ada", email: "ada@x.test" } }),
      json(401, {}),
      json(429, {}, { "Retry-After": "90" }),
      json(501, {}),
    ];
    const { clients, fetchMock } = setup(() => replies.shift() ?? json(500, {}));
    await expect(clients.auth.login("local", "ada@x.test", "pw")).resolves.toMatchObject({
      kind: "ok",
    });
    expect(fetchMock.mock.calls[0]?.[1]?.body).toBe(
      JSON.stringify({ method: "local", email: "ada@x.test", password: "pw" }),
    );
    await expect(clients.auth.login("local", "a@x.test", "pw")).resolves.toEqual({
      kind: "invalid",
    });
    await expect(clients.auth.login("mailbox", "a@x.test", "pw")).resolves.toEqual({
      kind: "throttled",
      retryAfterSeconds: 90,
    });
    await expect(clients.auth.login("mailbox", "a@x.test", "pw")).resolves.toEqual({
      kind: "notAvailable",
    });
  });

  it("starts single sign-on with a page navigation", () => {
    const { clients, navigate, fetchMock } = setup(() => json(200, {}));
    clients.auth.beginSso("example sso");
    expect(navigate).toHaveBeenCalledWith("/api/v1/auth/oidc/example%20sso/start");
    expect(fetchMock).not.toHaveBeenCalled();
  });
});
