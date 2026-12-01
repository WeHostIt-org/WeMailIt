import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";

import { Icon } from "../ui/Icon.tsx";

/** `alert`: only part of it was done (the toast shows the alert icon, not the tick). */
export type ToastTone = "ok" | "alert";

/** A short message at the bottom of the page; it goes away after 8 seconds. */
export function useToast(): {
  show: (message: string, tone?: ToastTone) => void;
  toast: ReactNode;
} {
  const [message, setMessage] = useState<{ text: string; tone: ToastTone } | null>(null);
  const timer = useRef<number | undefined>(undefined);

  useEffect(
    () => () => {
      window.clearTimeout(timer.current);
    },
    [],
  );

  const show = useCallback((text: string, tone: ToastTone = "ok") => {
    window.clearTimeout(timer.current);
    setMessage({ text, tone });
    timer.current = window.setTimeout(() => {
      setMessage(null);
    }, 8000);
  }, []);

  const toast = (
    <div className="toast page-toast" role="status" aria-live="polite" hidden={message === null}>
      {message !== null && (
        <>
          <Icon name={message.tone === "alert" ? "alert" : "checkCircle"} />
          <span>{message.text}</span>
          <button
            type="button"
            className="icon-btn"
            aria-label="Dismiss"
            onClick={() => {
              setMessage(null);
            }}
          >
            <Icon name="x" size="sm" />
          </button>
        </>
      )}
    </div>
  );
  return { show, toast };
}
