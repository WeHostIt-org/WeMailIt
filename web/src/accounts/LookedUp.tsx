/**
 * Account setup from an email address (design/mockups/account-setup-from-address.html):
 * the Settings Found box and What WeMailIt Tried, shared by the desktop's account form and
 * the web setup's Use A Different Mail Server.
 *
 * Settings found are a suggestion. Nothing signs in to them (nor are they filled in) until
 * the person has seen both host names in full, in ASCII (no part emphasised: who owns a
 * name is not guessed), and pressed Use These Settings. Servers outside the address's domain, and on the
 * desktop servers on a private network, each need a separate, deliberate tick first; the
 * wording is stronger when the settings came from the domain's web site rather than from
 * `autoconfig.<domain>`.
 */

import {
  confirmed,
  confirmsNeeded,
  loginsDiffer,
  problemText,
  sourceHost,
  suggestedLogin,
  triedAddress,
  type LookupConfirm,
} from "../api/lookup.ts";
import type {
  FoundMailSettings,
  LookupProblem,
  LookupSource,
  MailSettingsLookup,
  SuggestedServer,
} from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";

function servers(found: FoundMailSettings): SuggestedServer[] {
  return [found.imap, found.smtp];
}

/**
 * A host name in full, in ASCII, as it will be used. No part is emphasised: who owns a
 * name cannot be told without the public suffix list, so nothing guesses it.
 */
export function HostName({ host }: { host: string }) {
  return <span className="mono host-name">{host}</span>;
}

const SECURITY: Record<SuggestedServer["security"], string> = { tls: "TLS", starttls: "STARTTLS" };

/** The host names outside the address's domain (the engine decides which), once each. */
function elsewhereNames(found: FoundMailSettings): string[] {
  return [
    ...new Set(
      servers(found)
        .filter((s) => s.place === "elsewhere")
        .map((s) => s.host),
    ),
  ];
}

function elsewhereCount(found: FoundMailSettings): number {
  return elsewhereNames(found).length;
}

/** The servers outside the address's domain, named in full. */
function ElsewhereHosts({ found }: { found: FoundMailSettings }) {
  const names = elsewhereNames(found);
  return (
    <>
      {names.map((h, i) => (
        <span key={h}>
          {i > 0 && " and "}
          <HostName host={h} />
        </span>
      ))}
    </>
  );
}

interface FoundBoxProps {
  idPrefix: string;
  lookup: MailSettingsLookup & { found: FoundMailSettings };
  confirm: LookupConfirm;
  onConfirm: (patch: Partial<LookupConfirm>) => void;
  /** Use These Settings: fills the server settings in. */
  onUse: () => void;
  /** The settings were used (the ticks are kept, the button is gone). */
  used: boolean;
  /** Change Settings (D5): opens the filled-in server settings. Only once used. */
  onChangeSettings?: (() => void) | undefined;
  /** Whose password goes to the servers, for the first tick's help line. */
  passwordNote: string;
  /** Show the login name the file names (D8). Off on the web: each person signs in as themselves. */
  showLogin?: boolean | undefined;
  disabled?: boolean | undefined;
}

