/**
 * Settings in the desktop app (design/mockups/desktop-accounts.html), opened with the
 * Settings button at the bottom of the rail: a top bar with Back To Mail, and the
 * Settings navigation with Accounts, WeMailIt Server (docs/desktop-link.md), Mail,
 * Filters and Tags (when the engine runs) and Appearance. Rendered inside the mail window's
 * grid, in place of the top bar and the workspace.
 */

import { useCallback, useEffect, useRef, useState } from "react";

import type { DesktopAccount, DesktopAccountsClient } from "../api/tauriAccounts.ts";
import type { DesktopLinkClient } from "../api/tauriLink.ts";
import { ServerLinkPage } from "../link/ServerLinkPage.tsx";
import type { VacationWire } from "../api/types.ts";
import type { Person } from "../mail/model.ts";
import type { PreferencesApi } from "../preferences/usePreferences.ts";
import { AppearanceFields } from "../setup/desktop/AppearanceFields.tsx";
import { Avatar } from "../ui/Avatar.tsx";
import { Icon, type IconName } from "../ui/Icon.tsx";
import { InertButton } from "../ui/Inert.tsx";
import {
  CalendarSettingsPage,
  type CalendarSettingsPageProps,
} from "../settings/CalendarSettingsPage.tsx";
import { MailSettingsPage } from "../settings/MailSettingsPage.tsx";
import { FiltersPage } from "../settings/FiltersPage.tsx";
import type { FiltersClient } from "../settings/filtersModel.ts";
import { useLayoutMode } from "../layout/hooks.ts";
import { useLeaveGuard } from "../settings/leaveGuard.tsx";
import { TagsPage } from "../settings/TagsPage.tsx";
import type { TagsClient } from "../settings/tagsModel.ts";
import type { SyncSettingsClient } from "../settings/syncSettings.ts";
import { AccountsPage } from "./AccountsPage.tsx";
import { ChangePasswordDialog } from "./ChangePasswordDialog.tsx";
import { AddAccountPage } from "./AddAccountPage.tsx";
import { ServerSettingsDialog } from "./ServerSettingsDialog.tsx";
import type { VacationClient } from "../settings/vacationModel.ts";
import { VacationPage } from "../settings/VacationPage.tsx";
import { THIS_DEVICE } from "../mail/recentSearches.ts";
import type { SignatureStore } from "../api/signatures.ts";
import { SignaturesPage } from "../settings/SignaturesPage.tsx";
import { TemplatesPage } from "../settings/TemplatesPage.tsx";

type NavPage =
  | "accounts"
  | "server"
  | "mail"
  | "filters"
  | "tags"
  | "calendar"
  | "vacation"
  | "signatures"
  | "templates"
  | "appearance";

type Page = NavPage | "add";

