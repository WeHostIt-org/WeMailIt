/**
 * Pictures put in the text while writing (design/mockups/pictures-in-mail.html, decisions
 * 7 to 18): which files may go in the text, their limits, the large-photo question, the
 * device's two picture settings, and how a picture is made smaller on the device.
 *
 * Every picture is untrusted input. Its type is decided by its first bytes, never by its
 * name or the type the browser reports; its width and height are read from its header,
 * and a picture over the limits is refused before anything decodes it. The page shows a
 * picture only as a `data:` URL made from those bytes (the page's policy allows nothing
 * else). The engine removes location and camera details when the picture is saved or
 * sent; nothing here claims to do that, except Make It Smaller, which draws the picture
 * again and so keeps none of them.
 */

import { type ShownType, sniffPictureType } from "../mail/pictures.ts";

/** The engine's limits (`MAX_PICTURE_BYTES`, `MAX_PICTURES_IN_TEXT`, side and pixels). */
export const MAX_PICTURE_BYTES = 10 * 1024 * 1024;
export const MAX_PICTURES = 50;
export const MAX_PICTURE_SIDE = 16_384;
export const MAX_PICTURE_PIXELS = 100_000_000;

/** Over either of these a photo is large: the composer asks first (decision 11). */
export const LARGE_PHOTO_BYTES = 2 * 1024 * 1024;
export const LARGE_PHOTO_SIDE = 2560;
/** Make It Smaller: the longest side afterwards. */
export const SMALLER_SIDE = 2048;
/** Forward: the original's pictures under this start unticked (decision 17). */
export const SMALL_PICTURE_BYTES = 50 * 1024;

export type PictureSize = "small" | "medium" | "large" | "original";

/** The width each size asks for; never wider than the text (`max-width: 100%`). */
export const SIZE_WIDTH: Record<Exclude<PictureSize, "original">, number> = {
  small: 200,
  medium: 400,
  large: 640,
};

export const SIZES: { size: PictureSize; label: string }[] = [
  { size: "small", label: "Small" },
  { size: "medium", label: "Medium" },
  { size: "large", label: "Large" },
  { size: "original", label: "Original" },
];

/** A picture in the draft's text. Its place and description are in the text (`Block`). */
export interface DraftPicture {
  /** The Content-ID, without `<>`: `32 hex digits@wemailit` for a new picture. */
  id: string;
  name: string;
  type: ShownType;
  /** The bytes; null while the picture of a draft opened from Drafts loads. */
  blob: Blob | null;
  /** What the editor shows (`data:` only); null while it loads or when it could not. */
  url: string | null;
  size: number;
  width: number | null;
  height: number | null;
  /** The person chose to keep location and camera details (decision 12). */
  keepDetails: boolean;
  /** A picture of a draft opened from Drafts that could not be loaded to be shown. */
  failed?: boolean;
}

/** A new Content-ID: 128 random bits as hex, at WeMailIt's own domain. */
export function newContentId(): string {
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  return `${Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("")}@wemailit`;
}

/**
 * The description a picture starts with: its file name without the extension, when that
 * reads as words ("Beach at dusk"), never a camera's name ("IMG_2041", "DSC01234",
 * "Screenshot 2026-11-30 at 10.02.11").
 */
export function descriptionFromName(name: string): string {
  const base = name.replace(/\.[A-Za-z0-9]{1,5}$/, "").trim();
  const words = base.replace(/[_-]+/g, " ").replace(/\s+/g, " ").trim();
  if (words === "" || words.length > 120) return "";
  if (/^(img|dsc|dscn|dscf|pxl|mvimg|photo|image|screenshot|scan|pic)\b/i.test(words)) return "";
  // Mostly digits, or no word of three letters: not a description.
  const letters = words.replace(/[^\p{L}]/gu, "").length;
  if (letters < words.replace(/\s/g, "").length / 2) return "";
  if (!/\p{L}{3,}/u.test(words)) return "";
  return words.charAt(0).toUpperCase() + words.slice(1);
}

