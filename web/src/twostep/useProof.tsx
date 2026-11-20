/**
 * Runs actions that need a fresh "Confirm It Is You" (see proof.tsx for the dialog).
 */

import { useCallback, useRef, useState, type ReactNode } from "react";

import type { AccountClient, ConfirmKind } from "../api/types.ts";
import { ConfirmDialog } from "./proof.tsx";

interface Known {
  kind: ConfirmKind;
  confirmedUntil: number | null;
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
 * with a recovery code, so a code proof asks for a recovery code instead.
 */
export function useProof(
  account: AccountClient,
  recoveryCode = false,
): {
  run: <T>(action: string, fn: () => Promise<T>) => Promise<T | null>;
  remember: (known: Known) => void;
  dialog: ReactNode;
} {
  const known = useRef<Known | null>(null);
  const [request, setRequest] = useState<{
    action: string;
    kind: ConfirmKind;
    resolve: (ok: boolean) => void;
  } | null>(null);

  const remember = useCallback((k: Known) => {
    known.current = k;
  }, []);

  const ask = useCallback(
    async (action: string): Promise<boolean> => {
      let kind = known.current?.kind;
      if (!kind) {
        const security = await account.security();
        known.current = security.confirm;
        kind = security.confirm.kind;
      }
      const confirmKind = kind;
      return new Promise<boolean>((resolve) => {
        setRequest({ action, kind: confirmKind, resolve });
      });
    },
    [account],
  );

  const run = useCallback(
    async <T,>(action: string, fn: () => Promise<T>): Promise<T | null> => {
      const until = known.current?.confirmedUntil ?? 0;
      if (until <= Date.now() / 1000 + 5 && !(await ask(action))) return null;
      let result = await fn();
      if (needsProof(result)) {
        if (!(await ask(action))) return null;
        result = await fn();
      }
      return needsProof(result) ? null : result;
    },
    [ask],
  );

  const dialog = request ? (
    <ConfirmDialog
      account={account}
      kind={request.kind}
      action={request.action}
      recoveryCode={recoveryCode}
      onConfirmed={(confirmedUntil) => {
        known.current = { kind: request.kind, confirmedUntil };
        setRequest(null);
        request.resolve(true);
      }}
      onCancel={() => {
        setRequest(null);
        request.resolve(false);
      }}
    />
  ) : null;

  return { run, remember, dialog };
}
