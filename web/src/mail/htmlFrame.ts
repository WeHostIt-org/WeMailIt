/** Helpers of the HTML mail frame in the reading pane (`ReadingPane.tsx`). */

import type { ImagesFetchedBy, MessageHtml, PictureFailure, RemoteImages } from "./model.ts";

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

/** Load Images: where the strip of a message with remote images stands. */
export type ImagesState =
  /** Blocked, as every message opens. */
  | { kind: "blocked" }
  | { kind: "loading" }
  | { kind: "done"; result: RemoteImages }
  /** Refused before anything was fetched: the engine is busy (`text` says which). */
  | { kind: "busy"; text: string }
  /** Refused for another reason (`text` can be shown as it is). */
  | { kind: "failed"; text: string }
  /** In Junk: never loaded. */
  | { kind: "junk" };

/** What the strip shows (design/mockups/load-images.html, `noteHtml`). */
export interface ImagesStripView {
  tone: "plain" | "loaded" | "problem" | "junk";
  icon: "image" | "imageOff" | "loader";
  text: string;
  faint: string;
  action: "load" | "loading" | "retry" | null;
}

/** The most pictures WeMailIt fetches for one message (the engine's limit). */
export const MAX_REMOTE_PICTURES = 50;

const SENDER_CAN_SEE = "Loading them lets the sender see that you opened this message, and when.";

/** What the sender can see once images were fetched, by who fetched them. */
function senderSees(fetchedBy: ImagesFetchedBy): string {
  return fetchedBy === "server"
    ? "The sender can now see that you opened this message, and when. They see the WeMailIt server’s address, not yours."
    : "The sender can now see that you opened this message, when, and your internet address.";
}

/**
 * Why images failed, in a sentence or two: `failed` images, each reason once. "They"
 * when all failed for one reason, "Some" when there are several reasons.
 */
export function failureReasons(reasons: readonly PictureFailure[], failed: number): string {
  const one = reasons.length === 1;
  const who = one ? (failed === 1 ? "It" : "They") : "Some";
  const was = one && failed === 1 ? "was" : "were";
  const is = one && failed === 1 ? "is" : "are";
  const site = one ? "The site they come from" : "A site";
  return reasons
    .map((r) => {
      switch (r) {
        case "not_found":
          return `${who} ${was} not found.`;
        case "not_picture":
          return `${who} ${is} not a picture type WeMailIt shows.`;
        case "too_large":
          return `${who} ${was} too large.`;
        case "timed_out":
          return `${site} did not answer in time.`;
        case "unreachable":
          return `${site} could not be reached.`;
        case "limited":
          return `${who} ${was} held back by WeMailIt’s limits on fetching pictures. Try Again in a minute.`;
      }
    })
    .join(" ");
}

function embeddedNote(removed: number): string {
  return removed > 0
    ? ` ${plural(removed, "embedded image", "embedded images")} could not be shown.`
    : "";
}

/** The strip once Load Images answered (`r`). */
function doneStrip(
  r: RemoteImages,
  remote: number,
  embedded: string,
  fetchedBy: ImagesFetchedBy,
): ImagesStripView {
  const total = Math.max(r.total, remote);
  const sees = senderSees(fetchedBy);
  if (r.loaded === 0 && r.failed > 0)
    return {
      tone: "problem",
      icon: "imageOff",
      text:
        total === 1
          ? "The image could not be loaded."
          : `None of the ${String(total)} images could be loaded.`,
      faint: [
        failureReasons(r.reasons, r.failed),
        r.asked
          ? "The sender may still see that you opened this message, and when."
          : "Nothing was asked of the sender’s site.",
      ]
        .filter(Boolean)
        .join(" "),
      action: "retry",
    };
  if (r.leftOut > 0)
    return {
      tone: "problem",
      icon: "image",
      text: `Images loaded, but only the first ${String(MAX_REMOTE_PICTURES)} of ${String(total)}.`,
      faint: [
        `WeMailIt fetches at most ${String(MAX_REMOTE_PICTURES)} pictures for one message; the rest stay blocked.`,
        r.failed > 0 ? failureReasons(r.reasons, r.failed) : "",
        sees,
      ]
        .filter(Boolean)
        .join(" "),
      action: r.failed > 0 ? "retry" : null,
    };
  if (r.failed > 0)
    return {
      tone: "problem",
      icon: "image",
      text: `Images loaded, but ${String(r.failed)} of ${String(total)} could not be loaded.`,
      faint: `${failureReasons(r.reasons, r.failed)} ${sees}`,
      action: "retry",
    };
  return {
    tone: "loaded",
    icon: "image",
    text: `Images loaded.${embedded}`,
    faint: sees,
    action: null,
  };
}

/**
 * The strip of a message with `remote` remote images (and `removed` embedded images left
 * out), in `state`. `fetchedBy`: the WeMailIt server (the web) or this computer (the
 * desktop app), which the sender sees once images were loaded.
 */
export function imagesStrip(
  state: ImagesState,
  counts: { remote: number; removed: number },
  fetchedBy: ImagesFetchedBy,
): ImagesStripView {
  const n = counts.remote;
  const embedded = embeddedNote(counts.removed);
  switch (state.kind) {
    case "blocked":
      return {
        tone: "plain",
        icon: "imageOff",
        text: `${plural(n, "remote image", "remote images")} blocked to protect your privacy.${embedded}`,
        faint: SENDER_CAN_SEE,
        action: "load",
      };
    case "loading":
      return {
        tone: "plain",
        icon: "loader",
        text: `Loading ${plural(n, "image", "images")}…`,
        faint: "The message stays readable meanwhile.",
        action: "loading",
      };
    case "junk":
      return {
        tone: "junk",
        icon: "imageOff",
        text: `${plural(n, "remote image", "remote images")} blocked. Images are never loaded in Junk.`,
        faint:
          "Junk mail often uses them to check that your address is read. If this message is not junk, press Not Junk first.",
        action: null,
      };
    case "busy":
      return {
        tone: "problem",
        icon: "imageOff",
        text: state.text,
        faint: "Nothing was asked of the sender’s site. Try again in a moment.",
        action: "retry",
      };
    case "failed":
      return {
        tone: "problem",
        icon: "imageOff",
        text: "Images were not loaded.",
        faint: state.text,
        action: "retry",
      };
    case "done":
      return doneStrip(state.result, n, embedded, fetchedBy);
  }
}
