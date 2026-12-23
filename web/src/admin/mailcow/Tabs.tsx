/**
 * The Mailcow page's tabs (design/mockups/mailcow-admin-tidy.html, D2, D3 and D6): one row
 * of text tabs that never wraps. Too narrow for all of them, the row scrolls sideways with
 * a chevron at each end. Left, Right, Home and End move between tabs, and the open tab
 * scrolls into view.
 */

import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from "react";

import { Icon } from "../../ui/Icon.tsx";
import type { Tab } from "./shared.tsx";

interface TabsProps {
  label: string;
  tabs: readonly { tab: Tab; label: string }[];
  current: Tab;
  /** Numbers beside the names; a 0 is not shown. */
  counts: Partial<Record<Tab, number>>;
  /** Ids: each tab is `${idBase}-${tab}`, the panel `${idBase}-panel`. */
  idBase: string;
  onSelect: (tab: Tab) => void;
}

/** How far one press of a chevron scrolls, as a part of the row's width. */
const CHEVRON_STEP = 0.6;

export function Tabs({ label, tabs, current, counts, idBase, onSelect }: TabsProps) {
  const list = useRef<HTMLDivElement>(null);
  const [more, setMore] = useState({ before: false, after: false });

  const measure = useCallback(() => {
    const el = list.current;
    if (!el) return;
    const before = el.scrollLeft > 1;
    const after = el.scrollLeft < el.scrollWidth - el.clientWidth - 1;
    setMore((m) => (m.before === before && m.after === after ? m : { before, after }));
  }, []);

  // The open tab is in view, as near the middle as the row allows.
  useEffect(() => {
    const el = list.current;
    const tab = el?.querySelector<HTMLElement>('[aria-selected="true"]');
    if (!el || !tab) return;
    el.scrollLeft = Math.max(0, tab.offsetLeft - (el.clientWidth - tab.offsetWidth) / 2);
  }, [current]);

  // The chevrons follow the row's width and the numbers in it.
  useEffect(() => {
    const el = list.current;
    if (!el || typeof ResizeObserver !== "function") return;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => {
      observer.disconnect();
    };
  }, [measure, counts]);

  const scroll = (direction: 1 | -1) => {
    const el = list.current;
    el?.scrollBy({ left: direction * el.clientWidth * CHEVRON_STEP });
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const at = tabs.findIndex((t) => t.tab === current);
    const to =
      e.key === "ArrowRight"
        ? (at + 1) % tabs.length
        : e.key === "ArrowLeft"
          ? (at - 1 + tabs.length) % tabs.length
          : e.key === "Home"
            ? 0
            : e.key === "End"
              ? tabs.length - 1
              : -1;
    const next = tabs[to];
    if (!next) return;
    e.preventDefault();
    onSelect(next.tab);
    document.getElementById(`${idBase}-${next.tab}`)?.focus({ preventScroll: true });
  };

  return (
    <div className="mc-tabs">
      {more.before && (
        <button
          type="button"
          className="mc-tabs-chev before"
          aria-label="Earlier Tabs"
          tabIndex={-1}
          onClick={() => {
            scroll(-1);
          }}
        >
          <Icon name="chevronLeft" size="sm" />
        </button>
      )}
      <div
        className="mc-tabs-list"
        role="tablist"
        aria-label={label}
        ref={list}
        onScroll={measure}
        onKeyDown={onKeyDown}
      >
        {tabs.map((t) => {
          const count = counts[t.tab] ?? 0;
          return (
            <button
              key={t.tab}
              type="button"
              role="tab"
              className="mc-tab"
              id={`${idBase}-${t.tab}`}
              aria-selected={t.tab === current}
              aria-controls={`${idBase}-panel`}
              tabIndex={t.tab === current ? 0 : -1}
              onClick={() => {
                onSelect(t.tab);
              }}
            >
              {t.label}
              {count > 0 && (
                <span className="count">
                  <span className="visually-hidden">(</span>
                  {count}
                  <span className="visually-hidden">)</span>
                </span>
              )}
            </button>
          );
        })}
      </div>
      {more.after && (
        <button
          type="button"
          className="mc-tabs-chev after"
          aria-label="More Tabs"
          tabIndex={-1}
          onClick={() => {
            scroll(1);
          }}
        >
          <Icon name="chevronRight" size="sm" />
        </button>
      )}
    </div>
  );
}
