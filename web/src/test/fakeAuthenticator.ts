/**
 * A fake authenticator for the browser tests: installs `navigator.credentials.get/create`
 * and `window.PublicKeyCredential` the way a browser with passkeys has them, and answers
 * in the shape src/api/fakePasskeys.ts checks (each part base64url JSON instead of CBOR and a
 * real signature). Nothing else in the app is faked: the screens go through
 * passkeys/webauthn.ts as in a real browser.
 *
 * Knobs: `next` decides the next request's outcome (the person cancels, the key is already
 * on the account, the page is at another address, the key does not check the person, or the
 * request waits until `release()`); `choose` picks which credential answers a `get()`.
 */

import { decodeBase64url, encodeBase64url } from "../passkeys/base64url.ts";
import { FAKE_RP_ID, fakeSignature } from "../api/fakePasskeys.ts";
import type { FakeServer } from "../api/fake.ts";
import type { KeyUse } from "../api/passkeyTypes.ts";

export interface FakeCredential {
  /** The credential id, base64url. */
  id: string;
  rpId: string;
  /** The user handle the server gave it (base64url). */
  userHandle: string;
  discoverable: boolean;
  synced: boolean;
  counter: number;
  /** Which device holds it: `create()` refuses an excluded key only on the same device. */
  device: string;
}

export type Outcome = "ok" | "cancel" | "alreadyAdded" | "wrongAddress" | "noCheck" | "wait";

export interface Call {
  kind: "get" | "create";
  mediation: string | undefined;
  /** How many credentials the page asked for (allow or exclude list). */
  listed: number;
  /** The WebAuthn `hints` a create call sent (which window to show first). */
  hints?: string[];
}

const encoder = new TextEncoder();

function bytes(value: unknown): ArrayBuffer {
  return encoder.encode(JSON.stringify(value)).buffer;
}

function toBase64url(source: BufferSource): string {
  const view =
    source instanceof ArrayBuffer
      ? new Uint8Array(source)
      : new Uint8Array(source.buffer, source.byteOffset, source.byteLength);
  return encodeBase64url(view);
}

function raw(id: string): ArrayBuffer {
  const out = decodeBase64url(id);
  if (!out) throw new Error("bad credential id");
  return out.buffer;
}

function domError(name: string): DOMException {
  return new DOMException(name, name);
}

export class FakeAuthenticator {
  readonly credentials: FakeCredential[] = [];
  readonly calls: Call[] = [];
  /** The outcomes of the next requests, in order (then `ok`). */
  readonly next: Outcome[] = [];
  /** The page's origin as the browser sees it (another host: `SecurityError`). */
  origin = `https://${FAKE_RP_ID}`;
  /** Which credential answers a `get()` (default: the first one allowed). */
  choose: ((allowed: FakeCredential[]) => FakeCredential | undefined) | null = null;
  /** Tests: the next `create()` makes a synced passkey (backup eligible). */
  synced = false;
  /** The device the next `create()` uses (another one: a second key can be added). */
  device = "this";
  /** Conditional (autofill) requests waiting for the person to pick a passkey. */
  private readonly waiting: {
    resolve: (c: Credential) => void;
    reject: (e: unknown) => void;
    run: () => Credential;
  }[] = [];
  private seq = 1;
  private restore: (() => void) | null = null;

