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
  picturesIn,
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
  /** Puts pictures in the text, each on its own line, after the line being written. */
  insertPictures: (blocks: PictureBlock[]) => void;
  /** Changes a picture's size or description (every place it is in the text). */
  updatePicture: (id: string, change: { size?: PictureSize; alt?: string }) => void;
  /** Takes a picture out of the text; Ctrl+Z (or `undoRemove`) puts it back. */
  removePicture: (id: string) => void;
  /** Puts the picture taken out last back where it was; false when there is none. */
  undoRemove: () => boolean;
  /** Shows the pictures loaded since (a draft opened from Drafts). */
  refreshPictures: () => void;
  /** Chooses a picture (its bar is shown), or none. */
  choosePicture: (id: string | null) => void;
}

/** The draft's pictures as the editor reads and shows them (stable; reads the latest). */
export interface EditorPictures {
  known: (id: string) => boolean;
  src: PictureSrc;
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
  /** Pasted content held pictures from the internet; they were left out (decision 15). */
  onLeftOut: (count: number) => void;
  /** A picture in the text was chosen (null: none is); its bar is shown. */
  onPictureSelect: (id: string | null) => void;
}

/** The editor's pictures named `id` (compared as text, never built into a selector). */
function picturesNamed(root: HTMLElement, id: string): HTMLImageElement[] {
  return Array.from(root.querySelectorAll("img[data-picture]")).filter(
    (img): img is HTMLImageElement =>
      img instanceof HTMLImageElement && img.getAttribute("data-picture") === id,
  );
}

/** Inserts sanitised content at the current selection inside `root`. */
function insertAtSelection(root: HTMLElement, blocks: Block[]): void {
  const selection = window.getSelection();
  const range =
    selection &&
    selection.rangeCount > 0 &&
    root.contains(selection.getRangeAt(0).commonAncestorContainer)
      ? selection.getRangeAt(0)
      : null;
  const fragment = renderInline(document, blocks) ?? renderBlocks(document, blocks);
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
    if (el.current) onChange(blocksFromDom(el.current, { known: picturesRef.current.known }));
  }, [onChange]);

  const choose = useCallback(
    (picture: string | null) => {
      const root = el.current;
      chosen.current = picture;
      if (root)
        for (const img of Array.from(root.querySelectorAll("img[data-picture]")))
          img.classList.toggle(
            "pic--chosen",
            picture !== null && img.getAttribute("data-picture") === picture,
          );
      onPictureSelect(picture);
    },
    [onPictureSelect],
  );

  /** Takes every place of a picture out of the text; `putBack` puts them back. */
  const takeOut = useCallback(
    (picture: string) => {
      const root = el.current;
      if (!root) return;
      const nodes = picturesNamed(root, picture).flatMap((img) => {
        const line = img.closest(".pic-line") ?? img;
        const parent = line.parentNode;
        return parent ? [{ node: line, parent, next: line.nextSibling }] : [];
      });
      for (const n of nodes) n.parent.removeChild(n.node);
      removed.current = nodes.length > 0 ? { nodes } : null;
      choose(null);
      changed();
      root.focus();
    },
    [changed, choose],
  );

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
      insertPictures: (blocks) => {
        const root = el.current;
        if (!root || blocks.length === 0) return;
        const range = saved.current;
        // After the line being written (a picture is a line of its own), else at the end.
        let line: Node | null =
          range && root.contains(range.commonAncestorContainer) ? range.startContainer : null;
        while (line && line.parentNode !== root) line = line.parentNode;
        const fragment = renderBlocks(document, blocks, picturesRef.current.src);
        const next = document.createElement("div");
        next.appendChild(document.createElement("br"));
        fragment.appendChild(next);
        root.insertBefore(fragment, line ? line.nextSibling : null);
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
    [changed, choose, takeOut, putBack],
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
    const blocks = format === "rich" && html ? blocksFromHtml(html) : blocksFromText(text);
    insertAtSelection(el.current, blocks);
    changed();
    // Pictures in pasted content come from the internet (or another program): never
    // fetched, left out, and the composer says so.
    const left = format === "rich" && html ? picturesIn(html) : 0;
    if (left > 0) onLeftOut(left);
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

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const mod = e.ctrlKey || e.metaKey;
    const picture = chosen.current;
    if (picture !== null && !mod && (e.key === "Delete" || e.key === "Backspace")) {
      // Delete or Backspace with a picture chosen takes it out (Ctrl+Z puts it back).
      e.preventDefault();
      takeOut(picture);
      return;
    }
    if (picture !== null && e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      choose(null);
      return;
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
      onInput={changed}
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
  phone = false,
}: {
  format: "rich" | "plain";
  disabled: boolean;
  onFormat: (format: "rich" | "plain") => void;
  onCommand: (command: Command | "link") => void;
  /** Insert Picture: the file picker for pictures in the text (decision 7). */
  onInsertPicture?: () => void;
  phone?: boolean;
}) {
  const [pressed, setPressed] = useState({ bold: false, italic: false, underline: false });
  const [moreOpen, setMoreOpen] = useState(false);
  const moreRef = useRef<HTMLDivElement>(null);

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
        <span className="fmt-item">
          <button
            type="button"
            className="icon-btn"
            aria-label="Insert Picture"
            title="Insert Picture: PNG, JPEG, GIF or WebP, up to 10 MB each. You can also paste or drag pictures into the text."
            disabled={off}
            onMouseDown={(e) => {
              e.preventDefault();
            }}
            onClick={onInsertPicture}
          >
            <Icon name="image" />
          </button>
        </span>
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
      <span className="spacer" />
      {format === "plain" && <span className="plain-note">Formatting is off for plain text.</span>}
      {!phone && (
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
