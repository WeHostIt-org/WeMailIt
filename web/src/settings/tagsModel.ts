/**
 * Settings → Tags (design/mockups/tags.html, views 5 and 6): what the page needs from the
 * mail client, and the plain helpers it uses.
 */

import type {
  ActionReportWire,
  MailClient,
  TagColorWire,
  TagListChangeWire,
  TagListWire,
  TagMailRequestWire,
  TagPlacesWire,
} from "../api/types.ts";

export interface TagsClient {
  tags(): Promise<TagListWire>;
  createTag(name: string, color?: TagColorWire): Promise<TagListChangeWire>;
  changeTag(
    tagId: string,
    change: { name?: string; color?: TagColorWire },
  ): Promise<TagListChangeWire>;
  removeTag(tagId: string): Promise<TagListChangeWire>;
  restoreTag(tagId: string): Promise<TagListChangeWire>;
  adoptTag(keyword: string, color?: TagColorWire): Promise<TagListChangeWire>;
  addCommonTags(): Promise<TagListChangeWire>;
  tagPlaces(tagId: string): Promise<TagPlacesWire>;
  tagMail(folderId: string, request: TagMailRequestWire): Promise<ActionReportWire>;
}

/** The page's client, or null when this mail client has no tags (sample data, older servers). */
export function tagsClient(client: MailClient | null | undefined): TagsClient | null {
  if (
    !client?.tags ||
    !client.createTag ||
    !client.changeTag ||
    !client.removeTag ||
    !client.restoreTag ||
    !client.adoptTag ||
    !client.addCommonTags ||
    !client.tagPlaces ||
    !client.tagMail
  )
    return null;
  return {
    tags: client.tags.bind(client),
    createTag: client.createTag.bind(client),
    changeTag: client.changeTag.bind(client),
    removeTag: client.removeTag.bind(client),
    restoreTag: client.restoreTag.bind(client),
    adoptTag: client.adoptTag.bind(client),
    addCommonTags: client.addCommonTags.bind(client),
    tagPlaces: client.tagPlaces.bind(client),
    tagMail: client.tagMail.bind(client),
  };
}

export const TAG_COLORS: readonly { color: TagColorWire; label: string }[] = [
  { color: "cyan", label: "Cyan" },
  { color: "green", label: "Green" },
  { color: "blue", label: "Blue" },
  { color: "amber", label: "Amber" },
  { color: "pink", label: "Pink" },
  { color: "grey", label: "Grey" },
];

/** The five common tags shown in the empty state (D3), as the server adds them. */
export const COMMON_TAGS: readonly { name: string; color: TagColorWire }[] = [
  { name: "Important", color: "pink" },
  { name: "Work", color: "amber" },
  { name: "Personal", color: "green" },
  { name: "To Do", color: "blue" },
  { name: "Later", color: "grey" },
];

/**
 * The keyword other mail programs will see for a new name, shown under the name field. Only
 * for names in plain ASCII (the server makes the real one; others get an encoded keyword).
 */
export function keywordPreview(name: string): string | null {
  const trimmed = name.trim();
  if (trimmed === "" || /[^\x20-\x7e]/.test(trimmed)) return null;
  return trimmed.toLowerCase().replace(/[^a-z0-9]/g, "_");
}

/** What is wrong with a name before it is sent (the server checks again), or null. */
export function nameProblem(name: string, maxLength: number): string | null {
  const trimmed = name.trim();
  if (trimmed === "") return "Give the tag a name.";
  if (/[\p{Cc}\u{2028}\u{2029}]/u.test(name))
    return "Use letters, numbers, spaces and punctuation.";
  const n = Array.from(trimmed).length;
  if (n > maxLength) return `Use at most ${String(maxLength)} characters (this has ${String(n)}).`;
  return null;
}

export function conversationsText(n: number): string {
  return `${String(n)} ${n === 1 ? "conversation" : "conversations"}`;
}

export function messagesText(n: number): string {
  return `${String(n)} ${n === 1 ? "message" : "messages"}`;
}

/** "2 December", for Recently Removed. */
export function dayText(unixSeconds: number): string {
  return new Date(unixSeconds * 1000).toLocaleDateString("en-GB", {
    day: "numeric",
    month: "long",
  });
}

/** Messages per tagging request (the server takes at most 1000). */
const BATCH = 500;

/**
 * Takes a tag off (or puts it back on) the messages listed by `places`, folder by folder in
 * batches; `onProgress` gets the messages done so far. Returns the messages changed and the
 * ones that were not.
 */
export async function tagEverywhere(
  client: Pick<TagsClient, "tagMail">,
  tagId: string,
  add: boolean,
  places: TagPlacesWire["folders"],
  onProgress?: (done: number) => void,
): Promise<{ done: number; failed: number }> {
  let done = 0;
  let failed = 0;
  for (const place of places) {
    for (let at = 0; at < place.messageIds.length; at += BATCH) {
      const messageIds = place.messageIds.slice(at, at + BATCH);
      try {
        const report = await client.tagMail(place.folderId, { messageIds, tagId, add });
        done += report.done;
        failed += report.failed + report.unknown;
      } catch {
        failed += messageIds.length;
      }
      onProgress?.(done);
    }
  }
  return { done, failed };
}
