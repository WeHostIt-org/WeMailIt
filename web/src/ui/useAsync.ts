import { useEffect, useState } from "react";

export type Async<T> =
  | { status: "loading"; previous?: T }
  | { status: "ready"; value: T }
  | { status: "error"; error: string };

/**
 * Runs `load` and tracks its result. Pass a memoised function (`useCallback`); a new
 * function starts a new load. While it runs, the last successful value is kept in
 * `previous` so lists do not flash empty. A new `reload` value (a counter, a revision)
 * also starts a new load of the same function.
 */
export function useAsync<T>(load: () => Promise<T>, reload?: unknown): Async<T> {
  const [settled, setSettled] = useState<{
    load: () => Promise<T>;
    reload: unknown;
    result: Async<T>;
  } | null>(null);

  useEffect(() => {
    let cancelled = false;
    load().then(
      (value) => {
        if (!cancelled) setSettled({ load, reload, result: { status: "ready", value } });
      },
      (err: unknown) => {
        if (!cancelled) {
          const error = err instanceof Error ? err.message : String(err);
          setSettled({ load, reload, result: { status: "error", error } });
        }
      },
    );
    return () => {
      cancelled = true;
    };
  }, [load, reload]);

  if (settled?.load === load && Object.is(settled.reload, reload)) return settled.result;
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

const sameKey = (a: readonly unknown[], b: readonly unknown[]) =>
  a.length === b.length && a.every((v, i) => Object.is(v, b[i]));

/**
 * `state` for a view that is loaded again by itself (mail that synced in the background):
 * while a load for the same `key` runs or after it failed, the last value loaded for that
 * key stays shown and the failure is not shown (the next automatic load tries again). A
 * new key (another mail source after a pressed Sync, another list) shows its own loading
 * and its errors, as does the first load.
 */
export function useKeptValue<T>(
  state: Async<T>,
  key: readonly unknown[],
): { value: T | undefined; error: string | null } {
  const [good, setGood] = useState<{ key: readonly unknown[]; value: T } | null>(null);
  if (state.status === "ready" && (good?.value !== state.value || !sameKey(good.key, key)))
    setGood({ key, value: state.value });
  const kept = good && sameKey(good.key, key) ? good.value : undefined;
  if (state.status === "ready") return { value: state.value, error: null };
  if (kept !== undefined) return { value: kept, error: null };
  return {
    value: asyncValue(state),
    error: state.status === "error" ? state.error : null,
  };
}
