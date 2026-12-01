/**
 * Logs, Changes and More In Mailcow (design/mockups/mailcow-control.html, view 8). Logs
 * are read on open and Refresh, kept nowhere; Changes are WeMailIt's own audit entries for
 * Mailcow (never a password or key); More In Mailcow lists what is left to Mailcow.
 */

import { useId, useMemo, useState } from "react";

import type { LogKind } from "../../api/mailcow.ts";
import { Icon, type IconName } from "../../ui/Icon.tsx";
import { AdminPageLink, CardHead, Loading, ReadFailure, type Section } from "./shared.tsx";
import { useRead } from "./useRead.ts";
import { changeResult, changeWhat, clock, when } from "./text.ts";

const LOGS: { kind: LogKind; label: string }[] = [
  { kind: "postfix", label: "Postfix (Sending And Receiving)" },
  { kind: "dovecot", label: "Dovecot (Sign-In And Mailboxes)" },
  { kind: "spam_filter", label: "Spam Filter" },
  { kind: "api", label: "Mailcow API" },
];

const TIME = new Intl.DateTimeFormat("en-GB", {
  hour: "2-digit",
  minute: "2-digit",
  second: "2-digit",
});

export function LogsView({ section }: { section: Section }) {
  const id = useId();
  const [kind, setKind] = useState<LogKind>("postfix");
  const [search, setSearch] = useState("");
  const { data, failure, loading, reload } = useRead(section, () => section.client.log(kind), [
    kind,
  ]);
  const lines = useMemo(() => {
    const q = search.trim().toLowerCase();
    return (data?.kind === kind ? data.lines : []).filter(
      (l) => !q || l.text.toLowerCase().includes(q),
    );
  }, [data, kind, search]);

  return (
    <section className="set-card" aria-labelledby={`${id}-h`}>
      <CardHead id={`${id}-h`} title="Logs">
        <div className="segmented" role="group" aria-label="Log">
          {LOGS.map((l) => (
            <button
              key={l.kind}
              type="button"
              aria-pressed={kind === l.kind}
              onClick={() => {
                setKind(l.kind);
              }}
            >
              {l.label}
            </button>
          ))}
        </div>
        <span className="spacer" />
        <button type="button" className="btn btn-ghost" onClick={reload}>
          <Icon name="refresh" size="sm" />
          Refresh
        </button>
      </CardHead>
      <div className="mc-card-body">
        <label className="search">
          <Icon name="search" size="sm" />
          <input
            type="search"
            placeholder="Search These Lines"
            aria-label="Search These Lines"
            value={search}
            onChange={(e) => {
              setSearch(e.target.value);
            }}
          />
        </label>
        {failure && <ReadFailure failure={failure} onRetry={reload} />}
        {loading && data?.kind !== kind ? (
          <Loading what="the log" />
        ) : (
          <div className="mc-logs" role="log" aria-label="Log lines" tabIndex={0}>
            {lines.length === 0 && <div className="t">No lines.</div>}
            {lines.map((l, i) => (
              <div
                key={i}
                className={l.level === "error" ? "e" : l.level === "warning" ? "w" : undefined}
              >
                <span className="t">{TIME.format(new Date(l.time * 1000))}</span>
                {"  "}
                {l.text}
              </div>
            ))}
          </div>
        )}
        <p className="help">
          Last 100 lines{data ? `, read ${clock(data.readAt, section.nowMs)}` : ""}. Read-only;
          nothing is stored in WeMailIt. Logs contain addresses: only administrators see them.
        </p>
      </div>
    </section>
  );
}

