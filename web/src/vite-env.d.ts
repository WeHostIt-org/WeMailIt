/// <reference types="vite/client" />

interface ImportMetaEnv {
  /**
   * Development only (ignored by `vite build`): run against the in-memory fake server.
   * "setup" | "signed-out" | "signed-in" | "unreachable" | "desktop".
   */
  readonly VITE_WEMAILIT_FAKE_API?: string;
  /** Development only: delay of every fake call in milliseconds (default 600). */
  readonly VITE_WEMAILIT_FAKE_LATENCY?: string;
}

interface ImportMeta {
  readonly env: ImportMetaEnv;
}
