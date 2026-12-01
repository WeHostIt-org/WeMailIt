/**
 * Pictures in mail, the reading half (design/mockups/pictures-in-mail.html): what the
 * strips above the message say, how a picture is described in the list and the viewer,
 * and the only way the page turns picture bytes into something it shows.
 *
 * - A picture is shown only as a `data:` URL made here from its bytes, with the type its
 *   bytes have (PNG, JPEG, GIF or WebP; never SVG, never the type a message or an answer
 *   declares). The page's policy allows `data:` images and nothing else from mail.
 * - Every text from the message (names, descriptions) is shown as React text, never as
 *   markup. File names are already made safe by the engine.
 */

import type { ImagesFetchedBy } from "./model.ts";
import type { PictureListWire, PictureWire } from "../api/types.ts";
import { fileSize } from "./format.ts";

export type Picture = PictureWire;
export type PictureList = PictureListWire;

/** More pictures than this and the list starts collapsed. */
export const COLLAPSE_AFTER = 6;

/** The four picture types the page shows, by their first bytes. */
export type ShownType = "image/png" | "image/jpeg" | "image/gif" | "image/webp";

/** The type of `bytes` by its signature, or null when it is not one the page shows. */
export function sniffPictureType(bytes: Uint8Array): ShownType | null {
  const at = (i: number) => bytes[i] ?? -1;
  const starts = (sig: readonly number[], from = 0) => sig.every((b, i) => at(from + i) === b);
  if (starts([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])) return "image/png";
  if (starts([0xff, 0xd8, 0xff])) return "image/jpeg";
  if (starts([0x47, 0x49, 0x46, 0x38]) && (at(4) === 0x37 || at(4) === 0x39) && at(5) === 0x61)
    return "image/gif";
  if (starts([0x52, 0x49, 0x46, 0x46]) && starts([0x57, 0x45, 0x42, 0x50], 8)) return "image/webp";
  return null;
}

/** Base64 of `bytes`, in chunks (no call stack limit for large pictures). */
function base64(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk)
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  return btoa(binary);
}

/**
 * The page decodes a sender's picture only within these limits (a small file can still be a
 * huge picture once decoded, which would make the tab slow or crash it). A tile's small
 * picture is the whole picture, so its limits are lower; over them the tile keeps its icon.
 * Over the viewer's, the viewer says so and offers Save Picture.
 */
export const TILE_MAX_PIXELS = 12_000_000;
export const TILE_MAX_BYTES = 5 * 1024 * 1024;
export const VIEW_MAX_PIXELS = 24_000_000;
export const VIEW_MAX_BYTES = 15 * 1024 * 1024;

/** The most pixels and bytes the engine shows of one picture (`too_big`, `too_large`). */
const MAX_SHOWN_MEGAPIXELS = 40;
const MAX_SHOWN_BYTES = 15 * 1024 * 1024;

/** Whether `p`'s dimensions are known and within `pixels`, and its size within `bytes`. */
function fitsPage(p: Picture, pixels: number, bytes: number): boolean {
  return p.width !== null && p.height !== null && p.width * p.height <= pixels && p.size <= bytes;
}

/**
 * A picture's bytes as a `data:` URL with the type its own bytes have. Throws when they are
 * not a picture the page shows, or larger than the viewer shows.
 */
export async function pictureDataUrl(file: Blob): Promise<string> {
  if (file.size > VIEW_MAX_BYTES)
    throw new Error("This picture is too large to show here. Save Picture saves it as it came.");
  const bytes = new Uint8Array(await file.arrayBuffer());
  const type = sniffPictureType(bytes);
  if (!type)
    throw new Error("This picture cannot be shown here. Save Picture saves it as it came.");
  return `data:${type};base64,${base64(bytes)}`;
}

/** Whether the viewer shows the picture itself (not a message about it). */
export function isViewable(p: Picture): boolean {
  return (
    (p.state === "shown" || p.state === "large") && fitsPage(p, VIEW_MAX_PIXELS, VIEW_MAX_BYTES)
  );
}

/** Whether a tile shows the picture itself as its small picture (else an icon). */
export function hasThumbnail(p: Picture): boolean {
  return isViewable(p) && fitsPage(p, TILE_MAX_PIXELS, TILE_MAX_BYTES);
}

/** Whether the picture is in the message as shown now. */
export function isShown(p: Picture, largeShown: boolean): boolean {
  return p.state === "shown" || (p.state === "large" && largeShown);
}

/** Whether the picture can never be shown (wrong type, unreadable, too big or too large). */
export function isFailed(p: Picture): boolean {
  return p.state !== "shown" && p.state !== "large";
}

