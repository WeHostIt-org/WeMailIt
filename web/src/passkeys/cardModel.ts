/**
 * What the Passkeys And Security Keys card on Sign-In Methods says and offers
 * (design/mockups/passkeys.html, view 3; D10 to D12, D24, D27, D30), from the server's
 * list and the session. Kept apart from the card so every state can be tested in words.
 *
 * Recheck notes 2 and 3: the recovery session is told apart first (the server may answer
 * `unavailable` for it), and `unavailable` is told apart from "not on this server" with
 * `secondStepAllowed`, `signInAllowed` and `twoStepOn`.
 */

import type { PasskeyList } from "../api/passkeyTypes.ts";
import type { SessionMethod } from "../api/types.ts";
import { ADD_TEXT } from "./text.ts";

export type CardVariant =
  /** Keys added here sign in (a WeMailIt-password session). */
  | "full"
  /** A WeMailIt-password person in a single sign-on or mailbox session: second step only. */
  | "otherSession"
  /** A Mail Account person: security keys for the second step only (D11). */
  | "mailbox"
  /** A single sign-on person: security keys for the second step only (D12). */
  | "sso"
  /** The recovery sign-in: read-only. */
  | "recovery";

export interface CardModel {
  variant: CardVariant;
  title: "Passkeys And Security Keys" | "Security Keys";
  /** "Second Step Only" beside the title. */
  secondStepOnly: boolean;
  /** "Not Available On This Server" beside the title (no https, or both switches off). */
  notOnServer: boolean;
  desc: string;
  /** The add buttons: what they say, and whether each may be pressed. */
  addPasskey: { label: string; enabled: boolean } | null;
  addKey: { label: string; enabled: boolean } | null;
  /** Why adding is not possible now (the buttons point to it), or null. */
  why: string | null;
  /** A note at the foot of the card (single sign-on people: the provider's passkeys). */
  footNote: string | null;
  /** Rename and Remove are offered. */
  editable: boolean;
}

export interface CardInput {
  list: PasskeyList;
  method: SessionMethod;
  recoverySession: boolean;
  hasPassword: boolean;
  /** The name of the person's single sign-on provider, when they have one linked. */
  ssoName: string | null;
  /** This browser can add and use passkeys. */
  browserCan: boolean;
}

const UNAVAILABLE_TEXT =
  "Passkeys need WeMailIt to be reached at a secure https address, and your administrator has not set one up (or has turned passkeys off).";

const NO_BROWSER_TEXT =
  "This browser cannot add or use passkeys. Your keys still work in other browsers. Use a current Edge, Chrome, Firefox or Safari to add one.";

/**
 * Passkeys are not on this server at all. The server answers `unavailable` for three
 * reasons (passkeys.rs, the list): no https address, both switches off, or a key that would
 * be useless here (keys off as a second step, and the key would be a second-step key or
 * two-step verification is off). Only the last is about this person.
 */
export function notOnThisServer(
  list: Pick<
    PasskeyList,
    "addBlocked" | "addUse" | "signInAllowed" | "secondStepAllowed" | "twoStepOn"
  >,
): boolean {
  const useless = !list.secondStepAllowed && (list.addUse === "second_step" || !list.twoStepOn);
  return (
    list.addBlocked === "unavailable" &&
    ((!list.signInAllowed && !list.secondStepAllowed) || !useless)
  );
}

