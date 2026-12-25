/**
 * Link To Me (design/mockups/link-to-me.html): "Your Access" in the selected mailbox, and
 * its dialogs. An administrator opens a mailbox in their own WeMailIt; WeMailIt makes the
 * app password in Mailcow and never shows it, not here either. Unlink is also on Settings →
 * Mail Accounts, so its dialog takes only what it needs.
 */

import { useId, useState } from "react";

import type { MailcowFailure, MailcowMailbox, MailcowResult, Unlinked } from "../../api/mailcow.ts";
import { Icon } from "../../ui/Icon.tsx";
import { McDialog } from "./Dialog.tsx";
import { ChangeButton, ChangeFailure, type Section } from "./shared.tsx";
import { failureText, firstName, linkedWhen, modeOf } from "./text.ts";
import "./linkToMe.css";

/** Why Link To Me is not possible for this mailbox now, or "". */
function linkWhy(box: MailcowMailbox, section: Section): string {
  if (section.status.recoverySession) return "Not from the recovery sign-in.";
  if (!section.connection.keyRefused && modeOf(section.connection) === "off")
    return "Changes are off. Allow them in the line above.";
  if (section.why) return section.why;
  if (box.state === "sign_in_blocked")
    return "Sign-in is blocked for this mailbox, so WeMailIt could not open it. Allow sign-in first.";
  if (box.state === "turned_off") return "This mailbox is turned off in Mailcow. Turn it on first.";
  if (box.protocols.imap === false)
    return "IMAP is off for this mailbox under Access By Protocol. Turn it on first.";
  return "";
}

function LinkFailure({ failure, onRetry }: { failure: MailcowFailure; onRetry: () => void }) {
  let kind = "warn";
  let title = "Not Linked.";
  let text = failureText(failure);
  switch (failure.code) {
    case "mailcow_refused":
      kind = "bad";
      title = "Mailcow Refused The Change.";
      text = `The app password was not made. Mailcow said: “${failure.message}” Nothing was changed.`;
      break;
    case "mail_authentication_failed":
      text =
        "Mailcow made the app password, but the mail server did not accept it. WeMailIt turned it off again and kept nothing. Mailcow may need a minute before a new app password works.";
      break;
    case "mailcow_outcome_unknown":
      title = "Mailcow Did Not Answer.";
      text =
        "WeMailIt cannot tell yet whether the app password was made. If it was, nobody has it. Try Again looks for it first and turns it off, then makes a new one.";
      break;
    case "network":
      title = "WeMailIt Did Not Answer.";
      text = "The mailbox may still be linked. Refresh shows how it stands.";
      break;
    default:
      break;
  }
  return (
    <div className={`callout ${kind}`} role="alert">
      <Icon name="alert" />
      <div>
        <p>
          <strong>{title}</strong> {text}
        </p>
        <div className="acts-row">
          <button type="button" className="btn btn-secondary" onClick={onRetry}>
            <Icon name="refresh" size="sm" />
            Try Again
          </button>
        </div>
      </div>
    </div>
  );
}

