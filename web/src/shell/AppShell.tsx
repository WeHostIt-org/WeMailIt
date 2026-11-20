import { useCallback, useEffect, useRef, useState } from "react";

import type { ComposeServices } from "../compose/composeApi.ts";
import { ComposeProvider } from "../compose/ComposeContext.tsx";
import { PopOut } from "../compose/PopOut.tsx";
import { MailView } from "../mail/MailView.tsx";
import { useMailSource } from "../mail/mailSourceContext.ts";
import type { PreferencesApi } from "../preferences/usePreferences.ts";
import { asyncValue, useAsync } from "../ui/useAsync.ts";
import type { EngineStatus } from "./engineStatus.ts";
import { ModuleEmptyState } from "./ModuleEmptyState.tsx";
import { ModuleRail } from "./ModuleRail.tsx";
import { MODULES, type ModuleId } from "./modules.ts";
import type { SyncReport } from "../mail/serverSource.ts";
import { StatusBar, type ListInfo } from "./StatusBar.tsx";
import type { SyncState } from "./SyncChip.tsx";
import { TopBar, type AccountProps } from "./TopBar.tsx";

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
}: AppShellProps) {
  const source = useMailSource();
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

  const loadOverview = useCallback(() => source.getOverview(), [source]);
  const overviewState = useAsync(loadOverview);
  const overview = asyncValue(overviewState);

  // Ctrl+1…5 switch modules, Ctrl+K goes to search.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // Handled already, for example Ctrl+K (Insert Link) in the composer's text.
      if (e.defaultPrevented) return;
      if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
      if (e.key.toLowerCase() === "k") {
        e.preventDefault();
        searchRef.current?.focus();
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

  return (
    <ComposeProvider services={compose} accounts={overview?.accounts ?? NO_ACCOUNTS}>
      <PopOut>
        <div className="app">
          <ModuleRail active={module} onSelect={setModule} mailUnread={mailUnread} />
          <TopBar
            overview={overview}
            prefs={prefs}
            searchRef={searchRef}
            account={account}
            sync={onSync ? { state: syncState, onSync: runSync } : undefined}
          />

          {module === "mail" ? (
            overview ? (
              <MailView
                overview={overview}
                onListInfo={setListInfo}
                {...(initialSidebarOpen === undefined ? {} : { initialSidebarOpen })}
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
              {activeModule && (
                <ModuleEmptyState
                  module={activeModule}
                  {...(module === "settings" ? { engine, onRetryEngine } : {})}
                />
              )}
            </main>
          )}

          <StatusBar
            overview={overview}
            listInfo={module === "mail" ? listInfo : null}
            engine={engine}
          />
        </div>
      </PopOut>
    </ComposeProvider>
  );
}
