import type { IconName } from "../ui/Icon.tsx";

export type ModuleId = "mail" | "calendar" | "contacts" | "tasks" | "notes" | "settings";

export interface ModuleInfo {
  id: ModuleId;
  label: string;
  icon: IconName;
  /** Ctrl+N shortcut digit, for the rail modules. */
  shortcut?: number;
  /** What the module will do, shown on its "Not Available Yet" page. */
  plan: string;
}

export const MODULES: readonly ModuleInfo[] = [
  { id: "mail", label: "Mail", icon: "mail", shortcut: 1, plan: "" },
  {
    id: "calendar",
    label: "Calendar",
    icon: "calendar",
    shortcut: 2,
    plan: "Calendars from your Mailcow server (SOGo, CalDAV) are planned.",
  },
  {
    id: "contacts",
    label: "Contacts",
    icon: "contacts",
    shortcut: 3,
    plan: "Address books from your Mailcow server (SOGo, CardDAV) are planned.",
  },
  {
    id: "tasks",
    label: "Tasks",
    icon: "tasks",
    shortcut: 4,
    plan: "Task lists are planned.",
  },
  {
    id: "notes",
    label: "Notes",
    icon: "notes",
    shortcut: 5,
    plan: "Notes are planned.",
  },
  {
    id: "settings",
    label: "Settings",
    icon: "settings",
    plan: "Account and app settings are planned. Theme and density are in the top bar.",
  },
];
