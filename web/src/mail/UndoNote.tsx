import { useEffect, useRef, useState } from "react";

import { Icon, type IconName } from "../ui/Icon.tsx";

/** How long the note stays after a change (D2), and after an Undo that worked. */
export const NOTE_MS = 10_000;
export const UNDONE_MS = 4_000;

/** The note at the bottom of the mail window after a change (D1 to D3, D8, D13). */
export interface MailNote {
  /** A new number for each note, so a new note starts its own time. */
  id: number;
  /** `busy`: under way (no Dismiss, not read out); `warn`: no Undo; `err`: an Undo failed. */
  kind: "busy" | "done" | "warn" | "err";
  title: string;
  text?: string;
  /** Undo's spoken name after "Undo: " ("Move 3 Conversations Back To Inbox"). */
  undo?: string;
  /** Open the folder the mail is in now. */
  open?: { name: string; folderId: string };
  /** How long it stays; null while busy (until the answer replaces it). */
  ms: number | null;
}

const ICON: Record<MailNote["kind"], IconName> = {
  busy: "loader",
  done: "checkCircle",
  warn: "alert",
  err: "alert",
};

/**
 * The note: the draft note's look (`.toast`), bottom centre on a desktop and full width
 * above the New Message button on a phone. It stays `ms`, longer while the pointer or the
 * keyboard focus is on it; on a phone its time starts again when the screen comes back
 * from the background. It never takes the focus by itself.
 */
export function UndoNote({
  note,
  canUndo,
  phone,
  onUndo,
  onOpen,
  onDismiss,
}: {
  note: MailNote;
  /** The change can still be undone (a newer one replaces it). */
  canUndo: boolean;
  phone: boolean;
  onUndo: () => void;
  onOpen: (folderId: string) => void;
  onDismiss: () => void;
}) {
  const [held, setHeld] = useState(false);
  // Counted up to start the time again (back from the background).
  const [restarts, setRestarts] = useState(0);
  const cameFrom = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (note.ms === null || held) return;
    const timer = setTimeout(onDismiss, note.ms);
    return () => {
      clearTimeout(timer);
    };
  }, [note.id, note.ms, held, restarts, onDismiss]);

  useEffect(() => {
    const back = () => {
      if (document.visibilityState === "visible") setRestarts((n) => n + 1);
    };
    document.addEventListener("visibilitychange", back);
    return () => {
      document.removeEventListener("visibilitychange", back);
    };
  }, []);

  const busy = note.kind === "busy";
  const undo = canUndo ? note.undo : undefined;
  const dismiss = () => {
    const to = cameFrom.current;
    onDismiss();
    // The focus goes back to where it was before the note.
    if (to?.isConnected) to.focus();
  };
  return (
    <div
      className={["toast", "mail-note", note.kind, phone ? "phone" : ""].filter(Boolean).join(" ")}
      {...(busy ? { "aria-hidden": true } : { role: "status" })}
      data-note={note.kind}
      onPointerEnter={(e) => {
        // A touch has no hover: on a phone the note is not kept by a touch.
        if (e.pointerType !== "touch") setHeld(true);
      }}
      onPointerLeave={(e) => {
        if (!e.currentTarget.contains(document.activeElement)) setHeld(false);
      }}
      onFocus={(e) => {
        const from = e.relatedTarget;
        if (from instanceof HTMLElement && !e.currentTarget.contains(from)) cameFrom.current = from;
        setHeld(true);
      }}
      onBlur={(e) => {
        const next = e.relatedTarget;
        if (!(next instanceof Node && e.currentTarget.contains(next))) setHeld(false);
      }}
    >
      <Icon name={ICON[note.kind]} />
      <div>
        <strong>{note.title}</strong>
        {note.text && <p>{note.text}</p>}
        {(undo !== undefined || note.open) && (
          <div className="acts">
            {undo !== undefined && (
              <button
                type="button"
                className="btn btn-ghost btn-sm btn-undo"
                aria-label={`Undo: ${undo}`}
                aria-keyshortcuts="Z Control+Z"
                title="Undo (Z)"
                onClick={onUndo}
              >
                <Icon name="undo" size="sm" />
                Undo
              </button>
            )}
            {note.open && (
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                onClick={() => {
                  if (note.open) onOpen(note.open.folderId);
                }}
              >
                Open {note.open.name}
              </button>
            )}
          </div>
        )}
      </div>
      {busy ? (
        <span />
      ) : (
        <button
          type="button"
          className="icon-btn close"
          aria-label="Dismiss"
          title="Dismiss"
          onClick={dismiss}
        >
          <Icon name="x" size="sm" />
        </button>
      )}
    </div>
  );
}
