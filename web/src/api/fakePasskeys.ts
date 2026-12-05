/**
 * The fake server's passkeys and security keys (see fake.ts): the keys, the two
 * administrator switches, one-time challenges, and the checks of a browser's answer.
 *
 * A real authenticator signs with a private key and answers in CBOR; the fake authenticator
 * of the browser tests (src/test/fakeAuthenticator.ts) answers in the same JSON shape with
 * its parts encoded as base64url JSON, which this file reads. Every value is fictional test
 * data; nothing here leaves the test or the development page.
 */

import { decodeBase64url, encodeBase64url } from "../passkeys/base64url.ts";
import type {
  AssertionJSON,
  CreationOptionsJSON,
  CredentialDescriptorJSON,
  RegistrationJSON,
  RequestOptionsJSON,
} from "../passkeys/wire.ts";
import type { KeyUse, PasskeyView } from "./passkeyTypes.ts";
import type { SessionMethod } from "./types.ts";

/** The fake server's public address and the passkeys' relying party id. */
export const FAKE_RP_ID = "webmail.example.test";
export const FAKE_PASSKEY_ORIGIN = `https://${FAKE_RP_ID}`;

/** Most keys a person may have (as the server's `MAX_KEYS_PER_PERSON`). */
export const FAKE_MAX_KEYS = 10;
/** How long a challenge lasts, in seconds. */
const CHALLENGE_SECONDS = 300;

