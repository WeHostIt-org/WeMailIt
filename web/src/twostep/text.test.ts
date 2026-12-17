import { describe, expect, it } from "vitest";

import type { PendingSignIn } from "../api/types.ts";
import {
  codeDigits,
  codeFormError,
  firstFactorLine,
  formatAgo,
  formatWhen,
  keyGroups,
  lockedMessage,
  normaliseRecoveryCode,
  recoveryCodesFile,
  sessionMethodLabel,
} from "./text.ts";

const pending = (over: Partial<PendingSignIn>): PendingSignIn => ({
  stage: "code",
  user: { name: "A", email: "a@example.test" },
  method: "local_accounts",
  kind: "standard",
  trustBrowserOffered: true,
  requiredFor: null,
  codesReason: null,
  securityKeyOffered: false,
  codeOffered: true,
  appOffered: true,
  expiresAt: 0,
  ...over,
});

describe("two-step text helpers", () => {
  it("keeps 6 digits of a typed or pasted code", () => {
    expect(codeDigits("123 456")).toBe("123456");
    expect(codeDigits("12-34-56-78")).toBe("123456");
    expect(codeDigits("abc")).toBe("");
    expect(codeFormError("")).toMatch(/Enter the 6-digit code/);
    expect(codeFormError("12345")).toBe("The code has 6 digits.");
    expect(codeFormError("123456")).toBeNull();
  });

  it("accepts recovery codes in any case, with dashes and spaces", () => {
    expect(normaliseRecoveryCode("abcde-fghjk")).toBe("ABCDE-FGHJK");
    expect(normaliseRecoveryCode(" abcde fghjk ")).toBe("ABCDE-FGHJK");
    expect(normaliseRecoveryCode("ABCDEFGHJK")).toBe("ABCDE-FGHJK");
    expect(normaliseRecoveryCode("a-b c")).toBe("ABC");
    expect(normaliseRecoveryCode("   ")).toBe("");
  });

  it("groups the setup key by four", () => {
    expect(keyGroups("ABCDEFGHIJKLMNOPQRSTUVWXYZ234567")).toEqual([
      "ABCD",
      "EFGH",
      "IJKL",
      "MNOP",
      "QRST",
      "UVWX",
      "YZ23",
      "4567",
    ]);
  });

  it("says how the first step was done", () => {
    expect(firstFactorLine(pending({}))).toBe("WeMailIt Account · Password Accepted");
    expect(firstFactorLine(pending({ method: "mailbox_login" }))).toBe(
      "Mail Account · Mailbox Password Accepted",
    );
    expect(firstFactorLine(pending({ method: "single_sign_on" }))).toBe(
      "Signed In With Single Sign-On",
    );
    expect(firstFactorLine(pending({ method: "recovery", kind: "recovery" }))).toBe(
      "Recovery Sign-In · Password Accepted",
    );
    expect(sessionMethodLabel("local_accounts", "code")).toBe("WeMailIt password + code");
    expect(sessionMethodLabel("mailbox_login", "recovery_code")).toBe(
      "Mailbox password + recovery code",
    );
    expect(sessionMethodLabel("local_accounts", "none")).toBe("WeMailIt password");
  });

  it("formats waits and times", () => {
    expect(lockedMessage(30)).toBe("Too many wrong codes. Wait 30 seconds, then try again.");
    expect(lockedMessage(900)).toBe("Too many wrong codes. Wait 15 minutes, then try again.");
    const now = Date.UTC(2026, 10, 20, 12, 0, 0);
    expect(formatAgo(now / 1000 - 30, now)).toBe("just now");
    expect(formatAgo(now / 1000 - 2 * 3600, now)).toBe("2 hours ago");
    expect(formatAgo(now / 1000 - 3 * 86_400, now)).toBe("3 days ago");
    expect(formatWhen(Date.UTC(2026, 2, 3, 8, 12) / 1000, now)).toBe("3 March 2026");
  });

  it("builds the recovery codes file in the browser", () => {
    const text = recoveryCodesFile(["AAAAA-BBBBB", "CCCCC-DDDDD"], "a@example.test", "mail.test");
    expect(text).toContain("Account: a@example.test");
    expect(text).toContain("Server: mail.test");
    expect(text).toContain(" 1. AAAAA-BBBBB");
    expect(text).toContain(" 2. CCCCC-DDDDD");
  });
});
