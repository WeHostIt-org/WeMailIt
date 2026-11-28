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
  },
});
