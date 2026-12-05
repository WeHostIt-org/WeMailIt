import type { Conversation, Tag } from "./model.ts";

/** A tag on all, some or none of the conversations a tag list is for. */
export type TagState = "on" | "mixed" | "off";

/** Each tag's state over `list`: on all of them, on some, or on none. */
export function tagStates(
  tags: readonly Tag[],
  list: readonly Conversation[],
): Map<string, TagState> {
  const states = new Map<string, TagState>();
  for (const t of tags) {
    const n = list.filter((c) => c.tagIds.includes(t.id)).length;
    states.set(t.id, n === 0 ? "off" : n === list.length ? "on" : "mixed");
  }
  return states;
}

/** "Tag 1 Conversation", "Tag 3 Conversations". */
export const tagHeading = (n: number) =>
  `Tag ${String(n)} ${n === 1 ? "Conversation" : "Conversations"}`;
