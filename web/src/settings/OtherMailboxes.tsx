/**
 * Other Mailboxes on Settings → Mail Accounts (design/mockups/add-another-mailbox.html): the
 * shared mailboxes an administrator gave you, added with one press and no password. Each
 * person's link is their own: Unlink here leaves the others' alone.
 */

import { useCallback, useEffect, useState } from "react";

import { McDialog } from "../admin/mailcow/Dialog.tsx";
import { failureText, linkedWhen } from "../admin/mailcow/text.ts";
import { names } from "../admin/ssoText.ts";
import { useClients } from "../api/clientsContext.ts";
import type { MailcowFailure } from "../api/mailcow.ts";
import type { AddedMailbox, OwnSharedMailboxes } from "../api/sharedMailboxes.ts";
import type { useToast } from "../twostep/useToast.tsx";
import { Icon } from "../ui/Icon.tsx";

type Toast = ReturnType<typeof useToast>["show"];

function NotAdded({ failure }: { failure: MailcowFailure }) {
  return (
    <div className="callout warn" role="alert">
      <Icon name="alert" />
      <div>
        <p>
          <strong>
            {failure.code === "network" ? "WeMailIt Did Not Answer." : "The Mailbox Was Not Added."}
          </strong>{" "}
          {failure.code === "network"
            ? "The mailbox may still be added. Reload the page to see."
            : failureText(failure)}
        </p>
      </div>
    </div>
  );
}

function addedText(m: AddedMailbox, nowMs: number): string {
  if (!m.connected)
    return "The mail server no longer accepts this link. Mail already downloaded can still be read.";
  const when = `Added ${linkedWhen(m.addedAt, nowMs)}.`;
  return m.others.length > 0
    ? `${when} Also added by ${names(m.others)}: you all see and change the same mail.`
    : `${when} Nobody else has added it in WeMailIt.`;
}

