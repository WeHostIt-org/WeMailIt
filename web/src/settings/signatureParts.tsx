/**
 * Parts shared by Settings → Signatures and Settings → Templates: the page states, the
 * preview of what recipients get, the leave question, the row menu and the note with Undo.
 */

import { useEffect, useRef, useState, type ReactNode } from "react";

import { ConfirmDialog } from "../compose/Dialogs.tsx";
import type { Block, Inline } from "../compose/editorModel.ts";
import { toText } from "../compose/editorModel.ts";

import { Icon } from "../ui/Icon.tsx";

export function LoadingCard({ text }: { text: string }) {
  return (
    <div className="set-card" aria-busy="true">
      <div className="set-body">
        <p role="status" className="visually-hidden">
          {text}
        </p>
        <div className="tags-skeleton" />
        <div className="tags-skeleton" />
        <div className="tags-skeleton" />
      </div>
    </div>
  );
}

export function LoadError({ message, onRetry }: { message: string; onRetry: () => void }) {
  return (
    <div className="callout bad" role="alert">
      <Icon name="alert" />
      <div>
        <strong>Could Not Load</strong>
        <p>{message}</p>
      </div>
      <button type="button" className="btn btn-secondary btn-sm" onClick={onRetry}>
        Try Again
      </button>
    </div>
  );
}

/** A note at the top of the page, with Undo while it lasts (10 seconds, D26). */
export interface PageNote {
  text: string;
  undo?: () => void;
}

export function NoteBar({ note, onClose }: { note: PageNote; onClose: () => void }) {
  const [held, setHeld] = useState(false);
  const close = useRef(onClose);
  useEffect(() => {
    close.current = onClose;
  });
  useEffect(() => {
    if (held) return undefined;
    const t = window.setTimeout(() => {
      close.current();
    }, 10_000);
    return () => {
      window.clearTimeout(t);
    };
  }, [held, note]);
  return (
    <div
      className="tags-note"
      role="status"
      onMouseEnter={() => {
        setHeld(true);
      }}
      onMouseLeave={() => {
        setHeld(false);
      }}
      onFocus={() => {
        setHeld(true);
      }}
      onBlur={() => {
        setHeld(false);
      }}
    >
      <Icon name="check" size="sm" />
      <span>{note.text}</span>
      {note.undo && (
        <button
          type="button"
          className="btn btn-ghost btn-sm"
          onClick={() => {
            note.undo?.();
            onClose();
          }}
        >
          Undo
        </button>
      )}
    </div>
  );
}

/** A row's More Actions menu (`role="menu"`, arrow keys, Escape back to its button). */
export function RowMenu({
  label,
  items,
}: {
  label: string;
  items: { label: string; onSelect: () => void; danger?: boolean }[];
}) {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement | null>(null);
  const menu = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    if (open) menu.current?.querySelector<HTMLElement>("[role=menuitem]")?.focus();
  }, [open]);
  const shut = () => {
    setOpen(false);
    button.current?.focus();
  };
  return (
    <span className="sig-menu">
      <button
        ref={button}
        type="button"
        className="btn btn-ghost btn-sm"
        aria-label={label}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => {
          setOpen((o) => !o);
        }}
      >
        <Icon name="more" size="sm" />
      </button>
      {open && (
        <div
          ref={menu}
          className="menu sig-menu__list"
          role="menu"
          aria-label={label}
          onKeyDown={(e) => {
            const all = Array.from(
              menu.current?.querySelectorAll<HTMLElement>("[role=menuitem]") ?? [],
            );
            const at = all.indexOf(document.activeElement as HTMLElement);
            if (e.key === "Escape") {
              e.preventDefault();
              shut();
            } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
              e.preventDefault();
              const next = (at + (e.key === "ArrowDown" ? 1 : all.length - 1)) % all.length;
              all[next]?.focus();
            }
          }}
          onBlur={(e) => {
            if (!menu.current?.contains(e.relatedTarget)) setOpen(false);
          }}
        >
          {items.map((item) => (
            <button
              key={item.label}
              type="button"
              role="menuitem"
              className={item.danger ? "menu-item danger" : "menu-item"}
              onClick={() => {
                setOpen(false);
                item.onSelect();
              }}
            >
              {item.label}
            </button>
          ))}
        </div>
      )}
    </span>
  );
}

