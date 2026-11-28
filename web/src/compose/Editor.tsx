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
  renderBlocks,
  renderInline,
} from "./editorModel.ts";

export interface EditorHandle {
  focus: () => void;
  /** Inserts a link at the remembered selection (the address must be checked). */
  insertLink: (text: string, href: string) => void;
  /** The selected text when the link dialog opened. */
  selectedText: () => string;
  /** Replaces the content (switching to Plain Text). */
  replace: (blocks: Block[]) => void;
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
  { id, labelId, initial, format, disabled, onChange, onLinkRequest, onFiles },
  ref,
) {
  const el = useRef<HTMLDivElement>(null);
  const saved = useRef<Range | null>(null);
  const initialRef = useRef(initial);

  // The content is set once from the draft; afterwards the browser owns the DOM and the
  // draft follows it through `onChange`.
  useLayoutEffect(() => {
    const root = el.current;
    if (!root) return;
    root.replaceChildren(renderBlocks(document, initialRef.current));
    // Where unsupported, the browser's default separator is read the same way.
    exec("defaultParagraphSeparator", "div");
  }, []);

  const changed = useCallback(() => {
    if (el.current) onChange(blocksFromDom(el.current));
  }, [onChange]);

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
        el.current?.replaceChildren(renderBlocks(document, blocks));
        changed();
      },
    }),
    [changed],
  );

  const onPaste = (e: ClipboardEvent<HTMLDivElement>) => {
    e.preventDefault();
    if (disabled || !el.current) return;
    const html = e.clipboardData.getData("text/html");
    const text = e.clipboardData.getData("text/plain");
    const blocks = format === "rich" && html ? blocksFromHtml(html) : blocksFromText(text);
    insertAtSelection(el.current, blocks);
    changed();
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
  phone = false,
}: {
  format: "rich" | "plain";
  disabled: boolean;
  onFormat: (format: "rich" | "plain") => void;
  onCommand: (command: Command | "link") => void;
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
