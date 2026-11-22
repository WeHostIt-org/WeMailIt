/**
 * Texts of the Accounts screens (design/mockups/desktop-accounts.html), kept apart from
 * the components so they can be tested on their own.
 */

import type { Endpoint } from "../api/tauriAccounts.ts";
import { clock, daysBefore, longDate } from "../mail/format.ts";

/** "993 · TLS" */
export function portLabel(e: Endpoint): string {
  return `${String(e.port)} · ${e.security === "tls" ? "TLS" : "STARTTLS"}`;
}

/** Last Synced: "Today, 10:32", "Yesterday, 17:05", "18 November 2026", "Not Synced Yet". */
export function syncedLabel(at: number | null, now: Date): string {
  if (at === null) return "Not Synced Yet";
  const d = new Date(at * 1000);
  const days = daysBefore(d, now);
  if (days === 0) return `Today, ${clock(d)}`;
  if (days === 1) return `Yesterday, ${clock(d)}`;
  return longDate(d);
}

/** "today's sync at 10:32", "yesterday's sync at 17:05", "the sync on 18 November 2026". */
export function syncWhen(at: number, now: Date): string {
  const d = new Date(at * 1000);
  const days = daysBefore(d, now);
  if (days === 0) return `today's sync at ${clock(d)}`;
  if (days === 1) return `yesterday's sync at ${clock(d)}`;
  return `the sync on ${longDate(d)}`;
}

/** The line under Last Synced after a failed sync: "Today's sync was refused." */
export function failedSyncLine(at: number, now: Date, refused: boolean): string {
  const days = daysBefore(new Date(at * 1000), now);
  const which = days === 0 ? "Today's sync" : days === 1 ? "Yesterday's sync" : "The last sync";
  return `${which} ${refused ? "was refused" : "could not connect"}.`;
}

/** A problem with a mail server, shown where its settings are. */
export interface ServerProblemText {
  title: string;
  paragraphs: string[];
  icon: "alert" | "lock";
}

/**
 * The message for a connection problem `code` (the command's field code) with `server`.
 * `fallback` is the command's own message, for a code without a text here.
 */
export function serverProblem(code: string, server: Endpoint, fallback: string): ServerProblemText {
  const host = server.host;
  const port = String(server.port);
  switch (code) {
    case "name_not_found":
      return {
        title: `Could Not Find ${host}.`,
        paragraphs: [
          "No server with this name was found. Check the spelling of the server name, or ask your mail provider for it.",
        ],
        icon: "alert",
      };
    case "unreachable":
      return {
        title: `Could Not Reach ${host}.`,
        paragraphs: [
          `Nothing accepted mail connections on port ${port}. Check the port and security below, or ask your mail provider which settings to use.`,
        ],
        icon: "alert",
      };
    case "no_answer":
      return {
        title: `${host} Did Not Answer.`,
        paragraphs: [
          "Check that this computer is connected to the internet, then try again. A VPN or firewall can also block mail connections.",
        ],
        icon: "alert",
      };
    case "certificate":
      return {
        title: `WeMailIt Will Not Connect To ${host}.`,
        paragraphs: [
          "The server's certificate could not be verified, so WeMailIt cannot be sure this is your mail server. There is no way to skip this check.",
          "Check that the server name is exactly the one your mail provider gives, for example mail.example.com rather than example.com. If it is right, the certificate may have expired: tell whoever runs the server.",
        ],
        icon: "lock",
      };
    case "not_encrypted":
      return {
        title: `${host} Offers No Encrypted Connection.`,
        paragraphs: [
          `On port ${port} the server did not offer STARTTLS, so WeMailIt did not send your password. Choose 993 · TLS, or ask your mail provider for encrypted settings.`,
        ],
        icon: "alert",
      };
    default:
      return { title: `Could Not Reach ${host}.`, paragraphs: [fallback], icon: "alert" };
  }
}

/** The connection-problem codes the account commands put on `imap.host` / `smtp.host`. */
export const CONNECT_CODES: ReadonlySet<string> = new Set([
  "name_not_found",
  "unreachable",
  "no_answer",
  "certificate",
  "not_encrypted",
  "not_allowed",
  "not_mail_server",
]);
