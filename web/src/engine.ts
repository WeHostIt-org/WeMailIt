/**
 * Access to the WeMailIt engine.
 *
 * - In the desktop app (Tauri) the engine is embedded and reached through `invoke`.
 * - In the browser the engine runs in wemailit-server and is reached over HTTP.
 */

export interface EngineInfo {
  name: string;
  version: string;
  /** Where the engine is running. */
  runtime: "desktop" | "server";
}

export function isTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

function parseInfo(value: unknown): { name: string; version: string } {
  if (typeof value === "object" && value !== null) {
    const { name, version } = value as Record<string, unknown>;
    if (typeof name === "string" && typeof version === "string") {
      return { name, version };
    }
  }
  throw new Error("Unexpected response from the engine");
}

export async function getEngineInfo(fetchImpl: typeof fetch = fetch): Promise<EngineInfo> {
  if (isTauri()) {
    const { invoke } = await import("@tauri-apps/api/core");
    return { ...parseInfo(await invoke("engine_info")), runtime: "desktop" };
  }
  const res = await fetchImpl("/api/v1/health", { headers: { Accept: "application/json" } });
  if (!res.ok) {
    throw new Error(`Health check failed with HTTP ${String(res.status)}`);
  }
  return { ...parseInfo(await res.json()), runtime: "server" };
}
