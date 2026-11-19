/**
 * The mockup's language list. The UI is English only today, so the other languages are
 * listed but cannot be chosen yet.
 */
export const LANGUAGES = [
  { value: "en-US", label: "English (United States)", available: true },
  { value: "en-GB", label: "English (United Kingdom)", available: false },
  { value: "de", label: "Deutsch", available: false },
  { value: "es", label: "Español", available: false },
  { value: "fr", label: "Français", available: false },
  { value: "nl", label: "Nederlands", available: false },
] as const;

export function languageLabel(value: string): string {
  return LANGUAGES.find((l) => l.value === value)?.label ?? value;
}

export const THEME_LABELS = { system: "Match System", light: "Light", dark: "Dark" } as const;
