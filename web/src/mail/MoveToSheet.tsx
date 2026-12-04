import { useId, useState, type CSSProperties, type KeyboardEvent, type RefObject } from "react";

import { Icon } from "../ui/Icon.tsx";
import { Sheet } from "../ui/Sheet.tsx";
import type { Folder } from "./model.ts";
import { pickerRows, type PickerRow } from "./folderFilter.ts";
import { FolderName, type PickerFolder } from "./MoveToPicker.tsx";

interface MoveToSheetProps {
  folders: PickerFolder[];
  /** Recent Folders (D14), newest first; shown while the filter is empty. */
  recent?: PickerFolder[] | undefined;
  count: number;
  account: string;
  onChoose: (folder: Folder) => void;
  onClose: () => void;
  /** Where the focus goes back to: More. */
  returnFocusTo?: RefObject<HTMLElement | null> | undefined;
}

/**
 * Move To on a phone (design/mockups/phone-layout.html, view 5): the desktop picker's
 * folders, order, filter and hints in a sheet from the bottom, with Recent Folders first
 * and every folder at its depth (mail-actions-more.html, view 4). The filter gets the focus
 * only when tapped (so the keyboard does not hide half the folders); while it has the
 * focus the sheet grows to the full height above the keyboard. One tap on a folder moves;
 * the keyboard's Go key moves to the first match.
 */
export function MoveToSheet({
  folders,
  recent = [],
  count,
  account,
  onChoose,
  onClose,
  returnFocusTo,
}: MoveToSheetProps) {
  const listId = useId();
  const [filter, setFilter] = useState("");
  const [typing, setTyping] = useState(false);
  const q = filter.trim().toLowerCase();
  const rows = pickerRows(folders, recent, filter);
  const first = rows.offered[0];

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "Enter") {
      e.preventDefault();
      if (first) onChoose(first.f.folder);
    }
  };

  const item = (r: PickerRow) => {
    const off = r.f.current || r.f.folder.cannotHoldMail === true;
    return (
      <li key={r.key}>
        <button
          type="button"
          className={[
            "sheet-item",
            r.depth > 0 ? "lvl" : "",
            r.f.folder.cannotHoldMail ? "no-mail" : "",
            q && r === first ? "first-match" : "",
          ]
            .filter(Boolean)
            .join(" ")}
          style={r.depth > 0 ? ({ "--depth": r.depth } as CSSProperties) : undefined}
          aria-label={r.label}
          disabled={off}
          onClick={() => {
            onChoose(r.f.folder);
          }}
        >
          <Icon name={r.f.icon} size="lg" />
          <span className="sheet-item__label">
            <FolderName row={r} q={q} />
          </span>
          {r.hint && <span className="sheet-item__hint">{r.hint}</span>}
        </button>
      </li>
    );
  };

  return (
    <Sheet
      title={`Move ${String(count)} ${count === 1 ? "Conversation" : "Conversations"}`}
      subtitle={`To a folder of ${account}`}
      onClose={onClose}
      closeButton
      full={typing || filter !== ""}
      initialFocus="title"
      className="move-sheet"
      returnFocusTo={returnFocusTo}
    >
      <div className="picker-filter sheet-filter">
        <Icon name="search" size="sm" />
        <input
          type="search"
          enterKeyHint="go"
          aria-label="Filter Folders"
          aria-controls={listId}
          placeholder="Filter Folders"
          value={filter}
          autoComplete="off"
          autoCapitalize="off"
          autoCorrect="off"
          spellCheck={false}
          onFocus={() => {
            setTyping(true);
          }}
          onBlur={() => {
            setTyping(false);
          }}
          onChange={(e) => {
            setFilter(e.target.value);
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
        <div id={listId}>
          {rows.recent.length > 0 && (
            <>
              <h3 className="sheet-group" id={`${listId}-gr`}>
                Recent Folders
              </h3>
              <ul className="sheet-list" aria-labelledby={`${listId}-gr`}>
                {rows.recent.map(item)}
              </ul>
              <h3 className="sheet-group" id={`${listId}-ga`}>
                All Folders
              </h3>
            </>
          )}
          <ul
            className="sheet-list"
            {...(rows.recent.length > 0
              ? { "aria-labelledby": `${listId}-ga` }
              : { "aria-label": "Folders" })}
          >
            {rows.all.map(item)}
          </ul>
        </div>
      )}
    </Sheet>
  );
}
