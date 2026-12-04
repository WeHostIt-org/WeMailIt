import { describe, expect, it } from "vitest";

import { findMatch, pickerRows } from "./folderFilter.ts";
import { folderPath, fullPath, nestFolders, spokenPath, type PathFolder } from "./folderTree.ts";
import type { Folder } from "./model.ts";
import type { PickerFolder } from "./MoveToPicker.tsx";

const wire = (id: string, name: string, selectable = true): PathFolder => ({
  id,
  accountId: "a",
  name,
  delimiter: "/",
  selectable,
});

const make = (f: PathFolder, name: string, parentId: string | undefined): Folder => ({
  id: f.id,
  accountId: f.accountId,
  name,
  role: f.name === "INBOX" ? "inbox" : "custom",
  ...(parentId === undefined ? {} : { parentId }),
  totalCount: 0,
  unreadCount: 0,
});

const order = (a: Folder, b: Folder) =>
  (a.role === "inbox" ? 0 : 1) - (b.role === "inbox" ? 0 : 1) || a.name.localeCompare(b.name);

describe("folders inside folders (D10, D11)", () => {
  const nested = nestFolders(
    [
      wire("p", "Projects"),
      wire("vc26", "Projects/Vendor Contracts/2026"),
      wire("hm", "Projects/Harbor Migration"),
      wire("vc", "Projects/Vendor Contracts"),
      wire("cw", "Projects/Harbor Migration/Cutover Weekend"),
      wire("in", "INBOX"),
      wire("sh", "Shared", false),
      wire("team", "Shared/Team"),
      wire("empty", "Empty", false),
      wire("deep", "Lost/Parent/Child"),
    ],
    make,
    order,
  );

  it("gives each folder its own name, its parent, and the folder pane's order", () => {
    expect(nested.map((f) => [f.id, f.name, f.parentId ?? null])).toEqual([
      ["in", "INBOX", null],
      ["deep", "Lost/Parent/Child", null],
      ["p", "Projects", null],
      ["hm", "Harbor Migration", "p"],
      ["cw", "Cutover Weekend", "hm"],
      ["vc", "Vendor Contracts", "p"],
      ["vc26", "2026", "vc"],
      ["sh", "Shared", null],
      ["team", "Team", "sh"],
    ]);
  });

  it("keeps a folder that cannot hold mail only with folders inside it, greyed", () => {
    expect(nested.find((f) => f.id === "sh")?.cannotHoldMail).toBe(true);
    expect(nested.find((f) => f.id === "empty")).toBeUndefined();
    expect(nested.find((f) => f.id === "team")?.cannotHoldMail).toBeUndefined();
  });

  it("names the path and says it the way a screen reader should", () => {
    const cw = nested.find((f) => f.id === "cw");
    if (!cw) throw new Error("no folder");
    const path = folderPath(cw, nested);
    expect(path).toEqual(["Projects", "Harbor Migration"]);
    expect(fullPath(path, cw.name)).toBe("Projects / Harbor Migration / Cutover Weekend");
    expect(spokenPath(path, cw.name)).toBe("Cutover Weekend, in Projects, Harbor Migration");
    expect(spokenPath([], "Inbox")).toBe("Inbox");
  });

  const picker: PickerFolder[] = nested.map((f) => ({
    folder: f,
    icon: "folder",
    path: folderPath(f, nested),
    current: f.id === "in",
  }));

  it("Move To: Recent Folders first, then every folder at its depth, greyed ones skipped", () => {
    const recent = picker.filter((p) => ["cw", "in"].includes(p.folder.id));
    const rows = pickerRows(picker, recent, "");
    // The current folder is left out of Recent Folders.
    expect(rows.recent.map((r) => r.f.folder.id)).toEqual(["cw"]);
    expect(rows.recent[0]?.showPath).toBe(true);
    expect(rows.recent[0]?.key).toBe("r-cw");
    expect(rows.all.find((r) => r.f.folder.id === "cw")?.depth).toBe(2);
    expect(rows.all.find((r) => r.f.folder.id === "p")?.depth).toBe(0);
    expect(rows.all.find((r) => r.f.folder.id === "cw")?.showPath).toBe(false);
    expect(rows.all.find((r) => r.f.folder.id === "sh")?.label).toBe("Shared, cannot hold mail");
    expect(rows.all.find((r) => r.f.folder.id === "in")?.label).toBe("INBOX, current folder");
    expect(rows.all.find((r) => r.f.folder.id === "cw")?.label).toBe(
      "Cutover Weekend, in Projects, Harbor Migration",
    );
    // Up and Down: Recent, then All, without the current folder or the greyed one.
    const offered = rows.offered.map((r) => r.key);
    expect(offered[0]).toBe("r-cw");
    expect(offered).toContain("t-cw");
    expect(offered).not.toContain("t-in");
    expect(offered).not.toContain("t-sh");
  });

  it("filtering matches any part of the path and shows the path, without indent", () => {
    const rows = pickerRows(picker, [], "vendor");
    expect(rows.recent).toEqual([]);
    expect(rows.all.map((r) => r.f.folder.id)).toEqual(["vc", "vc26"]);
    expect(rows.all.every((r) => r.depth === 0 && r.showPath)).toBe(true);
    // Two folders with the same name are told apart by their paths.
    const twins = pickerRows(
      [
        ...picker,
        {
          folder: { ...make(wire("o26", "Other/2026"), "2026", "o"), parentId: "o" },
          icon: "folder",
          path: ["Other"],
          current: false,
        },
      ],
      [],
      "2026",
    );
    expect(twins.all.map((r) => fullPath(r.f.path, r.f.folder.name))).toEqual([
      "Projects / Vendor Contracts / 2026",
      "Other / 2026",
    ]);
  });

  it("a path typed with / alone finds the folder too (L7)", () => {
    expect(pickerRows(picker, [], "projects/harbor").all.map((r) => r.f.folder.id)).toEqual([
      "hm",
      "cw",
    ]);
    expect(findMatch("Projects / Harbor Migration", "projects/harbor")).toEqual([0, 17]);
  });
});

