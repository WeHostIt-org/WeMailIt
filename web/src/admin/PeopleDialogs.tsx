/**
 * Block Person, Unblock and Add Person From Mailbox
 * (design/mockups/people-and-devices.html, views 4 and 5).
 */

import { useId, useState, type SubmitEvent } from "react";

import type {
  BlockOutcome,
  MailcowState,
  OrphanMailbox,
  PeopleResult,
  PersonPanel,
  PersonSummary,
} from "../api/peopleTypes.ts";
import { Avatar } from "../ui/Avatar.tsx";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { ErrorLine } from "../twostep/parts.tsx";
import { firstName } from "./peopleText.ts";
import { failureMessage } from "./ssoText.ts";

/** Why the Mailcow tick box is greyed, or null when it is offered. */
function mailcowWhy(state: MailcowState): string | null {
  switch (state) {
    case "read_only":
      return "Not available: Mailcow is set up read-only. An administrator can allow changes on Administration · Mailcow.";
    case "not_set_up":
      return "Not available: Mailcow is not set up. Without it, someone who knows the mail password can still sign in to the mailbox from other mail apps.";
    case "key_refused":
      return "Not available: Mailcow refuses the API key WeMailIt has. An administrator can enter a new key on Administration · Mailcow.";
    case "not_answering":
      return "Not available now: Mailcow did not answer the last check. Try again once it answers.";
    default:
      return null;
  }
}

/** Escape does nothing while an action is under way: it cannot be stopped. */
const noop = () => undefined;

/** Runs a people action and turns its refusals into a line in the dialog. */
async function settle<T>(
  run: () => Promise<PeopleResult<T> | null>,
  setError: (message: string | null) => void,
): Promise<({ kind: "ok" } & T) | null> {
  try {
    const result = await run();
    if (result === null) return null;
    switch (result.kind) {
      case "ok":
        return result;
      case "refused":
        setError(result.message);
        return null;
      case "notFound":
        setError("This person no longer exists. Reload the page.");
        return null;
      case "confirmRequired":
        setError("Confirm it is you, then try again.");
        return null;
    }
  } catch (err: unknown) {
    setError(failureMessage(err));
    return null;
  }
}

interface BlockDialogProps {
  person: PersonSummary;
  mailcow: MailcowState;
  canBlockMailcow: boolean;
  /** Mailcow has no mailbox with this address: there is nothing to block there. */
  noMailbox?: boolean;
  block: (
    signIn: boolean,
    mailcow: boolean,
  ) => Promise<PeopleResult<{ outcome: BlockOutcome; panel: PersonPanel }> | null>;
  onCancel: () => void;
  onDone: (outcome: BlockOutcome, panel: PersonPanel) => void;
}

export function BlockDialog({
  person,
  mailcow,
  canBlockMailcow: mailcowCan,
  noMailbox = false,
  block,
  onCancel,
  onDone,
}: BlockDialogProps) {
  const canBlockMailcow = mailcowCan && !noMailbox;
  const id = useId();
  const titleId = `${id}-title`;
  const [signIn, setSignIn] = useState(true);
  // Decision 7: both ticked; the Mailcow box only when Mailcow allows changes.
  const [inMailcow, setInMailcow] = useState(canBlockMailcow);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const why = noMailbox
    ? "Not available: Mailcow has no mailbox with this address, so there is nothing to block there."
    : canBlockMailcow
      ? null
      : mailcowWhy(mailcow);

  const go = async () => {
    setBusy(true);
    setError(null);
    const result = await settle(() => block(signIn, inMailcow && canBlockMailcow), setError);
    setBusy(false);
    if (result) onDone(result.outcome, result.panel);
  };

  return (
    <Modal titleId={titleId} onClose={busy ? noop : onCancel} wide>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Block {person.name}?
      </h2>
      <div className="dlg-who">
        <Avatar name={person.name} color={2} size="sm" />
        <span>
          <b>{person.name}</b>
          <span className="pm">{person.email}</span>
        </span>
      </div>
      <div className="dlg-body">
        <div className="check">
          <input
            type="checkbox"
            id={`${id}-signin`}
            checked={signIn}
            aria-describedby={`${id}-signin-h`}
            onChange={(e) => {
              setSignIn(e.target.checked);
            }}
          />
          <label htmlFor={`${id}-signin`}>Block WeMailIt Sign-In</label>
          <p className="help" id={`${id}-signin-h`}>
            Ends every session now, on the web and with single sign-on. Linked desktop apps lock at
            their next check-in. Refuses new sign-ins by every method. Stops background sync and
            removes the stored mail password.
          </p>
        </div>
        <div className="check">
          <input
            type="checkbox"
            id={`${id}-mailcow`}
            checked={inMailcow && canBlockMailcow}
            disabled={!canBlockMailcow}
            aria-describedby={`${id}-mailcow-h`}
            onChange={(e) => {
              setInMailcow(e.target.checked);
            }}
          />
          <label htmlFor={`${id}-mailcow`}>Block Sign-In To The Mailbox In Mailcow</label>
          {why ? (
            <p className="why" id={`${id}-mailcow-h`}>
              {why}
            </p>
          ) : (
            <p className="help" id={`${id}-mailcow-h`}>
              Nobody can sign in to {person.email} from any mail app or webmail. Mail still arrives
              in the mailbox. Mailcow applies it within about 5 minutes; mail apps already signed in
              may keep working until then.
            </p>
          )}
        </div>
        <div className="not-done">
          <p className="sub-head">Not Done</p>
          <ul className="dlg-list">
            <li>
              <Icon name="check" size="sm" className="ok" />
              <span>No mail is deleted, in Mailcow or in WeMailIt.</span>
            </li>
            <li>
              <Icon name="check" size="sm" className="ok" />
              <span>
                Mail already downloaded to a desktop app stays on that computer; the app locks it.
              </span>
            </li>
            <li>
              <Icon name="check" size="sm" className="ok" />
              <span>The mailbox, its aliases and its password in Mailcow are not changed.</span>
            </li>
          </ul>
        </div>
        <div className="callout">
          <Icon name="info" />
          <div>
            <p>
              Someone with full control of a computer can remove the desktop app and install it
              again as standalone. To stop access to the mailbox itself, block sign-in in Mailcow.
            </p>
          </div>
        </div>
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
          disabled={busy || (!signIn && !(inMailcow && canBlockMailcow))}
          onClick={() => {
            void go();
          }}
        >
          Block Person
        </button>
      </div>
    </Modal>
  );
}

