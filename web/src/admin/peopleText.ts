/**
 * Words for Administration · People and Devices (design/mockups/people-and-devices.html).
 */

import type {
  DeviceStatus,
  MailboxState,
  MailcowFailure,
  MailcowState,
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
};

export const MAILBOX_TAG: Record<MailboxState, TagText> = {
  linked: { text: "Linked", tone: "on" },
  not_linked: { text: "Not Linked", tone: "" },
  no_such_mailbox: { text: "No Such Mailbox", tone: "warn" },
  sign_in_blocked: { text: "Sign-In Blocked In Mailcow", tone: "bad" },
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

/** Why Mailcow did not do it, after "Not Blocked In Mailcow:". */
export function mailcowFailureText(f: MailcowFailure | null): string {
  switch (f) {
    case "not_answering":
      return "Mailcow did not answer.";
    case "refused":
      return "Mailcow refused the change.";
    case "no_such_mailbox":
      return "Mailcow has no mailbox with this address.";
    case "read_only":
      return "Mailcow is set up read-only.";
    case "not_set_up":
      return "Mailcow is not set up.";
    case null:
      return "Mailcow did not say why.";
  }
}

/** The audit action as a short line for a person's Recent Activity. */
export function activityText(action: string, actor: string): string {
  const by = actor === "system" ? "" : ` by ${actor}`;
  const known: Record<string, string> = {
    "person.blocked": `Blocked${by}`,
    "person.unblocked": `Unblocked${by}`,
    "person.mailcow_blocked": `Sign-in blocked in Mailcow${by}`,
    "person.mailcow_block_failed": `Mailcow block failed${by}`,
    "person.mailcow_allowed": `Sign-in allowed in Mailcow again${by}`,
    "person.mailcow_allow_failed": `Mailcow allow failed${by}`,
    "person.mailcow_block_unknown": `Mailcow block not confirmed${by}`,
    "person.mailcow_allow_unknown": `Mailcow allow not confirmed${by}`,
    "device.link_cancelled_wrong_codes": "Desktop app link cancelled after wrong codes",
    "person.added_from_mailbox": `Added from a Mailcow mailbox${by}`,
    "device.linked": "Linked a desktop app",
    "device.signed_in_again": "Signed in again in a desktop app",
    "device.link_approved": "Approved linking a desktop app",
    "device.link_cancelled": "Cancelled linking a desktop app",
    "device.locked": `Desktop app locked${by}`,
    "device.unlocked": `Desktop app unlocked${by}`,
    "device.unlinked": `Desktop app unlink asked${by}`,
    "device.unlink_delivered": "Desktop app unlinked at its check-in",
    "device.checked_in_after_lock": "Locked desktop app checked in",
    "auth.login": "Signed in",
    "auth.logout": "Signed out",
  };
  return known[action] ?? action;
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
