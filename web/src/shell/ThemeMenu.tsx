import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";

import type { ThemePreference } from "../preferences/preferences.ts";
import { Icon, type IconName } from "../ui/Icon.tsx";

const OPTIONS: { value: ThemePreference; label: string; icon: IconName }[] = [
  { value: "system", label: "Follow System", icon: "monitor" },
  { value: "light", label: "Light", icon: "sun" },
  { value: "dark", label: "Dark", icon: "moon" },
];

interface ThemeMenuProps {
  theme: ThemePreference;
  onChange: (theme: ThemePreference) => void;
}

/** Icon button that opens a three-way theme menu (Follow System, Light, Dark). */
export function ThemeMenu({ theme, onChange }: ThemeMenuProps) {
  const [open, setOpen] = useState(false);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const itemRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const wrapRef = useRef<HTMLDivElement>(null);
  const menuId = useId();
  const current = OPTIONS.find((o) => o.value === theme) ?? OPTIONS[0];
  const currentIndex = Math.max(
    0,
    OPTIONS.findIndex((o) => o.value === theme),
  );

  // Focus the checked item when the menu opens.
  useEffect(() => {
    if (open) itemRefs.current[currentIndex]?.focus();
  }, [open, currentIndex]);

  // Close on a click outside.
  useEffect(() => {
    if (!open) return;
    const onDown = (e: PointerEvent) => {
      if (!wrapRef.current?.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", onDown);
    return () => {
      document.removeEventListener("pointerdown", onDown);
    };
  }, [open]);

  const close = (refocus: boolean) => {
    setOpen(false);
    if (refocus) buttonRef.current?.focus();
  };

  const onMenuKey = (e: KeyboardEvent<HTMLDivElement>) => {
    const index = itemRefs.current.findIndex((el) => el === document.activeElement);
    const move = (to: number) => {
      e.preventDefault();
      itemRefs.current[(to + OPTIONS.length) % OPTIONS.length]?.focus();
    };
    switch (e.key) {
      case "ArrowDown":
        move(index + 1);
        break;
      case "ArrowUp":
        move(index - 1);
        break;
      case "Home":
        move(0);
        break;
      case "End":
        move(OPTIONS.length - 1);
        break;
      case "Escape":
        e.preventDefault();
        close(true);
        break;
      case "Tab":
        close(false);
        break;
    }
  };

  const label = `Theme: ${current?.label ?? ""}`;

  return (
    <div className="menu-wrap" ref={wrapRef}>
      <button
        ref={buttonRef}
        type="button"
        className="icon-btn"
        aria-label={label}
        title={label}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? menuId : undefined}
        onClick={() => {
          setOpen((o) => !o);
        }}
        onKeyDown={(e) => {
          if (e.key === "ArrowDown" || e.key === "ArrowUp") {
            e.preventDefault();
            setOpen(true);
          }
        }}
      >
        <Icon name={current?.icon ?? "monitor"} />
      </button>
      {open && (
        <div className="menu" role="menu" id={menuId} aria-label="Theme" onKeyDown={onMenuKey}>
          {OPTIONS.map((o, i) => (
            <button
              key={o.value}
              ref={(el) => {
                itemRefs.current[i] = el;
              }}
              type="button"
              role="menuitemradio"
              aria-checked={o.value === theme}
              tabIndex={-1}
              className="menu-item"
              onClick={() => {
                onChange(o.value);
                close(true);
              }}
            >
              <Icon name={o.icon} />
              <span className="menu-item__label">{o.label}</span>
              {o.value === theme && <Icon name="check" size="sm" className="menu-item__check" />}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
