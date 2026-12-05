import { useLayoutEffect, useRef, type KeyboardEvent } from "react";

import { Icon } from "../ui/Icon.tsx";
import { useCloseOutside } from "./floating.ts";
import type { Tag } from "./model.ts";

/**
 * The list's Tag filter chip (design/mockups/tags.html, view 3): "Tag" opens Show Only One
 * Tag; with a tag chosen the chip shows it, and pressing it again clears the filter.
 */
export function TagFilter({
  tags,
  chosen,
  open,
  onOpen,
  onClose,
  onChoose,
}: {
  tags: readonly Tag[];
  /** The tag the list is filtered by, or null for any tag or none. */
  chosen: string | null;
  open: boolean;
  onOpen: () => void;
  onClose: () => void;
  onChoose: (tagId: string | null) => void;
}) {
  const wrap = useRef<HTMLSpanElement>(null);
  const chip = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLDivElement>(null);
  useCloseOutside(list, onClose, chip);
  useLayoutEffect(() => {
    if (open) list.current?.querySelector<HTMLButtonElement>("[role=option]")?.focus();
  }, [open]);
  const tag = chosen === null ? undefined : tags.find((t) => t.id === chosen);

  const choose = (id: string | null) => {
    onChoose(id);
    chip.current?.focus();
  };
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const items = [...(list.current?.querySelectorAll<HTMLButtonElement>("[role=option]") ?? [])];
    const at = items.indexOf(document.activeElement as HTMLButtonElement);
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const next = (at + (e.key === "ArrowDown" ? 1 : items.length - 1)) % items.length;
      items[next]?.focus();
    } else if (e.key === "Escape") {
      e.preventDefault();
      onClose();
      chip.current?.focus();
    }
  };

  return (
    <span className="tag-filter-wrap" ref={wrap}>
      {tag ? (
        <button
          ref={chip}
          type="button"
          className="chip-filter"
          aria-pressed="true"
          aria-label={`Tag Filter: ${tag.name}. Clear`}
          title="Show Any Tag Or None"
          onClick={() => {
            onChoose(null);
          }}
        >
          <span className={`tag-swatch sw-${tag.color}`} aria-hidden="true" />
          {tag.name}
          <Icon name="x" size="sm" />
        </button>
      ) : (
        <button
          ref={chip}
          type="button"
          className="chip-filter"
          aria-haspopup="listbox"
          aria-expanded={open}
          onClick={() => {
            if (open) onClose();
            else onOpen();
          }}
        >
          <Icon name="tag" size="sm" />
          Tag
          <Icon name="chevronDown" size="sm" />
        </button>
      )}
      {open && !tag && (
        <div
          ref={list}
          className="menu tag-filter-menu"
          role="listbox"
          aria-label="Show Only One Tag"
          onKeyDown={onKeyDown}
        >
          <button
            type="button"
            className="menu-item"
            role="option"
            aria-selected="true"
            onClick={() => {
              choose(null);
            }}
          >
            <Icon name="check" size="sm" />
            <span className="menu-item__label">Any Tag Or None</span>
          </button>
          <div className="menu-sep" role="separator" />
          {tags.map((t) => (
            <button
              key={t.id}
              type="button"
              className="menu-item"
              role="option"
              aria-selected="false"
              onClick={() => {
                choose(t.id);
              }}
            >
              <span className={`tag-swatch sw-${t.color}`} aria-hidden="true" />
              <span className="menu-item__label">{t.name}</span>
            </button>
          ))}
        </div>
      )}
    </span>
  );
}
