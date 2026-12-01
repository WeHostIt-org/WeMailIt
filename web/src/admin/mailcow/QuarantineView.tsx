/**
 * Quarantine and Mail Queue (design/mockups/mailcow-control.html, view 7). Quarantine shows
 * who, what and why, never the message; Release delivers it, teaches the spam filter that
 * it is not spam and removes it from quarantine. The queue can be retried; holding or
 * deleting queued mail is left to Mailcow.
 */

import { useEffect, useId, useMemo, useState } from "react";

import type { MailcowFailure, QuarantineItem, QueueItem } from "../../api/mailcow.ts";
import { Icon } from "../../ui/Icon.tsx";
import { McDialog } from "./Dialog.tsx";
import {
  AdminPageLink,
  CardHead,
  ChangeButton,
  ChangeFailure,
  Loading,
  PartlyRead,
  ReadFailure,
  type Section,
  WhyLine,
} from "./shared.tsx";
import { useRead } from "./useRead.ts";
import { bytes, when } from "./text.ts";

function reasonsText(item: QuarantineItem): string {
  if (item.virus) return "A virus was found";
  if (item.reasonsFailed) return "Could not be read (Try Again)";
  if (!item.reasons) return "Not read (only the newest are)";
  if (item.reasons.length === 0) return "No reason given";
  return item.reasons.map((r) => r.name.replace(/_/g, " ").toLowerCase()).join(" · ");
}

function looksDangerous(item: QuarantineItem): boolean {
  return (
    item.virus ||
    (item.reasons ?? []).some((r) => /PHISH|VIRUS|MALWARE|BAD_ATTACH|MIME_BAD/.test(r.name))
  );
}

