/** What "Confirm It Is You" offers this person (useProof.tsx, proof.tsx). */

import type { AccountSecurity, ConfirmKind } from "../api/types.ts";

export interface Known {
  kind: ConfirmKind;
  confirmedUntil: number | null;
  /** A usable key may confirm (passkeys.html, D14). */
  passkeyOffered?: boolean;
  /** The person has an authenticator app (else a code means a recovery code, D9). */
  hasApp?: boolean;
  /** Recovery codes left (each proof by one uses it up). */
  codesLeft?: number | null;
}

/** What `remember` needs from Account Security. */
export function knownOf(security: AccountSecurity): Known {
  return {
    ...security.confirm,
    hasApp: security.twoStep.enabledAt !== null,
    codesLeft: security.twoStep.recoveryCodesLeft,
  };
}
