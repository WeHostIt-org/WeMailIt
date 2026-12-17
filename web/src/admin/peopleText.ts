/**
 * Words for Administration · People and Devices (design/mockups/people-and-devices.html).
 */

import type {
  ActivityAction,
  DeviceStatus,
  MailboxState,
  MailcowFailure,
  MailcowState,
  PersonActivity,
  SignInMethod,
} from "../api/peopleTypes.ts";

/** Tag text and tone. */
export interface TagText {
  text: string;
  tone: "" | "on" | "warn" | "bad" | "accent";
}

export const MAILCOW_TAG: Record<MailcowState, TagText> = {
  not_set_up: { text: "Not Set Up", tone: "" },
  read_only: { text: "Read-Only", tone: "warn" },
  changes_allowed: { text: "Changes Allowed", tone: "on" },
  not_answering: { text: "Not Answering", tone: "bad" },
  key_refused: { text: "Key Refused", tone: "bad" },
};

export const MAILBOX_TAG: Record<MailboxState, TagText> = {
  linked: { text: "Linked", tone: "on" },
  not_linked: { text: "Not Linked", tone: "" },
  no_such_mailbox: { text: "No Such Mailbox", tone: "warn" },
  sign_in_blocked: { text: "Sign-In Blocked In Mailcow", tone: "bad" },
  turned_off: { text: "Turned Off In Mailcow", tone: "warn" },
  block_failed: { text: "Mailcow Block Failed", tone: "warn" },
  allow_failed: { text: "Mailcow Allow Failed", tone: "warn" },
  unknown: { text: "Unknown", tone: "" },
};

export const METHOD_TEXT: Record<SignInMethod, string> = {
  wemailit_password: "WeMailIt Password",
  mail_account: "Mail Account",
  single_sign_on: "Single Sign-On",
};

/** The device's status tag. `days` is how long it has not been seen. */
export function deviceTag(status: DeviceStatus, days: number | null): TagText {
  switch (status) {
    case "active":
      return { text: "Active", tone: "on" };
    case "not_seen":
      return days === null
        ? { text: "Not Seen Yet", tone: "warn" }
        : { text: `Not Seen For ${String(days)} ${days === 1 ? "Day" : "Days"}`, tone: "warn" };
    case "lock_pending":
      return { text: "Lock At Next Check-In", tone: "warn" };
    case "locked":
      return { text: "Locked", tone: "bad" };
    case "person_blocked":
      return { text: "Locked · Person Blocked", tone: "bad" };
    case "sign_in_required":
      return { text: "Sign-In Needed In The App", tone: "warn" };
    case "unlink_pending":
      return { text: "Unlink At Next Check-In", tone: "warn" };
  }
}

/** Whole days since `at` (Unix seconds), or null when never. */
export function daysSince(at: number | null, nowMs: number): number | null {
  if (at === null) return null;
  return Math.max(0, Math.floor((nowMs / 1000 - at) / 86_400));
}

/**
 * The same mailbox: addresses compared as the server compares a WeMailIt address with a
 * Mailcow mailbox (`same_mailbox`: trimmed, and without regard to case in the local part
 * as well as the domain, as Mailcow treats them).
 */
export function sameMailbox(a: string, b: string): boolean {
  return a.trim().toLowerCase() === b.trim().toLowerCase();
}

/** Why Mailcow did not do it, after "Not Blocked In Mailcow:". */
export function mailcowFailureText(f: MailcowFailure | null): string {
  switch (f) {
    case "not_answering":
      return "Mailcow did not answer.";
    case "unreachable":
      return "Mailcow could not be reached; nothing was changed.";
    case "turned_off":
      return "The mailbox is turned off in Mailcow; nothing was changed.";
    case "refused":
      return "Mailcow refused the change.";
    case "key_refused":
      return "Mailcow refused the API key WeMailIt has; nothing was changed. Test or replace the key on Administration · Mailcow.";
    case "no_such_mailbox":
      return "Mailcow has no mailbox with this address.";
    case "read_only":
      return "Mailcow is set up read-only.";
    case "not_set_up":
      return "Mailcow is not set up.";
    case "busy":
      return "Another Mailcow change for this person was still running; nothing was changed. Try again in a moment.";
    case "confirm_required":
      return "Confirm It Is You is needed before WeMailIt changes Mailcow; nothing was changed.";
    case null:
      return "Mailcow did not say why.";
  }
}

