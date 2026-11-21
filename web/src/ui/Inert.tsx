import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
  type MouseEvent,
} from "react";

import { inertProps, NOT_AVAILABLE, NOT_AVAILABLE_ID } from "./inertProps.ts";

const swallow = (event: MouseEvent) => {
  event.preventDefault();
};

interface InertButtonProps {
  /** Accessible name; also the tooltip heading. */
  label: string;
  className: string;
  children: ReactNode;
  /** For toggle buttons that show a state (for example Flag). */
  pressed?: boolean;
  /** Extra shortcut shown in the tooltip, for example "E". */
  shortcut?: string;
}

/**
 * A button for a feature that is not built yet. It stays focusable so keyboard and
 * screen reader users can find it, is marked `aria-disabled`, does nothing when
 * pressed and shows "Not Available Yet" on hover and focus.
 */
export function InertButton({ label, className, children, pressed, shortcut }: InertButtonProps) {
  return (
    <button
      type="button"
      className={className}
      aria-label={label}
      {...(pressed === undefined ? {} : { "aria-pressed": pressed })}
      {...inertProps(shortcut ? `${label} (${shortcut})` : label)}
      onClick={swallow}
    >
      {children}
    </button>
  );
}

interface TipState {
  text: string;
  rect: DOMRect;
}

/** Hidden description every inert control points to, for screen readers. */
export function NotAvailableDescription() {
  return (
    <span id={NOT_AVAILABLE_ID} hidden>
      {NOT_AVAILABLE}
    </span>
  );
}

/**
 * One shared tooltip for inert controls. Listens on the document so it also works for
 * controls inside clipped toolbars, and positions itself with fixed coordinates, the
 * only inline style in the app (CSSOM, allowed by the strict CSP).
 */
export function InertTooltip() {
  const [tip, setTip] = useState<TipState | null>(null);
  const ref = useRef<HTMLDivElement>(null);

  const show = useCallback((target: EventTarget | null) => {
    const el = target instanceof Element ? target.closest<HTMLElement>("[data-inert]") : null;
    if (!el) {
      setTip(null);
      return;
    }
    setTip({ text: el.dataset.inert ?? "", rect: el.getBoundingClientRect() });
  }, []);

  useEffect(() => {
    const onOver = (e: Event) => {
      show(e.target);
    };
    const hide = () => {
      setTip(null);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") hide();
    };
    document.addEventListener("pointerover", onOver);
    document.addEventListener("focusin", onOver);
    document.addEventListener("click", onOver);
    document.addEventListener("focusout", hide);
    document.addEventListener("keydown", onKey);
    window.addEventListener("scroll", hide, true);
    return () => {
      document.removeEventListener("pointerover", onOver);
      document.removeEventListener("focusin", onOver);
      document.removeEventListener("click", onOver);
      document.removeEventListener("focusout", hide);
      document.removeEventListener("keydown", onKey);
      window.removeEventListener("scroll", hide, true);
    };
  }, [show]);

  // Place below the control (above when there is no room), clamped to the window.
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el || !tip) return;
    const gap = 6;
    const margin = 8;
    const { width, height } = el.getBoundingClientRect();
    const centre = tip.rect.left + tip.rect.width / 2;
    const left = Math.min(Math.max(margin, centre - width / 2), window.innerWidth - width - margin);
    const below = tip.rect.bottom + gap;
    const top = below + height > window.innerHeight ? tip.rect.top - gap - height : below;
    el.style.left = `${String(Math.round(left))}px`;
    el.style.top = `${String(Math.round(top))}px`;
  }, [tip]);

  if (!tip) return null;
  return (
    <div ref={ref} className="inert-tooltip" aria-hidden="true">
      <span className="inert-tooltip__label">{tip.text}</span>
      <span>{NOT_AVAILABLE}</span>
    </div>
  );
}
