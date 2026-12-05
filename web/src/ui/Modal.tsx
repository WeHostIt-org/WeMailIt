import { useEffect, useLayoutEffect, useRef, type KeyboardEvent, type ReactNode } from "react";

const FOCUSABLE =
  'button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), a[href], [tabindex]:not([tabindex="-1"])';

interface ModalProps {
  /** Id of the dialog's title (an element inside `children` with `tabIndex={-1}`). */
  titleId: string;
  /** Escape and Cancel. */
  onClose: () => void;
  wide?: boolean;
  /** `alertdialog` for a question that needs an answer. */
  role?: "dialog" | "alertdialog";
  /** An extra class on the dialog (for example a bottom sheet at phone width). */
  className?: string;
  /** Id of what describes the dialog (read when it opens). */
  describedBy?: string | undefined;
  children: ReactNode;
}

/**
 * A modal dialog on a scrim: focus moves to its title when it opens (or to an element
 * with `data-autofocus`), Tab stays inside, Escape closes it, and focus returns to where
 * it was when it closes.
 */
export function Modal({
  titleId,
  onClose,
  wide = false,
  role = "dialog",
  className,
  describedBy,
  children,
}: ModalProps) {
  const box = useRef<HTMLDivElement>(null);
  const closeRef = useRef(onClose);
  useEffect(() => {
    closeRef.current = onClose;
  });

  useLayoutEffect(() => {
    const before = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const target =
      box.current?.querySelector<HTMLElement>("[data-autofocus]") ??
      document.getElementById(titleId);
    target?.focus();
    return () => {
      if (before?.isConnected) before.focus();
    };
  }, [titleId]);

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      closeRef.current();
      return;
    }
    if (e.key !== "Tab") return;
    const focusable = Array.from(e.currentTarget.querySelectorAll<HTMLElement>(FOCUSABLE));
    if (focusable.length === 0) return;
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (
      e.shiftKey &&
      (document.activeElement === first || !box.current?.contains(document.activeElement))
    ) {
      e.preventDefault();
      last?.focus();
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault();
      first?.focus();
    }
  };

  return (
    <div className="scrim">
      <div
        ref={box}
        className={["dialog", wide ? "wide" : "", className ?? ""].filter(Boolean).join(" ")}
        role={role}
        aria-modal="true"
        aria-labelledby={titleId}
        {...(describedBy ? { "aria-describedby": describedBy } : {})}
        onKeyDown={onKeyDown}
      >
        {children}
      </div>
    </div>
  );
}
