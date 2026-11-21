/** Helpers of the HTML mail frame in the reading pane (`ReadingPane.tsx`). */

import type { MessageHtml } from "./model.ts";

/**
 * The sandbox of the HTML frame: no scripts, and an opaque origin (no
 * `allow-same-origin`), so the document can reach neither the app nor its cookies or
 * storage. Links open in a new tab outside the sandbox (the document gives every link
 * `target="_blank"` and `rel="noopener noreferrer nofollow"`). The server's policy for the
 * document repeats the same sandbox.
 */
export const HTML_FRAME_SANDBOX = "allow-popups allow-popups-to-escape-sandbox";

/** Why the formatting of a message is not shown (its text is shown instead). */
export const HTML_PROBLEM_NOTES: Record<Exclude<MessageHtml["status"], "ready">, string> = {
  too_large: "This message's formatting is too large to show safely. Showing its text.",
  too_complex: "This message's formatting is too complex to show safely. Showing its text.",
  timed_out: "This message's formatting took too long to prepare. Showing its text.",
  unsafe: "This message's formatting could not be shown safely. Showing its text.",
  busy: "The server is busy, so this message's formatting is not shown. Showing its text.",
};

const plural = (n: number, one: string, many: string) => `${String(n)} ${n === 1 ? one : many}`;

/** What was left out of a shown HTML message; undefined when nothing was. */
export function imagesNote(
  html: Pick<MessageHtml, "remoteImagesBlocked" | "imagesRemoved">,
): string | undefined {
  const parts: string[] = [];
  if (html.remoteImagesBlocked > 0)
    parts.push(
      `${plural(html.remoteImagesBlocked, "remote image", "remote images")} blocked to protect your privacy.`,
    );
  if (html.imagesRemoved > 0)
    parts.push(
      `${plural(html.imagesRemoved, "embedded image", "embedded images")} could not be shown.`,
    );
  return parts.length > 0 ? parts.join(" ") : undefined;
}

/** Longest sender name used in the frame's title, in characters. */
export const FRAME_TITLE_NAME_CHARS = 80;

/**
 * The frame's accessible title, `Message From <sender>`, with the sender's name (chosen by
 * whoever sent the message) cut to {@link FRAME_TITLE_NAME_CHARS} characters, so a long
 * name cannot flood what a screen reader announces.
 */
export function frameTitle(sender: string): string {
  const chars = Array.from(sender.trim());
  const name =
    chars.length > FRAME_TITLE_NAME_CHARS
      ? `${chars.slice(0, FRAME_TITLE_NAME_CHARS).join("").trimEnd()}…`
      : chars.join("");
  return `Message From ${name}`;
}