/** The "Your Access" section of the selected mailbox (D1). */
export function YourAccess({
  box,
  section,
  linking,
  failure,
  onLink,
  onRetry,
  onUnlink,
}: {
  box: MailcowMailbox;
  section: Section;
  /** This page is linking it right now. */
  linking: boolean;
  failure: MailcowFailure | null;
  onLink: () => void;
  onRetry: () => void;
  onUnlink: () => void;
}) {
  const id = useId();
  const { state, linkedAt, personName, others } = box.linkToMe;
  const why = linkWhy(box, section);
  const recovery = section.status.recoverySession;
  const openMail = section.openMail && (
    <button type="button" className="btn btn-secondary" onClick={section.openMail}>
      <Icon name="mail" size="sm" />
      Open Mail
    </button>
  );
  const unlink = (
    <ChangeButton
      label="Unlink"
      icon="x"
      why={recovery ? "Not from the recovery sign-in." : ""}
      whyShown={false}
      onClick={onUnlink}
    />
  );

  let body;
  if (linking || state === "linking")
    body = (
      <div className="mc-person-link" role="status">
        <Icon name="loader" className="spin" />
        <span className="t">
          <b>Linking to you.</b>{" "}
          {linking ? "This can take up to half a minute." : "Refresh shows the result."}
        </span>
      </div>
    );
  else if (state === "own" || state === "own_linked")
    body = (
      <div className={state === "own_linked" ? "mc-person-link on" : "mc-person-link"}>
        <Icon name={state === "own_linked" ? "checkCircle" : "mail"} />
        <span className="t">
          <b>This is your own mailbox.</b>{" "}
          {state === "own_linked"
            ? "You linked it under Settings, Mail Accounts."
            : "Link it with its password under Settings, Mail Accounts."}
        </span>
        {state === "own_linked" && openMail}
      </div>
    );
  else if (failure) body = <LinkFailure failure={failure} onRetry={onRetry} />;
  else if (state === "stopped")
    body = (
      <div className="callout warn">
        <Icon name="alert" />
        <div>
          <p>
            <strong>The Link Stopped Working.</strong> The mail server no longer accepts its app
            password. It was probably turned off or deleted in Mailcow. Mail already downloaded can
            still be read.
          </p>
          <div className="acts-row">
            <ChangeButton label="Link Again" icon="link" why={why} onClick={onLink} />
            {unlink}
          </div>
        </div>
      </div>
    );
  else if (state === "linked")
    body = (
      <div className="mc-person-link on">
        <Icon name="checkCircle" />
        <span className="t">
          <b>Linked to you</b>
          {linkedAt !== null ? ` ${linkedWhen(linkedAt, section.nowMs)}` : ""}. It is in Mail, under
          your own mailbox.
        </span>
        {openMail}
        {unlink}
      </div>
    );
  else
    body = (
      <>
        <p className="help">
          {personName !== null
            ? `Open ${firstName(personName)}'s mailbox in your own WeMailIt, without its password.`
            : "Read and send from this mailbox in your own WeMailIt, without its password."}
        </p>
        <div className="acts">
          <ChangeButton label="Link To Me" icon="link" why={why} onClick={onLink} />
        </div>
      </>
    );

  return (
    <section className="mc-det-sec" aria-labelledby={`${id}-h`}>
      <h3 id={`${id}-h`}>Your Access</h3>
      {body}
      {others.map((o, i) => (
        <p className="help" key={`${o.name}-${String(i)}`}>
          Also linked to <b>{o.name}</b> (administrator) since{" "}
          {linkedWhen(o.linkedAt, section.nowMs).replace(/^on /, "")}.
        </p>
      ))}
    </section>
  );
}

/** "Link {address} To You?" (D5: a person's mailbox needs the tick). */
export function LinkToMeDialog({
  box,
  hidden,
  onCancel,
  onLink,
}: {
  box: MailcowMailbox;
  /** Confirm It Is You is open in its place. */
  hidden: boolean;
  onCancel: () => void;
  onLink: (allowed: boolean) => void;
}) {
  const id = useId();
  const [tick, setTick] = useState(false);
  const person = box.linkToMe.personName;
  const first = person === null ? "" : firstName(person);
  if (hidden) return null;
  return (
    <McDialog
      title={`Link ${box.address} To You?`}
      wide
      onClose={onCancel}
      actions={
        <>
          <button type="button" className="btn btn-ghost" data-autofocus onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={person !== null && !tick}
            onClick={() => {
              onLink(tick);
            }}
          >
            Link Mailbox
          </button>
        </>
      }
    >
      {person !== null && (
        <div className="callout warn">
          <Icon name="alert" />
          <p>
            <strong>This Is {person}&rsquo;s Mailbox.</strong> You will be able to read all of{" "}
            {first}&rsquo;s mail, calendars and contacts, and send as {first}. {first} can see in
            their settings that you have access.
          </p>
        </div>
      )}
      <ul className="ltm-effect">
        <li>Mailcow makes an app password that only WeMailIt knows. You will not see it.</li>
        <li>The mailbox&rsquo;s own password does not change.</li>
        <li>
          It appears in your Mail beside your own mailbox. What you read, move or delete there
          changes for everyone who uses it.
        </li>
      </ul>
      {person !== null && (
        <div className="check">
          <input
            type="checkbox"
            id={`${id}-ok`}
            checked={tick}
            onChange={(e) => {
              setTick(e.target.checked);
            }}
          />
          <label htmlFor={`${id}-ok`}>I am allowed to open this mailbox</label>
        </div>
      )}
    </McDialog>
  );
}

