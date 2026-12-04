/**
 * The fields of the account form (design/mockups/desktop-accounts.html, views 2 and 3):
 * Your Name, Email Address with Detect Settings, Password, and the server settings. The
 * same fields, order and labels in Add Account and in the desktop First Time Setup.
 */

import type { ReactNode } from "react";

import { emailDomain, lookingUpText, stoppedText, type LookupConfirm } from "../api/lookup.ts";
import { describedBy } from "../setup/aria.ts";
import { FieldError, Result, SecretInput } from "../setup/controls.tsx";
import { SECURITY_OPTIONS } from "../setup/web/model.ts";
import { Icon } from "../ui/Icon.tsx";
import type { AccountDraft, DetectState, FormProblems } from "./accountForm.ts";
import { FoundBox, TriedList } from "./LookedUp.tsx";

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
  detect: DetectControls | { inert: ReactNode };
  /** A check is running: the fields are locked. */
  busy: boolean;
}

/** Detect Settings and what it found (`useAccountForm`). */
export interface DetectControls {
  state: DetectState;
  onDetect: () => void;
  /** Stop (D10). */
  onStop?: (() => void) | undefined;
  onConfirm?: ((patch: Partial<LookupConfirm>) => void) | undefined;
  onUse?: (() => void) | undefined;
}

function DetectedTable({ host, domain }: { host: string; domain: string | null }) {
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
      {domain !== null && (
        <p className="detected-src">
          {domain} publishes no mail settings, so WeMailIt tried the usual Mailcow layout at{" "}
          <strong>{host}</strong>.
        </p>
      )}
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
  lookedUpFrom,
}: {
  id: string;
  problem: NonNullable<FormProblems["server"]>;
  /** D12: the settings came from this host. */
  lookedUpFrom: string | null;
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
        {lookedUpFrom !== null && (
          <p>
            These settings were published by {lookedUpFrom} and may be out of date. Check them with
            your mail provider.
          </p>
        )}
      </div>
    </div>
  );
}

/**
 * D5, Changed By You: after Use These Settings a server setting was changed. The found
 * table, its ticks and its "published by" are gone (design/mockups/account-setup-from-address.html).
 */
export function ChangedByYou({ from }: { from: string }) {
  return (
    <div className="result busy">
      <Icon name="pen" size="sm" />
      <div>
        Settings changed by you. They were found at {from}; WeMailIt checks them when you add the
        account.
      </div>
    </div>
  );
}

