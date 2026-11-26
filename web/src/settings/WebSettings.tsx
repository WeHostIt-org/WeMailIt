/**
 * Settings in the web client (design/mockups/background-sync.html, view 5), opened with
 * the Settings button in the rail (or the drawer): a top bar with Back To Mail, and the
 * Settings navigation with Mail and Filters. The same frame as the desktop app's Settings
 * (accounts/DesktopSettings.tsx), rendered inside the mail window's grid.
 */

import { useState } from "react";

import type { SessionMethod } from "../api/types.ts";
import { AccountMenu } from "../shell/AccountMenu.tsx";
import type { AccountProps } from "../shell/TopBar.tsx";
import { Icon, type IconName } from "../ui/Icon.tsx";
import { CalendarSettingsPage, type CalendarSettingsPageProps } from "./CalendarSettingsPage.tsx";
import { FiltersPage } from "./FiltersPage.tsx";
import type { FiltersClient } from "./filtersModel.ts";
import { useLeaveGuard } from "./leaveGuard.tsx";
import { MailSettingsPage } from "./MailSettingsPage.tsx";
import { VacationLaterPage } from "./VacationLaterPage.tsx";
import type { SyncSettingsClient } from "./syncSettings.ts";

type Page = "mail" | "filters" | "calendar" | "vacation";

const NAV: { page: Page; icon: IconName; label: string; later?: boolean }[] = [
  { page: "mail", icon: "refresh", label: "Mail" },
  { page: "filters", icon: "filter", label: "Filters" },
  { page: "calendar", icon: "calendar", label: "Calendar" },
  // Not part of this round: a page that says so (design/mockups/filters.html, view 7).
  { page: "vacation", icon: "away", label: "Vacation Reply", later: true },
];

export interface WebSettingsProps {
  client: SyncSettingsClient;
  /** The rules kept on the mail server (Settings → Filters); without it there is no Filters page. */
  filters?: FiltersClient | null | undefined;
  /** How the person signed in: Filters explains what a single sign-on session cannot do. */
  session?: SessionMethod | undefined;
  /** Back To Mail. */
  onBack: () => void;
  /** The signed-in person: the account button opens the account menu. */
  account?: AccountProps | undefined;
  /** After the sync choice was saved. */
  onSaved?: (() => void) | undefined;
  /** Settings → Calendar; without it there is no Calendar page. */
  calendar?: CalendarSettingsPageProps["client"] | null | undefined;
  /** After Settings → Calendar was saved. */
  onCalendarSaved?: (() => void) | undefined;
}

export function WebSettings({
  client,
  filters,
  session,
  onBack,
  account,
  onSaved,
  calendar,
  onCalendarSaved,
}: WebSettingsProps) {
  const [page, setPage] = useState<Page>("mail");
  const shown =
    page === "filters" && filters
      ? "filters"
      : page === "calendar" && calendar
        ? "calendar"
        : page === "vacation"
          ? "vacation"
          : "mail";
  // Unsaved changes in the rule editor: every way out of the page asks first.
  const leave = useLeaveGuard();
  const menu: AccountProps | undefined = account && {
    ...account,
    onOpenPage: account.onOpenPage
      ? (p) => {
          leave.guard(() => {
            account.onOpenPage?.(p);
          });
        }
      : undefined,
  };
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
        {menu && (
          <AccountMenu user={menu.user} onSignOut={menu.onSignOut} onOpenPage={menu.onOpenPage} />
        )}
      </header>
      <main className="desktop-settings" id="main">
        <div className="desktop-settings__layout">
          <nav className="desktop-settings__nav admin-nav" aria-label="Settings">
            <p className="sub-head">Settings</p>
            <ul>
              {NAV.filter(
                (n) => (n.page !== "filters" || filters) && (n.page !== "calendar" || calendar),
              ).map((n) => (
                <li key={n.page}>
                  <button
                    type="button"
                    className="menu-item"
                    aria-current={n.page === shown ? "page" : undefined}
                    onClick={() => {
                      if (n.page === shown) return;
                      leave.guard(() => {
                        setPage(n.page);
                      });
                    }}
                  >
                    <Icon name={n.icon} size="sm" />
                    {n.label}
                    {n.later && <span className="tag tag-neutral nav-later">Later</span>}
                  </button>
                </li>
              ))}
            </ul>
          </nav>
          <div className="page-inner" key={shown}>
            {shown === "filters" && filters ? (
              <FiltersPage
                client={filters}
                session={session}
                onDirtyChange={leave.onDirtyChange}
                guardUnload
              />
            ) : shown === "calendar" && calendar ? (
              <CalendarSettingsPage client={calendar} app="web" onSaved={onCalendarSaved} />
            ) : shown === "vacation" ? (
              <VacationLaterPage />
            ) : (
              <MailSettingsPage client={client} app="web" onSaved={onSaved} />
            )}
          </div>
        </div>
      </main>
      {leave.dialog}
    </>
  );
}
