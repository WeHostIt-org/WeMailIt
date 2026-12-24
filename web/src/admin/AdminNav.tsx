/**
 * Administration side navigation (design/mockups/single-sign-on-people.html,
 * people-and-devices.html and mailcow-control.html): People (People, Devices), Sign-In and
 * the Mail Server. At phone width it becomes a row of links above the page.
 */

import { Icon, type IconName } from "../ui/Icon.tsx";

export type AdminPage =
  "people" | "devices" | "two-step" | "single-sign-on" | "mailcow" | "shared-mailboxes" | "general";

const GROUPS: { label: string; pages: { page: AdminPage; icon: IconName; label: string }[] }[] = [
  {
    label: "People",
    pages: [
      { page: "people", icon: "users", label: "People" },
      { page: "devices", icon: "laptop", label: "Devices" },
    ],
  },
  {
    label: "Sign-In",
    pages: [
      { page: "two-step", icon: "shield", label: "Two-Step Verification" },
      { page: "single-sign-on", icon: "key", label: "Single Sign-On" },
    ],
  },
  {
    label: "Mail Server",
    pages: [
      { page: "mailcow", icon: "server", label: "Mailcow" },
      { page: "shared-mailboxes", icon: "mail", label: "Shared Mailboxes" },
      { page: "general", icon: "settings", label: "General" },
    ],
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
        <div className="admin-nav-group" key={g.label}>
          <p className="sub-head">{g.label}</p>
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
