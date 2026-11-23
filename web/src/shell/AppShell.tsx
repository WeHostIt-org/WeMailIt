import { useCallback, useEffect, useEffectEvent, useRef, useState, type ReactNode } from "react";

import { ChangePasswordDialog } from "../accounts/ChangePasswordDialog.tsx";
import type { DesktopAccount, DesktopAccountsClient } from "../api/tauriAccounts.ts";
import type { ComposeServices } from "../compose/composeApi.ts";
import { ComposeProvider } from "../compose/ComposeContext.tsx";
import { PopOut } from "../compose/PopOut.tsx";
import { MailView } from "../mail/MailView.tsx";
import { useMailSource } from "../mail/mailSourceContext.ts";
import type { Person } from "../mail/model.ts";
import type { PreferencesApi } from "../preferences/usePreferences.ts";
import { asyncValue, useAsync } from "../ui/useAsync.ts";
import type { EngineStatus } from "./engineStatus.ts";
import { ModuleEmptyState } from "./ModuleEmptyState.tsx";
import { ModuleRail } from "./ModuleRail.tsx";
import { MODULES, type ModuleId } from "./modules.ts";
import type { SyncReport } from "../mail/serverSource.ts";
import { StatusBar, type ListInfo } from "./StatusBar.tsx";
import { passwordNeeded } from "./passwordNeeded.ts";
import type { PasswordNeeded, SyncState } from "./SyncChip.tsx";
import { TopBar, type AccountProps, type DrawerButton, type SearchBox } from "./TopBar.tsx";
import { Drawer } from "./Drawer.tsx";
import type { PhoneChrome } from "./PhoneBars.tsx";
import { useWindowLayout } from "../layout/hooks.ts";
import { LayoutContext } from "../layout/layout.ts";
import { Icon } from "../ui/Icon.tsx";

/** How long typing must pause before the search runs. */
export const SEARCH_DEBOUNCE_MS = 300;

interface AppShellProps {
  prefs: PreferencesApi;
  engine: EngineStatus;
  onRetryEngine: () => void;
  /** Tests pass this to avoid depending on the window width. */
  initialSidebarOpen?: boolean;
  /** Web only: the signed-in person and Sign Out. */
  account?: AccountProps | undefined;
  /** The server's mail: syncs every account (the views reload afterwards). */
  onSync?: (() => Promise<SyncReport>) | undefined;
  /** The server's mail: sending (New Message, Reply, Forward). */
  compose?: ComposeServices | undefined;
  /**
   * The desktop app's Settings (Accounts, Appearance): its top bar and page, shown in
   * place of the top bar, the workspace and the status bar. Without it Settings is the
   * "planned" message.
   */
  settings?: ((frame: SettingsFrame) => ReactNode) | undefined;
  /**
   * The desktop app's accounts: read again after every sync, so the sync chip can say
   * "Password Needed" (kept across restarts) and open Change Password over the mail window.
   */
  desktopAccounts?: DesktopAccountsControl | undefined;
}

export interface DesktopAccountsControl {
  client: DesktopAccountsClient;
  toast: (message: string) => void;
}

export interface SettingsFrame {
  /** Back To Mail. */
  onBack: () => void;
  /** The mailbox owner, for the account button. */
  owner: Person | undefined;
}

const NO_ACCOUNTS: never[] = [];

