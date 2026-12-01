/**
 * Overview (design/mockups/mailcow-control.html, view 3): tiles of what Mailcow reported,
 * and Needs Attention.
 */

import { useEffect, useId, type ReactNode } from "react";

import type { Attention } from "../../api/mailcow.ts";
import { Icon, type IconName } from "../../ui/Icon.tsx";
import { CardHead, Loading, Meter, ReadFailure, type Section } from "./shared.tsx";
import { useRead } from "./useRead.ts";
import { ago, bytes, clock, percent, quota } from "./text.ts";

export function OverviewView({ section }: { section: Section }) {
  const id = useId();
  const { data, failure, loading, reload } = useRead(section, () => section.client.overview());
  const { setCount, nowMs, open, connection } = section;

  useEffect(() => {
    if (!data) return;
    setCount("mailboxes", data.mailboxes.total);
    setCount("domains", data.domains);
    setCount("quarantine", data.quarantine);
    setCount("queue", data.queue);
  }, [data, setCount]);

  if (!data && loading) return <Loading what="the overview" />;
  if (!data && failure) return <ReadFailure failure={failure} onRetry={reload} />;
  if (!data) return null;

  const m = data.mailboxes;
  const mailboxNote =
    [
      m.signInBlocked > 0 ? `${String(m.signInBlocked)} sign-in blocked` : "",
      m.turnedOff > 0 ? `${String(m.turnedOff)} turned off` : "",
    ]
      .filter(Boolean)
      .join(" · ") || "All allowed";
  const off = data.domains - data.domainsOn;
  const stats: { icon: IconName; k: string; v: string; s: ReactNode }[] = [
    {
      icon: "server",
      k: "Mailcow Version",
      v: data.mailcowVersion ?? "Unknown",
      s: "Read from Mailcow",
    },
    {
      icon: "globe",
      k: "Domains",
      v: String(data.domains),
      s: off > 0 ? `${String(data.domainsOn)} on, ${String(off)} turned off` : "All on",
    },
    { icon: "mail", k: "Mailboxes", v: String(m.total), s: mailboxNote },
    {
      icon: "gauge",
      k: "Quota Used",
      v: bytes(data.usedBytes),
      s:
        data.domainQuotaBytes > 0 ? (
          <>
            <Meter value={percent(data.usedBytes, data.domainQuotaBytes)} />
            <span>of {bytes(data.domainQuotaBytes)} given to domains</span>
          </>
        ) : (
          "No Limit on the domains"
        ),
    },
    {
      icon: "queue",
      k: "Mail Queue",
      v: String(data.queue),
      s:
        data.queue === 0
          ? "Nothing waiting"
          : `Waiting to be delivered${
              data.queueOldest ? `; oldest since ${clock(data.queueOldest, nowMs)}` : ""
            }`,
    },
    {
      icon: "quarantine",
      k: "Quarantine",
      v: String(data.quarantine),
      s: "Held in the last 7 days",
    },
    {
      icon: "history",
      k: "Last Contact",
      v: clock(data.readAt, nowMs),
      s: connection.lastContactAt ? ago(connection.lastContactAt, nowMs) : "Just now",
    },
  ];

  return (
    <>
      {failure && <ReadFailure failure={failure} onRetry={reload} />}
      <div className="mc-stats">
        {stats.map((x) => (
          <dl className="mc-stat" key={x.k}>
            <dt>
              <Icon name={x.icon} size="sm" />
              {x.k}
            </dt>
            <dd className="v">{x.v}</dd>
            <dd className="s">{x.s}</dd>
          </dl>
        ))}
      </div>
      <section className="set-card" aria-labelledby={`${id}-h`}>
        <CardHead id={`${id}-h`} title="Needs Attention" meta="From what Mailcow reported" />
        <div className="mc-card-body">
          {data.needsAttention.length === 0 ? (
            <p className="help">Nothing needs attention.</p>
          ) : (
            <ul className="mc-ticks full">
              {data.needsAttention.map((a, i) => (
                <AttentionItem
                  key={i}
                  a={a}
                  nowMs={nowMs}
                  open={open}
                  openPeople={section.openPeople}
                />
              ))}
            </ul>
          )}
        </div>
      </section>
    </>
  );
}

function AttentionItem({
  a,
  nowMs,
  open,
  openPeople,
}: {
  a: Attention;
  nowMs: number;
  open: Section["open"];
  openPeople: Section["openPeople"];
}) {
  switch (a.kind) {
    case "nearQuota":
      return (
        <li>
          <Icon name="gauge" />
          <span>
            <b>{a.address}</b> is at {a.percent}% of its {quota(a.quotaBytes)} quota.{" "}
            <button
              type="button"
              className="link-btn"
              onClick={() => {
                open("mailboxes", a.address);
              }}
            >
              Open Mailbox
            </button>
          </span>
        </li>
      );
    case "queue":
      return (
        <li>
          <Icon name="queue" />
          <span>
            <b>
              {a.count} {a.count === 1 ? "message is" : "messages are"}
            </b>{" "}
            waiting in the mail queue; the oldest since {clock(a.oldest, nowMs)}.{" "}
            <button
              type="button"
              className="link-btn"
              onClick={() => {
                open("queue");
              }}
            >
              Open Mail Queue
            </button>
          </span>
        </li>
      );
    case "quarantineUnread":
      return (
        <li>
          <Icon name="quarantine" />
          <span>
            <b>
              {a.count} quarantined {a.count === 1 ? "message is" : "messages are"}
            </b>{" "}
            addressed to {a.address}, which no WeMailIt person reads.{" "}
            <button
              type="button"
              className="link-btn"
              onClick={() => {
                open("quarantine");
              }}
            >
              Open Quarantine
            </button>
          </span>
        </li>
      );
    case "peopleWithoutMailbox":
      return (
        <li>
          <Icon name="users" />
          <span>
            <b>
              {a.count} WeMailIt {a.count === 1 ? "person has" : "people have"}
            </b>{" "}
            no Mailcow mailbox ({a.names.join(", ")}
            {a.names.length < a.count ? ", …" : ""}).{" "}
            {openPeople && (
              <button
                type="button"
                className="link-btn"
                onClick={() => {
                  openPeople(null);
                }}
              >
                Open People
              </button>
            )}
          </span>
        </li>
      );
  }
}
