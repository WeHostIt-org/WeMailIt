/**
 * Texts of the WeMailIt server screens in the desktop app (Settings → WeMailIt Server and
 * the lock screens), kept in one place so the screens and their tests agree.
 */

import type { LinkState, LockReason } from "../api/tauriLink.ts";
import { ApiError, SERVER_BUSY } from "../api/types.ts";
import { formatDay, formatWhen } from "../twostep/text.ts";

/** Said on every lock screen: locking never removes anything. */
export const LOCKED_NOT_DELETED =
  "Your mail, contacts and calendar stay on this computer. They are locked, not deleted.";

/** The lock screen's title and text for each reason. */
export function lockTexts(state: LinkState): { title: string; text: string } {
  const server = state.server ? serverName(state.server) : "your WeMailIt server";
  const reason: LockReason = state.lock?.reason ?? "administrator";
  // An administrator's or blocked person's lock whose link on this computer is lost.
  const lost = state.lock?.linkLost
    ? ` This app's link to ${server} is also lost, so it cannot be unlocked from here: ask your administrator, or set the app up again.`
    : "";
  switch (reason) {
    case "person_blocked":
      return {
        title: "Your Account Has Been Blocked",
        text: `Your administrator blocked your account on ${server}, so this app is locked. Only your administrator can unblock it.${lost}`,
      };
    case "sign_in_required":
      return {
        title: "Sign In Again To Keep Using This App",
        text: `Your administrator asked you to sign in to ${server} again. Press Sign In Again: your browser opens, and you type the code this app shows.`,
      };
    case "offline": {
      // The limit as the server set it: "7 days", "12 hours".
      const limit = timeLeft(state.offline?.limitSeconds ?? 7 * 86400);
      return {
        title: "This App Needs To Reach Your WeMailIt Server",
        text: `WeMailIt has not reached ${server} for ${limit}, so it locked itself, as your administrator set it up. It unlocks as soon as it reaches the server again. Check that this computer is online, then press Try Again.`,
      };
    }
    case "check_needed":
      return {
        title: "Checking This App With Your WeMailIt Server",
        text: `WeMailIt could not confirm this app's link to ${server} on this computer, so it stays locked until it reaches the server. Check that this computer is online, then press Try Again.`,
      };
    case "unknown_to_server":
      return {
        title: "Your WeMailIt Server No Longer Knows This App",
        text: `${server} did not accept this app's sign-in, so the app is locked. Link it again to the same server to unlock it. Ask your administrator if this keeps happening.`,
      };
    case "administrator":
      return {
        title: "This App Has Been Locked By Your Administrator",
        text: `Your administrator locked WeMailIt on this computer from ${server}. Only your administrator can unlock it.${lost}`,
      };
  }
}

/**
 * A server that answered `503 server_busy` (the check-in's `busy`, or a link command's error):
 * there, but busy for a moment. The same title and words as the web start screen
 * (`StartBusy`), never "Cannot Reach".
 */
export const SERVER_BUSY_TITLE = "The Server Is Busy";
/** The short tag of Settings → WeMailIt Server while the server is busy. */
export const SERVER_BUSY_TAG = "Server Busy";

/** A link command's error was the server's `503 server_busy`. */
export function isServerBusy(err: unknown): boolean {
  return err instanceof ApiError && err.status === 503 && err.code === "server_busy";
}

/** The result line of Try Again (the lock screen, Settings and the status bar). */
export function checkResult(state: LinkState): string {
  if (state.state === "locked") {
    if (state.busy) return `${SERVER_BUSY} The app stays locked until it can check in.`;
    return state.unreachable
      ? "The server could not be reached. The app stays locked."
      : "The server answered: the app is still locked.";
  }
  if (state.busy) return SERVER_BUSY;
  return state.unreachable
    ? "The server could not be reached. Try again later."
    : "The server was reached.";
}

/** `K7Q-4MX` → `Code K 7 Q 4 M X`, for screen readers (one character at a time). */
export function spelledCode(code: string): string {
  return `Code ${(code.match(/[A-Za-z0-9]/g) ?? []).join(" ")}`;
}

/** `https://webmail.example.com/` →`webmail.example.com` (the port stays when there is one). */
export function serverName(address: string): string {
  try {
    return new URL(address).host;
  } catch {
    return address;
  }
}

/** A date and time for "Last Check-In" and the countdown. */
export function when(unixSeconds: number | null, nowMs = Date.now()): string {
  return unixSeconds === null ? "Not yet" : formatWhen(unixSeconds, nowMs);
}

export function day(unixSeconds: number): string {
  return formatDay(unixSeconds);
}

/** "2 days and 4 hours", "3 hours", "less than an hour". */
export function timeLeft(seconds: number): string {
  const days = Math.floor(seconds / 86400);
  const hours = Math.floor((seconds % 86400) / 3600);
  const plural = (n: number, one: string, many: string) => `${String(n)} ${n === 1 ? one : many}`;
  if (days > 0)
    return hours > 0
      ? `${plural(days, "day", "days")} and ${plural(hours, "hour", "hours")}`
      : plural(days, "day", "days");
  if (hours > 0) return plural(hours, "hour", "hours");
  return "less than an hour";
}

/** The person the app is linked for, as "Name (email)". */
export function signedInAs(state: LinkState): string {
  if (!state.person) return "Not known yet";
  return state.person.name && state.person.name !== state.person.email
    ? `${state.person.name} (${state.person.email})`
    : state.person.email;
}