const NAV: {
  page: NavPage;
  icon: IconName;
  label: string;
}[] = [
  { page: "accounts", icon: "mail", label: "Accounts" },
  { page: "server", icon: "link", label: "WeMailIt Server" },
  { page: "mail", icon: "refresh", label: "Mail" },
  { page: "filters", icon: "filter", label: "Filters" },
  { page: "tags", icon: "tag", label: "Tags" },
  { page: "calendar", icon: "calendar", label: "Calendar" },
  { page: "vacation", icon: "away", label: "Vacation Reply" },
  { page: "signatures", icon: "pen", label: "Signatures" },
  { page: "templates", icon: "notes", label: "Templates" },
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
  /** The rules kept on the mail server (Settings → Filters); without it there is no Filters page. */
  filters?: FiltersClient | null | undefined;
  /**
   * Settings → Tags, the same page as on the web (design/mockups/tags.html); the list is
   * kept on this computer (D5). Without it there is no Tags page.
   */
  tags?: TagsClient | null | undefined;
  /** Settings → Calendar; without it there is no Calendar page. */
  calendar?: CalendarSettingsPageProps["client"] | null | undefined;
  /** After Settings → Calendar was saved. */
  onCalendarSaved?: (() => void) | undefined;
  /** Settings → Vacation Reply; without it there is no Vacation Reply page. */
  vacation?: VacationClient | null | undefined;
  /** The tag beside Vacation Reply in the menu ("On", "Ended"). */
  vacationTag?: "On" | "Ended" | null | undefined;
  /** After the vacation reply was saved: the reply now (the bar in the mail window shows it). */
  onVacationSaved?: ((view: VacationWire) => void) | undefined;
  /**
   * Opened with this page (Edit in the mail window's vacation bar, for this account; Manage
   * Tags in the tag menu).
   */
  startPage?: "vacation" | "tags" | "signatures" | "templates" | null | undefined;
  startAccountId?: string | null | undefined;
  /**
   * Settings → Signatures and Settings → Templates (signatures-templates.html), kept on this
   * computer (D25). Without it there are no such pages.
   */
  signatures?: SignatureStore | null | undefined;
  /** The mail accounts, as the signature defaults name them. */
  accountsList?: { id: string; address: string }[] | undefined;
  /** Settings → WeMailIt Server; without it there is no WeMailIt Server page. */
  link?: DesktopLinkClient | null | undefined;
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
  filters,
  tags,
  calendar,
  onCalendarSaved,
  vacation,
  vacationTag,
  onVacationSaved,
  startPage,
  startAccountId,
  link,
  signatures,
  accountsList,
}: DesktopSettingsProps) {
  // Tags only when there is a tag client (Manage Tags needs one too); the same for
  // Signatures and Templates.
  const [page, setPage] = useState<Page>(
    (startPage === "tags" && !tags) ||
      ((startPage === "signatures" || startPage === "templates") && !signatures)
      ? "accounts"
      : (startPage ?? "accounts"),
  );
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

  // Unsaved changes in the rule editor: the navigation and Back To Mail ask first.
  const leave = useLeaveGuard();
  const side = useLayoutMode() === "desktop";
  // Change Password from Settings → Filters (the filter service refused the sign-in).
  const [password, setPassword] = useState<{
    account: DesktopAccount;
    after: () => void;
  } | null>(null);
  const changePassword = (email: string, after: () => void) => {
    const account = accounts?.find((a) => a.email.toLowerCase() === email.toLowerCase());
    if (account) setPassword({ account, after });
  };
  // Server Settings from Settings → Filters (its filter host and port).
  const [servers, setServers] = useState<{
    account: DesktopAccount;
    after: () => void;
  } | null>(null);
  const serverSettings = (email: string, after: () => void) => {
    const account = accounts?.find((a) => a.email.toLowerCase() === email.toLowerCase());
    if (account) setServers({ account, after });
  };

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
          toast(
            `${account.email} was added. Press Send And Receive in the mail window to download its mail.`,
          );
          setPage("accounts");
          refresh();
        }}
      />
    );
  } else if (page === "server" && link) {
    content = <ServerLinkPage client={link} />;
  } else if (page === "mail" && sync) {
    content = (
      <MailSettingsPage
        client={sync}
        app="desktop"
        onSaved={onSyncSaved}
        searchPerson={THIS_DEVICE}
      />
    );
  } else if (page === "filters" && filters) {
    content = (
      <FiltersPage
        client={filters}
        onDirtyChange={leave.onDirtyChange}
        onChangePassword={accounts ? changePassword : undefined}
        onServerSettings={accounts && client.setFilterServer ? serverSettings : undefined}
      />
    );
  } else if (page === "tags" && tags) {
    content = <TagsPage client={tags} />;
  } else if (page === "calendar" && calendar) {
    content = <CalendarSettingsPage client={calendar} app="desktop" onSaved={onCalendarSaved} />;
  } else if (page === "vacation" && vacation) {
    content = (
      <VacationPage
        client={vacation}
        onDirtyChange={leave.onDirtyChange}
        onChangePassword={accounts ? changePassword : undefined}
        onServerSettings={accounts && client.setFilterServer ? serverSettings : undefined}
        initialAccountId={startAccountId}
        onSaved={onVacationSaved}
        onBackToMail={() => {
          leave.guard(onBack);
        }}
      />
    );
  } else if (page === "signatures" && signatures) {
    content = (
      <SignaturesPage
        store={signatures}
        accounts={accountsList ?? []}
        onDirtyChange={leave.onDirtyChange}
      />
    );
  } else if (page === "templates" && signatures) {
    content = (
      <TemplatesPage
        store={signatures}
        accounts={accountsList ?? []}
        onDirtyChange={leave.onDirtyChange}
      />
    );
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

  // A wide window: the pages stand in the side column, under the modules.
  const nav = (
    <nav
      className={side ? "side-pane admin-nav on-dark" : "desktop-settings__nav admin-nav"}
      aria-label="Settings"
    >
      <p className="sub-head">Settings</p>
      <ul>
        {NAV.filter(
          (n) =>
            (n.page !== "server" || link) &&
            (n.page !== "mail" || sync) &&
            (n.page !== "filters" || filters) &&
            (n.page !== "tags" || tags) &&
            (n.page !== "calendar" || calendar) &&
            (n.page !== "vacation" || vacation) &&
            ((n.page !== "signatures" && n.page !== "templates") || signatures),
        ).map((n) => (
          <li key={n.page}>
            <button
              type="button"
              className="menu-item"
              aria-current={n.page === navPage ? "page" : undefined}
              onClick={() => {
                if (n.page === page) return;
                leave.guard(() => {
                  setPage(n.page);
                });
              }}
            >
              <Icon name={n.icon} size="sm" />
              {n.label}
              {n.page === "vacation" && vacationTag && (
                <span className="tag tag-on nav-tag">{vacationTag}</span>
              )}
            </button>
          </li>
        ))}
      </ul>
    </nav>
  );
  return (
    <>
      <header className="topbar settings-topbar">
        <button
          type="button"
          className="btn btn-ghost"
          onClick={() => {
            leave.guard(onBack);
          }}
        >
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
      {side && nav}
      <main className="desktop-settings" id="main">
        <div className="desktop-settings__layout">
          {!side && nav}
          <div className="page-inner" key={page}>
            {content}
          </div>
        </div>
      </main>
      {leave.dialog}
      {servers && (
        <ServerSettingsDialog
          client={client}
          account={servers.account}
          onClose={() => {
            setServers(null);
          }}
          onSaved={(saved, mailRemoved) => {
            setServers(null);
            toast(
              mailRemoved
                ? `Server settings saved for ${saved.email}. Its downloaded mail was removed; press Send And Receive to download it again.`
                : `Server settings saved for ${saved.email}. WeMailIt reads the filters again.`,
            );
            servers.after();
            refresh();
          }}
          onChangePassword={(account) => {
            const after = servers.after;
            setServers(null);
            setPassword({ account, after });
          }}
        />
      )}
      {password && (
        <ChangePasswordDialog
          client={client}
          account={password.account}
          onClose={() => {
            setPassword(null);
          }}
          onSaved={(saved) => {
            setPassword(null);
            toast(`Password saved for ${saved.email}. WeMailIt reads the filters again.`);
            password.after();
            refresh();
          }}
        />
      )}
    </>
  );
}
