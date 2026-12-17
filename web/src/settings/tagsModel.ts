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

/** "3 Messages", for titles and buttons. */
export function messagesTitle(n: number): string {
  return `${String(n)} ${n === 1 ? "Message" : "Messages"}`;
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

/** Messages in one folder, as `tagPlaces` lists them. */
export type TagPlace = TagPlacesWire["folders"][number];

export interface TagRun {
  /** Messages changed. */
  done: number;
  /** Messages not changed, or that may not have changed. */
  failed: number;
  /**
   * The messages the tag really came off (changed, and the server said they had it
   * before), by folder: what Undo and Restore put it back on, and nothing else.
   */
  changed: TagPlace[];
  /** Stopped because `signal` was aborted (the page was left). */
  aborted: boolean;
}

/**
 * Takes a tag off (or puts it back on) the messages listed by `places`, folder by folder in
 * batches; `onProgress` gets the messages done so far. Stops before the next batch once
 * `signal` is aborted.
 */
export async function tagEverywhere(
  client: Pick<TagsClient, "tagMail">,
  tagId: string,
  add: boolean,
  places: readonly TagPlace[],
  options: { signal?: AbortSignal; onProgress?: (done: number) => void } = {},
): Promise<TagRun> {
  const run: TagRun = { done: 0, failed: 0, changed: [], aborted: false };
  for (const place of places) {
    const changed: string[] = [];
    for (let at = 0; at < place.messageIds.length; at += BATCH) {
      if (options.signal?.aborted) {
        run.aborted = true;
        break;
      }
      const messageIds = place.messageIds.slice(at, at + BATCH);
      try {
        const report = await client.tagMail(place.folderId, { messageIds, tagId, add });
        run.done += report.done;
        run.failed += report.failed + report.unknown;
        for (const r of report.results)
          if (r.outcome === "done" && r.wasTagged === !add) changed.push(r.messageId);
      } catch {
        run.failed += messageIds.length;
      }
      options.onProgress?.(run.done);
    }
    if (changed.length > 0) run.changed.push({ ...place, messageIds: changed });
    if (run.aborted) break;
  }
  return run;
}

/** The most times the take-off asks the server again for mail that still has the tag. */
const MAX_PASSES = 50;

/**
 * Takes a tag off all the person's mail (every folder but Trash): `first` is what
 * `tagPlaces` answered already. While the server says there is `more`, it asks again and
 * goes on, until nothing is left, a pass changes nothing, something fails or `signal` is
 * aborted. `remaining` is how many messages still have the tag afterwards (0 when it is
 * off everything), or null when that could not be asked.
 */
export async function takeTagOffEverywhere(
  client: Pick<TagsClient, "tagMail" | "tagPlaces">,
  tagId: string,
  first: TagPlacesWire,
  options: { signal?: AbortSignal; onProgress?: (done: number) => void } = {},
): Promise<TagRun & { remaining: number | null }> {
  const all: TagRun = { done: 0, failed: 0, changed: [], aborted: false };
  let places = first;
  for (let pass = 0; pass < MAX_PASSES; pass += 1) {
    const before = all.done;
    const run = await tagEverywhere(client, tagId, false, places.folders, {
      ...(options.signal ? { signal: options.signal } : {}),
      onProgress: (done) => options.onProgress?.(before + done),
    });
    all.done += run.done;
    all.failed += run.failed;
    all.changed.push(...run.changed);
    all.aborted = run.aborted;
    if (!places.more) return { ...all, remaining: run.failed };
    if (run.aborted || run.failed > 0 || run.done === 0) break;
    try {
      places = await client.tagPlaces(tagId);
    } catch {
      return { ...all, remaining: null };
    }
  }
  if (options.signal?.aborted) return { ...all, remaining: null };
  try {
    return { ...all, remaining: (await client.tagPlaces(tagId)).messageCount };
  } catch {
    return { ...all, remaining: null };
  }
}

/**
 * The messages a removed tag was taken off, while this tab still has their list (view 6:
 * Restore offers to put the tag back on them). By tag id; forgotten once used.
 */
export const takenOffMail = new Map<string, TagPlace[]>();

export function messageCountOf(places: readonly TagPlace[]): number {
  return places.reduce((n, p) => n + p.messageIds.length, 0);
}
