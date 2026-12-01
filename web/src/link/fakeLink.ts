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
): LinkState {
  return { ...LINKED, state: "locked", lock: { reason, administratorContact } };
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
  let waiter: ((outcome: Outcome) => void) | null = null;
  /** A command's answer instead of the usual one (a value or a `Refusal`). */
  const answers: Partial<Record<string, (args: Record<string, unknown>) => unknown>> = {};
  /** The state after a successful browser step. */
  let afterLink: LinkState = LINKED;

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
        return pending;
      }
      case "link_wait":
        return new Promise((resolve) => {
          waiter = (outcome) => {
            state = outcome === "linked" ? afterLink : { ...state, pending: null };
            resolve({ outcome, state });
          };
        });
      case "link_open_browser":
        return {};
      case "link_cancel":
        waiter?.("cancelled");
        waiter = null;
        state = { ...state, pending: null };
        return state;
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
    /** Ends the browser step. */
    finish(outcome: Outcome) {
      const w = waiter;
      waiter = null;
      w?.(outcome);
    },
    calls: (command: string) => invoke.mock.calls.filter(([c]) => c === command),
  };
}
