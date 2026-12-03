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
    /**
     * Step 3's choice. "server" shows the link itself (the same as Settings → WeMailIt
     * Server); the address and the link live in the desktop app, not here.
     */
    mode: "alone" | "server";
    /** Continue or Skip has been used on the step. */
    decided: boolean;
    skipped: boolean;
  };
}

export function initialDesktopState(): DesktopState {
  return {
    language: "en-US",
    server: { mode: "alone", decided: false, skipped: false },
  };
}

/** Prefix of the account form's field ids ("d-name", "d-email", …). */
export const DESKTOP_ACCOUNT_PREFIX = "d";

export const DESKTOP_FIELD = {
  /** The "Link To A WeMailIt Server" choice of step 3. */
  link: "d-mode-server",
} as const;

/**
 * `linked`: the desktop app is linked to a WeMailIt server now. Choosing to link and then
 * pressing Continue before the link is done would leave the app standalone without saying
 * so; the step asks to finish the link or choose the other way instead.
 */
export function validateDesktopStep(
  step: DesktopStepId,
  state: DesktopState,
  linked = false,
): Record<string, string> {
  const errors: Record<string, string> = {};
  if (step === "server" && state.server.mode === "server" && !linked)
    errors[DESKTOP_FIELD.link] =
      "This app is not linked yet. Finish linking it, or choose Use On This Computer Only.";
  return errors;
}
