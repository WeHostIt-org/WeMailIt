/**
 * Runs `public/sw.js` in a fake service-worker global and checks its rules: nothing under
 * /api/ or /auth/, no POST and no cross-origin request is ever answered by the worker or
 * read from or written to a cache; only the offline files are stored, only from a clean
 * same-origin 200; pages always come from the network.
 */

import { beforeEach, describe, expect, it, vi } from "vitest";

import swSource from "../../public/sw.js?raw";

const ORIGIN = "https://webmail.example.com";

interface FakeResponse {
  status: number;
  type: string;
  redirected: boolean;
  label: string;
}

const ok = (label: string): FakeResponse => ({
  status: 200,
  type: "basic",
  redirected: false,
  label,
});

type Listener = (event: unknown) => void;

interface FakeRequest {
  url: string;
  method: string;
  mode: string;
}

function setUp(network: (url: string) => Promise<FakeResponse>) {
  const listeners = new Map<string, Listener>();
  const store = new Map<string, Map<string, FakeResponse>>();
  const reads: string[] = [];
  const writes: string[] = [];
  const deleted: string[] = [];
  const fetch = vi.fn((input: string | FakeRequest) =>
    network(typeof input === "string" ? input : input.url),
  );
  const caches = {
    open: (name: string) => {
      let entries = store.get(name);
      if (!entries) {
        entries = new Map();
        store.set(name, entries);
      }
      const cache = entries;
      return Promise.resolve({
        put: (url: string, response: FakeResponse) => {
          writes.push(url);
          cache.set(url, response);
          return Promise.resolve();
        },
        match: (url: string) => {
          reads.push(url);
          return Promise.resolve(cache.get(url));
        },
      });
    },
    keys: () => Promise.resolve([...store.keys()]),
    delete: (name: string) => {
      deleted.push(name);
      return Promise.resolve(store.delete(name));
    },
  };
  const self = {
    location: { origin: ORIGIN },
    addEventListener: (type: string, listener: Listener) => listeners.set(type, listener),
    skipWaiting: vi.fn(() => Promise.resolve()),
    clients: { claim: vi.fn(() => Promise.resolve()) },
  };
  const ResponseFake = {
    error: () => ({ status: 0, type: "error", redirected: false, label: "error" }),
  };
  // The worker is plain script: run it with the fakes as its globals.
  // eslint-disable-next-line @typescript-eslint/no-implied-eval
  const run = new Function("self", "caches", "fetch", "Response", swSource) as (
    ...args: unknown[]
  ) => void;
  run(self, caches, fetch, ResponseFake);

  async function lifecycle(type: "install" | "activate") {
    let done: Promise<unknown> = Promise.resolve();
    listeners.get(type)?.({ waitUntil: (p: Promise<unknown>) => (done = p) });
    await done;
  }

  /** Dispatches a fetch event; the worker's answer, or undefined when it did not answer. */
  async function request(url: string, init: { method?: string; mode?: string } = {}) {
    let answer: Promise<FakeResponse> | undefined;
    listeners.get("fetch")?.({
      request: { url, method: init.method ?? "GET", mode: init.mode ?? "cors" },
      respondWith: (p: Promise<FakeResponse>) => (answer = p),
    });
    return answer === undefined ? undefined : await answer;
  }

  return { self, store, reads, writes, deleted, fetch, lifecycle, request };
}

const online = (url: string) => Promise.resolve(ok(url));
const offline = () => Promise.reject(new TypeError("Failed to fetch"));

