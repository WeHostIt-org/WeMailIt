/**
 * The questions Settings → Filters asks (design/mockups/filters.html, view 5): Delete
 * Rule, Turn On Forwarding, and, before leaving the editor with changes, Discard. Each
 * opens over the page with Cancel ("Keep It Off", or "Keep Editing" from the editor) focused; Escape and
 * Cancel change nothing, and the focus goes back to where it was.
 */

import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";

export function DeleteRuleDialog({
  name,
  busy = false,
  onCancel,
  onDelete,
}: {
  name: string;
  /** A save is under way: Delete Rule waits for it. */
  busy?: boolean;
  onCancel: () => void;
  onDelete: () => void;
}) {
  return (
    <Modal titleId="flt-del-title" role="alertdialog" onClose={onCancel}>
      <h2 className="dlg-title flt-dlg-title" id="flt-del-title" tabIndex={-1}>
        Delete Rule “{name}”?
      </h2>
      <p className="dlg-text">
        The rule is removed from the mail server and stops acting on new mail.
      </p>
      <ul className="dlg-list">
        <li className="keep">
          <Icon name="check" size="sm" />
          <span>Mail it already moved, flagged or marked read stays as it is.</span>
        </li>
        <li>
          <Icon name="alert" size="sm" />
          <span>This cannot be undone in WeMailIt. To pause the rule instead, turn it off.</span>
        </li>
      </ul>
      <div className="acts">
        <button type="button" className="btn btn-secondary" data-autofocus onClick={onCancel}>
          Cancel
        </button>
        <button type="button" className="btn btn-danger" disabled={busy} onClick={onDelete}>
          <Icon name="trash" size="sm" />
          Delete Rule
        </button>
      </div>
    </Modal>
  );
}

export function ForwardDialog({
  name,
  address,
  fromEditor = false,
  onCancel,
  onConfirm,
}: {
  name: string;
  address: string;
  /** Asked by Save Rule: Cancel goes back to the editor ("Keep Editing"), nothing is saved. */
  fromEditor?: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const cancel = fromEditor ? "Keep Editing" : "Keep It Off";
  return (
    <Modal titleId="flt-fwd-title" role="alertdialog" wide onClose={onCancel}>
      <h2 className="dlg-title flt-dlg-title" id="flt-fwd-title" tabIndex={-1}>
        Forward Mail To {address}?
      </h2>
      <p className="dlg-text">
        The rule <b>{name}</b> will send a copy of every new message that matches to{" "}
        <b>{address}</b>.
      </p>
      <ul className="dlg-list">
        <li className="risk">
          <Icon name="forward" size="sm" />
          <span>
            Forwarded mail leaves this server. Whoever reads that address can read these messages.
          </span>
        </li>
        <li className="keep">
          <Icon name="check" size="sm" />
          <span>A copy always stays in this account.</span>
        </li>
        <li className="risk">
          <Icon name="key" size="sm" />
          <span>
            Forwarding rules are a common trick after a password is stolen. If you did not ask for
            this, choose {cancel} and change your mail password.
          </span>
        </li>
      </ul>
      <div className="acts">
        <button type="button" className="btn btn-secondary" data-autofocus onClick={onCancel}>
          {cancel}
        </button>
        <button type="button" className="btn btn-warn" onClick={onConfirm}>
          <Icon name="forward" size="sm" />
          Turn On Forwarding
        </button>
      </div>
    </Modal>
  );
}

export function DiscardDialog({
  title = "Discard Your Changes To This Rule?",
  onKeep,
  onDiscard,
}: {
  /** The question (Settings → Vacation Reply asks about the vacation reply). */
  title?: string | undefined;
  onKeep: () => void;
  onDiscard: () => void;
}) {
  return (
    <Modal titleId="flt-discard-title" role="alertdialog" onClose={onKeep}>
      <h2 className="dlg-title flt-dlg-title" id="flt-discard-title" tabIndex={-1}>
        {title}
      </h2>
      <p className="dlg-text">
        Your changes are not saved. Nothing on the mail server changes either way.
      </p>
      <div className="acts">
        <button type="button" className="btn btn-secondary" data-autofocus onClick={onKeep}>
          Keep Editing
        </button>
        <button type="button" className="btn btn-danger" onClick={onDiscard}>
          Discard Changes
        </button>
      </div>
    </Modal>
  );
}
