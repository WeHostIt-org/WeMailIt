/**
 * The composer's formatted-text model and its allow-list sanitiser.
 *
 * Nothing the editor holds is trusted. Every path from the editor to the outside goes
 * through this module:
 *
 * - `blocksFromDom` walks a DOM tree (the editor itself, or pasted HTML parsed into an
 *   inert `DOMParser` document, where scripts never run and images never load) and keeps
 *   only the allow-list: paragraphs and line breaks, bold, italic, underline, bulleted and
 *   numbered lists, quotes and links whose address is `http:`, `https:` or `mailto:`.
 *   Everything else is reduced to its text; scripts, styles, images, frames, forms and
 *   similar elements are dropped with their content. Attributes are never copied.
 * - `toHtml` builds the HTML that is sent from that model, escaping every text and
 *   attribute value. `toText` builds the plain-text alternative that is always sent.
 * - `renderBlocks` turns the model into DOM nodes with `createElement` and text nodes
 *   (never `innerHTML`), for putting sanitised pastes and saved drafts into the editor.
 *
 * Pictures put in the text are the one kind of image the model holds: an `img` is kept
 * only when it names one of the draft's own pictures (`PictureOptions`), and the editor
 * shows it from a `data:` URL made from the draft's bytes. In pasted HTML a picture
 * carried inside it (`data:image/…`) becomes a new picture of the draft, read and checked
 * from those bytes (`adopt`); a picture on the internet is never fetched and is left out
 * (`dropped`). A picture is a line of its own, never inside a list item: one found in a
 * list item ends the list there and follows that item.
 */

import { type PictureSize, SIZE_WIDTH } from "./inlinePictures.ts";

/** Formatting of a run of text. */
export interface Marks {
  bold?: boolean;
  italic?: boolean;
  underline?: boolean;
  /** A checked `http:`, `https:` or `mailto:` address. */
  href?: string;
}

/** A run of text; `\n` is a line break. */
export interface Inline extends Marks {
  text: string;
}

export type Block =
  | { kind: "paragraph"; content: Inline[] }
  | { kind: "bullets" | "numbers"; items: Inline[][] }
  | { kind: "quote"; children: Block[] }
  | PictureBlock;

/**
 * A picture in the text, on a line of its own: `id` is its Content-ID (the picture's
 * bytes are the draft's, see `inlinePictures.ts`); `alt` its description, as text.
 */
export interface PictureBlock {
  kind: "picture";
  id: string;
  alt: string;
  size: PictureSize;
}

/**
 * Which pictures the DOM may name: the draft's own, by Content-ID. Without it every
 * picture is dropped (pastes, drops), as before.
 */
export interface PictureOptions {
  known: (id: string) => boolean;
  /**
   * Pasted content only: a picture inside it (`data:image/…`), read from its own bytes;
   * answers the new picture's Content-ID, or null when it cannot go in the text.
   */
  adopt?: (src: string, alt: string) => string | null;
  /** Pasted content only: a picture that was left out, and whether it is on the internet. */
  dropped?: (remote: boolean) => void;
}

/** Whether a picture's address is on the internet (it would be fetched to be shown). */
function isRemote(src: string): boolean {
  return /^(https?:)?\/\//i.test(src.trim());
}

/** The longest description kept (the engine has no limit; a description is a line). */
export const MAX_DESCRIPTION = 500;

