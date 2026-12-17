/**
 * The message body: a small `contenteditable` editor with an allow-list, no library.
 *
 * Why this approach: the formatting the composer offers is small (bold, italic,
 * underline, two kinds of lists, links, quotes), and a rich-text library would be a large
 * new dependency whose output still could not be trusted. The browser's own editing does
 * the typing and the formatting commands; nothing it produces is ever sent or stored as
 * it is. After every change the editor's DOM is read through the allow-list in
 * `editorModel.ts` into a small model, the draft keeps only that model, and the HTML
 * that is sent is generated from it. Content from outside only enters as text or as the
 * model: pastes and drops are parsed in an inert document, sanitised and inserted as
 * DOM nodes built element by element (`renderBlocks`), so pasted scripts, images, styles
 * or event attributes never reach the page. No `innerHTML` or `dangerouslySetInnerHTML`
 * is used anywhere in the composer.
 */

import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
  type ClipboardEvent,
  type DragEvent,
  type KeyboardEvent,
  type ReactNode,
} from "react";

import { Icon, type IconName } from "../ui/Icon.tsx";
import { type Command, commandState, exec, runCommand } from "./editingEngine.ts";
import {
  type Block,
  blocksFromDom,
  blocksFromHtml,
  blocksFromText,
  type PictureBlock,
  type PictureSrc,
  renderBlocks,
  renderInline,
} from "./editorModel.ts";
import type { PictureSize } from "./inlinePictures.ts";

export interface EditorHandle {
  focus: () => void;
  /** Inserts a link at the remembered selection (the address must be checked). */
  insertLink: (text: string, href: string) => void;
  /** The selected text when the link dialog opened. */
  selectedText: () => string;
  /** Replaces the content (switching to Plain Text). */
  replace: (blocks: Block[]) => void;
  /** Inserts blocks where the cursor was (a template's Insert At Cursor). */
  insertBlocks: (blocks: Block[]) => void;
  /**
   * Remembers where files were dropped (a point on the screen) as the place for the
   * pictures among them (`dropped` below). Called while the drop happens.
   */
  markDrop: (at: Point) => void;
  /**
   * Puts pictures in the text, each on its own line: in place of the "Preparing" box
   * `place` names, else where they were dropped (`dropped`, see `markDrop`), else after
   * the line being written.
   */
  insertPictures: (blocks: PictureBlock[], where?: PictureWhere) => void;
  /** A "Preparing The Picture…" box where pictures will go (see `insertPictures`). */
  insertPreparing: (place: string, dropped?: boolean) => void;
  /** Takes a "Preparing" box away (the picture did not go in the text). */
  removePreparing: (place: string) => void;
  /** Gives pictures new Content-IDs where they are (Make All Pictures Smaller). */
  swapPictures: (ids: Map<string, string>) => void;
  /** Changes a picture's size or description (every place it is in the text). */
  updatePicture: (id: string, change: { size?: PictureSize; alt?: string }) => void;
  /**
   * Takes a picture out of the text; when `undoable`, Ctrl+Z (or `undoRemove`) puts it
   * back until something else is typed.
   */
  removePicture: (id: string, undoable?: boolean) => void;
  /** Puts the picture taken out last back where it was; false when there is none. */
  undoRemove: () => boolean;
  /** Shows the pictures loaded since (a draft opened from Drafts). */
  refreshPictures: () => void;
  /** Chooses a picture (its bar is shown), or none. */
  choosePicture: (id: string | null) => void;
}

/** A point on the screen (where something was dropped). */
export interface Point {
  x: number;
  y: number;
}

/** Where `insertPictures` puts pictures. */
export interface PictureWhere {
  /** The "Preparing" box they replace. */
  place?: string;
  /** Put before that box, which stays (more pictures are still being prepared). */
  keep?: boolean;
  /** Where files were last dropped (`markDrop`). */
  dropped?: boolean;
}

/** The "Preparing" box named `place` (compared as text, never built into a selector). */
function preparingNamed(root: HTMLElement, place: string): Element | null {
  return (
    Array.from(root.querySelectorAll("[data-preparing]")).find(
      (b) => b.getAttribute("data-preparing") === place,
    ) ?? null
  );
}

/** The draft's pictures as the editor reads and shows them (stable; reads the latest). */
export interface EditorPictures {
  known: (id: string) => boolean;
  src: PictureSrc;
  /** A picture inside pasted content, read from its bytes (see `PictureOptions.adopt`). */
  adopt?: (src: string, alt: string) => string | null;
}

