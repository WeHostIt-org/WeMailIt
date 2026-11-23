/**
 * Settings in the web client (design/mockups/background-sync.html, view 5), opened with
 * the Settings button in the rail (or the drawer): a top bar with Back To Mail, and the
 * Settings navigation with Mail. The same frame as the desktop app's Settings
 * (accounts/DesktopSettings.tsx), rendered inside the mail window's grid.
 */

import { AccountMenu } from "../shell/AccountMenu.tsx";
import type { AccountProps } from "../shell/TopBar.tsx";
import { Icon } from "../ui/Icon.tsx";
import { MailSettingsPage } from "./MailSettingsPage.tsx";
import type { SyncSettingsClient } from "./syncSettings.ts";

export interface WebSettingsProps {
  client: SyncSettingsClient;
  /** Back To Mail. */
  onBack: () => void;
  /** The signed-in person: the account button opens the account menu. */
  account?: AccountProps | undefined;
  /** After the sync choice was saved. */
  onSaved?: (() => void) | undefined;
}

export function WebSettings({ client, onBack, account, onSaved }: WebSettingsProps) {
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
        {account && (
          <AccountMenu
            user={account.user}
            onSignOut={account.onSignOut}
            onOpenPage={account.onOpenPage}
          />
        )}
      </header>
      <main className="desktop-settings" id="main">
        <div className="desktop-settings__layout">
          <nav className="desktop-settings__nav admin-nav" aria-label="Settings">
            <p className="sub-head">Settings</p>
            <ul>
              <li>
                <button type="button" className="menu-item" aria-current="page">
                  <Icon name="refresh" size="sm" />
                  Mail
                </button>
              </li>
            </ul>
          </nav>
          <div className="page-inner">
            <MailSettingsPage client={client} app="web" onSaved={onSaved} />
          </div>
        </div>
      </main>
    </>
  );
}
