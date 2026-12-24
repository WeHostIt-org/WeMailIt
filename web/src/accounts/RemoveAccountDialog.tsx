/**
 * Remove Account (design/mockups/desktop-accounts.html, view 6). Cancel has the focus;
 * Enter or Escape keep the account. Nothing on the mail server changes.
 */

import { useEffect, useRef, useState } from "react";

import type { DesktopAccount, DesktopAccountsClient } from "../api/tauriAccounts.ts";
import { Icon, type IconName } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";

interface RemoveAccountDialogProps {
  client: DesktopAccountsClient;
  account: DesktopAccount;
  onClose: () => void;
  onRemoved: (account: DesktopAccount) => void;
}

const ITEMS: { icon: IconName; text: string; keep?: boolean }[] = [
  { icon: "trash", text: "Its downloaded mail is removed from this computer." },
  { icon: "key", text: "Its saved password is removed from Windows Credential Manager." },
  {
    icon: "check",
    text: "Nothing is deleted on the mail server. Your mail stays there.",
    keep: true,
  },
  {
    icon: "check",
    text: "You can add the account again later. Its mail is downloaded again when you press Send And Receive.",
    keep: true,
  },
];

export function RemoveAccountDialog({
  client,
  account,
  onClose,
  onRemoved,
}: RemoveAccountDialogProps) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  const remove = () => {
    if (busy) return;
    setBusy(true);
    setError(null);
    client.remove(account.id).then(
      () => {
        if (alive.current) onRemoved(account);
      },
      (err: unknown) => {
        if (!alive.current) return;
        setBusy(false);
        setError(err instanceof Error ? err.message : "The desktop app did not answer.");
      },
    );
  };

  return (
    <Modal titleId="rm-title" role="alertdialog" onClose={busy ? () => undefined : onClose}>
      <h2 className="dlg-title" id="rm-title" tabIndex={-1}>
        Remove {account.email}?
      </h2>
      <p className="dlg-text">This removes the account from this computer.</p>
      <ul className="dlg-list">
        {ITEMS.map((item) => (
          <li key={item.text} className={item.keep ? "keep" : undefined}>
            <Icon name={item.icon} size="sm" />
            <span>{item.text}</span>
          </li>
        ))}
      </ul>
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
          onClick={onClose}
        >
          Cancel
        </button>
        <button type="button" className="btn btn-danger" disabled={busy} onClick={remove}>
          <Icon name="trash" size="sm" />
          Remove Account
        </button>
      </div>
    </Modal>
  );
}
