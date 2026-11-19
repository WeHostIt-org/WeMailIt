import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { App } from "./App.tsx";
import { getEngineInfo } from "./engine.ts";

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

describe("App", () => {
  it("shows the engine version once loaded", async () => {
    render(
      <App
        loadEngineInfo={() =>
          Promise.resolve({ name: "WeMailIt", version: "9.9.9", runtime: "server" })
        }
      />,
    );
    expect(await screen.findByTestId("engine-version")).toHaveTextContent("9.9.9");
    expect(screen.getByRole("button", { name: "Check Again" })).toBeEnabled();
  });

  it("shows an error when the engine is unreachable", async () => {
    render(<App loadEngineInfo={() => Promise.reject(new Error("offline"))} />);
    expect(await screen.findByText(/Cannot reach the engine: offline/)).toBeInTheDocument();
  });
});
