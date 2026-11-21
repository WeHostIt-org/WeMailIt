/**
 * What the app shows when it starts.
 *
 * - Desktop app (Tauri): First Time Setup on the first run, then the mail window.
 * - Web (browser): asks the server. Setup required → First Time Setup; signed in → mail
 *   window; a sign-in waiting for its second step → two-step verification; otherwise →
 *   sign-in page, or the administrator recovery sign-in when the
 *   address is `/recovery`.
 *
 * Fails safe: if the web server cannot be reached, or answers the setup status with
 * anything unexpected (including 404 from a server that has no such endpoint yet), the
 * app shows "Cannot Reach The Server", never the mail window.
 */

import {
  ApiError,
  type ApiClients,
  type PendingSignIn,
  type SessionUser,
  type SignInMethods,
} from "../api/types.ts";
import type { FirstRunStore } from "./firstRun.ts";

export type Runtime = "desktop" | "web";

export type StartState =
  | { kind: "checking" }
  | { kind: "unreachable"; detail: string }
  | { kind: "webSetup" }
  | { kind: "desktopSetup" }
  | { kind: "signIn"; methods: SignInMethods }
  /** The password was accepted; the second step (or its set-up) is still to do. */
  | { kind: "twoStep"; pending: PendingSignIn }
  /** The administrator recovery sign-in (`/recovery`). */
  | { kind: "recovery" }
  /** `user` is null in the desktop app, which has no server session. */
  | { kind: "mail"; user: SessionUser | null };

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
): Promise<StartState> {
  if (runtime === "desktop") {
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
    return { kind: "unreachable", detail: describe(err) };
  }
}
