/**
 * Settings in the web client (design/mockups/background-sync.html, view 5), opened with
 * the Settings button in the rail (or the drawer): a top bar with Back To Mail, and the
 * Settings navigation with Mail and Filters. The same frame as the desktop app's Settings
 * (accounts/DesktopSettings.tsx), rendered inside the mail window's grid.
 */

import { useState } from "react";

import type { SessionMethod, VacationWire } from "../api/types.ts";
import { AccountMenu } from "../shell/AccountMenu.tsx";
import type { AccountProps } from "../shell/TopBar.tsx";
import { Icon, type IconName } from "../ui/Icon.tsx";
import { CalendarSettingsPage, type CalendarSettingsPageProps } from "./CalendarSettingsPage.tsx";
import { FiltersPage } from "./FiltersPage.tsx";
import type { FiltersClient } from "./filtersModel.ts";
import { useLayoutMode } from "../layout/hooks.ts";
import { useLeaveGuard } from "./leaveGuard.tsx";
import { MailSettingsPage } from "./MailSettingsPage.tsx";
import type { SyncSettingsClient } from "./syncSettings.ts";
import type { SignatureStore } from "../api/signatures.ts";
import { SignaturesPage } from "./SignaturesPage.tsx";
import { TagsPage } from "./TagsPage.tsx";
import { TemplatesPage } from "./TemplatesPage.tsx";
import type { TagsClient } from "./tagsModel.ts";
import type { VacationClient } from "./vacationModel.ts";
import { VacationPage } from "./VacationPage.tsx";

type Page = "mail" | "filters" | "tags" | "calendar" | "vacation" | "signatures" | "templates";

const NAV: { page: Page; icon: IconName; label: string }[] = [
  { page: "mail", icon: "refresh", label: "Mail" },
  { page: "filters", icon: "filter", label: "Filters" },
  { page: "tags", icon: "tag", label: "Tags" },
  { page: "calendar", icon: "calendar", label: "Calendar" },
  { page: "vacation", icon: "away", label: "Vacation Reply" },
  { page: "signatures", icon: "pen", label: "Signatures" },
  { page: "templates", icon: "notes", label: "Templates" },
];

export interface WebSettingsProps {
  client: SyncSettingsClient;
  /** The rules kept on the mail server (Settings → Filters); without it there is no Filters page. */
  filters?: FiltersClient | null | undefined;
  /** The person's tag list (Settings → Tags); without it there is no Tags page. */
  tags?: TagsClient | null | undefined;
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
  /** Settings → Vacation Reply; without it there is no Vacation Reply page. */
  vacation?: VacationClient | null | undefined;
  /** The tag beside Vacation Reply in the menu ("On", "Ended"). */
  vacationTag?: "On" | "Ended" | null | undefined;
  /** After the vacation reply was saved: the reply now (the bar in the mail window shows it). */
  onVacationSaved?: ((view: VacationWire) => void) | undefined;
  /**
   * Opened with this page: Edit in the mail window's vacation bar (for this account), or
   * Manage Tags… in the folder pane or the tag popover.
   */
  startPage?: "vacation" | "tags" | "signatures" | "templates" | null | undefined;
  startAccountId?: string | null | undefined;
  /**
   * Settings → Signatures and Settings → Templates (signatures-templates.html), kept on the
   * WeMailIt server (D24). Without it there are no such pages.
   */
  signatures?: SignatureStore | null | undefined;
  /** The mail accounts, as the signature defaults name them. */
  accounts?: { id: string; address: string }[] | undefined;
}

export function WebSettings({
  client,
  filters,
  tags,
  session,
  onBack,
  account,
  onSaved,
  calendar,
  onCalendarSaved,
  vacation,
  vacationTag,
  onVacationSaved,
  startPage,
  startAccountId,
  signatures,
  accounts,
}: WebSettingsProps) {
  const [page, setPage] = useState<Page>(startPage ?? "mail");
  const shown =
    page === "filters" && filters
      ? "filters"
      : page === "tags" && tags
        ? "tags"
        : page === "calendar" && calendar
          ? "calendar"
          : page === "vacation" && vacation
            ? "vacation"
            : (page === "signatures" || page === "templates") && signatures
              ? page
              : "mail";
  // Unsaved changes in the rule editor: every way out of the page asks first.
  const leave = useLeaveGuard();
  const side = useLayoutMode() === "desktop";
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
        {menu && (
          <AccountMenu user={menu.user} onSignOut={menu.onSignOut} onOpenPage={menu.onOpenPage} />
        )}
      </header>
      {side && nav}
      <main className="desktop-settings" id="main">
        <div className="desktop-settings__layout">
          {!side && nav}
          <div className="page-inner" key={shown}>
            {shown === "filters" && filters ? (
              <FiltersPage
                client={filters}
                session={session}
                onDirtyChange={leave.onDirtyChange}
                guardUnload
              />
            ) : shown === "tags" && tags ? (
              <TagsPage client={tags} />
            ) : shown === "signatures" && signatures ? (
              <SignaturesPage
                store={signatures}
                accounts={accounts ?? []}
                onDirtyChange={leave.onDirtyChange}
              />
            ) : shown === "templates" && signatures ? (
              <TemplatesPage
                store={signatures}
                accounts={accounts ?? []}
                onDirtyChange={leave.onDirtyChange}
              />
            ) : shown === "calendar" && calendar ? (
              <CalendarSettingsPage client={calendar} app="web" onSaved={onCalendarSaved} />
            ) : shown === "vacation" && vacation ? (
              <VacationPage
                client={vacation}
                session={session}
                onDirtyChange={leave.onDirtyChange}
                guardUnload
                initialAccountId={startAccountId}
                onSaved={onVacationSaved}
                onBackToMail={() => {
                  leave.guard(onBack);
                }}
                onSignInWithMail={
                  account
                    ? () => {
                        void account.onSignOut();
                      }
                    : undefined
                }
              />
            ) : (
              <MailSettingsPage
                client={client}
                app="web"
                onSaved={onSaved}
                searchPerson={account?.user.email}
              />
            )}
          </div>
        </div>
      </main>
      {leave.dialog}
    </>
  );
}