function dims(p: Picture): string | null {
  return p.width !== null && p.height !== null ? `${String(p.width)} × ${String(p.height)}` : null;
}

/** "PNG · 18 KB · 600 × 135", "JPEG · 7.4 MB · Not Shown Yet", "SVG · 4 KB · Not Shown". */
export function pictureMeta(p: Picture, largeShown: boolean): string {
  const head = `${p.label} · ${fileSize(p.size)}`;
  if (p.state === "large" && !largeShown) return `${head} · Not Shown Yet`;
  if (isFailed(p)) return `${head} · Not Shown`;
  const d = dims(p);
  return d ? `${head} · ${d}` : head;
}

/** The accessible name of a tile: "Harbor Photo Club logo, PNG, 18 KB. Open larger." */
export function tileLabel(p: Picture): string {
  return `${p.description ?? p.filename}, ${p.label}, ${fileSize(p.size)}. Open larger.`;
}

/** "3 Pictures In This Message · 2 Not Shown Yet" (or "· 2 Could Not Be Shown"). */
export function listHeading(list: PictureList, largeShown: boolean): string {
  const n = list.pictures.length;
  const head = `${String(n)} ${n === 1 ? "Picture" : "Pictures"} In This Message`;
  const waiting = largeShown ? 0 : list.pictures.filter((p) => p.state === "large").length;
  if (waiting > 0) return `${head} · ${String(waiting)} Not Shown Yet`;
  const failed = list.pictures.filter(isFailed).length;
  if (failed > 0) return `${head} · ${String(failed)} Could Not Be Shown`;
  return head;
}

/** "Picture 2 Of 3 · JPEG · 1.8 MB · 2400 × 1440 · From Harbor Photo Club". */
export function viewerSubtitle(p: Picture, position: number, total: number, from: string) {
  const parts = [`Picture ${String(position)} Of ${String(total)}`, p.label, fileSize(p.size)];
  const d = dims(p);
  if (d) parts.push(d);
  if (from) parts.push(`From ${from}`);
  return parts.join(" · ");
}

/** The phone viewer's shorter line: "Picture 2 Of 3 · 1.8 MB". */
export function viewerSubtitleShort(p: Picture, position: number, total: number): string {
  return `Picture ${String(position)} Of ${String(total)} · ${fileSize(p.size)}`;
}

/** What the viewer says instead of a picture it does not show. */
export function viewerMessage(p: Picture): { title: string; text: string } | null {
  switch (p.state) {
    case "too_big": {
      // Too many pixels, or one side too long: only the first is said in megapixels.
      const mp = p.width !== null && p.height !== null ? (p.width * p.height) / 1e6 : null;
      return {
        title: "Too Large To Show Here",
        text:
          mp !== null && mp > MAX_SHOWN_MEGAPIXELS
            ? `This picture is ${String(Math.round(mp))} megapixels (${String(p.width)} × ${String(p.height)}). WeMailIt shows pictures up to ${String(MAX_SHOWN_MEGAPIXELS)} megapixels. Save Picture saves it exactly as it came.`
            : p.width !== null && p.height !== null
              ? `This picture is ${String(p.width)} × ${String(p.height)}, wider or taller than WeMailIt shows. Save Picture saves it exactly as it came.`
              : "This picture is larger than WeMailIt shows. Save Picture saves it exactly as it came.",
      };
    }
    case "too_large":
      // Larger than one picture may be, or past what one message may show in all.
      return {
        title: "Too Large To Show Here",
        text:
          p.size > MAX_SHOWN_BYTES
            ? `This picture is ${fileSize(p.size)}. WeMailIt shows pictures up to 15 MB. Save Picture saves it exactly as it came.`
            : `This picture is ${fileSize(p.size)}; with the other pictures in this message it is more than WeMailIt shows in one message. Save Picture saves it exactly as it came.`,
      };
    case "not_picture":
      return {
        title: "Not Shown",
        text: `WeMailIt does not show this type of picture (${p.label}). Save Picture saves the file as it came, without opening it.`,
      };
    case "unreadable":
      return {
        title: "Could Not Be Read",
        text: "This picture could not be read. Save Picture saves the file as it came, without opening it.",
      };
    case "shown":
    case "large": {
      if (isViewable(p)) return null;
      const known = p.width !== null && p.height !== null;
      const mp = known ? ((p.width ?? 0) * (p.height ?? 0)) / 1e6 : null;
      return {
        title: "Too Large To Show Here",
        text:
          mp !== null && mp * 1e6 > VIEW_MAX_PIXELS
            ? `This picture is ${String(Math.round(mp))} megapixels (${String(p.width)} × ${String(p.height)}). The viewer shows pictures up to ${String(VIEW_MAX_PIXELS / 1e6)} megapixels, so this page stays quick. Save Picture saves it exactly as it came.`
            : `This picture is ${fileSize(p.size)}, more than the viewer shows. Save Picture saves it exactly as it came.`,
      };
    }
  }
}

