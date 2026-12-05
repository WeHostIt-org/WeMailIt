/**
 * The one place the web client talks to the browser's WebAuthn API
 * (`navigator.credentials`, `PublicKeyCredential`). Every passkey screen goes through
 * here, so tests fake `navigator.credentials` and nothing else (src/test/fakeAuthenticator.ts).
 *
 * The server's JSON options are turned into the browser's binary form with strict
 * base64url, and the browser's answer back into JSON the same way. Nothing here logs,
 * stores or shows a credential id, a signature, a public key or a user handle.
 *
 * Only one browser request runs at a time: starting one aborts the one before (the
 * browser refuses a second `get()` while one is waiting, such as the autofill request
 * of the sign-in page when the person presses Sign In With A Passkey).
 */

import { decodeBase64url, encodeBase64url } from "./base64url.ts";
import type {
  AssertionJSON,
  CreationOptionsJSON,
  CredentialDescriptorJSON,
  RegistrationJSON,
  RequestOptionsJSON,
} from "./wire.ts";

/**
 * Why the browser gave no answer. `cancelled`: the person closed the browser's window, no
 * key was chosen, or it timed out (browsers report all three the same way, as
 * `NotAllowedError`); `alreadyAdded`: the key is already on the account
 * (`InvalidStateError` at create); `wrongAddress`: the page is not at the address the
 * passkeys belong to (`SecurityError`); `unsupported`: no passkey support, or no
 * algorithm in common; `aborted`: this page stopped the request; `failed`: anything else.
 */
export type WebAuthnProblem =
  "cancelled" | "alreadyAdded" | "wrongAddress" | "unsupported" | "aborted" | "failed";

export class WebAuthnError extends Error {
  readonly problem: WebAuthnProblem;
  constructor(problem: WebAuthnProblem) {
    super(`WebAuthn: ${problem}`);
    this.name = "WebAuthnError";
    this.problem = problem;
  }
}

interface ConditionalCapable {
  isConditionalMediationAvailable?: () => Promise<boolean>;
}

/** This browser can add and use passkeys (`PublicKeyCredential` and `navigator.credentials`). */
export function passkeysSupported(): boolean {
  if (typeof window === "undefined" || typeof navigator === "undefined") return false;
  const container = (navigator as { credentials?: CredentialsContainer }).credentials;
  return (
    typeof (window as { PublicKeyCredential?: unknown }).PublicKeyCredential === "function" &&
    typeof container?.get === "function" &&
    typeof container.create === "function"
  );
}

/** The browser offers passkeys in the email field's autofill list (conditional mediation). */
export async function autofillSupported(): Promise<boolean> {
  if (!passkeysSupported()) return false;
  const pkc = (window as { PublicKeyCredential?: ConditionalCapable }).PublicKeyCredential;
  if (typeof pkc?.isConditionalMediationAvailable !== "function") return false;
  try {
    return await pkc.isConditionalMediationAvailable();
  } catch {
    return false;
  }
}

let current: AbortController | null = null;

/** Stops the browser request this module started, if one is waiting (the page left). */
export function abortPasskeyRequest(): void {
  current?.abort();
  current = null;
}

function begin(): AbortController {
  current?.abort();
  const controller = new AbortController();
  current = controller;
  return controller;
}

function finish(controller: AbortController): void {
  if (current === controller) current = null;
}

function bytes(text: string): Uint8Array<ArrayBuffer> {
  const out = decodeBase64url(text);
  if (!out) throw new WebAuthnError("failed");
  return out;
}

function descriptor(d: CredentialDescriptorJSON): PublicKeyCredentialDescriptor {
  return {
    type: "public-key",
    id: bytes(d.id),
    ...(d.transports && d.transports.length > 0
      ? { transports: d.transports as AuthenticatorTransport[] }
      : {}),
  };
}

/** An ArrayBuffer, also one made in another realm (a frame, or a test's environment). */
function isArrayBuffer(value: unknown): value is ArrayBuffer {
  return (
    value instanceof ArrayBuffer || Object.prototype.toString.call(value) === "[object ArrayBuffer]"
  );
}

function encode(value: unknown): string {
  if (isArrayBuffer(value)) return encodeBase64url(new Uint8Array(value));
  if (ArrayBuffer.isView(value))
    return encodeBase64url(new Uint8Array(value.buffer, value.byteOffset, value.byteLength));
  throw new WebAuthnError("failed");
}

function problemOf(err: unknown, signal: AbortSignal): WebAuthnError {
  if (err instanceof WebAuthnError) return err;
  if (signal.aborted) return new WebAuthnError("aborted");
  const name = err instanceof Error || err instanceof DOMException ? err.name : "";
  switch (name) {
    case "NotAllowedError":
      return new WebAuthnError("cancelled");
    case "InvalidStateError":
      return new WebAuthnError("alreadyAdded");
    case "SecurityError":
      return new WebAuthnError("wrongAddress");
    case "NotSupportedError":
      return new WebAuthnError("unsupported");
    case "AbortError":
      return new WebAuthnError("aborted");
    default:
      return new WebAuthnError("failed");
  }
}

