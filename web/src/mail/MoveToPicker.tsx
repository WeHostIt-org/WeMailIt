import { useId, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";

import { Icon, type IconName } from "../ui/Icon.tsx";
import { useCloseOutside, useFloatingPosition, type Point } from "./floating.ts";
import type { Folder } from "./model.ts";

/** A folder the picker offers. */
export interface PickerFolder {
  folder: Folder;
  icon: IconName;
  /** The parent folder's name, for nested folders. */
  parentName?: string | undefined;
  /** Shown but not offered: the folder the conversations are in. */
  current: boolean;
  /** What choosing it means, when it is the same as another action ("Same As Junk"). */
  hint?: string | undefined;
}

interface MoveToPickerProps {
  /** Every folder of the conversations' account, in the folder pane's order. */
  folders: PickerFolder[];
  /** How many conversations move. */
  count: number;
  /** The account's address, under the heading. */
  account: string;
  at: Point;
  /** The button it opened from: pressing it again toggles, it does not close-and-reopen. */
  keep?: { current: HTMLElement | null };
  onChoose: (folder: Folder) => void;
  /** `restoreFocus`: the focus goes back to where the picker was opened from (Escape). */
  onClose: (restoreFocus: boolean) => void;
}

/** `text` with the part that matches `q` (lower case) in bold, as text nodes. */
function Match({ text, q }: { text: string; q: string }) {
  const at = q ? text.toLowerCase().indexOf(q) : -1;
  if (at < 0) return text;
  return (
    <>
      {text.slice(0, at)}
      <b>{text.slice(at, at + q.length)}</b>
      {text.slice(at + q.length)}
    </>
  );
}

/**
 * The Move To folder picker (design/mockups/mail-actions.html, view 3): opens under Move
 * To (or where the right-click menu was) with the focus in its filter box. Typing filters
 * the folders by any part of their name or their parent's name; the first match is
 * highlighted, so Enter moves at once. Up and Down choose a folder, Escape closes and
 * gives the focus back; a press outside closes it too.
 */
export function MoveToPicker({
  folders,
  count,
  account,
  at,
  keep,
  onChoose,
  onClose,
}: MoveToPickerProps) {
  const ref = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const listId = useId();
  const [filter, setFilter] = useState("");
  const [active, setActive] = useState(0);
  useFloatingPosition(ref, at);
  useCloseOutside(
    ref,
    () => {
      onClose(false);
    },
    keep,
  );
  useLayoutEffect(() => {
    input.current?.focus();
  }, []);

  const q = filter.trim().toLowerCase();
  const shown = folders.filter(
    (f) => !q || `${f.folder.name} ${f.parentName ?? ""}`.toLowerCase().includes(q),
  );
  const offered = shown.filter((f) => !f.current);
  const activeIndex = Math.min(active, Math.max(0, offered.length - 1));
  const activeFolder = offered[activeIndex];
  const optionId = (f: PickerFolder) => `${listId}-${f.folder.id}`;

  // The highlighted folder stays in view while Up and Down move.
  useLayoutEffect(() => {
    if (!activeFolder) return;
    // (Not every environment has it: the tests' document does not.)
    const el = document.getElementById(`${listId}-${activeFolder.folder.id}`) as {
      scrollIntoView?: (options: ScrollIntoViewOptions) => void;
    } | null;
    el?.scrollIntoView?.({ block: "nearest" });
  }, [activeFolder, listId]);

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    e.stopPropagation();
    switch (e.key) {
      case "ArrowDown":
      case "ArrowUp":
        e.preventDefault();
        if (offered.length === 0) return;
        setActive(
          (activeIndex + (e.key === "ArrowDown" ? 1 : offered.length - 1)) % offered.length,
        );
        break;
      case "Enter":
        e.preventDefault();
        if (activeFolder) onChoose(activeFolder.folder);
        break;
      case "Escape":
        e.preventDefault();
        onClose(true);
        break;
    }
  };

  return (
    <div
      ref={ref}
      className="picker"
      role="dialog"
      aria-label="Move To Folder"
      onBlur={(e) => {
        // Tabbing out of the picker closes it (its own button toggles it instead).
        const to = e.relatedTarget;
        if (to instanceof Node && !ref.current?.contains(to) && !keep?.current?.contains(to))
          onClose(false);
      }}
    >
      <div className="picker-h">
        Move {count} {count === 1 ? "Conversation" : "Conversations"} To
        <span>{account}</span>
      </div>
      <div className="picker-filter">
        <Icon name="search" size="sm" />
        <input
          ref={input}
          type="text"
          role="combobox"
          aria-label="Filter Folders"
          placeholder="Filter Folders"
          aria-expanded="true"
          aria-autocomplete="list"
          aria-controls={listId}
          {...(activeFolder ? { "aria-activedescendant": optionId(activeFolder) } : {})}
          value={filter}
          autoComplete="off"
          spellCheck={false}
          onChange={(e) => {
            setFilter(e.target.value);
            setActive(0);
          }}
          onKeyDown={onKeyDown}
        />
      </div>
      {shown.length === 0 ? (
        <div className="picker-empty" role="status">
          No folder matches <b>“{filter}”</b>.
          <br />
          Check the spelling, or clear the filter.
        </div>
      ) : (
        <div className="picker-list" id={listId} role="listbox" aria-label="Folders">
          {shown.map((f) => {
            const hint = f.current ? "Current Folder" : f.hint;
            const classes = ["picker-opt", f.folder.parentId && !q ? "indent" : ""]
              .filter(Boolean)
              .join(" ");
            return (
              <button
                key={f.folder.id}
                id={optionId(f)}
                type="button"
                role="option"
                className={classes}
                aria-selected={f === activeFolder}
                disabled={f.current}
                aria-disabled={f.current ? true : undefined}
                tabIndex={-1}
                onMouseDown={(e) => {
                  // The focus stays in the filter box.
                  e.preventDefault();
                }}
                onClick={() => {
                  onChoose(f.folder);
                }}
              >
                <Icon name={f.icon} />
                <span className="nm">
                  {f.parentName && q && (
                    <span className="parent">
                      <Match text={f.parentName} q={q} /> /{" "}
                    </span>
                  )}
                  <Match text={f.folder.name} q={q} />
                </span>
                {hint && <span className="hint">{hint}</span>}
              </button>
            );
          })}
        </div>
      )}
      <div className="picker-foot" aria-hidden="true">
        <span>↑↓ Choose</span>
        <span>Enter Move</span>
        <span>Esc Close</span>
      </div>
    </div>
  );
}
