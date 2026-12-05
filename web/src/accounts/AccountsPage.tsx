/**
 * Settings → Accounts (design/mockups/desktop-accounts.html, view 1): the mail accounts
 * on this computer, each with its servers, last sync and status, and Change Password,
 * Server Settings and Remove Account.
 *
 * The status comes from the last sync or check of the account, kept by the desktop app
 * across restarts; an account that was never synced or checked shows none.
 */

import { useEffect, useRef, useState } from "react";

import type { DesktopAccount, DesktopAccountsClient } from "../api/tauriAccounts.ts";
import { focusIfReady } from "../ui/focusRequest.ts";
import { Icon } from "../ui/Icon.tsx";
import { ChangePasswordDialog } from "./ChangePasswordDialog.tsx";
import { RemoveAccountDialog } from "./RemoveAccountDialog.tsx";
import { ServerSettingsDialog } from "./ServerSettingsDialog.tsx";
import { failedSyncLine, portLabel, syncedLabel, syncWhen } from "./text.ts";

interface AccountsPageProps {
  client: DesktopAccountsClient;
  /** The accounts, or null while loading; an error text when they could not be read. */
  accounts: DesktopAccount[] | null;
  loadError: string | null;
  onRetry: () => void;
  onAdd: () => void;
  /** An account was changed or removed: read the list again. */
  onChanged: () => void;
  toast: (message: string) => void;
  /** The page's clock (tests). */
  now?: () => Date;
}

type Dialog = { kind: "password" | "server" | "remove"; account: DesktopAccount } | null;

function StatusTag({ account }: { account: DesktopAccount }) {
  switch (account.state?.status) {
    case "connected":
      return (
        <span className="tag tag-on">
          <Icon name="check" size="sm" />
          Connected
        </span>
      );
    case "password_needed":
      return (
        <span className="tag tag-warn">
          <Icon name="key" size="sm" />
          Password Needed
        </span>
      );
    case "cannot_connect":
      return (
        <span className="tag tag-bad">
          <Icon name="alert" size="sm" />
          Cannot Connect
        </span>
      );
    default:
      return null;
  }
}

function AccountCard({
  account: a,
  now,
  onPassword,
  onServer,
  onRemove,
}: {
  account: DesktopAccount;
  now: Date;
  onPassword: () => void;
  onServer: () => void;
  onRemove: () => void;
}) {
  const h = `acct-${a.id}`;
  const state = a.state;
  const needsPassword = state?.status === "password_needed";
  const cannotConnect = state?.status === "cannot_connect";
  return (
    <section className="set-card account-card" aria-labelledby={`${h}-h`}>
      <header className="set-head">
        <span className={state?.status === "connected" ? "set-icon on" : "set-icon"}>
          <Icon name="mail" />
        </span>
        <div>
          <h2 className="set-title" id={`${h}-h`} tabIndex={-1}>
            {a.email}
          </h2>
          <p className="set-desc">
            Sent As {a.displayName} · {a.kind === "mailcow" ? "Mailcow" : "IMAP"}
          </p>
        </div>
        <span className="head-act">
          <StatusTag account={a} />
        </span>
      </header>
      {state && needsPassword && (
        <div className="acct-note indent">
          <div className="callout warn">
            <Icon name="key" />
            <div>
              <p>
                <strong>The mail server no longer accepts the saved password.</strong> It was
                refused on {syncWhen(state.at, now)}. Mail already downloaded is still here. Enter
                the new password to sync this account again.
              </p>
            </div>
          </div>
        </div>
      )}
      {state && cannotConnect && (
        <div className="acct-note indent">
          <div className="callout bad">
            <Icon name="alert" />
            <div>
              <p>
                <strong>
                  Could not reach {a.imap.host} on {syncWhen(state.at, now)}.
                </strong>{" "}
                It may be a short outage: press Sync again later. If it keeps happening, check the
                Server Settings.
              </p>
            </div>
          </div>
        </div>
      )}
      <dl className="account-kv">
        <div className="kv-row indent">
          <dt>Incoming (IMAP)</dt>
          <dd>
            <span className="mono">{a.imap.host}</span>
            <span className="faint">Port {portLabel(a.imap)}</span>
          </dd>
        </div>
        <div className="kv-row indent">
          <dt>Outgoing (SMTP)</dt>
          <dd>
            <span className="mono">{a.smtp.host}</span>
            <span className="faint">Port {portLabel(a.smtp)}</span>
          </dd>
        </div>
        <div className="kv-row indent">
          <dt>Last Synced</dt>
          <dd>
            {syncedLabel(a.lastSyncedAt, now)}
            {state && (needsPassword || cannotConnect) && (
              <span className="faint">{failedSyncLine(state.at, now, needsPassword)}</span>
            )}
          </dd>
        </div>
      </dl>
      <div className="acct-acts indent">
        <button
          type="button"
          className={needsPassword ? "btn btn-primary" : "btn btn-secondary"}
          id={`${h}-pw`}
          aria-label={`Change Password For ${a.email}`}
          onClick={onPassword}
        >
          <Icon name="key" size="sm" />
          Change Password
        </button>
        <button
          type="button"
          className="btn btn-secondary"
          id={`${h}-srv`}
          aria-label={`Server Settings For ${a.email}`}
          onClick={onServer}
        >
          <Icon name="server" size="sm" />
          Server Settings
        </button>
        <span className="acct-spacer" />
        <button
          type="button"
          className="btn btn-ghost danger"
          id={`${h}-rm`}
          aria-label={`Remove Account ${a.email}`}
          onClick={onRemove}
        >
          <Icon name="trash" size="sm" />
          Remove Account
        </button>
      </div>
    </section>
  );
}

