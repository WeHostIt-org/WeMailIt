import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
  type MouseEvent,
} from "react";

import { inertProps, NOT_AVAILABLE, NOT_AVAILABLE_ID, TOUCH_TIP_MS } from "./inertProps.ts";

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
  /** The line under the name: "Not Available Yet", or why a greyed control cannot run. */
  detail: string;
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
 *
 * A touch screen has no hover: a tap on an inert control, or on a greyed control that
 * says why in its title (`aria-disabled` with a `title`, such as Move To with
 * conversations of two accounts), shows the explanation for a few seconds and reads it
 * out (design/mockups/phone-layout.html, "Breakpoints And Touch").
 */
export function InertTooltip() {
  const [tip, setTip] = useState<TipState | null>(null);
  const [said, setSaid] = useState("");
  const ref = useRef<HTMLDivElement>(null);
  const pointer = useRef("mouse");
  const timer = useRef<number | null>(null);

  const stopTimer = useCallback(() => {
    if (timer.current !== null) window.clearTimeout(timer.current);
    timer.current = null;
  }, []);

  const show = useCallback(
    (target: EventTarget | null, tap = false) => {
      const touch = tap && pointer.current !== "mouse";
      const el = target instanceof Element ? target.closest<HTMLElement>("[data-inert]") : null;
      const greyed =
        !el && touch && target instanceof Element
          ? target.closest<HTMLElement>('[aria-disabled="true"][title]')
          : null;
      const source = el ?? greyed;
      if (!source) {
        // A finger's tap elsewhere leaves a touch explanation to its timer.
        if (timer.current === null) setTip(null);
        return;
      }
      const next: TipState = {
        text: el
          ? (el.dataset.inert ?? "")
          : (source.getAttribute("aria-label") ?? source.textContent.trim()),
        detail: el ? NOT_AVAILABLE : (source.getAttribute("title") ?? ""),
        rect: source.getBoundingClientRect(),
      };
      setTip(next);
      if (!touch) return;
      stopTimer();
      setSaid(next.text ? `${next.text}: ${next.detail}` : next.detail);
      timer.current = window.setTimeout(() => {
        timer.current = null;
        setTip(null);
        setSaid("");
      }, TOUCH_TIP_MS);
    },
    [stopTimer],
  );

  useEffect(() => {
    const onOver = (e: Event) => {
      if (timer.current === null) show(e.target);
    };
    const onFocus = (e: Event) => {
      if (timer.current === null) show(e.target);
    };
    const onClick = (e: Event) => {
      show(e.target, true);
    };
    const onDown = (e: PointerEvent) => {
      pointer.current = e.pointerType || "mouse";
    };
    const hide = () => {
      if (timer.current !== null) return;
      setTip(null);
    };
    const onKey = (e: KeyboardEvent) => {
      pointer.current = "mouse";
      if (e.key === "Escape") {
        stopTimer();
        setTip(null);
        setSaid("");
      }
    };
    document.addEventListener("pointerdown", onDown, true);
    document.addEventListener("pointerover", onOver);
    document.addEventListener("focusin", onFocus);
    document.addEventListener("click", onClick);
    document.addEventListener("focusout", hide);
    document.addEventListener("keydown", onKey);
    window.addEventListener("scroll", hide, true);
    return () => {
      document.removeEventListener("pointerdown", onDown, true);
      document.removeEventListener("pointerover", onOver);
      document.removeEventListener("focusin", onFocus);
      document.removeEventListener("click", onClick);
      document.removeEventListener("focusout", hide);
      document.removeEventListener("keydown", onKey);
      window.removeEventListener("scroll", hide, true);
      stopTimer();
    };
  }, [show, stopTimer]);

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

  return (
    <>
      {/* A touch explanation is read out (a plain live region, so it is not one more
          "status" on the page). */}
      <div className="visually-hidden" aria-live="polite" aria-atomic="true">
        {said}
      </div>
      {tip && (
        <div ref={ref} className="inert-tooltip" aria-hidden="true">
          {tip.text && <span className="inert-tooltip__label">{tip.text}</span>}
          <span>{tip.detail}</span>
        </div>
      )}
    </>
  );
}
