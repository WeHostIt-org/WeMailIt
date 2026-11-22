/**
 * The fields of the account form (design/mockups/desktop-accounts.html, views 2 and 3):
 * Your Name, Email Address with Detect Settings, Password, and the server settings. The
 * same fields, order and labels in Add Account and in the desktop First Time Setup.
 */

import type { ReactNode } from "react";

import { describedBy } from "../setup/aria.ts";
import { FieldError, Result, SecretInput } from "../setup/controls.tsx";
import { SECURITY_OPTIONS } from "../setup/web/model.ts";
import { Icon } from "../ui/Icon.tsx";
import type { AccountDraft, DetectState, FormProblems } from "./accountForm.ts";

interface AccountFieldsProps {
  /** Prefix of the field ids, for example "d" gives "d-name", "d-email". */
  idPrefix: string;
  draft: AccountDraft;
  onChange: (patch: Partial<AccountDraft>) => void;
  problems: FormProblems;
  /** The password help line: where the password is kept. */
  passwordHelp: string;
  /**
   * The Outgoing Password help line (the field is shown after the outgoing server refused
   * the mailbox password).
   */
  outgoingHelp?: string | undefined;
  /** Detect Settings: the button (or an inert one) and what it found. */
  detect: { state: DetectState; onDetect: () => void } | { inert: ReactNode };
  /** A check is running: the fields are locked. */
  busy: boolean;
}

function DetectedTable({ host }: { host: string }) {
  return (
    <div className="detected">
      <div className="detected-head">
        <Icon name="checkCircle" />
        <strong>Mailcow Server Detected</strong>
        <span className="detected-head__spacer" />
        <span className="detected-head__src">
          Found at {host}. Checked when you add the account.
        </span>
      </div>
      <table className="endpoints">
        <thead>
          <tr>
            <th scope="col">Service</th>
            <th scope="col">Address</th>
            <th scope="col">Security</th>
          </tr>
        </thead>
        <tbody>
          <tr>
            <td className="svc">
              <span className="ok-dot" />
              IMAP
            </td>
            <td className="addr">{host}:993</td>
            <td className="sec">TLS</td>
          </tr>
          <tr>
            <td className="svc">
              <span className="ok-dot" />
              SMTP
            </td>
            <td className="addr">{host}:587</td>
            <td className="sec">STARTTLS</td>
          </tr>
        </tbody>
      </table>
    </div>
  );
}

function ServerCallout({
  id,
  problem,
}: {
  id: string;
  problem: NonNullable<FormProblems["server"]>;
}) {
  const [first, ...rest] = problem.text.paragraphs;
  return (
    <div className="callout bad span-all" id={id} role="alert">
      <Icon name={problem.text.icon} />
      <div>
        <p>
          <strong>{problem.text.title}</strong> {first}
        </p>
        {rest.map((p) => (
          <p key={p}>{p}</p>
        ))}
      </div>
    </div>
  );
}

