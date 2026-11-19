import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { App } from "./App.tsx";
import { applyPreferences, loadPreferences } from "./preferences/preferences.ts";
import "./styles/global.css";

// Apply the saved theme and density before the first paint.
applyPreferences(loadPreferences());

const root = document.getElementById("root");
if (!root) {
  throw new Error("Missing #root element");
}

createRoot(root).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
