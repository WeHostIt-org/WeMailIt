/**
 * Server Settings (design/mockups/desktop-accounts.html, view 5): the incoming and
 * outgoing host, port and security of an account. Save And Check signs in to the new
 * servers with the saved passwords (nothing is sent) before saving them.
 *
 * The same IMAP host name counts as the same server: changing only the port or security,
 * or only the outgoing server, keeps the downloaded mail. A new IMAP host asks first
 * ("Changing The Incoming Server Removes Downloaded Mail For This Account"), then checks;
 * the downloaded mail is removed only after the check worked.
 *
 * Filters (ManageSieve): the account's own filter host and port, empty for the default
 * (the IMAP host on 4190). It is saved without a check (nothing is contacted); a new
 * host is confirmed in the desktop app's own dialog first, because the saved password
 * will be sent there. The same connection rules as for the mail servers apply.
 */

import { useEffect, useRef, useState, type SubmitEvent } from "react";

import {
  AccountError,
  type DesktopAccount,
  type DesktopAccountsClient,
  type Endpoint,
  type FilterServer,
} from "../api/tauriAccounts.ts";
import { describedBy } from "../setup/aria.ts";
import { FieldError } from "../setup/controls.tsx";
import { normaliseHost, SECURITY_OPTIONS } from "../setup/web/model.ts";
import { useFocusRequest } from "../ui/focusRequest.ts";
import { Icon, type IconName } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { CONNECT_CODES, portLabel, serverProblem, type ServerProblemText } from "./text.ts";

interface ServerSettingsDialogProps {
  client: DesktopAccountsClient;
  account: DesktopAccount;
  onClose: () => void;
  /** Saved; `mailRemoved` when the IMAP host changed. */
  onSaved: (account: DesktopAccount, mailRemoved: boolean) => void;
  /** The saved password was refused: Change Password instead. */
  onChangePassword: (account: DesktopAccount) => void;
}

interface Problems {
  imapHost?: string;
  smtpHost?: string;
  filterHost?: string;
  filterPort?: string;
  /** A connection problem, under the incoming or the outgoing server. */
  server?: { where: "imap" | "smtp"; text: ServerProblemText };
  /** The saved password was refused (incoming or sending). */
  savedPassword?: string;
  /** The mail server asked to wait. */
  wait?: string;
  general?: string;
}

/** A port and security as a select value: "993-tls". */
function optionValue(e: Pick<Endpoint, "port" | "security">): string {
  return `${String(e.port)}-${e.security}`;
}

/**
 * The select's options: the two standard ones, and the account's own when it uses another
 * port (so opening the dialog changes nothing by itself).
 */
function options(
  standard: readonly { value: string; label: string }[],
  current: Endpoint,
): { value: string; label: string }[] {
  const list = standard.map((o) => ({ value: o.value, label: o.label }));
  const value = optionValue(current);
  if (!list.some((o) => o.value === value)) list.push({ value, label: portLabel(current) });
  return list;
}

function parseOption(value: string): Pick<Endpoint, "port" | "security"> | null {
  const m = /^(\d{1,5})-(tls|starttls)$/.exec(value);
  if (!m?.[1] || !m[2]) return null;
  return { port: Number(m[1]), security: m[2] === "tls" ? "tls" : "starttls" };
}

/** The host as the desktop app compares it: no scheme, no trailing dot, lower case. */
function sameHost(a: string, b: string): boolean {
  const n = (v: string) => normaliseHost(v).replace(/\.$/, "").toLowerCase();
  return n(a) === n(b);
}

function problemsOf(err: unknown, used: { imap: Endpoint; smtp: Endpoint }): Problems {
  if (!(err instanceof AccountError)) return { general: "The desktop app did not answer." };
  const p: Problems = {};
  for (const f of err.fields) {
    if (f.field === "imap.host" || f.field === "smtp.host") {
      const where = f.field === "imap.host" ? "imap" : "smtp";
      if (CONNECT_CODES.has(f.code))
        p.server = { where, text: serverProblem(f.code, used[where], f.message) };
      else if (where === "imap") p.imapHost = f.message;
      else p.smtpHost = f.message;
    } else if (f.field === "server.port") p.filterPort = f.message;
    else if (f.field.startsWith("server")) p.filterHost = f.message;
    else if (f.field.startsWith("imap")) p.imapHost = f.message;
    else if (f.field.startsWith("smtp.")) p.smtpHost = f.message;
    else if (f.code === "saved_rejected") p.savedPassword = f.message;
    else if (f.field === "form") p.wait = f.message;
  }
  if (Object.keys(p).length === 0)
    p.general =
      err.status === 409 && err.code === "conflict"
        ? "The new filter server was not confirmed, so nothing was changed for it."
        : err.message;
  return p;
}