export function AccountFields({
  idPrefix: p,
  draft: d,
  onChange,
  problems,
  passwordHelp,
  outgoingHelp = "Only for sending. Also stored in Windows Credential Manager.",
  detect,
  busy,
}: AccountFieldsProps) {
  const id = (name: string) => `${p}-${name}`;
  const serverErrId = id("server-err");
  const imapProblem = problems.server?.where === "imap" ? problems.server : undefined;
  const smtpProblem = problems.server?.where === "smtp" ? problems.server : undefined;
  const state = "state" in detect ? detect.state : null;

  let status: ReactNode = null;
  if (state?.kind === "busy")
    status = <Result tone="busy">Looking up settings for {state.email}…</Result>;
  else if (state?.kind === "notFound")
    status = (
      <Result tone="bad">
        <strong>No Settings Found.</strong> WeMailIt tried the usual Mailcow layout for{" "}
        {state.domain} and found no mail server there. Enter the settings below.
      </Result>
    );
  else if (state?.kind === "failed") status = <Result tone="bad">{state.message}</Result>;
  else if (state?.kind === "found") status = <DetectedTable host={state.host} />;

  return (
    <>
      <div className="field narrow">
        <label htmlFor={id("name")}>Your Name</label>
        <input
          className="input"
          id={id("name")}
          type="text"
          autoComplete="name"
          value={d.name}
          disabled={busy}
          aria-invalid={Boolean(problems.name)}
          aria-describedby={describedBy(problems.name && id("name-err"), id("name-help"))}
          onChange={(e) => {
            onChange({ name: e.target.value });
          }}
        />
        <FieldError id={id("name-err")} message={problems.name} />
        <p className="help" id={id("name-help")}>
          Shown to people who receive your mail.
        </p>
      </div>
      <div className="field">
        <label htmlFor={id("email")}>Email Address</label>
        <div className="input-row input-row--wide">
          <input
            className="input"
            id={id("email")}
            type="email"
            autoComplete="username"
            spellCheck={false}
            placeholder="name@example.com"
            value={d.email}
            disabled={busy}
            aria-invalid={Boolean(problems.email)}
            aria-describedby={describedBy(problems.email && id("email-err"))}
            onChange={(e) => {
              onChange({ email: e.target.value });
            }}
          />
          {"inert" in detect ? (
            detect.inert
          ) : (
            <button
              type="button"
              className="btn btn-secondary"
              disabled={busy || state?.kind === "busy"}
              onClick={detect.onDetect}
            >
              <Icon name="wand" size="sm" />
              Detect Settings
            </button>
          )}
        </div>
        <FieldError id={id("email-err")} message={problems.email} />
      </div>
      <div role="status" aria-live="polite" hidden={status === null}>
        {status}
      </div>
      <div className="field narrow">
        <label htmlFor={id("password")}>Password</label>
        <SecretInput
          id={id("password")}
          label="Password"
          autoComplete="current-password"
          value={d.password}
          disabled={busy}
          invalid={Boolean(problems.password)}
          describedBy={describedBy(problems.password && id("password-err"), id("password-help"))}
          onChange={(password) => {
            onChange({ password });
          }}
        />
        <FieldError id={id("password-err")} message={problems.password} />
        <p className="help" id={id("password-help")}>
          {passwordHelp}
        </p>
      </div>
      {d.outgoing && (
        <div className="field narrow">
          <label htmlFor={id("outgoing-password")}>Outgoing Password</label>
          <SecretInput
            id={id("outgoing-password")}
            label="Outgoing Password"
            autoComplete="off"
            value={d.smtpPassword}
            disabled={busy}
            invalid={Boolean(problems.smtpPassword)}
            describedBy={describedBy(
              problems.smtpPassword && id("outgoing-password-err"),
              id("outgoing-password-help"),
            )}
            onChange={(smtpPassword) => {
              onChange({ smtpPassword });
            }}
          />
          <FieldError id={id("outgoing-password-err")} message={problems.smtpPassword} />
          <p className="help" id={id("outgoing-password-help")}>
            {outgoingHelp}
          </p>
        </div>
      )}
      <div>
        <button
          type="button"
          className="link-btn"
          aria-expanded={d.manual}
          aria-controls={id("manual")}
          disabled={busy}
          onClick={() => {
            onChange({ manual: !d.manual });
          }}
        >
          Enter Settings Manually
        </button>
      </div>
      {d.manual && (
        <div className="server-block" id={id("manual")}>
          <div className="fields two">
            <p className="sub-head in-grid span-all">Incoming Mail</p>
            <div className="field">
              <label htmlFor={id("imap")}>IMAP Host</label>
              <input
                className="input mono"
                id={id("imap")}
                type="text"
                placeholder="imap.example.org"
                spellCheck={false}
                autoComplete="off"
                value={d.imapHost}
                disabled={busy}
                aria-invalid={Boolean(problems.imapHost ?? imapProblem)}
                aria-describedby={describedBy(
                  problems.imapHost && id("imap-err"),
                  imapProblem && serverErrId,
                )}
                onChange={(e) => {
                  onChange({ imapHost: e.target.value });
                }}
              />
              <FieldError id={id("imap-err")} message={problems.imapHost} />
            </div>
            <div className="field">
              <label htmlFor={id("imap-sec")}>IMAP Port And Security</label>
              <select
                className="select"
                id={id("imap-sec")}
                value={d.imapSecurity}
                disabled={busy}
                onChange={(e) => {
                  const v = SECURITY_OPTIONS.imap.find((o) => o.value === e.target.value);
                  if (v) onChange({ imapSecurity: v.value });
                }}
              >
                {SECURITY_OPTIONS.imap.map((o) => (
                  <option key={o.value} value={o.value}>
                    {o.label}
                  </option>
                ))}
              </select>
            </div>
            {imapProblem && <ServerCallout id={serverErrId} problem={imapProblem} />}
            <p className="sub-head in-grid span-all">Outgoing Mail</p>
            <div className="field">
              <label htmlFor={id("smtp")}>SMTP Host</label>
              <input
                className="input mono"
                id={id("smtp")}
                type="text"
                placeholder="smtp.example.org"
                spellCheck={false}
                autoComplete="off"
                value={d.smtpHost}
                disabled={busy}
                aria-invalid={Boolean(problems.smtpHost ?? smtpProblem)}
                aria-describedby={describedBy(
                  problems.smtpHost && id("smtp-err"),
                  smtpProblem && serverErrId,
                )}
                onChange={(e) => {
                  onChange({ smtpHost: e.target.value });
                }}
              />
              <FieldError id={id("smtp-err")} message={problems.smtpHost} />
            </div>
            <div className="field">
              <label htmlFor={id("smtp-sec")}>SMTP Port And Security</label>
              <select
                className="select"
                id={id("smtp-sec")}
                value={d.smtpSecurity}
                disabled={busy}
                onChange={(e) => {
                  const v = SECURITY_OPTIONS.smtp.find((o) => o.value === e.target.value);
                  if (v) onChange({ smtpSecurity: v.value });
                }}
              >
                {SECURITY_OPTIONS.smtp.map((o) => (
                  <option key={o.value} value={o.value}>
                    {o.label}
                  </option>
                ))}
              </select>
            </div>
            {smtpProblem && <ServerCallout id={serverErrId} problem={smtpProblem} />}
            <p className="help span-all">
              Connections without TLS or STARTTLS are not offered. The server's certificate is
              always checked.
            </p>
          </div>
        </div>
      )}
      {problems.wait && (
        <div className="callout warn" role="alert">
          <Icon name="alert" />
          <div>
            <p>
              <strong>The Mail Server Is Asking WeMailIt To Wait.</strong> {problems.wait}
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
    </>
  );
}
