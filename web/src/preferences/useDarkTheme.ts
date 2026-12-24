import { useSyncExternalStore } from "react";

const DARK_QUERY = "(prefers-color-scheme: dark)";

/** The theme shown now: `data-theme` on <html> (Appearance), or the system's. */
function isDark(): boolean {
  const theme = document.documentElement.getAttribute("data-theme");
  if (theme !== null) return theme === "dark";
  return typeof window.matchMedia === "function" && window.matchMedia(DARK_QUERY).matches;
}

function subscribe(changed: () => void): () => void {
  const observer = new MutationObserver(changed);
  observer.observe(document.documentElement, { attributeFilter: ["data-theme"] });
  const query = typeof window.matchMedia === "function" ? window.matchMedia(DARK_QUERY) : undefined;
  query?.addEventListener("change", changed);
  return () => {
    observer.disconnect();
    query?.removeEventListener("change", changed);
  };
}

/** Whether the app is shown in its dark theme, as tokens.css decides it; follows changes. */
export function useDarkTheme(): boolean {
  return useSyncExternalStore(subscribe, isDark);
}
