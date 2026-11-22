/**
 * State and validation of the desktop app's first-run flow.
 *
 * The mail account form is shared with Settings → Accounts (`accounts/accountForm.ts`).
 * In the desktop app, Continue on that step adds the account (the password goes to
 * Windows Credential Manager and is cleared from the form as soon as the check settles).
 * Without the desktop engine (the web build's preview of this flow) the form is only
 * checked, and then forgotten.
 */

export const DESKTOP_STEPS = [
  { id: "welcome", name: "Welcome" },
  { id: "account", name: "Add Mail Account" },
  { id: "server", name: "WeMailIt Server" },
  { id: "appearance", name: "Appearance" },
  { id: "done", name: "Done" },
] as const;

export type DesktopStepId = (typeof DESKTOP_STEPS)[number]["id"];

export interface DesktopState {
  language: string;
  server: {
    mode: "alone" | "server";
    address: string;
    /** Continue or Skip has been used on the step. */
    decided: boolean;
    skipped: boolean;
  };
}

export function initialDesktopState(): DesktopState {
  return {
    language: "en-US",
    server: { mode: "alone", address: "", decided: false, skipped: false },
  };
}

/** Prefix of the account form's field ids ("d-name", "d-email", …). */
export const DESKTOP_ACCOUNT_PREFIX = "d";

export const DESKTOP_FIELD = {
  server: "d-server",
} as const;

export function validateDesktopStep(
  step: DesktopStepId,
  state: DesktopState,
): Record<string, string> {
  const errors: Record<string, string> = {};
  if (step === "server" && state.server.mode === "server") {
    if (!/^https:\/\/[^\s/]+\S*$/i.test(state.server.address.trim()))
      errors[DESKTOP_FIELD.server] =
        "Enter the server address, starting with https://, such as https://webmail.example.com.";
  }
  return errors;
}
