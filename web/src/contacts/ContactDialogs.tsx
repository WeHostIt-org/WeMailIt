// The questions of round two (design/mockups/contacts.html, views 2, 3 and 7): discard
// changes, delete, changed on the server, and Add To Contacts. Every name in them came
// from the mail server or a message and is text only.

import { useId, useState } from "react";

import { useBackStep } from "../layout/hooks.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import type { DiffRow } from "./contactEdit.ts";
import type { BookChoice } from "./ContactEditor.tsx";
import "./contacts.css";

/** "Discard Your Changes?": Keep Editing (focused) or Discard Changes. */
export function DiscardDialog({
  name,
  fallback = "the new contact",
  madeContacts = [],
  onKeep,
  onDiscard,
}: {
  /** The contact's (or event's) name, or "" for a new one without one. */
  name: string;
  /** What to say when there is no name ("the new contact", "the new event"). */
  fallback?: string;
  /** People already saved as new contacts by the list editor: they stay either way. */
  madeContacts?: string[];
  onKeep: () => void;
  onDiscard: () => void;
}) {
  const id = useId();
  return (
    <Modal titleId={`${id}-t`} onClose={onKeep} role="alertdialog">
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        Discard Your Changes?
      </h2>
      <p className="dlg-text">
        Your changes to <b>{name || fallback}</b> are not saved yet.
      </p>
      {madeContacts.length > 0 && (
        <p className="dlg-text">
          {madeContacts.length === 1
            ? `${madeContacts[0] ?? "The new contact"} was already saved as a new contact and stays in the address book.`
            : `${madeContacts.join(", ")} were already saved as new contacts and stay in the address book.`}
        </p>
      )}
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

export interface DeleteItem {
  name: string;
  bookId: string;
  bookName: string;
  accountEmail: string;
  /** A list (B4): its members are not deleted. */
  list?: boolean;
  /** A list's member count. */
  members?: number;
}

/** "Delete Mira Okafor?" / "Delete 3 Contacts?": names the book and what is kept. */
export function DeleteDialog({
  items,
  busy,
  onCancel,
  onDelete,
}: {
  items: DeleteItem[];
  busy: boolean;
  onCancel: () => void;
  onDelete: () => void;
}) {
  const id = useId();
  const one = items.length === 1;
  const first = items[0];
  const books = [...new Set(items.map((i) => i.bookId))];
  const oneBook = books.length === 1 && first;
  if (one && first?.list) {
    const members = first.members ?? 0;
    return (
      <Modal titleId={`${id}-t`} onClose={onCancel} role="alertdialog">
        <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
          Delete The List “{first.name}”?
        </h2>
        <p className="dlg-text">
          {members === 1
            ? "Its 1 member is not deleted"
            : `Its ${String(members)} members are not deleted`}
          : only the list goes from <b>{first.bookName}</b>
          {first.accountEmail ? (
            <>
              {" "}
              on the mail server of <b>{first.accountEmail}</b>
            </>
          ) : (
            " on the mail server"
          )}
          , so it is gone in SOGo and in other apps that sync this book too.
        </p>
        <ul className="dlg-list">
          <li className="keep">
            <Icon name="checkCircle" size="sm" />
            <span>
              A copy is kept for 30 days under <b>Recently Deleted</b>, where Restore puts it back
              with the same members.
            </span>
          </li>
        </ul>
        <div className="acts">
          <button type="button" className="btn btn-secondary" data-autofocus onClick={onCancel}>
            Cancel
          </button>
          <button type="button" className="btn btn-danger" disabled={busy} onClick={onDelete}>
            <Icon name={busy ? "loader" : "trash"} size="sm" />
            Delete List
          </button>
        </div>
      </Modal>
    );
  }
  return (
    <Modal titleId={`${id}-t`} onClose={onCancel} role="alertdialog">
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        {one && first ? `Delete ${first.name}?` : `Delete ${String(items.length)} Contacts?`}
      </h2>
      <p className="dlg-text">
        {one ? "It is" : "They are"} deleted from{" "}
        {oneBook ? (
          <>
            <b>{first.bookName}</b>
            {first.accountEmail ? (
              <>
                {" "}
                on the mail server of <b>{first.accountEmail}</b>
              </>
            ) : (
              " on the mail server"
            )}
          </>
        ) : (
          "their address books on the mail server"
        )}
        , so {one ? "it disappears" : "they disappear"} in SOGo and on phones that sync{" "}
        {books.length === 1 ? "this book" : "these books"} too.
      </p>
      {!one && (
        <p className="dlg-text">
          {items
            .slice(0, 5)
            .map((i) => i.name)
            .join(", ")}
          {items.length > 5 ? ` and ${String(items.length - 5)} more` : ""}.
        </p>
      )}
      <ul className="dlg-list">
        <li className="risk">
          <Icon name="alert" size="sm" />
          <span>The mail server has no trash for contacts.</span>
        </li>
        <li className="keep">
          <Icon name="checkCircle" size="sm" />
          <span>
            WeMailIt keeps a copy for 30 days under <b>Recently Deleted</b>, where Restore puts{" "}
            {one ? "it" : "them"} back.
          </span>
        </li>
      </ul>
      <div className="acts">
        <button type="button" className="btn btn-secondary" data-autofocus onClick={onCancel}>
          Cancel
        </button>
        <button type="button" className="btn btn-danger" disabled={busy} onClick={onDelete}>
          <Icon name={busy ? "loader" : "trash"} size="sm" />
          {one ? "Delete Contact" : `Delete ${String(items.length)} Contacts`}
        </button>
      </div>
    </Modal>
  );
}

/** A cell of the difference: the value, "(removed)", or the value marked unchanged. */
function diffCell(value: string, changed: boolean, removed: boolean): string {
  if (!changed) return value ? `${value} (unchanged)` : "(unchanged)";
  if (removed) return "(removed)";
  return value || "(empty)";
}

/**
 * "This Contact Changed On The Server": what differs, then Discard or Apply. Escape (and
 * the phone's Back) go back to the editor with every change kept; only Discard My
 * Changes throws them away.
 */
export function ConflictDialog({
  name,
  when,
  rows,
  busy,
  phone = false,
  onKeep,
  onDiscard,
  onApply,
}: {
  name: string;
  /** "10:41", or "" when not known. */
  when: string;
  rows: DiffRow[];
  busy: boolean;
  phone?: boolean;
  /** Back to the editor, changes kept (nothing saved). */
  onKeep: () => void;
  onDiscard: () => void;
  onApply: () => void;
}) {
  const id = useId();
  const both = rows.some((r) => r.clash);
  useBackStep(phone, onKeep);
  return (
    <Modal titleId={`${id}-t`} onClose={onKeep} role="alertdialog" wide>
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        This Contact Changed On The Server
      </h2>
      <p className="dlg-text">
        Someone changed <b>{name}</b> in SOGo or on a phone{when ? ` at ${when}` : ""}, after you
        started editing. Nothing was saved.
      </p>
      <div className="c-diff-wrap">
        <table className="c-diff">
          <thead>
            <tr>
              <th scope="col">Field</th>
              <th scope="col">Your Change</th>
              <th scope="col">Now On The Server</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((r, i) => (
              <tr key={i}>
                <th scope="row">{r.field}</th>
                <td className={r.mineChanged ? undefined : "c-same"}>
                  {diffCell(r.mine, r.mineChanged, r.mineRemoved)}
                </td>
                <td className={r.serverChanged ? undefined : "c-same"}>
                  {diffCell(r.server, r.serverChanged, r.serverRemoved)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <p className="dlg-text">
        {both
          ? "Both changed the same field. Apply My Changes To The New Version uses yours for it and keeps the other changes."
          : "Your change and the other one touch different fields, so both can be kept."}
      </p>
      <div className="acts">
        <button type="button" className="btn btn-secondary" onClick={onDiscard} disabled={busy}>
          Discard My Changes
        </button>
        <button
          type="button"
          className="btn btn-primary"
          data-autofocus
          disabled={busy}
          onClick={onApply}
        >
          {busy && <Icon name="loader" size="sm" />}
          Apply My Changes To The New Version
        </button>
      </div>
    </Modal>
  );
}

/** Add To Contacts from a message: the name the sender gives, the address, and the book. */
export function AddToContactsDialog({
  givenName,
  address,
  choices,
  bookId: startBook,
  busy,
  error,
  bookNote = null,
  onCancel,
  onAdd,
  onMore,
}: {
  givenName: string;
  address: string;
  choices: BookChoice[];
  bookId: string | null;
  busy: boolean;
  error: string | null;
  /** Why Save In starts where it does (the account the message came to, or another). */
  bookNote?: string | null;
  onCancel: () => void;
  onAdd: (name: string, bookId: string) => void;
  onMore: ((name: string, bookId: string | null) => void) | null;
}) {
  const id = useId();
  const [name, setName] = useState(givenName);
  const [bookId, setBookId] = useState(startBook ?? choices[0]?.books[0]?.id ?? "");
  return (
    <Modal titleId={`${id}-t`} onClose={onCancel}>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          if (bookId && !busy) onAdd(name, bookId);
        }}
      >
        <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
          Add To Contacts
        </h2>
        <div className="dlg-body">
          <div className="field">
            <label htmlFor={`${id}-name`}>Name</label>
            <input
              className="input"
              id={`${id}-name`}
              value={name}
              maxLength={1000}
              autoComplete="off"
              data-autofocus
              aria-describedby={`${id}-name-h`}
              onChange={(e) => {
                setName(e.target.value);
              }}
            />
            <p className="help" id={`${id}-name-h`}>
              As the sender gives it in the message. Check it before saving.
            </p>
          </div>
          <div className="field">
            <span className="c-field-l" id={`${id}-addr-l`}>
              Email Address
            </span>
            <span className="c-mono" aria-labelledby={`${id}-addr-l`}>
              <bdi>{address}</bdi>
            </span>
          </div>
          <div className="field">
            <label htmlFor={`${id}-book`}>Save In</label>
            {choices.length > 0 ? (
              <select
                className="select"
                id={`${id}-book`}
                value={bookId}
                aria-describedby={bookNote ? `${id}-book-h` : undefined}
                onChange={(e) => {
                  setBookId(e.target.value);
                }}
              >
                {choices.map((c) => (
                  <optgroup key={c.accountId} label={c.email || "Mail Account"}>
                    {c.books.map((b) => (
                      <option key={b.id} value={b.id}>
                        {b.name}
                      </option>
                    ))}
                  </optgroup>
                ))}
              </select>
            ) : null}
            {choices.length > 0 && bookNote && (
              <p className="help" id={`${id}-book-h`}>
                {bookNote}
              </p>
            )}
            {choices.length > 0 ? null : (
              <p className="help" id={`${id}-book`}>
                There is no address book of your own to save in. Sync contacts in the Contacts
                window, then try again.
              </p>
            )}
          </div>
          {error && (
            <div className="callout bad" role="alert">
              <Icon name="alert" />
              <div>{error}</div>
            </div>
          )}
        </div>
        <div className="acts c-acts-split">
          {onMore && (
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() => {
                onMore(name, bookId || null);
              }}
            >
              Edit More Details…
            </button>
          )}
          <span className="spacer" />
          <button type="button" className="btn btn-secondary" onClick={onCancel}>
            Cancel
          </button>
          <button type="submit" className="btn btn-primary" disabled={busy || !bookId}>
            <Icon name={busy ? "loader" : "plus"} size="sm" />
            Add Contact
          </button>
        </div>
      </form>
    </Modal>
  );
}