/** What a strip above the message shows (the `img-note` strip of Load Images). */
export interface PictureStripView {
  tone: "plain" | "loaded" | "problem" | "junk";
  icon: "image" | "imageOff";
  text: string;
  faint: string;
}

function and(items: string[]): string {
  if (items.length <= 1) return items.join("");
  return `${items.slice(0, -1).join(", ")} and ${items[items.length - 1] ?? ""}`;
}

function count(n: number, one: string, many: string): string {
  return `${String(n)} ${n === 1 ? one : many}`;
}

/** The large pictures not shown yet, or null when there are none. */
export function largeStrip(pictures: readonly Picture[]): PictureStripView | null {
  const large = pictures.filter((p) => p.state === "large");
  if (large.length === 0) return null;
  const sizes = large.length <= 3 ? ` (${and(large.map((p) => fileSize(p.size)))})` : "";
  return {
    tone: "plain",
    icon: "imageOff",
    text: `${count(large.length, "large picture", "large pictures")} sent inside this message ${large.length === 1 ? "is" : "are"} not shown yet${sizes}.`,
    faint:
      "They came with the message, so showing them tells nobody that you read it. They are held back only to keep messages quick to open.",
  };
}

/** The pictures that could not be shown, or null when every picture can be. */
export function failedStrip(pictures: readonly Picture[]): PictureStripView | null {
  const failed = pictures.filter(isFailed);
  if (failed.length === 0) return null;
  const types = failed.filter((p) => p.state === "not_picture");
  const unreadable = failed.filter((p) => p.state === "unreadable").length;
  const big = failed.filter((p) => p.state === "too_big" || p.state === "too_large").length;
  const why: string[] = [];
  if (types.length > 0) {
    const labels = [...new Set(types.map((p) => p.label))].join(", ");
    why.push(
      `${String(types.length)} ${types.length === 1 ? "is a type" : "are types"} WeMailIt does not show (${labels})`,
    );
  }
  if (unreadable > 0) why.push(`${String(unreadable)} could not be read`);
  if (big > 0) why.push(`${String(big)} ${big === 1 ? "is" : "are"} too large to show`);
  return {
    tone: "problem",
    icon: "imageOff",
    text: `${count(failed.length, "picture", "pictures")} sent inside this message could not be shown: ${why.join(", ")}.`,
    faint:
      "They are listed under Pictures In This Message; Save Picture saves the file as it came, without opening it.",
  };
}

/** How many of `pictures` the frame would show (not the ones that can never be shown). */
export function showable(pictures: readonly Picture[]): number {
  return pictures.filter((p) => !isFailed(p)).length;
}

/**
 * In Junk, with `inside` pictures sent inside the message held back; null when the list of
 * pictures could not be had (the frame still holds back whatever there is).
 */
export function junkStrip(inside: number | null): PictureStripView {
  return {
    tone: "junk",
    icon: "imageOff",
    text: "Images are never loaded in Junk.",
    faint:
      inside === null
        ? "Pictures sent inside the message are hidden too, because junk mail often uses them to look like a bank or a shop."
        : `The ${count(inside, "picture", "pictures")} sent inside the message ${inside === 1 ? "is" : "are"} hidden too, because junk mail often uses them to look like a bank or a shop.`,
  };
}

/** Remote images loaded by themselves for a sender the person trusted. */
export function trustedStrip(address: string, fetchedBy: ImagesFetchedBy): PictureStripView {
  return {
    tone: "loaded",
    icon: "image",
    text: `Remote images loaded, because you chose to always load them from ${address}.`,
    faint:
      fetchedBy === "server"
        ? "WeMailIt's server fetched them; the sender can see that you opened this message, and when."
        : "This computer fetched them; the sender can see that you opened this message, when, and your internet address.",
  };
}

/** The faint line under the remote images strip when pictures inside are shown. */
export function shownInsideNote(shown: number): string {
  return `The ${count(shown, "picture", "pictures")} sent inside the message ${shown === 1 ? "is" : "are"} shown: ${shown === 1 ? "it" : "they"} came with it and load nothing from the internet.`;
}
