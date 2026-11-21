import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { App, type AppProps } from "./App.tsx";
import { applyPreferences, loadPreferences } from "./preferences/preferences.ts";
import "./styles/global.css";

// Apply the saved theme and density before the first paint.
applyPreferences(loadPreferences());

const root = document.getElementById("root");
if (!root) {
  throw new Error("Missing #root element");
}
const container = root;

function render(props: AppProps) {
  createRoot(container).render(
    <StrictMode>
      <App {...props} />
    </StrictMode>,
  );
}

// Development only: VITE_WEMAILIT_FAKE_API runs the UI against the in-memory fake server
// (docs/development.md). `import.meta.env.DEV` is false in `vite build`, so this branch and
// the fake are removed from production builds.
if (import.meta.env.DEV && import.meta.env.VITE_WEMAILIT_FAKE_API) {
  void import("./dev/devFake.ts").then(({ devFakeProps }) => {
    render(devFakeProps(import.meta.env));
  });
} else {
  render({});
}