/** The caret at a point on the screen, when the browser can say. */
function caretAt(point: Point): Range | null {
  const doc = document as Document & {
    caretRangeFromPoint?: (x: number, y: number) => Range | null;
    caretPositionFromPoint?: (x: number, y: number) => { offsetNode: Node; offset: number } | null;
  };
  if (typeof doc.caretPositionFromPoint === "function") {
    const pos = doc.caretPositionFromPoint(point.x, point.y);
    if (!pos) return null;
    const range = document.createRange();
    range.setStart(pos.offsetNode, pos.offset);
    range.collapse(true);
    return range;
  }
  // Older Safari (before 18.2) has only the WebKit way.
  // eslint-disable-next-line @typescript-eslint/no-deprecated
  if (typeof doc.caretRangeFromPoint === "function")
    // eslint-disable-next-line @typescript-eslint/no-deprecated
    return doc.caretRangeFromPoint(point.x, point.y);
  return null;
}

/** Whether `node` is a quote (a line inside a quote is a line of its own). */
function isQuote(node: Node | null): boolean {
  return node instanceof HTMLElement && node.localName === "blockquote";
}

/**
 * The line a node is in: the child of the editor, or of a quote, holding it. A picture
 * put on that line's level stays inside the quote (the model keeps pictures in quotes).
 */
function lineOf(root: HTMLElement, node: Node | null): Node | null {
  let line = node;
  while (line && line.parentNode !== root && !isQuote(line.parentNode)) line = line.parentNode;
  return line && root.contains(line) && line !== root ? line : null;
}

/**
 * A picture is a line of its own, never inside a list item (the model cannot hold one
 * there). When the browser puts one in a list item (a list made over lines with a picture,
 * a picture dropped into one), the list is ended there, the picture follows that item and
 * the rest of the list goes on after it: what is shown is what the model holds and what
 * is sent. Answers whether anything moved.
 */
function liftPictures(root: HTMLElement): boolean {
  let moved = false;
  // Each pass lifts a picture out of one list; nested lists take a pass each.
  for (let pass = 0; pass < 64; pass++) {
    const line = Array.from(root.querySelectorAll(".pic-line")).find(
      (l) => l.parentElement?.closest("li") && root.contains(l.parentElement.closest("li")),
    );
    const li = line?.parentElement?.closest("li");
    const list = li?.parentElement;
    if (!line || !li || !list || (list.localName !== "ul" && list.localName !== "ol")) break;
    let top: Node = line;
    while (top.parentNode && top.parentNode !== li) top = top.parentNode;
    const rest = document.createElement(list.localName);
    const tail = document.createElement("li");
    while (top.nextSibling) tail.appendChild(top.nextSibling);
    if (tail.textContent.trim() !== "" || tail.querySelector("img")) rest.appendChild(tail);
    while (li.nextSibling) rest.appendChild(li.nextSibling);
    list.after(line);
    if (rest.childNodes.length > 0) line.after(rest);
    if (li.textContent.trim() === "" && !li.querySelector("img")) li.remove();
    if (list.children.length === 0) list.remove();
    moved = true;
  }
  return moved;
}

/** The "Preparing The Picture…" box (never read into the model, see `data-preparing`). */
function preparingBox(place: string): HTMLElement {
  const box = document.createElement("div");
  box.className = "pic-line pic-preparing";
  box.setAttribute("contenteditable", "false");
  box.setAttribute("data-preparing", place);
  box.setAttribute("aria-busy", "true");
  const status = document.createElement("div");
  status.className = "pic-preparing__status";
  status.setAttribute("role", "status");
  status.textContent = "Preparing The Picture…";
  box.appendChild(status);
  return box;
}

/** Whether a collapsed range is at the very start (or end) of `line`. */
function atEdge(line: Node, range: Range, end: boolean): boolean {
  const r = document.createRange();
  r.selectNodeContents(line);
  if (end) r.setStart(range.endContainer, range.endOffset);
  else r.setEnd(range.startContainer, range.startOffset);
  return r.toString() === "";
}

/** The picture line next to `line` (before or after it), if it is one. */
function pictureNext(line: Node, after: boolean): string | null {
  const next = after ? line.nextSibling : line.previousSibling;
  if (!(next instanceof HTMLElement) || !next.classList.contains("pic-line")) return null;
  return next.querySelector("img[data-picture]")?.getAttribute("data-picture") ?? null;
}

