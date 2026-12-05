import {
  useId,
  useLayoutEffect,
  useRef,
  type KeyboardEvent,
  type PointerEvent,
  type ReactNode,
  type RefObject,
} from "react";
import { createPortal } from "react-dom";

import { useBackStep } from "../layout/hooks.ts";
import { Icon } from "./Icon.tsx";

const FOCUSABLE =
  'button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), a[href], [tabindex]:not([tabindex="-1"])';

/** A swipe down on the handle this far closes the sheet. */
export const SWIPE_CLOSE_PX = 56;

interface SheetProps {
  /** The heading, also the dialog's name. */
  title: string;
  /** A line under the heading ("Inbox · dana@example.com"). */
  subtitle?: string | undefined;
  /** Escape, Back, a tap on the dimmed screen, X, or a swipe down on the handle. */
  onClose: () => void;
  /** `alertdialog` for a question that needs an answer. */
  role?: "dialog" | "alertdialog";
  /** Shows a Close (X) button in the head. */
  closeButton?: boolean;
  /** Shows a Done button in the head instead (a sheet whose taps take effect at once). */
  doneButton?: boolean;
  /** Grows to the full height (above the keyboard), as Move To does while typing. */
  full?: boolean;
  /** Where the focus goes when it opens; defaults to the first control. */
  initialFocus?: "first" | "title";
  /** Gives the focus back to where it was when the sheet closes (default). */
  returnFocus?: boolean;
  /** Where the focus goes back to instead (the sheet opened from another sheet). */
  returnFocusTo?: RefObject<HTMLElement | null> | undefined;
  /** Extra class for the panel. */
  className?: string;
  /** Id of an element that describes the sheet (a question's text). */
  describedBy?: string;
  children: ReactNode;
}

/**
 * A sheet from the bottom of the screen (design/mockups/phone-layout.html): a modal
 * dialog over a dimmed screen. The focus moves into it and back when it closes, Tab stays
 * inside, and Escape, the phone's Back, a tap on the dimmed screen or a swipe down on the
 * handle close it. Unlike the desktop's floating panels it stays open when the window is
 * resized, which on a phone happens whenever the keyboard opens or closes.
 */
