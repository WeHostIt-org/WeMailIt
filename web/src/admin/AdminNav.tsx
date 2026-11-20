/**
 * Administration side navigation (design/mockups/single-sign-on-people.html): the
 * Sign-In pages. At phone width it becomes a row of links above the page.
 */

import { Icon, type IconName } from "../ui/Icon.tsx";

export type AdminPage = "two-step" | "single-sign-on";

const PAGES: { page: AdminPage; icon: IconName; label: string }[] = [
  { page: "two-step", icon: "shield", label: "Two-Step Verification" },
  { page: "single-sign-on", icon: "key", label: "Single Sign-On" },
];

interface AdminNavProps {
  current: AdminPage;
  onOpen: (page: AdminPage) => void;
}

export function AdminNav({ current, onOpen }: AdminNavProps) {
  return (
    <nav className="admin-nav" aria-label="Administration">
      <p className="sub-head">Sign-In</p>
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
    </nav>
  );
}
