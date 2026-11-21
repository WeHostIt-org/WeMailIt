/**
 * State and validation of the desktop app's first-run flow.
 *
 * Adding a mail account is not wired to the engine yet: the flow checks the form and
 * then forgets it. The password lives only in React state.
 */

import { isEmail, normaliseHost, type ImapSecurity, type SmtpSecurity } from "../web/model.ts";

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
  account: {
    name: string;
    email: string;
    password: string;
    dav: boolean;
    manual: boolean;
    imapHost: string;
    imapSecurity: ImapSecurity;
    smtpHost: string;
    smtpSecurity: SmtpSecurity;
  };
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
    account: {
      name: "",
      email: "",
      password: "",
      dav: true,
      manual: false,
      imapHost: "",
      imapSecurity: "993-tls",
      smtpHost: "",
      smtpSecurity: "465-tls",
    },
    server: { mode: "alone", address: "", decided: false, skipped: false },
  };
}

export const DESKTOP_FIELD = {
  name: "d-name",
  email: "d-email",
  password: "d-password",
  imap: "d-imap",
  smtp: "d-smtp",
  server: "d-server",
} as const;

export function validateDesktopStep(
  step: DesktopStepId,
  state: DesktopState,
): Record<string, string> {
  const errors: Record<string, string> = {};
  if (step === "account") {
    const a = state.account;
    if (!a.name.trim()) errors[DESKTOP_FIELD.name] = "Enter your name.";
    if (!isEmail(a.email))
      errors[DESKTOP_FIELD.email] = "Enter a full email address, such as name@example.com.";
    if (!a.password)
      errors[DESKTOP_FIELD.password] = "Enter your mailbox password or an app password.";
    if (a.manual) {
      if (!normaliseHost(a.imapHost)) errors[DESKTOP_FIELD.imap] = "Enter the IMAP host name.";
      if (!normaliseHost(a.smtpHost)) errors[DESKTOP_FIELD.smtp] = "Enter the SMTP host name.";
    }
  }
  if (step === "server" && state.server.mode === "server") {
    if (!/^https:\/\/[^\s/]+\S*$/i.test(state.server.address.trim()))
      errors[DESKTOP_FIELD.server] =
        "Enter the server address, starting with https://, such as https://webmail.example.com.";
  }
  return errors;
}
