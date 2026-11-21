import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";

import { Icon } from "../ui/Icon.tsx";

/** A short message at the bottom of the page; it goes away after 8 seconds. */
export function useToast(): { show: (message: string) => void; toast: ReactNode } {
  const [message, setMessage] = useState<string | null>(null);
  const timer = useRef<number | undefined>(undefined);

  useEffect(
    () => () => {
      window.clearTimeout(timer.current);
    },
    [],
  );

  const show = useCallback((text: string) => {
    window.clearTimeout(timer.current);
    setMessage(text);
    timer.current = window.setTimeout(() => {
      setMessage(null);
    }, 8000);
  }, []);

  const toast = (
    <div className="toast page-toast" role="status" aria-live="polite" hidden={message === null}>
      {message !== null && (
        <>
          <Icon name="checkCircle" />
          <span>{message}</span>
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
