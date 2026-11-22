import type { PreferencesApi } from "../../preferences/usePreferences.ts";
import { Icon } from "../../ui/Icon.tsx";
import { Choice } from "../controls.tsx";
import { THEME_LABELS } from "../languages.ts";

/**
 * Theme and density, as cards. Used by the Appearance step of the desktop First Time
 * Setup and by Settings → Appearance. Changes apply straight away.
 */
export function AppearanceFields({ prefs, idPrefix }: { prefs: PreferencesApi; idPrefix: string }) {
  return (
    <>
      <fieldset className="section">
        <legend className="section-title">Theme</legend>
        <div className="choices">
          {(
            [
              ["system", "monitor", "Follows the Windows or desktop setting."],
              ["light", "sun", "Near-white surfaces."],
              ["dark", "moon", "Charcoal surfaces."],
            ] as const
          ).map(([value, icon, description]) => (
            <Choice
              key={value}
              name={`${idPrefix}-theme`}
              id={`${idPrefix}-theme-${value}`}
              checked={prefs.theme === value}
              onSelect={() => {
                prefs.setTheme(value);
              }}
              icon={<Icon name={icon} />}
              title={THEME_LABELS[value]}
              description={description}
            />
          ))}
        </div>
      </fieldset>
      <fieldset className="section">
        <legend className="section-title">Density</legend>
        <div className="choices two">
          <Choice
            name={`${idPrefix}-density`}
            id={`${idPrefix}-density-comfortable`}
            checked={prefs.density === "comfortable"}
            onSelect={() => {
              prefs.setDensity("comfortable");
            }}
            title="Comfortable"
            description="Avatars and a preview line in the message list."
          />
          <Choice
            name={`${idPrefix}-density`}
            id={`${idPrefix}-density-compact`}
            checked={prefs.density === "compact"}
            onSelect={() => {
              prefs.setDensity("compact");
            }}
            title="Compact"
            description="More messages on screen, smaller controls."
          />
        </div>
      </fieldset>
    </>
  );
}
