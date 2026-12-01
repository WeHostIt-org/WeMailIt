/**
 * Settings → Mail: Always Load Images From (design/mockups/pictures-in-mail.html, decision
 * 4). The senders whose remote images load by themselves, added with Always Load From … in
 * the reading pane, each with Remove. Removing one only stops the automatic loading: the
 * mail itself is not changed, and Load Images still works for each message.
 */

import { useEffect, useId, useRef, useState } from "react";

import type { TrustedSenderWire } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import type { TrustedSendersClient } from "./syncSettings.ts";

export function TrustedSendersCard({
  client,
  app,
}: {
  client: TrustedSendersClient;
  app: "web" | "desktop";
}) {
  const id = useId();
  const headingId = `${id}-senders`;
  const [senders, setSenders] = useState<TrustedSenderWire[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [removing, setRemoving] = useState<string | null>(null);
  const [said, setSaid] = useState("");
  const [problem, setProblem] = useState<string | null>(null);
  const alive = useRef(true);
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  // Which account each sender belongs to, shown only when the senders span several accounts
  // (the same address can then be listed once per account). Not needed for anything else,
  // so a failure only leaves the rows without it.
  const [accountNames, setAccountNames] = useState<ReadonlyMap<string, string>>(new Map());
  const severalAccounts = new Set((senders ?? []).map((s) => s.accountId)).size > 1;
  useEffect(() => {
    if (!severalAccounts || !client.accounts) return;
    let live = true;
    client.accounts().then(
      (list) => {
        if (live) setAccountNames(new Map(list.map((a) => [a.id, a.email])));
      },
      () => {
        // The rows stay without their account.
      },
    );
    return () => {
      live = false;
    };
  }, [client, severalAccounts]);

  useEffect(() => {
    let live = true;
    client.trustedSenders().then(
      (list) => {
        if (!live) return;
        setSenders(list);
        setLoadError(null);
      },
      (e: unknown) => {
        if (live) setLoadError(e instanceof Error ? e.message : String(e));
      },
    );
    return () => {
      live = false;
    };
  }, [client, attempt]);

  const remove = (sender: TrustedSenderWire) => {
    setRemoving(sender.id);
    setProblem(null);
    setSaid("");
    client.removeTrustedSender(sender.id).then(
      () => {
        if (!alive.current) return;
        setRemoving(null);
        setSenders((list) => (list ?? []).filter((s) => s.id !== sender.id));
        setSaid(`Remote images from ${sender.address} will be blocked again from now on.`);
        // The row and its button are gone: keep the keyboard in the card.
        heading.current?.focus();
      },
      (e: unknown) => {
        if (!alive.current) return;
        setRemoving(null);
        setProblem(e instanceof Error ? e.message : String(e));
      },
    );
  };

  return (
    <section className="set-card" aria-labelledby={headingId}>
      <div className="set-head">
        <span className="set-icon on" aria-hidden="true">
          <Icon name="image" />
        </span>
        <div>
          <h2 className="set-title" id={headingId} ref={heading} tabIndex={-1}>
            Always Load Images From
          </h2>
          <p className="set-desc">
            Remote images in mail from these senders load by themselves, never in Junk. Each one was
            added with Always Load From … and only for that exact address, after your mail server
            confirmed the sender.{" "}
            {app === "web"
              ? "The list is kept with your mail on the WeMailIt server."
              : "The list is kept with your mail on this computer."}
          </p>
        </div>
      </div>
      <div className="set-body">
        {senders === null ? (
          loadError === null ? (
            <p className="sync-foot" role="status">
              Loading…
            </p>
          ) : (
            <div className="sync-problem" role="alert">
              <p>{loadError}</p>
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => {
                  setLoadError(null);
                  setAttempt((n) => n + 1);
                }}
              >
                Try Again
              </button>
            </div>
          )
        ) : senders.length === 0 ? (
          <p className="sync-foot">
            No senders yet. Remote images are blocked until you choose Load Images.
          </p>
        ) : (
          <ul className="sender-list" aria-labelledby={headingId}>
            {senders.map((s) => {
              const account = severalAccounts ? accountNames.get(s.accountId) : undefined;
              return (
                <li key={s.id} className="sender-row">
                  <span className="sender-address">
                    {s.address}
                    {account && <span className="sender-account">For {account}</span>}
                  </span>
                  <button
                    type="button"
                    className="btn btn-ghost"
                    aria-label={
                      account ? `Remove ${s.address} for ${account}` : `Remove ${s.address}`
                    }
                    disabled={removing !== null}
                    onClick={() => {
                      remove(s);
                    }}
                  >
                    {removing === s.id ? "Removing…" : "Remove"}
                  </button>
                </li>
              );
            })}
          </ul>
        )}
        {problem !== null && (
          <p className="sync-error" role="alert">
            {problem}
          </p>
        )}
        <p className="sync-foot" role="status">
          {said}
        </p>
      </div>
    </section>
  );
}
