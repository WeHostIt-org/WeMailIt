/**
 * Development only: App props that run the UI against the in-memory fake server.
 * Imported by main.tsx behind `import.meta.env.DEV`, so never part of a production build.
 */

import type { AppProps } from "../App.tsx";
import { FakeServer, type FakeOptions, type FakeStart } from "../api/fake.ts";
import { memoryFirstRunStore } from "../start/firstRun.ts";

const STARTS: Record<string, FakeStart> = {
  setup: "setupRequired",
  "signed-out": "signedOut",
  "signed-in": "signedIn",
  unreachable: "unreachable",
};

export function devFakeProps(env: ImportMetaEnv): AppProps {
  // `?fake=signed-out` in the address picks another start state without a restart.
  const mode =
    new URLSearchParams(window.location.search).get("fake") ?? env.VITE_WEMAILIT_FAKE_API ?? "";
  const latency = Number(env.VITE_WEMAILIT_FAKE_LATENCY ?? "600");
  const options: FakeOptions = {
    start: STARTS[mode] ?? "setupRequired",
    latencyMs: Number.isFinite(latency) ? latency : 600,
  };
  const clients = new FakeServer(options);
  console.info(`WeMailIt: development mode with the in-memory fake server (${mode}).`);
  return mode === "desktop"
    ? { clients, runtime: "desktop", firstRun: memoryFirstRunStore(false) }
    : { clients, runtime: "web" };
}
