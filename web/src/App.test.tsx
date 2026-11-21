import { fireEvent, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { getEngineInfo } from "./engine.ts";
import { renderApp } from "./test/renderApp.tsx";

describe("getEngineInfo", () => {
  it("reads name and version from the health endpoint", async () => {
    const fetchMock = vi.fn<typeof fetch>(() =>
      Promise.resolve(
        new Response(JSON.stringify({ status: "ok", name: "WeMailIt", version: "1.2.3" }), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
      ),
    );

    await expect(getEngineInfo(fetchMock)).resolves.toEqual({
      name: "WeMailIt",
      version: "1.2.3",
      runtime: "server",
    });
    expect(fetchMock).toHaveBeenCalledWith("/api/v1/health", expect.anything());
  });

  it("rejects on a non-OK response", async () => {
    const fetchMock = vi.fn<typeof fetch>(() =>
      Promise.resolve(new Response("nope", { status: 503 })),
    );
    await expect(getEngineInfo(fetchMock)).rejects.toThrow("HTTP 503");
  });
});

describe("App shell", () => {
  it("shows the engine version in the status bar and in Settings", async () => {
    await renderApp();
    const status = screen.getByRole("contentinfo", { name: "Status" });
    expect(await within(status).findByText("Engine 9.9.9")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(await screen.findByTestId("engine-version")).toHaveTextContent("9.9.9");
    expect(screen.getByRole("button", { name: "Check Again" })).toBeEnabled();
  });

  it("shows an error when the engine is unreachable", async () => {
    await renderApp({ loadEngineInfo: () => Promise.reject(new Error("offline")) });
    expect(await screen.findByText("Engine Unavailable")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(screen.getByText(/Cannot reach the engine: offline/)).toBeInTheDocument();
  });

  it("shows Not Available Yet for modules that are not built", async () => {
    await renderApp();
    fireEvent.click(screen.getByRole("button", { name: "Calendar" }));
    expect(screen.getByRole("heading", { level: 1, name: "Calendar" })).toBeInTheDocument();
    expect(
      screen.getByText("Not Available Yet", { selector: ".module-empty__status" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Calendar" })).toHaveAttribute(
      "aria-current",
      "page",
    );
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();

    fireEvent.keyDown(window, { key: "1", ctrlKey: true });
    expect(await screen.findByRole("listbox", { name: "Conversations" })).toBeInTheDocument();
  });

  it("has the main landmarks", async () => {
    await renderApp();
    expect(screen.getByRole("banner")).toBeInTheDocument();
    expect(screen.getByRole("main")).toBeInTheDocument();
    expect(screen.getByRole("navigation", { name: "Modules" })).toBeInTheDocument();
    expect(screen.getByRole("navigation", { name: "Folders" })).toBeInTheDocument();
    expect(screen.getByRole("search")).toBeInTheDocument();
    expect(screen.getByRole("contentinfo")).toBeInTheDocument();
  });
});
