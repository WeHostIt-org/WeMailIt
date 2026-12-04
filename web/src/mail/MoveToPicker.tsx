import {
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent,
} from "react";

import { Icon, type IconName } from "../ui/Icon.tsx";
import { useCloseOutside, useFloatingPosition, type Point } from "./floating.ts";
import { pickerRows, type PickerRow } from "./folderFilter.ts";
import { fullPath } from "./folderTree.ts";
import type { Folder } from "./model.ts";

/** A folder the picker offers. */
export interface PickerFolder {
  folder: Folder;
  icon: IconName;
  /** The names of the folders above it, the top one first (empty at the top level). */
  path: string[];
  /** Shown but not offered: the folder the conversations are in. */
  current: boolean;
  /** What choosing it means, when it is the same as another action ("Same As Junk"). */
  hint?: string | undefined;
}

/** A folder's name, after its path when the line shows it, with the filter's match bold. */
export function FolderName({ row, q }: { row: PickerRow; q: string }) {
  const name = row.f.folder.name;
  if (!row.showPath) return <Match text={name} q={q} />;
  const whole = fullPath(row.f.path, name);
  const at = whole.length - name.length;
  // The match can span the path and the name, so the whole line is matched at once.
  const hit = q ? whole.toLowerCase().indexOf(q) : -1;
  const part = (from: number, to: number) => {
    if (hit < 0 || hit + q.length <= from || hit >= to) return whole.slice(from, to);
    const a = Math.max(hit, from);
    const b = Math.min(hit + q.length, to);
    return (
      <>
        {whole.slice(from, a)}
        <b>{whole.slice(a, b)}</b>
        {whole.slice(b, to)}
      </>
    );
  };
  return (
    <>
      <span className="parent">{part(0, at)}</span>
      {part(at, whole.length)}
    </>
  );
}

interface MoveToPickerProps {
  /** Every folder of the conversations' account, in the folder pane's order. */
  folders: PickerFolder[];
  /** Recent Folders (D9), newest first; shown while the filter is empty. */
  recent?: PickerFolder[] | undefined;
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
export function Match({ text, q }: { text: string; q: string }) {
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
 * To (or where the right-click menu was) with the focus in its filter box. Recent Folders
 * come first, then every folder at its depth (mail-actions-more.html, view 3). Typing
 * filters the folders by any part of their path, shown with each match; the first match
 * is highlighted, so Enter moves at once. Up and Down go through both groups as one list,
 * skipping greyed folders; Escape closes and gives the focus back; a press outside closes
 * it too.
 */
export function MoveToPicker({
  folders,
  recent = [],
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
  const rows = pickerRows(folders, recent, filter);
  const offered = rows.offered;
  const activeIndex = Math.min(active, Math.max(0, offered.length - 1));
  const activeRow = offered[activeIndex];
  const activeFolder = activeRow?.f;
  const optionId = (r: PickerRow) => `${listId}-${r.key}`;
  const activeId = activeRow ? optionId(activeRow) : null;

  // The highlighted folder stays in view while Up and Down move.
  useLayoutEffect(() => {
    if (!activeId) return;
    // (Not every environment has it: the tests' document does not.)
    const el = document.getElementById(activeId) as {
      scrollIntoView?: (options: ScrollIntoViewOptions) => void;
    } | null;
    el?.scrollIntoView?.({ block: "nearest" });
  }, [activeId]);

  const option = (r: PickerRow) => {
    const off = r.f.current || r.f.folder.cannotHoldMail === true;
    const classes = [
      "picker-opt",
      r.depth > 0 ? "lvl" : "",
      r.f.folder.cannotHoldMail ? "no-mail" : "",
    ]
      .filter(Boolean)
      .join(" ");
    return (
      <button
        key={r.key}
        id={optionId(r)}
        type="button"
        role="option"
        className={classes}
        style={r.depth > 0 ? ({ "--depth": r.depth } as CSSProperties) : undefined}
        aria-label={r.label}
        aria-selected={r === activeRow}
        disabled={off}
        aria-disabled={off ? true : undefined}
        tabIndex={-1}
        onMouseDown={(e) => {
          // The focus stays in the filter box.
          e.preventDefault();
        }}
        onClick={() => {
          onChoose(r.f.folder);
        }}
      >
        <Icon name={r.f.icon} />
        <span className="nm">
          <FolderName row={r} q={q} />
        </span>
        {r.hint && <span className="hint">{r.hint}</span>}
      </button>
    );
  };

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
          {...(activeId ? { "aria-activedescendant": activeId } : {})}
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
      {rows.all.length === 0 ? (
        <div className="picker-empty" role="status">
          No folder matches <b>“{filter}”</b>.
          <br />
          Check the spelling, or clear the filter.
        </div>
      ) : (
        <div className="picker-list" id={listId} role="listbox" aria-label="Folders">
          {rows.recent.length > 0 ? (
            <>
              <div role="group" aria-labelledby={`${listId}-gr`}>
                <div className="picker-group" id={`${listId}-gr`}>
                  Recent Folders
                </div>
                {rows.recent.map(option)}
              </div>
              <div role="group" aria-labelledby={`${listId}-ga`}>
                <div className="picker-group" id={`${listId}-ga`}>
                  All Folders
                </div>
                {rows.all.map(option)}
              </div>
            </>
          ) : (
            <div role="group" aria-label="All Folders">
              {rows.all.map(option)}
            </div>
          )}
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
