import { useEffect, useRef, type KeyboardEvent } from "react";

import { Icon, type IconName } from "../ui/Icon.tsx";
import { keyName, useCloseOutside, useFloatingPosition, type Point } from "./floating.ts";

/** One item of the right-click menu. Without `run` it is shown greyed. */
export interface MenuAction {
  key: string;
  label: string;
  icon: IconName;
  /** The key shown at the right, for example "Shift+U". */
  shortcut?: string;
  danger?: boolean;
  /** Greyed when false (it keeps its place, so the menu keeps its shape). */
  enabled: boolean;
  /** After it, the focus goes back to the row (the row stays in the list). */
  returnFocus?: boolean;
  /** Shown at the right instead of a shortcut ("Not Available Yet"). */
  hint?: string;
  /** Why it is greyed, as its tooltip (the Read-Only Folder state of Tag…). */
  reason?: string;
}

interface ConversationMenuProps {
  /** The actions, in groups separated by a line. */
  groups: MenuAction[][];
  /** An item was chosen (by its `key`). */
  onAction: (key: string) => void;
  /** Several conversations: "3 Conversations" at the top. */
  heading?: string | undefined;
  at: Point;
  /** Closes the menu (Escape, Tab, a press outside). */
  onClose: () => void;
  /** Its name, when it is not a conversation's menu. */
  label?: string;
  /** The button that toggles it: pressing it again closes, it does not close-and-reopen. */
  keep?: { current: HTMLElement | null };
}

/**
 * The right-click menu of a conversation row (also the Menu key or Shift+F10). The focus
 * starts on the first item; Up and Down move (wrapping round), Home and End jump, Enter
 * or Space chooses, Escape or Tab closes and gives the focus back to the row it was
 * opened from. A press outside closes it.
 */
export function ConversationMenu({
  groups,
  onAction,
  heading,
  at,
  onClose,
  label = "Conversation Actions",
  keep,
}: ConversationMenuProps) {
  const ref = useRef<HTMLDivElement>(null);
  // Where the focus was when the menu opened: the row.
  const opener = useRef<HTMLElement | null>(null);
  useFloatingPosition(ref, at);
  useCloseOutside(ref, onClose, keep);

  useEffect(() => {
    const active = document.activeElement;
    opener.current = active instanceof HTMLElement ? active : null;
    // With no item that can be used, the menu itself takes the focus, so Escape and Tab
    // still reach it and close it.
    (
      ref.current?.querySelector<HTMLButtonElement>('[role="menuitem"]:not(:disabled)') ??
      ref.current
    )?.focus();
  }, []);
  const returnFocus = () => {
    if (opener.current?.isConnected) opener.current.focus();
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    // Keys meant for the menu never reach the mail window's shortcuts.
    e.stopPropagation();
    const items = [
      ...(ref.current?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)') ??
        []),
    ];
    const index = items.findIndex((item) => item === document.activeElement);
    const go = (i: number) => {
      e.preventDefault();
      items[(i + items.length) % items.length]?.focus();
    };
    switch (e.key) {
      case "ArrowDown":
        go(index + 1);
        break;
      case "ArrowUp":
        go(index < 0 ? items.length - 1 : index - 1);
        break;
      case "Home":
        go(0);
        break;
      case "End":
        go(items.length - 1);
        break;
      case "Escape":
      case "Tab":
        e.preventDefault();
        onClose();
        returnFocus();
        break;
    }
  };

  return (
    <div
      ref={ref}
      className="menu ctx-menu"
      role="menu"
      // The heading is not read out (it is not an item): its count is in the name.
      aria-label={heading ? `${label}, ${heading}` : label}
      tabIndex={-1}
      onKeyDown={onKeyDown}
    >
      {heading && (
        <div className="menu-label" aria-hidden="true">
          {heading}
        </div>
      )}
      {groups.map((group, g) => (
        <div key={g} className="menu-group" role="group">
          {g > 0 && <div className="menu-sep" role="separator" />}
          {group.map((item) => (
            <button
              key={item.key}
              type="button"
              role="menuitem"
              className={item.danger ? "menu-item danger" : "menu-item"}
              disabled={!item.enabled}
              {...(item.reason ? { title: item.reason } : {})}
              {...(item.shortcut ? { "aria-keyshortcuts": keyName(item.shortcut) } : {})}
              onClick={() => {
                onAction(item.key);
                if (item.returnFocus) returnFocus();
              }}
            >
              <Icon name={item.icon} />
              <span className="menu-item__label">{item.label}</span>
              {item.shortcut && (
                <span className="menu-kbd" aria-hidden="true">
                  {item.shortcut}
                </span>
              )}
              {item.hint && <span className="menu-hint">{item.hint}</span>}
            </button>
          ))}
        </div>
      ))}
    </div>
  );
}