/** The default filter port (ManageSieve). */
const SIEVE_PORT = 4190;

/**
 * The filter server typed in: null for the default (empty host, or the IMAP host on
 * 4190), "bad" for a port that is not a whole number from 1 to 65535.
 */
function filterServerOf(host: string, port: string, imapHost: string): FilterServer | null | "bad" {
  const h = normaliseHost(host);
  const text = port.trim();
  const n = text === "" ? SIEVE_PORT : /^\d{1,5}$/.test(text) ? Number(text) : NaN;
  if (!Number.isInteger(n) || n < 1 || n > 65535) return "bad";
  if ((h === "" || sameHost(h, imapHost)) && n === SIEVE_PORT) return null;
  return { host: h === "" ? normaliseHost(imapHost) : h, port: n };
}

function sameFilterServer(a: FilterServer | null, b: FilterServer | null): boolean {
  if (a === null || b === null) return a === b;
  return a.port === b.port && sameHost(a.host, b.host);
}

function Callout({
  id,
  icon,
  title,
  paragraphs,
}: {
  id?: string;
  icon: IconName;
  title: string;
  paragraphs: string[];
}) {
  const [first, ...rest] = paragraphs;
  return (
    <div className="callout bad span-all" id={id} role="alert">
      <Icon name={icon} />
      <div>
        <p>
          <strong>{title}</strong> {first}
        </p>
        {rest.map((t) => (
          <p key={t}>{t}</p>
        ))}
      </div>
    </div>
  );
}

const CONFIRM_ITEMS: { icon: IconName; text: string; keep?: boolean }[] = [
  { icon: "trash", text: "The mail downloaded to this computer for this account is removed." },
  {
    icon: "refresh",
    text: "It is downloaded again from the new server the next time you press Send And Receive.",
  },
  { icon: "check", text: "Nothing is deleted on either mail server.", keep: true },
  {
    icon: "check",
    text: "WeMailIt checks the new server first. If the check fails, nothing changes.",
    keep: true,
  },
];