function InlineView({ inlines }: { inlines: Inline[] }) {
  return (
    <>
      {inlines.map((i, n) => {
        let node: ReactNode = i.text.split("\n").map((part, k) => (
          <span key={k}>
            {k > 0 && <br />}
            {part}
          </span>
        ));
        if (i.underline) node = <u>{node}</u>;
        if (i.italic) node = <i>{node}</i>;
        if (i.bold) node = <b>{node}</b>;
        if (i.href !== undefined) node = <span className="sig-link">{node}</span>;
        return <span key={n}>{node}</span>;
      })}
    </>
  );
}

/** Blocks shown read-only (no link is followed, a picture by its `data:` URL only). */
export function BlocksView({
  blocks,
  src,
}: {
  blocks: Block[];
  src: (id: string) => string | null;
}) {
  return (
    <>
      {blocks.map((b, n) => {
        switch (b.kind) {
          case "paragraph":
            return (
              <p key={n}>{b.content.length === 0 ? <br /> : <InlineView inlines={b.content} />}</p>
            );
          case "bullets":
          case "numbers": {
            const items = b.items.map((item, k) => (
              <li key={k}>
                <InlineView inlines={item} />
              </li>
            ));
            return b.kind === "bullets" ? <ul key={n}>{items}</ul> : <ol key={n}>{items}</ol>;
          }
          case "quote":
            return (
              <blockquote key={n}>
                <BlocksView blocks={b.children} src={src} />
              </blockquote>
            );
          case "picture": {
            const url = src(b.id);
            return url?.startsWith("data:image/") ? (
              <img key={n} src={url} alt={b.alt} className={`sig-pic pic--${b.size}`} />
            ) : (
              <p key={n}>[Picture{b.alt ? `: ${b.alt}` : ""}]</p>
            );
          }
        }
      })}
    </>
  );
}

/** What Recipients Get: the formatted and the plain text versions (D4). */
export function Preview({
  id,
  blocks,
  format,
  plainPrefix,
  src,
}: {
  id: string;
  blocks: Block[];
  format: "rich" | "plain";
  plainPrefix: string;
  src: (id: string) => string | null;
}) {
  const [shown, setShown] = useState<"rich" | "plain">(format);
  const view = format === "plain" ? "plain" : shown;
  return (
    <section className="set-card sig-preview" aria-labelledby={`${id}-h`}>
      <div className="set-head no-icon">
        <h3 className="set-title" id={`${id}-h`}>
          What Recipients Get
        </h3>
        {format === "rich" && (
          <div className="segmented" role="group" aria-label="Version">
            <button
              type="button"
              aria-pressed={view === "rich"}
              onClick={() => {
                setShown("rich");
              }}
            >
              Formatted
            </button>
            <button
              type="button"
              aria-pressed={view === "plain"}
              onClick={() => {
                setShown("plain");
              }}
            >
              Plain Text
            </button>
          </div>
        )}
      </div>
      <div className="set-body sig-preview__body">
        {view === "rich" ? (
          <BlocksView blocks={blocks} src={src} />
        ) : (
          <pre className="sig-preview__plain">{plainPrefix + toText(blocks)}</pre>
        )}
      </div>
    </section>
  );
}

/** Back with unsaved changes: Save, Discard Changes or Keep Editing. */
export function LeaveDialog({
  name,
  onSave,
  onDiscard,
  onKeep,
}: {
  name: string;
  onSave: () => void;
  onDiscard: () => void;
  onKeep: () => void;
}) {
  return (
    <ConfirmDialog
      title={`Save Changes To “${name || "Untitled"}”?`}
      text="Your changes are not saved yet."
      onCancel={onKeep}
    >
      <button type="button" className="btn btn-primary" data-autofocus onClick={onSave}>
        Save
      </button>
      <button type="button" className="btn btn-secondary" onClick={onDiscard}>
        Discard Changes
      </button>
      <button type="button" className="btn btn-ghost" onClick={onKeep}>
        Keep Editing
      </button>
    </ConfirmDialog>
  );
}
