/**
 * Logs and Changes (design/mockups/mailcow-admin-tidy.html, views 3 and 4). Logs are read
 * on open and Refresh, kept nowhere; Changes are WeMailIt's own audit entries for Mailcow
 * (never a password or key).
 */

import { useId, useMemo, useState } from "react";

import type { LogKind, LogView } from "../../api/mailcow.ts";
import { Icon } from "../../ui/Icon.tsx";
import {
  CardFoot,
  CardHead,
  Loading,
  ReadFailure,
  SearchField,
  type Section,
  TableScroll,
} from "./shared.tsx";
import { useRead } from "./useRead.ts";
import { changeResult, changeWhat, clock, when } from "./text.ts";

const LOGS: { kind: LogKind; label: string; holds: string }[] = [
  { kind: "postfix", label: "Postfix", holds: "Postfix: sending and receiving mail." },
  { kind: "dovecot", label: "Dovecot", holds: "Dovecot: sign-in and mailboxes." },
  {
    kind: "spam_filter",
    label: "Spam Filter",
    holds: "Spam filter (Rspamd): the score each message got.",
  },
  {
    kind: "api",
    label: "Mailcow API",
    holds: "Mailcow API: requests to Mailcow, WeMailIt's included.",
  },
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
    <div className="mc-box">
      <section className="set-card mc-card" aria-labelledby={`${id}-h`}>
        <CardHead
          id={`${id}-h`}
          title="Logs"
          desc="Read-only. Logs contain addresses: only administrators see them."
        >
          <button type="button" className="btn btn-secondary" onClick={reload}>
            <Icon name="refresh" size="sm" />
            Refresh
          </button>
        </CardHead>
        <div className="mc-toolbar">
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
          <SearchField label="Search These Lines" value={search} onChange={setSearch} />
        </div>
        {failure && (
          <div className="mc-card-note">
            <ReadFailure failure={failure} onRetry={reload} />
          </div>
        )}
        {loading && data?.kind !== kind ? (
          <div className="mc-card-note">
            <Loading what="the log" />
          </div>
        ) : (
          <div className="mc-scroll mc-log" role="log" aria-label="Log lines" tabIndex={0}>
            {lines.length === 0 && <p className="none">No lines.</p>}
            {lines.map((l, i) => (
              <LogLine key={i} line={l} />
            ))}
          </div>
        )}
        <CardFoot>
          {LOGS.find((l) => l.kind === kind)?.holds} Last 100 lines
          {data ? `, read ${clock(data.readAt, section.nowMs)}` : ""}. Nothing is stored in
          WeMailIt.
        </CardFoot>
      </section>
    </div>
  );
}

/** One line: the time in its own column, the message wrapped beside it. */
function LogLine({ line }: { line: LogView["lines"][number] }) {
  const { level } = line;
  const bad = level === "error" ? "Error" : level === "warning" ? "Warning" : null;
  return (
    <div className={bad ? `mc-log-line ${level}` : "mc-log-line"}>
      <span className="t">{TIME.format(new Date(line.time * 1000))}</span>
      {bad ? <Icon name={level === "error" ? "x" : "alert"} size="sm" /> : <span className="gap" />}
      <span className="m">
        {bad && <b className="level">{bad}: </b>}
        {line.text}
      </span>
    </div>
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
    <div className="mc-box">
      <section className="set-card mc-card" aria-labelledby={`${id}-h`}>
        <CardHead
          id={`${id}-h`}
          title="Changes Made Through WeMailIt"
          desc="Every change and attempt, newest first."
        >
          <SearchField label="Search Changes" value={search} onChange={setSearch} />
        </CardHead>
        <TableScroll labelledBy={`${id}-h`}>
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
                  <td className="nowrap" data-label="When">
                    {when(e.at, section.nowMs)}
                  </td>
                  <td data-label="Who">{e.actor}</td>
                  <td data-label="What">
                    {changeWhat(e)}
                    {r.note && <span className="sub">{r.note}</span>}
                  </td>
                  <td data-label="Result">
                    <span className={`tag ${r.kind}`}>{r.text}</span>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </TableScroll>
        <CardFoot>
          Kept in WeMailIt&rsquo;s audit log (<code>mailcow.*</code> events) as long as the rest of
          it. Password and key values are never recorded.
        </CardFoot>
      </section>
    </div>
  );
}
