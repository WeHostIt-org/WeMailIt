/**
 * Folders inside folders (design/mockups/mail-actions-more.html, view 3, D10 and D11): the
 * same depth and path in the folder pane, the Move To picker and the phone's Move To sheet.
 */

import type { Folder } from "./model.ts";

/** Indents stop at this depth; deeper folders show their path instead. */
export const MAX_INDENT = 4;

/** Folders with a special purpose: always at the top level. */
const SPECIAL = new Set<Folder["role"]>(["drafts", "sent", "archive", "junk", "trash"]);

/** What the server says about a folder that matters for its place in the tree. */
export interface PathFolder {
  id: string;
  accountId: string;
  /** The full path, e.g. `Projects/Harbor Migration`. */
  name: string;
  delimiter?: string | null | undefined;
  selectable: boolean;
}

/**
 * The folders as a tree, in the folder pane's order: each folder named by its own part of
 * the path, with `parentId` set to the nearest folder above it the server listed. A folder
 * that cannot hold mail (`\Noselect`) is kept only when a folder that can is inside it,
 * marked `cannotHoldMail`. `order` sorts the folders of one level (the top level puts the
 * Inbox, Drafts and the other special folders first).
 */
export function nestFolders<F extends PathFolder>(
  wire: readonly F[],
  make: (f: F, name: string, parentId: string | undefined) => Folder,
  order: (a: Folder, b: Folder) => number,
): Folder[] {
  const parts = (f: F) => (f.delimiter ? f.name.split(f.delimiter) : [f.name]);
  const key = (accountId: string, path: string) => `${accountId}\u0000${path}`;
  const byPath = new Map(wire.map((f) => [key(f.accountId, f.name), f]));

  const placed = wire.map((f) => {
    const p = parts(f);
    let parent: F | undefined;
    let depth = p.length - 1;
    for (; depth > 0; depth -= 1) {
      parent = byPath.get(key(f.accountId, p.slice(0, depth).join(f.delimiter ?? "")));
      if (parent) break;
    }
    const name = parent ? p.slice(depth).join(f.delimiter ?? "") : f.name;
    const folder = make(f, name, parent?.id);
    // The special folders stay at the top level, also where the server keeps every folder
    // inside the Inbox (`INBOX.Sent`, `INBOX.Trash` with "." as the delimiter).
    if (parent && SPECIAL.has(folder.role)) {
      const top: Folder = { ...folder };
      delete top.parentId;
      return { wire: f, folder: top };
    }
    return { wire: f, folder };
  });

  // Folders that cannot hold mail stay only with a folder that can somewhere inside.
  const children = new Map<string | undefined, typeof placed>();
  for (const p of placed) {
    const list = children.get(p.folder.parentId) ?? [];
    list.push(p);
    children.set(p.folder.parentId, list);
  }
  const holds = (p: (typeof placed)[number]): boolean =>
    p.wire.selectable || (children.get(p.folder.id) ?? []).some(holds);

  const out: Folder[] = [];
  const walk = (parentId: string | undefined) => {
    const level = (children.get(parentId) ?? [])
      .filter(holds)
      .sort((a, b) => order(a.folder, b.folder));
    for (const p of level) {
      out.push(p.wire.selectable ? p.folder : { ...p.folder, cannotHoldMail: true });
      walk(p.folder.id);
    }
  };
  walk(undefined);
  return out;
}

/** The names of the folders above `folder`, the top one first. */
export function folderPath(folder: Folder, folders: readonly Folder[]): string[] {
  const path: string[] = [];
  const seen = new Set<string>([folder.id]);
  let parentId = folder.parentId;
  while (parentId !== undefined && !seen.has(parentId)) {
    seen.add(parentId);
    const parent = folders.find((f) => f.id === parentId);
    if (!parent) break;
    path.unshift(parent.name);
    parentId = parent.parentId;
  }
  return path;
}

/** "Projects / Vendor Contracts / 2026": a folder with the folders above it. */
export const fullPath = (path: readonly string[], name: string) => [...path, name].join(" / ");

/** "Cutover Weekend, in Projects, Harbor Migration": what a screen reader hears. */
export const spokenPath = (path: readonly string[], name: string) =>
  path.length > 0 ? `${name}, in ${path.join(", ")}` : name;
