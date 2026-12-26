/**
 * Runs actions that may need "Confirm It Is You" (see proof.tsx for the dialog).
 */

import { useCallback, useContext, useState, type ReactNode } from "react";

import { ClientsContext } from "../api/clientsContext.ts";
import type { AccountClient } from "../api/types.ts";
import { ConfirmDialog } from "./proof.tsx";
import { codeOnly, knownOf, type Known } from "./proofKnown.ts";

export interface ProofOptions {
  /** Only a code or recovery code will do: your own authenticator app and recovery codes. */
  code?: boolean;
}

/** What a result asks for before the action runs, or null. */
function proofWanted(value: unknown): ProofOptions | null {
  if (typeof value !== "object" || value === null) return null;
  const v = value as { kind?: unknown; code?: unknown };
  return v.kind === "confirmRequired" ? { code: v.code === true } : null;
}

/**
 * Runs actions that may need "Confirm It Is You". Signing in counts for 8 hours, so `run`
 * tries first: only when the server answers `confirm_required` it asks and tries again.
 * Resolves to `fn`'s result, or null when the person cancelled. `ready` asks before a dialog
 * opens, when the action in it will need it: true once confirmed. `recoveryCode`: this
 * session was opened with a recovery code, so a code proof asks for a recovery code instead.
 */
export function useProof(
  account: AccountClient,
  recoveryCode = false,
): {
  run: <T>(action: string, fn: () => Promise<T>) => Promise<T | null>;
  ready: (action: string, options?: ProofOptions) => Promise<boolean>;
  /** The dialog is open (a dialog that asked for it hides meanwhile). */
  asking: boolean;
  dialog: ReactNode;
} {
  const clients = useContext(ClientsContext);
  const passkeys = clients?.passkeys;
  const [request, setRequest] = useState<{
    action: string;
    known: Known;
    resolve: (ok: boolean) => void;
  } | null>(null);

  const ask = useCallback(
    (action: string, known: Known, options: ProofOptions): Promise<boolean> =>
      new Promise<boolean>((resolve) => {
        setRequest({ action, known: options.code ? codeOnly(known) : known, resolve });
      }),
    [],
  );

  const ready = useCallback(
    async (action: string, options: ProofOptions = {}): Promise<boolean> => {
      const security = await account.security();
      const known = knownOf(security);
      // Without an app there is nothing a code would protect: any proof will do.
      const code = options.code === true && known.hasApp;
      const until = code ? security.confirm.codeConfirmedUntil : security.confirm.confirmedUntil;
      // The server says it only while it holds; this computer's clock may be wrong.
      if (until !== null) return true;
      return ask(action, known, { code });
    },
    [account, ask],
  );

  const run = useCallback(
    async <T,>(action: string, fn: () => Promise<T>): Promise<T | null> => {
      const result = await fn();
      const wanted = proofWanted(result);
      if (!wanted) return result;
      if (!(await ask(action, knownOf(await account.security()), wanted))) return null;
      const again = await fn();
      return proofWanted(again) ? null : again;
    },
    [account, ask],
  );

  const dialog = request ? (
    <ConfirmDialog
      account={account}
      passkeys={passkeys}
      known={request.known}
      action={request.action}
      recoveryCode={recoveryCode}
      onConfirmed={() => {
        setRequest(null);
        request.resolve(true);
      }}
      onCancel={() => {
        setRequest(null);
        request.resolve(false);
      }}
    />
  ) : null;

  return { run, ready, asking: request !== null, dialog };
}
