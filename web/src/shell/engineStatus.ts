import type { EngineInfo } from "../engine.ts";

export type EngineStatus =
  { kind: "loading" } | { kind: "ready"; info: EngineInfo } | { kind: "error"; message: string };