interface UnblockDialogProps {
  person: PersonSummary;
  deviceNames: string[];
  mailcowBlocked: boolean;
  unblock: () => Promise<PeopleResult<{ panel: PersonPanel }> | null>;
  onCancel: () => void;
  onDone: (panel: PersonPanel) => void;
}

export function UnblockDialog({
  person,
  deviceNames,
  mailcowBlocked,
  unblock,
  onCancel,
  onDone,
}: UnblockDialogProps) {
  const id = useId();
  const titleId = `${id}-title`;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const first = firstName(person.name);

  const go = async () => {
    setBusy(true);
    setError(null);
    const result = await settle(unblock, setError);
    setBusy(false);
    if (result) onDone(result.panel);
  };

  return (
    <Modal titleId={titleId} onClose={busy ? noop : onCancel}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Unblock {person.name}?
      </h2>
      <ul className="dlg-list">
        <li>
          <Icon name="check" size="sm" />
          <span>{first} can sign in to WeMailIt again, by every method they had.</span>
        </li>
        {deviceNames.length > 0 && (
          <li>
            <Icon name="check" size="sm" />
            <span>
              {deviceNames.join(", ")} {deviceNames.length === 1 ? "unlocks" : "unlock"} after{" "}
              {first} signs in again in the app.
            </span>
          </li>
        )}
        <li>
          <Icon name="check" size="sm" />
          <span>
            The mail password is not restored: it is stored again when {first} signs in with Mail
            Account or links the mailbox.
          </span>
        </li>
        {mailcowBlocked && (
          <li>
            <Icon name="info" size="sm" />
            <span>
              Sign-in to the mailbox stays blocked in Mailcow. Use{" "}
              <b>Allow Sign-In In Mailcow Again</b> for that.
            </span>
          </li>
        )}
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
          className="btn btn-primary"
          disabled={busy}
          onClick={() => {
            void go();
          }}
        >
          Unblock
        </button>
      </div>
    </Modal>
  );
}

interface AddFromMailboxDialogProps {
  mailbox: OrphanMailbox;
  add: (name: string) => Promise<PeopleResult<{ panel: PersonPanel }> | null>;
  onCancel: () => void;
  onDone: (panel: PersonPanel) => void;
}

export function AddFromMailboxDialog({
  mailbox,
  add,
  onCancel,
  onDone,
}: AddFromMailboxDialogProps) {
  const id = useId();
  const titleId = `${id}-title`;
  const [name, setName] = useState(mailbox.name);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const shown = mailbox.name || mailbox.address;

  const submit = async (e: SubmitEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (name.trim() === "") {
      setError("Enter a name.");
      return;
    }
    setBusy(true);
    setError(null);
    const result = await settle(() => add(name.trim()), setError);
    setBusy(false);
    if (result) onDone(result.panel);
  };

  return (
    <Modal titleId={titleId} onClose={busy ? noop : onCancel}>
      <form
        onSubmit={(e) => {
          void submit(e);
        }}
        noValidate
      >
        <h2 className="dlg-title" id={titleId} tabIndex={-1}>
          Add {shown}?
        </h2>
        <div className="dlg-who">
          <span className="avatar" aria-hidden="true">
            <Icon name="mail" size="sm" />
          </span>
          <span>
            <b>{shown}</b>
            <span className="pm">{mailbox.address} · Mailcow mailbox</span>
          </span>
        </div>
        <ul className="dlg-list">
          <li>
            <Icon name="check" size="sm" />
            <span>WeMailIt creates an account with this address, role User, with no password.</span>
          </li>
          <li>
            <Icon name="check" size="sm" />
            <span>
              {firstName(shown)} links the mailbox by signing in with Mail Account the first time.
              Nothing is sent to them.
            </span>
          </li>
          <li>
            <Icon name="check" size="sm" className="ok" />
            <span>Nothing changes in Mailcow.</span>
          </li>
        </ul>
        <div className="dlg-body">
          <div className="field">
            <label htmlFor={`${id}-name`}>Name</label>
            <input
              className="input"
              id={`${id}-name`}
              value={name}
              maxLength={100}
              autoComplete="off"
              aria-invalid={error !== null && name.trim() === ""}
              aria-describedby={error ? `${id}-err` : undefined}
              onChange={(e) => {
                setName(e.target.value);
              }}
            />
          </div>
          <ErrorLine id={`${id}-err`} message={error} />
        </div>
        <div className="acts">
          <button type="button" className="btn btn-secondary" disabled={busy} onClick={onCancel}>
            Cancel
          </button>
          <button type="submit" className="btn btn-primary" disabled={busy}>
            Add Person
          </button>
        </div>
      </form>
    </Modal>
  );
}
