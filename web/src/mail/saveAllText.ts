import type { SavedAttachmentWire } from "../api/types.ts";
import { fileSize } from "./format.ts";

/**
 * The rules and words of Save All for attachments
 * (design/mockups/calendar-export-save-all.html, views 3 to 5).
 */

/**
 * One ZIP holds at most this much (the server's one-attachment limit, D15). The page greys
 * Save All above it from the listed sizes; an administrator's lower download limit is only
 * known from the server's 413, which then greys it the same way.
 */
export const ZIP_MAX_BYTES = 40 * 1024 * 1024;
/** And at most this many files (D15); the desktop app saves at most as many (D23). */
export const SAVE_ALL_MAX_FILES = 100;

export function messageOf(error: unknown, fallback: string): string {
  return sentence(error instanceof Error && error.message ? error.message : fallback);
}

/** `text` with a closing full stop when it has none, so the next sentence does not run on. */
export function sentence(text: string): string {
  const trimmed = text.trim();
  return trimmed === "" || /[.!?…]$/.test(trimmed) ? trimmed : `${trimmed}.`;
}

/** The status line while the desktop app saves (view 4): "Saving 2 of 5 to Downloads…". */
export function savingText(
  files: SavedAttachmentWire[],
  folder: string | null,
  stopping: boolean,
  choosing: boolean,
): string {
  if (stopping) return "Stopping after the file being written…";
  if (files.length === 0) return choosing ? "Choose a folder for the attachments…" : "Saving…";
  const done = files.filter((f) => f.state === "saved" || f.state === "failed").length;
  const where = folder ? ` to ${folder}` : "";
  return `Saving ${String(done)} of ${String(files.length)}${where}…`;
}

const COUNT_WORDS = [
  "",
  "One",
  "Two",
  "Three",
  "Four",
  "Five",
  "Six",
  "Seven",
  "Eight",
  "Nine",
  "Ten",
];

/** "Two", "Three" … up to ten, then digits (to start a sentence). */
export function countWord(n: number): string {
  return COUNT_WORDS[n] ?? String(n);
}

/** "a", "a and b", "a, b and c". */
export function listOf(names: string[]): string {
  if (names.length <= 1) return names.join("");
  return `${names.slice(0, -1).join(", ")} and ${names[names.length - 1] ?? ""}`;
}

/**
 * The names the attachments get in the ZIP, as the server makes them unique (ignoring
 * case): the second `photo.jpg` is `photo (2).jpg`. Only used to say so.
 */
export function uniqueNames(names: string[]): string[] {
  const used = new Set<string>();
  return names.map((name) => {
    const dot = name.lastIndexOf(".");
    const [stem, ext] = dot > 0 ? [name.slice(0, dot), name.slice(dot)] : [name, ""];
    let candidate = name;
    for (let n = 2; used.has(candidate.toLowerCase()); n += 1)
      candidate = `${stem} (${String(n)})${ext}`;
    used.add(candidate.toLowerCase());
    return candidate;
  });
}

/**
 * Why Save All is greyed on the web (D15, view 3), or null: above one ZIP's limits,
 * worked out from the listed sizes, or without a connection.
 */
export function zipBlocked(sizes: number[], online: boolean): string | null {
  const count = sizes.length;
  const total = sizes.reduce((sum, s) => sum + s, 0);
  if (count > SAVE_ALL_MAX_FILES)
    return `This message has ${String(count)} attachments, more than one ZIP holds (${String(SAVE_ALL_MAX_FILES)}). Download them one at a time above.`;
  if (total > ZIP_MAX_BYTES)
    return `These attachments are ${fileSize(total)} together, more than one ZIP holds (40 MB). Download them one at a time above.`;
  if (!online) return "Needs A Connection: attachments come from the WeMailIt server.";
  return null;
}

/** The words of one row of the desktop app's list ("Saved as…", "Not saved: …"). */
export function rowText(file: SavedAttachmentWire): string {
  switch (file.state) {
    case "waiting":
      return "Waiting";
    case "saving":
      return "Saving…";
    case "saved": {
      const as = file.savedAs ?? file.name;
      if (file.note === "already_there") return `Saved as ${as}: ${file.name} was already there.`;
      if (file.note === "same_name" && file.sameNameAs)
        return `Saved as ${as}: two attachments are named ${file.sameNameAs}.`;
      return "Saved";
    }
    case "failed":
      switch (file.note) {
        case "too_large":
          return "Not saved: it is larger than WeMailIt saves (40 MB).";
        case "timed_out":
          return "Not saved: saving took too long.";
        case "name":
          return "Not saved: the folder did not take its name. Try another folder.";
        case "folder":
          return "Not saved: the folder could not be written to.";
        default:
          return "Not saved: it could not be read from the message.";
      }
  }
}
