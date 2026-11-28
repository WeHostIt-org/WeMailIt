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
    plan: "Calendars come from your Mailcow server (SOGo, CalDAV) and need a mail account that is signed in. Sample data and single sign-on sessions have none.",
  },
  {
    id: "contacts",
    label: "Contacts",
    icon: "contacts",
    shortcut: 3,
    plan: "Contacts come from the address books on your Mailcow server (SOGo, CardDAV) and need a mail account that is signed in. Sample data and single sign-on sessions have none.",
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