export function ServerSettingsDialog({
  client,
  account,
  onClose,
  onSaved,
  onChangePassword,
}: ServerSettingsDialogProps) {
  const [imapHost, setImapHost] = useState(account.imap.host);
  const [imapOption, setImapOption] = useState(optionValue(account.imap));
  const [smtpHost, setSmtpHost] = useState(account.smtp.host);
  const [smtpOption, setSmtpOption] = useState(optionValue(account.smtp));
  const saved = account.filterServer ?? null;
  const [filterHost, setFilterHost] = useState(saved?.host ?? "");
  const [filterPort, setFilterPort] = useState(String(saved?.port ?? SIEVE_PORT));
  const filters = client.setFilterServer !== undefined;
  const [step, setStep] = useState<"edit" | "confirm">("edit");
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [problems, setProblems] = useState<Problems>({});
  // Kept until the field is shown, enabled and focused (the fields are disabled while
  // checking, and the edit step comes back after the confirm step).
  const askFocus = useFocusRequest();
  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  const endpoints = (): { imap: Endpoint; smtp: Endpoint } | null => {
    const imap = parseOption(imapOption);
    const smtp = parseOption(smtpOption);
    if (!imap || !smtp) return null;
    return {
      imap: { host: normaliseHost(imapHost), ...imap },
      smtp: { host: normaliseHost(smtpHost), ...smtp },
    };
  };

  const check = () => {
    const used = endpoints();
    if (!used) return;
    setStep("edit");
    setProblems({});
    setFailed(false);
    setBusy(true);
    askFocus("ss-title");
    const wanted = filters ? filterServerOf(filterHost, filterPort, used.imap.host) : saved;
    const setFilter = client.setFilterServer?.bind(client);
    const filterChange =
      wanted !== "bad" && !sameFilterServer(wanted, saved) && setFilter ? setFilter : null;
    const serversChanged =
      !sameHost(used.imap.host, account.imap.host) ||
      optionValue(used.imap) !== optionValue(account.imap) ||
      !sameHost(used.smtp.host, account.smtp.host) ||
      optionValue(used.smtp) !== optionValue(account.smtp);
    // Only the filter server changed: it is saved without checking the mail servers.
    const servers: Promise<{ account: DesktopAccount; mailRemoved: boolean }> =
      serversChanged || !filterChange
        ? client.updateServers(account.id, used.imap, used.smtp)
        : Promise.resolve({ account, mailRemoved: false });
    servers
      .then(async (done) =>
        filterChange && wanted !== "bad"
          ? { account: await filterChange(account.id, wanted), mailRemoved: done.mailRemoved }
          : done,
      )
      .then(
        (done) => {
          if (alive.current) onSaved(done.account, done.mailRemoved);
        },
        (err: unknown) => {
          if (!alive.current) return;
          const shown = problemsOf(err, used);
          setBusy(false);
          setFailed(true);
          setProblems(shown);
          askFocus(
            shown.imapHost || shown.server?.where === "imap"
              ? "ss-imap"
              : shown.smtpHost || shown.server?.where === "smtp"
                ? "ss-smtp"
                : shown.filterHost
                  ? "ss-sieve"
                  : shown.filterPort
                    ? "ss-sieve-port"
                    : null,
          );
        },
      );
  };

  const submit = (e: SubmitEvent) => {
    e.preventDefault();
    if (busy) return;
    const found: Problems = {};
    if (!normaliseHost(imapHost)) found.imapHost = "Enter the IMAP host name.";
    if (!normaliseHost(smtpHost)) found.smtpHost = "Enter the SMTP host name.";
    if (filters && filterServerOf(filterHost, filterPort, imapHost) === "bad")
      found.filterPort = "Enter a port from 1 to 65535.";
    if (found.imapHost || found.smtpHost || found.filterPort) {
      setProblems(found);
      askFocus(found.imapHost ? "ss-imap" : found.smtpHost ? "ss-smtp" : "ss-sieve-port");
      return;
    }
    if (!sameHost(imapHost, account.imap.host)) {
      setStep("confirm");
      return;
    }
    check();
  };

  if (step === "confirm") {
    return (
      <Modal
        titleId="ss-confirm-title"
        role="alertdialog"
        onClose={() => {
          // Back to Server Settings, the new host still typed in, unsaved.
          setStep("edit");
        }}
      >
        <h2 className="dlg-title" id="ss-confirm-title" tabIndex={-1}>
          Changing The Incoming Server Removes Downloaded Mail For This Account
        </h2>
        <p className="dlg-text">
          The IMAP host for <b>{account.email}</b> changes from <b>{account.imap.host}</b> to{" "}
          <b>{normaliseHost(imapHost)}</b>.
        </p>
        <ul className="dlg-list">
          {CONFIRM_ITEMS.map((item) => (
            <li key={item.text} className={item.keep ? "keep" : undefined}>
              <Icon name={item.icon} size="sm" />
              <span>{item.text}</span>
            </li>
          ))}
        </ul>
        <div className="acts">
          <button
            type="button"
            className="btn btn-secondary"
            data-autofocus
            onClick={() => {
              setStep("edit");
            }}
          >
            Cancel
          </button>
          <button type="button" className="btn btn-danger" onClick={check}>
            Change Server And Check
          </button>
        </div>
      </Modal>
    );
  }

  const imapProblem = problems.server?.where === "imap" ? problems.server : undefined;
  const smtpProblem = problems.server?.where === "smtp" ? problems.server : undefined;
  const shownImap = normaliseHost(imapHost) || account.imap.host;
  const shownSmtp = normaliseHost(smtpHost) || account.smtp.host;

  return (
    <Modal titleId="ss-title" wide onClose={busy ? () => undefined : onClose}>
      <h2 className="dlg-title" id="ss-title" tabIndex={-1}>
        Server Settings
      </h2>
      <p className="dlg-text">
        For <b>{account.email}</b>. WeMailIt checks the servers with the saved password before
        saving.
      </p>
      <form noValidate onSubmit={submit} aria-busy={busy}>
        <div className="dlg-body">
          <div className="fields two">
            <p className="sub-head in-grid span-all">Incoming Mail</p>
            <div className="field">
              <label htmlFor="ss-imap">IMAP Host</label>
              <input
                className="input mono"
                id="ss-imap"
                type="text"
                spellCheck={false}
                autoComplete="off"
                value={imapHost}
                disabled={busy}
                aria-invalid={Boolean(problems.imapHost ?? imapProblem)}
                aria-describedby={describedBy(
                  problems.imapHost && "ss-imap-err",
                  imapProblem && "ss-server-err",
                )}
                onChange={(e) => {
                  setImapHost(e.target.value);
                }}
              />
              <FieldError id="ss-imap-err" message={problems.imapHost} />
            </div>
            <div className="field">
              <label htmlFor="ss-imap-sec">IMAP Port And Security</label>
              <select
                className="select"
                id="ss-imap-sec"
                value={imapOption}
                disabled={busy}
                onChange={(e) => {
                  setImapOption(e.target.value);
                }}
              >
                {options(SECURITY_OPTIONS.imap, account.imap).map((o) => (
                  <option key={o.value} value={o.value}>
                    {o.label}
                  </option>
                ))}
              </select>
            </div>
            {imapProblem && (
              <Callout
                id="ss-server-err"
                icon={imapProblem.text.icon}
                title={imapProblem.text.title}
                paragraphs={imapProblem.text.paragraphs}
              />
            )}
            <p className="sub-head in-grid span-all">Outgoing Mail</p>
            <div className="field">
              <label htmlFor="ss-smtp">SMTP Host</label>
              <input
                className="input mono"
                id="ss-smtp"
                type="text"
                spellCheck={false}
                autoComplete="off"
                value={smtpHost}
                disabled={busy}
                aria-invalid={Boolean(problems.smtpHost ?? smtpProblem)}
                aria-describedby={describedBy(
                  problems.smtpHost && "ss-smtp-err",
                  smtpProblem && "ss-server-err",
                )}
                onChange={(e) => {
                  setSmtpHost(e.target.value);
                }}
              />
              <FieldError id="ss-smtp-err" message={problems.smtpHost} />
            </div>
            <div className="field">
              <label htmlFor="ss-smtp-sec">SMTP Port And Security</label>
              <select
                className="select"
                id="ss-smtp-sec"
                value={smtpOption}
                disabled={busy}
                onChange={(e) => {
                  setSmtpOption(e.target.value);
                }}
              >
                {options(SECURITY_OPTIONS.smtp, account.smtp).map((o) => (
                  <option key={o.value} value={o.value}>
                    {o.label}
                  </option>
                ))}
              </select>
            </div>
            {smtpProblem && (
              <Callout
                id="ss-server-err"
                icon={smtpProblem.text.icon}
                title={smtpProblem.text.title}
                paragraphs={smtpProblem.text.paragraphs}
              />
            )}
            {filters && (
              <>
                <p className="sub-head in-grid span-all">Filters (ManageSieve)</p>
                <div className="field">
                  <label htmlFor="ss-sieve">Filter Host</label>
                  <input
                    className="input mono"
                    id="ss-sieve"
                    type="text"
                    spellCheck={false}
                    autoComplete="off"
                    placeholder={normaliseHost(imapHost) || account.imap.host}
                    value={filterHost}
                    disabled={busy}
                    aria-invalid={Boolean(problems.filterHost)}
                    aria-describedby={describedBy(
                      "ss-sieve-help",
                      problems.filterHost && "ss-sieve-err",
                    )}
                    onChange={(e) => {
                      setFilterHost(e.target.value);
                    }}
                  />
                  <FieldError id="ss-sieve-err" message={problems.filterHost} />
                </div>
                <div className="field">
                  <label htmlFor="ss-sieve-port">Filter Port (STARTTLS)</label>
                  <input
                    className="input mono"
                    id="ss-sieve-port"
                    type="text"
                    inputMode="numeric"
                    autoComplete="off"
                    value={filterPort}
                    disabled={busy}
                    aria-invalid={Boolean(problems.filterPort)}
                    aria-describedby={describedBy(problems.filterPort && "ss-sieve-port-err")}
                    onChange={(e) => {
                      setFilterPort(e.target.value);
                    }}
                  />
                  <FieldError id="ss-sieve-port-err" message={problems.filterPort} />
                </div>
                <p className="help span-all" id="ss-sieve-help">
                  Where Settings → Filters reads and saves your rules. Empty: the IMAP host on port
                  4190. Your saved mail password is used there, so a new host asks you to confirm it
                  first. It is not checked when you save. A new IMAP host sets this back to the
                  default (the new IMAP host on 4190).
                </p>
              </>
            )}
            <p className="help span-all">
              Connections without TLS or STARTTLS are not offered. The server's certificate is
              always checked.
            </p>
          </div>
          {problems.savedPassword && (
            <div className="callout warn" role="alert">
              <Icon name="key" />
              <div>
                <p>
                  <strong>{problems.savedPassword}</strong>
                </p>
                <p>
                  <button
                    type="button"
                    className="btn btn-primary"
                    onClick={() => {
                      onChangePassword(account);
                    }}
                  >
                    <Icon name="key" size="sm" />
                    Change Password
                  </button>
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
          <div className="callout">
            <Icon name="info" />
            <div>
              <p>
                The mail already downloaded for this account is kept only if the incoming server
                stays the same. Changing the IMAP host removes it from this computer; it is
                downloaded again on the next Sync.
              </p>
            </div>
          </div>
        </div>
        {busy && (
          <p className="dlg-meta" role="status">
            <Icon name="loader" size="sm" className="spin" />
            <span>
              Signing in to {shownImap}, then checking {shownSmtp}.
            </span>
          </p>
        )}
        {failed && !busy && (
          <p className="dlg-meta" role="status">
            <Icon name="info" size="sm" />
            <span>Nothing was changed. The downloaded mail is still here.</span>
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
