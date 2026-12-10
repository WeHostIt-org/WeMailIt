/** Small helpers of Settings → Signatures and Templates. */

import { ApiError } from "../api/types.ts";

/** A picture of a signature's or template's text: its Content-ID, type, name and bytes. */
export interface TextPicture {
  contentId: string;
  contentType: string;
  filename: string;
  base64: string;
  size: number;
}

export function pictureUrl(p: TextPicture): string {
  return `data:${p.contentType};base64,${p.base64}`;
}

/** Characters as the server counts them (Unicode code points). */
export function charCount(text: string): number {
  return Array.from(text).length;
}

export function messageOf(e: unknown): string {
  return e instanceof ApiError || e instanceof Error
    ? e.message
    : "Something went wrong. Try again.";
}

/** "Kept on the WeMailIt server" or "on this computer" (D24, D25). */
export function keptLine(keptOn: "server" | "computer", what: string): string {
  return keptOn === "server"
    ? `Your ${what} are kept on the WeMailIt server, for this web client.`
    : `Your ${what} are kept on this computer. They are not shared with a linked WeMailIt server.`;
}

/** The first lines of a text, for a row. */
export function firstLines(text: string, lines = 2): string {
  return text
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l !== "")
    .slice(0, lines)
    .join(" · ");
}

/** "8 January" for a removed item's last day. */
export function untilText(seconds: number | null): string {
  if (seconds === null) return "";
  return new Date(seconds * 1000).toLocaleDateString(undefined, { day: "numeric", month: "long" });
}