/** While it links. The server does not report each step, so none is shown as finished. */
export function LinkingDialog({ address, onClose }: { address: string; onClose: () => void }) {
  return (
    <McDialog
      title={`Linking ${address}`}
      onClose={onClose}
      actions={
        <button type="button" className="btn btn-secondary" data-autofocus onClick={onClose}>
          Close
        </button>
      }
    >
      <p className="ltm-now" role="status">
        <Icon name="loader" className="spin" />
        Working. This can take up to half a minute.
      </p>
      <ol className="ltm-effect">
        <li>Mailcow makes the app password.</li>
        <li>WeMailIt checks that it opens the mailbox.</li>
        <li>The mailbox is added to your Mail.</li>
      </ol>
      <p className="help">
        You can close this. Linking continues, and the result shows under Your Access.
      </p>
    </McDialog>
  );
}

/** "Unlink {address} From You?" (D11, D12). */
export function UnlinkFromMeDialog({
  address,
  changesOn,
  unlink,
  onCancel,
  onDone,
}: {
  address: string;
  /** WeMailIt may change things in Mailcow now: it can turn the app password off. */
  changesOn: boolean;
  /** Runs Unlink with Confirm It Is You; null when the person cancelled. */
  unlink: () => Promise<MailcowResult<Unlinked> | null>;
  onCancel: () => void;
  onDone: (message: string) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<MailcowFailure | null>(null);
  const run = async () => {
    setBusy(true);
    setFailure(null);
    try {
      const r = await unlink();
      if (!r || r.kind === "confirmRequired") return;
      if (r.kind === "failed") setFailure(r.failure);
      else
        onDone(
          r.value.appPassword === "turned_off"
            ? `Done: ${address} is unlinked from you, and its app password is turned off in Mailcow.`
            : `Done: ${address} is unlinked from you. Its app password is still on in Mailcow, but nobody has it.`,
        );
    } finally {
      setBusy(false);
    }
  };
  return (
    <McDialog
      title={`Unlink ${address} From You?`}
      wide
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
              void run();
            }}
          >
            {busy ? "Unlinking…" : "Unlink Mailbox"}
          </button>
        </>
      }
    >
      {failure && (
        <ChangeFailure
          failure={failure}
          what={`Unlinking ${address}`}
          whether={`${address} was unlinked`}
          retryNote="Unlink Mailbox again does no harm."
        />
      )}
      {!changesOn && (
        <div className="callout warn">
          <Icon name="alert" />
          <p>
            <strong>The App Password Stays On In Mailcow.</strong> Changes are off, so WeMailIt
            cannot turn it off there. WeMailIt erases its own copy, so nobody has it any more. You
            can turn it off later under App Passwords.
          </p>
        </div>
      )}
      <ul className="ltm-effect">
        <li>The mailbox leaves your Mail at once.</li>
        {changesOn && (
          <li>WeMailIt turns off its app password in Mailcow and erases its own copy.</li>
        )}
        <li>
          No mail is deleted. The mail WeMailIt downloaded is hidden, and shown again if you link
          the mailbox again.
        </li>
      </ul>
    </McDialog>
  );
}
