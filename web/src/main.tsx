import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { App, type AppProps } from "./App.tsx";
import { ConfirmedPage } from "./twostep/ConfirmedPage.tsx";
import { CONFIRMED_PATH } from "./twostep/providerWindow.ts";
import { applyPreferences, loadPreferences } from "./preferences/preferences.ts";
import { setUpServiceWorker } from "./pwa/serviceWorker.ts";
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
      {window.location.pathname === CONFIRMED_PATH ? (
        <ConfirmedPage search={window.location.search} />
      ) : (
        <App {...props} />
      )}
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

// Installable web app: registers public/sw.js in production web pages only; in the desktop
// app it removes any older registration instead (src/pwa/serviceWorker.ts).
void setUpServiceWorker();