/** Width and height from the picture's header, without decoding it; null when unknown. */
export function headerSize(
  bytes: Uint8Array,
  type: ShownType,
): { width: number; height: number } | null {
  const at = (i: number) => bytes[i] ?? 0;
  const be16 = (i: number) => (at(i) << 8) | at(i + 1);
  const le16 = (i: number) => at(i) | (at(i + 1) << 8);
  const le24 = (i: number) => at(i) | (at(i + 1) << 8) | (at(i + 2) << 16);
  const be32 = (i: number) =>
    ((at(i) << 24) >>> 0) + (at(i + 1) << 16) + (at(i + 2) << 8) + at(i + 3);
  const ok = (width: number, height: number) =>
    width > 0 && height > 0 ? { width, height } : null;
  switch (type) {
    case "image/png":
      return bytes.length >= 24 ? ok(be32(16), be32(20)) : null;
    case "image/gif":
      return bytes.length >= 10 ? ok(le16(6), le16(8)) : null;
    case "image/webp": {
      if (bytes.length < 30) return null;
      const chunk = String.fromCharCode(at(12), at(13), at(14), at(15));
      if (chunk === "VP8X") return ok(le24(24) + 1, le24(27) + 1);
      if (chunk === "VP8L") {
        const b = (at(22) | (at(23) << 8) | (at(24) << 16) | (at(25) << 24)) >>> 0;
        return ok((at(21) | ((b & 0x3f) << 8)) + 1, ((b >>> 6) & 0x3fff) + 1);
      }
      if (chunk === "VP8 ") return ok(le16(26) & 0x3fff, le16(28) & 0x3fff);
      return null;
    }
    case "image/jpeg": {
      let i = 2;
      // Bounded: the walk only moves forward through the bytes.
      while (i + 9 < bytes.length) {
        if (at(i) !== 0xff) return null;
        const marker = at(i + 1);
        if (marker === 0xff) {
          i += 1;
          continue;
        }
        if (marker === 0xd8 || marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) {
          i += 2;
          continue;
        }
        if (marker === 0xd9 || marker === 0xda) return null;
        const length = be16(i + 2);
        if (length < 2) return null;
        const sof =
          marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc;
        if (sof) return ok(be16(i + 7), be16(i + 5));
        i += 2 + length;
      }
      return null;
    }
  }
}

/** What a file is when it is put in the text. */
export type PictureCheck =
  | { kind: "picture"; type: ShownType; width: number | null; height: number | null }
  /** Not PNG, JPEG, GIF or WebP: it is attached as a file instead (decision 14). */
  | { kind: "notPicture" }
  /** Over 10 MB, or too many pixels to handle safely. */
  | { kind: "tooLarge"; reason: string };

/** Reads the start of `file` to tell whether it can go in the text. */
export async function checkPictureFile(file: Blob): Promise<PictureCheck> {
  const head = new Uint8Array(await file.slice(0, 256 * 1024).arrayBuffer());
  const type = sniffPictureType(head);
  if (!type) return { kind: "notPicture" };
  const dims = headerSize(head, type);
  if (dims && (dims.width > MAX_PICTURE_SIDE || dims.height > MAX_PICTURE_SIDE))
    return {
      kind: "tooLarge",
      reason: `It is ${String(dims.width)} × ${String(dims.height)} pixels; a picture in the text can be up to ${String(MAX_PICTURE_SIDE)} pixels a side.`,
    };
  if (dims && dims.width * dims.height > MAX_PICTURE_PIXELS)
    return {
      kind: "tooLarge",
      reason: "It has more than 100 million pixels, more than a picture in the text can have.",
    };
  return { kind: "picture", type, width: dims?.width ?? null, height: dims?.height ?? null };
}

/** Over 2 MB or 2560 pixels a side: the large-photo question is asked (decision 11). */
export function isLargePhoto(p: { size: number; width: number | null; height: number | null }) {
  return (
    p.size > LARGE_PHOTO_BYTES ||
    (p.width ?? 0) > LARGE_PHOTO_SIDE ||
    (p.height ?? 0) > LARGE_PHOTO_SIDE
  );
}

