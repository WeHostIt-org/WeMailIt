/**
 * A fake WeMailIt server link for tests: the desktop link commands over a fake `invoke`
 * (`TauriLinkClient`, so the parsing is the real one), with a state the test sets and a
 * browser step the test ends. The shapes follow `apps/desktop/src-tauri/src/commands/
 * link.rs`; `desktopLinkWire.json` holds the examples both sides test against.
 */

import { vi } from "vitest";

import type { Invoke } from "../api/tauri.ts";
import { TauriLinkClient, type LinkState, type PendingLink } from "../api/tauriLink.ts";

export const SERVER = "https://webmail.example.com";

export const STANDALONE: LinkState = {
  state: "standalone",
  server: null,
  person: null,
  linkedAt: null,
  lastCheckIn: null,
  unreachable: false,
  busy: false,
  offline: null,
  lock: null,
  unlinked: null,
  pending: null,
};

export const LINKED: LinkState = {
  ...STANDALONE,
  state: "linked",
  server: SERVER,
  person: { name: "Dana Reyes", email: "dana@example.com" },
  linkedAt: 1_795_000_000,
  lastCheckIn: 1_795_100_000,
};

export function locked(
  reason: NonNullable<LinkState["lock"]>["reason"],
  administratorContact: string | null = "it@example.com",
  linkLost = false,
): LinkState {
  return { ...LINKED, state: "locked", lock: { reason, administratorContact, linkLost } };
}

export const PENDING: PendingLink = {
  kind: "link",
  server: SERVER,
  code: "K7Q-4MX",
  browserAddress: "https://webmail.example.com/link-device?request=abc",
  expiresAt: 1_795_000_600,
};

type Outcome = "linked" | "denied" | "expired" | "cancelled";

/** Rejects like Tauri: with the command's error value. */
export class Refusal {
  constructor(readonly error: unknown) {}
}

export function fakeLink(initial: LinkState = STANDALONE) {
  let state = initial;
  // As the app does: every waiter of the request gets the same result, and a result that
  // came while nobody waited is kept for the next `link_wait`.
  let waiters: ((answer: { outcome: Outcome; state: LinkState }) => void)[] = [];
  let kept: { outcome: Outcome; state: LinkState } | null = null;
  const end = (outcome: Outcome) => {
    state = outcome === "linked" ? afterLink : { ...state, pending: null };
    const answer = { outcome, state };
    const told = waiters;
    waiters = [];
    if (told.length === 0) kept = answer;
    for (const w of told) w(answer);
  };
  /** A command's answer instead of the usual one (a value or a `Refusal`). */
  const answers: Partial<Record<string, (args: Record<string, unknown>) => unknown>> = {};
  /** The state after a successful browser step. */
  let afterLink: LinkState = LINKED;
  /** Whether the system hands an account page to a browser. */
  let browserOpens = true;

  const invoke = vi.fn<Invoke>(async (command, args) => {
    const custom = answers[command];
    if (custom) {
      const value: unknown = await custom(args);
      // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
      if (value instanceof Refusal) return Promise.reject(value.error);
      return value;
    }
    switch (command) {
      case "link_state":
      case "link_check_now":
        return state;
      case "link_check_address":
        return { serverAddress: SERVER };
      case "link_start":
      case "link_sign_in_again": {
        const pending: PendingLink = {
          ...PENDING,
          kind: command === "link_start" ? "link" : "sign_in",
        };
        state = { ...state, pending };
        kept = null;
        return pending;
      }
      case "link_wait": {
        if (kept) {
          const answer = kept;
          kept = null;
          return answer;
        }
        if (!state.pending)
          // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
          return Promise.reject({
            status: 409,
            code: "conflict",
            message: "Nothing is waiting for the browser.",
          });
        return new Promise((resolve) => {
          waiters.push(resolve);
        });
      }
      case "link_open_browser":
        return {};
      case "link_cancel":
        if (state.pending) end("cancelled");
        kept = null;
        return state;
      case "link_open_account_page": {
        // As the app: only while linked, the two pages, the saved server and a fixed path.
        if (state.state !== "linked" || !state.server)
          // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
          return Promise.reject({ status: 409, code: "conflict", message: "Not linked." });
        const path =
          args.page === "mailAccounts"
            ? "/settings/mail-accounts"
            : args.page === "signInMethods"
              ? "/settings/sign-in-methods"
              : null;
        if (!path)
          // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
          return Promise.reject({
            status: 400,
            code: "invalid_body",
            message: "The request could not be read.",
          });
        return { page: args.page, address: `${state.server}${path}`, opened: browserOpens };
      }
      default:
        // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
        return Promise.reject({ status: 404, code: "not_found", message: "Not found." });
    }
  });

  return {
    invoke,
    client: new TauriLinkClient(invoke),
    answers,
    set(next: LinkState) {
      state = next;
    },
    afterLink(next: LinkState) {
      afterLink = next;
    },
    /** Whether Open In Your Browser finds a browser. */
    browserOpens(opens: boolean) {
      browserOpens = opens;
    },
    /** Ends the browser step (kept for the next wait when nobody waits). */
    finish(outcome: Outcome) {
      end(outcome);
    },
    /** How many `link_wait` calls wait now. */
    waiting: () => waiters.length,
    calls: (command: string) => invoke.mock.calls.filter(([c]) => c === command),
  };
}
