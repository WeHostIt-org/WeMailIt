/**
 * Overview (design/mockups/mailcow-admin-tidy.html, view 1): a strip of what Mailcow
 * reported, Needs Attention, and what is left to Mailcow's own admin page.
 */

import { useEffect, useId, type ReactNode } from "react";

import type { Attention } from "../../api/mailcow.ts";
import { Icon, type IconName } from "../../ui/Icon.tsx";
import { CardHead, Loading, Meter, ReadFailure, type Section } from "./shared.tsx";
import { useRead } from "./useRead.ts";
import { bytes, clock, percent, quota } from "./text.ts";

/** What this version leaves to Mailcow's own admin page. */
const LEFT: { icon: IconName; title: string; text: string }[] = [
  {
    icon: "trash",
    title: "Deleting",
    text: "Mailboxes, domains, aliases, app passwords, mail",
  },
  {
    icon: "globe",
    title: "Domain Settings",
    text: "Adding domains, limits, rate limits, relay, transport maps, TLS policy, resources",
  },
  { icon: "key", title: "DKIM Keys", text: "Signing keys" },
  { icon: "refresh", title: "Sync Jobs", text: "Copying mail in from other servers" },
  { icon: "quarantine", title: "Spam Filter Settings", text: "Allow and block lists" },
  { icon: "users", title: "Administrators And API Keys", text: "Including the key WeMailIt uses" },
  { icon: "server", title: "Updates And Backups", text: "On the Mailcow server itself" },
];

export function OverviewView({ section }: { section: Section }) {
  const id = useId();
  const { data, failure, loading, reload } = useRead(section, () => section.client.overview());
  const { setCount, setOverview, nowMs } = section;

  useEffect(() => {
    if (!data) return;
    setCount("mailboxes", data.mailboxes.total);
    setCount("domains", data.domains);
    setCount("quarantine", data.quarantine);
    setCount("queue", data.queue);
    setOverview(data);
  }, [data, setCount, setOverview]);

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
      .join(" · ") || "All allowed to sign in";
  const off = data.domains - data.domainsOn;
  /** `cls` places it on a phone: the quota first, the others two by two. */
  const metrics: { icon: IconName; k: string; v: string; s: ReactNode; cls?: string }[] = [
    { icon: "mail", k: "Mailboxes", v: String(m.total), s: mailboxNote },
    {
      icon: "globe",
      k: "Domains",
      v: String(data.domains),
      s: off > 0 ? `${String(data.domainsOn)} on, ${String(off)} turned off` : "All on",
      cls: "second",
    },
    {
      cls: "quota",
      icon: "gauge",
      k: "Quota Used",
      v: bytes(data.usedBytes),
      s:
        data.domainQuotaBytes > 0 ? (
          <>
            <Meter value={percent(data.usedBytes, data.domainQuotaBytes)} />
            <span>Of {bytes(data.domainQuotaBytes)} given to domains</span>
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
      cls: "second",
    },
  ];

  return (
    <div className="mc-box">
      {failure && <ReadFailure failure={failure} onRetry={reload} />}
      <section className="set-card" aria-label="Mailcow At A Glance">
        <dl className="mc-metrics">
          {metrics.map((x) => (
            <div className={x.cls ? `mc-metric ${x.cls}` : "mc-metric"} key={x.k}>
              <dt>
                <Icon name={x.icon} size="sm" />
                {x.k}
              </dt>
              <dd className="v">{x.v}</dd>
              <dd className="s">{x.s}</dd>
            </div>
          ))}
        </dl>
      </section>
      <div className="mc-ov-cols">
        <section className="set-card" aria-labelledby={`${id}-h`}>
          <CardHead id={`${id}-h`} title="Needs Attention" desc="From what Mailcow reported." />
          {data.needsAttention.length === 0 ? (
            <div className="mc-all-clear">
              <Icon name="checkCircle" size="lg" />
              <p>
                <b>Nothing Needs Attention</b>
                <span>Mailcow reported no problems at {clock(data.readAt, nowMs)}.</span>
              </p>
            </div>
          ) : (
            <ul className="mc-attn">
              <AttentionItems items={data.needsAttention} section={section} />
            </ul>
          )}
        </section>
        <section className="set-card" aria-labelledby={`${id}-l`}>
          <CardHead
            id={`${id}-l`}
            title="Done In Mailcow's Admin Page"
            desc="Not in WeMailIt in this version. Use Open Mailcow Admin Page above."
          />
          <ul className="mc-left">
            {LEFT.map((l) => (
              <li key={l.title}>
                <Icon name={l.icon} size="sm" />
                <span>
                  <b>{l.title}</b>
                  <span className="s">{l.text}</span>
                </span>
              </li>
            ))}
          </ul>
        </section>
      </div>
    </div>
  );
}

function AttentionItems({ items, section }: { items: Attention[]; section: Section }) {
  return items.map((a, i) => (
    <AttentionItem
      key={i}
      a={a}
      nowMs={section.nowMs}
      open={section.open}
      openPeople={section.openPeople}
    />
  ));
}

/** Needs Attention beside a list, from the last overview; nothing while there is none. */
export function NeedsAttentionAside({ section }: { section: Section }) {
  const id = useId();
  const items = section.overview?.needsAttention ?? [];
  if (items.length === 0) return null;
  return (
    <aside className="mc-needs" aria-labelledby={id}>
      <h2 id={id}>Needs Attention</h2>
      <ul className="mc-attn">
        <AttentionItems items={items} section={section} />
      </ul>
    </aside>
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
            <b>{a.address}</b> is at {a.percent}% of its {quota(a.quotaBytes)} quota.
          </span>
          <button
            type="button"
            className="link-btn"
            onClick={() => {
              open("mailboxes", a.address);
            }}
          >
            Open Mailbox
          </button>
        </li>
      );
    case "queue":
      return (
        <li>
          <Icon name="queue" />
          <span>
            <b>
              {a.count} {a.count === 1 ? "message" : "messages"}
            </b>{" "}
            {a.count === 1 ? "is" : "are"} waiting in the mail queue; the oldest since{" "}
            {clock(a.oldest, nowMs)}.
          </span>
          <button
            type="button"
            className="link-btn"
            onClick={() => {
              open("queue");
            }}
          >
            Open Mail Queue
          </button>
        </li>
      );
    case "quarantineUnread":
      return (
        <li>
          <Icon name="quarantine" />
          <span>
            <b>
              {a.count} quarantined {a.count === 1 ? "message" : "messages"}
            </b>{" "}
            {a.count === 1 ? "is" : "are"} addressed to {a.address}, which no WeMailIt person reads.
          </span>
          <button
            type="button"
            className="link-btn"
            onClick={() => {
              open("quarantine");
            }}
          >
            Open Quarantine
          </button>
        </li>
      );
    case "peopleWithoutMailbox":
      return (
        <li>
          <Icon name="users" />
          <span>
            <b>
              {a.count} WeMailIt {a.count === 1 ? "person" : "people"}
            </b>{" "}
            {a.count === 1 ? "has" : "have"} no Mailcow mailbox ({a.names.join(", ")}
            {a.names.length < a.count ? ", …" : ""}).
          </span>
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
        </li>
      );
  }
}