/** A value as base64url JSON (the fake authenticator's parts). */
export function fakePart(value: unknown): string {
  return encodeBase64url(new TextEncoder().encode(JSON.stringify(value)));
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** A base64url JSON part, read back; null when it is not one. */
export function readFakePart(text: unknown): Record<string, unknown> | null {
  if (typeof text !== "string") return null;
  const bytes = decodeBase64url(text);
  if (!bytes) return null;
  try {
    const value: unknown = JSON.parse(new TextDecoder().decode(bytes));
    return isObject(value) ? value : null;
  } catch {
    return null;
  }
}

/** What the fake authenticator "signs": the credential and the challenge it answered. */
export function fakeSignature(credentialId: string, challenge: string): string {
  return fakePart({ signedBy: credentialId, challenge });
}

export interface FakeKey {
  /** Public id (`KeyView.id`). */
  id: string;
  userId: string;
  /** The credential id (base64url): never shown. */
  credentialId: string;
  name: string;
  use: KeyUse;
  /** The browser's unsigned `credProps.rk` answer (display only). */
  discoverable: boolean | null;
  synced: boolean;
  createdAt: number;
  lastUsedAt: number | null;
  counter: number;
  /** The address it was made for. */
  rpId: string;
  /** Paused because its counter went back (it answered as if copied). */
  pausedAt: number | null;
  addedBy: SessionMethod;
  removedAt: number | null;
  removedBy: string | null;
  removedReason: string | null;
}

export type ChallengePurpose = "sign_in" | "second_step" | "set_up" | "register" | "confirm";

export interface KeyIntent {
  use: KeyUse;
  name: string;
  replaces: string | null;
  addedBy: SessionMethod;
}

interface Challenge {
  purpose: ChallengePurpose;
  /** Whose: a session or pending sign-in token, or `public` for signing in. */
  owner: string;
  expiresAt: number;
  intent: KeyIntent | null;
}

/** `taken`: the challenge the answer carried, used up now; else why not. */
export type Taken =
  | { kind: "taken"; challenge: string; intent: KeyIntent | null }
  | { kind: "expired" }
  | { kind: "malformed" };

export class FakePasskeys {
  /** The public URL is https (passkeys can work here). */
  available = true;
  rpId = FAKE_RP_ID;
  /** Sign In With A Passkey. */
  signIn = true;
  /** Security Keys As A Second Step. */
  secondStep = true;
  readonly keys: FakeKey[] = [];
  private readonly challenges = new Map<string, Challenge>();
  private readonly handles = new Map<string, string>();
  private seq = 1;

  constructor(private readonly now: () => number) {}

  /** The person's user handle (base64url), made on first use. */
  handleOf(userId: string): string {
    let handle = this.handles.get(userId);
    if (!handle) {
      handle = encodeBase64url(new TextEncoder().encode(`fake-handle:${userId}`));
      this.handles.set(userId, handle);
    }
    return handle;
  }

  /** Works now: not removed, not paused, made for this address. */
  usable(k: FakeKey): boolean {
    return k.removedAt === null && k.pausedAt === null && k.rpId === this.rpId;
  }

  /** The person's keys that are not removed, oldest first (with `removed`, all). */
  keysOf(userId: string, removed = false): FakeKey[] {
    return this.keys.filter((k) => k.userId === userId && (removed || k.removedAt === null));
  }

  usableOf(userId: string): FakeKey[] {
    return this.keysOf(userId).filter((k) => this.usable(k));
  }

  /** A key as stored, for tests and seeding. */
  add(key: Omit<FakeKey, "id"> & { id?: string }): FakeKey {
    const stored: FakeKey = { ...key, id: key.id ?? `pk-${String(this.seq++)}` };
    this.keys.push(stored);
    return stored;
  }

  markRemoved(k: FakeKey, by: string, reason: string): void {
    if (k.removedAt !== null) return;
    k.removedAt = this.now();
    k.removedBy = by;
    k.removedReason = reason;
  }

  issue(purpose: ChallengePurpose, owner: string, intent: KeyIntent | null = null): string {
    const challenge = encodeBase64url(
      new TextEncoder().encode(`fake-challenge-${String(this.seq++)}-${purpose}`),
    );
    this.challenges.set(challenge, {
      purpose,
      owner,
      expiresAt: this.now() + CHALLENGE_SECONDS,
      intent,
    });
    return challenge;
  }

  /** Forgets every challenge of `owner` (its session or pending sign-in ended). */
  forgetOwner(owner: string): void {
    for (const [c, v] of this.challenges) if (v.owner === owner) this.challenges.delete(c);
  }

  /**
   * Reads the answer's client data and uses up its challenge. `expired`: no such challenge
   * for this purpose and owner (used, timed out, or never issued): fetch a new one.
   */
  take(
    credential: unknown,
    purpose: ChallengePurpose,
    owner: string,
    type: "webauthn.get" | "webauthn.create",
  ): Taken {
    if (!isObject(credential) || !isObject(credential.response)) return { kind: "malformed" };
    const data = readFakePart(credential.response.clientDataJSON);
    if (!data || typeof data.challenge !== "string") return { kind: "malformed" };
    const found = this.challenges.get(data.challenge);
    if (!found || found.purpose !== purpose || found.owner !== owner) return { kind: "expired" };
    this.challenges.delete(data.challenge);
    if (found.expiresAt <= this.now()) return { kind: "expired" };
    if (data.type !== type || data.origin !== `https://${this.rpId}`) return { kind: "malformed" };
    return { kind: "taken", challenge: data.challenge, intent: found.intent };
  }

  /** The credential id an answer names, when `id` and `rawId` agree. */
  credentialIdOf(credential: unknown): string | null {
    if (!isObject(credential) || typeof credential.id !== "string") return null;
    if (credential.rawId !== undefined && credential.rawId !== credential.id) return null;
    return credential.id;
  }

  /**
   * Checks an assertion against a stored key: the address, the fingerprint/face/PIN check,
   * the signature over this challenge, and the counter (a counter that goes back pauses the
   * key). Updates the counter and Last Used when it passes.
   */
  checkAssertion(credential: AssertionJSON, key: FakeKey, challenge: string): boolean {
    const auth = readFakePart(credential.response.authenticatorData);
    if (!auth || auth.rpId !== this.rpId || auth.uv !== true) return false;
    if (credential.response.signature !== fakeSignature(key.credentialId, challenge)) return false;
    const counter = typeof auth.counter === "number" ? auth.counter : 0;
    if ((counter !== 0 || key.counter !== 0) && counter <= key.counter) {
      key.pausedAt = this.now();
      return false;
    }
    key.counter = counter;
    key.lastUsedAt = this.now();
    return true;
  }

  /** Reads a new key's answer; null when it cannot be checked (D22). */
  readRegistration(credential: RegistrationJSON): {
    credentialId: string;
    synced: boolean;
    counter: number;
    discoverable: boolean | null;
  } | null {
    const credentialId = this.credentialIdOf(credential);
    const att = readFakePart(credential.response.attestationObject);
    if (!credentialId || !att || att.rpId !== this.rpId || att.uv !== true) return null;
    if (att.bs === true && att.be !== true) return null;
    const rk: unknown = isObject(credential.clientExtensionResults)
      ? (credential.clientExtensionResults.credProps as { rk?: unknown } | undefined)?.rk
      : undefined;
    return {
      credentialId,
      synced: att.be === true,
      counter: typeof att.counter === "number" ? att.counter : 0,
      discoverable: typeof rk === "boolean" ? rk : null,
    };
  }

  /** Any key with this credential id, removed ones too. */
  byCredential(credentialId: string): FakeKey | undefined {
    return this.keys.find((k) => k.credentialId === credentialId);
  }

  descriptor(k: FakeKey): CredentialDescriptorJSON {
    return { type: "public-key", id: k.credentialId };
  }

  requestOptions(challenge: string, keys: FakeKey[]): RequestOptionsJSON {
    return {
      challenge,
      timeout: CHALLENGE_SECONDS * 1000,
      rpId: this.rpId,
      allowCredentials: keys.map((k) => this.descriptor(k)),
      userVerification: "required",
    };
  }

  creationOptions(
    challenge: string,
    user: { id: string; email: string; name: string },
    use: KeyUse,
  ): CreationOptionsJSON {
    const resident = use === "sign_in" ? "required" : "discouraged";
    return {
      rp: { id: this.rpId, name: "WeMailIt" },
      user: { id: this.handleOf(user.id), name: user.email, displayName: user.name },
      challenge,
      pubKeyCredParams: [-7, -8, -257].map((alg) => ({ type: "public-key", alg })),
      timeout: CHALLENGE_SECONDS * 1000,
      excludeCredentials: this.keysOf(user.id, true).map((k) => this.descriptor(k)),
      authenticatorSelection: {
        residentKey: resident,
        requireResidentKey: resident === "required",
        userVerification: "required",
      },
      attestation: "none",
      extensions: { credProps: true },
    };
  }

  /** `KeyView`; the removal fields only for administrators. */
  view(k: FakeKey, admin = false): PasskeyView {
    const view: PasskeyView = {
      id: k.id,
      name: k.name,
      label: k.use === "sign_in" && k.discoverable === true ? "passkey" : "security_key",
      use: k.use,
      synced: k.synced,
      createdAt: k.createdAt,
      lastUsedAt: k.lastUsedAt,
      state:
        k.removedAt !== null
          ? "removed"
          : k.pausedAt !== null
            ? "paused"
            : k.rpId !== this.rpId
              ? "old_address"
              : "usable",
    };
    if (admin && k.removedAt !== null) {
      view.removedAt = k.removedAt;
      if (k.removedBy !== null) view.removedBy = k.removedBy;
      if (k.removedReason !== null) view.removedReason = k.removedReason;
    }
    return view;
  }
}
