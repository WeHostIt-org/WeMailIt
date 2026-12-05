/**
 * Runs actions that need a fresh "Confirm It Is You" (see proof.tsx for the dialog).
 */

import { useCallback, useContext, useRef, useState, type ReactNode } from "react";

import { ClientsContext } from "../api/clientsContext.ts";
import type { AccountClient } from "../api/types.ts";
import { ConfirmDialog } from "./proof.tsx";
import { knownOf, type Known } from "./proofKnown.ts";

export interface ProofOptions {
  /** Always ask, even with a fresh proof: adding a key uses the proof up (D29). */
  fresh?: boolean;
  /** The words of the dialog for adding a key. */
  forKey?: boolean;
}

/** A result that says a fresh proof is needed first. */
function needsProof(value: unknown): boolean {
  return (
    typeof value === "object" &&
    value !== null &&
    (value as { kind?: unknown }).kind === "confirmRequired"
  );
}

/**
 * Runs actions that need a fresh proof. `run(action, fn)` asks "Confirm It Is You" first
 * unless a proof is known to be fresh, runs `fn`, and when the server still answers
 * `confirm_required` (the proof ran out meanwhile) asks once more and retries. Resolves to
 * `fn`'s result, or null when the person cancelled. `recoveryCode`: this session was opened
 * with a recovery code, so a code proof asks for a recovery code instead. `confirm`
 * only asks; `forget` drops a proof the server used up (adding a key).
 */
export function useProof(
  account: AccountClient,
  recoveryCode = false,
): {
  run: <T>(action: string, fn: () => Promise<T>, options?: ProofOptions) => Promise<T | null>;
  confirm: (action: string, options?: ProofOptions) => Promise<boolean>;
  remember: (known: Known) => void;
  forget: () => void;
  /** The dialog is open (a dialog that asked for it hides meanwhile). */
  asking: boolean;
  dialog: ReactNode;
} {
  const clients = useContext(ClientsContext);
  const passkeys = clients?.passkeys;
  const known = useRef<Known | null>(null);
  const [request, setRequest] = useState<{
    action: string;
    known: Known;
    forKey: boolean;
    resolve: (ok: boolean) => void;
  } | null>(null);

  const remember = useCallback((k: Known) => {
    known.current = k;
  }, []);

  const forget = useCallback(() => {
    if (known.current) known.current = { ...known.current, confirmedUntil: null };
  }, []);

  const ask = useCallback(
    async (action: string, options: ProofOptions = {}): Promise<boolean> => {
      let k = known.current;
      // What the dialog offers depends on the app and the keys: read it once.
      if (!k || k.hasApp === undefined) {
        const security = await account.security();
        k = knownOf(security);
        known.current = k;
      }
      const current = k;
      return new Promise<boolean>((resolve) => {
        setRequest({ action, known: current, forKey: options.forKey === true, resolve });
      });
    },
    [account],
  );

  const run = useCallback(
    async <T,>(
      action: string,
      fn: () => Promise<T>,
      options: ProofOptions = {},
    ): Promise<T | null> => {
      const until = known.current?.confirmedUntil ?? 0;
      if (
        (options.fresh === true || until <= Date.now() / 1000 + 5) &&
        !(await ask(action, options))
      )
        return null;
      let result = await fn();
      if (needsProof(result)) {
        if (!(await ask(action, options))) return null;
        result = await fn();
      }
      return needsProof(result) ? null : result;
    },
    [ask],
  );

  const dialog = request ? (
    <ConfirmDialog
      account={account}
      passkeys={passkeys}
      kind={request.known.kind}
      action={request.action}
      recoveryCode={recoveryCode}
      passkeyOffered={request.known.passkeyOffered === true}
      hasApp={request.known.hasApp !== false}
      codesLeft={request.known.codesLeft ?? null}
      forKey={request.forKey}
      onConfirmed={(confirmedUntil, usedRecoveryCode) => {
        const before = request.known;
        known.current = {
          ...before,
          confirmedUntil,
          codesLeft:
            usedRecoveryCode && typeof before.codesLeft === "number"
              ? Math.max(0, before.codesLeft - 1)
              : (before.codesLeft ?? null),
        };
        setRequest(null);
        request.resolve(true);
      }}
      onCancel={() => {
        setRequest(null);
        request.resolve(false);
      }}
    />
  ) : null;

  return { run, confirm: ask, remember, forget, asking: request !== null, dialog };
}
