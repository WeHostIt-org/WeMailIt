/**
 * The frame of the settings pages opened from the account menu (Account Security and
 * Administration): Back To Mail, the page title, the account menu, and a toast.
 */

import type { ReactNode } from "react";

import type { SessionUser } from "../api/types.ts";
import { AccountMenu, type AccountPage } from "../shell/AccountMenu.tsx";
import { Icon } from "../ui/Icon.tsx";

interface SettingsShellProps {
  title: string;
  user: SessionUser;
  onBack: () => void;
  onSignOut: () => Promise<void>;
  onOpenPage: (page: AccountPage) => void;
  /** Side navigation beside the page (Administration). */
  nav?: ReactNode;
  children: ReactNode;
}

export function SettingsShell({
  title,
  user,
  onBack,
  onSignOut,
  onOpenPage,
  nav,
  children,
}: SettingsShellProps) {
  return (
    <div className="settings-shell">
      <header className="settings-bar">
        <button type="button" className="btn btn-ghost" onClick={onBack}>
          <Icon name="chevronLeft" size="sm" />
          Back To Mail
        </button>
        <span className="settings-sep" aria-hidden="true" />
        <span className="settings-bar-title">{title}</span>
        <span className="settings-spacer" />
        <AccountMenu user={user} onSignOut={onSignOut} onOpenPage={onOpenPage} />
      </header>
      <main className="settings-page" id="main">
        {nav ? (
          <div className="admin-layout">
            {nav}
            <div className="page-inner">{children}</div>
          </div>
        ) : (
          <div className="page-inner">{children}</div>
        )}
      </main>
    </div>
  );
}
