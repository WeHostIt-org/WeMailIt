/**
 * Saving a downloaded attachment. The bytes come from the server as a download of type
 * `application/octet-stream`; they are handed to the browser as a `blob:` address with a
 * `download` name, so the browser saves the file and never opens or renders it here.
 */

/** Longest name offered to the browser (characters, the extension kept). */
const MAX_NAME_CHARS = 120;
const FALLBACK_NAME = "attachment";

/**
 * The sender's file name made safe to suggest for saving, like the server does for
 * `Content-Disposition`: control and invisible characters and `/ \ : * ? " < > |` become
 * `_`, leading and trailing dots and spaces go, and a very long name is shortened with
 * its extension kept. Nothing usable left: `attachment`.
 */
export function safeFileName(name: string): string {
  const cleaned = Array.from(name)
    .map((ch) => {
      const code = ch.codePointAt(0) ?? 0;
      const control = code < 0x20 || (code >= 0x7f && code < 0xa0);
      const invisible =
        (code >= 0x200b && code <= 0x200f) ||
        (code >= 0x202a && code <= 0x202e) ||
        (code >= 0x2066 && code <= 0x2069) ||
        code === 0xfeff;
      return control || invisible || '/\\:*?"<>|'.includes(ch) ? "_" : ch;
    })
    .join("")
    .replace(/^[\s.]+|[\s.]+$/g, "");
  if (cleaned.replace(/_/g, "") === "") return FALLBACK_NAME;
  const chars = Array.from(cleaned);
  if (chars.length <= MAX_NAME_CHARS) return cleaned;
  const dot = cleaned.lastIndexOf(".");
  const ext = dot > 0 ? Array.from(cleaned.slice(dot)) : [];
  const keep = ext.length > 1 && ext.length <= 16 ? ext : [];
  return [...chars.slice(0, MAX_NAME_CHARS - keep.length), ...keep].join("");
}

/** Hands `file` to the browser to save as `name` (made safe first). */
export function saveFile(file: Blob, name: string): void {
  const url = URL.createObjectURL(file);
  const a = document.createElement("a");
  a.href = url;
  a.download = safeFileName(name);
  a.rel = "noopener";
  document.body.append(a);
  a.click();
  a.remove();
  // Revoked after the browser has started the download.
  window.setTimeout(() => {
    URL.revokeObjectURL(url);
  }, 1000);
}