interface EditorProps {
  id: string;
  labelId: string;
  initial: Block[];
  format: "rich" | "plain";
  disabled: boolean;
  onChange: (blocks: Block[]) => void;
  /** Ctrl+K in the body, or the Insert Link button. */
  onLinkRequest: () => void;
  /** Files dropped onto the body. */
  onFiles: (files: File[]) => void;
  pictures: EditorPictures;
  /** Pictures pasted as files (a screenshot): put in the text (decision 7). */
  onPictureFiles: (files: File[]) => void;
  /**
   * Pasted content held pictures that were left out (decision 15): `remote` ones on the
   * internet (never fetched), `other` ones that could not be read or are not allowed.
   */
  onLeftOut: (remote: number, other: number) => void;
  /** A picture in the text was chosen (null: none is); its bar is shown. */
  onPictureSelect: (id: string | null) => void;
  /** A picture was taken out from the keyboard (Delete or Backspace): Undo is offered. */
  onPictureRemoved: () => void;
}

/** The editor's pictures named `id` (compared as text, never built into a selector). */
function picturesNamed(root: HTMLElement, id: string): HTMLImageElement[] {
  return Array.from(root.querySelectorAll("img[data-picture]")).filter(
    (img): img is HTMLImageElement =>
      img instanceof HTMLImageElement && img.getAttribute("data-picture") === id,
  );
}

/** Inserts sanitised content at the current selection inside `root`. */
function insertAtSelection(root: HTMLElement, blocks: Block[], src?: PictureSrc): void {
  const selection = window.getSelection();
  const range =
    selection &&
    selection.rangeCount > 0 &&
    root.contains(selection.getRangeAt(0).commonAncestorContainer)
      ? selection.getRangeAt(0)
      : null;
  const fragment = renderInline(document, blocks) ?? renderBlocks(document, blocks, src);
  const last = fragment.lastChild;
  if (!range) {
    root.appendChild(fragment);
    return;
  }
  range.deleteContents();
  range.insertNode(fragment);
  if (last && selection) {
    const after = document.createRange();
    after.setStartAfter(last);
    after.collapse(true);
    selection.removeAllRanges();
    selection.addRange(after);
  }
}

