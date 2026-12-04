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

/** What the live region reads out for a note; nothing while it is under way. */
function noteSpoken(note: MailNote): string {
  if (note.kind === "busy") return "";
  return note.text ? `${note.title} ${note.text}` : note.title;
}

/**
 * The note: the draft note's look (`.toast`), bottom centre on a desktop and full width
 * above the New Message button on a phone. It stays `ms`, longer while the pointer or the
 * keyboard focus is on one of its buttons; on a phone its time starts again when the screen
 * comes back from the background. It never takes the focus by itself.
 *
 * Its words are read out through a live region that is there, empty, before they are put
 * in it (a region that appears together with its text is not read by every screen reader).
 * It stays mounted from one note to the next, so the focus held in it and the live region
 * carry over.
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
  // Held for one note only: a new note (an Undo's, say) starts its own time even when the
  // focus was in the note it replaces and never left (M2).
  const [heldFor, setHeldFor] = useState<number | null>(null);
  const held = heldFor === note.id;
  const setHeld = (on: boolean) => {
    setHeldFor(on ? note.id : null);
  };
  // Counted up to start the time again (back from the background).
  const [restarts, setRestarts] = useState(0);
  const cameFrom = useRef<HTMLElement | null>(null);
  const box = useRef<HTMLDivElement>(null);
  // The live region is rendered empty and filled afterwards, so it is in the page before
  // its words change (L4). React leaves its contents to this effect.
  const spoken = noteSpoken(note);
  const region = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    if (region.current) region.current.textContent = spoken;
  }, [spoken]);

  useEffect(() => {
    if (note.ms === null || held) return;
    const timer = setTimeout(() => {
      // Gone with the focus in it: the focus goes back to where it was before the note.
      const to = cameFrom.current;
      const inside = box.current?.contains(document.activeElement) ?? false;
      onDismiss();
      if (inside && to?.isConnected) to.focus();
    }, note.ms);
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
      ref={box}
      className={["toast", "mail-note", note.kind, phone ? "phone" : ""].filter(Boolean).join(" ")}
      // Holds the focus while Undo is under way, once its button has gone (M2); the
      // restored rows take it when they are listed.
      tabIndex={-1}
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
        // Only a button of the note keeps it; the note itself holding the focus does not.
        setHeld(e.target !== e.currentTarget);
      }}
      onBlur={(e) => {
        const next = e.relatedTarget;
        if (!(next instanceof Node && e.currentTarget.contains(next))) setHeld(false);
      }}
    >
      <span className="visually-hidden" role="status" ref={region} />
      <Icon name={ICON[note.kind]} />
      <div>
        {/* Read out through the live region above; not twice. */}
        <strong aria-hidden="true">{note.title}</strong>
        {note.text && <p aria-hidden="true">{note.text}</p>}
        {(undo !== undefined || note.open) && (
          <div className="acts">
            {undo !== undefined && (
              <button
                type="button"
                className="btn btn-ghost btn-sm btn-undo"
                aria-label={`Undo: ${undo}`}
                aria-keyshortcuts="Z Control+Z"
                title="Undo (Z)"
                onClick={(e) => {
                  // The button goes once Undo starts: the focus stays in the note
                  // instead of dropping to the page (M2).
                  if (document.activeElement === e.currentTarget) box.current?.focus();
                  onUndo();
                }}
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