export function cardModel(input: CardInput): CardModel {
  const { list, method, recoverySession, hasPassword, ssoName, browserCan } = input;
  const provider = ssoName ?? "single sign-on";
  const notOnServer = notOnThisServer(list);

  if (recoverySession)
    return {
      variant: "recovery",
      title: "Passkeys And Security Keys",
      secondStepOnly: false,
      notOnServer: false,
      desc: "You are signed in with the recovery sign-in, which cannot change passkeys. Sign in normally to add or remove them.",
      addPasskey: null,
      addKey: null,
      why: null,
      footNote: null,
      editable: false,
    };

  let variant: Exclude<CardVariant, "recovery">;
  if (list.addUse === "sign_in") variant = "full";
  else if (hasPassword && method !== "local_accounts") variant = "otherSession";
  else if (method === "mailbox_login") variant = "mailbox";
  else variant = "sso";

  // Why a key cannot be added now, in plain words.
  let why: string | null = null;
  switch (list.addBlocked) {
    case "unavailable":
      if (notOnServer) why = null;
      else if (!list.secondStepAllowed && list.addUse === "second_step")
        why =
          "Your administrator has turned off security keys as a second step, so a key cannot be added from this sign-in.";
      else if (!list.secondStepAllowed && !list.twoStepOn)
        why =
          "Your administrator has turned off security keys as a second step. A first key would also turn on two-step verification, which a key cannot pass while that is off. Set up an authenticator app on Account Security first, or ask your administrator.";
      else why = "Keys cannot be added on this server right now.";
      break;
    case "limit":
      why = ADD_TEXT.limit;
      break;
    case "no_second_step_yet":
      why =
        "Add your first key when WeMailIt asks for a second step at sign-in. After that you can add more here.";
      break;
    case "second_step_never_asked":
      why =
        "This server does not ask for a second step after single sign-on, so there is nowhere to add a key yet.";
      break;
    case "recovery_session":
      why = "The recovery sign-in cannot add passkeys. Sign in normally to add one.";
      break;
    case null:
      break;
  }
  if (!why && !notOnServer && !browserCan) why = NO_BROWSER_TEXT;
  const canAdd = list.addBlocked === null && browserCan;

  const fullDesc = notOnServer
    ? UNAVAILABLE_TEXT
    : list.signInAllowed && list.secondStepAllowed
      ? "Sign in with your phone, this computer or a USB key instead of your password. Each one also works as your second step."
      : list.signInAllowed
        ? "Sign in with your phone, this computer or a USB key instead of your password."
        : list.secondStepAllowed
          ? "Passkey sign-in is turned off on this server. Your keys are kept and work as your second step."
          : UNAVAILABLE_TEXT;

  switch (variant) {
    case "full":
      return {
        variant,
        title: "Passkeys And Security Keys",
        secondStepOnly: false,
        notOnServer,
        desc: fullDesc,
        addPasskey: notOnServer ? null : { label: "Add A Passkey", enabled: canAdd },
        addKey: notOnServer ? null : { label: "Add A Security Key", enabled: canAdd },
        why,
        footNote: null,
        editable: true,
      };
    case "otherSession": {
      const how = method === "mailbox_login" ? "your mailbox password" : provider;
      return {
        variant,
        title: "Passkeys And Security Keys",
        secondStepOnly: false,
        notOnServer,
        desc: notOnServer
          ? UNAVAILABLE_TEXT
          : `You are signed in with ${how} this time. From here you can add keys for your second step only.`,
        addPasskey: notOnServer ? null : { label: "Add A Passkey", enabled: false },
        addKey: notOnServer ? null : { label: "Add A Second-Step Key", enabled: canAdd },
        why:
          why ??
          `To add a passkey that signs you in, sign in with your WeMailIt password or one of your passkeys. A key added from ${how} must not outlast your access there.`,
        footNote: null,
        editable: true,
      };
    }
    case "mailbox":
      return {
        variant,
        title: "Security Keys",
        secondStepOnly: true,
        notOnServer,
        desc: notOnServer
          ? UNAVAILABLE_TEXT
          : "You sign in with your mailbox password. A security key or a passkey can be your second step after it; it never signs you in by itself, so changing your mailbox password always closes every way in.",
        addPasskey: null,
        addKey: notOnServer ? null : { label: "Add A Security Key", enabled: canAdd },
        why,
        footNote: null,
        editable: true,
      };
    case "sso":
      return {
        variant: "sso",
        title: "Security Keys",
        secondStepOnly: true,
        notOnServer,
        desc: notOnServer
          ? UNAVAILABLE_TEXT
          : `You sign in with ${provider}, so your organisation decides who can sign in there. WeMailIt adds no passkey sign-in for you. When WeMailIt asks for a second step after ${provider}, a security key or passkey can be that step.`,
        addPasskey: null,
        addKey: notOnServer ? null : { label: "Add A Security Key", enabled: canAdd },
        why,
        footNote: ssoName
          ? `Want to sign in without a password? Ask whether ${ssoName} offers passkeys: then they work for WeMailIt too, through Sign In With ${ssoName}.`
          : null,
        editable: true,
      };
  }
}