/** Settings Found: both servers in full, where they came from, and the ticks. */
export function FoundBox({
  idPrefix,
  lookup,
  confirm,
  onConfirm,
  onUse,
  used,
  onChangeSettings,
  passwordNote,
  showLogin = true,
  disabled = false,
}: FoundBoxProps) {
  const { found, domain } = lookup;
  const need = confirmsNeeded(found);
  const id = (name: string) => `${idPrefix}-lookup-${name}`;
  const login = showLogin ? suggestedLogin(found) : null;
  const wellKnown = found.source === "well_known";
  const ready = confirmed(found, confirm);
  const rows: [string, SuggestedServer][] = [
    ["IMAP", found.imap],
    ["SMTP", found.smtp],
  ];
  return (
    <div className="detected">
      <div className="detected-head">
        <Icon name="checkCircle" />
        <strong>Settings Found</strong>
        <span className="detected-head__spacer" />
        <span className="detected-head__src">
          Published by {sourceHost(found.source, domain)}. Checked when they are used.
        </span>
      </div>
      <table className="endpoints">
        <thead>
          <tr>
            <th scope="col">Service</th>
            <th scope="col">Server</th>
            <th scope="col">Security</th>
          </tr>
        </thead>
        <tbody>
          {rows.map(([name, s]) => (
            <tr key={name}>
              <td className="svc">
                <span className="ok-dot" />
                {name}
              </td>
              <td className="addr" data-sec={SECURITY[s.security]}>
                <HostName host={s.host} />:{String(s.port)}
                {s.place === "elsewhere" ? " (not in " + domain + ")" : ""}
                {s.addresses === "not_public" ? " (private network)" : ""}
                {s.addresses === "not_found" ? " (not found now)" : ""}
              </td>
              <td className="sec">{SECURITY[s.security]}</td>
            </tr>
          ))}
          {login !== null && (
            <tr>
              <td className="svc">
                <span className="ok-dot" />
                Sign In As
              </td>
              <td className="addr mono" data-sec="">
                {login}
              </td>
              <td className="sec">Not your email address</td>
            </tr>
          )}
        </tbody>
      </table>
      <p className="detected-src">
        Source: <span className="mono">{found.sourceAddress}</span>
        {wellKnown && (
          <>
            <br />
            Published on {domain}&apos;s web site, not by a mail server of its own.
          </>
        )}
      </p>
      {showLogin && loginsDiffer(found) && (
        <p className="detected-src">
          The file names different login names for IMAP and SMTP, so none is filled in. Enter the
          login name your mail provider gives you.
        </p>
      )}
      {found.refused > 0 && (
        <p className="detected-src">
          {found.refused === 1
            ? "1 other setting in this file was left out (unencrypted or unusual)."
            : `${String(found.refused)} other settings in this file were left out (unencrypted or unusual).`}
        </p>
      )}
      <div className="stack lookup-confirm">
        <div className="check">
          <input
            type="checkbox"
            id={id("hosts")}
            checked={confirm.hosts}
            disabled={disabled || used}
            aria-describedby={id("hosts-help")}
            onChange={(e) => {
              onConfirm({ hosts: e.target.checked });
            }}
          />
          <label htmlFor={id("hosts")}>I Have Checked Both Server Names</label>
          <p className="help" id={id("hosts-help")}>
            {passwordNote} Check that <HostName host={found.imap.host} /> and{" "}
            <HostName host={found.smtp.host} /> are your mail provider&apos;s.
          </p>
        </div>
        {need.elsewhere && (
          <div className="check">
            <input
              type="checkbox"
              id={id("elsewhere")}
              checked={confirm.elsewhere}
              disabled={disabled || used}
              aria-describedby={id("elsewhere-help")}
              onChange={(e) => {
                onConfirm({ elsewhere: e.target.checked });
              }}
            />
            <label htmlFor={id("elsewhere")}>Use Servers Outside {domain}</label>
            <p className="help" id={id("elsewhere-help")}>
              {wellKnown ? (
                <>
                  <strong>Servers elsewhere, named by a web site.</strong> These settings come from{" "}
                  {domain}&apos;s web site, not from a mail server of {domain}, and they name{" "}
                  <ElsewhereHosts found={found} />, outside {domain}. Whoever runs that web site can
                  name any server. Use them only if your mail provider told you to use exactly{" "}
                  <ElsewhereHosts found={found} />.
                </>
              ) : (
                <>
                  <strong>Servers elsewhere.</strong> <ElsewhereHosts found={found} />{" "}
                  {elsewhereCount(found) > 1 ? "are" : "is"} not in {domain}. Mail providers often
                  do this; use {elsewhereCount(found) > 1 ? "them" : "it"} only if you expect your
                  mail to be at exactly <ElsewhereHosts found={found} />.
                </>
              )}
            </p>
          </div>
        )}
        {need.notPublic && (
          <div className="check">
            <input
              type="checkbox"
              id={id("private")}
              checked={confirm.notPublic}
              disabled={disabled || used}
              aria-describedby={id("private-help")}
              onChange={(e) => {
                onConfirm({ notPublic: e.target.checked });
              }}
            />
            <label htmlFor={id("private")}>Use A Server On A Private Network</label>
            <p className="help" id={id("private-help")}>
              <strong>A private or local address.</strong>{" "}
              {servers(found)
                .filter((s) => s.addresses === "not_public")
                .map((s) => s.host)
                .join(" and ")}{" "}
              points to a private network (such as a home or office network) or to this computer.
              Use it only if your mail server is there.
            </p>
          </div>
        )}
      </div>
      <div className="detected-foot">
        <span className="detected-head__spacer" />
        {used ? (
          onChangeSettings && (
            <button
              type="button"
              className="link-btn"
              disabled={disabled}
              aria-controls={`${idPrefix}-manual`}
              onClick={onChangeSettings}
            >
              <Icon name="pen" size="sm" />
              Change Settings
            </button>
          )
        ) : (
          <button
            type="button"
            className="btn btn-secondary"
            disabled={disabled || !ready}
            aria-describedby={ready ? undefined : id("use-help")}
            onClick={onUse}
          >
            Use These Settings
          </button>
        )}
      </div>
      {!used && !ready && (
        <p className="help" id={id("use-help")}>
          Tick {need.elsewhere || need.notPublic ? "each box" : "the box"} above to use these
          settings, or enter the settings yourself.
        </p>
      )}
    </div>
  );
}

/** What WeMailIt Tried (D11): each address and why it gave nothing. */
export function TriedList({
  domain,
  tried,
  extra = [],
}: {
  domain: string;
  tried: readonly { source: LookupSource; problem: LookupProblem }[];
  extra?: readonly [string, string][];
}) {
  const items: [string, string][] = [
    ...tried.map((t): [string, string] => [triedAddress(t.source, domain), problemText(t.problem)]),
    ...extra,
  ];
  if (items.length === 0) return null;
  return (
    <>
      <p className="tried-head">
        <strong>What WeMailIt Tried</strong>
      </p>
      <ul className="tried">
        {items.map(([where, why]) => (
          <li key={where}>
            <span className="mono">{where}</span> <span>{why}</span>
          </li>
        ))}
      </ul>
    </>
  );
}
