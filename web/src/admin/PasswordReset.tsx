/**
 * Reset WeMailIt Password (design/mockups/admin-password-reset.html, D1 to D21): the
 * WeMailIt Password item of a person's panel on People, the button on Administration ·
 * Two-Step Verification, and the dialog that says what happens before anything is made.
 * The flow (Confirm It Is You, this dialog, the link shown once) is `usePasswordReset`.
 */

import { useId, useRef, useState, type ReactNode } from "react";

import type {
  PasswordLinkMade,
  PasswordLinkResult,
  PasswordLinkStatus,
} from "../api/passwordLinks.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { ErrorLine } from "../twostep/parts.tsx";
import { clock } from "./mailcow/text.ts";
import { makeFailure } from "./passwordResetText.ts";
import { firstName } from "./peopleText.ts";

interface ResetPasswordDialogProps {
  status: PasswordLinkStatus;
  hidden: boolean;
  make: (
    stop: boolean,
    reason: string | null,
  ) => Promise<PasswordLinkResult<PasswordLinkMade> | null>;
  onOpenTwoStep?: (() => void) | undefined;
  onOpenMailcow?: (() => void) | undefined;
  onCancel: () => void;
  onMade: (made: PasswordLinkMade) => void;
}

/** "Reset WeMailIt Password For …?": what happens, before anything is made. */
export function ResetPasswordDialog({
  status,
  hidden,
  make,
  onOpenTwoStep,
  onOpenMailcow,
  onCancel,
  onMade,
}: ResetPasswordDialogProps) {
  const id = useId();
  const titleId = `${id}-t`;
  const [stop, setStop] = useState(true);
  const [reason, setReason] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<{
    message: string;
    retry: boolean;
    field: "reason" | null;
  } | null>(null);
  const busyRef = useRef(false);
  const first = firstName(status.name);

  const submit = async () => {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setError(null);
    try {
      const r = await make(stop, reason.trim() === "" ? null : reason.trim());
      if (r === null) return;
      if (r.kind === "ok") {
        onMade(r.value);
        return;
      }
      if (r.kind === "confirmRequired") {
        setError({ message: "Confirm it is you, then try again.", retry: true, field: null });
        return;
      }
      setError(makeFailure(r.failure, status.name));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  const apps = status.linkedDesktopAppNames;
  const items: ReactNode[] = [
    <>
      {first} chooses the new password on a WeMailIt page, with a{" "}
      <b>one-time link valid for 24 hours</b>. Nobody else sees the password, you and WeMailIt
      included. Making another link stops this one.
    </>,
    stop ? (
      <>
        Their current password stops working <b>now</b>, and they are signed out of every browser.
      </>
    ) : (
      "Their current password keeps working until the new one is set."
    ),
    "When the new password is set, they are signed out of every browser again and their trusted browsers are forgotten. The link page does not sign them in.",
    apps === null ? (
      `Their linked desktop apps (${String(status.linkedDesktopApps)}) stay linked and keep working. Lock one on People if it may be in the wrong hands, after a normal sign-in.`
    ) : apps.length > 0 ? (
      <>
        Their linked desktop apps stay linked and keep working:{" "}
        {apps.map((a, i) => (
          <span key={`${a}-${String(i)}`}>
            {i > 0 && ", "}
            <b>{a}</b>
          </span>
        ))}
        . Lock one in the panel if it may be in the wrong hands.
      </>
    ) : (
      "They have no linked desktop apps."
    ),
    status.twoStepOn
      ? `Two-step verification stays on: ${first} still needs their code or key to sign in.${
          status.passkeys > 0
            ? ` Their ${status.passkeys === 1 ? "passkey stays" : `${String(status.passkeys)} passkeys stay`}; after signing in they are asked to check them.`
            : ""
        }`
      : "Two-step verification is not changed. If the policy requires it, they set it up at their next sign-in.",
    `Recorded in the audit log, with your name and the reason below${
      status.recovery ? ", marked as made from the recovery sign-in" : ""
    }. The link itself is never recorded.`,
  ];

  if (hidden) return null;
  const primaryOff = busy || (error !== null && !error.retry);
  const errId = `${id}-err`;
  return (
    <Modal titleId={titleId} wide onClose={busy ? () => undefined : onCancel}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Reset WeMailIt Password For {status.name}?
      </h2>
      <p className="dlg-text">
        Use this when {first} has forgotten their WeMailIt password. Check first that the request
        really comes from {first}, for example by calling them.
      </p>
      {status.administrator && (
        <p className="dlg-text">
          <b>{first} is an administrator.</b> You stay an administrator who can sign in, so an
          administrator is always left.
        </p>
      )}
      <ul className="dlg-list">
        {items.map((t, i) => (
          <li key={i}>
            <Icon name="chevronRight" size="sm" />
            <span>{t}</span>
          </li>
        ))}
      </ul>
      <div className="dlg-body">
        {status.twoStepOn && (
          <div className="callout">
            <Icon name="shield" />
            <div>
              <p>
                <b>Lost their second step too?</b> Reset Two-Step Verification first, then make this
                link. A new password alone will not get {first} past the second step.
              </p>
              {onOpenTwoStep && (
                <div className="acts-row">
                  <button
                    type="button"
                    className="btn btn-secondary sm"
                    disabled={busy}
                    onClick={onOpenTwoStep}
                  >
                    Open Two-Step Verification
                  </button>
                </div>
              )}
            </div>
          </div>
        )}
        <div className="callout">
          <Icon name="server" />
          <div>
            <p>
              <b>This is the WeMailIt password only.</b> {first}&rsquo;s mailbox password in Mailcow
              (<span className="mono">{status.email}</span>) does not change. It is a separate
              password; reset it with Reset Password on Administration · Mailcow.
            </p>
            {onOpenMailcow && status.mailcowConnected && (
              <div className="acts-row">
                <button
                  type="button"
                  className="btn btn-secondary sm"
                  disabled={busy}
                  onClick={onOpenMailcow}
                >
                  Open Mailcow Mailboxes
                </button>
              </div>
            )}
          </div>
        </div>
        <div className="check">
          <input
            type="checkbox"
            id={`${id}-stop`}
            checked={stop}
            disabled={busy}
            aria-describedby={`${id}-stop-h`}
            onChange={(e) => {
              setStop(e.target.checked);
            }}
          />
          <label htmlFor={`${id}-stop`}>Stop The Current Password Now</label>
          <p className="help" id={`${id}-stop-h`}>
            Use this if the password may be known to someone else, or if {first} only forgot it: it
            costs nothing. {first} is signed out of every browser at once.
          </p>
        </div>
        <div className="field">
          <label htmlFor={`${id}-reason`}>
            Reason <span className="opt">(Optional)</span>
          </label>
          <input
            className="input"
            id={`${id}-reason`}
            type="text"
            maxLength={200}
            placeholder="For example: forgot password, confirmed by phone call"
            value={reason}
            disabled={busy}
            aria-invalid={error?.field === "reason"}
            aria-describedby={`${id}-reason-h`}
            onChange={(e) => {
              setReason(e.target.value);
              if (error?.field === "reason") setError(null);
            }}
          />
          <p className="help" id={`${id}-reason-h`}>
            Kept in the audit log.
          </p>
        </div>
        <ErrorLine id={errId} message={error?.message} />
        {busy && (
          <p className="help" role="status">
            Making the link…
          </p>
        )}
      </div>
      <div className="acts">
        <button type="button" className="btn btn-secondary" disabled={busy} onClick={onCancel}>
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-primary"
          disabled={primaryOff}
          aria-busy={busy}
          aria-describedby={error ? errId : undefined}
          onClick={() => {
            void submit();
          }}
        >
          {busy ? (
            <>
              <Icon name="loader" size="sm" />
              Making Link…
            </>
          ) : error?.retry && error.field === null ? (
            "Try Again"
          ) : (
            "Make Password Link"
          )}
        </button>
      </div>
    </Modal>
  );
}

/** The panel's WeMailIt Password item (view 1). */
export function PasswordItem({
  status,
  blockedNow,
  isYou,
  twoStepOn,
  nowMs,
  busy,
  onReset,
  onWithdraw,
  onOpenSecurity,
}: {
  /** The server's answer, or null while it is read (or when it could not be). */
  status: PasswordLinkStatus | null;
  blockedNow: boolean;
  isYou: boolean;
  twoStepOn: boolean;
  nowMs: number;
  busy: boolean;
  onReset: () => void;
  onWithdraw: () => void;
  onOpenSecurity?: (() => void) | undefined;
}) {
  const whyId = useId();
  const name = status?.name ?? "";
  const open = status?.openLink ?? null;
  const blocked = blockedNow || status?.refused === "blocked";
  // Security review H1 and M1: from the recovery sign-in, neither Reset nor Withdraw
  // for an administrator.
  const notFromRecovery = !blocked && status?.refused === "administrator_from_recovery";
  const refused = blocked || notFromRecovery;
  const resetButton = (
    <button
      type="button"
      className="btn btn-secondary sm"
      data-password-reset={status?.id}
      aria-label={`Reset WeMailIt Password For ${name}`}
      aria-disabled={refused || busy || undefined}
      aria-describedby={refused ? whyId : undefined}
      onClick={() => {
        if (!refused && !busy) onReset();
      }}
    >
      <Icon name="key" size="sm" />
      Reset WeMailIt Password
    </button>
  );
  let sub = `Set · two-step verification ${twoStepOn ? "on" : "off"}`;
  if (open) {
    const stopped = status?.passwordStoppedAt ?? null;
    sub = `${stopped !== null ? `Stopped ${clock(stopped, nowMs)} · ` : ""}the link works once, until ${clock(open.expiresAt, nowMs)} · made by ${open.madeBy}`;
  } else if (status?.passwordStoppedAt != null)
    sub = `Stopped ${clock(status.passwordStoppedAt, nowMs)} · no open link: make a new one`;
  return (
    <div className="item">
      <Icon name="key" size="sm" />
      <div>
        <b>WeMailIt Password</b>{" "}
        {blocked ? (
          <span className="tag tag-bad">Refused While Blocked</span>
        ) : (
          open && <span className="tag tag-warn">Password Link Open</span>
        )}
        <div className="sub">{sub}</div>
        {isYou ? (
          <div className="row-acts">
            {onOpenSecurity && (
              <button type="button" className="link-btn" onClick={onOpenSecurity}>
                Change Password In Account Security
              </button>
            )}
            <span className="why">
              Your own password is changed with your current one, in Account Security.
            </span>
          </div>
        ) : (
          status && (
            <>
              <div className="row-acts">
                {resetButton}
                {open && !blocked && (
                  <button
                    type="button"
                    className="btn btn-secondary sm"
                    data-password-withdraw={status.id}
                    aria-label={`Withdraw Password Link For ${name}`}
                    aria-disabled={notFromRecovery || undefined}
                    aria-describedby={notFromRecovery ? whyId : undefined}
                    disabled={busy}
                    onClick={() => {
                      if (!notFromRecovery) onWithdraw();
                    }}
                  >
                    Withdraw Link
                  </button>
                )}
              </div>
              {blocked && (
                <p className="why" id={whyId}>
                  Unblock {firstName(name)} first. Blocking withdrew any password link that was
                  open.
                </p>
              )}
              {notFromRecovery && (
                <p className="why" id={whyId}>
                  Not from the recovery sign-in.
                </p>
              )}
            </>
          )
        )}
      </div>
    </div>
  );
}