/** What Detect Settings shows in the status region. */
function DetectStatus({
  idPrefix,
  detect,
  busy,
}: {
  idPrefix: string;
  detect: DetectControls;
  busy: boolean;
}): ReactNode {
  const state = detect.state;
  switch (state.kind) {
    case "idle":
      return null;
    case "busy":
      return (
        <Result tone="busy">
          {state.step === "lookup"
            ? lookingUpText(state.domain)
            : `Trying the usual Mailcow layout at mail.${state.domain}…`}
        </Result>
      );
    case "failed":
      return (
        <Result tone="bad">
          <strong>{state.title}</strong> {state.message}
        </Result>
      );
    case "changed":
      // D5: the found box is gone; the settings below are the person's own now.
      return <ChangedByYou from={state.from} />;
    case "found":
      return <DetectedTable host={state.host} domain={state.lookup ? state.lookup.domain : null} />;
    case "notFound":
      return state.lookup ? (
        <Result tone="bad">
          <strong>No Settings Found.</strong> {state.domain} publishes no mail settings, and no
          Mailcow server answered at mail.{state.domain}. Enter the settings below; your mail
          provider can tell you what they are.
          <TriedList
            domain={state.lookup.domain}
            tried={state.lookup.tried}
            extra={[[`mail.${state.domain}`, "no mail server answered"]]}
          />
        </Result>
      ) : (
        <Result tone="bad">
          <strong>No Settings Found.</strong> WeMailIt tried the usual Mailcow layout for{" "}
          {state.domain} and found no mail server there. Enter the settings below.
        </Result>
      );
    case "notUsable": {
      const text = stoppedText(state.lookup);
      return (
        <Result tone="bad">
          <strong>{text?.title ?? "Settings Not Used."}</strong> {text?.text}
          <TriedList domain={state.lookup.domain} tried={state.lookup.tried} />
        </Result>
      );
    }
    case "lookedUp":
      return (
        <FoundBox
          idPrefix={idPrefix}
          lookup={state.lookup}
          confirm={state.confirm}
          onConfirm={detect.onConfirm ?? (() => undefined)}
          onUse={detect.onUse ?? (() => undefined)}
          used={state.used}
          passwordNote="WeMailIt sends your password to these servers when you add the account."
          disabled={busy}
        />
      );
  }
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
  const status: ReactNode =
    "state" in detect ? <DetectStatus idPrefix={p} detect={detect} busy={busy} /> : null;
  const emailDomainName = emailDomain(d.email);
  const usedLookup = state?.kind === "lookedUp" && state.used;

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
            aria-describedby={describedBy(
              problems.email && id("email-err"),
              "state" in detect && id("email-help"),
            )}
            onChange={(e) => {
              onChange({ email: e.target.value });
            }}
            onKeyDown={(e) => {
              if ("state" in detect && e.key === "Enter") {
                e.preventDefault();
                if (!busy && state?.kind !== "busy") detect.onDetect();
              }
            }}
          />
          {"inert" in detect ? (
            detect.inert
          ) : (
            <>
              <button
                type="button"
                className="btn btn-secondary"
                id={id("detect")}
                disabled={busy || state?.kind === "busy"}
                onClick={detect.onDetect}
              >
                <Icon name="wand" size="sm" />
                Detect Settings
              </button>
              {state?.kind === "busy" && detect.onStop && (
                <button type="button" className="btn btn-ghost" onClick={detect.onStop}>
                  <Icon name="x" size="sm" />
                  Stop
                </button>
              )}
            </>
          )}
        </div>
        <FieldError id={id("email-err")} message={problems.email} />
        {"state" in detect && (
          <p className="help" id={id("email-help")}>
            Detect Settings asks your mail domain
            {emailDomainName ? ` (${emailDomainName})` : ""} for its settings. Your address is sent
            to that domain only, never your password.
          </p>
        )}
      </div>
      <div role="status" aria-live="polite" hidden={status === null || state?.kind === "idle"}>
        {status}
      </div>
      {problems.lookup && (
        <div className="callout bad" role="alert" id={id("lookup-err")}>
          <Icon name="alert" />
          <div>
            <p>{problems.lookup}</p>
          </div>
        </div>
      )}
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
          {usedLookup || state?.kind === "changed"
            ? "Change Settings"
            : d.lookedUp !== null
              ? "Server Settings"
              : "Enter Settings Manually"}
        </button>
      </div>
      {usedLookup && d.manual && d.lookedUp !== null && (
        <Result tone="info">
          Settings found at {d.lookedUp.from}; anything you change below is used instead. WeMailIt
          checks them when you add the account.
        </Result>
      )}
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
            {imapProblem && (
              <ServerCallout
                id={serverErrId}
                problem={imapProblem}
                lookedUpFrom={d.lookedUp?.from ?? null}
              />
            )}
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
            {smtpProblem && (
              <ServerCallout
                id={serverErrId}
                problem={smtpProblem}
                lookedUpFrom={d.lookedUp?.from ?? null}
              />
            )}
            <div className="field span-all">
              <label htmlFor={id("login")}>Login Name</label>
              <input
                className="input mono"
                id={id("login")}
                type="text"
                placeholder={d.email.trim() || "name@example.com"}
                spellCheck={false}
                autoComplete="off"
                value={d.username}
                disabled={busy}
                aria-invalid={Boolean(problems.username)}
                aria-describedby={describedBy(
                  problems.username && id("login-err"),
                  id("login-help"),
                )}
                onChange={(e) => {
                  onChange({ username: e.target.value });
                }}
              />
              <FieldError id={id("login-err")} message={problems.username} />
              <p className="help" id={id("login-help")}>
                Leave empty to sign in with your email address.
              </p>
            </div>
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
