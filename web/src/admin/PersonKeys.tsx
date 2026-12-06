/**
 * A person's passkeys and security keys in their panel on Administration → People
 * (design/mockups/passkeys.html, view 6; D15, D20): every key with its kind and use, the
 * removed ones dashed with who removed them, and Remove For A Person with a reason.
 *
 * No credential id or public key is ever shown: only the name the person gave the key.
 */

import { useEffect, useId, useState } from "react";

import type { AdminRemoveResult, PasskeyView } from "../api/passkeyTypes.ts";
import { adminKeyMeta, kindTag, NO_REASON, removalWhy } from "../passkeys/text.ts";
import { formatDay, NETWORK_ERROR } from "../twostep/text.ts";
import { ErrorLine } from "../twostep/parts.tsx";
import { Avatar } from "../ui/Avatar.tsx";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";

interface PersonKeysProps {
  person: { id: string; name: string; email: string };
  blocked: boolean;
  /** Reads the person's keys (null: the person no longer exists). */
  load: (userId: string) => Promise<PasskeyView[] | null>;
  /** Bumped by the page to read the keys again (after Block, Unblock, a reset). */
  revision: number;
  /** Remove For A Person; null when not offered (your own keys on the recovery sign-in). */
  onRemove: ((key: PasskeyView) => void) | null;
}