export function ChangesView({ section }: { section: Section }) {
  const id = useId();
  const [search, setSearch] = useState("");
  const { data, failure, loading, reload } = useRead(section, () => section.client.changes());
  const rows = useMemo(() => {
    const q = search.trim().toLowerCase();
    return (data ?? []).filter(
      (e) => !q || `${e.actor} ${changeWhat(e)}`.toLowerCase().includes(q),
    );
  }, [data, search]);

  if (!data && loading) return <Loading what="the changes" />;
  if (!data && failure) return <ReadFailure failure={failure} onRetry={reload} />;
  return (
    <section className="set-card" aria-labelledby={`${id}-h`}>
      <CardHead
        id={`${id}-h`}
        title="Changes Made Through WeMailIt"
        meta="Every change and attempt, newest first"
      >
        <label className="search">
          <Icon name="search" size="sm" />
          <input
            type="search"
            placeholder="Search Changes"
            aria-label="Search Changes"
            value={search}
            onChange={(e) => {
              setSearch(e.target.value);
            }}
          />
        </label>
      </CardHead>
      <div className="mc-tbl-wrap">
        <table className="mc-t">
          <thead>
            <tr>
              <th scope="col">When</th>
              <th scope="col">Who</th>
              <th scope="col">What</th>
              <th scope="col">Result</th>
            </tr>
          </thead>
          <tbody>
            {rows.length === 0 && (
              <tr>
                <td colSpan={4} className="empty-row">
                  {(data ?? []).length === 0 ? "No changes yet." : "Nothing matches."}
                </td>
              </tr>
            )}
            {rows.map((e) => {
              const r = changeResult(e);
              return (
                <tr key={e.id}>
                  <td className="nowrap">{when(e.at, section.nowMs)}</td>
                  <td className="nowrap">{e.actor}</td>
                  <td>{changeWhat(e)}</td>
                  <td>
                    <span className={`tag ${r.kind}`}>{r.text}</span>
                    {r.note && <span className="sub">{r.note}</span>}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      <div className="mc-card-body">
        <p className="help">
          Kept in WeMailIt&rsquo;s audit log (<code>mailcow.*</code> events) as long as the rest of
          it. Password and key values are never recorded.
        </p>
      </div>
    </section>
  );
}

const MORE: { icon: IconName; title: string; text: string }[] = [
  {
    icon: "trash",
    title: "Deleting",
    text: "Mailboxes, domains, aliases, app passwords, quarantined and queued mail",
  },
  {
    icon: "globe",
    title: "Domains",
    text: "Adding domains, limits, domain aliases, relay settings",
  },
  { icon: "key", title: "DKIM Keys", text: "Making and changing signing keys" },
  { icon: "gauge", title: "Rate Limits", text: "Per mailbox and per domain" },
  { icon: "refresh", title: "Sync Jobs", text: "Copying mail in from other servers" },
  {
    icon: "send",
    title: "Forwarding Hosts And Transport Maps",
    text: "Servers allowed to relay, and where mail is routed",
  },
  { icon: "lock", title: "TLS Policy", text: "Encryption rules for sending to certain domains" },
  { icon: "calendar", title: "Resources", text: "Rooms and equipment for booking" },
  {
    icon: "quarantine",
    title: "Spam Filter Settings",
    text: "Allow and block lists, quarantine notices",
  },
  { icon: "users", title: "Administrators And API Keys", text: "Including the key WeMailIt uses" },
  { icon: "server", title: "Updates And Backups", text: "Done on the Mailcow server itself" },
];

export function MoreView({ section }: { section: Section }) {
  const id = useId();
  return (
    <section className="set-card" aria-labelledby={`${id}-h`}>
      <CardHead
        id={`${id}-h`}
        title="More In Mailcow"
        meta="Left to Mailcow's own admin page in this version"
      >
        <AdminPageLink href={section.adminPage} />
      </CardHead>
      <div className="mc-card-body">
        <ul className="mc-more">
          {MORE.map((m) => (
            <li key={m.title}>
              <Icon name={m.icon} />
              <span>
                <b>{m.title}</b>
                <span className="s">{m.text}</span>
              </span>
            </li>
          ))}
        </ul>
        <p className="help">
          Opens {section.adminPage} in a new tab. Sign in there with your Mailcow administrator
          account; WeMailIt does not sign you in.
        </p>
      </div>
    </section>
  );
}
