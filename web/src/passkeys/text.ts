/**
 * The words of the passkey screens (design/mockups/passkeys.html), kept in one place so
 * the screens and their tests say the same thing. Nothing here names a credential id, a
 * public key or a user handle: keys are shown by the name their owner gave them.
 */

import type { PasskeyList, PasskeyView } from "../api/passkeyTypes.ts";
import { formatWait } from "../signin/signInText.ts";
import { formatDay, formatWhen } from "../twostep/text.ts";

/** The most characters a key's name may have (D24). */
export const KEY_NAME_MAX = 64;

/** The sign-in page's notices (view 1). */
export const SIGN_IN_TEXT = {
  cancelled: "Try again, or sign in with your password.",
  cancelledLead: "No passkey was used.",
  expired: "Press Sign In With A Passkey again.",
  expiredLead: "That took too long.",
  refused:
    "This passkey cannot sign you in to WeMailIt. Sign in another way, or ask your administrator.",
  waitingStatus: "Follow your browser’s window. To stop, cancel it there.",
  waitingAloud: "Waiting for your passkey. Follow your browser’s window.",
} as const;

/** "Passkeys work only at https://webmail.example.com." and what to do here. */
export function wrongAddressText(rpId: string, here: string): { lead: string; text: string } {
  return {
    lead: `Passkeys work only at https://${rpId}.`,
    text: `You opened WeMailIt at another address (${here}). Open it at that address to use your passkey, or sign in with your password here.`,
  };
}

/** The second step with a key (view 2). */
export const KEY_STEP_TEXT = {
  lead: "Use any passkey or security key you added to your account: your phone, this computer’s Windows Hello, or a USB key.",
  refused: "This key is not on your account. Try another, or use a code.",
  expired: "That took too long. Press Use Security Key again.",
  waitingStatus: "Follow your browser’s window.",
  noUsableLead: "None of your keys can be used right now.",
  noUsable:
    "Two-step verification is still on for your account. Your keys may have been made for WeMailIt’s old address, or your administrator turned security keys off.",
  noUsableHint:
    "After this, add a new key or an authenticator app on Account Security. No recovery codes left? Ask your administrator to reset your two-step verification.",
} as const;

/** "No key was used. Try again, or use a code." adapted to what else passes. */
export function keyCancelledText(codeOffered: boolean, appOffered: boolean): string {
  if (appOffered) return "Try again, or use a code.";
  if (codeOffered) return "Try again, or use a recovery code.";
  return "Try again.";
}

/** Adding a key at the wrong address: names the one where keys work (Settings and sign-in). */
export function addWrongAddress(rpId: string): string {
  return `Passkeys work only at https://${rpId}. Open WeMailIt at that address to add one. Nothing was added.`;
}

/** The Add dialog's messages (view 4). */
export const ADD_TEXT = {
  lead: "Your browser will open its own window to save a passkey: on this computer (Windows Hello), on your phone, in your password manager, or on a USB key. You will be asked for your fingerprint, face or PIN.",
  nameHelp: "So you can tell your keys apart, for example “Pixel 8” or “Blue USB Key”.",
  cancelled:
    "Nothing was added. Your browser’s window was closed or no key was chosen. Try again when you are ready.",
  expired: "That took too long, so nothing was added. Press Continue to try again.",
  already:
    "This passkey or key is already on your account, so nothing was added. Choose another one, or keep the one you have.",
  failed:
    "WeMailIt could not check this key, so nothing was added. It must ask for your fingerprint, face or PIN. Try another key or another way to save the passkey.",
  unavailable: "Passkeys cannot be added on this server right now, so nothing was added.",
  recovery: "The recovery sign-in cannot add passkeys. Sign in normally to add one.",
  waiting: "Waiting for your browser’s window…",
  limit: "You have 10 keys, the most allowed. Remove one to add another.",
} as const;

/** Why a key's name is not accepted, or null. */
export function keyNameError(name: string): string | null {
  const trimmed = name.trim();
  if (!trimmed) return "Give the key a name.";
  // Counted in code points, as the server counts them.
  if (Array.from(trimmed).length > KEY_NAME_MAX)
    return `Use at most ${String(KEY_NAME_MAX)} characters.`;
  return null;
}

/** "Too many attempts. Wait 30 seconds, then try again." */
export function tooManyText(seconds: number): string {
  return `Too many attempts. Wait ${formatWait(seconds)}, then try again.`;
}

