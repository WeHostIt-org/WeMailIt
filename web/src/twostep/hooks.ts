import { useCallback, useEffect, useRef, useState, type Ref } from "react";

/** Moves focus to an element when `key` changes (and on mount): a new step's heading. */
export function useFocusOn<T extends HTMLElement>(key: unknown): Ref<T> {
  const ref = useRef<T>(null);
  useEffect(() => {
    ref.current?.focus();
  }, [key]);
  return ref;
}

/**
 * A lock after too many wrong codes: `[secondsLeft, lock]`. `secondsLeft` is null when not
 * locked and counts down once a second.
 */
export function useLock(): [number | null, (seconds: number) => void] {
  const [left, setLeft] = useState<{ seconds: number } | null>(null);
  const until = useRef(0);

  useEffect(() => {
    if (left === null) return;
    const timer = window.setTimeout(() => {
      const rest = Math.ceil((until.current - Date.now()) / 1000);
      setLeft(rest > 0 ? { seconds: rest } : null);
    }, 1000);
    return () => {
      window.clearTimeout(timer);
    };
  }, [left]);

  const lock = useCallback((seconds: number) => {
    until.current = Date.now() + seconds * 1000;
    setLeft({ seconds: Math.max(1, Math.ceil(seconds)) });
  }, []);

  return [left === null ? null : left.seconds, lock];
}
