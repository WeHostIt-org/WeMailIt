/**
 * Administration side navigation (design/mockups/single-sign-on-people.html and
 * mailcow-control.html): the Sign-In pages and the Mail Server. At phone width it becomes
 * a row of links above the page.
 */

import { Icon, type IconName } from "../ui/Icon.tsx";

export type AdminPage = "two-step" | "single-sign-on" | "mailcow";

const GROUPS: { head: string; pages: { page: AdminPage; icon: IconName; label: string }[] }[] = [
  {
    head: "Sign-In",
    pages: [
      { page: "two-step", icon: "shield", label: "Two-Step Verification" },
      { page: "single-sign-on", icon: "key", label: "Single Sign-On" },
    ],
  },
  {
    head: "Mail Server",
    pages: [{ page: "mailcow", icon: "server", label: "Mailcow" }],
  },
];

interface AdminNavProps {
  current: AdminPage;
  onOpen: (page: AdminPage) => void;
}

export function AdminNav({ current, onOpen }: AdminNavProps) {
  return (
    <nav className="admin-nav" aria-label="Administration">
      {GROUPS.map((g) => (
        <div key={g.head}>
          <p className="sub-head">{g.head}</p>
          <ul>
            {g.pages.map((p) => (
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
      ))}
    </nav>
  );
}