/**
 * Each Recent Activity action, worded from the panel person's side: `byThem` when they
 * did it (`target`: whom they did it to, if someone else), `toThem` when it was done to
 * them (`by`: " by <address>", or "" for the system).
 */
const ACTIVITY: Record<
  ActivityAction,
  { byThem: (target: string) => string; toThem: (by: string) => string }
> = {
  "person.added": {
    byThem: (t) => `Added ${t} from a Mailcow mailbox`,
    toThem: (by) => `Added from a Mailcow mailbox${by}`,
  },
  "person.blocked": { byThem: (t) => `Blocked ${t}`, toThem: (by) => `Blocked${by}` },
  "person.unblocked": { byThem: (t) => `Unblocked ${t}`, toThem: (by) => `Unblocked${by}` },
  "person.mailcow_blocked": {
    byThem: (t) => `Blocked sign-in in Mailcow for ${t}`,
    toThem: (by) => `Sign-in blocked in Mailcow${by}`,
  },
  "person.mailcow_block_failed": {
    byThem: (t) => `Blocking sign-in in Mailcow for ${t} did not work`,
    toThem: (by) => `Blocking sign-in in Mailcow did not work${by ? ` (asked${by})` : ""}`,
  },
  "person.mailcow_block_unknown": {
    byThem: (t) => `Asked Mailcow to block sign-in for ${t}; not known whether it did`,
    toThem: (by) => `Mailcow block not confirmed${by ? ` (asked${by})` : ""}`,
  },
  "person.mailcow_allowed": {
    byThem: (t) => `Allowed sign-in in Mailcow again for ${t}`,
    toThem: (by) => `Sign-in allowed in Mailcow again${by}`,
  },
  "person.mailcow_allow_failed": {
    byThem: (t) => `Allowing sign-in in Mailcow for ${t} did not work`,
    toThem: (by) => `Allowing sign-in in Mailcow did not work${by ? ` (asked${by})` : ""}`,
  },
  "person.mailcow_allow_unknown": {
    byThem: (t) => `Asked Mailcow to allow sign-in for ${t}; not known whether it did`,
    toThem: (by) => `Mailcow allow not confirmed${by ? ` (asked${by})` : ""}`,
  },
  "person.mailcow_block_asked": {
    byThem: (t) => `Asked Mailcow to block sign-in for ${t}`,
    toThem: (by) => `Block in Mailcow asked${by}`,
  },
  "person.mailcow_allow_asked": {
    byThem: (t) => `Asked Mailcow to allow sign-in again for ${t}`,
    toThem: (by) => `Allow in Mailcow asked${by}`,
  },
  "device.linked": {
    byThem: () => "Linked a desktop app",
    toThem: () => "A desktop app was linked",
  },
  "device.signed_in_again": {
    byThem: () => "Signed in again in a desktop app",
    toThem: () => "Signed in again in a desktop app",
  },
  "device.link_approved": {
    byThem: () => "Approved linking a desktop app",
    toThem: (by) => `Linking a desktop app approved${by}`,
  },
  "device.link_cancelled": {
    byThem: () => "Cancelled linking a desktop app",
    toThem: (by) => `Linking a desktop app cancelled${by}`,
  },
  "device.link_wrong_code": {
    byThem: () => "Typed a wrong code while linking a desktop app",
    toThem: () => "A wrong code was typed while linking a desktop app",
  },
  "device.link_cancelled_wrong_codes": {
    byThem: () => "Linking a desktop app was cancelled after 5 wrong codes",
    toThem: () => "Linking a desktop app was cancelled after 5 wrong codes",
  },
  "device.locked": {
    byThem: (t) => `Locked a desktop app of ${t}`,
    toThem: (by) => `Desktop app locked${by}`,
  },
  "device.unlocked": {
    byThem: (t) => `Unlocked a desktop app of ${t}`,
    toThem: (by) => `Desktop app unlocked${by}`,
  },
  "device.unlinked": {
    byThem: (t) => `Asked a desktop app of ${t} to unlink`,
    toThem: (by) => `Desktop app asked to unlink${by}`,
  },
  "device.unlink_delivered": {
    byThem: () => "A desktop app unlinked at its check-in",
    toThem: () => "A desktop app unlinked at its check-in",
  },
  "device.checked_in_after_lock": {
    byThem: () => "A locked desktop app checked in",
    toThem: () => "A locked desktop app checked in",
  },
  "auth.signed_in": { byThem: () => "Signed in", toThem: () => "Signed in" },
  "two_step.turned_on": {
    byThem: () => "Turned on two-step verification",
    toThem: () => "Two-step verification turned on",
  },
  "two_step.turned_off": {
    byThem: () => "Turned off two-step verification",
    toThem: () => "Two-step verification turned off",
  },
  "two_step.reset": {
    byThem: (t) => `Reset two-step verification for ${t}`,
    toThem: (by) => `Two-step verification reset${by}`,
  },
  "account.password_link_made": {
    byThem: (t) => `Made a password link for ${t}`,
    toThem: (by) => `Password link made${by}`,
  },
  "account.password_link_withdrawn": {
    byThem: (t) => `Withdrew the password link of ${t}`,
    toThem: (by) => `Password link withdrawn${by}`,
  },
  "account.password_set_by_link": {
    byThem: () => "Set a new WeMailIt password with a link",
    toThem: () => "New WeMailIt password set with a link",
  },
};

