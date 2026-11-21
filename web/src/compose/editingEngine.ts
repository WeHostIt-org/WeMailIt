/**
 * Formatting commands for the composer's editor, through the browser's editing engine.
 */

export type Command =
  | "bold"
  | "italic"
  | "underline"
  | "insertUnorderedList"
  | "insertOrderedList"
  | "quote"
  | "removeFormat";

/**
 * The browser's editing engine. `document.execCommand` is marked deprecated, but it has no
 * replacement and is the only way to edit a `contenteditable` with the browser's own undo.
 * It may be missing (jsdom), hence the optional members. Whatever it produces is read
 * back through the allow-list (`blocksFromDom`) like any other input.
 */
interface EditingEngine {
  execCommand?: (command: string, showUi?: boolean, value?: string) => boolean;
  queryCommandState?: (command: string) => boolean;
}

function engine(): EditingEngine {
  return document;
}

export function exec(command: string, value?: string): void {
  try {
    engine().execCommand?.(command, false, value);
  } catch {
    // Not supported here: the command does nothing.
  }
}

export function runCommand(command: Command): void {
  if (command === "quote") exec("formatBlock", "blockquote");
  else if (command === "removeFormat") {
    exec("removeFormat");
    exec("unlink");
  } else exec(command);
}

export function commandState(command: "bold" | "italic" | "underline"): boolean {
  try {
    return engine().queryCommandState?.(command) ?? false;
  } catch {
    return false;
  }
}