describe("sw.js", () => {
  let network: (url: string) => Promise<FakeResponse>;
  beforeEach(() => {
    network = online;
  });

  it("stores only the offline files on install, then takes over at once", async () => {
    const sw = setUp((url) => network(url));
    await sw.lifecycle("install");
    expect([...sw.writes].sort()).toEqual([`${ORIGIN}/offline.css`, `${ORIGIN}/offline.html`]);
    expect(sw.fetch).toHaveBeenCalledWith(`${ORIGIN}/offline.html`, {
      cache: "no-cache",
      credentials: "omit",
    });
    expect(sw.self.skipWaiting).toHaveBeenCalledOnce();
  });

  it("never stores an answer that is not a clean same-origin 200", async () => {
    for (const bad of [
      { status: 404, type: "basic", redirected: false },
      { status: 200, type: "opaque", redirected: false },
      { status: 200, type: "cors", redirected: false },
      { status: 200, type: "basic", redirected: true },
      { status: 206, type: "basic", redirected: false },
    ]) {
      const sw = setUp(() => Promise.resolve({ ...bad, label: "bad" }));
      await sw.lifecycle("install");
      expect(sw.writes, JSON.stringify(bad)).toEqual([]);
      // Install still completes: the app stays installable.
      expect(sw.self.skipWaiting).toHaveBeenCalledOnce();
    }
  });

  it("deletes only its own older caches on activate and claims the pages", async () => {
    const sw = setUp(online);
    for (const name of ["wemailit-shell-0", "wemailit-shell-2", "something-else"]) {
      sw.store.set(name, new Map());
    }
    await sw.lifecycle("activate");
    expect(sw.deleted).toEqual(["wemailit-shell-0"]);
    expect(sw.self.clients.claim).toHaveBeenCalledOnce();
  });

  it("never answers, reads or stores API, sign-in, POST or cross-origin requests", async () => {
    const sw = setUp((url) => network(url));
    await sw.lifecycle("install");
    const writesAfterInstall = sw.writes.length;
    sw.fetch.mockClear();

    const untouched: [string, { method?: string; mode?: string }][] = [
      [`${ORIGIN}/api/v1/mail/accounts`, {}],
      [`${ORIGIN}/api/v1/auth/session`, {}],
      [`${ORIGIN}/api/v1/mail/messages/7/html`, { mode: "navigate" }],
      [`${ORIGIN}/api/v1/mail/messages/7/attachments/0`, { mode: "navigate" }],
      [`${ORIGIN}/api/v1/offline.html`, {}],
      [`${ORIGIN}/api`, { mode: "navigate" }],
      [`${ORIGIN}/auth/oidc/example/callback?code=x&state=y`, { mode: "navigate" }],
      [`${ORIGIN}/api/v1/auth/login`, { method: "POST" }],
      [`${ORIGIN}/`, { method: "POST", mode: "navigate" }],
      [`${ORIGIN}/offline.html`, { method: "POST" }],
      ["https://evil.example.net/", { mode: "navigate" }],
      ["https://evil.example.net/offline.html", {}],
      ["https://cdn.example.net/api/v1/x", {}],
      [`${ORIGIN}/assets/index-abc123.js`, {}],
      [`${ORIGIN}/icons/icon-192.png`, {}],
      [`${ORIGIN}/offline.css?v=2`, {}],
    ];
    for (network of [online, offline]) {
      for (const [url, init] of untouched) {
        expect(await sw.request(url, init), `${url} ${JSON.stringify(init)}`).toBeUndefined();
      }
    }
    expect(sw.fetch).not.toHaveBeenCalled();
    expect(sw.reads).toEqual([]);
    expect(sw.writes).toHaveLength(writesAfterInstall);
  });

  it("loads pages from the network and never stores them", async () => {
    const sw = setUp((url) => network(url));
    await sw.lifecycle("install");
    const writesAfterInstall = sw.writes.length;

    const page = await sw.request(`${ORIGIN}/mail/inbox`, { mode: "navigate" });
    expect(page?.label).toBe(`${ORIGIN}/mail/inbox`);
    expect(sw.reads).toEqual([]);
    expect(sw.writes).toHaveLength(writesAfterInstall);
  });

  it("shows the stored offline page when a page cannot be loaded", async () => {
    const sw = setUp((url) => network(url));
    await sw.lifecycle("install");
    const writesAfterInstall = sw.writes.length;

    network = offline;
    const page = await sw.request(`${ORIGIN}/`, { mode: "navigate" });
    expect(page?.label).toBe(`${ORIGIN}/offline.html`);
    const css = await sw.request(`${ORIGIN}/offline.css`, { mode: "no-cors" });
    expect(css?.label).toBe(`${ORIGIN}/offline.css`);
    expect(sw.writes).toHaveLength(writesAfterInstall);
  });

  it("answers with a network error when nothing was stored", async () => {
    const sw = setUp(offline);
    await sw.lifecycle("install");
    expect(sw.writes).toEqual([]);
    const page = await sw.request(`${ORIGIN}/`, { mode: "navigate" });
    expect(page?.type).toBe("error");
  });
});