export function QuarantineView({ section }: { section: Section }) {
  const id = useId();
  const { data, failure, loading, reload } = useRead(section, () => section.client.quarantine());
  const [search, setSearch] = useState("");
  const [releasing, setReleasing] = useState<QuarantineItem | null>(null);
  const [about, setAbout] = useState(false);
  const { setCount, why, change, client, toast, nowMs } = section;

  useEffect(() => {
    if (data) setCount("quarantine", data.items.length);
  }, [data, setCount]);

  const rows = useMemo(() => {
    if (!data) return [];
    const q = search.trim().toLowerCase();
    return data.items.filter(
      (i) => !q || `${i.sender} ${i.recipient} ${i.subject}`.toLowerCase().includes(q),
    );
  }, [data, search]);

  if (!data && loading) return <Loading what="the quarantine" />;
  if (!data && failure) return <ReadFailure failure={failure} onRetry={reload} />;
  if (!data) return null;

  return (
    <>
      {failure && <ReadFailure failure={failure} onRetry={reload} />}
      <section className="set-card" aria-labelledby={`${id}-h`}>
        <CardHead
          id={`${id}-h`}
          title="Quarantine"
          meta="Mail held by the spam filter in the last 7 days"
        >
          <label className="search">
            <Icon name="search" size="sm" />
            <input
              type="search"
              placeholder="Search Quarantine"
              aria-label="Search Quarantine"
              value={search}
              onChange={(e) => {
                setSearch(e.target.value);
              }}
            />
          </label>
        </CardHead>
        {data.incomplete && (
          <div className="mc-card-body">
            <PartlyRead
              what="Why some messages were held could not be read in time; they are marked. The rest is shown."
              onRetry={reload}
            />
          </div>
        )}
        <div className="mc-tbl-wrap">
          <table className="mc-t">
            <thead>
              <tr>
                <th scope="col">Held</th>
                <th scope="col">From → To</th>
                <th scope="col">Subject</th>
                <th scope="col">Score</th>
                <th scope="col">Why Held</th>
                <th scope="col">
                  <span className="visually-hidden">Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {rows.length === 0 && (
                <tr>
                  <td colSpan={6} className="empty-row">
                    {data.items.length === 0 ? "Nothing is held." : "Nothing matches."}
                  </td>
                </tr>
              )}
              {rows.map((q) => (
                <tr key={q.id}>
                  <td className="nowrap">{when(q.created, nowMs)}</td>
                  <td>
                    {q.sender}
                    <span className="sub">→ {q.recipient}</span>
                  </td>
                  <td>{q.subject}</td>
                  <td>{q.score === null ? "–" : q.score.toFixed(1)}</td>
                  <td>{reasonsText(q)}</td>
                  <td className="acts">
                    <ChangeButton
                      label="Release"
                      ariaLabel={`Release "${q.subject}"`}
                      kind="btn-ghost"
                      why={why}
                      whyShown={false}
                      onClick={() => {
                        setReleasing(q);
                      }}
                    />
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        <div className="mc-card-body">
          <p className="help">
            Only who, what and why are shown. Open the message itself in Mailcow if you must.
            Quarantined mail is removed by Mailcow after its own retention time; WeMailIt does not
            delete it.
          </p>
          <div>
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() => {
                setAbout(true);
              }}
            >
              <Icon name="info" size="sm" />
              About Deleting Quarantined Mail
            </button>
          </div>
          <WhyLine why={why} />
        </div>
      </section>
      {releasing && (
        <ReleaseDialog
          item={releasing}
          release={() =>
            change(`release a quarantined message`, () => client.releaseQuarantine(releasing.id))
          }
          onCancel={() => {
            setReleasing(null);
          }}
          onDone={() => {
            const to = releasing.recipient;
            setReleasing(null);
            reload();
            toast(
              `Released to ${to}. The spam filter learned it is not spam, and it left the quarantine.`,
            );
          }}
        />
      )}
      {about && (
        <McDialog
          title="Deleting Quarantined Mail"
          onClose={() => {
            setAbout(false);
          }}
          actions={
            <>
              <button
                type="button"
                className="btn btn-ghost"
                data-autofocus
                onClick={() => {
                  setAbout(false);
                }}
              >
                Close
              </button>
              <AdminPageLink href={section.adminPage} />
            </>
          }
        >
          <p>
            In Mailcow, deleting a quarantined message removes it for good. WeMailIt never
            permanently deletes mail, so it does not offer this.
          </p>
          <p>
            You do not need to: Mailcow removes quarantined mail by itself after its retention time,
            and anything not released never reaches the mailbox.
          </p>
        </McDialog>
      )}
    </>
  );
}

function ReleaseDialog({
  item,
  release,
  onCancel,
  onDone,
}: {
  item: QuarantineItem;
  release: () => Promise<Awaited<ReturnType<Section["client"]["releaseQuarantine"]>> | null>;
  onCancel: () => void;
  onDone: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<MailcowFailure | null>(null);
  const danger = looksDangerous(item);
  return (
    <McDialog
      title={`Release This Message To ${item.recipient}?`}
      onClose={onCancel}
      actions={
        <>
          <button type="button" className="btn btn-ghost" data-autofocus onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            onClick={() => {
              setBusy(true);
              setFailure(null);
              void release().then((r) => {
                setBusy(false);
                if (!r || r.kind === "confirmRequired") return;
                if (r.kind === "ok") onDone();
                else setFailure(r.failure);
              });
            }}
          >
            Release Message
          </button>
        </>
      }
    >
      {failure && (
        <ChangeFailure
          failure={failure}
          what="Releasing the message"
          whether="the message was released"
          retryNote="Refresh the quarantine first: a released message is gone from it, so there is nothing to release again."
        />
      )}
      <p>
        <b>&ldquo;{item.subject}&rdquo;</b> from {item.sender} to <b>{item.recipient}</b>, held with
        score {item.score === null ? "unknown" : item.score.toFixed(1)}: {reasonsText(item)}.
      </p>
      <ul className="effect">
        <li>It is delivered to the Inbox as if it had passed the spam check.</li>
        <li>
          Mailcow also teaches its spam filter that this message is not spam, and removes it from
          the quarantine.
        </li>
        <li>
          {danger
            ? "Release only mail you trust: this one looks dangerous."
            : "Release only mail you trust."}
        </li>
      </ul>
    </McDialog>
  );
}

export function QueueView({ section }: { section: Section }) {
  const id = useId();
  const { data, failure, loading, reload } = useRead(section, () => section.client.queue());
  const [retryAll, setRetryAll] = useState(false);
  const [rowFailure, setRowFailure] = useState<MailcowFailure | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const { setCount, why, change, client, toast, nowMs } = section;

  useEffect(() => {
    if (data) setCount("queue", data.items.length);
  }, [data, setCount]);

  if (!data && loading) return <Loading what="the mail queue" />;
  if (!data && failure) return <ReadFailure failure={failure} onRetry={reload} />;
  if (!data) return null;

  const retryOne = async (q: QueueItem) => {
    setRowFailure(null);
    setBusy(q.queueId);
    const r = await change("ask Mailcow to retry a message", () => client.retryQueue(q.queueId));
    setBusy(null);
    if (!r || r.kind === "confirmRequired") return;
    if (r.kind === "ok") {
      reload();
      toast(`Mailcow is trying to deliver ${q.queueId} now.`);
    } else setRowFailure(r.failure);
  };

  return (
    <>
      {failure && <ReadFailure failure={failure} onRetry={reload} />}
      <section className="set-card" aria-labelledby={`${id}-h`}>
        <CardHead
          id={`${id}-h`}
          title="Mail Queue"
          meta="Mail Mailcow has accepted but not delivered yet"
        >
          <ChangeButton
            label="Retry All"
            icon="refresh"
            why={data.items.length === 0 && why === "" ? "Nothing is waiting." : why}
            whyShown={false}
            onClick={() => {
              setRetryAll(true);
            }}
          />
        </CardHead>
        {rowFailure && (
          <div className="mc-card-body">
            <ChangeFailure
              failure={rowFailure}
              what="Retrying the message"
              whether="Mailcow is retrying the message"
              retryNote="Retrying twice does no harm."
            />
          </div>
        )}
        <div className="mc-tbl-wrap">
          <table className="mc-t">
            <thead>
              <tr>
                <th scope="col">Arrived</th>
                <th scope="col">From → To</th>
                <th scope="col">Size</th>
                <th scope="col">Why It Waits</th>
                <th scope="col">
                  <span className="visually-hidden">Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {data.items.length === 0 && (
                <tr>
                  <td colSpan={5} className="empty-row">
                    Nothing is waiting.
                  </td>
                </tr>
              )}
              {data.items.map((q) => (
                <tr key={q.queueId}>
                  <td>
                    {when(q.arrival, nowMs)}
                    <span className="sub mono">{q.queueId}</span>
                  </td>
                  <td>
                    {q.sender}
                    {q.recipients.map((r) => (
                      <span className="sub" key={r.address}>
                        → {r.address}
                      </span>
                    ))}
                  </td>
                  <td>{bytes(q.size)}</td>
                  <td>
                    Waiting ({q.queueName}):{" "}
                    {q.recipients
                      .map((r) => r.reason)
                      .filter(Boolean)
                      .join("; ") || "no reason given"}
                  </td>
                  <td className="acts">
                    <ChangeButton
                      label="Retry"
                      ariaLabel={`Retry ${q.queueId}`}
                      kind="btn-ghost"
                      why={why}
                      whyShown={false}
                      busy={busy === q.queueId}
                      onClick={() => {
                        void retryOne(q);
                      }}
                    />
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        <div className="mc-card-body">
          <p className="help">
            Mailcow keeps trying by itself and returns mail to the sender after 5 days. Retry asks
            it to try now. Holding or deleting queued mail is done in Mailcow; deleting removes the
            message for good.
          </p>
          <WhyLine why={why} />
        </div>
      </section>
      {retryAll && (
        <RetryAllDialog
          count={data.items.length}
          retry={() => change("ask Mailcow to retry the mail queue", () => client.retryQueue(null))}
          onCancel={() => {
            setRetryAll(false);
          }}
          onDone={() => {
            setRetryAll(false);
            reload();
            toast("Mailcow is trying to deliver every waiting message now.");
          }}
        />
      )}
    </>
  );
}

function RetryAllDialog({
  count,
  retry,
  onCancel,
  onDone,
}: {
  count: number;
  retry: () => Promise<Awaited<ReturnType<Section["client"]["retryQueue"]>> | null>;
  onCancel: () => void;
  onDone: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<MailcowFailure | null>(null);
  return (
    <McDialog
      title={`Retry All ${String(count)} ${count === 1 ? "Message" : "Messages"} Now?`}
      onClose={onCancel}
      actions={
        <>
          <button type="button" className="btn btn-ghost" data-autofocus onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            onClick={() => {
              setBusy(true);
              setFailure(null);
              void retry().then((r) => {
                setBusy(false);
                if (!r || r.kind === "confirmRequired") return;
                if (r.kind === "ok") onDone();
                else setFailure(r.failure);
              });
            }}
          >
            Retry All
          </button>
        </>
      }
    >
      {failure && (
        <ChangeFailure
          failure={failure}
          what="Retrying the mail queue"
          whether="Mailcow is retrying"
          retryNote="Retrying twice does no harm."
        />
      )}
      <p>
        Mailcow tries to deliver every waiting message now instead of at its next planned try.
        Nothing is deleted; messages that still fail stay in the queue.
      </p>
    </McDialog>
  );
}
