import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FakeServer, type FakeStart } from "../api/fake.ts";
import { createHttpClients } from "../api/http.ts";
import { createDesktopHost, type Invoke } from "../api/tauri.ts";
import { engineOk } from "../test/renderApp.tsx";
import { memoryFirstRunStore, type FirstRunStore } from "./firstRun.ts";
import { resolveStart } from "./resolveStart.ts";

function renderWeb(start: FakeStart) {
  const fake = new FakeServer({ start });
  render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
  return fake;
}

describe("start gating (web)", () => {
  it("shows First Time Setup when the server needs it", async () => {
    renderWeb("setupRequired");
    expect(
      await screen.findByRole("heading", { level: 1, name: "Set Up This WeMailIt Server" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("listbox", { name: "Conversations" })).not.toBeInTheDocument();
  });

  it("shows the sign-in page when nobody is signed in", async () => {
    renderWeb("signedOut");
    expect(await screen.findByRole("heading", { level: 1, name: "Sign In" })).toBeInTheDocument();
    expect(screen.queryByRole("listbox", { name: "Conversations" })).not.toBeInTheDocument();
  });

  it("shows the mail window when signed in", async () => {
    renderWeb("signedIn");
    // The administrator has no mailbox: the window says so instead of showing sample mail.
    expect(await screen.findByRole("heading", { name: "No Mailbox Yet" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Account: Test Administrator" })).toBeInTheDocument();
  });

  it("fails safe when the server cannot be reached, and retries", async () => {
    const fake = renderWeb("unreachable");
    expect(
      await screen.findByRole("heading", { level: 1, name: "Cannot Reach The Server" }),
    ).toHaveFocus();
    expect(screen.getByText("The server did not answer.")).toBeInTheDocument();
    expect(screen.queryByRole("listbox", { name: "Conversations" })).not.toBeInTheDocument();

    fake.unreachable = false;
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(await screen.findByRole("heading", { level: 1, name: "Sign In" })).toBeInTheDocument();
  });

  it("fails safe when the server has no setup status endpoint (404)", async () => {
    const fetchMock = vi.fn<typeof fetch>(() =>
      Promise.resolve(new Response("Not Found", { status: 404 })),
    );
    const clients = createHttpClients({ fetch: fetchMock, origin: "https://x.test" });
    render(<App clients={clients} runtime="web" loadEngineInfo={engineOk} />);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Cannot Reach The Server" }),
    ).toBeInTheDocument();
    expect(screen.getByText(/does not offer First Time Setup \(HTTP 404\)/)).toBeInTheDocument();
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("says the server is busy (503 server_busy) under its own title, and retries", async () => {
    let busy = true;
    const fetchMock = vi.fn<typeof fetch>(() =>
      Promise.resolve(
        busy
          ? new Response(
              JSON.stringify({ code: "server_busy", message: "x", retryAfterSeconds: 5 }),
              {
                status: 503,
                headers: { "Content-Type": "application/json", "Retry-After": "5" },
              },
            )
          : new Response("Not Found", { status: 404 }),
      ),
    );
    const clients = createHttpClients({ fetch: fetchMock, origin: "https://x.test" });
    render(<App clients={clients} runtime="web" loadEngineInfo={engineOk} />);
    expect(
      await screen.findByRole("heading", { level: 1, name: "The Server Is Busy" }),
    ).toHaveFocus();
    expect(
      screen.getByText("The server is busy right now. Wait a moment and try again."),
    ).toBeInTheDocument();
    expect(screen.queryByText("Cannot Reach The Server")).not.toBeInTheDocument();
    expect(screen.queryByText(/HTTP 503/)).not.toBeInTheDocument();
    expect(screen.queryByText(/Check that the WeMailIt server is running/)).not.toBeInTheDocument();
    expect(screen.queryByRole("listbox", { name: "Conversations" })).not.toBeInTheDocument();

    // Try Again asks again; a different answer gets its own screen.
    busy = false;
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Cannot Reach The Server" }),
    ).toBeInTheDocument();
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("treats a proxy's own 503 page (no code) as busy too", async () => {
    const fetchMock = vi.fn<typeof fetch>(() =>
      Promise.resolve(
        new Response("<html>Service Unavailable</html>", {
          status: 503,
          headers: { "Content-Type": "text/html" },
        }),
      ),
    );
    const clients = createHttpClients({ fetch: fetchMock, origin: "https://x.test" });
    render(<App clients={clients} runtime="web" loadEngineInfo={engineOk} />);
    expect(
      await screen.findByRole("heading", { level: 1, name: "The Server Is Busy" }),
    ).toBeInTheDocument();
    expect(
      screen.getByText("The server is busy right now. Wait a moment and try again."),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Try Again" })).toBeInTheDocument();
  });

  it("keeps Cannot Reach The Server for a network error, never the busy title", async () => {
    const fetchMock = vi.fn<typeof fetch>(() => Promise.reject(new TypeError("Failed to fetch")));
    const clients = createHttpClients({ fetch: fetchMock, origin: "https://x.test" });
    await expect(resolveStart("web", clients, memoryFirstRunStore())).resolves.toEqual({
      kind: "unreachable",
      detail: "The server did not answer.",
    });
    render(<App clients={clients} runtime="web" loadEngineInfo={engineOk} />);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Cannot Reach The Server" }),
    ).toHaveFocus();
    expect(screen.queryByText("The Server Is Busy")).not.toBeInTheDocument();
  });

  it("continues a sign-in waiting for its second step even while a session is open", async () => {
    // The server keeps the browser's session until the new sign-in has finished.
    const fake = new FakeServer({ start: "signedIn" });
    const pending = { kind: "standard", stage: "code" } as unknown as Awaited<
      ReturnType<typeof fake.twoStep.getPending>
    >;
    fake.twoStep.getPending = () => Promise.resolve(pending);
    await expect(resolveStart("web", fake, memoryFirstRunStore())).resolves.toEqual({
      kind: "twoStep",
      pending,
    });
  });

  it("fails safe when the session check fails after setup", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    fake.auth.getSession = () => Promise.reject(new Error("boom"));
    await expect(resolveStart("web", fake, memoryFirstRunStore())).resolves.toMatchObject({
      kind: "unreachable",
    });
  });
});

describe("start gating (desktop)", () => {
  function renderDesktop(firstRun: FirstRunStore) {
    const fake = new FakeServer({ start: "unreachable" });
    render(
      <App
        clients={fake}
        runtime="desktop"
        firstRun={firstRun}
        loadEngineInfo={engineOk}
        initialSidebarOpen
      />,
    );
    return fake;
  }

  it("shows the first-run flow once, without asking any server", async () => {
    const getStatus = vi.fn();
    const fake = renderDesktop(memoryFirstRunStore(false));
    fake.setup.getStatus = getStatus;
    expect(
      await screen.findByRole("heading", { level: 1, name: "Welcome To WeMailIt" }),
    ).toBeInTheDocument();
    expect(getStatus).not.toHaveBeenCalled();
  });

  /** The desktop engine over a fake `invoke`: `accounts` decides what the app shows. */
  function desktopHost(status: unknown, accounts: unknown[] | Error) {
    const invoke = vi.fn<Invoke>((command) => {
      switch (command) {
        case "startup_status":
          return Promise.resolve(status);
        case "mail_accounts":
          return accounts instanceof Error ? Promise.reject(accounts) : Promise.resolve(accounts);
        case "mail_folders":
          return Promise.resolve([
            {
              id: "2",
              accountId: "1",
              name: "INBOX",
              delimiter: "/",
              role: "inbox",
              selectable: true,
              totalCount: 1,
              unreadCount: 1,
              lastSyncedAt: 1_700_000_000,
            },
          ]);
        case "mail_conversations":
          return Promise.resolve({
            items: [
              {
                id: "9",
                subject: "Quarterly Invoice From The Engine",
                participants: [{ name: "Bea", address: "bea@example.net" }],
                messageCount: 1,
                unreadCount: 1,
                flagged: false,
                hasAttachments: false,
                latestDate: 1_700_000_000,
                snippet: "Please pay soon.",
              },
            ],
            total: 1,
            offset: 0,
            limit: 100,
          });
        default:
          // Tauri rejects with the command's error value, not an Error.
          // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
          return Promise.reject({ status: 404, code: "not_found", message: "Not found." });
      }
    });
    return { host: createDesktopHost(invoke), invoke };
  }

  const ada = { id: "1", email: "ada@example.com", displayName: "Ada" };
  const ok = { status: "ok", dataDir: "G:/data" };

  it("decides from the engine: error, its mail, or the first run", async () => {
    const firstRun = memoryFirstRunStore(false);
    const fake = new FakeServer({ start: "unreachable" });
    const failed = desktopHost(
      {
        status: "error",
        kind: "already_running",
        message: "WeMailIt is already open.",
        dataDir: null,
      },
      [],
    );
    await expect(resolveStart("desktop", fake, firstRun, "/", failed.host)).resolves.toEqual({
      kind: "desktopError",
      message: "WeMailIt is already open.",
    });
    expect(failed.invoke).not.toHaveBeenCalledWith("mail_accounts", {});

    await expect(
      resolveStart("desktop", fake, firstRun, "/", desktopHost(ok, [ada]).host),
    ).resolves.toEqual({ kind: "mail", user: null, local: true });
    // No account yet: as before.
    await expect(
      resolveStart("desktop", fake, firstRun, "/", desktopHost(ok, []).host),
    ).resolves.toEqual({ kind: "desktopSetup" });
    await expect(
      resolveStart("desktop", fake, memoryFirstRunStore(true), "/", desktopHost(ok, []).host),
    ).resolves.toEqual({ kind: "mail", user: null });
    // The accounts cannot be read: an error, never the sample data.
    await expect(
      resolveStart(
        "desktop",
        fake,
        firstRun,
        "/",
        desktopHost(ok, { status: 500, code: "internal", message: "x" } as unknown as Error).host,
      ),
    ).resolves.toMatchObject({ kind: "desktopError" });
  });

  it("shows the engine's fixed message when it did not start", async () => {
    const { host } = desktopHost(
      {
        status: "error",
        kind: "database",
        message: "The mail database cannot be opened.",
        dataDir: null,
      },
      [],
    );
    render(
      <App
        clients={new FakeServer({ start: "unreachable" })}
        runtime="desktop"
        desktop={host}
        firstRun={memoryFirstRunStore(true)}
        loadEngineInfo={engineOk}
      />,
    );
    expect(
      await screen.findByRole("heading", { level: 1, name: "WeMailIt Could Not Start" }),
    ).toHaveFocus();
    expect(screen.getByText("The mail database cannot be opened.")).toBeInTheDocument();
    expect(screen.queryByRole("listbox", { name: "Conversations" })).not.toBeInTheDocument();
  });

  it("shows the engine's mail when it has an account", async () => {
    const { host, invoke } = desktopHost(ok, [ada]);
    render(
      <App
        clients={new FakeServer({ start: "unreachable" })}
        runtime="desktop"
        desktop={host}
        firstRun={memoryFirstRunStore(false)}
        loadEngineInfo={engineOk}
        initialSidebarOpen
      />,
    );
    expect(
      (await screen.findAllByText("Quarterly Invoice From The Engine")).length,
    ).toBeGreaterThan(0);
    expect(invoke).toHaveBeenCalledWith("mail_conversations", {
      folderId: 2,
      offset: 0,
      limit: 100,
    });
  });

  it("opens the mail window after the first run", async () => {
    renderDesktop(memoryFirstRunStore(true));
    expect(await screen.findByRole("listbox", { name: "Conversations" })).toBeInTheDocument();
    // No server session on the desktop: the account button stays inert.
    expect(screen.getByRole("button", { name: /^Account:/ })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
  });
});
