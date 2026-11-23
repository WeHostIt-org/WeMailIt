/**
 * Settings in the desktop app (design/mockups/desktop-accounts.html), opened with the
 * Settings button at the bottom of the rail: a top bar with Back To Mail, and the
 * Settings navigation with Accounts, Mail (when the engine runs) and Appearance. Rendered inside the mail window's
 * grid, in place of the top bar and the workspace.
 */

import { useCallback, useEffect, useRef, useState } from "react";

import type { DesktopAccount, DesktopAccountsClient } from "../api/tauriAccounts.ts";
import type { Person } from "../mail/model.ts";
import type { PreferencesApi } from "../preferences/usePreferences.ts";
import { AppearanceFields } from "../setup/desktop/AppearanceFields.tsx";
import { Avatar } from "../ui/Avatar.tsx";
import { Icon, type IconName } from "../ui/Icon.tsx";
import { InertButton } from "../ui/Inert.tsx";
import { MailSettingsPage } from "../settings/MailSettingsPage.tsx";
import type { SyncSettingsClient } from "../settings/syncSettings.ts";
import { AccountsPage } from "./AccountsPage.tsx";
import { AddAccountPage } from "./AddAccountPage.tsx";

type Page = "accounts" | "add" | "mail" | "appearance";

const NAV: { page: "accounts" | "mail" | "appearance"; icon: IconName; label: string }[] = [
  { page: "accounts", icon: "mail", label: "Accounts" },
  { page: "mail", icon: "refresh", label: "Mail" },
  { page: "appearance", icon: "palette", label: "Appearance" },
];

export interface DesktopSettingsProps {
  client: DesktopAccountsClient;
  prefs: PreferencesApi;
  toast: (message: string) => void;
  /** Back To Mail. */
  onBack: () => void;
  /** After an account was added, changed or removed, with how many there are now. */
  onAccountsChanged: (count: number) => void;
  /** The person shown on the account button (not available yet). */
  owner?: Person | undefined;
  /** How often mail syncs by itself (Settings → Mail); without it there is no Mail page. */
  sync?: SyncSettingsClient | null | undefined;
  /** After the sync choice was saved. */
  onSyncSaved?: (() => void) | undefined;
}

export function DesktopSettings({
  client,
  prefs,
  toast,
  onBack,
  onAccountsChanged,
  owner,
  sync,
  onSyncSaved,
}: DesktopSettingsProps) {
  const [page, setPage] = useState<Page>("accounts");
  const [accounts, setAccounts] = useState<DesktopAccount[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [reload, setReload] = useState(0);
  // Set when the list is read again after a change: App is told the new count.
  const changed = useRef(false);
  const tell = useRef(onAccountsChanged);
  useEffect(() => {
    tell.current = onAccountsChanged;
  });

  useEffect(() => {
    let cancelled = false;
    client.list().then(
      (list) => {
        if (cancelled) return;
        setAccounts(list);
        setLoadError(null);
        if (changed.current) {
          changed.current = false;
          tell.current(list.length);
        }
      },
      (err: unknown) => {
        if (cancelled) return;
        setLoadError(err instanceof Error ? err.message : "The desktop app did not answer.");
      },
    );
    return () => {
      cancelled = true;
    };
  }, [client, reload]);

  const refresh = useCallback(() => {
    changed.current = true;
    setReload((n) => n + 1);
  }, []);

  let content;
  if (page === "add") {
    content = (
      <AddAccountPage
        client={client}
        toast={toast}
        onCancel={() => {
          setPage("accounts");
        }}
        onAdded={(account) => {
          toast(`${account.email} was added. Press Sync in the mail window to download its mail.`);
          setPage("accounts");
          refresh();
        }}
      />
    );
  } else if (page === "mail" && sync) {
    content = <MailSettingsPage client={sync} app="desktop" onSaved={onSyncSaved} />;
  } else if (page === "appearance") {
    content = (
      <>
        <p className="crumbs">Settings</p>
        <div className="page-head">
          <div>
            <h1 className="page-title">Appearance</h1>
            <p className="lede">Changes apply straight away so you can see them.</p>
          </div>
        </div>
        <div className="appearance-page">
          <AppearanceFields prefs={prefs} idPrefix="s" />
        </div>
      </>
    );
  } else {
    content = (
      <AccountsPage
        client={client}
        accounts={accounts}
        loadError={loadError}
        onRetry={() => {
          setLoadError(null);
          setReload((n) => n + 1);
        }}
        onAdd={() => {
          setPage("add");
        }}
        onChanged={refresh}
        toast={toast}
      />
    );
  }

  const navPage = page === "add" ? "accounts" : page;

  return (
    <>
      <header className="topbar settings-topbar">
        <button type="button" className="btn btn-ghost" onClick={onBack}>
          <Icon name="chevronLeft" size="sm" />
          Back To Mail
        </button>
        <span className="settings-sep" aria-hidden="true" />
        <span className="settings-bar-title">Settings</span>
        <span className="settings-spacer" />
        {owner && (
          <InertButton label={`Account: ${owner.name}`} className="account-btn">
            <Avatar name={owner.name} color={owner.avatarColor} />
          </InertButton>
        )}
      </header>
      <main className="desktop-settings" id="main">
        <div className="desktop-settings__layout">
          <nav className="desktop-settings__nav admin-nav" aria-label="Settings">
            <p className="sub-head">Settings</p>
            <ul>
              {NAV.filter((n) => n.page !== "mail" || sync).map((n) => (
                <li key={n.page}>
                  <button
                    type="button"
                    className="menu-item"
                    aria-current={n.page === navPage ? "page" : undefined}
                    onClick={() => {
                      setPage(n.page);
                    }}
                  >
                    <Icon name={n.icon} size="sm" />
                    {n.label}
                  </button>
                </li>
              ))}
            </ul>
          </nav>
          <div className="page-inner" key={page}>
            {content}
          </div>
        </div>
      </main>
    </>
  );
}
