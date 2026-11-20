import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FakeServer, type FakeStart } from "../api/fake.ts";
import { createHttpClients } from "../api/http.ts";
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
