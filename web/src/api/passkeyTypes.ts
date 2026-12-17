/**
 * Passkeys and security keys (design/mockups/passkeys.html): the wire shapes of
 * `/auth/passkey/*`, `/auth/two-step/security-key/*`, `/auth/two-step/setup/security-key/*`,
 * `/account/passkeys*`, `/account/confirm/passkey/*`, `/admin/passkeys` and
 * `/admin/people/{id}/passkeys*`, and the client the screens use.
 *
 * No credential id, public key or user handle is ever part of these shapes: a key is
 * shown by the name its owner gave it, its dates and its flags only.
 */

import type {
  AssertionJSON,
  CreationOptionsJSON,
  RegistrationJSON,
  RequestOptionsJSON,
} from "../passkeys/wire.ts";
import type { PendingSignIn, SessionUser } from "./types.ts";

/** Wire: `KeyUseView`. What the server allows a key to do (D10 to D12). */
export type KeyUse = "sign_in" | "second_step";

/** Wire: `KeyLabel` (D27): `passkey` only for a sign-in key the browser said is discoverable. */
export type KeyLabel = "passkey" | "security_key";

/** Wire: `KeyState`. `removed` appears in administrator views only. */
export type KeyState = "usable" | "paused" | "old_address" | "removed";

/** Wire: `KeyView`. Times are Unix seconds. */
export interface PasskeyView {
  id: string;
  name: string;
  label: KeyLabel;
  use: KeyUse;
  /** Synced to the person's other devices (backup eligible). */
  synced: boolean;
  createdAt: number;
  lastUsedAt: number | null;
  state: KeyState;
  removedAt?: number;
  removedBy?: string;
  removedReason?: string;
}

/** Wire: `AddBlocked`: why this session cannot add a key now. */
export type AddBlocked =
  "unavailable" | "recovery_session" | "limit" | "no_second_step_yet" | "second_step_never_asked";

/** Wire: `PasskeysResponse` (`GET /account/passkeys`). */
export interface PasskeyList {
  keys: PasskeyView[];
  maxKeys: number;
  addUse: KeyUse;
  addBlocked: AddBlocked | null;
  /** While false, no key is a way to sign in (it is kept and works as a second step). */
  signInAllowed: boolean;
  secondStepAllowed: boolean;
  /** Two-step verification is on (the stored fact, D9). */
  twoStepOn: boolean;
  recoveryCodesLeft: number;
}

/** Wire: `PasskeyAdminResponse`. */
export interface PasskeyAdmin {
  available: boolean;
  rpId: string | null;
  signIn: boolean;
  secondStep: boolean;
  peopleWithKeys: number;
  keys: number;
  keysOnlyPeople: number;
  keysOnlyWithoutCodes: number;
  oldAddressKeys: number;
}

/**
 * Wire: `PasskeySettingsInput`. Send only the switch that changes: one left out keeps the
 * stored value, so an old copy of the other switch never turns it back.
 */
export interface PasskeySettingsInput {
  signIn?: boolean;
  secondStep?: boolean;
  acknowledgeKeysOnly?: boolean;
}

type Throttled = { kind: "throttled"; retryAfterSeconds: number };

/** The browser's options from a `…/begin` route. */
export type SignInBegin =
  | { kind: "ok"; options: RequestOptionsJSON }
  /** `409 passkeys_unavailable`: not https, Local Accounts off, or passkey sign-in off. */
  | { kind: "unavailable" }
  | Throttled;

export type PasskeySignInResult =
  | { kind: "ok"; user: SessionUser }
  /** Two-step verification was just turned on: save recovery codes first (stage `codes`). */
  | { kind: "twoStep"; pending: PendingSignIn }
  /** The uniform `401 invalid_credentials`, whatever the reason (D18). */
  | { kind: "refused" }
  /** `409 challenge_expired`: fetch a new challenge; counts for nothing (D17). */
  | { kind: "challengeExpired" }
  | { kind: "unavailable" }
  | Throttled;

type Stage = { kind: "wrongStep" } | { kind: "expired" };

export type KeyStepBegin =
  { kind: "ok"; options: RequestOptionsJSON } | { kind: "unavailable" } | Stage | Throttled;

export type KeyStepResult =
  /** `user` is null when recovery codes must be saved first (stage `codes`). */
  | { kind: "ok"; user: SessionUser | null }
  /** `422 key_refused`: "This key is not on your account." Counted with wrong codes. */
  | { kind: "refused" }
  | { kind: "challengeExpired" }
  | { kind: "unavailable" }
  | Stage
  | Throttled;

export type SetUpKeyBegin =
  | { kind: "ok"; options: CreationOptionsJSON }
  | { kind: "invalid"; message: string }
  | { kind: "unavailable" }
  | Stage
  | Throttled;

