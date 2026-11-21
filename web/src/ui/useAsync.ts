import { useEffect, useState } from "react";

export type Async<T> =
  | { status: "loading"; previous?: T }
  | { status: "ready"; value: T }
  | { status: "error"; error: string };

/**
 * Runs `load` and tracks its result. Pass a memoised function (`useCallback`); a new
 * function starts a new load. While it runs, the last successful value is kept in
 * `previous` so lists do not flash empty.
 */
export function useAsync<T>(load: () => Promise<T>): Async<T> {
  const [settled, setSettled] = useState<{ load: () => Promise<T>; result: Async<T> } | null>(null);

  useEffect(() => {
    let cancelled = false;
    load().then(
      (value) => {
        if (!cancelled) setSettled({ load, result: { status: "ready", value } });
      },
      (err: unknown) => {
        if (!cancelled) {
          const error = err instanceof Error ? err.message : String(err);
          setSettled({ load, result: { status: "error", error } });
        }
      },
    );
    return () => {
      cancelled = true;
    };
  }, [load]);

  if (settled?.load === load) return settled.result;
  if (settled?.result.status === "ready")
    return { status: "loading", previous: settled.result.value };
  return { status: "loading" };
}

/** The current value, or the previous one while reloading. */
export function asyncValue<T>(state: Async<T>): T | undefined {
  if (state.status === "ready") return state.value;
  if (state.status === "loading") return state.previous;
  return undefined;
}