  /** Installs it on `navigator` and `window`; returns a function that takes it away. */
  install(options: { autofill?: boolean } = {}): () => void {
    const nav = navigator as unknown as Record<string, unknown>;
    const win = window as unknown as Record<string, unknown>;
    const hadCredentials = Object.getOwnPropertyDescriptor(nav, "credentials");
    const hadPkc = Object.getOwnPropertyDescriptor(win, "PublicKeyCredential");
    const autofill = options.autofill ?? true;
    function PublicKeyCredential() {
      // Never constructed by the page.
    }
    PublicKeyCredential.isConditionalMediationAvailable = () => Promise.resolve(autofill);
    Object.defineProperty(win, "PublicKeyCredential", {
      configurable: true,
      writable: true,
      value: PublicKeyCredential,
    });
    Object.defineProperty(nav, "credentials", {
      configurable: true,
      value: {
        get: (o: CredentialRequestOptions) => this.get(o),
        create: (o: CredentialCreationOptions) => this.create(o),
      },
    });
    this.restore = () => {
      if (hadCredentials) Object.defineProperty(nav, "credentials", hadCredentials);
      else Reflect.deleteProperty(nav, "credentials");
      if (hadPkc) Object.defineProperty(win, "PublicKeyCredential", hadPkc);
      else Reflect.deleteProperty(win, "PublicKeyCredential");
    };
    return () => {
      this.uninstall();
    };
  }

  uninstall(): void {
    this.restore?.();
    this.restore = null;
  }

  /** Adds a credential the server already knows (see `seedKey`). */
  add(
    credential: Omit<FakeCredential, "rpId" | "counter" | "device" | "synced"> &
      Partial<FakeCredential>,
  ): FakeCredential {
    const c: FakeCredential = {
      rpId: FAKE_RP_ID,
      counter: 0,
      device: "elsewhere",
      synced: false,
      ...credential,
    };
    this.credentials.push(c);
    return c;
  }

  /** A fresh credential id. */
  newId(): string {
    return encodeBase64url(encoder.encode(`fake-credential-${String(this.seq++)}`));
  }

  /** How many requests wait in the email field's autofill list. */
  get autofillWaiting(): number {
    return this.waiting.length;
  }

  /** The person picks a passkey in the email field's autofill list. */
  pickFromAutofill(): void {
    const w = this.waiting.shift();
    if (!w) throw new Error("no autofill request is waiting");
    try {
      w.resolve(w.run());
    } catch (e: unknown) {
      w.reject(e);
    }
  }

  private held: (() => void)[] = [];

  /** A `wait` request goes on now (as the person finishing the browser's window). */
  release(): void {
    const all = this.held;
    this.held = [];
    for (const r of all) r();
  }

  private outcome(): Outcome {
    return this.next.shift() ?? "ok";
  }

  private checkSite(rpId: string | undefined): void {
    const host = new URL(this.origin).host;
    if (rpId !== undefined && rpId !== host) throw domError("SecurityError");
  }

  private async hold(signal: AbortSignal | null | undefined): Promise<void> {
    await new Promise<void>((resolve, reject) => {
      if (signal?.aborted) {
        reject(domError("AbortError"));
        return;
      }
      this.held.push(resolve);
      signal?.addEventListener("abort", () => {
        reject(domError("AbortError"));
      });
    });
  }

  private async get(options: CredentialRequestOptions): Promise<Credential> {
    const publicKey = options.publicKey;
    if (!publicKey) throw domError("NotSupportedError");
    const allow = (publicKey.allowCredentials ?? []).map((d) => toBase64url(d.id));
    this.calls.push({ kind: "get", mediation: options.mediation, listed: allow.length });
    const challenge = toBase64url(publicKey.challenge);
    const rpId = publicKey.rpId ?? FAKE_RP_ID;
    const run = (outcome: Outcome): Credential => {
      if (outcome === "cancel") throw domError("NotAllowedError");
      if (outcome === "wrongAddress") throw domError("SecurityError");
      this.checkSite(publicKey.rpId);
      const allowed = this.credentials.filter(
        (c) => c.rpId === rpId && (allow.length === 0 ? c.discoverable : allow.includes(c.id)),
      );
      const picked = this.choose ? this.choose(allowed) : allowed[0];
      if (!picked) throw domError("NotAllowedError");
      picked.counter += 1;
      return this.assertion(picked, challenge, outcome !== "noCheck");
    };
    if (options.mediation === "conditional") {
      return new Promise<Credential>((resolve, reject) => {
        const entry = { resolve, reject, run: () => run("ok") };
        this.waiting.push(entry);
        options.signal?.addEventListener("abort", () => {
          const i = this.waiting.indexOf(entry);
          if (i >= 0) this.waiting.splice(i, 1);
          reject(domError("AbortError"));
        });
      });
    }
    const outcome = this.outcome();
    if (outcome === "wait") {
      await this.hold(options.signal);
      return run("ok");
    }
    return run(outcome);
  }