describe("special folders on a server that keeps them inside the Inbox (L7)", () => {
  const ROLES: Record<string, Folder["role"]> = {
    INBOX: "inbox",
    "INBOX.Sent": "sent",
    "INBOX.Trash": "trash",
    "INBOX.Junk": "junk",
    "INBOX.Drafts": "drafts",
    "INBOX.Archive": "archive",
  };
  const dotted = (id: string, name: string): PathFolder => ({
    id,
    accountId: "a",
    name,
    delimiter: ".",
    selectable: true,
  });
  const makeRole = (f: PathFolder, name: string, parentId: string | undefined): Folder => ({
    ...make(f, name, parentId),
    role: ROLES[f.name] ?? "custom",
  });

  it("Sent, Trash, Junk, Drafts and Archive stay at the top; other folders nest", () => {
    const nested = nestFolders(
      [
        dotted("in", "INBOX"),
        dotted("se", "INBOX.Sent"),
        dotted("tr", "INBOX.Trash"),
        dotted("ju", "INBOX.Junk"),
        dotted("dr", "INBOX.Drafts"),
        dotted("ar", "INBOX.Archive"),
        dotted("pr", "INBOX.Projects"),
      ],
      makeRole,
      order,
    );
    const at = (id: string) => nested.find((f) => f.id === id);
    for (const id of ["se", "tr", "ju", "dr", "ar"]) expect(at(id)?.parentId).toBeUndefined();
    expect(at("se")?.name).toBe("Sent");
    expect(at("pr")?.parentId).toBe("in");
  });
});

describe("the match's place in the text (L7)", () => {
  it("is right for letters whose lower case is longer", () => {
    // "İ" is one character; its lower case is two.
    const text = `${String.fromCharCode(0x130)}stanbul / Kunden`;
    const hit = findMatch(text, "kunden");
    expect(hit).not.toBeNull();
    if (!hit) return;
    expect(text.slice(hit[0], hit[1])).toBe("Kunden");
    expect(
      findMatch(`${String.fromCharCode(0x130)}stanbul`, `i${String.fromCharCode(0x307)}st`),
    ).toEqual([0, 3]);
    expect(findMatch("Inbox", "zzz")).toBeNull();
  });
});
