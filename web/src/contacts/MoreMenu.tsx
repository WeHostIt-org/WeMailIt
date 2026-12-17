import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";

import { Icon } from "../ui/Icon.tsx";
import { Sheet, SheetItem } from "../ui/Sheet.tsx";

export interface MoreItem {
  icon: Parameters<typeof Icon>[0]["name"];
  label: string;
  onSelect: () => void;
  danger?: boolean;
  /** Greyed, with the reason as its title. */
  disabled?: string | null | undefined;
  /** A line above it. */
  separated?: boolean;
}

/**
 * The "…" button of the card and the list: a menu under it on a computer (arrow keys,
 * Escape, a click elsewhere closes it), a sheet on a phone.
 */
export function MoreMenu({
  label,
  items,
  phone,
  icon = "more",
}: {
  label: string;
  items: MoreItem[];
  phone: boolean;
  /** The button's icon ("…" when not said; "+" for an Add menu). */
  icon?: Parameters<typeof Icon>[0]["name"];
}) {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const id = useId();

  useEffect(() => {
    if (!open || phone) return;
    menu.current?.querySelector<HTMLElement>('[role="menuitem"]:not(:disabled)')?.focus();
    const outside = (e: PointerEvent) => {
      const t = e.target;
      if (t instanceof Node && !menu.current?.contains(t) && !button.current?.contains(t))
        setOpen(false);
    };
    document.addEventListener("pointerdown", outside);
    return () => {
      document.removeEventListener("pointerdown", outside);
    };
  }, [open, phone]);

  const close = () => {
    setOpen(false);
    button.current?.focus();
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const list = Array.from(
      menu.current?.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled)') ?? [],
    );
    const at = list.indexOf(document.activeElement as HTMLElement);
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      close();
    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const step = e.key === "ArrowDown" ? 1 : -1;
      list[(at + step + list.length) % list.length]?.focus();
    } else if (e.key === "Home" || e.key === "End") {
      e.preventDefault();
      (e.key === "Home" ? list[0] : list[list.length - 1])?.focus();
    } else if (e.key === "Tab") {
      setOpen(false);
    }
  };

  return (
    <span className="menu-wrap">
      <button
        ref={button}
        type="button"
        className={phone ? "icon-btn tap" : "icon-btn"}
        aria-haspopup={phone ? "dialog" : "menu"}
        aria-expanded={open}
        aria-controls={open && !phone ? id : undefined}
        aria-label={label}
        title={label}
        onClick={() => {
          setOpen((o) => !o);
        }}
      >
        <Icon name={icon} size={phone ? "lg" : "md"} />
      </button>
      {open && !phone && (
        <div
          ref={menu}
          id={id}
          className="menu c-menu"
          role="menu"
          aria-label={label}
          onKeyDown={onKeyDown}
        >
          {items.map((it) => (
            <div key={it.label} className="c-menu-group">
              {it.separated && <div className="menu-sep" role="separator" />}
              <button
                type="button"
                role="menuitem"
                className={it.danger ? "menu-item c-danger" : "menu-item"}
                disabled={!!it.disabled}
                title={it.disabled ?? undefined}
                onClick={() => {
                  setOpen(false);
                  it.onSelect();
                }}
              >
                <Icon name={it.icon} />
                <span className="menu-item__label">{it.label}</span>
              </button>
            </div>
          ))}
        </div>
      )}
      {open && phone && (
        <Sheet
          title={label}
          onClose={() => {
            setOpen(false);
          }}
        >
          <div className="sheet-list">
            {items.map((it) => (
              <SheetItem
                key={it.label}
                icon={it.icon}
                label={it.label}
                danger={it.danger ?? false}
                blocked={it.disabled}
                onClick={() => {
                  setOpen(false);
                  it.onSelect();
                }}
              />
            ))}
          </div>
        </Sheet>
      )}
    </span>
  );
}
