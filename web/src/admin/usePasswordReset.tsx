/**
 * The Reset WeMailIt Password flow both entry points use (the panel on People and the
 * table on Administration · Two-Step Verification): Confirm It Is You first when needed, then
 * the dialog with what the server says about the person, then the link shown once in the
 * same dialog as Mailcow's Password Link. The link lives only in this hook's state until
 * Done, I Have Passed It On.
 */

import { useCallback, useState, type ReactNode } from "react";

import { useClients } from "../api/clientsContext.ts";
import {
  passwordLinkUrl,
  type PasswordLinkMade,
  type PasswordLinkStatus,
} from "../api/passwordLinks.ts";
import { ShownOnceDialog } from "./mailcow/Dialog.tsx";
import { clock } from "./mailcow/text.ts";
import { ResetPasswordDialog } from "./PasswordReset.tsx";
import { refusalText, resetAction, type ResetTarget } from "./passwordResetText.ts";
import { firstName } from "./peopleText.ts";

/** `useProof().run`. */
type ProofRun = <T>(action: string, fn: () => Promise<T>) => Promise<T | null>;
/** `useProof().ready`. */
type ProofReady = (action: string) => Promise<boolean>;

/**
 * `start` asks Confirm It Is You, reads the person's state and opens the dialog; it
 * resolves to a message to show when that did not work. `dialogs` renders the dialog and
 * the link shown once.
 */
export function usePasswordReset({
  run,
  ready,
  proofOpen,
  toast,
  nowMs,
  onChanged,
  onOpenTwoStep,
  onOpenMailcow,
}: {
  run: ProofRun;
  ready: ProofReady;
  /** Confirm It Is You is open on top: the dialog hides, keeping what was typed. */
  proofOpen: boolean;
  toast: (message: string) => void;
  nowMs: () => number;
  /** A link was made: read the panel again. */
  onChanged: (personId: string) => void;
  /** Open Two-Step Verification (the panel's dialog only). */
  onOpenTwoStep?: (() => void) | undefined;
  /** Open Administration · Mailcow (never offered from the recovery sign-in). */
  onOpenMailcow?: (() => void) | undefined;
}): {
  start: (target: ResetTarget) => Promise<string | null>;
  dialogs: ReactNode;
} {
  const { passwordLinks } = useClients();
  const [status, setStatus] = useState<PasswordLinkStatus | null>(null);
  const [made, setMade] = useState<{ status: PasswordLinkStatus; made: PasswordLinkMade } | null>(
    null,
  );

  const start = useCallback(
    async (target: ResetTarget): Promise<string | null> => {
      if (!(await ready(resetAction(target.name)))) return null;
      const r = await passwordLinks.status(target.id);
      if (r.kind === "ok") {
        // Refused (changed since the page was read): say why, open nothing.
        if (r.value.refused !== null) return refusalText(r.value);
        setStatus(r.value);
        return null;
      }
      if (r.kind === "failed")
        return r.failure.code === "network"
          ? "The WeMailIt server could not be reached. Nothing changed. Try again."
          : r.failure.message;
      return null;
    },
    [ready, passwordLinks],
  );

  const dialogs = (
    <>
      {status && (
        <ResetPasswordDialog
          status={status}
          hidden={proofOpen}
          make={(stop, reason) =>
            run(resetAction(status.name), () => passwordLinks.make(status.id, stop, reason))
          }
          onOpenTwoStep={
            onOpenTwoStep
              ? () => {
                  setStatus(null);
                  onOpenTwoStep();
                }
              : undefined
          }
          onOpenMailcow={
            onOpenMailcow && !status.recovery
              ? () => {
                  setStatus(null);
                  onOpenMailcow();
                }
              : undefined
          }
          onCancel={() => {
            setStatus(null);
          }}
          onMade={(m) => {
            const s = status;
            setStatus(null);
            setMade({ status: s, made: m });
            onChanged(s.id);
          }}
        />
      )}
      {made && (
        <ShownOnceDialog
          title={`Password Link For ${made.status.name}`}
          value={passwordLinkUrl(made.made, window.location.origin)}
          kind="link"
          label="Password link"
          warning={
            <>
              <strong>Shown once.</strong> This is the only time this link is shown. WeMailIt keeps
              only a fingerprint of it. Give it to {firstName(made.status.name)} by a channel you
              trust, not to their WeMailIt mailbox (they cannot sign in to read it), then close
              this.
            </>
          }
          help={
            <>
              Works once, until <b>{clock(made.made.expiresAt, nowMs())}</b>.{" "}
              {made.made.passwordStopped
                ? `${firstName(made.status.name)}'s current password has stopped working and they are signed out of every browser.`
                : `${firstName(made.status.name)}'s current password keeps working until the new one is set.`}{" "}
              Their Mailcow mailbox password has not changed. WeMailIt cannot send mail itself, so
              pass the link on yourself.
            </>
          }
          onDone={() => {
            const m = made;
            setMade(null);
            toast(
              `Password link made for ${m.status.name}. It works once, until ${clock(m.made.expiresAt, nowMs())}. Recorded in the audit log.`,
            );
          }}
        />
      )}
    </>
  );

  return { start, dialogs };
}
