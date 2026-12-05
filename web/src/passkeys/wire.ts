/**
 * The WebAuthn JSON the server sends and takes (`RequestOptions`, `CreationOptions`,
 * `AssertionCredential`, `RegistrationCredential` in api/openapi.json). Binary values are
 * base64url without padding. None of these is ever shown on a screen or logged: a
 * credential id, a public key or a user handle identifies a person's key.
 */

export interface CredentialDescriptorJSON {
  type: string;
  id: string;
  transports?: string[];
}

/** `navigator.credentials.get()` options (signing in, the second step, Confirm It Is You). */
export interface RequestOptionsJSON {
  challenge: string;
  timeout: number;
  rpId: string;
  allowCredentials: CredentialDescriptorJSON[];
  userVerification: string;
}

/** `navigator.credentials.create()` options (adding a key). */
export interface CreationOptionsJSON {
  rp: { id: string; name: string };
  user: { id: string; name: string; displayName: string };
  challenge: string;
  pubKeyCredParams: { type: string; alg: number }[];
  timeout: number;
  excludeCredentials: CredentialDescriptorJSON[];
  authenticatorSelection: {
    residentKey: string;
    requireResidentKey: boolean;
    userVerification: string;
  };
  attestation: string;
  extensions: Record<string, unknown>;
}

/** A key's answer to `get()`, as the server takes it. */
export interface AssertionJSON {
  id: string;
  rawId: string;
  type: string;
  response: {
    clientDataJSON: string;
    authenticatorData: string;
    signature: string;
    userHandle?: string;
  };
  authenticatorAttachment: string | null;
  clientExtensionResults: Record<string, unknown>;
}

/** A new key's answer to `create()`, as the server takes it. */
export interface RegistrationJSON {
  id: string;
  rawId: string;
  type: string;
  response: {
    clientDataJSON: string;
    attestationObject: string;
    transports: string[];
  };
  authenticatorAttachment: string | null;
  clientExtensionResults: Record<string, unknown>;
}
