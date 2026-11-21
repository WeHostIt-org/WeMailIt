/**
 * "Confirm It Is You": a fresh proof (password, mailbox password, code or recovery code)
 * that the server keeps for 5 minutes on this session. Changes to two-step verification
 * and to the administrator's two-step settings need it (`403 confirm_required` without
 * it). With two-step verification on, only a code or a recovery code confirms.
 */

import { useId, useRef, useState, type SubmitEvent } from "react";

import type { AccountClient, ConfirmKind } from "../api/types.ts";
import { formatWait } from "../signin/signInText.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { ErrorLine, OneTimeCodeField, RecoveryCodeField } from "./parts.tsx";
import {
  CODE_ERRORS,
  codeFormError,
  NETWORK_ERROR,
  normaliseRecoveryCode,
  RECOVERY_ERRORS,
} from "./text.ts";

interface ConfirmDialogProps {
  account: AccountClient;
  kind: ConfirmKind;
  /** What the proof is for, completing "To …, enter your WeMailIt password." */
  action: string;
  /**
   * Ask for a recovery code instead of a code (kind `code` only): this session was opened
   * with a recovery code, so the authenticator app is probably not at hand.
   */
  recoveryCode?: boolean;
  onConfirmed: (confirmedUntil: number) => void;
  onCancel: () => void;
}

export function ConfirmDialog({
  account,
  kind,
  action,
  recoveryCode = false,
  onConfirmed,
  onCancel,
}: ConfirmDialogProps) {
  const id = useId();
  const [value, setValue] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const isCode = kind === "code";
  const isRecovery = isCode && recoveryCode;

  const lead =
    kind === "password"
      ? `To ${action}, enter your WeMailIt password.`
      : kind === "mailbox_password"
        ? `To ${action}, enter the password of your mailbox. WeMailIt checks it with your mail server.`
        : isRecovery
          ? `To ${action}, enter one of your recovery codes. It is used up.`
          : kind === "code"
            ? `To ${action}, enter a code from your authenticator app.`
            : `To ${action}, WeMailIt has to confirm it is you. This is not available yet for accounts that sign in with single sign-on.`;

  const fail = (message: string) => {
    setError(message);
    if (!isCode) setValue("");
    inputRef.current?.focus();
  };

  const submit = async (e: SubmitEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (busy) return;
    const local = isRecovery
      ? normaliseRecoveryCode(value)
        ? null
        : RECOVERY_ERRORS.empty
      : isCode
        ? codeFormError(value)
        : value
          ? null
          : "Enter your password.";
    if (local) {
      fail(local);
      return;
    }
    setBusy(true);
    try {
      const result = await account.confirm(isCode ? { code: value } : { password: value });
      switch (result.kind) {
        case "ok":
          onConfirmed(result.confirmedUntil);
          return;
        case "incorrect":
          fail("The password is not right.");
          break;
        case "invalid":
          fail(isRecovery ? RECOVERY_ERRORS.wrong : CODE_ERRORS.wrong);
          setValue("");
          break;
        case "alreadyUsed":
          fail(CODE_ERRORS.used);
          setValue("");
          break;
        case "throttled":
          fail(`Too many attempts. Wait ${formatWait(result.retryAfterSeconds)}, then try again.`);
          break;
        case "unavailable":
          fail("Confirming is not available for this account.");
          break;
        case "expired":
          fail("Your session has ended. Sign in again.");
          break;
      }
    } catch (err: unknown) {
      fail(err instanceof Error && err.message ? err.message : NETWORK_ERROR);
    } finally {
      setBusy(false);
    }
  };

  const titleId = `${id}-title`;
  return (
    <Modal titleId={titleId} onClose={onCancel}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Confirm It Is You
      </h2>
      <p className="dlg-text">{lead}</p>
      {kind === "unavailable" ? (
        <div className="acts">
          <button type="button" className="btn btn-primary" onClick={onCancel}>
            Close
          </button>
        </div>
      ) : (
        <form
          noValidate
          aria-label="Confirm It Is You"
          onSubmit={(e) => {
            void submit(e);
          }}
        >
          <div className="dlg-body">
            {isRecovery ? (
              <RecoveryCodeField
                id={`${id}-rc`}
                value={value}
                inputRef={inputRef}
                onChange={setValue}
                error={error}
              />
            ) : isCode ? (
              <OneTimeCodeField
                id={`${id}-otp`}
                value={value}
                inputRef={inputRef}
                onChange={setValue}
                help="The code shown now for WeMailIt."
                error={error}
              />
            ) : (
              <div className="field">
                <label htmlFor={`${id}-pw`}>
                  {kind === "mailbox_password" ? "Mailbox Password" : "Password"}
                </label>
                <input
                  ref={inputRef}
                  className="input"
                  id={`${id}-pw`}
                  type="password"
                  autoComplete="current-password"
                  value={value}
                  aria-invalid={Boolean(error)}
                  aria-describedby={error ? `${id}-err` : undefined}
                  onChange={(e) => {
                    setValue(e.target.value);
                  }}
                />
                <ErrorLine id={`${id}-err`} message={error} />
              </div>
            )}
          </div>
          <div className="acts">
            <button type="button" className="btn btn-secondary" onClick={onCancel}>
              Cancel
            </button>
            <button type="submit" className="btn btn-primary" disabled={busy}>
              {busy ? "Checking…" : "Continue"}
            </button>
          </div>
        </form>
      )}
    </Modal>
  );
}

/** The "Lost your app and your codes?" disclosure on the recovery sign-in. */
export function LostDisclosure({ email }: { email: string }) {
  const id = useId();
  const [open, setOpen] = useState(false);
  return (
    <div className="lost">
      <button
        type="button"
        className="link-btn"
        aria-expanded={open}
        aria-controls={`${id}-lost`}
        onClick={() => {
          setOpen((o) => !o);
        }}
      >
        <Icon name="chevronDown" size="sm" />
        Lost Your App And Your Recovery Codes?
      </button>
      <div className="callout" id={`${id}-lost`} hidden={!open}>
        <Icon name="terminal" />
        <div>
          <p>
            The recovery sign-in cannot skip two-step verification. Whoever controls the server can
            turn it off for your account with this command, then you sign in here and set it up
            again:
          </p>
          <code className="cmd">
            docker compose exec wemailit wemailit-server reset-two-step {email}
          </code>
          <p className="help">It signs out your sessions and is recorded in the audit log.</p>
        </div>
      </div>
    </div>
  );
}