export function PersonKeys({ person, blocked, load, revision, onRemove }: PersonKeysProps) {
  const [keys, setKeys] = useState<PasskeyView[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [again, setAgain] = useState(0);

  useEffect(() => {
    let cancelled = false;
    load(person.id).then(
      (fresh) => {
        if (cancelled) return;
        setKeys(fresh ?? []);
        setFailed(false);
      },
      () => {
        if (!cancelled) setFailed(true);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [load, person.id, revision, again]);

  return (
    <div className="panel-sec">
      <h3>Passkeys And Security Keys</h3>
      {failed ? (
        <>
          <p className="help" role="alert">
            Their keys could not be loaded. {NETWORK_ERROR}
          </p>
          <button
            type="button"
            className="btn btn-secondary"
            onClick={() => {
              setFailed(false);
              setAgain((n) => n + 1);
            }}
          >
            Try Again
          </button>
        </>
      ) : keys === null ? (
        <p className="help" role="status">
          Loading…
        </p>
      ) : keys.length === 0 ? (
        <p className="help">None.</p>
      ) : (
        keys.map((k) =>
          k.state === "removed" ? (
            <div className="item gone" key={k.id}>
              <Icon name={k.label === "passkey" ? "passkey" : "usbKey"} size="sm" />
              <div>
                <b>{k.name}</b> <span className="tag">Removed</span>
                <div className="sub">
                  Removed
                  {k.removedAt !== undefined && ` ${formatDay(k.removedAt)}`}
                  {k.removedBy !== undefined && ` by ${k.removedBy}`}
                  {removalWhy(k.removedReason) !== null &&
                    ` · ${removalWhy(k.removedReason) ?? ""}`}
                </div>
              </div>
            </div>
          ) : (
            <div className="item" key={k.id}>
              <Icon name={kindTag(k) === "Passkey" ? "passkey" : "usbKey"} size="sm" />
              <div>
                <b>{k.name}</b>{" "}
                <span className={kindTag(k) === "Passkey" ? "tag tag-blue" : "tag"}>
                  {kindTag(k)}
                </span>{" "}
                <span className={k.use === "sign_in" ? "tag tag-on" : "tag"}>
                  {k.use === "sign_in" ? "Signs In" : "Second Step Only"}
                </span>
                {k.state === "paused" && (
                  <>
                    {" "}
                    <span className="tag tag-warn">Paused</span>
                  </>
                )}
                {k.state === "old_address" && (
                  <>
                    {" "}
                    <span className="tag tag-warn">For An Old Address</span>
                  </>
                )}
                <div className="sub">{adminKeyMeta(k)}</div>
                {onRemove && (
                  <div className="row-acts pk-admin-acts">
                    <button
                      type="button"
                      className="btn btn-secondary"
                      aria-label={`Remove ${k.name} for ${person.name}`}
                      onClick={() => {
                        onRemove(k);
                      }}
                    >
                      Remove
                    </button>
                  </div>
                )}
              </div>
            </div>
          ),
        )
      )}
      {blocked && keys !== null && keys.some((k) => k.state !== "removed") && (
        <p className="help">
          Every sign-in is refused while {person.name} is blocked, passkeys included. These keys are
          kept and work again after Unblock Person.
        </p>
      )}
      <p className="help">
        Removing a key ends every session where it was the first or second step. People manage their
        own keys on Sign-In Methods.
      </p>
    </div>
  );
}

interface RemoveForPersonDialogProps {
  person: { name: string; email: string };
  passkey: PasskeyView;
  /** Removes the key after Confirm It Is You; null when that was cancelled. */
  remove: (reason: string) => Promise<AdminRemoveResult | null>;
  /**
   * Confirm It Is You is open on top: the dialog hides but stays mounted, so the typed
   * reason, the waiting state and any error from the request are kept.
   */
  hidden: boolean;
  onCancel: () => void;
  onDone: () => void;
}

export function RemoveForPersonDialog({
  person,
  passkey,
  remove,
  hidden,
  onCancel,
  onDone,
}: RemoveForPersonDialogProps) {
  const id = useId();
  const titleId = `${id}-t`;
  const [reason, setReason] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const run = async () => {
    setBusy(true);
    setError(null);
    try {
      const result = await remove(reason.trim() || NO_REASON);
      if (result === null) return;
      switch (result.kind) {
        case "ok":
          onDone();
          return;
        case "notFound":
          setError("This key was already removed. Close this and look again.");
          break;
        case "invalid":
          setError(result.message);
          break;
        case "confirmRequired":
          setError("Confirm it is you, then try again.");
          break;
      }
    } catch (err: unknown) {
      setError(err instanceof Error && err.message ? err.message : NETWORK_ERROR);
    } finally {
      setBusy(false);
    }
  };

  const kind = kindTag(passkey);
  if (hidden) return null;
  // While the request runs, the dialog cannot be closed: its answer is shown here.
  const close = busy ? () => undefined : onCancel;
  return (
    <Modal titleId={titleId} role="alertdialog" wide onClose={close}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Remove {passkey.name} For {person.name}?
      </h2>
      <div className="dlg-who">
        <Avatar name={person.name} color={2} size="sm" />
        <span>
          <b>{person.name}</b>
          <span className="pm">
            {person.email} · {passkey.name} · {kind} · added {formatDay(passkey.createdAt)}
          </span>
        </span>
      </div>
      <ul className="dlg-list">
        <li>
          <Icon name="check" size="sm" />
          <span>It no longer signs {person.name} in and is no longer their second step.</span>
        </li>
        <li>
          <Icon name="check" size="sm" />
          <span>
            Sessions where it was the first or second step end now, and so do sign-ins waiting for
            it.
          </span>
        </li>
        <li>
          <Icon name="info" size="sm" />
          <span>
            It is kept, marked removed by you, and cannot be restored. They can add it again
            themselves.
          </span>
        </li>
      </ul>
      <div className="dlg-body">
        <div className="field">
          <label htmlFor={`${id}-r`}>
            Reason <span className="opt">(Optional)</span>
          </label>
          <input
            className="input"
            id={`${id}-r`}
            type="text"
            maxLength={200}
            placeholder="For example: key lost"
            aria-describedby={`${id}-rh`}
            value={reason}
            onChange={(e) => {
              setReason(e.target.value);
            }}
          />
          <p className="help" id={`${id}-rh`}>
            Shown to administrators and kept in the audit log.
          </p>
        </div>
        <ErrorLine id={`${id}-err`} message={error} />
      </div>
      <div className="acts">
        <button type="button" className="btn btn-secondary" disabled={busy} onClick={onCancel}>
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
          {busy ? "Removing…" : "Remove Key"}
        </button>
      </div>
    </Modal>
  );
}
