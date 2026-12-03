import type { KeyboardEvent, RefObject } from "react";

import type { SessionUser } from "../api/types.ts";
import type { MailboxOverview } from "../mail/model.ts";
import type { PreferencesApi } from "../preferences/usePreferences.ts";
import { Avatar } from "../ui/Avatar.tsx";
import { Icon } from "../ui/Icon.tsx";
import { InertButton } from "../ui/Inert.tsx";
import { inertProps } from "../ui/inertProps.ts";
import { MAX_SEARCH_CHARS } from "../mail/searchText.ts";
import { useCompose } from "../compose/composeApi.ts";
import { AccountMenu, type AccountPage } from "./AccountMenu.tsx";
import { ThemeMenu } from "./ThemeMenu.tsx";
import { SyncChip, type PasswordNeeded, type SyncControl } from "./SyncChip.tsx";

interface TopBarProps {
  overview: MailboxOverview | undefined;
  prefs: PreferencesApi;
  searchRef: RefObject<HTMLInputElement | null>;
  /** The search box; without it (a source that cannot search) it is "Not Available Yet". */
  search?: SearchBox | undefined;
  /** The signed-in person on the web; the avatar then opens a menu with Sign Out. */
  account?: AccountProps | undefined;
  /** The server's mail: the sync chip is then the Sync button. */
  sync?: SyncControl | undefined;
  /** Desktop: an account needs its password; the chip says so. */
  password?: PasswordNeeded | undefined;
  /**
   * The two-pane layout (720 to 1099 px): a Folders button opens the drawer, which holds
   * Density, Theme and the account instead of the top bar.
   */
  drawer?: DrawerButton | undefined;
}

export interface DrawerButton {
  open: boolean;
  onOpen: () => void;
  /** What the drawer holds besides the modules ("Folders" in Mail). */
  label?: string;
}

export interface SearchBox {
  value: string;
  onChange: (value: string) => void;
  /** Enter: search now, without waiting for the pause in typing. */
  onSubmit: () => void;
  /** Escape: clear the search and return to the folder. */
  onEscape: () => void;
  /** Calendar: "Search Events" instead of "Search Mail" (and its screen-reader label). */
  placeholder?: string;
  label?: string;
  /** The shortcut shown in the box ("Ctrl K" when absent). */
  hint?: string;
  /** Down: move into the results (Calendar's search). */
  onDown?: () => void;
  /** The id of the results the box controls, while they are shown. */
  controls?: string | undefined;
}

export interface AccountProps {
  user: SessionUser;
  onSignOut: () => Promise<void>;
  /** Opens Account Security or Administration from the account menu. */
  onOpenPage?: ((page: AccountPage) => void) | undefined;
}

export function TopBar({
  overview,
  prefs,
  searchRef,
  search,
  account,
  sync,
  password,
  drawer,
}: TopBarProps) {
  const compose = useCompose();
  const onSearchKey = (e: KeyboardEvent<HTMLInputElement>) => {
    if (!search || e.altKey || e.ctrlKey || e.metaKey || e.nativeEvent.isComposing) return;
    if (e.key === "Enter") {
      e.preventDefault();
      search.onSubmit();
    } else if (e.key === "Escape") {
      // The browser would clear a search field itself; do it here so the folder returns.
      e.preventDefault();
      search.onEscape();
    } else if (e.key === "ArrowDown" && search.onDown) {
      e.preventDefault();
      search.onDown();
    }
  };
  const placeholder = search?.placeholder ?? "Search Mail";
  return (
    <header className="topbar">
      {drawer && (
        <button
          type="button"
          className="icon-btn drawer-btn"
          aria-label={drawer.label ?? "Folders"}
          title={drawer.label ?? "Folders"}
          aria-haspopup="dialog"
          aria-expanded={drawer.open}
          onClick={drawer.onOpen}
        >
          <Icon name="menu" size="lg" />
        </button>
      )}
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
          {search?.label ?? "Search All Mail"}
        </label>
        {search ? (
          <input
            ref={searchRef}
            id="search-input"
            type="search"
            placeholder={placeholder}
            aria-controls={search.controls}
            autoComplete="off"
            spellCheck={false}
            maxLength={MAX_SEARCH_CHARS}
            value={search.value}
            onChange={(e) => {
              search.onChange(e.target.value);
            }}
            onKeyDown={onSearchKey}
          />
        ) : (
          <input
            ref={searchRef}
            id="search-input"
            type="search"
            placeholder="Search Mail"
            readOnly
            {...inertProps("Search")}
          />
        )}
        <span className="kbd" aria-hidden="true">
          {search?.hint ?? "Ctrl K"}
        </span>
      </div>

      <div className="topbar-spacer" />

      {overview && (
        <SyncChip status={overview.status} {...(sync ? { sync } : {})} password={password} />
      )}

      {!drawer && <TopBarSettings prefs={prefs} account={account} overview={overview} />}
    </header>
  );
}

/** Density, Theme and the account button: in the drawer in the two-pane layout. */
function TopBarSettings({
  prefs,
  account,
  overview,
}: Pick<TopBarProps, "prefs" | "account" | "overview">) {
  return (
    <>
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
    </>
  );
}
