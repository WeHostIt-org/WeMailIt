/**
 * Administration · Single Sign-On, the mailboxes of the people who sign in with a provider
 * (design/mockups/single-sign-on-mail.html, view 3): the Mail column with the reason when
 * there is no mail, Connect Mailbox and Disconnect, and the notice when someone waits.
 */

import { useId, useState } from "react";

import type {
  RelinkResult,
  SingleSignOnAdmin,
  SsoMailcow,
  SsoPerson,
  SsoPersonMail,
  SsoProviderPeople,
} from "../api/types.ts";
import { ErrorLine } from "../twostep/parts.tsx";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { firstName, linkedWhen } from "./mailcow/text.ts";
import { capitalise, count, failureMessage } from "./ssoText.ts";

const NOT_READY: Record<Exclude<SsoMailcow, "ready">, string> = {
  not_mailcow: "The mail server is not a connected Mailcow",
  read_only_key: "Mailcow is connected with a read-only key",
  changes_off: "Mailcow changes are off",
};

interface Cell {
  tag: string;
  kind: "" | "tag-on" | "tag-warn" | "tag-bad";
  note: string;
}

function who(mail: SsoPersonMail, person: SsoPerson): string {
  switch (mail.by) {
    case "automatic":
      return "automatically";
    case "administrator":
      return `by ${mail.byName ?? "an administrator"}`;
    case "person":
      return `by ${firstName(person.name)}`;
    default:
      return "";
  }
}

/** The Mail column for one person. */
function mailCell(
  mail: SsoPersonMail,
  person: SsoPerson,
  provider: string,
  mailcow: SsoMailcow,
  nowMs: number,
): Cell {
  const when = mail.at === null ? "" : ` ${linkedWhen(mail.at, nowMs)}`;
  const bad = (note: string): Cell => ({ tag: "Not Connected", kind: "tag-bad", note });
  switch (mail.state) {
    case "connected":
      return { tag: "Connected", kind: "tag-on", note: `Connected ${who(mail, person)}${when}` };
    case "connecting":
      return { tag: "Connecting", kind: "", note: "This can take up to half a minute" };
    case "stopped":
      return {
        tag: "Stopped Working",
        kind: "tag-bad",
        note: "The mail server no longer accepts its app password",
      };
    case "waiting":
      return {
        tag: "Waiting For You",
        kind: "tag-warn",
        note: mailcow === "ready" ? "Mailbox found with this address" : NOT_READY[mailcow],
      };
    case "off":
      return { tag: "Not Connected", kind: "", note: `Mail is off for ${provider}` };
    case "no_mailbox":
      return {
        tag: "No Mailbox",
        kind: "",
        note:
          mail.reason === "address_differs"
            ? `${provider} sent another address at the last sign-in`
            : "Mailcow has no mailbox with this address",
      };
    case "not_connected":
      return bad(
        mail.other
          ? `The address belongs to ${mail.other.name} in WeMailIt`
          : "Connected before for another address or account",
      );
    case "blocked":
      return bad(
        mail.reason === "imap_off"
          ? "IMAP is off for this mailbox in Mailcow"
          : "Sign-in is blocked for this mailbox in Mailcow",
      );
    case "unavailable":
      return bad(
        mail.reason === "not_accepted"
          ? "The mail server did not accept the app password"
          : "Mailcow or the mail server did not answer",
      );
    case "disconnected":
      return {
        tag: "Not Connected",
        kind: "",
        note: capitalise(`disconnected ${who(mail, person)}${when}`),
      };
    case "sign_in_again":
      return { tag: "Not Checked Yet", kind: "", note: "Known when they next sign in" };
    case "not_checked":
    case "none":
      return { tag: "Not Checked Yet", kind: "", note: "Known when they next open Mail" };
  }
}

export function MailCell({
  person,
  provider,
  mailcow,
  nowMs,
}: {
  person: SsoPerson;
  provider: SsoProviderPeople;
  mailcow: SsoMailcow;
  nowMs: number;
}) {
  if (!person.mail)
    return person.status === "linked" ? (
      <span className="sub">Uses its own mailbox password</span>
    ) : (
      <span className="sub">After they are linked</span>
    );
  const cell = mailCell(person.mail, person, provider.buttonName, mailcow, nowMs);
  return (
    <>
      <span className={`tag ${cell.kind}`.trim()}>{cell.tag}</span>
      <span className="sub">{cell.note}</span>
    </>
  );
}

/** What the administrator can do about one person's mailbox. */
export function MailActions({
  person,
  mailcow,
  onConnect,
  onDisconnect,
  onOpenMailcow,
  onOpenPerson,
}: {
  person: SsoPerson;
  mailcow: SsoMailcow;
  onConnect: () => void;
  onDisconnect: () => void;
  onOpenMailcow: () => void;
  onOpenPerson: (address: string) => void;
}) {
  const mail = person.mail;
  if (!mail) return null;
  const { other } = mail;
  // One they disconnected themselves: an administrator can make that final.
  const theirs = mail.state === "disconnected" && mail.by !== "administrator";
  return (
    <>
      {mail.canConnect && (
        <button
          type="button"
          className="btn btn-secondary"
          disabled={mailcow !== "ready"}
          aria-label={`Connect Mailbox For ${person.name}`}
          onClick={onConnect}
        >
          <Icon name="link" size="sm" />
          Connect Mailbox
        </button>
      )}
      {(mail.state === "connected" || mail.state === "stopped" || theirs) && (
        <button
          type="button"
          className="btn btn-secondary"
          aria-label={`${theirs ? "Keep Mailbox Disconnected For" : "Disconnect Mailbox Of"} ${person.name}`}
          onClick={onDisconnect}
        >
          <Icon name="x" size="sm" />
          {theirs ? "Keep Disconnected" : "Disconnect"}
        </button>
      )}
      {mail.state === "blocked" && (
        <button
          type="button"
          className="btn btn-secondary"
          aria-label={`Open ${mail.mailbox} In Mailcow`}
          onClick={onOpenMailcow}
        >
          <Icon name="server" size="sm" />
          Open In Mailcow
        </button>
      )}
      {other && (
        <button
          type="button"
          className="btn btn-secondary"
          onClick={() => {
            onOpenPerson(mail.mailbox);
          }}
        >
          <Icon name="users" size="sm" />
          Open {other.name}
        </button>
      )}
    </>
  );
}