export const Editor = forwardRef<EditorHandle, EditorProps>(function Editor(
  {
    id,
    labelId,
    initial,
    format,
    disabled,
    onChange,
    onLinkRequest,
    onFiles,
    pictures,
    onPictureFiles,
    onLeftOut,
    onPictureSelect,
    onPictureRemoved,
  },
  ref,
) {
  const el = useRef<HTMLDivElement>(null);
  const saved = useRef<Range | null>(null);
  const initialRef = useRef(initial);
  const picturesRef = useRef(pictures);
  useLayoutEffect(() => {
    picturesRef.current = pictures;
  }, [pictures]);
  /** The chosen picture (its bar is shown). */
  const chosen = useRef<string | null>(null);
  /** The picture taken out last, and where it was. */
  const removed = useRef<{ nodes: { node: Node; parent: Node; next: Node | null }[] } | null>(null);

  // The content is set once from the draft; afterwards the browser owns the DOM and the
  // draft follows it through `onChange`.
  useLayoutEffect(() => {
    const root = el.current;
    if (!root) return;
    root.replaceChildren(renderBlocks(document, initialRef.current, picturesRef.current.src));
    // Where unsupported, the browser's default separator is read the same way.
    exec("defaultParagraphSeparator", "div");
  }, []);

  const changed = useCallback(() => {
    const root = el.current;
    if (!root) return;
    // What is shown is what is sent: a picture never stays inside a list item.
    liftPictures(root);
    onChange(blocksFromDom(root, { known: picturesRef.current.known }));
  }, [onChange]);

  const choose = useCallback(
    (picture: string | null, focusIt = false) => {
      const root = el.current;
      chosen.current = picture;
      if (root)
        for (const img of Array.from(root.querySelectorAll("img[data-picture]"))) {
          const on = picture !== null && img.getAttribute("data-picture") === picture;
          img.classList.toggle("pic--chosen", on);
          // Reached from the keyboard: the picture takes the focus, so its description
          // is read out and the arrow keys go on from it.
          if (on && focusIt && img instanceof HTMLElement) img.focus();
        }
      onPictureSelect(picture);
    },
    [onPictureSelect],
  );

  /** Takes every place of a picture out of the text; `putBack` puts them back. */
  const takeOut = useCallback(
    (picture: string, undoable = true) => {
      const root = el.current;
      if (!root) return;
      const nodes = picturesNamed(root, picture).flatMap((img) => {
        const line = img.closest(".pic-line") ?? img;
        const parent = line.parentNode;
        return parent ? [{ node: line, parent, next: line.nextSibling }] : [];
      });
      for (const n of nodes) n.parent.removeChild(n.node);
      removed.current = undoable && nodes.length > 0 ? { nodes } : null;
      choose(null);
      changed();
      root.focus();
    },
    [changed, choose],
  );

  /** Where files were last dropped in the text (decision 8). */
  const dropAt = useRef<Range | null>(null);

  /**
   * Where pictures go: after the line where they were dropped (before it when dropped at
   * its very start), else after the line being written, else at the end. A line inside a
   * quote keeps them in the quote; in a list they go after the list.
   */
  const placeOf = useCallback(
    (root: HTMLElement, dropped: boolean): { parent: Node; before: Node | null } => {
      const range = dropped ? dropAt.current : saved.current;
      const line =
        range && root.contains(range.startContainer) ? lineOf(root, range.startContainer) : null;
      if (!range || !line?.parentNode) return { parent: root, before: null };
      const first = dropped && range.collapsed && atEdge(line, range, false);
      return { parent: line.parentNode, before: first ? line : line.nextSibling };
    },
    [],
  );

  /** The caret on the line next to a picture line (leaving a chosen picture). */
  const caretBeside = useCallback((line: Element, after: boolean) => {
    const root = el.current;
    const selection = window.getSelection();
    if (!root || !selection) return;
    let target = after ? line.nextSibling : line.previousSibling;
    if (!target) {
      // No line there: a new empty one, so writing can go on.
      const div = document.createElement("div");
      div.appendChild(document.createElement("br"));
      if (after) line.after(div);
      else line.before(div);
      target = div;
    }
    root.focus();
    const range = document.createRange();
    range.selectNodeContents(target);
    range.collapse(!after);
    selection.removeAllRanges();
    selection.addRange(range);
    saved.current = range.cloneRange();
  }, []);

  const putBack = useCallback((): boolean => {
    const last = removed.current;
    const root = el.current;
    if (!last || !root) return false;
    removed.current = null;
    for (const n of [...last.nodes].reverse()) {
      const parent = root.contains(n.parent) ? n.parent : root;
      const next = n.next && n.next.parentNode === parent ? n.next : null;
      parent.insertBefore(n.node, next);
    }
    changed();
    return true;
  }, [changed]);

  const remember = useCallback(() => {
    const selection = window.getSelection();
    const root = el.current;
    if (root && selection && selection.rangeCount > 0) {
      const range = selection.getRangeAt(0);
      if (root.contains(range.commonAncestorContainer)) saved.current = range.cloneRange();
    }
  }, []);

  // On a touch screen a tap on a formatting button can take the selection out of the
  // editor before the button runs, and no mouseup or keyup says where it was: follow the
  // selection itself, and put it back when the editor takes the focus again.
  useEffect(() => {
    document.addEventListener("selectionchange", remember);
    return () => {
      document.removeEventListener("selectionchange", remember);
    };
  }, [remember]);

  useImperativeHandle(
    ref,
    () => ({
      focus: () => {
        const root = el.current;
        if (!root) return;
        root.focus();
        const selection = window.getSelection();
        const range = saved.current;
        if (!selection || !range || !root.contains(range.commonAncestorContainer)) return;
        const current = selection.rangeCount > 0 ? selection.getRangeAt(0) : null;
        if (current && root.contains(current.commonAncestorContainer)) return;
        selection.removeAllRanges();
        selection.addRange(range.cloneRange());
      },
      selectedText: () => saved.current?.toString() ?? "",
      markDrop: (at) => {
        const root = el.current;
        const range = caretAt(at);
        dropAt.current = root && range && root.contains(range.startContainer) ? range : null;
      },
      insertLink: (text, href) => {
        const root = el.current;
        if (!root) return;
        root.focus();
        const selection = window.getSelection();
        const range = saved.current;
        const a = document.createElement("a");
        a.setAttribute("href", href);
        a.textContent = text || href;
        if (range && root.contains(range.commonAncestorContainer)) {
          range.deleteContents();
          range.insertNode(a);
          if (selection) {
            const after = document.createRange();
            after.setStartAfter(a);
            after.collapse(true);
            selection.removeAllRanges();
            selection.addRange(after);
          }
        } else root.appendChild(a);
        saved.current = null;
        changed();
      },
      replace: (blocks) => {
        el.current?.replaceChildren(renderBlocks(document, blocks, picturesRef.current.src));
        choose(null);
        changed();
      },
      insertBlocks: (blocks) => {
        const root = el.current;
        if (!root) return;
        root.focus();
        const range = saved.current;
        const selection = window.getSelection();
        if (selection && range && root.contains(range.commonAncestorContainer)) {
          selection.removeAllRanges();
          selection.addRange(range.cloneRange());
        }
        insertAtSelection(root, blocks, picturesRef.current.src);
        saved.current = null;
        changed();
      },
      insertPictures: (blocks, where) => {
        const root = el.current;
        if (!root) return;
        const box = where?.place === undefined ? null : preparingNamed(root, where.place);
        if (blocks.length === 0) {
          if (!where?.keep) box?.remove();
          return;
        }
        const fragment = renderBlocks(document, blocks, picturesRef.current.src);
        if (box?.parentNode) {
          // Where the "Preparing" box is; the caret stays where the person is writing.
          if (where?.keep) box.parentNode.insertBefore(fragment, box);
          else box.parentNode.replaceChild(fragment, box);
          changed();
          return;
        }
        const { parent, before } = placeOf(root, where?.dropped === true);
        const next = document.createElement("div");
        next.appendChild(document.createElement("br"));
        fragment.appendChild(next);
        parent.insertBefore(fragment, before);
        // Writing goes on below the pictures.
        const selection = window.getSelection();
        if (selection) {
          const after = document.createRange();
          after.setStart(next, 0);
          after.collapse(true);
          selection.removeAllRanges();
          selection.addRange(after);
          saved.current = after.cloneRange();
        }
        changed();
      },
      insertPreparing: (place, dropped) => {
        const root = el.current;
        if (!root) return;
        const { parent, before } = placeOf(root, dropped === true);
        const box = preparingBox(place);
        parent.insertBefore(box, before);
        // Writing goes on below the pictures, as it does when they go in at once.
        const next = document.createElement("div");
        next.appendChild(document.createElement("br"));
        box.after(next);
        const selection = window.getSelection();
        if (selection) {
          const after = document.createRange();
          after.setStart(next, 0);
          after.collapse(true);
          selection.removeAllRanges();
          selection.addRange(after);
          saved.current = after.cloneRange();
        }
      },
      removePreparing: (place) => {
        const root = el.current;
        if (root) preparingNamed(root, place)?.remove();
      },
      swapPictures: (ids) => {
        const root = el.current;
        if (!root) return;
        for (const img of Array.from(root.querySelectorAll("img[data-picture]"))) {
          const to = ids.get(img.getAttribute("data-picture") ?? "");
          if (to === undefined) continue;
          img.setAttribute("data-picture", to);
          const url = picturesRef.current.src(to);
          if (url?.startsWith("data:image/")) img.setAttribute("src", url);
        }
        if (chosen.current !== null && ids.has(chosen.current))
          choose(ids.get(chosen.current) ?? null);
        changed();
      },
      updatePicture: (picture, change) => {
        const root = el.current;
        if (!root) return;
        for (const img of picturesNamed(root, picture)) {
          if (change.size) {
            for (const s of ["small", "medium", "large", "original"])
              img.classList.remove(`pic--${s}`);
            img.classList.add(`pic--${change.size}`);
          }
          if (change.alt !== undefined) img.setAttribute("alt", change.alt);
        }
        changed();
      },
      removePicture: takeOut,
      undoRemove: putBack,
      choosePicture: choose,
      refreshPictures: () => {
        const root = el.current;
        if (!root) return;
        for (const img of Array.from(root.querySelectorAll("img[data-picture]"))) {
          const url = picturesRef.current.src(img.getAttribute("data-picture") ?? "");
          if (url?.startsWith("data:image/") && img.getAttribute("src") !== url) {
            img.setAttribute("src", url);
            img.classList.remove("pic--loading");
          }
        }
      },
    }),
    [changed, choose, takeOut, putBack, placeOf],
  );

  const onPaste = (e: ClipboardEvent<HTMLDivElement>) => {
    e.preventDefault();
    if (disabled || !el.current) return;
    const html = e.clipboardData.getData("text/html");
    const text = e.clipboardData.getData("text/plain");
    // A picture copied as a file (a screenshot) goes in the text; files that are not
    // pictures are attached (the composer decides, by their bytes).
    const files = Array.from(e.clipboardData.files);
    if (files.length > 0 && html === "" && text === "") {
      remember();
      if (format === "rich") onPictureFiles(files);
      else onFiles(files);
      return;
    }
    // Pictures in pasted content (decision 15): this draft's own (copied or cut in the
    // text) keep their place, pictures carried inside the content are read from their
    // bytes, and pictures on the internet are never fetched: left out, and said.
    let remote = 0;
    let other = 0;
    const blocks =
      format === "rich" && html
        ? blocksFromHtml(html, {
            known: picturesRef.current.known,
            ...(picturesRef.current.adopt ? { adopt: picturesRef.current.adopt } : {}),
            dropped: (isRemote) => {
              if (isRemote) remote += 1;
              else other += 1;
            },
          })
        : blocksFromText(text);
    insertAtSelection(el.current, blocks, picturesRef.current.src);
    changed();
    remember();
    // A word processor's pictures come as files beside its HTML (their addresses in it
    // are files on this computer, which the page cannot read): those files are used.
    if (format === "rich" && other > 0 && files.length > 0) {
      onPictureFiles(files);
      other = 0;
    }
    if (remote + other > 0) onLeftOut(remote, other);
  };

  const onDrop = (e: DragEvent<HTMLDivElement>) => {
    // Never let the browser insert dropped content (it could be remote images).
    e.preventDefault();
    if (disabled || !el.current) return;
    const files = Array.from(e.dataTransfer.files);
    if (files.length > 0) {
      e.stopPropagation();
      onFiles(files);
      return;
    }
    const text = e.dataTransfer.getData("text/plain");
    if (text) {
      insertAtSelection(el.current, blocksFromText(text));
      changed();
    }
  };

  /** The chosen picture's line, if it is in the text. */
  const chosenLine = (): Element | null => {
    const root = el.current;
    const picture = chosen.current;
    if (!root || picture === null) return null;
    return picturesNamed(root, picture)[0]?.closest(".pic-line") ?? null;
  };

  /**
   * The arrow keys, Delete and Backspace next to a picture (decision 9): an arrow from the
   * line beside it chooses it, and from a chosen picture moves on to the next line;
   * Delete or Backspace takes it out with a note and Undo. Answers whether it handled it.
   */
  const pictureKeys = (e: KeyboardEvent<HTMLDivElement>): boolean => {
    const root = el.current;
    if (!root || format !== "rich" || e.altKey || e.shiftKey) return false;
    const back = e.key === "ArrowUp" || e.key === "ArrowLeft" || e.key === "Backspace";
    const forward = e.key === "ArrowDown" || e.key === "ArrowRight" || e.key === "Delete";
    if (!back && !forward) return false;
    const removing = e.key === "Backspace" || e.key === "Delete";
    const line = chosenLine();
    if (line) {
      e.preventDefault();
      if (removing) {
        const picture = chosen.current;
        if (picture !== null) {
          takeOut(picture);
          onPictureRemoved();
        }
      } else {
        choose(null);
        caretBeside(line, forward);
      }
      return true;
    }
    const selection = window.getSelection();
    const range = selection && selection.rangeCount > 0 ? selection.getRangeAt(0) : null;
    if (!range?.collapsed || !root.contains(range.startContainer)) return false;
    const here = lineOf(root, range.startContainer);
    if (!here) return false;
    // Up and Left only at the start of the line, Down and Right only at its end.
    if (!atEdge(here, range, forward)) return false;
    const picture = pictureNext(here, forward);
    if (picture === null) return false;
    e.preventDefault();
    if (removing) {
      takeOut(picture);
      onPictureRemoved();
    } else choose(picture, true);
    return true;
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const mod = e.ctrlKey || e.metaKey;
    const picture = chosen.current;
    if (!mod && pictureKeys(e)) return;
    if (picture !== null && e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      const line = chosenLine();
      choose(null);
      if (line) caretBeside(line, true);
      return;
    }
    if (picture !== null && !mod && e.key.length === 1) {
      // Typing with a picture chosen writes on the line after it.
      const line = chosenLine();
      choose(null);
      if (line) caretBeside(line, true);
    }
    if (mod && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "z" && removed.current) {
      // Ctrl+Z right after a picture was taken out puts it back; otherwise the browser's.
      e.preventDefault();
      putBack();
      return;
    }
    if (!mod || e.altKey) return;
    const key = e.key.toLowerCase();
    if (key === "k" && !e.shiftKey) {
      // Ctrl+K inserts a link while writing; elsewhere it stays search.
      e.preventDefault();
      e.stopPropagation();
      if (format === "rich") {
        remember();
        onLinkRequest();
      }
      return;
    }
    if (format === "plain") {
      // No formatting shortcuts in plain text.
      if (["b", "i", "u"].includes(key) || e.code === "Space") e.preventDefault();
      return;
    }
    const shortcut: Record<string, Command> = {
      Digit8: "insertUnorderedList",
      Digit7: "insertOrderedList",
      Digit9: "quote",
    };
    const command = e.shiftKey ? shortcut[e.code] : e.code === "Space" ? "removeFormat" : undefined;
    if (command) {
      e.preventDefault();
      runCommand(command);
      changed();
    }
  };

  return (
    <div
      ref={el}
      id={id}
      className="editor"
      contentEditable={!disabled}
      suppressContentEditableWarning
      role="textbox"
      aria-multiline="true"
      aria-labelledby={labelId}
      aria-disabled={disabled || undefined}
      tabIndex={disabled ? -1 : 0}
      spellCheck
      onInput={() => {
        // Something else was typed: Ctrl+Z is the browser's again, and no picture is chosen.
        removed.current = null;
        if (chosen.current !== null) choose(null);
        changed();
      }}
      onBlur={remember}
      onKeyUp={remember}
      onMouseUp={remember}
      onPaste={onPaste}
      onDrop={onDrop}
      onKeyDown={onKeyDown}
      onClick={(e) => {
        // A click on a picture chooses it (its bar is shown); anywhere else lets it go.
        const target = e.target;
        const picture =
          target instanceof HTMLImageElement ? target.getAttribute("data-picture") : null;
        if (picture !== null) choose(picture);
        else if (chosen.current !== null) choose(null);
      }}
      onBeforeInput={(e) => {
        // Formatting commands from the keyboard or the OS do nothing in plain text.
        const type = e.nativeEvent.inputType;
        if (format === "plain" && type.startsWith("format")) e.preventDefault();
      }}
    />
  );
});

