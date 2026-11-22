import type { IconName } from "../ui/Icon.tsx";
import type { Folder } from "./model.ts";

/** The icon of a folder by its purpose (the folder pane and the Move To picker). */
export const ROLE_ICON: Record<Folder["role"], IconName> = {
  inbox: "inbox",
  drafts: "draft",
  sent: "send",
  archive: "archive",
  junk: "spam",
  trash: "trash",
  custom: "folder",
};