/** Someone signed in and waits for their mail. */
export function MailNotice({
  provider,
  mailcow,
  onOpenMailcow,
}: {
  provider: SsoProviderPeople;
  mailcow: SsoMailcow;
  onOpenMailcow: () => void;
}) {
  const id = useId();
  const n = provider.people.filter((p) => p.mail?.state === "waiting").length;
  if (n === 0) return null;
  if (mailcow !== "ready")
    return (
      <div className="callout warn" role="region" aria-labelledby={`${id}-h`}>
        <Icon name="alert" />
        <div>
          <p id={`${id}-h`}>
            <strong>
              {count(n, "Person Has", "People Have")} No Mail Because{" "}
              {mailcow === "changes_off"
                ? "Mailcow Changes Are Off"
                : mailcow === "read_only_key"
                  ? "The Mailcow Key Is Read-Only"
                  : "Mailcow Is Not Connected"}
              .
            </strong>
          </p>
          <p>WeMailIt cannot make app passwords for them until changes are allowed.</p>
          <p>
            <button type="button" className="btn btn-secondary" onClick={onOpenMailcow}>
              <Icon name="server" size="sm" />
              Open Mailcow
            </button>
          </p>
        </div>
      </div>
    );
  return (
    <div className="callout warn" role="region" aria-labelledby={`${id}-h`}>
      <Icon name="alert" />
      <div>
        <p id={`${id}-h`}>
          <strong>{count(n, "Person Is", "People Are")} Waiting For Mail.</strong>
        </p>
        <p>
          They signed in with {provider.buttonName} and a mailbox has their address. Connect it in
          People below when you know the address is theirs.
        </p>
      </div>
    </div>
  );
}

export type MailChange = "connect" | "disconnect";

/** Connect Mailbox and Disconnect Mailbox for one person. */
export function PersonMailboxDialog({
  change,
  provider,
  person,
  mail,
  run,
  onCancel,
  onDone,
}: {
  change: MailChange;
  provider: SsoProviderPeople;
  person: SsoPerson;
  mail: SsoPersonMail;
  /** Null: the confirmation was cancelled. */
  run: () => Promise<RelinkResult | null>;
  onCancel: () => void;
  onDone: (page: SingleSignOnAdmin) => void;
}) {
  const id = useId();
  const titleId = `${id}-title`;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const first = firstName(person.name);
  const connect = change === "connect";
  const keep = !connect && mail.state === "disconnected";

  const go = async () => {
    setBusy(true);
    setError(null);
    try {
      const result = await run();
      if (result === null) return;
      switch (result.kind) {
        case "ok":
          onDone(result.page);
          return;
        case "refused":
          setError(result.message);
          return;
        case "notFound":
          setError("This is no longer there. Reload the page.");
          return;
        case "confirmRequired":
          setError("Confirm it is you, then try again.");
          return;
      }
    } catch (err: unknown) {
      setError(failureMessage(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal titleId={titleId} onClose={busy ? () => undefined : onCancel} wide>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        {connect
          ? `Connect ${mail.mailbox} To ${person.name}?`
          : keep
            ? `Keep ${mail.mailbox} Disconnected?`
            : `Disconnect ${mail.mailbox} From ${person.name}?`}
      </h2>
      {connect && (
        <div className="dlg-body">
          <div className="callout warn">
            <Icon name="alert" />
            <p>
              <strong>Make Sure The Address Is {first}&rsquo;s.</strong> {provider.buttonName} sent
              it{mail.addressVerified ? "" : " but does not mark it as verified"}. {first} will be
              able to read all mail in this mailbox and send from it.
            </p>
          </div>
        </div>
      )}
      <ul className="dlg-list">
        {(connect
          ? [
              "Mailcow makes an app password that only WeMailIt knows.",
              "The mailbox’s own password does not change.",
            ]
          : keep
            ? [
                `${first} can no longer connect it again; only an administrator can.`,
                "No mail is deleted.",
              ]
            : [
                `${first} can still sign in, but has no mail in WeMailIt.`,
                "WeMailIt erases its app password and turns it off in Mailcow.",
                "No mail is deleted. It does not connect by itself again; you can connect it here.",
              ]
        ).map((text) => (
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
          className={connect ? "btn btn-primary" : "btn btn-danger"}
          disabled={busy}
          onClick={() => {
            void go();
          }}
        >
          {connect
            ? busy
              ? "Connecting…"
              : "Connect Mailbox"
            : keep
              ? "Keep Disconnected"
              : "Disconnect Mailbox"}
        </button>
      </div>
    </Modal>
  );
}
