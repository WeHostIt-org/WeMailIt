/**
 * The frame of the settings pages opened from the account menu (Account Security and
 * Administration): Back To Mail, the page title, the account menu, and a toast. In a wide
 * window the navigation stands in the side column, as the folders do in Mail.
 */

import type { ReactNode } from "react";

import type { SessionUser } from "../api/types.ts";
import { useLayoutMode } from "../layout/hooks.ts";
import { AccountMenu, type AccountPage } from "../shell/AccountMenu.tsx";
import { SideBrand } from "../shell/SideBrand.tsx";
import { NetworkBackground } from "../signin/NetworkBackground.tsx";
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
  const layout = useLayoutMode();
  const side = nav !== undefined && layout === "desktop";
  const back = (
    <button type="button" className="btn btn-ghost" onClick={onBack}>
      <Icon name="chevronLeft" size="sm" />
      Back To Mail
    </button>
  );
  return (
    <div className={side ? "settings-shell settings-shell--side" : "settings-shell"}>
      {layout !== "phone" && <NetworkBackground still className="night-field" />}
      {side && (
        <div className="settings-side on-dark">
          <SideBrand />
          {back}
          {nav}
        </div>
      )}
      <header className="settings-bar">
        {!side && back}
        {!side && <span className="settings-sep" aria-hidden="true" />}
        <span className="settings-bar-title">{title}</span>
        <span className="settings-spacer" />
        <AccountMenu user={user} onSignOut={onSignOut} onOpenPage={onOpenPage} />
      </header>
      <main className="settings-page" id="main">
        {nav ? (
          <div className="admin-layout">
            {!side && nav}
            <div className="page-inner">{children}</div>
          </div>
        ) : (
          <div className="page-inner">{children}</div>
        )}
      </main>
    </div>
  );
}
