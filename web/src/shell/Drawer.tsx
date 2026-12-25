import { useEffect, useLayoutEffect, useRef, useState } from "react";

import { clock, storageSize } from "../mail/format.ts";
import type { MailboxOverview } from "../mail/model.ts";
import { useBackStep } from "../layout/hooks.ts";
import type { PreferencesApi } from "../preferences/usePreferences.ts";
import type { ThemePreference } from "../preferences/preferences.ts";
import { Avatar } from "../ui/Avatar.tsx";
import { Icon, type IconName } from "../ui/Icon.tsx";
import type { AccountPage } from "./AccountMenu.tsx";
import type { EngineStatus } from "./engineStatus.ts";
import { LeaveCancelled } from "./leaveCancelled.ts";
import { MODULES, type ModuleId } from "./modules.ts";
import type { AccountProps } from "./TopBar.tsx";

const FOCUSABLE =
  'button:not(:disabled), input:not(:disabled), a[href], [tabindex]:not([tabindex="-1"])';

/** A swipe to the left on the drawer this far closes it. */
export const DRAWER_SWIPE_PX = 64;

const THEMES: { value: ThemePreference; label: string; icon: IconName }[] = [
  { value: "system", label: "Follow System", icon: "monitor" },
  { value: "light", label: "Light", icon: "sun" },
  { value: "dark", label: "Dark", icon: "moon" },
];

const SERVER_LABEL = { mailcow: "Mailcow", imap: "IMAP" } as const;

interface DrawerProps {
  open: boolean;
  /** Closes it: a tap on the dimmed screen, Back, Escape, a swipe to the left. */
  onClose: () => void;
  overview: MailboxOverview | undefined;
  prefs: PreferencesApi;
  account: AccountProps | undefined;
  module: ModuleId;
  onModule: (id: ModuleId) => void;
  engine: EngineStatus;
  /** Where the mail window puts its folder pane (`createPortal`). */
  folderSlot: (el: HTMLDivElement | null) => void;
}

/**
 * The drawer of the phone and two-pane layouts (design/mockups/phone-layout.html, view 2):
 * who is signed in, the modules, the folder pane (put here by the mail window), Theme and
 * Density, Account Security, Administration, Settings, Sign Out, and the status bar's
 * mail source and version. A modal dialog: the focus moves in when it opens and back to
 * the Folders button when it closes. It stays in the page while closed (hidden), so the
 * folder pane keeps which accounts are folded.
 */
