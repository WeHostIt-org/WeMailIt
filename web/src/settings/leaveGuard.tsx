/**
 * Leaving a Settings page that holds unsaved changes (Settings → Filters' rule editor,
 * Settings → Vacation Reply): the Settings navigation and Back To Mail ask first, with the
 * page's own Discard question. The page tells the guard whether it holds changes
 * (`onDirtyChange`, with its question); the frame passes every way out through `guard`.
 */

import { useRef, useState, type ReactNode } from "react";

import { DiscardDialog } from "./FilterDialogs.tsx";

export interface LeaveGuard {
  /** For the page: whether it holds unsaved changes now, and the question to ask. */
  onDirtyChange: (dirty: boolean, question?: string) => void;
  /** Runs `go` at once, or after Discard Changes when the page holds changes. */
  guard: (go: () => void) => void;
  /** The Discard question while it is asked. */
  dialog: ReactNode;
}

export function useLeaveGuard(): LeaveGuard {
  const dirty = useRef(false);
  const question = useRef<string | undefined>(undefined);
  const [pending, setPending] = useState<{ go: () => void; title: string | undefined } | null>(
    null,
  );
  const onDirtyChange = (d: boolean, q?: string) => {
    dirty.current = d;
    question.current = q;
  };
  const guard = (go: () => void) => {
    if (dirty.current) setPending({ go, title: question.current });
    else go();
  };
  const dialog = pending ? (
    <DiscardDialog
      title={pending.title}
      onKeep={() => {
        setPending(null);
      }}
      onDiscard={() => {
        setPending(null);
        dirty.current = false;
        pending.go();
      }}
    />
  ) : null;
  return { onDirtyChange, guard, dialog };
}