/** A Content-ID the composer writes into its own HTML: printable, no `<>"`, short. */
export function safeContentId(id: string): boolean {
  return id.length > 0 && id.length <= 250 && /^[\x21-\x7e]+$/.test(id) && !/[<>"]/.test(id);
}

function pictureSizeOf(el: Element): PictureSize {
  for (const size of ["small", "medium", "large", "original"] as const)
    if (el.classList.contains(`pic--${size}`)) return size;
  const width = Number(el.getAttribute("width") ?? "");
  if (!Number.isFinite(width) || width <= 0) return "original";
  if (width <= SIZE_WIDTH.small) return "small";
  if (width <= SIZE_WIDTH.medium) return "medium";
  if (width <= SIZE_WIDTH.large) return "large";
  return "original";
}

/**
 * The picture an `img` names: the editor's own (`data-picture`), a saved `cid:`, or (in
 * pasted content, `adopt`) a picture carried inside it as a `data:` address. Every other
 * picture is left out and, when pasted, reported (`dropped`).
 */
function pictureOf(el: Element, opts: PictureOptions | undefined): PictureBlock | null {
  if (!opts) return null;
  const alt = normaliseText(el.getAttribute("alt") ?? "")
    .replace(/\s+/g, " ")
    .trim()
    .slice(0, MAX_DESCRIPTION);
  const src = (el.getAttribute("src") ?? "").trim();
  let id = el.getAttribute("data-picture");
  if (id !== null && !(safeContentId(id) && opts.known(id))) id = null;
  if (id === null && /^cid:/i.test(src)) {
    try {
      const cid = decodeURIComponent(src.slice(4));
      if (safeContentId(cid) && opts.known(cid)) id = cid;
    } catch {
      // Not a Content-ID: left out below.
    }
  }
  // Pasted from another draft or another program: its own bytes, never the network.
  if (id === null && opts.adopt && /^data:image\//i.test(src)) id = opts.adopt(src, alt);
  if (id === null) {
    opts.dropped?.(isRemote(src));
    return null;
  }
  return { kind: "picture", id, alt, size: pictureSizeOf(el) };
}

/** The pictures inside an element, as pictures (the others are reported and left out). */
function picturesInside(el: Element, opts: PictureOptions | undefined): PictureBlock[] {
  if (!opts) return [];
  return Array.from(el.querySelectorAll("img")).flatMap((img) => {
    const p = pictureOf(img, opts);
    return p ? [p] : [];
  });
}

const SAFE_PROTOCOLS = new Set(["http:", "https:", "mailto:"]);

/** Removes control characters other than line breaks and tabs; `\r\n` becomes `\n`. */
export function normaliseText(text: string): string {
  // eslint-disable-next-line no-control-regex
  return text.replace(/\r\n?/g, "\n").replace(/[\u0000-\u0008\u000b-\u001f\u007f]/g, "");
}

/**
 * The address when it is a link the composer may send: `http:`, `https:` or `mailto:`,
 * without spaces or control characters; null otherwise. A bare host such as
 * `example.org` is read as `https://example.org`.
 */
export function safeHref(raw: string): string | null {
  const value = raw.trim();
  // eslint-disable-next-line no-control-regex
  if (value === "" || /[\s\u0000-\u001f\u007f]/.test(value)) return null;
  const candidate = /^[a-z][a-z0-9+.-]*:/i.test(value) ? value : `https://${value}`;
  let url: URL;
  try {
    url = new URL(candidate);
  } catch {
    return null;
  }
  if (!SAFE_PROTOCOLS.has(url.protocol)) return null;
  if (url.protocol !== "mailto:" && url.hostname === "") return null;
  if (url.username !== "" || url.password !== "") return null;
  return url.href;
}

/** Elements dropped together with everything inside them. */
const DROP = new Set([
  "script",
  "style",
  "template",
  "head",
  "title",
  "meta",
  "link",
  "base",
  "iframe",
  "frame",
  "frameset",
  "object",
  "embed",
  "applet",
  "svg",
  "math",
  "noscript",
  "img",
  "picture",
  "video",
  "audio",
  "source",
  "track",
  "canvas",
  "map",
  "input",
  "textarea",
  "select",
  "button",
  "option",
  "datalist",
  "form",
  "dialog",
]);

/** Elements that start a new block. */
const BLOCK = new Set([
  "p",
  "div",
  "section",
  "article",
  "header",
  "footer",
  "main",
  "aside",
  "nav",
  "address",
  "h1",
  "h2",
  "h3",
  "h4",
  "h5",
  "h6",
  "pre",
  "table",
  "thead",
  "tbody",
  "tfoot",
  "tr",
  "figure",
  "figcaption",
  "details",
  "summary",
  "hr",
  "dl",
  "dt",
  "dd",
  "center",
  "fieldset",
]);

/** Deeper nesting than this is read as plain text (hostile pastes can nest deeply). */
const MAX_DEPTH = 64;

function sameMarks(a: Marks, b: Marks): boolean {
  return (
    Boolean(a.bold) === Boolean(b.bold) &&
    Boolean(a.italic) === Boolean(b.italic) &&
    Boolean(a.underline) === Boolean(b.underline) &&
    a.href === b.href
  );
}

function marksOf(inline: Inline): Marks {
  const marks: Marks = {};
  if (inline.bold) marks.bold = true;
  if (inline.italic) marks.italic = true;
  if (inline.underline) marks.underline = true;
  if (inline.href !== undefined) marks.href = inline.href;
  return marks;
}

function pushText(target: Inline[], text: string, marks: Marks): void {
  if (text === "") return;
  const last = target.at(-1);
  if (last && sameMarks(last, marks)) last.text += text;
  else target.push({ ...marks, text });
}

function boldValue(el: Element): boolean | null {
  const weight = el instanceof HTMLElement ? el.style.fontWeight : "";
  if (weight === "") return null;
  if (weight === "bold" || weight === "bolder") return true;
  const n = Number(weight);
  return Number.isFinite(n) ? n >= 600 : false;
}

/**
 * The marks inside `el`, from its tag. Attributes are never copied; they are read only
 * for a link's checked address and, on `span`, the bold and italic of pasted text from
 * editors that style spans (Google Docs).
 */
function marksInside(el: Element, marks: Marks): Marks {
  const tag = el.localName;
  const next: Marks = { ...marks };
  if (tag === "b" || tag === "strong") {
    // Some editors wrap everything in <b style="font-weight:normal">.
    if (boldValue(el) !== false) next.bold = true;
  } else if (tag === "i" || tag === "em") next.italic = true;
  else if (tag === "u" || tag === "ins") next.underline = true;
  else if (tag === "span" && el instanceof HTMLElement) {
    const bold = boldValue(el);
    if (bold !== null) next.bold = bold;
    if (el.style.fontStyle === "italic") next.italic = true;
  } else if (tag === "a") {
    const href = safeHref(el.getAttribute("href") ?? "");
    if (href) next.href = href;
    else delete next.href;
  }
  return next;
}

class Builder {
  readonly blocks: Block[] = [];
  private paragraph: Inline[] | null = null;

  text(text: string, marks: Marks): void {
    this.paragraph ??= [];
    pushText(this.paragraph, text, marks);
  }

  /** Ends the current paragraph (if it has anything, or `keepEmpty`). */
  flush(keepEmpty = false): void {
    if (this.paragraph && (this.paragraph.length > 0 || keepEmpty))
      this.blocks.push({ kind: "paragraph", content: this.paragraph });
    else if (this.paragraph === null && keepEmpty)
      this.blocks.push({ kind: "paragraph", content: [] });
    this.paragraph = null;
  }

  add(block: Block): void {
    this.flush();
    this.blocks.push(block);
  }

  get open(): boolean {
    return this.paragraph !== null;
  }
}

function inlinesOf(node: Node, marks: Marks, depth: number): Inline[] {
  const out: Inline[] = [];
  const walk = (n: Node, m: Marks, d: number) => {
    if (n.nodeType === 3) {
      pushText(out, normaliseText(n.nodeValue ?? ""), m);
      return;
    }
    if (n.nodeType !== 1) return;
    const el = n as Element;
    const tag = el.localName;
    if (DROP.has(tag)) return;
    if (tag === "br") {
      pushText(out, "\n", m);
      return;
    }
    if (d > MAX_DEPTH) {
      pushText(out, normaliseText(el.textContent), m);
      return;
    }
    const inner = marksInside(el, m);
    const startsLine =
      (BLOCK.has(tag) || tag === "li" || tag === "ul" || tag === "ol") && out.length > 0;
    if (startsLine && !out.at(-1)?.text.endsWith("\n")) pushText(out, "\n", m);
    for (const child of Array.from(el.childNodes)) walk(child, inner, d + 1);
  };
  for (const child of Array.from(node.childNodes)) walk(child, marks, depth + 1);
  // Trailing line breaks inside a list item add nothing.
  const last = out.at(-1);
  if (last) {
    last.text = last.text.replace(/\n+$/, "");
    if (last.text === "") out.pop();
  }
  return out;
}

function walkBlocks(
  node: Node,
  b: Builder,
  marks: Marks,
  depth: number,
  opts?: PictureOptions,
): void {
  for (const child of Array.from(node.childNodes)) {
    if (child.nodeType === 3) {
      b.text(normaliseText(child.nodeValue ?? ""), marks);
      continue;
    }
    if (child.nodeType !== 1) continue;
    const el = child as Element;
    const tag = el.localName;
    // A picture still being prepared holds nothing yet (its picture replaces it).
    if (el.hasAttribute("data-preparing")) continue;
    if (tag === "img" || tag === "picture") {
      const img = tag === "img" ? el : el.querySelector("img");
      const picture = img ? pictureOf(img, opts) : null;
      if (picture) b.add(picture);
      continue;
    }
    if (tag === "svg" && opts?.dropped)
      for (const image of Array.from(el.querySelectorAll("image")))
        opts.dropped(
          isRemote(image.getAttribute("href") ?? image.getAttribute("xlink:href") ?? ""),
        );
    if (DROP.has(tag)) continue;
    if (depth > MAX_DEPTH) {
      b.text(normaliseText(el.textContent), marks);
      continue;
    }
    if (tag === "br") {
      // A line break ends the line; a break on an empty line is an empty paragraph.
      b.flush(true);
      continue;
    }
    if (tag === "ul" || tag === "ol") {
      const kind = tag === "ul" ? "bullets" : "numbers";
      // A list item holds text only: a picture in one ends the list there and stands on
      // its own line after that item, and the list goes on after it (nothing is lost, and
      // the editor shows it the same way, see `liftPictures`).
      let items: Inline[][] = [];
      let any = false;
      const endList = () => {
        if (items.length > 0) b.add({ kind, items });
        items = [];
      };
      for (const li of Array.from(el.children)) {
        const item = inlinesOf(li, marks, depth + 1);
        if (item.length > 0) {
          items.push(item);
          any = true;
        }
        const pictures = picturesInside(li, opts);
        if (pictures.length > 0) {
          any = true;
          endList();
          for (const p of pictures) b.add(p);
        }
      }
      // Text directly inside the list (not in an item) becomes an item too.
      if (!any) {
        const loose = inlinesOf(el, marks, depth + 1);
        if (loose.length > 0) items.push(loose);
      }
      endList();
      continue;
    }
    if (tag === "blockquote") {
      const inner = new Builder();
      walkBlocks(el, inner, marks, depth + 1, opts);
      inner.flush();
      if (inner.blocks.length > 0) b.add({ kind: "quote", children: inner.blocks });
      continue;
    }
    if (tag === "li") {
      const item = inlinesOf(el, marks, depth + 1);
      if (item.length > 0) b.add({ kind: "bullets", items: [item] });
      for (const p of picturesInside(el, opts)) b.add(p);
      continue;
    }
    if (BLOCK.has(tag)) {
      b.flush();
      walkBlocks(el, b, marksInside(el, marks), depth + 1, opts);
      b.flush();
      continue;
    }
    walkBlocks(el, b, marksInside(el, marks), depth + 1, opts);
  }
}

/** Merges neighbouring lists of the same kind (an editor makes one list per item). */
function mergeLists(blocks: Block[]): Block[] {
  const out: Block[] = [];
  for (const block of blocks) {
    const last = out.at(-1);
    if (block.kind === "quote") out.push({ kind: "quote", children: mergeLists(block.children) });
    else if (
      last &&
      (block.kind === "bullets" || block.kind === "numbers") &&
      last.kind === block.kind
    )
      last.items.push(...block.items);
    else out.push(block);
  }
  return out;
}

/** The allow-listed content of a DOM tree (see the module comment). */
export function blocksFromDom(root: Node, opts?: PictureOptions): Block[] {
  const b = new Builder();
  walkBlocks(root, b, {}, 0, opts);
  b.flush();
  // Leading and trailing empty paragraphs say nothing.
  const blocks = mergeLists(b.blocks);
  while (blocks.length > 0 && isEmptyBlock(blocks[0])) blocks.shift();
  while (blocks.length > 0 && isEmptyBlock(blocks.at(-1))) blocks.pop();
  return blocks;
}

function isEmptyBlock(block: Block | undefined): boolean {
  return block?.kind === "paragraph" && block.content.every((i) => i.text.trim() === "");
}

/** Pasted or dropped HTML, sanitised. The HTML is parsed into an inert document. */
export function blocksFromHtml(html: string, opts?: PictureOptions): Block[] {
  const doc = new DOMParser().parseFromString(html, "text/html");
  return blocksFromDom(doc.body, opts);
}

/** The pictures the text holds, in order (one picture can be in the text twice). */
export function picturesOf(blocks: Block[]): PictureBlock[] {
  return blocks.flatMap((b): PictureBlock[] =>
    b.kind === "picture" ? [b] : b.kind === "quote" ? picturesOf(b.children) : [],
  );
}

/** The text with every picture taken out (switching to Plain Text, decision 16). */
export function withoutPictures(blocks: Block[]): Block[] {
  return blocks.flatMap((b): Block[] => {
    if (b.kind === "picture")
      return [{ kind: "paragraph", content: [{ text: pictureText(b.alt) }] }];
    if (b.kind === "quote") return [{ kind: "quote", children: withoutPictures(b.children) }];
    return [b];
  });
}

/** How a picture reads in plain text: "[Picture: Beach at dusk]". */
export function pictureText(alt: string): string {
  return alt.trim() === "" ? "[Picture]" : `[Picture: ${alt.trim()}]`;
}

/** Plain text as paragraphs, one per line. */
export function blocksFromText(text: string): Block[] {
  const lines = normaliseText(text).split("\n");
  return lines.map((line) => ({
    kind: "paragraph",
    content: line === "" ? [] : [{ text: line }],
  }));
}

/** The same content without any formatting (for switching to Plain Text). */
export function withoutFormatting(blocks: Block[]): Block[] {
  return blocksFromText(toText(blocks));
}

export function isEmpty(blocks: Block[]): boolean {
  return toText(blocks).trim() === "";
}

export function hasFormatting(blocks: Block[]): boolean {
  const inlineFormatted = (inlines: Inline[]) =>
    inlines.some((i) => i.bold || i.italic || i.underline || i.href !== undefined);
  return blocks.some((b) => {
    switch (b.kind) {
      case "paragraph":
        return inlineFormatted(b.content);
      case "bullets":
      case "numbers":
        return true;
      case "quote":
      case "picture":
        return true;
    }
  });
}

// ---------------------------------------------------------------- output

const ESCAPES: Record<string, string> = {
  "&": "&amp;",
  "<": "&lt;",
  ">": "&gt;",
  '"': "&quot;",
  "'": "&#39;",
};

/** Text for HTML text and attribute values. */
export function escapeHtml(text: string): string {
  return text.replace(/[&<>"']/g, (ch) => ESCAPES[ch] ?? ch);
}

function inlineHtml(inlines: Inline[]): string {
  return inlines
    .map((i) => {
      let html = escapeHtml(i.text).replace(/\n/g, "<br>");
      if (i.underline) html = `<u>${html}</u>`;
      if (i.italic) html = `<i>${html}</i>`;
      if (i.bold) html = `<b>${html}</b>`;
      // Only addresses that passed `safeHref` reach the model; check again anyway.
      const href = i.href === undefined ? null : safeHref(i.href);
      if (href) html = `<a href="${escapeHtml(href)}">${html}</a>`;
      return html;
    })
    .join("");
}

/** A picture's natural width, when known (a size never makes a picture larger). */
export type WidthOf = (id: string) => number | null;

/** The width attribute a picture is sent with; null for Original. */
export function pictureWidth(b: PictureBlock, widthOf?: WidthOf): number | null {
  if (b.size === "original") return null;
  const natural = widthOf?.(b.id) ?? null;
  const wanted = SIZE_WIDTH[b.size];
  return natural !== null && natural < wanted ? natural : wanted;
}

function blocksHtml(blocks: Block[], widthOf?: WidthOf): string {
  return blocks
    .map((b) => {
      switch (b.kind) {
        case "picture": {
          if (!safeContentId(b.id)) return "";
          const width = pictureWidth(b, widthOf);
          // Never wider than the text, whatever size was chosen. The class keeps the size
          // chosen when the draft is opened again (a small picture's width says nothing).
          return `<div><img src="cid:${escapeHtml(b.id)}" alt="${escapeHtml(b.alt)}"${
            width === null ? "" : ` width="${String(width)}"`
          } class="pic--${b.size}" style="max-width:100%;height:auto"></div>`;
        }
        case "paragraph":
          return b.content.length === 0 ? "<div><br></div>" : `<div>${inlineHtml(b.content)}</div>`;
        case "bullets":
        case "numbers": {
          const tag = b.kind === "bullets" ? "ul" : "ol";
          return `<${tag}>${b.items.map((item) => `<li>${inlineHtml(item)}</li>`).join("")}</${tag}>`;
        }
        case "quote":
          return `<blockquote>${blocksHtml(b.children, widthOf)}</blockquote>`;
      }
    })
    .join("");
}

/**
 * The HTML that is sent: the allow-listed elements only, every value escaped. A picture
 * is an `img` with its `cid:` address (sent with it, `multipart/related`).
 */
export function toHtml(blocks: Block[], widthOf?: WidthOf): string {
  return blocksHtml(blocks, widthOf);
}

function inlineText(inlines: Inline[]): string {
  return inlines
    .map((i) => {
      const href = i.href;
      if (href === undefined) return i.text;
      const shown = href.startsWith("mailto:") ? href.slice("mailto:".length) : href;
      return i.text === href || i.text === shown || i.text.trim() === ""
        ? shown
        : `${i.text} <${shown}>`;
    })
    .join("");
}

function blocksText(blocks: Block[]): string[] {
  return blocks.flatMap((b): string[] => {
    switch (b.kind) {
      case "paragraph":
        return inlineText(b.content).split("\n");
      case "bullets":
        return b.items.flatMap((item) =>
          inlineText(item)
            .split("\n")
            .map((line, j) => (j === 0 ? `- ${line}` : `  ${line}`)),
        );
      case "numbers":
        return b.items.flatMap((item, n) =>
          inlineText(item)
            .split("\n")
            .map((line, j) => (j === 0 ? `${String(n + 1)}. ${line}` : `   ${line}`)),
        );
      case "quote":
        return blocksText(b.children).map((line) => (line === "" ? ">" : `> ${line}`));
      case "picture":
        return [pictureText(b.alt)];
    }
  });
}

/** The plain-text alternative (also the whole message in Plain Text mode). */
export function toText(blocks: Block[]): string {
  return blocksText(blocks).join("\n");
}

// ---------------------------------------------------------------- editor DOM

function appendInlines(doc: Document, parent: Node, inlines: Inline[]): void {
  for (const inline of inlines) {
    let target: Node = parent;
    const href = inline.href === undefined ? null : safeHref(inline.href);
    const wrap = (tag: string) => {
      const el = doc.createElement(tag);
      target.appendChild(el);
      target = el;
      return el;
    };
    if (href) wrap("a").setAttribute("href", href);
    if (inline.bold) wrap("b");
    if (inline.italic) wrap("i");
    if (inline.underline) wrap("u");
    inline.text.split("\n").forEach((part, i) => {
      if (i > 0) target.appendChild(doc.createElement("br"));
      if (part !== "") target.appendChild(doc.createTextNode(part));
    });
  }
}

/** The `data:` URL the editor shows a picture from; null while it is not there. */
export type PictureSrc = (id: string) => string | null;

/**
 * A picture as the editor holds it: a line of its own that cannot be typed into, with the
 * picture named by `data-picture`, its size as a class and its description as `alt`.
 * Only a `data:image/` URL is ever set as its address.
 */
export function renderPicture(doc: Document, b: PictureBlock, src?: PictureSrc): HTMLElement {
  const wrap = doc.createElement("div");
  wrap.className = "pic-line";
  wrap.setAttribute("contenteditable", "false");
  const img = doc.createElement("img");
  img.setAttribute("data-picture", b.id);
  img.className = `pic pic--${b.size}`;
  img.setAttribute("alt", b.alt);
  img.setAttribute("draggable", "false");
  img.setAttribute("tabindex", "-1");
  const url = src?.(b.id) ?? null;
  if (url?.startsWith("data:image/")) img.setAttribute("src", url);
  else img.classList.add("pic--loading");
  wrap.appendChild(img);
  return wrap;
}

/** DOM nodes for the model, built element by element (never from an HTML string). */
export function renderBlocks(doc: Document, blocks: Block[], src?: PictureSrc): DocumentFragment {
  const fragment = doc.createDocumentFragment();
  const add = (parent: Node, list: Block[]) => {
    for (const b of list) {
      switch (b.kind) {
        case "picture":
          parent.appendChild(renderPicture(doc, b, src));
          break;
        case "paragraph": {
          const div = doc.createElement("div");
          if (b.content.length === 0) div.appendChild(doc.createElement("br"));
          else appendInlines(doc, div, b.content);
          parent.appendChild(div);
          break;
        }
        case "bullets":
        case "numbers": {
          const list = doc.createElement(b.kind === "bullets" ? "ul" : "ol");
          for (const item of b.items) {
            const li = doc.createElement("li");
            appendInlines(doc, li, item);
            list.appendChild(li);
          }
          parent.appendChild(list);
          break;
        }
        case "quote": {
          const quote = doc.createElement("blockquote");
          add(quote, b.children);
          parent.appendChild(quote);
          break;
        }
      }
    }
  };
  add(fragment, blocks);
  return fragment;
}

/** Inline content only (for pasting into the middle of a line). */
export function renderInline(doc: Document, blocks: Block[]): DocumentFragment | null {
  if (blocks.length !== 1 || blocks[0]?.kind !== "paragraph") return null;
  const fragment = doc.createDocumentFragment();
  appendInlines(
    doc,
    fragment,
    blocks[0].content.map((i) => ({ ...marksOf(i), text: i.text })),
  );
  return fragment;
}
