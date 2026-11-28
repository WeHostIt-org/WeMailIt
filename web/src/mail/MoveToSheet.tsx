import { useId, useState, type KeyboardEvent, type RefObject } from "react";

import { Icon } from "../ui/Icon.tsx";
import { Sheet } from "../ui/Sheet.tsx";
import type { Folder } from "./model.ts";
import { matchingFolders } from "./folderFilter.ts";
import { Match, type PickerFolder } from "./MoveToPicker.tsx";

interface MoveToSheetProps {
  folders: PickerFolder[];
  count: number;
  account: string;
  onChoose: (folder: Folder) => void;
  onClose: () => void;
  /** Where the focus goes back to: More. */
  returnFocusTo?: RefObject<HTMLElement | null> | undefined;
}

/**
 * Move To on a phone (design/mockups/phone-layout.html, view 5): the desktop picker's
 * folders, order, filter and hints in a sheet from the bottom. The filter gets the focus
 * only when tapped (so the keyboard does not hide half the folders); while it has the
 * focus the sheet grows to the full height above the keyboard. One tap on a folder moves;
 * the keyboard's Go key moves to the first match.
 */
export function MoveToSheet({
  folders,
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
  const shown = matchingFolders(folders, filter);
  const first = shown.find((f) => !f.current);

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "Enter") {
      e.preventDefault();
      if (first) onChoose(first.folder);
    }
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
      {shown.length === 0 ? (
        <div className="picker-empty" role="status">
          No folder matches <b>“{filter}”</b>.
          <br />
          Check the spelling, or clear the filter.
        </div>
      ) : (
        <ul className="sheet-list" id={listId} aria-label="Folders">
          {shown.map((f) => {
            const hint = f.current ? "Current Folder" : f.hint;
            return (
              <li key={f.folder.id}>
                <button
                  type="button"
                  className={[
                    "sheet-item",
                    f.folder.parentId && !q ? "indent" : "",
                    q && f === first ? "first-match" : "",
                  ]
                    .filter(Boolean)
                    .join(" ")}
                  disabled={f.current}
                  onClick={() => {
                    onChoose(f.folder);
                  }}
                >
                  <Icon name={f.icon} size="lg" />
                  <span className="sheet-item__label">
                    {f.parentName && q && (
                      <span className="parent">
                        <Match text={f.parentName} q={q} /> /{" "}
                      </span>
                    )}
                    <Match text={f.folder.name} q={q} />
                  </span>
                  {hint && <span className="sheet-item__hint">{hint}</span>}
                </button>
              </li>
            );
          })}
        </ul>
      )}
    </Sheet>
  );
}
