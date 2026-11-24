/**
 * Settings → Mail: Forget Recent Addresses (design/mockups/contacts.html, view 3,
 * decision 2). The addresses you sent to from WeMailIt are suggested when you write; this
 * forgets all of them after a question. Your contacts are not changed.
 */

import { useEffect, useId, useRef, useState } from "react";

import type { ContactsClient } from "../contacts/contactsClient.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";

export function ForgetRecentCard({
  client,
  app,
}: {
  client: Pick<ContactsClient, "forgetRecent">;
  app: "web" | "desktop";
}) {
  const id = useId();
  const headingId = `${id}-recent`;
  const titleId = `${id}-forget-title`;
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState("");
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  const forget = () => {
    setBusy(true);
    setError(null);
    client.forgetRecent(null).then(
      (n) => {
        if (!alive.current) return;
        setBusy(false);
        setAsking(false);
        setDone(
          n === 0
            ? "There were no recent addresses to forget."
            : `${String(n)} recent ${n === 1 ? "address" : "addresses"} forgotten.`,
        );
      },
      (e: unknown) => {
        if (!alive.current) return;
        setBusy(false);
        setError(e instanceof Error ? e.message : String(e));
      },
    );
  };

  return (
    <section className="set-card" aria-labelledby={headingId}>
      <div className="set-head">
        <span className="set-icon on" aria-hidden="true">
          <Icon name="contacts" />
        </span>
        <div>
          <h2 className="set-title" id={headingId}>
            Recently Written To
          </h2>
          <p className="set-desc">
            The addresses you sent mail to from WeMailIt (the last 500) are suggested when you
            write, under your contacts.{" "}
            {app === "web"
              ? "They are kept with your mail on the WeMailIt server."
              : "They are kept with your mail on this computer."}
          </p>
        </div>
      </div>
      <div className="set-body">
        <button
          type="button"
          className="btn btn-secondary"
          onClick={() => {
            setDone("");
            setError(null);
            setAsking(true);
          }}
        >
          <Icon name="trash" size="sm" />
          Forget Recent Addresses…
        </button>
        <p className="sync-foot" role="status">
          {done}
        </p>
      </div>
      {asking && (
        <Modal
          titleId={titleId}
          role="alertdialog"
          onClose={
            busy
              ? () => undefined
              : () => {
                  setAsking(false);
                }
          }
        >
          <h2 className="dlg-title" id={titleId} tabIndex={-1}>
            Forget Recent Addresses?
          </h2>
          <p className="dlg-text">
            WeMailIt forgets every address you wrote to, so none of them is suggested any more until
            you write to it again. Your contacts are not changed. This cannot be undone.
          </p>
          {error !== null && (
            <div className="callout bad dlg-error" role="alert">
              <Icon name="alert" />
              <div>
                <p>{error}</p>
              </div>
            </div>
          )}
          <div className="acts">
            <button
              type="button"
              className="btn btn-secondary"
              data-autofocus
              disabled={busy}
              onClick={() => {
                setAsking(false);
              }}
            >
              Cancel
            </button>
            <button type="button" className="btn btn-danger" disabled={busy} onClick={forget}>
              <Icon name="trash" size="sm" />
              Forget Recent Addresses
            </button>
          </div>
        </Modal>
      )}
    </section>
  );
}