export function Sheet({
  title,
  subtitle,
  onClose,
  role = "dialog",
  closeButton = false,
  doneButton = false,
  full = false,
  initialFocus = "first",
  returnFocus = true,
  returnFocusTo,
  className,
  describedBy,
  children,
}: SheetProps) {
  const id = useId();
  const titleId = `${id}-title`;
  const panel = useRef<HTMLDivElement>(null);
  const closeRef = useRef(onClose);
  useLayoutEffect(() => {
    closeRef.current = onClose;
  });
  useBackStep(true, () => {
    closeRef.current();
  });

  const returnRef = useRef(returnFocus);
  useLayoutEffect(() => {
    returnRef.current = returnFocus;
  });
  useLayoutEffect(() => {
    const before =
      returnFocusTo?.current ??
      (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    const box = panel.current;
    const target =
      initialFocus === "title"
        ? document.getElementById(titleId)
        : (box?.querySelector<HTMLElement>("[data-autofocus]") ??
          box?.querySelector<HTMLElement>(".sheet-body button:not(:disabled)") ??
          box?.querySelector<HTMLElement>(FOCUSABLE) ??
          document.getElementById(titleId));
    target?.focus();
    return () => {
      if (returnRef.current && before?.isConnected) before.focus();
    };
    // Only when the sheet opens.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    // Keys meant for the sheet never reach the mail window's shortcuts.
    e.stopPropagation();
    if (e.key === "Escape") {
      e.preventDefault();
      closeRef.current();
      return;
    }
    if (e.key !== "Tab") return;
    const focusable = Array.from(e.currentTarget.querySelectorAll<HTMLElement>(FOCUSABLE));
    if (focusable.length === 0) return;
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (e.shiftKey && document.activeElement === first) {
      e.preventDefault();
      last?.focus();
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault();
      first?.focus();
    }
  };

  // A swipe down on the handle: the sheet follows the finger and closes past the line.
  const drag = useRef<{ y: number; id: number } | null>(null);
  const onHandleDown = (e: PointerEvent<HTMLDivElement>) => {
    drag.current = { y: e.clientY, id: e.pointerId };
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch {
      // Without pointer capture (older browsers) the swipe still works on the handle.
    }
  };
  const onHandleMove = (e: PointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d || d.id !== e.pointerId) return;
    const dy = Math.max(0, e.clientY - d.y);
    panel.current?.style.setProperty("--sheet-drag", `${String(Math.round(dy))}px`);
  };
  const onHandleUp = (e: PointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    drag.current = null;
    panel.current?.style.removeProperty("--sheet-drag");
    if (d && e.clientY - d.y >= SWIPE_CLOSE_PX) closeRef.current();
  };

  return createPortal(
    <div className="sheet-layer">
      <div
        className="sheet-scrim"
        aria-hidden="true"
        onClick={() => {
          closeRef.current();
        }}
      />
      <div
        ref={panel}
        className={["sheet", full ? "sheet--full" : "", className ?? ""].filter(Boolean).join(" ")}
        role={role}
        aria-modal="true"
        aria-labelledby={titleId}
        {...(describedBy ? { "aria-describedby": describedBy } : {})}
        onKeyDown={onKeyDown}
      >
        <div
          className="sheet-handle"
          aria-hidden="true"
          onPointerDown={onHandleDown}
          onPointerMove={onHandleMove}
          onPointerUp={onHandleUp}
          onPointerCancel={onHandleUp}
        >
          <span />
        </div>
        <div className="sheet-head">
          <div className="sheet-titles">
            <h2 id={titleId} className="sheet-title" tabIndex={-1}>
              {title}
            </h2>
            {subtitle && <span className="sheet-sub">{subtitle}</span>}
          </div>
          {doneButton ? (
            <button
              type="button"
              className="btn btn-ghost sheet-done"
              onClick={() => {
                closeRef.current();
              }}
            >
              Done
            </button>
          ) : (
            closeButton && (
              <button
                type="button"
                className="icon-btn sheet-close"
                aria-label="Close"
                onClick={() => {
                  closeRef.current();
                }}
              >
                <Icon name="x" size="lg" />
              </button>
            )
          )}
        </div>
        <div className="sheet-body">{children}</div>
      </div>
    </div>,
    document.body,
  );
}

/** One row of a sheet's list: an action with its icon. */
export function SheetItem({
  icon,
  label,
  hint,
  danger = false,
  disabled = false,
  blocked,
  onClick,
  ...rest
}: {
  icon: Parameters<typeof Icon>[0]["name"];
  label: string;
  /** Shown at the right ("Not Available Yet"). */
  hint?: string | undefined;
  danger?: boolean;
  /** Greyed and not focusable (the action cannot run at all). */
  disabled?: boolean;
  /** Greyed but focusable, with the reason shown on a tap (`aria-disabled`). */
  blocked?: string | null | undefined;
  onClick?: (() => void) | undefined;
  "data-inert"?: string;
  "aria-describedby"?: string;
}) {
  const reasonId = useId();
  const inert = rest["data-inert"] !== undefined;
  return (
    <button
      type="button"
      className={danger ? "sheet-item danger" : "sheet-item"}
      disabled={disabled}
      {...(blocked || inert ? { "aria-disabled": true as const } : {})}
      {...(blocked ? { title: blocked, "aria-describedby": reasonId } : {})}
      {...rest}
      onClick={(e) => {
        if (blocked || inert) {
          e.preventDefault();
          return;
        }
        onClick?.();
      }}
    >
      <Icon name={icon} size="lg" />
      <span className="sheet-item__label">{label}</span>
      {hint && <span className="sheet-item__hint">{hint}</span>}
      {blocked && (
        <span id={reasonId} hidden>
          {blocked}
        </span>
      )}
    </button>
  );
}