function attachment(credential: PublicKeyCredential): string | null {
  const value = (credential as { authenticatorAttachment?: unknown }).authenticatorAttachment;
  return typeof value === "string" ? value : null;
}

function extensionResults(credential: PublicKeyCredential): Record<string, unknown> {
  // Only `credProps.rk` is sent (the server keeps it as a display-only "discoverable").
  try {
    const results = credential.getClientExtensionResults() as {
      credProps?: { rk?: unknown };
    };
    const rk = results.credProps?.rk;
    return typeof rk === "boolean" ? { credProps: { rk } } : {};
  } catch {
    return {};
  }
}

function isPublicKeyCredential(value: Credential | null): value is PublicKeyCredential {
  return value !== null && value.type === "public-key" && "rawId" in value && "response" in value;
}

/**
 * Asks the browser for a passkey or security key. `conditional`: the sign-in page's
 * autofill request, answered when the person picks a passkey in the email field's list
 * (it waits until then and is aborted by any later request).
 */
export async function getPasskey(
  options: RequestOptionsJSON,
  mediation: "optional" | "conditional" = "optional",
): Promise<AssertionJSON> {
  if (!passkeysSupported()) throw new WebAuthnError("unsupported");
  const controller = begin();
  try {
    const publicKey: PublicKeyCredentialRequestOptions = {
      challenge: bytes(options.challenge),
      timeout: options.timeout,
      rpId: options.rpId,
      allowCredentials: options.allowCredentials.map(descriptor),
      userVerification: options.userVerification as UserVerificationRequirement,
    };
    const credential = await navigator.credentials.get({
      publicKey,
      mediation,
      signal: controller.signal,
    });
    if (!isPublicKeyCredential(credential)) throw new WebAuthnError("failed");
    const response = credential.response as AuthenticatorAssertionResponse;
    const rawId = encode(credential.rawId);
    const handle = response.userHandle;
    return {
      id: rawId,
      rawId,
      type: "public-key",
      response: {
        clientDataJSON: encode(response.clientDataJSON),
        authenticatorData: encode(response.authenticatorData),
        signature: encode(response.signature),
        ...(handle && handle.byteLength > 0 ? { userHandle: encode(handle) } : {}),
      },
      authenticatorAttachment: attachment(credential),
      clientExtensionResults: extensionResults(credential),
    };
  } catch (err: unknown) {
    throw problemOf(err, controller.signal);
  } finally {
    finish(controller);
  }
}

/**
 * WebAuthn `hints` (Level 3): which window the browser shows first. Add A Security Key
 * hints a key; Add A Passkey this device or a phone. They only hint: any key is accepted,
 * and browsers without hints ignore them.
 */
const HINTS: Record<"passkey" | "key", string[]> = {
  passkey: ["client-device", "hybrid"],
  key: ["security-key"],
};

/** Asks the browser to make a new passkey or security key for this account. */
export async function createPasskey(
  options: CreationOptionsJSON,
  kind: "passkey" | "key" = "passkey",
): Promise<RegistrationJSON> {
  if (!passkeysSupported()) throw new WebAuthnError("unsupported");
  const controller = begin();
  try {
    const publicKey: PublicKeyCredentialCreationOptions & { hints?: string[] } = {
      hints: HINTS[kind],
      rp: { id: options.rp.id, name: options.rp.name },
      user: {
        id: bytes(options.user.id),
        name: options.user.name,
        displayName: options.user.displayName,
      },
      challenge: bytes(options.challenge),
      pubKeyCredParams: options.pubKeyCredParams.map((p) => ({
        type: "public-key",
        alg: p.alg,
      })),
      timeout: options.timeout,
      excludeCredentials: options.excludeCredentials.map(descriptor),
      authenticatorSelection: {
        residentKey: options.authenticatorSelection.residentKey as ResidentKeyRequirement,
        requireResidentKey: options.authenticatorSelection.requireResidentKey,
        userVerification: options.authenticatorSelection
          .userVerification as UserVerificationRequirement,
      },
      attestation: options.attestation as AttestationConveyancePreference,
      extensions: { credProps: true },
    };
    const credential = await navigator.credentials.create({
      publicKey,
      signal: controller.signal,
    });
    if (!isPublicKeyCredential(credential)) throw new WebAuthnError("failed");
    const response = credential.response as AuthenticatorAttestationResponse;
    const rawId = encode(credential.rawId);
    let transports: string[] = [];
    try {
      transports =
        typeof response.getTransports === "function"
          ? response.getTransports().filter((t) => typeof t === "string")
          : [];
    } catch {
      transports = [];
    }
    return {
      id: rawId,
      rawId,
      type: "public-key",
      response: {
        clientDataJSON: encode(response.clientDataJSON),
        attestationObject: encode(response.attestationObject),
        transports,
      },
      authenticatorAttachment: attachment(credential),
      clientExtensionResults: extensionResults(credential),
    };
  } catch (err: unknown) {
    throw problemOf(err, controller.signal);
  } finally {
    finish(controller);
  }
}
