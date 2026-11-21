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
