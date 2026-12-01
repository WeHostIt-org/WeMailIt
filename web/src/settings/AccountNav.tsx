/**
 * The side navigation of your own settings (design/mockups/people-and-devices.html,
 * views 1 and 2): Account Security, Mail Accounts and Sign-In Methods. At phone width it
 * becomes a row of links above the page (the Administration navigation's styles).
 */

import { Icon, type IconName } from "../ui/Icon.tsx";
import type { OwnSettingsPage } from "./ownPages.ts";

const PAGES: { page: OwnSettingsPage; icon: IconName; label: string }[] = [
  { page: "security", icon: "shield", label: "Account Security" },
  { page: "mail-accounts", icon: "mail", label: "Mail Accounts" },
  { page: "sign-in-methods", icon: "key", label: "Sign-In Methods" },
];

interface AccountNavProps {
  current: OwnSettingsPage;
  onOpen: (page: OwnSettingsPage) => void;
}

export function AccountNav({ current, onOpen }: AccountNavProps) {
  return (
    <nav className="admin-nav" aria-label="Your Settings">
      <div className="admin-nav-group">
        <p className="sub-head">Your Account</p>
        <ul>
          {PAGES.map((p) => (
            <li key={p.page}>
              <button
                type="button"
                className="menu-item"
                aria-current={p.page === current ? "page" : undefined}
                onClick={() => {
                  onOpen(p.page);
                }}
              >
                <Icon name={p.icon} size="sm" />
                {p.label}
              </button>
            </li>
          ))}
        </ul>
      </div>
    </nav>
  );
}
