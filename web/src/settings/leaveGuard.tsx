/**
 * Leaving a Settings page that holds unsaved changes (Settings → Filters' rule editor):
 * the Settings navigation and Back To Mail ask first, with the editor's own Discard
 * question. The page tells the guard whether it holds changes (`onDirtyChange`); the
 * frame passes every way out through `guard`.
 */

import { useRef, useState, type ReactNode } from "react";

import { DiscardDialog } from "./FilterDialogs.tsx";

export interface LeaveGuard {
  /** For the page: whether it holds unsaved changes now. */
  onDirtyChange: (dirty: boolean) => void;
  /** Runs `go` at once, or after Discard Changes when the page holds changes. */
  guard: (go: () => void) => void;
  /** The Discard question while it is asked. */
  dialog: ReactNode;
}

export function useLeaveGuard(): LeaveGuard {
  const dirty = useRef(false);
  const [pending, setPending] = useState<{ go: () => void } | null>(null);
  const onDirtyChange = (d: boolean) => {
    dirty.current = d;
  };
  const guard = (go: () => void) => {
    if (dirty.current) setPending({ go });
    else go();
  };
  const dialog = pending ? (
    <DiscardDialog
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
