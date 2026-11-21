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
 */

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
  | { kind: "quote"; children: Block[] };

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

function walkBlocks(node: Node, b: Builder, marks: Marks, depth: number): void {
  for (const child of Array.from(node.childNodes)) {
    if (child.nodeType === 3) {
      b.text(normaliseText(child.nodeValue ?? ""), marks);
      continue;
    }
    if (child.nodeType !== 1) continue;
    const el = child as Element;
    const tag = el.localName;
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
      const items = Array.from(el.children)
        .map((li) => inlinesOf(li, marks, depth + 1))
        .filter((item) => item.length > 0);
      // Text directly inside the list (not in an item) becomes an item too.
      if (items.length === 0) {
        const loose = inlinesOf(el, marks, depth + 1);
        if (loose.length > 0) items.push(loose);
      }
      if (items.length > 0) b.add({ kind: tag === "ul" ? "bullets" : "numbers", items });
      continue;
    }
    if (tag === "blockquote") {
      const inner = new Builder();
      walkBlocks(el, inner, marks, depth + 1);
      inner.flush();
      if (inner.blocks.length > 0) b.add({ kind: "quote", children: inner.blocks });
      continue;
    }
    if (tag === "li") {
      const item = inlinesOf(el, marks, depth + 1);
      if (item.length > 0) b.add({ kind: "bullets", items: [item] });
      continue;
    }
    if (BLOCK.has(tag)) {
      b.flush();
      walkBlocks(el, b, marksInside(el, marks), depth + 1);
      b.flush();
      continue;
    }
    walkBlocks(el, b, marksInside(el, marks), depth + 1);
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
export function blocksFromDom(root: Node): Block[] {
  const b = new Builder();
  walkBlocks(root, b, {}, 0);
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
export function blocksFromHtml(html: string): Block[] {
  const doc = new DOMParser().parseFromString(html, "text/html");
  return blocksFromDom(doc.body);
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

function blocksHtml(blocks: Block[]): string {
  return blocks
    .map((b) => {
      switch (b.kind) {
        case "paragraph":
          return b.content.length === 0 ? "<div><br></div>" : `<div>${inlineHtml(b.content)}</div>`;
        case "bullets":
        case "numbers": {
          const tag = b.kind === "bullets" ? "ul" : "ol";
          return `<${tag}>${b.items.map((item) => `<li>${inlineHtml(item)}</li>`).join("")}</${tag}>`;
        }
        case "quote":
          return `<blockquote>${blocksHtml(b.children)}</blockquote>`;
      }
    })
    .join("");
}

/** The HTML that is sent: the allow-listed elements only, every value escaped. */
export function toHtml(blocks: Block[]): string {
  return blocksHtml(blocks);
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

/** DOM nodes for the model, built element by element (never from an HTML string). */
export function renderBlocks(doc: Document, blocks: Block[]): DocumentFragment {
  const fragment = doc.createDocumentFragment();
  const add = (parent: Node, list: Block[]) => {
    for (const b of list) {
      switch (b.kind) {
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
