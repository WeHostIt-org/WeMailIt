import type { PickerFolder } from "./MoveToPicker.tsx";

/** The folders whose name or parent's name contains the filter (any case). */
export function matchingFolders(folders: PickerFolder[], filter: string): PickerFolder[] {
  const q = filter.trim().toLowerCase();
  return folders.filter(
    (f) => !q || `${f.folder.name} ${f.parentName ?? ""}`.toLowerCase().includes(q),
  );
}
