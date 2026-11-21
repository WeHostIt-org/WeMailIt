import { describe, expect, it } from "vitest";

import { base32Decode, base32Encode, hotp, sha1, totpAt, totpStep } from "./totp.ts";

const hex = (bytes: Uint8Array) =>
  Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
const ascii = (text: string) => new TextEncoder().encode(text);

describe("the fake server's one-time codes", () => {
  it("hashes like SHA-1", () => {
    expect(hex(sha1(ascii("abc")))).toBe("a9993e364706816aba3e25717850c26c9cd0d89d");
    expect(hex(sha1(ascii("")))).toBe("da39a3ee5e6b4b0d3255bfef95601890afd80709");
    expect(hex(sha1(ascii("a".repeat(1000))))).toBe("291e9a6c66994949b57ba5e650361e98fc36b1ba");
  });

  it("matches the RFC 6238 test vectors (SHA-1, last 6 digits)", () => {
    const key = ascii("12345678901234567890");
    const vectors: [number, string][] = [
      [59, "94287082"],
      [1111111109, "07081804"],
      [1111111111, "14050471"],
      [1234567890, "89005924"],
      [2000000000, "69279037"],
      [20000000000, "65353130"],
    ];
    for (const [time, code] of vectors) {
      expect(hotp(key, totpStep(time), 8)).toBe(code);
      expect(totpAt(base32Encode(key), totpStep(time))).toBe(code.slice(2));
    }
  });

  it("round-trips base32", () => {
    const key = ascii("12345678901234567890");
    expect(base32Encode(key)).toBe("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
    expect(Array.from(base32Decode("gezd gnbv gy3t qojq gezd gnbv gy3t qojq"))).toEqual(
      Array.from(key),
    );
  });
});