/** GIF pictures may move: drawing them again would keep only the first frame. */
export function canMakeSmaller(type: ShownType): boolean {
  return type !== "image/gif";
}

/** A picture's bytes as the `data:` URL the editor shows (the type from the bytes). */
export async function dataUrlOf(blob: Blob, type: ShownType): Promise<string> {
  const bytes = new Uint8Array(await blob.arrayBuffer());
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000)
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return `data:${type};base64,${btoa(binary)}`;
}

/**
 * Make It Smaller: the picture drawn again with its longest side at most 2048 pixels, in
 * its own type (JPEG and WebP at quality 0.9, PNG lossless). Drawing it again keeps no
 * location or camera details. The browser decodes it off the page's own work where it
 * can (`createImageBitmap`); its size was checked from its header before. Resolves to
 * null when this browser cannot make it smaller (the picture is then kept as it is).
 */
export async function makeSmaller(
  blob: Blob,
  type: ShownType,
  width: number,
  height: number,
): Promise<{ blob: Blob; width: number; height: number } | null> {
  if (!canMakeSmaller(type) || typeof createImageBitmap !== "function") return null;
  const scale = Math.min(1, SMALLER_SIDE / Math.max(width, height));
  const w = Math.max(1, Math.round(width * scale));
  const h = Math.max(1, Math.round(height * scale));
  let bitmap: ImageBitmap;
  try {
    bitmap = await createImageBitmap(blob, {
      resizeWidth: w,
      resizeHeight: h,
      resizeQuality: "high",
    });
  } catch {
    return null;
  }
  try {
    const canvas = document.createElement("canvas");
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext("2d");
    if (!ctx) return null;
    ctx.drawImage(bitmap, 0, 0, w, h);
    const out = await new Promise<Blob | null>((resolve) => {
      canvas.toBlob(resolve, type, 0.9);
    });
    // A browser that cannot write this type writes PNG instead: keep it only when it is
    // what was asked for, so the picture's name and type still agree.
    if (!out || out.type !== type) return null;
    return { blob: out, width: w, height: h };
  } finally {
    bitmap.close();
  }
}

/** A name for a picture pasted without one ("Pasted Picture.png"). */
export function pastedName(type: ShownType): string {
  const ext = { "image/png": "png", "image/jpeg": "jpg", "image/gif": "gif", "image/webp": "webp" };
  return `Pasted Picture.${ext[type]}`;
}

// ------------------------------------------------------------- the device's settings

/** What happens to a large photo without asking (after Do Not Ask Again). */
export type LargePhotoChoice = "ask" | "smaller" | "original";

export interface PictureSettings {
  largePhotos: LargePhotoChoice;
  /** Remove location and camera details from pictures in the text (on by default). */
  removeDetails: boolean;
}

const SETTINGS_KEY = "wemailit.pictures";
let current: PictureSettings | null = null;
export const DEFAULT_PICTURE_SETTINGS: PictureSettings = {
  largePhotos: "ask",
  removeDetails: true,
};

/** This device's picture settings; the defaults when none are kept or storage is off. */
export function pictureSettings(): PictureSettings {
  try {
    const raw = localStorage.getItem(SETTINGS_KEY);
    if (!raw) return DEFAULT_PICTURE_SETTINGS;
    const v = JSON.parse(raw) as Partial<PictureSettings>;
    return {
      largePhotos:
        v.largePhotos === "smaller" || v.largePhotos === "original" ? v.largePhotos : "ask",
      removeDetails: v.removeDetails !== false,
    };
  } catch {
    return DEFAULT_PICTURE_SETTINGS;
  }
}

export function setPictureSettings(settings: PictureSettings): void {
  try {
    localStorage.setItem(SETTINGS_KEY, JSON.stringify(settings));
  } catch {
    // Kept for this page only: the choice still applies until the page is reloaded.
  }
  current = settings;
}

/** The settings as last read or set on this page. */
export function currentPictureSettings(): PictureSettings {
  current ??= pictureSettings();
  return current;
}
