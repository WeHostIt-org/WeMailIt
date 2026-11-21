/**
 * Saving a downloaded attachment. The bytes come from the server as a download of type
 * `application/octet-stream`; they are handed to the browser as a `blob:` address with a
 * `download` name, so the browser saves the file and never opens or renders it here.
 */

/** Longest name offered to the browser (characters, the extension kept). */
const MAX_NAME_CHARS = 120;
/** Longest extension kept when a name is shortened (characters, without the dot). */
const MAX_EXTENSION_CHARS = 16;
const FALLBACK_NAME = "attachment";

/**
 * Format characters a name never contains: they change how it is displayed
 * (bidirectional controls can disguise an extension), hide in it (zero-width, tag,
 * filler, variation selector and combining grapheme joiner characters) or break it into
 * lines. The server's `safe_filename` uses the same set.
 */
function isInvisible(code: number): boolean {
  return (
    code === 0x00ad ||
    code === 0x034f ||
    code === 0x061c ||
    code === 0x115f ||
    code === 0x1160 ||
    code === 0x180e ||
    (code >= 0x200b && code <= 0x200f) ||
    (code >= 0x2028 && code <= 0x202e) ||
    (code >= 0x2060 && code <= 0x206f) ||
    code === 0x3164 ||
    (code >= 0xfe00 && code <= 0xfe0f) ||
    code === 0xfeff ||
    code === 0xffa0 ||
    (code >= 0xfff9 && code <= 0xfffb) ||
    (code >= 0xe0000 && code <= 0xe007f) ||
    (code >= 0xe0100 && code <= 0xe01ef)
  );
}

/** Control characters (Unicode `Cc`). */
function isControl(code: number): boolean {
  return code < 0x20 || (code >= 0x7f && code <= 0x9f);
}

/**
 * Whitespace left after control and invisible characters became `_`: the rest of
 * Unicode `White_Space`, which is what the server's `char::is_whitespace` matches.
 */
function isSpace(ch: string): boolean {
  const code = ch.codePointAt(0) ?? 0;
  return (
    code === 0x20 ||
    code === 0xa0 ||
    code === 0x1680 ||
    (code >= 0x2000 && code <= 0x200a) ||
    code === 0x202f ||
    code === 0x205f ||
    code === 0x3000
  );
}

/**
 * Windows device names, which name a device whatever the extension (the
 * superscript-digit ports and the console names included).
 */
const RESERVED_NAMES = new Set([
  "CON",
  "PRN",
  "AUX",
  "NUL",
  "CONIN$",
  "CONOUT$",
  ...["COM", "LPT"].flatMap((port) => [
    ...Array.from({ length: 9 }, (_, i) => `${port}${String(i + 1)}`),
    `${port}¹`,
    `${port}²`,
    `${port}³`,
  ]),
]);

function trimName(chars: string[]): string[] {
  let start = 0;
  let end = chars.length;
  const trimmable = (ch: string) => ch === "." || isSpace(ch);
  while (start < end && trimmable(chars[start] ?? "")) start += 1;
  while (end > start && trimmable(chars[end - 1] ?? "")) end -= 1;
  return chars.slice(start, end);
}

/** At most `MAX_NAME_CHARS` characters, keeping a short extension. */
function shorten(chars: string[]): string[] {
  if (chars.length <= MAX_NAME_CHARS) return chars;
  const dot = chars.lastIndexOf(".");
  const ext = dot >= 0 ? chars.slice(dot + 1) : [];
  if (ext.length === 0 || ext.length > MAX_EXTENSION_CHARS) {
    return chars.slice(0, MAX_NAME_CHARS);
  }
  const stem = chars.slice(0, MAX_NAME_CHARS - ext.length - 1);
  while (
    stem.length > 0 &&
    (stem[stem.length - 1] === "." || isSpace(stem[stem.length - 1] ?? ""))
  ) {
    stem.pop();
  }
  return [...stem, ".", ...ext];
}

/**
 * The sender's file name made safe to show and to suggest for saving, exactly as the
 * server makes it for `Content-Disposition` (both are tested with
 * `api/file-name-vectors.json`): control and invisible characters and
 * `/ \ : * ? " < > |` become `_`, each run of whitespace becomes one space, leading and
 * trailing dots and spaces go, a Windows device name (`CON`, `nul.txt`) gets a leading
 * `_`, and a very long name is shortened with its extension kept and trimmed again.
 * Nothing usable left: `attachment`.
 */
export function safeFileName(name: string | null | undefined): string {
  const cleaned: string[] = [];
  let inSpace = false;
  for (const raw of Array.from(name ?? "")) {
    const code = raw.codePointAt(0) ?? 0;
    const ch = isControl(code) || isInvisible(code) || '/\\:*?"<>|'.includes(raw) ? "_" : raw;
    if (isSpace(ch)) {
      if (!inSpace) cleaned.push(" ");
      inSpace = true;
    } else {
      cleaned.push(ch);
      inSpace = false;
    }
  }
  const trimmed = trimName(cleaned);
  const firstDot = trimmed.indexOf(".");
  const stem = trimName(firstDot >= 0 ? trimmed.slice(0, firstDot) : trimmed).join("");
  // ASCII-only case folding, as the server's `eq_ignore_ascii_case`.
  const upper = stem.replace(/[a-z]/g, (c) => c.toUpperCase());
  const named = RESERVED_NAMES.has(upper) ? ["_", ...trimmed] : trimmed;
  const safe = trimName(shorten(named));
  return safe.every((ch) => ch === "_") ? FALLBACK_NAME : safe.join("");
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
