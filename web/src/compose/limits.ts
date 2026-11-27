/**
 * The attachment rule, with the limits the server reports (`GET /mail/limits`):
 *
 * - each file at most `maxAttachmentBytes`;
 * - at most `maxAttachments` files;
 * - the message — subject, text and HTML in UTF-8 plus every file — at most
 *   `maxMessageBytes`. This is exactly what the engine checks before it connects, so the
 *   meter counts the text too.
 *
 * Encoding overhead never blocks a message the meter allows: the server accepts request
 * bodies up to `maxRequestBytes` (twice `maxMessageBytes` plus 1 MiB), and a draft within
 * the limits above always fits, because base64 adds a third and JSON at most doubles text
 * that has no control characters other than line breaks and tabs (`normaliseText` removes
 * the others). `requestFits` checks the real request body anyway before it is sent.
 */

import type { MailLimits } from "../api/types.ts";
import { fileSize } from "../mail/format.ts";

export interface AttachedFile {
  id: string;
  file: File;
}

/** An attachment of the original that a forward sends along (taken by the server). */
export interface ForwardedFile {
  /** The original's attachment id (its index). */
  id: string;
  name: string;
  size: number;
}

export interface AttachmentCheck {
  /** Bytes counted against `maxMessageBytes`. */
  totalBytes: number;
  attachmentBytes: number;
  /** Files over the per-file limit. */
  tooLarge: AttachedFile[];
  /** Forwarded files over the per-file limit. */
  forwardedTooLarge: ForwardedFile[];
  overTotal: boolean;
  overCount: boolean;
  /** What is wrong, in sentences; empty when everything fits. */
  problems: string[];
}

/** "25 MB", "4.1 MB", "412 KB": a size as the composer shows it. */
export function sizeLabel(bytes: number): string {
  return fileSize(bytes).replace(/\.0 MB$/, " MB");
}

export function utf8Bytes(text: string): number {
  return new TextEncoder().encode(text).length;
}

export function checkAttachments(
  files: AttachedFile[],
  textBytes: number,
  limits: MailLimits,
  forwarded: ForwardedFile[] = [],
): AttachmentCheck {
  const attachmentBytes =
    files.reduce((sum, f) => sum + f.file.size, 0) + forwarded.reduce((sum, f) => sum + f.size, 0);
  const totalBytes = attachmentBytes + textBytes;
  const tooLarge = files.filter((f) => f.file.size > limits.maxAttachmentBytes);
  const forwardedTooLarge = forwarded.filter((f) => f.size > limits.maxAttachmentBytes);
  const overTotal = totalBytes > limits.maxMessageBytes;
  const overCount = files.length + forwarded.length > limits.maxAttachments;
  const problems: string[] = [];
  const large = [
    ...tooLarge.map((f) => ({ name: f.file.name, size: f.file.size })),
    ...forwardedTooLarge,
  ];
  const first = large[0];
  if (first)
    problems.push(
      `${first.name} is ${sizeLabel(first.size)}. Each file can be up to ${sizeLabel(limits.maxAttachmentBytes)}.`,
    );
  if (large.length > 1)
    problems.push(
      `${String(large.length - 1)} more ${large.length === 2 ? "file is" : "files are"} too large as well.`,
    );
  if (overTotal)
    problems.push(
      `Together the files and the text are ${sizeLabel(totalBytes)}. A message can carry up to ${sizeLabel(limits.maxMessageBytes)}, so remove ${sizeLabel(totalBytes - limits.maxMessageBytes)} or more.`,
    );
  if (overCount) problems.push(`A message can carry up to ${String(limits.maxAttachments)} files.`);
  return {
    totalBytes,
    attachmentBytes,
    tooLarge,
    forwardedTooLarge,
    overTotal,
    overCount,
    problems,
  };
}

/** The send request body fits the server's request limit. */
export function requestFits(body: string, limits: MailLimits): boolean {
  return utf8Bytes(body) <= limits.maxRequestBytes;
}

/** A MIME type the server accepts (a bare `type/subtype` token pair), else a safe default. */
export function contentTypeOf(file: File): string {
  const type = file.type.split(";")[0]?.trim() ?? "";
  return /^[A-Za-z0-9!#$&^_.+-]{1,127}\/[A-Za-z0-9!#$&^_.+-]{1,127}$/.test(type)
    ? type.toLowerCase()
    : "application/octet-stream";
}

/** A file name the server accepts: no control characters, 1 to 255 characters. */
export function fileNameOf(file: File): string {
  // eslint-disable-next-line no-control-regex
  const name = Array.from(file.name.replace(/[\u0000-\u001f\u007f]/g, "").trim());
  if (name.length === 0) return "attachment";
  return name.length <= 255 ? name.join("") : name.slice(name.length - 255).join("");
}

/** The file's content as standard base64 with padding, read in chunks. */
export async function base64Of(file: Blob): Promise<string> {
  const bytes = new Uint8Array(await file.arrayBuffer());
  const chunk = 0x8000;
  let binary = "";
  for (let i = 0; i < bytes.length; i += chunk)
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  return btoa(binary);
}
