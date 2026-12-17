/**
 * Reading from Mailcow for a section: on open and on Refresh only (decision 13). Never
 * writes anything.
 */

import { useCallback, useEffect, useState } from "react";

import type { MailcowFailure, MailcowResult } from "../../api/mailcow.ts";
import type { Section } from "./shared.tsx";

/** Reads `load` when the section opens and on Refresh. */
export function useRead<T>(
  section: Section,
  load: () => Promise<MailcowResult<T>>,
  deps: readonly unknown[] = [],
): {
  data: T | null;
  failure: MailcowFailure | null;
  loading: boolean;
  reload: () => void;
  set: (value: T) => void;
} {
  const [data, setData] = useState<T | null>(null);
  const [failure, setFailure] = useState<MailcowFailure | null>(null);
  const [again, setAgain] = useState(0);
  const { noteFailure, noteAnswer, revision } = section;
  /** Which read is wanted, and which one last answered: loading while they differ. */
  const wanted = JSON.stringify([revision, again, ...deps]);
  const [answered, setAnswered] = useState<string | null>(null);
  const loading = answered !== wanted;

  useEffect(() => {
    let cancelled = false;
    void load().then((r) => {
      if (cancelled) return;
      setAnswered(wanted);
      if (r.kind === "ok") {
        setData(r.value);
        setFailure(null);
        noteAnswer();
      } else if (r.kind === "failed") {
        setFailure(r.failure);
        noteFailure(r.failure);
      }
    });
    return () => {
      cancelled = true;
    };
    // `load` is a new function each render; `wanted` says when to read again.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [wanted]);

  const reload = useCallback(() => {
    setAgain((n) => n + 1);
  }, []);
  return { data, failure, loading, reload, set: setData };
}