/** Module rail, top bar, the active module and the status bar. */
export function AppShell({
  prefs,
  engine,
  onRetryEngine,
  initialSidebarOpen,
  account,
  onSync,
  compose,
  settings,
  desktopAccounts,
}: AppShellProps) {
  const source = useMailSource();
  const layout = useWindowLayout();
  // Desktop: the accounts, read again whenever the source changes (after every sync).
  const [accountsRevision, setAccountsRevision] = useState(0);
  const [accountList, setAccountList] = useState<DesktopAccount[]>([]);
  const [changingPassword, setChangingPassword] = useState<DesktopAccount | null>(null);
  const accountsClient = desktopAccounts?.client;
  useEffect(() => {
    if (!accountsClient) return;
    let live = true;
    accountsClient.list().then(
      (list) => {
        if (live) setAccountList(list);
      },
      // The chip simply shows no notice when the accounts cannot be read.
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [accountsClient, source, accountsRevision]);
  const needed = desktopAccounts ? passwordNeeded(accountList) : null;
  const password: PasswordNeeded | undefined = needed
    ? {
        email: needed.account.email,
        othersSyncedAt: needed.othersSyncedAt,
        onChangePassword: () => {
          setChangingPassword(needed.account);
        },
      }
    : undefined;
  const [module, setModule] = useState<ModuleId>("mail");
  const [syncState, setSyncState] = useState<SyncState>({ kind: "idle" });
  const runSync = useCallback(() => {
    if (!onSync) return;
    setSyncState({ kind: "syncing" });
    onSync().then(
      (report) => {
        setSyncState({ kind: "done", report });
      },
      (err: unknown) => {
        const message = err instanceof Error ? err.message : String(err);
        setSyncState({ kind: "done", report: { kind: "failed", message } });
      },
    );
  }, [onSync]);
  const [listInfo, setListInfo] = useState<ListInfo | null>(null);
  const searchRef = useRef<HTMLInputElement>(null);

  // The search box: what is typed, and the search that runs once typing pauses.
  const [searchText, setSearchText] = useState("");
  const [searchQuery, setSearchQuery] = useState("");
  // The phone's search screen is open (view 7).
  const [phoneSearch, setPhoneSearchState] = useState(false);
  useEffect(() => {
    const text = searchText.trim();
    if (text === "") return;
    const timer = window.setTimeout(() => {
      setSearchQuery(text);
    }, SEARCH_DEBOUNCE_MS);
    return () => {
      window.clearTimeout(timer);
    };
  }, [searchText]);
  const clearSearch = useCallback(() => {
    setSearchText("");
    setSearchQuery("");
  }, []);
  const searchBox: SearchBox | undefined = source.search
    ? {
        value: searchText,
        onChange: (value) => {
          setSearchText(value);
          // Cleared: back to the folder at once.
          if (value.trim() === "") setSearchQuery("");
          if (module !== "mail") setModule("mail");
        },
        onSubmit: () => {
          setSearchQuery(searchText.trim());
          if (module !== "mail") setModule("mail");
        },
        onEscape: clearSearch,
      }
    : undefined;

  const loadOverview = useCallback(() => source.getOverview(), [source]);
  const overviewState = useAsync(loadOverview);
  const overview = asyncValue(overviewState);

  // Ctrl+K goes to search: the search box, or on a phone the search screen.
  const goToSearch = useEffectEvent(() => {
    if (layout.mode === "phone" && source.search) {
      if (module !== "mail") setModule("mail");
      setPhoneSearchState(true);
    }
    searchRef.current?.focus();
    searchRef.current?.select();
  });
  // Ctrl+1…5 switch modules, Ctrl+K goes to search.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // Handled already, for example Ctrl+K (Insert Link) in the composer's text.
      if (e.defaultPrevented) return;
      if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
      if (e.key.toLowerCase() === "k") {
        e.preventDefault();
        goToSearch();
        return;
      }
      const target = MODULES.find((m) => m.shortcut !== undefined && String(m.shortcut) === e.key);
      if (target) {
        e.preventDefault();
        setModule(target.id);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onKey);
    };
  }, []);

  const mailUnread =
    overview?.folders.some((f) => f.role === "inbox" && f.unreadCount > 0) ?? false;
  const activeModule = MODULES.find((m) => m.id === module);

  // The phone and two-pane layouts: the drawer (folders, modules, Theme, Density, the
  // account) replaces the module rail, the folder pane and part of the top bar.
  const narrow = layout.mode !== "desktop";
  const phone = layout.mode === "phone";
  const [drawerOpen, setDrawerOpen] = useState(false);
  if (drawerOpen && !narrow) setDrawerOpen(false);
  const [folderSlot, setFolderSlot] = useState<HTMLDivElement | null>(null);
  const drawerButton: DrawerButton = {
    open: drawerOpen,
    onOpen: () => {
      setDrawerOpen(true);
    },
  };
  const closeDrawer = useCallback(() => {
    setDrawerOpen(false);
  }, []);

  // The phone's search screen (view 7): Back ends the search, as Escape does.
  if (phoneSearch && !phone) setPhoneSearchState(false);
  const closePhoneSearch = useCallback(() => {
    setPhoneSearchState(false);
    clearSearch();
  }, [clearSearch]);
  const sync = onSync ? { state: syncState, onSync: runSync } : undefined;
  const phoneChrome: PhoneChrome | undefined = phone
    ? {
        drawer: drawerButton,
        search: searchBox,
        searchOpen: phoneSearch,
        onOpenSearch: () => {
          setPhoneSearchState(true);
        },
        onCloseSearch: closePhoneSearch,
        sync,
        password,
      }
    : undefined;

  return (
    <LayoutContext value={layout}>
      <ComposeProvider services={compose} accounts={overview?.accounts ?? NO_ACCOUNTS}>
        <PopOut>
          {module === "settings" && settings ? (
            <div className="app app--settings" data-layout={layout.mode}>
              {/* Narrower than 1100 px the page's own Back To Mail is the way back. */}
              {!narrow && (
                <ModuleRail active={module} onSelect={setModule} mailUnread={mailUnread} />
              )}
              {settings({
                onBack: () => {
                  setModule("mail");
                },
                owner: overview?.owner,
              })}
            </div>
          ) : (
            <div
              className="app"
              data-layout={layout.mode}
              data-keyboard={layout.keyboard ? "open" : undefined}
            >
              {!narrow && (
                <ModuleRail active={module} onSelect={setModule} mailUnread={mailUnread} />
              )}
              {!phone && (
                <TopBar
                  overview={overview}
                  prefs={prefs}
                  searchRef={searchRef}
                  search={searchBox}
                  account={account}
                  sync={sync}
                  password={password}
                  drawer={narrow ? drawerButton : undefined}
                />
              )}

              {module === "mail" ? (
                overview ? (
                  <MailView
                    overview={overview}
                    onListInfo={setListInfo}
                    search={searchBox ? searchQuery : ""}
                    onClearSearch={clearSearch}
                    {...(initialSidebarOpen === undefined ? {} : { initialSidebarOpen })}
                    folderSlot={narrow ? folderSlot : null}
                    onFolderChosen={closeDrawer}
                    phone={phoneChrome}
                  />
                ) : (
                  <main className="workspace-message" id="main">
                    {overviewState.status === "error" ? (
                      <p role="alert">Cannot load mail: {overviewState.error}</p>
                    ) : (
                      <p role="status">Loading Mail…</p>
                    )}
                  </main>
                )
              ) : (
                <main className="workspace-message" id="main">
                  {phone && (
                    <header className="appbar module-appbar">
                      <button
                        type="button"
                        className="icon-btn tap"
                        aria-label="Folders"
                        aria-haspopup="dialog"
                        aria-expanded={drawerOpen}
                        onClick={drawerButton.onOpen}
                      >
                        <Icon name="menu" size="lg" />
                      </button>
                      <div className="appbar-title">
                        <span className="appbar-name">{activeModule?.label}</span>
                      </div>
                    </header>
                  )}
                  {activeModule && (
                    <ModuleEmptyState
                      module={activeModule}
                      {...(module === "settings" ? { engine, onRetryEngine } : {})}
                    />
                  )}
                </main>
              )}

              {!narrow && (
                <StatusBar
                  overview={overview}
                  listInfo={module === "mail" ? listInfo : null}
                  engine={engine}
                />
              )}
              {narrow && (
                <Drawer
                  open={drawerOpen}
                  onClose={closeDrawer}
                  overview={overview}
                  prefs={prefs}
                  account={account}
                  module={module}
                  onModule={setModule}
                  engine={engine}
                  folderSlot={setFolderSlot}
                />
              )}
            </div>
          )}
          {changingPassword && desktopAccounts && (
            <ChangePasswordDialog
              client={desktopAccounts.client}
              account={changingPassword}
              onClose={() => {
                setChangingPassword(null);
              }}
              onSaved={(saved) => {
                setChangingPassword(null);
                setAccountsRevision((n) => n + 1);
                desktopAccounts.toast(
                  `Password saved for ${saved.email}. Press Sync in the mail window to download new mail.`,
                );
              }}
            />
          )}
        </PopOut>
      </ComposeProvider>
    </LayoutContext>
  );
}
