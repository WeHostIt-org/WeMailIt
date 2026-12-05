/**
 * Strict base64url (RFC 4648 section 5, no padding), as WebAuthn's JSON forms use it.
 * Anything else is refused: padding, `+` or `/`, white space, or a length no encoder makes.
 * Used by the WebAuthn module (passkeys/webauthn.ts) and the fake server's checks.
 */

const ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const VALUES = new Map<string, number>(Array.from(ALPHABET, (c, i) => [c, i]));

/** Bytes to base64url without padding. */
export function encodeBase64url(bytes: Uint8Array): string {
  let out = "";
  let i = 0;
  for (; i + 2 < bytes.length; i += 3) {
    const n = ((bytes[i] ?? 0) << 16) | ((bytes[i + 1] ?? 0) << 8) | (bytes[i + 2] ?? 0);
    out +=
      (ALPHABET[(n >> 18) & 63] ?? "") +
      (ALPHABET[(n >> 12) & 63] ?? "") +
      (ALPHABET[(n >> 6) & 63] ?? "") +
      (ALPHABET[n & 63] ?? "");
  }
  const left = bytes.length - i;
  if (left === 1) {
    const n = (bytes[i] ?? 0) << 16;
    out += (ALPHABET[(n >> 18) & 63] ?? "") + (ALPHABET[(n >> 12) & 63] ?? "");
  } else if (left === 2) {
    const n = ((bytes[i] ?? 0) << 16) | ((bytes[i + 1] ?? 0) << 8);
    out +=
      (ALPHABET[(n >> 18) & 63] ?? "") +
      (ALPHABET[(n >> 12) & 63] ?? "") +
      (ALPHABET[(n >> 6) & 63] ?? "");
  }
  return out;
}

/**
 * base64url without padding to bytes; null for anything that is not exactly that (a
 * wrong character, padding, a length of 1 more than a multiple of 4, or unused bits set
 * in the last character, which a second encoder would never write).
 */
export function decodeBase64url(text: string): Uint8Array<ArrayBuffer> | null {
  if (text.length % 4 === 1) return null;
  const values: number[] = [];
  for (const c of text) {
    const v = VALUES.get(c);
    if (v === undefined) return null;
    values.push(v);
  }
  const out = new Uint8Array(Math.floor((values.length * 6) / 8));
  let o = 0;
  let i = 0;
  for (; i + 3 < values.length; i += 4) {
    const n =
      ((values[i] ?? 0) << 18) |
      ((values[i + 1] ?? 0) << 12) |
      ((values[i + 2] ?? 0) << 6) |
      (values[i + 3] ?? 0);
    out[o++] = (n >> 16) & 255;
    out[o++] = (n >> 8) & 255;
    out[o++] = n & 255;
  }
  const left = values.length - i;
  if (left === 2) {
    const n = ((values[i] ?? 0) << 18) | ((values[i + 1] ?? 0) << 12);
    if ((n & 0xffff) !== 0) return null;
    out[o] = (n >> 16) & 255;
  } else if (left === 3) {
    const n = ((values[i] ?? 0) << 18) | ((values[i + 1] ?? 0) << 12) | ((values[i + 2] ?? 0) << 6);
    if ((n & 0xff) !== 0) return null;
    out[o] = (n >> 16) & 255;
    out[o + 1] = (n >> 8) & 255;
  }
  return out;
}