  private async create(options: CredentialCreationOptions): Promise<Credential> {
    const publicKey = options.publicKey;
    if (!publicKey) throw domError("NotSupportedError");
    const exclude = (publicKey.excludeCredentials ?? []).map((d) => toBase64url(d.id));
    const hints = (publicKey as { hints?: string[] }).hints;
    this.calls.push({
      kind: "create",
      mediation: undefined,
      listed: exclude.length,
      ...(hints ? { hints } : {}),
    });
    let outcome = this.outcome();
    if (outcome === "wait") {
      await this.hold(options.signal);
      outcome = "ok";
    }
    if (outcome === "cancel") throw domError("NotAllowedError");
    if (outcome === "wrongAddress") throw domError("SecurityError");
    this.checkSite(publicKey.rp.id);
    if (
      outcome === "alreadyAdded" ||
      this.credentials.some((c) => c.device === this.device && exclude.includes(c.id))
    )
      throw domError("InvalidStateError");
    const discoverable = publicKey.authenticatorSelection?.residentKey !== "discouraged";
    const credential = this.add({
      id: this.newId(),
      rpId: publicKey.rp.id ?? FAKE_RP_ID,
      userHandle: toBase64url(publicKey.user.id),
      discoverable,
      synced: this.synced,
      device: this.device,
    });
    const challenge = toBase64url(publicKey.challenge);
    const check = outcome !== "noCheck";
    const response = {
      clientDataJSON: bytes({
        type: "webauthn.create",
        challenge,
        origin: this.origin,
        crossOrigin: false,
      }),
      attestationObject: bytes({
        fmt: "none",
        rpId: credential.rpId,
        uv: check,
        up: true,
        be: credential.synced,
        bs: credential.synced,
        counter: 0,
      }),
      getTransports: () => ["internal", "hybrid"],
    };
    return {
      id: credential.id,
      rawId: raw(credential.id),
      type: "public-key",
      response,
      authenticatorAttachment: "platform",
      getClientExtensionResults: () => ({ credProps: { rk: discoverable } }),
    } as unknown as Credential;
  }

  private assertion(c: FakeCredential, challenge: string, check: boolean): Credential {
    const response = {
      clientDataJSON: bytes({
        type: "webauthn.get",
        challenge,
        origin: this.origin,
        crossOrigin: false,
      }),
      authenticatorData: bytes({
        rpId: c.rpId,
        uv: check,
        up: true,
        be: c.synced,
        bs: c.synced,
        counter: c.counter,
      }),
      signature: decodeBase64url(fakeSignature(c.id, challenge))?.buffer ?? new ArrayBuffer(0),
      userHandle: raw(c.userHandle),
    };
    return {
      id: c.id,
      rawId: raw(c.id),
      type: "public-key",
      response,
      authenticatorAttachment: "platform",
      getClientExtensionResults: () => ({}),
    } as unknown as Credential;
  }
}

/**
 * Gives `email` a key on the fake server and the same credential in the fake authenticator,
 * as if it had been added earlier.
 */
export function seedKey(
  server: FakeServer,
  authenticator: FakeAuthenticator,
  email: string,
  key: {
    name: string;
    use?: KeyUse;
    discoverable?: boolean;
    synced?: boolean;
    rpId?: string;
    paused?: boolean;
    leaveTwoStep?: boolean;
  },
): FakeCredential {
  const id = authenticator.newId();
  const { key: stored, userHandle } = server.seedPasskey(email, { ...key, credentialId: id });
  return authenticator.add({
    id,
    rpId: stored.rpId,
    userHandle,
    discoverable: stored.discoverable === true,
    synced: stored.synced,
  });
}