export function Drawer({
  open,
  onClose,
  overview,
  prefs,
  account,
  module,
  onModule,
  engine,
  folderSlot,
}: DrawerProps) {
  const panel = useRef<HTMLDivElement>(null);
  const [signingOut, setSigningOut] = useState(false);
  const [signOutError, setSignOutError] = useState<string | null>(null);
  useBackStep(open, onClose);

  useLayoutEffect(() => {
    if (!open) return;
    // The focus goes back where it was: the Folders button that opened the drawer.
    const back = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const box = panel.current;
    (
      box?.querySelector<HTMLElement>('.folder[aria-current="page"]') ??
      box?.querySelector<HTMLElement>(FOCUSABLE)
    )?.focus();
    return () => {
      if (back?.isConnected) back.focus();
    };
  }, [open]);

  // Escape, the Tab trap and the swipe to the left listen on the panel itself, not
  // through React: the folder pane is portalled in from the mail window, so React passes
  // its events up to the mail window, not to the drawer.
  const closeRef = useRef(onClose);
  useLayoutEffect(() => {
    closeRef.current = onClose;
  });
  useEffect(() => {
    const box = panel.current;
    if (!box || !open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        closeRef.current();
        return;
      }
      if (e.key !== "Tab") return;
      const focusable = Array.from(box.querySelectorAll<HTMLElement>(FOCUSABLE)).filter(
        (el) => el.offsetParent !== null || el === document.activeElement,
      );
      const first = focusable[0];
      const last = focusable[focusable.length - 1];
      if (e.shiftKey && document.activeElement === first) {
        e.preventDefault();
        last?.focus();
      } else if (!e.shiftKey && document.activeElement === last) {
        e.preventDefault();
        first?.focus();
      }
    };
    let swipe: { x: number; y: number; id: number } | null = null;
    const onPointerDown = (e: PointerEvent) => {
      swipe = e.pointerType === "touch" ? { x: e.clientX, y: e.clientY, id: e.pointerId } : null;
    };
    const onPointerUp = (e: PointerEvent) => {
      const s = swipe;
      swipe = null;
      if (!s || s.id !== e.pointerId) return;
      const dx = e.clientX - s.x;
      if (dx <= -DRAWER_SWIPE_PX && Math.abs(e.clientY - s.y) < Math.abs(dx)) closeRef.current();
    };
    const onCancel = () => {
      swipe = null;
    };
    box.addEventListener("keydown", onKeyDown);
    box.addEventListener("pointerdown", onPointerDown);
    box.addEventListener("pointerup", onPointerUp);
    box.addEventListener("pointercancel", onCancel);
    return () => {
      box.removeEventListener("keydown", onKeyDown);
      box.removeEventListener("pointerdown", onPointerDown);
      box.removeEventListener("pointerup", onPointerUp);
      box.removeEventListener("pointercancel", onCancel);
    };
  }, [open]);

  const signOut = async () => {
    if (!account) return;
    setSigningOut(true);
    setSignOutError(null);
    try {
      await account.onSignOut();
    } catch (e) {
      setSigningOut(false);
      // Asked first (unsaved changes): not a failure; the drawer closes for the question.
      if (e instanceof LeaveCancelled) onClose();
      else setSignOutError("Could not sign out. Try again.");
    }
  };

  const openPage = (page: AccountPage) => {
    onClose();
    account?.onOpenPage?.(page);
  };

  const who = account
    ? { name: account.user.name, address: account.user.email }
    : overview
      ? { name: overview.owner.name, address: overview.owner.address }
      : null;
  const status = overview?.status;
  const main = MODULES.filter((m) => m.id !== "settings");

  return (
    <div className="drawer-layer" hidden={!open}>
      <div className="drawer-scrim" aria-hidden="true" onClick={onClose} />
      <div
        ref={panel}
        className="drawer on-dark"
        role="dialog"
        // Only while open: the mail window's shortcuts pause while a modal is shown.
        aria-modal={open ? "true" : undefined}
        aria-label="Folders And Settings"
      >
        <div className="drawer-head">
          {who && (
            <div className="drawer-who">
              <Avatar name={who.name} color={1} />
              <span className="drawer-who__text">
                <span className="drawer-who__name">{who.name}</span>
                <span className="drawer-who__address">{who.address}</span>
              </span>
            </div>
          )}
          <button
            type="button"
            className="icon-btn drawer-close"
            aria-label="Close"
            title="Close"
            onClick={onClose}
          >
            <Icon name="x" size="lg" />
          </button>
        </div>

        <nav className="drawer-modules" aria-label="Modules">
          <ul>
            {main.map((m) => (
              <li key={m.id}>
                <button
                  type="button"
                  className="drawer-module"
                  aria-label={m.label}
                  title={m.label}
                  {...(m.id === module ? { "aria-current": "page" as const } : {})}
                  onClick={() => {
                    onModule(m.id);
                    if (m.id === "mail") return;
                    onClose();
                  }}
                >
                  <Icon name={m.icon} size="lg" />
                  <span className="drawer-module__label">{m.label}</span>
                </button>
              </li>
            ))}
          </ul>
        </nav>

        <div className="drawer-folders" ref={folderSlot} />

        <div className="drawer-foot">
          <div className="drawer-row">
            <span className="drawer-row__label" id="drawer-theme">
              Theme
            </span>
            <div className="segmented" role="group" aria-labelledby="drawer-theme">
              {THEMES.map((t) => (
                <button
                  key={t.value}
                  type="button"
                  aria-pressed={prefs.theme === t.value}
                  aria-label={t.label}
                  title={t.label}
                  onClick={() => {
                    prefs.setTheme(t.value);
                  }}
                >
                  <Icon name={t.icon} size="sm" />
                </button>
              ))}
            </div>
          </div>
          <div className="drawer-row">
            <span className="drawer-row__label" id="drawer-density">
              Density
            </span>
            <div className="segmented" role="group" aria-labelledby="drawer-density">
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
          </div>
          <ul className="drawer-links">
            {account?.onOpenPage && (
              <li>
                <button
                  type="button"
                  className="drawer-link"
                  onClick={() => {
                    openPage("security");
                  }}
                >
                  <Icon name="shield" size="lg" />
                  Account Security
                </button>
              </li>
            )}
            {account?.onOpenPage && account.user.administrator && (
              <li>
                <button
                  type="button"
                  className="drawer-link"
                  onClick={() => {
                    openPage("admin");
                  }}
                >
                  <Icon name="users" size="lg" />
                  Administration
                </button>
              </li>
            )}
            <li>
              <button
                type="button"
                className="drawer-link"
                {...(module === "settings" ? { "aria-current": "page" as const } : {})}
                onClick={() => {
                  onModule("settings");
                  onClose();
                }}
              >
                <Icon name="settings" size="lg" />
                Settings
              </button>
            </li>
            {account && (
              <li>
                <button
                  type="button"
                  className="drawer-link"
                  disabled={signingOut}
                  onClick={() => {
                    void signOut();
                  }}
                >
                  <Icon name="signOut" size="lg" />
                  {signingOut ? "Signing Out…" : "Sign Out"}
                </button>
              </li>
            )}
          </ul>
          {signOutError && (
            <p className="drawer-error" role="alert">
              {signOutError}
            </p>
          )}
          <p className="drawer-status">
            {status && (
              <span>
                {status.state === "sample"
                  ? "Sample Data"
                  : `${status.server} (${SERVER_LABEL[status.serverKind]}) · ${status.protocolDetail}`}
                {status.lastSync ? ` · Last Sync ${clock(status.lastSync)}` : ""}
                {status.storageQuotaBytes > 0
                  ? ` · Storage ${storageSize(status.storageUsedBytes)} of ${storageSize(status.storageQuotaBytes)}`
                  : ""}
              </span>
            )}
            <span className="engine-version">
              {engine.kind === "ready" && `Engine ${engine.info.version}`}
              {engine.kind === "loading" && "Engine …"}
              {engine.kind === "error" && "Engine Unavailable"}
            </span>
          </p>
        </div>
      </div>
    </div>
  );
}