/** Actions whose "by them" wording names the other person. */
const TARGETED = new Set<ActivityAction>([
  "person.added",
  "person.blocked",
  "person.unblocked",
  "person.mailcow_blocked",
  "person.mailcow_block_failed",
  "person.mailcow_block_unknown",
  "person.mailcow_allowed",
  "person.mailcow_allow_failed",
  "person.mailcow_allow_unknown",
  "person.mailcow_block_asked",
  "person.mailcow_allow_asked",
  "device.locked",
  "device.unlocked",
  "device.unlinked",
  "two_step.reset",
  "account.password_link_made",
  "account.password_link_withdrawn",
]);

/** A Recent Activity entry as a short line, from the panel person's side. */
export function activityText(a: PersonActivity): string {
  const words = ACTIVITY[a.action] as (typeof ACTIVITY)[ActivityAction] | undefined;
  // A server newer than this page: say so plainly rather than show nothing.
  if (!words) return `Other activity (${a.action})`;
  if (a.role === "by_them") {
    // Done to themselves (no one else named): the "to them" wording without a "by".
    if (a.target === null && TARGETED.has(a.action)) return words.toThem("");
    return words.byThem(a.target ?? "");
  }
  return words.toThem(a.actor === "system" ? "" : ` by ${a.actor}`);
}

/** "Sam Ortiz" → "Sam". */
export function firstName(name: string): string {
  return name.split(" ")[0] ?? name;
}

/** The address a desktop app opens; the request id is in `?request=`. */
export const LINK_DEVICE_PATH = "/link-device";

/** The request id in the address, when this is the link page. */
export function linkRequestInAddress(path: string, search: string): string | null {
  if (path !== LINK_DEVICE_PATH) return null;
  const id = new URLSearchParams(search).get("request");
  return id && /^[A-Za-z0-9_-]{1,64}$/.test(id) ? id : null;
}

/** The honest limit (decision 16), on the Devices page and in the dialogs. */
export const LIMIT =
  "Someone with full control of a computer can remove the app and its data and install it again as standalone. To stop access to the mailbox itself, block sign-in in Mailcow (Block Person).";