/**
 * A first name for a new key from the browser ("Edge On Windows"); the person can change
 * it. Only the browser's own description of itself is read, never sent anywhere.
 */
export function guessKeyName(userAgent: string, kind: "passkey" | "key"): string {
  if (kind === "key") return "Security Key";
  const ua = userAgent;
  const browser = /Edg\//.test(ua)
    ? "Edge"
    : /Firefox\//.test(ua)
      ? "Firefox"
      : /Chrome\//.test(ua)
        ? "Chrome"
        : /Safari\//.test(ua)
          ? "Safari"
          : null;
  const system = /iPhone/.test(ua)
    ? "iPhone"
    : /iPad/.test(ua)
      ? "iPad"
      : /Android/.test(ua)
        ? "Android"
        : /Windows/.test(ua)
          ? "Windows"
          : /Mac OS X|Macintosh/.test(ua)
            ? "Mac"
            : /CrOS/.test(ua)
              ? "ChromeOS"
              : /Linux/.test(ua)
                ? "Linux"
                : null;
  if (browser && system) return `${browser} On ${system}`;
  return browser ?? system ?? "Passkey";
}

/** The kind tag of a key (D27): "Passkey" only for a sign-in key the browser said is one. */
export function kindTag(key: PasskeyView): "Passkey" | "Security Key" {
  return key.label === "passkey" && key.use === "sign_in" ? "Passkey" : "Security Key";
}

/** "Added 3 November 2026 · Last used today, 09:14 · On one device". */
export function keyMeta(key: PasskeyView): string {
  const used = key.lastUsedAt === null ? "Not used yet" : formatWhen(key.lastUsedAt);
  const where = key.synced ? "Synced to your other devices" : "On one device";
  return `Added ${formatDay(key.createdAt)} · Last used ${used} · ${where}`;
}

/** The same line in an administrator's view of someone else's key. */
export function adminKeyMeta(key: PasskeyView): string {
  const used = key.lastUsedAt === null ? "Not used yet" : formatWhen(key.lastUsedAt);
  return `Added ${formatDay(key.createdAt)} · Last used ${used} · ${key.synced ? "Synced" : "One device"}`;
}

/** The server needs an administrator's removal reason of 1 to 200 characters. */
export const NO_REASON = "No reason given";

/**
 * The fixed reasons the server stores when a key is removed some other way than an
 * administrator's Remove For A Person, in plain words. Never shown as the raw code.
 */
const REMOVAL_WORDS: ReadonlyMap<string, string> = new Map([
  ["removed", "They removed it"],
  ["replaced", "Replaced with a new key"],
  ["password_changed", "After a password change"],
  ["two_step_turned_off", "Two-step verification turned off"],
  ["two_step_reset", "Two-step verification reset"],
]);

/**
 * Why a key was removed, for the administrator's panel: plain words for the server's
 * fixed reasons, the administrator's own words in quotes, nothing for a blank reason.
 */
export function removalWhy(reason: string | undefined): string | null {
  if (reason === undefined || reason === NO_REASON) return null;
  return REMOVAL_WORDS.get(reason) ?? `“${reason}”`;
}

/** The use tag of a key: what it may do on this server now. */
export function useTag(key: PasskeyView, list: Pick<PasskeyList, "signInAllowed">): string {
  if (key.use === "second_step") return "Second Step Only";
  // While passkey sign-in is off, no key is called a way to sign in (recheck note).
  return list.signInAllowed ? "Signs In" : "Sign-In Off";
}

/** The line under a key's name: what it does for the person now. */
export function keyWhat(
  key: PasskeyView,
  list: Pick<PasskeyList, "signInAllowed" | "secondStepAllowed">,
): string {
  if (key.use === "second_step")
    return list.secondStepAllowed
      ? "Your second step after you sign in. It does not sign you in by itself."
      : "Security keys as a second step are turned off on this server, so it cannot be used now.";
  if (list.signInAllowed)
    return list.secondStepAllowed
      ? "Signs you in without a password, or is your second step after it."
      : "Signs you in without a password.";
  return list.secondStepAllowed
    ? "Passkey sign-in is turned off on this server, so it does not sign you in now. It still works as your second step."
    : "Passkey sign-in and security keys are turned off on this server, so it cannot be used now.";
}

/** "1 key", "3 keys". */
export function keysCount(n: number): string {
  return `${String(n)} ${n === 1 ? "key" : "keys"}`;
}
