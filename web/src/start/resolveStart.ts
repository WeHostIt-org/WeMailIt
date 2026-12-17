/**
 * What the app shows when it starts.
 *
 * - Desktop app (Tauri): asks its engine whether it started. Not started → the engine's
 *   fixed message ("WeMailIt Could Not Start"). Started with at least one account → the
 *   mail window on the engine's mail. No account yet → as before: First Time Setup on the
 *   first run, then the mail window with the built-in sample data.
 * - Web (browser): asks the server. Setup required → First Time Setup; signed in → mail
 *   window; a sign-in waiting for its second step → two-step verification; otherwise →
 *   sign-in page, or the administrator recovery sign-in when the
 *   address is `/recovery`.
 *
 * Fails safe: if the web server cannot be reached, or answers the setup status with
 * anything unexpected (including 404 from a server that has no such endpoint yet), the
 * app shows "Cannot Reach The Server", never the mail window. A `503` answer (the server
 * is busy for a moment) shows "The Server Is Busy" instead, also with Try Again.
 */

import {
  ApiError,
  type ApiClients,
  type PendingSignIn,
  type SessionUser,
  type SignInMethods,
} from "../api/types.ts";
import type { DesktopHost } from "../api/tauri.ts";
import type { FirstRunStore } from "./firstRun.ts";

export type Runtime = "desktop" | "web";

export type StartState =
  | { kind: "checking" }
  | { kind: "unreachable"; detail: string }
  /**
   * The server answered `503` (`server_busy`, or a proxy's own 503): it is there but busy
   * for a moment, so the screen says that ("The Server Is Busy"), not "Cannot Reach".
   */
  | { kind: "busy" }
  /** The desktop app's engine did not start; `message` is its fixed text. */
  | { kind: "desktopError"; message: string }
  | { kind: "webSetup" }
  | { kind: "desktopSetup" }
  | { kind: "signIn"; methods: SignInMethods }
  /** The password was accepted; the second step (or its set-up) is still to do. */
  | { kind: "twoStep"; pending: PendingSignIn; passkey?: boolean }
  /** The administrator recovery sign-in (`/recovery`). */
  | { kind: "recovery" }
  /**
   * `user` is null in the desktop app, which has no server session. `local`: the
   * desktop app's own engine has accounts, so its mail is shown (else the sample data).
   */
  | { kind: "mail"; user: SessionUser | null; local?: boolean };

function describe(err: unknown): string {
  if (err instanceof ApiError) {
    if (err.status === 0) return "The server did not answer.";
    if (err.status === 404) return "The server does not offer First Time Setup (HTTP 404).";
    return `The server answered with HTTP ${String(err.status)}.`;
  }
  return "The server sent an answer WeMailIt does not understand.";
}

/** The address of the administrator recovery sign-in. */
export const RECOVERY_PATH = "/recovery";

export async function resolveStart(
  runtime: Runtime,
  clients: ApiClients,
  firstRun: FirstRunStore,
  path = "/",
  desktop?: DesktopHost,
): Promise<StartState> {
  if (runtime === "desktop") {
    if (desktop) {
      const status = await desktop.startupStatus();
      if (status.status === "error") return { kind: "desktopError", message: status.message };
      try {
        const accounts = await desktop.mail.accounts();
        if (accounts.length > 0) return { kind: "mail", user: null, local: true };
      } catch (err: unknown) {
        return {
          kind: "desktopError",
          message: err instanceof Error ? err.message : "WeMailIt could not read its accounts.",
        };
      }
    }
    return firstRun.isDone() ? { kind: "mail", user: null } : { kind: "desktopSetup" };
  }
  try {
    const status = await clients.setup.getStatus();
    if (status.setupRequired) return { kind: "webSetup" };
    // A sign-in waiting for its second step (also after a reload) continues there. It
    // comes first: a session already open in this browser stays until that sign-in has
    // finished.
    const pending = await clients.twoStep.getPending();
    if (pending) return { kind: "twoStep", pending };
    const user = await clients.auth.getSession();
    if (user) return { kind: "mail", user };
    if (path === RECOVERY_PATH) return { kind: "recovery" };
    return { kind: "signIn", methods: await clients.auth.getMethods() };
  } catch (err: unknown) {
    // Any 503, with or without the `server_busy` code (a proxy's own 503 page has none),
    // is the busy answer, the same rule as the busy text everywhere else.
    if (err instanceof ApiError && err.status === 503) return { kind: "busy" };
    return { kind: "unreachable", detail: describe(err) };
  }
}
