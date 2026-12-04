import { fullPath, MAX_INDENT, spokenPath } from "./folderTree.ts";
import type { PickerFolder } from "./MoveToPicker.tsx";

/**
 * The folders whose path (any part of it, any case) contains the filter, as shown
 * ("Projects / Harbor") or typed with "/" alone ("Projects/Harbor").
 */
export function matchingFolders(folders: PickerFolder[], filter: string): PickerFolder[] {
  const q = filter.trim().toLowerCase();
  return folders.filter(
    (f) =>
      !q ||
      fullPath(f.path, f.folder.name).toLowerCase().includes(q) ||
      [...f.path, f.folder.name].join("/").toLowerCase().includes(q),
  );
}

/**
 * Where the lower-case filter `q` is in `text`, as offsets into `text` itself (a letter
 * whose lower-case form is longer, such as "İ", does not shift the match), or null. A
 * filter typed with "/" alone also matches a path shown with " / ".
 */
export function findMatch(text: string, q: string): [number, number] | null {
  if (!q) return null;
  for (const collapse of [false, true]) {
    let low = "";
    const from: number[] = [];
    const to: number[] = [];
    let i = 0;
    while (i < text.length) {
      if (collapse && text.startsWith(" / ", i)) {
        low += "/";
        from.push(i);
        to.push(i + 3);
        i += 3;
        continue;
      }
      const ch = String.fromCodePoint(text.codePointAt(i) ?? 0);
      const lower = ch.toLowerCase();
      for (let k = 0; k < lower.length; k += 1) {
        from.push(i);
        to.push(i + ch.length);
      }
      low += lower;
      i += ch.length;
    }
    const at = low.indexOf(q);
    if (at >= 0) return [from[at] ?? 0, to[at + q.length - 1] ?? text.length];
  }
  return null;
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
