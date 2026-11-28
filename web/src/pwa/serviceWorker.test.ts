import { describe, expect, it, vi } from "vitest";

import { setUpServiceWorker, type WorkerContainer, type WorkerHost } from "./serviceWorker.ts";

function fakeContainer(registrations = 0) {
  const unregister = vi.fn(() => Promise.resolve(true));
  const register = vi.fn(() => Promise.resolve({} as ServiceWorkerRegistration));
  const getRegistrations = vi.fn(() =>
    Promise.resolve(
      Array.from(
        { length: registrations },
        () => ({ unregister }) as unknown as ServiceWorkerRegistration,
      ),
    ),
  );
  const container = { register, getRegistrations } as unknown as WorkerContainer;
  return { container, register, getRegistrations, unregister };
}

function host(overrides: Partial<WorkerHost>): WorkerHost {
  return { container: undefined, secure: true, desktop: false, production: true, ...overrides };
}

describe("setUpServiceWorker", () => {
  it("registers /sw.js for the whole app in a secure production web page", async () => {
    const c = fakeContainer();
    expect(await setUpServiceWorker(host({ container: c.container }))).toBe("registered");
    expect(c.register).toHaveBeenCalledExactlyOnceWith("/sw.js", {
      scope: "/",
      updateViaCache: "none",
    });
    expect(c.getRegistrations).not.toHaveBeenCalled();
  });

  it("does nothing when the browser has no service workers", async () => {
    expect(await setUpServiceWorker(host({ container: undefined }))).toBe("skipped");
  });

  it("does nothing outside a secure context", async () => {
    const c = fakeContainer();
    expect(await setUpServiceWorker(host({ container: c.container, secure: false }))).toBe(
      "skipped",
    );
    expect(c.register).not.toHaveBeenCalled();
  });

  it("does nothing in the development server", async () => {
    const c = fakeContainer(1);
    expect(await setUpServiceWorker(host({ container: c.container, production: false }))).toBe(
      "skipped",
    );
    expect(c.register).not.toHaveBeenCalled();
    expect(c.unregister).not.toHaveBeenCalled();
  });

  it("never registers in the desktop app, and removes an older registration there", async () => {
    const c = fakeContainer(2);
    expect(await setUpServiceWorker(host({ container: c.container, desktop: true }))).toBe(
      "unregistered",
    );
    expect(c.register).not.toHaveBeenCalled();
    expect(c.unregister).toHaveBeenCalledTimes(2);

    const empty = fakeContainer(0);
    expect(
      await setUpServiceWorker(
        host({ container: empty.container, desktop: true, production: false }),
      ),
    ).toBe("skipped");
    expect(empty.register).not.toHaveBeenCalled();
  });

  it("stays silent when the browser refuses", async () => {
    const c = fakeContainer();
    c.register.mockRejectedValueOnce(new Error("SecurityError"));
    expect(await setUpServiceWorker(host({ container: c.container }))).toBe("failed");

    const d = fakeContainer();
    d.getRegistrations.mockRejectedValueOnce(new Error("SecurityError"));
    expect(await setUpServiceWorker(host({ container: d.container, desktop: true }))).toBe(
      "failed",
    );
  });

  it("is not registered by the test (development) build's defaults", async () => {
    // Vitest runs with import.meta.env.PROD false: the real host is never registered.
    expect(await setUpServiceWorker()).toBe("skipped");
  });
});