export function OtherMailboxes({
  toast,
  onMailChanged,
  onOpenMail,
}: {
  toast: Toast;
  /** A mailbox came into your Mail or left it. */
  onMailChanged?: (() => void) | undefined;
  onOpenMail?: (() => void) | undefined;
}) {
  const { mailcow } = useClients();
  const [nowMs] = useState(() => Date.now());
  const [state, setState] = useState<OwnSharedMailboxes | null>(null);
  const [loadFailure, setLoadFailure] = useState<MailcowFailure | null>(null);
  const [choosing, setChoosing] = useState(false);
  /** The address being added or connected again. */
  const [adding, setAdding] = useState<string | null>(null);
  const [failure, setFailure] = useState<MailcowFailure | null>(null);
  const [unlinking, setUnlinking] = useState<AddedMailbox | null>(null);

  const load = useCallback(() => {
    void mailcow.ownSharedMailboxes().then((r) => {
      if (r.kind === "ok") {
        setState(r.value);
        setLoadFailure(null);
      } else if (r.kind === "failed") setLoadFailure(r.failure);
    });
  }, [mailcow]);
  useEffect(() => {
    load();
  }, [load]);

  if (!state)
    return loadFailure ? (
      <p className="help" role="alert">
        Your other mailboxes could not be read. {failureText(loadFailure)}
      </p>
    ) : null;

  const add = async (address: string) => {
    setAdding(address);
    setFailure(null);
    try {
      const r = await mailcow.addSharedMailbox(address);
      if (r.kind === "ok") {
        setChoosing(false);
        if (r.value.result === "running")
          toast("Still Adding The Mailbox. Reload the page in a minute to see it.", "alert");
        else
          toast(
            "Mailbox Added. Its mail starts syncing.",
            "ok",
            onOpenMail && { label: "Open Mail", run: onOpenMail },
          );
        onMailChanged?.();
      } else if (r.kind === "failed") setFailure(r.failure);
      load();
    } finally {
      setAdding(null);
    }
  };

  const none = state.available.length === 0;
  return (
    <>
      <section className="set-card" aria-labelledby="ma-other-h">
        <header className="set-head">
          <span className={state.added.length > 0 ? "set-icon on" : "set-icon"}>
            <Icon name="users" />
          </span>
          <div>
            <h2 className="set-title" id="ma-other-h">
              Other Mailboxes
            </h2>
            <p className="set-desc">
              {!none || state.added.length > 0
                ? "Shared mailboxes an administrator has given you."
                : "No shared mailbox has been given to you. Ask an administrator if you need one."}
            </p>
          </div>
          <span className="head-act">
            <button
              type="button"
              className="btn btn-secondary"
              disabled={none}
              onClick={() => {
                setFailure(null);
                setChoosing(true);
              }}
            >
              <Icon name="plus" size="sm" />
              Add Another Mailbox
            </button>
          </span>
        </header>
        {!choosing && failure && <NotAdded failure={failure} />}
        {state.added.length === 0 && <p className="help">None yet.</p>}
        {state.added.map((m) => (
          <div className="ma-row" key={m.accountId}>
            <Icon name="mail" />
            <div className="t">
              <span className="nm">
                {m.address}
                {m.connected ? (
                  <span className="tag tag-on">Linked</span>
                ) : (
                  <span className="tag tag-warn">Not Connected</span>
                )}
              </span>
              <span className="s">{addedText(m, nowMs)}</span>
            </div>
            <div className="row-acts">
              {!m.connected && (
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={adding !== null}
                  onClick={() => {
                    void add(m.address);
                  }}
                >
                  <Icon name="refresh" size="sm" />
                  {adding === m.address ? "Connecting…" : "Connect Again"}
                </button>
              )}
              <button
                type="button"
                className="btn btn-secondary"
                aria-label={`Unlink ${m.address}`}
                disabled={adding !== null}
                onClick={() => {
                  setUnlinking(m);
                }}
              >
                Unlink
              </button>
            </div>
          </div>
        ))}
        {state.ownSharedWith.length > 0 && (
          <div className="ma-row">
            <Icon name="eye" />
            <div className="t">
              <span className="nm">Others Can Open Your Own Mailbox</span>
              <span className="s">
                It was a shared mailbox before it was yours, so{" "}
                {names(state.ownSharedWith.map((p) => p.name))} can still read it and send from it.
                Ask an administrator if you did not expect this.
              </span>
            </div>
          </div>
        )}
      </section>
      {choosing && (
        <McDialog
          title="Add Another Mailbox"
          wide
          onClose={() => {
            if (adding === null) setChoosing(false);
          }}
          actions={
            <button
              type="button"
              className="btn btn-ghost"
              data-autofocus
              disabled={adding !== null}
              onClick={() => {
                setChoosing(false);
              }}
            >
              Close
            </button>
          }
        >
          <p>Shared mailboxes an administrator has given you. You need no password.</p>
          {failure && <NotAdded failure={failure} />}
          {state.available.map((m) => (
            <div className="ma-row" key={m.address}>
              <Icon name="mail" />
              <div className="t">
                <span className="nm">{m.address}</span>
                <span className="s">
                  {m.others.length > 0
                    ? `Also used by ${names(m.others)}.`
                    : "Nobody else has added it yet."}
                </span>
              </div>
              <div className="row-acts">
                <button
                  type="button"
                  className="btn btn-primary"
                  aria-label={`Add ${m.address}`}
                  disabled={adding !== null}
                  onClick={() => {
                    void add(m.address);
                  }}
                >
                  <Icon name="plus" size="sm" />
                  {adding === m.address ? "Adding…" : "Add"}
                </button>
              </div>
            </div>
          ))}
          {adding !== null && (
            <p className="help" role="status">
              This can take up to half a minute.
            </p>
          )}
        </McDialog>
      )}
      {unlinking && (
        <UnlinkDialog
          mailbox={unlinking}
          onCancel={() => {
            setUnlinking(null);
          }}
          onDone={() => {
            setUnlinking(null);
            toast(`${unlinking.address} Unlinked.`);
            onMailChanged?.();
            load();
          }}
        />
      )}
    </>
  );
}

function UnlinkDialog({
  mailbox,
  onCancel,
  onDone,
}: {
  mailbox: AddedMailbox;
  onCancel: () => void;
  onDone: () => void;
}) {
  const { mailcow } = useClients();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const go = async () => {
    setBusy(true);
    setError(null);
    try {
      const r = await mailcow.unlinkSharedMailbox(mailbox.address);
      if (r.kind === "ok") onDone();
      else if (r.kind === "failed") setError(failureText(r.failure));
    } finally {
      setBusy(false);
    }
  };
  return (
    <McDialog
      title={`Unlink ${mailbox.address}?`}
      wide
      error={error}
      onClose={busy ? () => undefined : onCancel}
      actions={
        <>
          <button
            type="button"
            className="btn btn-ghost"
            data-autofocus
            disabled={busy}
            onClick={onCancel}
          >
            Cancel
          </button>
          <button
            type="button"
            className="btn btn-danger"
            disabled={busy}
            onClick={() => {
              void go();
            }}
          >
            {busy ? "Unlinking…" : "Unlink Mailbox"}
          </button>
        </>
      }
    >
      <ul className="ltm-effect">
        <li>
          The mailbox leaves your Mail at once. WeMailIt erases the app password it made for you and
          turns it off in Mailcow.
        </li>
        {mailbox.others.length > 0 && (
          <li>
            {names(mailbox.others)} {mailbox.others.length === 1 ? "keeps" : "keep"} it.
          </li>
        )}
        <li>
          No mail is deleted. The copy WeMailIt downloaded for you is hidden, and shown again if you
          add the mailbox again. You can, for as long as an administrator keeps you on its list.
        </li>
      </ul>
    </McDialog>
  );
}
