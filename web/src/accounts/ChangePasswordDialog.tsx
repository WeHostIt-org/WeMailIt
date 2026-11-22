/**
 * Change Password (design/mockups/desktop-accounts.html, view 4): the new password is
 * checked with the incoming server, and the sending password with the outgoing server
 * (nothing is sent), before they are saved. When the outgoing server refuses the new
 * password, "Use A Different Password For Sending" is ticked and the message replaces its
 * help line. The passwords are cleared from
 * this dialog as soon as the check settles.
 */

import { useEffect, useRef, useState, type SubmitEvent } from "react";

import {
  AccountError,
  type DesktopAccount,
  type DesktopAccountsClient,
} from "../api/tauriAccounts.ts";
import { describedBy } from "../setup/aria.ts";
import { FieldError, SecretInput } from "../setup/controls.tsx";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { PASSWORD_MESSAGE } from "./accountForm.ts";
import { CONNECT_CODES } from "./text.ts";

interface ChangePasswordDialogProps {
  client: DesktopAccountsClient;
  account: DesktopAccount;
  onClose: () => void;
  onSaved: (account: DesktopAccount) => void;
}

interface Problems {
  password?: string;
  smtpPassword?: string;
  /** A problem with the server: a callout under the fields. */
  server?: { title: string; text: string; icon: "alert" | "lock" };
  /** Anything else. */
  general?: string;
}

function problemsOf(err: unknown, host: string): Problems {
  if (!(err instanceof AccountError)) return { general: "The desktop app did not answer." };
  const p: Problems = {};
  for (const f of err.fields) {
    if (f.field === "password") p.password = f.message;
    else if (f.field === "smtpPassword") p.smtpPassword = f.message;
    else if (f.field === "imap.host" && f.code === "certificate")
      p.server = {
        title: `WeMailIt Will Not Connect To ${host}.`,
        text: "The server's certificate could not be verified. There is no way to skip this check. Check the server name in Server Settings.",
        icon: "lock",
      };
    else if (f.field === "imap.host" && CONNECT_CODES.has(f.code))
      p.server = {
        title: `Could Not Reach ${host}.`,
        text: "The new password could not be checked, so it was not saved. Check that this computer is connected to the internet, then try again.",
        icon: "alert",
      };
    else if (f.field === "form") p.general = f.message;
  }
  if (!p.password && !p.smtpPassword && !p.server && !p.general) p.general = err.message;
  return p;
}

export function ChangePasswordDialog({
  client,
  account,
  onClose,
  onSaved,
}: ChangePasswordDialogProps) {
  const [password, setPassword] = useState("");
  const [different, setDifferent] = useState(false);
  const [smtpPassword, setSmtpPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [problems, setProblems] = useState<Problems>({});
  const focusNext = useRef<string | null>(null);
  const alive = useRef(true);
  const host = account.imap.host;

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  useEffect(() => {
    const target = focusNext.current;
    if (!target) return;
    focusNext.current = null;
    document.getElementById(target)?.focus();
  });

  const submit = (e: SubmitEvent) => {
    e.preventDefault();
    if (busy) return;
    const found: Problems = {};
    if (!password) found.password = PASSWORD_MESSAGE;
    if (different && !smtpPassword) found.smtpPassword = PASSWORD_MESSAGE;
    if (found.password || found.smtpPassword) {
      setProblems(found);
      focusNext.current = found.password ? "cp-npw" : "cp-opw";
      return;
    }
    setProblems({});
    setFailed(false);
    setBusy(true);
    client.changePassword(account.id, password, different ? smtpPassword : null).then(
      (saved) => {
        if (!alive.current) return;
        setPassword("");
        setSmtpPassword("");
        onSaved(saved);
      },
      (err: unknown) => {
        if (!alive.current) return;
        const shown = problemsOf(err, host);
        setPassword("");
        setSmtpPassword("");
        setBusy(false);
        setFailed(true);
        setProblems(shown);
        if (shown.smtpPassword) setDifferent(true);
        focusNext.current = shown.smtpPassword && !shown.password ? "cp-opw" : "cp-npw";
      },
    );
  };

  return (
    <Modal titleId="cp-title" onClose={busy ? () => undefined : onClose}>
      <h2 className="dlg-title" id="cp-title" tabIndex={-1}>
        Change Password
      </h2>
      <p className="dlg-text">
        For <b>{account.email}</b>. WeMailIt checks the new password with {host} before saving it.
      </p>
      <form noValidate onSubmit={submit} aria-busy={busy}>
        <div className="dlg-body">
          <div className="field">
            <label htmlFor="cp-npw">New Password</label>
            <SecretInput
              id="cp-npw"
              label="New Password"
              autoComplete="current-password"
              value={password}
              disabled={busy}
              invalid={Boolean(problems.password)}
              describedBy={describedBy(problems.password && "cp-npw-err")}
              onChange={setPassword}
            />
            <FieldError id="cp-npw-err" message={problems.password} />
          </div>
          <div className="check">
            <input
              type="checkbox"
              id="cp-diff"
              checked={different}
              disabled={busy}
              aria-describedby={problems.smtpPassword ? "cp-diff-err" : "cp-diff-help"}
              onChange={(e) => {
                setDifferent(e.target.checked);
                if (!e.target.checked) setSmtpPassword("");
              }}
            />
            <label htmlFor="cp-diff">Use A Different Password For Sending</label>
            {problems.smtpPassword ? (
              <FieldError id="cp-diff-err" message={problems.smtpPassword} />
            ) : (
              <p className="help" id="cp-diff-help">
                Only if your mail server uses a separate password for sending.
              </p>
            )}
          </div>
          {different && (
            <div className="field">
              <label htmlFor="cp-opw">Outgoing Password</label>
              <SecretInput
                id="cp-opw"
                label="Outgoing Password"
                autoComplete="off"
                value={smtpPassword}
                disabled={busy}
                invalid={Boolean(problems.smtpPassword)}
                describedBy={describedBy(problems.smtpPassword && "cp-diff-err")}
                onChange={setSmtpPassword}
              />
            </div>
          )}
          {problems.server && (
            <div className="callout bad" role="alert">
              <Icon name={problems.server.icon} />
              <div>
                <p>
                  <strong>{problems.server.title}</strong> {problems.server.text}
                </p>
              </div>
            </div>
          )}
          {problems.general && (
            <div className="callout bad" role="alert">
              <Icon name="alert" />
              <div>
                <p>{problems.general}</p>
              </div>
            </div>
          )}
          <p className="help">Saved in Windows Credential Manager in place of the old one.</p>
        </div>
        {busy && (
          <p className="dlg-meta" role="status">
            <Icon name="loader" size="sm" className="spin" />
            <span>Signing in to {host}, then checking that it can send.</span>
          </p>
        )}
        {failed && !busy && (
          <p className="dlg-meta" role="status">
            <Icon name="info" size="sm" />
            <span>Nothing was changed. The saved password stays as it was.</span>
          </p>
        )}
        <div className="acts">
          <button type="button" className="btn btn-secondary" disabled={busy} onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="btn btn-primary" disabled={busy}>
            {busy ? (
              <>
                <Icon name="loader" size="sm" className="spin" />
                Checking The Mail Server…
              </>
            ) : (
              "Save And Check"
            )}
          </button>
        </div>
      </form>
    </Modal>
  );
}
