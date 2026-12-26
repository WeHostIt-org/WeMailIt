/** What "Confirm It Is You" offers this person (useProof.tsx, proof.tsx). */

import type { AccountSecurity, ConfirmKind } from "../api/types.ts";

export interface Known {
  kind: ConfirmKind;
  /** The provider's name (kind `provider`). */
  providerName: string;
  /** A code or recovery code confirms too (always for kind `code`). */
  codeOffered: boolean;
  /** A usable key may confirm (passkeys.html, D14). */
  passkeyOffered: boolean;
  /** The person has an authenticator app (else a code means a recovery code, D9). */
  hasApp: boolean;
  /** Recovery codes left (each proof by one uses it up). */
  codesLeft: number | null;
}

export function knownOf(security: AccountSecurity): Known {
  const { confirm, twoStep } = security;
  return {
    kind: confirm.kind,
    providerName: confirm.providerName ?? "your sign-in provider",
    codeOffered: confirm.codeOffered,
    passkeyOffered: confirm.passkeyOffered,
    hasApp: twoStep.enabledAt !== null,
    codesLeft: twoStep.recoveryCodesLeft,
  };
}

/** Only a code or recovery code will do. */
export function codeOnly(known: Known): Known {
  return { ...known, kind: "code", codeOffered: true, passkeyOffered: false };
}