const BUTTONS: {
  command: Command | "link";
  icon: IconName;
  label: string;
  title: string;
  extra?: boolean;
}[] = [
  { command: "bold", icon: "bold", label: "Bold", title: "Bold (Ctrl+B)" },
  { command: "italic", icon: "italic", label: "Italic", title: "Italic (Ctrl+I)" },
  { command: "underline", icon: "underline", label: "Underline", title: "Underline (Ctrl+U)" },
  {
    command: "insertUnorderedList",
    icon: "list",
    label: "Bulleted List",
    title: "Bulleted List (Ctrl+Shift+8)",
  },
  {
    command: "insertOrderedList",
    icon: "listNum",
    label: "Numbered List",
    title: "Numbered List (Ctrl+Shift+7)",
    extra: true,
  },
  {
    command: "link",
    icon: "link",
    label: "Insert Link",
    title: "Insert Link (Ctrl+K While Writing)",
  },
  { command: "quote", icon: "quote", label: "Quote", title: "Quote (Ctrl+Shift+9)", extra: true },
  {
    command: "removeFormat",
    icon: "clear",
    label: "Clear Formatting",
    title: "Clear Formatting (Ctrl+Space)",
    extra: true,
  },
];

const MORE = BUTTONS.filter((b) => b.extra);

