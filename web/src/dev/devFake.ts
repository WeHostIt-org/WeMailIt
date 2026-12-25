/**
 * Development only: App props that run the UI against the in-memory fake server.
 * Imported by main.tsx behind `import.meta.env.DEV`, so never part of a production build.
 */

import type { AppProps } from "../App.tsx";
import {
  FAKE_ADMIN,
  FAKE_MAILBOX,
  FAKE_USER,
  FakeServer,
  type FakeActionTrouble,
  type FakeOptions,
  type FakeStart,
} from "../api/fake.ts";
import { memoryFirstRunStore } from "../start/firstRun.ts";

const STARTS: Record<string, FakeStart> = {
  setup: "setupRequired",
  "signed-out": "signedOut",
  "signed-in": "signedIn",
  unreachable: "unreachable",
};

/**
 * Two-step verification states (`?fake=two-step-…`). The fake runs on the real clock, so a
 * real authenticator app works with the key shown on the set-up screen.
 */
const TWO_STEP: Record<string, Pick<FakeOptions, "start" | "twoStep">> = {
  // Sign in as the administrator: the set-up is required at sign-in.
  "two-step-setup": { start: "signedOut", twoStep: { policy: "administrators_only" } },
  // Everyone must set it up; Mailbox Login is asked as well.
  "two-step-everyone": { start: "signedOut", twoStep: { policy: "everyone" } },
  // Signed in with two-step verification off: Account Security offers Turn On.
  "two-step-optional": { start: "signedIn", twoStep: { policy: "optional" } },
  // Signed in with it on and only 2 recovery codes left (Few Left, Make New Codes).
  "two-step-few-codes": {
    start: "signedIn",
    twoStep: { policy: "optional", enabledFor: [FAKE_ADMIN.email], recoveryCodesLeft: 2 },
  },
  // Signed in with it required and on: Turn Off is disabled; Administration has people.
  "two-step-admin": {
    start: "signedIn",
    twoStep: { policy: "administrators_only", enabledFor: [FAKE_ADMIN.email] },
  },
};

/**
 * Administration · Single Sign-On states (`?fake=sso-…`), signed in as the administrator.
 * Open Administration from the account menu, then Single Sign-On.
 */
const SINGLE_SIGN_ON: Record<string, NonNullable<FakeOptions["singleSignOn"]>> = {
  // The issuer changed two days ago: re-linked, Re-Link Allowed and Not Linked people.
  "sso-admin": { people: "mixed" },
  // The same with "Allow Administrators" on: Casey Ford can be allowed too.
  "sso-admin-allow-admins": { people: "mixed", allowAdministrators: true },
  // The issuer changed just now: nobody is linked; the notice and the bulk action show.
  "sso-after": { people: "after" },
  // Everyone is linked: no notice; Remove Link on every row.
  "sso-linked": { people: "everyone" },
  // Only people an administrator added: Add Person, and two added people not signed in yet.
  "sso-added": { people: "mixed", newPeople: "administrator_added_only", invitations: 2 },
};

/**
 * Search states (`?fake=search-…`), signed in. Searching itself works in every state: the
 * fake searches its mailbox like the server (sign in with Mailbox Login and Sync first).
 */
const SEARCH: Record<string, { failing: boolean }> = {
  // Every search answers 429 mail_busy: the error state of the results.
  "search-busy": { failing: true },
};

/**
 * Mail action states (`?fake=actions-…`), signed in. Archive, Delete, Flag and marking read
 * work in every state against the fake's mailbox (sign in with Mailbox Login and Sync
 * first); these make the next 50 actions fail, to see the error and the rollback.
 */
const ACTIONS: Record<string, FakeActionTrouble> = {
  // 422 mail_action_refused: the folder is read-only on the mail server.
  "actions-refused": "refused",
  // Every message but the first changes: the honest partial result.
  "actions-partial": "partial",
  // The first message's outcome is not known (a move cut off part-way).
  "actions-cut": "cut",
};

/** Administration · Mailcow, connected (`?fake=mailcow…`), signed in as the administrator. */
const MAILCOW: Record<string, NonNullable<FakeOptions["mailcow"]>> = {
  mailcow: "readWrite",
  "mailcow-view-only": "changesOff",
};

export function devFakeProps(env: ImportMetaEnv): AppProps {
  // `?fake=signed-out` in the address picks another start state without a restart.
  const mode =
    new URLSearchParams(window.location.search).get("fake") ?? env.VITE_WEMAILIT_FAKE_API ?? "";
  const latency = Number(env.VITE_WEMAILIT_FAKE_LATENCY ?? "600");
  const twoStep = TWO_STEP[mode];
  const singleSignOn = SINGLE_SIGN_ON[mode];
  const search = SEARCH[mode];
  const actions = ACTIONS[mode];
  const mailcow = MAILCOW[mode];
  const options: FakeOptions = {
    start:
      singleSignOn || search || actions || mailcow
        ? "signedIn"
        : mode === "mailbox"
          ? "signedOut"
          : (twoStep?.start ?? STARTS[mode] ?? "setupRequired"),
    latencyMs: Number.isFinite(latency) ? latency : 600,
    clock: () => Date.now() / 1000,
    ...(twoStep?.twoStep ? { twoStep: twoStep.twoStep } : {}),
    ...(singleSignOn ? { singleSignOn } : {}),
    ...(mailcow ? { mailcow } : {}),
  };
  const clients = new FakeServer(options);
  // The address books show the round-three lists too.
  clients.contacts.withLists = true;
  // Round five: a few possible duplicates to find and merge.
  clients.contacts.withDuplicates = true;
  // Calendar round three: the inbox carries the example invitations.
  clients.calendar.withInvitations = true;
  if (search?.failing) clients.failingSearch = true;
  // Shared mailboxes: one the administrator opened already, one still to add.
  if (mailcow) {
    clients.sharedMailboxes.share("info@example.test", [FAKE_ADMIN.email, FAKE_USER.email]);
    clients.sharedMailboxes.share("support@example.test", [FAKE_ADMIN.email]);
    clients.sharedMailboxes.link(FAKE_ADMIN.email, "info@example.test");
  }
  // Signed in with Mailbox Login: mail, contacts and calendars with something in them.
  if (mode === "mailbox")
    void clients.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  if (actions) clients.nextActions.push(...Array.from({ length: 50 }, () => actions));
  console.info(`WeMailIt: development mode with the in-memory fake server (${mode}).`);
  // The desktop app with its sample mail, past First Time Setup: every pane is filled.
  if (mode === "sample")
    return { clients, runtime: "desktop", firstRun: memoryFirstRunStore(true) };
  return mode === "desktop"
    ? { clients, runtime: "desktop", firstRun: memoryFirstRunStore(false) }
    : { clients, runtime: "web" };
}
