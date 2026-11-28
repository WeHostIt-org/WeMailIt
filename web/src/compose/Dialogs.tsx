import { useEffect, useId, useRef, useState, type KeyboardEvent, type ReactNode } from "react";

import { Sheet } from "../ui/Sheet.tsx";
import { safeHref } from "./editorModel.ts";

/** Keeps Tab inside the dialog and closes it with Escape. */
function trap(e: KeyboardEvent<HTMLElement>, onCancel: () => void) {
  if (e.key === "Escape") {
    e.preventDefault();
    e.stopPropagation();
    onCancel();
    return;
  }
  if (e.key !== "Tab") return;
  const focusable = Array.from(
    e.currentTarget.querySelectorAll<HTMLElement>("button:not(:disabled), input:not(:disabled)"),
  );
  if (focusable.length === 0) return;
  const i = focusable.indexOf(document.activeElement as HTMLElement);
  e.preventDefault();
  focusable[(i + (e.shiftKey ? -1 : 1) + focusable.length) % focusable.length]?.focus();
}

/**
 * A confirmation inside the composer (the mockup's validation and discard dialogs). On a
 * phone it is a sheet from the bottom, with the safe choice (the one with
 * `data-autofocus`) on top.
 */
export function ConfirmDialog({
  title,
  text,
  children,
  onCancel,
  sheet = false,
}: {
  title: string;
  text: ReactNode;
  /** The buttons; the one with `data-autofocus` gets the focus. */
  children: ReactNode;
  onCancel: () => void;
  /**
   * A sheet from the bottom: the composer is the phone's full-screen one. It follows the
   * composer's own layout, not the main window's (a popped-out composer keeps dialogs).
   */
  sheet?: boolean;
}) {
  const id = useId();
  const box = useRef<HTMLDivElement>(null);
  const phone = sheet;
  useEffect(() => {
    box.current?.querySelector<HTMLElement>("[data-autofocus]")?.focus();
  }, []);
  if (phone)
    return (
      <Sheet
        title={title}
        role="alertdialog"
        describedBy={`${id}-d`}
        onClose={onCancel}
        className="sheet--confirm"
      >
        <p className="sheet-text" id={`${id}-d`}>
          {text}
        </p>
        <div className="sheet-acts">{children}</div>
      </Sheet>
    );
  return (
    <div className="cmp-scrim">
      <div
        ref={box}
        className="dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby={`${id}-t`}
        aria-describedby={`${id}-d`}
        onKeyDown={(e) => {
          trap(e, onCancel);
        }}
      >
        <h3 id={`${id}-t`}>{title}</h3>
        <p id={`${id}-d`}>{text}</p>
        <div className="acts">{children}</div>
      </div>
    </div>
  );
}

/** Insert Link: text and an http, https or mailto address. */
export function LinkDialog({
  initialText,
  onInsert,
  onCancel,
  sheet = false,
}: {
  initialText: string;
  onInsert: (text: string, href: string) => void;
  onCancel: () => void;
  /** A sheet from the bottom (the phone's composer), as `ConfirmDialog`. */
  sheet?: boolean;
}) {
  const id = useId();
  const [text, setText] = useState(initialText);
  const [address, setAddress] = useState("");
  const [error, setError] = useState<string | null>(null);
  const addressRef = useRef<HTMLInputElement>(null);
  const phone = sheet;
  useEffect(() => {
    addressRef.current?.focus();
  }, []);
  const insert = () => {
    const href = safeHref(address);
    if (!href) {
      setError("Enter a web address (https://…) or an email link (mailto:…).");
      addressRef.current?.focus();
      return;
    }
    onInsert(text.trim(), href);
  };
  const onEnter = (e: KeyboardEvent<HTMLElement>) => {
    if (e.key !== "Enter") return false;
    e.preventDefault();
    e.stopPropagation();
    insert();
    return true;
  };
  const fields = (
    <>
      <div className="dialog-field">
        <label htmlFor={`${id}-a`}>Address</label>
        <input
          ref={addressRef}
          id={`${id}-a`}
          className="input"
          type="text"
          inputMode="url"
          placeholder="https://"
          value={address}
          {...(error ? { "aria-invalid": true, "aria-describedby": `${id}-e` } : {})}
          onChange={(e) => {
            setAddress(e.target.value);
            setError(null);
          }}
        />
        {error && (
          <p className="error" id={`${id}-e`}>
            {error}
          </p>
        )}
      </div>
      <div className="dialog-field">
        <label htmlFor={`${id}-x`}>Text To Show</label>
        <input
          id={`${id}-x`}
          className="input"
          type="text"
          placeholder="The address"
          value={text}
          onChange={(e) => {
            setText(e.target.value);
          }}
        />
      </div>
    </>
  );
  if (phone)
    return (
      <Sheet title="Insert Link" onClose={onCancel} full className="sheet--link">
        <div
          className="sheet-form"
          onKeyDown={(e) => {
            onEnter(e);
          }}
        >
          {fields}
          <div className="sheet-acts">
            <button type="button" className="btn btn-primary" onClick={insert}>
              Insert Link
            </button>
            <button type="button" className="btn btn-ghost" onClick={onCancel}>
              Cancel
            </button>
          </div>
        </div>
      </Sheet>
    );
  return (
    <div className="cmp-scrim">
      <div
        className="dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-t`}
        onKeyDown={(e) => {
          if (onEnter(e)) return;
          trap(e, onCancel);
        }}
      >
        <h3 id={`${id}-t`}>Insert Link</h3>
        {fields}
        <div className="acts">
          <button type="button" className="btn btn-ghost" onClick={onCancel}>
            Cancel
          </button>
          <button type="button" className="btn btn-primary" onClick={insert}>
            Insert Link
          </button>
        </div>
      </div>
    </div>
  );
}
