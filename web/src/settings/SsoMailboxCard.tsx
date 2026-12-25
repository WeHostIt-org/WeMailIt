/**
 * Settings → Mail Accounts: your mailbox when it is connected through single sign-on, not
 * with its password (design/mockups/single-sign-on-mail.html, view 1). Disconnect, and
 * Connect Mailbox after you disconnected it.
 */

import { useId, useState } from "react";

import { linkedWhen } from "../admin/mailcow/text.ts";
import { failureMessage } from "../admin/ssoText.ts";
import { useClients } from "../api/clientsContext.ts";
import type { OwnSsoMailbox } from "../api/peopleTypes.ts";
import { ErrorLine } from "../twostep/parts.tsx";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";

function note(box: OwnSsoMailbox, nowMs: number): string {
  const provider = box.providerName ?? "single sign-on";
  switch (box.state) {
    case "connected":
      return `Connected through ${provider}${box.connectedAt === null ? "" : ` ${linkedWhen(box.connectedAt, nowMs)}`}. No password was typed; WeMailIt uses an app password only it knows.`;
    case "stopped":
      return box.canConnect
        ? "The mail server no longer accepts its app password. Connect it again to read your mail."
        : "The mail server no longer accepts its app password. Ask an administrator of this server to connect it again.";
    case "connecting":
      return "WeMailIt is connecting it. This can take up to half a minute.";
    case "disconnected": {
      const when = box.disconnectedAt === null ? "" : ` ${linkedWhen(box.disconnectedAt, nowMs)}`;
      return box.disconnectedByYou
        ? `You disconnected it${when}. It does not connect by itself again.`
        : `An administrator disconnected it${when}. Ask them to connect it again.`;
    }
    case "sign_in_again":
      return `Sign out, then sign in with ${provider} again. WeMailIt then looks for it.`;
    case "blocked":
      return "Sign-in is blocked for it on the mail server. Ask an administrator of this server.";
    default:
      return "Open Mail to see how it stands, or ask an administrator of this server.";
  }
}

export function SsoMailboxCard({
  box,
  onChanged,
}: {
  box: OwnSsoMailbox;
  /** Connected or disconnected; `message` says which. */
  onChanged: (next: OwnSsoMailbox, message: string | null) => void;
}) {
  const { people } = useClients();
  const id = useId();
  const [nowMs] = useState(() => Date.now());
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const here = box.state === "connected" || box.state === "stopped";

  const connect = async () => {
    setBusy(true);
    setError(null);
    try {
      const next = await people.connectSsoMailbox();
      onChanged(next, next.state === "connected" ? `${next.address} Connected.` : null);
      if (next.state !== "connected" && next.state !== "connecting")
        setError("WeMailIt could not connect it now. Try again, or ask an administrator.");
    } catch (err: unknown) {
      setError(failureMessage(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="set-card" aria-labelledby={`${id}-h`}>
      <header className="set-head">
        <span className={here ? "set-icon on" : "set-icon"}>
          <Icon name="mail" />
        </span>
        <div>
          <h2 className="set-title" id={`${id}-h`}>
            Your Mailbox
          </h2>
          <p className="set-desc">The mailbox with your WeMailIt address.</p>
        </div>
      </header>
      <div className="ma-row">
        <Icon name="mail" />
        <div className="t">
          <span className="nm">
            {box.address}
            {box.state === "connected" ? (
              <span className="tag tag-on">Connected</span>
            ) : box.state === "stopped" ? (
              <span className="tag tag-warn">Stopped Working</span>
            ) : (
              <span className="tag">
                {box.state === "connecting" ? "Connecting" : "Not Connected"}
              </span>
            )}
            {here && <span className="tag tag-accent">Main Mailbox</span>}
          </span>
          <span className="s">{note(box, nowMs)}</span>
          <ErrorLine id={`${id}-err`} message={error} />
        </div>
        <div className="row-acts">
          {box.canConnect && (
            <button
              type="button"
              className="btn btn-secondary"
              disabled={busy}
              onClick={() => {
                void connect();
              }}
            >
              <Icon name="link" size="sm" />
              {busy ? "Connecting…" : box.state === "stopped" ? "Connect Again" : "Connect Mailbox"}
            </button>
          )}
          {here && (
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                setAsking(true);
              }}
            >
              <Icon name="x" size="sm" />
              Disconnect
            </button>
          )}
        </div>
      </div>
      {asking && (
        <DisconnectDialog
          address={box.address}
          onCancel={() => {
            setAsking(false);
          }}
          onDone={(next) => {
            setAsking(false);
            onChanged(next, `${box.address} Disconnected.`);
          }}
        />
      )}
    </section>
  );
}

function DisconnectDialog({
  address,
  onCancel,
  onDone,
}: {
  address: string;
  onCancel: () => void;
  onDone: (next: OwnSsoMailbox) => void;
}) {
  const { people } = useClients();
  const id = useId();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const go = async () => {
    setBusy(true);
    setError(null);
    try {
      onDone(await people.disconnectSsoMailbox());
    } catch (err: unknown) {
      setError(failureMessage(err));
      setBusy(false);
    }
  };

  return (
    <Modal titleId={`${id}-title`} onClose={busy ? () => undefined : onCancel} wide>
      <h2 className="dlg-title" id={`${id}-title`} tabIndex={-1}>
        Disconnect {address}?
      </h2>
      <ul className="dlg-list">
        {[
          "The mailbox leaves your Mail at once.",
          "WeMailIt erases its app password and turns it off in Mailcow.",
          "No mail is deleted. It does not connect by itself at your next sign-in; you can connect it again here.",
        ].map((text) => (
          <li key={text}>
            <Icon name="check" size="sm" />
            <span>{text}</span>
          </li>
        ))}
      </ul>
      <div className="dlg-body">
        <ErrorLine id={`${id}-err`} message={error} />
      </div>
      <div className="acts">
        <button
          type="button"
          className="btn btn-secondary"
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
          Disconnect Mailbox
        </button>
      </div>
    </Modal>
  );
}