export function AccountsPage({
  client,
  accounts,
  loadError,
  onRetry,
  onAdd,
  onChanged,
  toast,
  now = () => new Date(),
}: AccountsPageProps) {
  const [dialog, setDialog] = useState<Dialog>(null);
  const title = useRef<HTMLHeadingElement>(null);
  const focusNext = useRef<string | null>(null);

  useEffect(() => {
    title.current?.focus();
  }, []);

  useEffect(() => {
    const target = focusNext.current;
    if (!target || dialog) return;
    // Kept until the button is shown, enabled and focused (an effect from an earlier
    // render must not use it up).
    if (focusIfReady(document.getElementById(target))) focusNext.current = null;
  });

  const list = accounts ?? [];
  const today = now();

  let body;
  if (loadError !== null) {
    body = (
      <div className="callout bad" role="alert">
        <Icon name="alert" />
        <div>
          <p>{loadError}</p>
          <p>
            <button type="button" className="link-btn" onClick={onRetry}>
              Try Again
            </button>
          </p>
        </div>
      </div>
    );
  } else if (accounts === null) {
    body = <p role="status">Loading Accounts…</p>;
  } else if (list.length === 0) {
    body = (
      <section className="set-card" aria-labelledby="acct-empty-h">
        <div className="account-empty">
          <span className="account-empty__icon">
            <Icon name="mail" size="lg" />
          </span>
          <h2 id="acct-empty-h">No Mail Accounts Yet</h2>
          <p>
            Add a mail account to read and send its mail in WeMailIt. Your password is checked with
            the mail server and saved in Windows Credential Manager.
          </p>
          <button type="button" className="btn btn-primary" id="acct-add-empty" onClick={onAdd}>
            <Icon name="plus" size="sm" />
            Add Account
          </button>
        </div>
      </section>
    );
  } else {
    body = list.map((a) => (
      <AccountCard
        key={a.id}
        account={a}
        now={today}
        onPassword={() => {
          setDialog({ kind: "password", account: a });
        }}
        onServer={() => {
          setDialog({ kind: "server", account: a });
        }}
        onRemove={() => {
          setDialog({ kind: "remove", account: a });
        }}
      />
    ));
  }

  return (
    <>
      <p className="crumbs">Settings</p>
      <div className="page-head">
        <div>
          <h1 className="page-title" id="acct-h" tabIndex={-1} ref={title}>
            Accounts
          </h1>
          <p className="lede">
            The mail accounts on this computer. WeMailIt syncs them when you press Sync in the mail
            window.
          </p>
        </div>
        {list.length > 0 && (
          <button type="button" className="btn btn-primary" id="acct-add" onClick={onAdd}>
            <Icon name="plus" size="sm" />
            Add Account
          </button>
        )}
      </div>
      <div className="page-sections">{body}</div>

      {dialog?.kind === "password" && (
        <ChangePasswordDialog
          client={client}
          account={dialog.account}
          onClose={() => {
            setDialog(null);
          }}
          onSaved={(saved) => {
            setDialog(null);
            focusNext.current = `acct-${saved.id}-pw`;
            toast(
              `Password saved for ${saved.email}. Press Sync in the mail window to download new mail.`,
            );
            onChanged();
          }}
        />
      )}
      {dialog?.kind === "server" && (
        <ServerSettingsDialog
          client={client}
          account={dialog.account}
          onClose={() => {
            setDialog(null);
          }}
          onSaved={(saved, mailRemoved) => {
            setDialog(null);
            focusNext.current = `acct-${saved.id}-srv`;
            toast(
              mailRemoved
                ? `Server settings saved for ${saved.email}. Its downloaded mail was removed; press Sync to download it from ${saved.imap.host}.`
                : `Server settings saved for ${saved.email}. The downloaded mail was kept.`,
            );
            onChanged();
          }}
          onChangePassword={(account) => {
            setDialog({ kind: "password", account });
          }}
        />
      )}
      {dialog?.kind === "remove" && (
        <RemoveAccountDialog
          client={client}
          account={dialog.account}
          onClose={() => {
            setDialog(null);
          }}
          onRemoved={(removed) => {
            setDialog(null);
            focusNext.current = list.length > 1 ? "acct-h" : "acct-add-empty";
            toast(
              `${removed.email} was removed from this computer. Nothing was deleted on the mail server.`,
            );
            onChanged();
          }}
        />
      )}
    </>
  );
}