export type SetUpKeyResult =
  | { kind: "ok" }
  | { kind: "refused" }
  | { kind: "challengeExpired" }
  | { kind: "unavailable" }
  | Stage
  | Throttled;

export type RegisterBegin =
  | { kind: "ok"; options: CreationOptionsJSON }
  /** `403 confirm_required`: each key needs its own fresh proof (D29). */
  | { kind: "confirmRequired" }
  | { kind: "unavailable" }
  /** `409 conflict`: ten keys already. */
  | { kind: "limit"; message: string }
  /** `403 forbidden`: the recovery sign-in adds no key. */
  | { kind: "recoverySession" }
  | { kind: "notFound" }
  | { kind: "invalid"; message: string }
  | Throttled;

export type RegisterResult =
  | { kind: "ok"; key: PasskeyView; recoveryCodes: string[] | null }
  /** `422 key_refused`: could not be checked, already known, or ten keys already (D22). */
  | { kind: "refused" }
  | { kind: "challengeExpired" }
  | { kind: "unavailable" };

export type RenameResult =
  { kind: "ok" } | { kind: "notFound" } | { kind: "invalid"; message: string } | Throttled;

export type RemoveResult =
  | { kind: "ok"; recoveryCodesLeft: number; sessionsEnded: number }
  | { kind: "confirmRequired" }
  | { kind: "notFound" }
  /** `409 conflict`: the last second step, and no recovery codes are left (D15). */
  | { kind: "lastSecondStep" }
  | Throttled;

export type ReviewResult =
  | { kind: "ok"; kept: number; removed: number }
  | { kind: "confirmRequired" }
  | { kind: "notFound" }
  | { kind: "lastSecondStep" };

export type KeyConfirmBegin =
  { kind: "ok"; options: RequestOptionsJSON } | { kind: "unavailable" } | Throttled;

export type KeyConfirmResult =
  | { kind: "ok"; confirmedUntil: number }
  | { kind: "refused" }
  | { kind: "challengeExpired" }
  | { kind: "unavailable" }
  | Throttled;

export type SavePasskeySettingsResult =
  | { kind: "ok"; admin: PasskeyAdmin }
  | { kind: "confirmRequired" }
  /** `422 acknowledgeKeysOnly`: some people have keys as their only second step. */
  | { kind: "needsAcknowledge" };

export type AdminRemoveResult =
  | { kind: "ok" }
  | { kind: "confirmRequired" }
  | { kind: "notFound" }
  | { kind: "invalid"; message: string };

/**
 * The passkey routes. The browser's own window is opened by passkeys/webauthn.ts, never
 * here: these only carry the server's options and the browser's answers.
 */
export interface PasskeysClient {
  /** POST /auth/passkey/begin: the sign-in page's button and autofill. */
  signInBegin(): Promise<SignInBegin>;
  signInFinish(credential: AssertionJSON): Promise<PasskeySignInResult>;
  /** POST /auth/two-step/security-key/begin (pending sign-in, stage `code`). */
  secondStepBegin(): Promise<KeyStepBegin>;
  secondStepFinish(credential: AssertionJSON, trustBrowser: boolean): Promise<KeyStepResult>;
  /** POST /auth/two-step/setup/security-key/begin (stage `set_up`, D30). */
  setUpBegin(name: string): Promise<SetUpKeyBegin>;
  setUpFinish(credential: RegistrationJSON): Promise<SetUpKeyResult>;
  /** GET /account/passkeys. */
  list(): Promise<PasskeyList>;
  registerBegin(name: string, replaces?: string): Promise<RegisterBegin>;
  registerFinish(credential: RegistrationJSON): Promise<RegisterResult>;
  rename(id: string, name: string): Promise<RenameResult>;
  remove(id: string): Promise<RemoveResult>;
  /** After Change Password (D28): only in the session it opened, once. */
  passwordReview(remove: string[] | "all"): Promise<ReviewResult>;
  /** Confirm It Is You with a key (D14). */
  confirmBegin(): Promise<KeyConfirmBegin>;
  confirmFinish(credential: AssertionJSON): Promise<KeyConfirmResult>;
  /** GET /admin/passkeys. */
  adminSettings(): Promise<PasskeyAdmin>;
  saveAdminSettings(input: PasskeySettingsInput): Promise<SavePasskeySettingsResult>;
  /** GET /admin/people/{id}/passkeys: removed keys too. Null: no such person. */
  personKeys(userId: string): Promise<PasskeyView[] | null>;
  removeForPerson(userId: string, keyId: string, reason: string): Promise<AdminRemoveResult>;
}
