import { fullPath, MAX_INDENT, spokenPath } from "./folderTree.ts";
import type { PickerFolder } from "./MoveToPicker.tsx";

/** The folders whose path (any part of it, any case) contains the filter. */
export function matchingFolders(folders: PickerFolder[], filter: string): PickerFolder[] {
  const q = filter.trim().toLowerCase();
  return folders.filter((f) => !q || fullPath(f.path, f.folder.name).toLowerCase().includes(q));
}

/** A folder can be chosen: not the current one, and one that can hold mail. */
export const offerable = (f: PickerFolder) => !f.current && f.folder.cannotHoldMail !== true;

/** A line of Move To: a folder in Recent Folders or All Folders. */
export interface PickerRow {
  f: PickerFolder;
  group: "recent" | "all";
  /** Its id in the list (a folder can be in both groups). */
  key: string;
  /** Indent steps (All Folders without a filter only). */
  depth: number;
  /** Its path is shown before its name (Recent Folders, and while filtering). */
  showPath: boolean;
  /** What a screen reader hears. */
  label: string;
  hint: string | undefined;
}

/** What a folder's line says beside its name. */
export const hintOf = (f: PickerFolder) =>
  f.folder.cannotHoldMail ? "Cannot Hold Mail" : f.current ? "Current Folder" : f.hint;

/**
 * Move To's lines (view 3): Recent Folders first while the filter is empty, then All
 * Folders at their depth; while filtering, the matches with their paths and no indent.
 * `offered` are the lines Up and Down go through, in order (greyed ones are skipped).
 */
export function pickerRows(
  folders: PickerFolder[],
  recent: PickerFolder[],
  filter: string,
): { recent: PickerRow[]; all: PickerRow[]; offered: PickerRow[] } {
  const q = filter.trim().toLowerCase();
  const row = (f: PickerFolder, group: PickerRow["group"]): PickerRow => {
    const hint = hintOf(f);
    return {
      f,
      group,
      key: `${group === "recent" ? "r" : "t"}-${f.folder.id}`,
      depth: group === "all" && !q ? Math.min(f.path.length, MAX_INDENT) : 0,
      showPath: (group === "recent" || q !== "") && f.path.length > 0,
      label: spokenPath(f.path, f.folder.name) + (hint ? `, ${hint.toLowerCase()}` : ""),
      hint,
    };
  };
  const recentRows = q ? [] : recent.filter(offerable).map((f) => row(f, "recent"));
  const allRows = matchingFolders(folders, filter).map((f) => row(f, "all"));
  return {
    recent: recentRows,
    all: allRows,
    offered: [...recentRows, ...allRows].filter((r) => offerable(r.f)),
  };
}
