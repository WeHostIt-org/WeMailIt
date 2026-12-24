import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";

import { Icon } from "../ui/Icon.tsx";

/** `alert`: only part of it was done (the toast shows the alert icon, not the tick). */
export type ToastTone = "ok" | "alert";

/** A short message at the bottom of the page; it goes away after 8 seconds. */
/** A button in the toast ("Open Mail"). */
export interface ToastAction {
  label: string;
  run: () => void;
}

export function useToast(): {
  show: (message: string, tone?: ToastTone, action?: ToastAction) => void;
  toast: ReactNode;
} {
  const [message, setMessage] = useState<{
    text: string;
    tone: ToastTone;
    action?: ToastAction | undefined;
  } | null>(null);
  const timer = useRef<number | undefined>(undefined);

  useEffect(
    () => () => {
      window.clearTimeout(timer.current);
    },
    [],
  );

  const show = useCallback((text: string, tone: ToastTone = "ok", action?: ToastAction) => {
    window.clearTimeout(timer.current);
    setMessage({ text, tone, action });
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
          {message.action && (
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                const run = message.action?.run;
                setMessage(null);
                run?.();
              }}
            >
              {message.action.label}
            </button>
          )}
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
