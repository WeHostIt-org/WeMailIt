import type { RefObject } from "react";

import type { SessionUser } from "../api/types.ts";
import type { MailboxOverview } from "../mail/model.ts";
import type { PreferencesApi } from "../preferences/usePreferences.ts";
import { Avatar } from "../ui/Avatar.tsx";
import { Icon } from "../ui/Icon.tsx";
import { InertButton } from "../ui/Inert.tsx";
import { inertProps } from "../ui/inertProps.ts";
import { useCompose } from "../compose/composeApi.ts";
import { AccountMenu, type AccountPage } from "./AccountMenu.tsx";
import { ThemeMenu } from "./ThemeMenu.tsx";
import { SyncChip, type SyncControl } from "./SyncChip.tsx";

interface TopBarProps {
  overview: MailboxOverview | undefined;
  prefs: PreferencesApi;
  searchRef: RefObject<HTMLInputElement | null>;
  /** The signed-in person on the web; the avatar then opens a menu with Sign Out. */
  account?: AccountProps | undefined;
  /** The server's mail: the sync chip is then the Sync button. */
  sync?: SyncControl | undefined;
}

export interface AccountProps {
  user: SessionUser;
  onSignOut: () => Promise<void>;
  /** Opens Account Security or Administration from the account menu. */
  onOpenPage?: ((page: AccountPage) => void) | undefined;
}

export function TopBar({ overview, prefs, searchRef, account, sync }: TopBarProps) {
  const compose = useCompose();
  return (
    <header className="topbar">
      {compose.available ? (
        <button type="button" className="btn btn-primary new-msg" onClick={compose.openNew}>
          <Icon name="pen" />
          New Message
        </button>
      ) : (
        <InertButton label="New Message" className="btn btn-primary new-msg">
          <Icon name="pen" />
          New Message
        </InertButton>
      )}

      <div className="search" role="search">
        <Icon name="search" />
        <label className="visually-hidden" htmlFor="search-input">
          Search All Mail
        </label>
        <input
          ref={searchRef}
          id="search-input"
          type="search"
          placeholder="Search Mail, Contacts and Events"
          readOnly
          {...inertProps("Search")}
        />
        <span className="kbd" aria-hidden="true">
          Ctrl K
        </span>
      </div>

      <div className="topbar-spacer" />

      {overview && <SyncChip status={overview.status} {...(sync ? { sync } : {})} />}

      <div className="segmented" role="group" aria-label="Density">
        {(["comfortable", "compact"] as const).map((d) => (
          <button
            key={d}
            type="button"
            aria-pressed={prefs.density === d}
            onClick={() => {
              prefs.setDensity(d);
            }}
          >
            {d === "comfortable" ? "Comfortable" : "Compact"}
          </button>
        ))}
      </div>

      <ThemeMenu theme={prefs.theme} onChange={prefs.setTheme} />

      {account ? (
        <AccountMenu
          user={account.user}
          onSignOut={account.onSignOut}
          onOpenPage={account.onOpenPage}
        />
      ) : (
        overview && (
          <InertButton label={`Account: ${overview.owner.name}`} className="account-btn">
            <Avatar name={overview.owner.name} color={overview.owner.avatarColor} />
          </InertButton>
        )
      )}
    </header>
  );
}