/**
 * The formatting toolbar with the Formatted / Plain Text switch. On a phone (`phone`) it
 * is one row of buttons above the keyboard, all of them shown (the row scrolls sideways),
 * and the switch is in the composer's More sheet instead.
 */
export function FormatToolbar({
  format,
  disabled,
  onFormat,
  onCommand,
  onInsertPicture,
  onPastePicture,
  phone = false,
  extra,
  formatSwitch = true,
}: {
  format: "rich" | "plain";
  disabled: boolean;
  onFormat: (format: "rich" | "plain") => void;
  onCommand: (command: Command | "link") => void;
  /** Insert Picture → From This Computer…: the file picker (decision 7). */
  onInsertPicture?: () => void;
  /** Insert Picture → Paste Picture: the picture on the clipboard. */
  onPastePicture?: () => void;
  phone?: boolean;
  /** More buttons after the formatting ones (Signature and Templates). */
  extra?: ReactNode;
  /** Shows Formatted / Plain Text (Settings has its own Format choice instead). */
  formatSwitch?: boolean;
}) {
  const [pressed, setPressed] = useState({ bold: false, italic: false, underline: false });
  const [moreOpen, setMoreOpen] = useState(false);
  const moreRef = useRef<HTMLDivElement>(null);
  const [pictureOpen, setPictureOpen] = useState(false);
  const pictureRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!pictureOpen) return;
    pictureRef.current?.querySelector<HTMLElement>('[role="menuitem"]')?.focus();
    const away = (e: MouseEvent) => {
      if (!pictureRef.current?.contains(e.target as Node)) setPictureOpen(false);
    };
    document.addEventListener("mousedown", away);
    return () => {
      document.removeEventListener("mousedown", away);
    };
  }, [pictureOpen]);

  useEffect(() => {
    const sync = () => {
      setPressed({
        bold: commandState("bold"),
        italic: commandState("italic"),
        underline: commandState("underline"),
      });
    };
    document.addEventListener("selectionchange", sync);
    return () => {
      document.removeEventListener("selectionchange", sync);
    };
  }, []);

  useEffect(() => {
    if (!moreOpen) return;
    const away = (e: MouseEvent) => {
      if (!moreRef.current?.contains(e.target as Node)) setMoreOpen(false);
    };
    document.addEventListener("mousedown", away);
    return () => {
      document.removeEventListener("mousedown", away);
    };
  }, [moreOpen]);

  const off = disabled || format === "plain";
  const press = (command: Command | "link") => {
    setMoreOpen(false);
    onCommand(command);
  };

  return (
    <div className={phone ? "fmt fmt--phone" : "fmt"} role="toolbar" aria-label="Formatting">
      {BUTTONS.map((b, i) => (
        <span key={b.command} className={b.extra ? "fmt-item fmt-extra" : "fmt-item"}>
          {(i === 3 || i === 5) && <span className="sep" aria-hidden="true" />}
          <button
            type="button"
            className="icon-btn"
            aria-label={b.label}
            title={b.title}
            disabled={off}
            {...(b.command === "bold" || b.command === "italic" || b.command === "underline"
              ? { "aria-pressed": !off && pressed[b.command] }
              : {})}
            onMouseDown={(e) => {
              e.preventDefault();
            }}
            onPointerDown={(e) => {
              // A finger on a button keeps the editor's focus and selection.
              if (e.pointerType !== "mouse") e.preventDefault();
            }}
            onClick={() => {
              press(b.command);
            }}
          >
            <Icon name={b.icon} />
          </button>
        </span>
      ))}
      {onInsertPicture && (
        <div className="fmt-item fmt-more-wrap" ref={pictureRef}>
          <button
            type="button"
            className="icon-btn"
            aria-label="Insert Picture"
            aria-haspopup="menu"
            aria-expanded={pictureOpen}
            title="Insert Picture"
            disabled={off}
            onMouseDown={(e) => {
              e.preventDefault();
            }}
            onClick={() => {
              setPictureOpen((o) => !o);
            }}
          >
            <Icon name="image" />
          </button>
          {pictureOpen && (
            <div
              className="menu fmt-menu pic-menu"
              role="menu"
              aria-label="Insert Picture"
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  e.stopPropagation();
                  setPictureOpen(false);
                  return;
                }
                if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
                e.preventDefault();
                const items = Array.from(
                  e.currentTarget.querySelectorAll<HTMLElement>('[role="menuitem"]'),
                );
                const at = items.indexOf(document.activeElement as HTMLElement);
                const next = (at + (e.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
                items[next]?.focus();
              }}
            >
              <button
                type="button"
                className="menu-item"
                role="menuitem"
                onMouseDown={(e) => {
                  e.preventDefault();
                }}
                onClick={() => {
                  setPictureOpen(false);
                  onInsertPicture();
                }}
              >
                <Icon name="folder" size="sm" />
                <span className="menu-item__label">From This Computer…</span>
              </button>
              {onPastePicture && (
                <button
                  type="button"
                  className="menu-item"
                  role="menuitem"
                  onMouseDown={(e) => {
                    e.preventDefault();
                  }}
                  onClick={() => {
                    setPictureOpen(false);
                    onPastePicture();
                  }}
                >
                  <Icon name="copy" size="sm" />
                  <span className="menu-item__label">Paste Picture</span>
                  <span className="menu-item__key">Ctrl+V</span>
                </button>
              )}
              <div className="menu-sep" role="separator" />
              <p className="pic-menu__help">
                You can also drag a picture into the text. PNG, JPEG, GIF or WebP, up to 10 MB each.
              </p>
            </div>
          )}
        </div>
      )}
      {!phone && (
        <div className="fmt-more-wrap" ref={moreRef}>
          <button
            type="button"
            className="icon-btn fmt-more"
            aria-haspopup="menu"
            aria-expanded={moreOpen}
            aria-label="More Formatting"
            title="More Formatting"
            disabled={off}
            onClick={() => {
              setMoreOpen((o) => !o);
            }}
          >
            <Icon name="more" />
          </button>
          {moreOpen && (
            <div
              className="menu fmt-menu"
              role="menu"
              aria-label="More Formatting"
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  e.stopPropagation();
                  setMoreOpen(false);
                }
              }}
            >
              {MORE.map((b) => (
                <button
                  key={b.command}
                  type="button"
                  className="menu-item"
                  role="menuitem"
                  onMouseDown={(e) => {
                    e.preventDefault();
                  }}
                  onClick={() => {
                    press(b.command);
                  }}
                >
                  <Icon name={b.icon} size="sm" />
                  <span className="menu-item__label">{b.label}</span>
                </button>
              ))}
            </div>
          )}
        </div>
      )}
      {extra}
      <span className="spacer" />
      {format === "plain" && <span className="plain-note">Formatting is off for plain text.</span>}
      {!phone && formatSwitch && (
        <div className="segmented" role="group" aria-label="Message Format">
          <button
            type="button"
            aria-pressed={format === "rich"}
            title="Send With Formatting (HTML)"
            disabled={disabled}
            onClick={() => {
              onFormat("rich");
            }}
          >
            Formatted
          </button>
          <button
            type="button"
            aria-pressed={format === "plain"}
            title="Send As Plain Text"
            disabled={disabled}
            onClick={() => {
              onFormat("plain");
            }}
          >
            Plain Text
          </button>
        </div>
      )}
    </div>
  );
}
