import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

// The dev server proxies the API to a locally running wemailit-server.
const apiTarget = process.env.WEMAILIT_API_URL ?? "http://127.0.0.1:8080";

export default defineConfig({
  plugins: [react()],
  // Tauri expects a fixed port and must see Rust errors in the terminal.
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
    proxy: {
      "/api": apiTarget,
    },
    // The web root, plus ../api for the contract test (src/api/contract.test.ts), which
    // reads the server's api/openapi.json, and the engine's fold test vectors for
    // src/contacts/names.test.ts.
    fs: { allow: [".", "../api", "../crates/wemailit-core/src/contacts"] },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
  },
  test: {
    environment: "jsdom",
    setupFiles: ["./src/test/setup.ts"],
    css: true,
    // One test file per physical core, not per logical processor (the default, less
    // one). With a worker on every hardware thread the run competes with itself: the
    // first test of each file, which starts while every other worker loads its own
    // files, took up to 4 s (and more on a machine already busy with builds) and ran out
    // of the 5 s test time. At half, the whole run is no slower and no test comes near it.
    maxWorkers: "50%",
    // The shared build server runs other builds at the same time and is several times
    // slower then. A limit only has to end a test that hangs, so it is generous.
    testTimeout: 30_000,
    hookTimeout: 30_000,
  },
});
