import { useCallback, useLayoutEffect, useState } from "react";

import {
  applyPreferences,
  loadPreferences,
  savePreferences,
  type Density,
  type Preferences,
  type ThemePreference,
} from "./preferences.ts";

export interface PreferencesApi extends Preferences {
  setTheme: (theme: ThemePreference) => void;
  setDensity: (density: Density) => void;
}

/** Theme and density, loaded from and saved to storage and applied to <html>. */
export function usePreferences(): PreferencesApi {
  const [prefs, setPrefs] = useState<Preferences>(loadPreferences);

  useLayoutEffect(() => {
    applyPreferences(prefs);
  }, [prefs]);

  const update = useCallback((patch: Partial<Preferences>) => {
    setPrefs((current) => {
      const next = { ...current, ...patch };
      savePreferences(next);
      return next;
    });
  }, []);

  const setTheme = useCallback(
    (theme: ThemePreference) => {
      update({ theme });
    },
    [update],
  );
  const setDensity = useCallback(
    (density: Density) => {
      update({ density });
    },
    [update],
  );

  return { ...prefs, setTheme, setDensity };
}
