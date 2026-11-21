/**
 * Per-user display preferences: theme and density.
 *
 * Stored in localStorage. Storage can be unavailable (private windows, blocked site
 * data, some embedded webviews), so every access is wrapped and falls back to the
 * defaults. Applied as `data-theme` / `data-density` on <html>, which tokens.css reads.
 */

export type ThemePreference = "system" | "light" | "dark";
export type Density = "comfortable" | "compact";

export interface Preferences {
  theme: ThemePreference;
  density: Density;
}

export const DEFAULT_PREFERENCES: Preferences = { theme: "system", density: "comfortable" };

export const STORAGE_KEYS = {
  theme: "wemailit.theme",
  density: "wemailit.density",
} as const;

const THEMES: readonly ThemePreference[] = ["system", "light", "dark"];
const DENSITIES: readonly Density[] = ["comfortable", "compact"];

function read(key: string): string | null {
  try {
    return window.localStorage.getItem(key);
  } catch {
    return null;
  }
}

function write(key: string, value: string): void {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // Storage unavailable: the preference still applies for this session.
  }
}

function isOneOf<T extends string>(values: readonly T[], value: string | null): value is T {
  return value !== null && (values as readonly string[]).includes(value);
}

export function loadPreferences(): Preferences {
  const theme = read(STORAGE_KEYS.theme);
  const density = read(STORAGE_KEYS.density);
  return {
    theme: isOneOf(THEMES, theme) ? theme : DEFAULT_PREFERENCES.theme,
    density: isOneOf(DENSITIES, density) ? density : DEFAULT_PREFERENCES.density,
  };
}

export function savePreferences(prefs: Preferences): void {
  write(STORAGE_KEYS.theme, prefs.theme);
  write(STORAGE_KEYS.density, prefs.density);
}

/** "system" removes data-theme so the prefers-color-scheme rules in tokens.css apply. */
export function applyPreferences(prefs: Preferences, root: HTMLElement = document.documentElement) {
  if (prefs.theme === "system") root.removeAttribute("data-theme");
  else root.setAttribute("data-theme", prefs.theme);
  root.setAttribute("data-density", prefs.density);
}
