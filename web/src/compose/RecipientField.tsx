import { forwardRef, useImperativeHandle, useRef, useState, type ReactNode } from "react";

import { Icon } from "../ui/Icon.tsx";
import { initials } from "../mail/format.ts";
import { parseRecipient, type Recipient, sameAddress, splitRecipients } from "./addresses.ts";
import type { KnownPerson } from "./peopleBook.ts";

export interface RecipientFieldHandle {
  /** Turns typed text into chips; returns the field's recipients afterwards. */
  commit: () => Recipient[];
  focus: () => void;
  /** Focuses the first incomplete chip. */
  focusBad: () => void;
}

interface RecipientFieldProps {
  id: string;
  label: string;
  recipients: Recipient[];
  onChange: (recipients: Recipient[]) => void;
  disabled: boolean;
  /** How many more recipients the message may have (all fields together). */
  room: number;
  onTooMany: () => void;
  error: string | null;
  placeholder?: string;
  suggest: (query: string, exclude: (address: string) => boolean) => KnownPerson[];
  /** Everyone already on the message, to leave out of suggestions. */
  present: (address: string) => boolean;
  tools?: ReactNode;
  help?: ReactNode;
  hidden?: boolean;
}

/** One recipient row: chips, a text field, suggestions from the person's own mail. */
export const RecipientField = forwardRef<RecipientFieldHandle, RecipientFieldProps>(
  function RecipientField(
    {
      id,
      label,
      recipients,
      onChange,
      disabled,
      room,
      onTooMany,
      error,
      placeholder,
      suggest,
      present,
      tools,
      help,
      hidden,
    },
    ref,
  ) {
    const [text, setText] = useState("");
    const [active, setActive] = useState(0);
    const [dismissed, setDismissed] = useState(false);
    const input = useRef<HTMLInputElement>(null);
    const row = useRef<HTMLDivElement>(null);
    const listId = `${id}-suggest`;
    const errorId = `${id}-err`;

    const hits = disabled || dismissed ? [] : suggest(text, present);
    const open = hits.length > 0;

    const add = (list: Recipient[], more: Recipient[]): Recipient[] => {
      const next = [...list];
      let left = room;
      for (const r of more) {
        // The same address only once (an incomplete one too, as typed).
        if (next.some((x) => !x.bad === !r.bad && sameAddress(x.address, r.address))) continue;
        if (left <= 0) {
          onTooMany();
          break;
        }
        next.push(r);
        left -= 1;
      }
      return next;
    };

    const commitText = (value: string): Recipient[] => {
      const parsed = splitRecipients(value)
        .map(parseRecipient)
        .filter((r): r is Recipient => r !== null);
      setText("");
      setActive(0);
      if (parsed.length === 0) return recipients;
      const next = add(recipients, parsed);
      onChange(next);
      return next;
    };

    const pick = (person: KnownPerson) => {
      const r: Recipient = person.name
        ? { name: person.name, address: person.address }
        : { address: person.address };
      onChange(add(recipients, [r]));
      setText("");
      setActive(0);
      input.current?.focus();
    };

    useImperativeHandle(ref, () => ({
      commit: () => (text.trim() ? commitText(text) : recipients),
      focus: () => input.current?.focus(),
      focusBad: () => row.current?.querySelector<HTMLElement>(".rchip.bad .lbl")?.focus(),
    }));

    const remove = (index: number) => {
      onChange(recipients.filter((_, i) => i !== index));
      input.current?.focus();
    };

    const editBad = (index: number) => {
      const chip = recipients[index];
      if (!chip) return;
      onChange(recipients.filter((_, i) => i !== index));
      setText(chip.name ? `${chip.name} <${chip.address}>` : chip.address);
      input.current?.focus();
    };

    return (
      <div className={error ? "frow err" : "frow"} ref={row} hidden={hidden}>
        <label htmlFor={id}>{label}</label>
        <div className="chipbox">
          {recipients.map((r, i) =>
            r.bad ? (
              <span key={`${r.address}-${String(i)}`} className="rchip bad">
                <Icon name="alert" size="sm" className="warn-i" />
                <span
                  className="lbl"
                  tabIndex={disabled ? -1 : 0}
                  role="button"
                  title="Not a complete address. Select it to edit it."
                  onClick={() => {
                    if (!disabled) editBad(i);
                  }}
                  onKeyDown={(e) => {
                    if (!disabled && (e.key === "Enter" || e.key === " ")) {
                      e.preventDefault();
                      editBad(i);
                    }
                  }}
                >
                  {r.address}
                </span>
                {!disabled && (
                  <button
                    type="button"
                    className="x"
                    aria-label={`Remove ${r.address}`}
                    title="Remove"
                    onClick={() => {
                      remove(i);
                    }}
                  >
                    <Icon name="x" size="sm" />
                  </button>
                )}
              </span>
            ) : (
              <span key={`${r.address}-${String(i)}`} className="rchip">
                <span className="lbl" title={r.address}>
                  {r.name ?? r.address}
                  {r.name && <span className="visually-hidden"> {r.address}</span>}
                </span>
                {!disabled && (
                  <button
                    type="button"
                    className="x"
                    aria-label={`Remove ${r.name ?? r.address}`}
                    title="Remove"
                    onClick={() => {
                      remove(i);
                    }}
                  >
                    <Icon name="x" size="sm" />
                  </button>
                )}
              </span>
            ),
          )}
          {!disabled && (
            <input
              ref={input}
              id={id}
              type="text"
              role="combobox"
              aria-autocomplete="list"
              aria-expanded={open}
              {...(open
                ? {
                    "aria-controls": listId,
                    "aria-activedescendant": `${listId}-${String(Math.min(active, hits.length - 1))}`,
                  }
                : {})}
              {...(error ? { "aria-invalid": true, "aria-describedby": errorId } : {})}
              autoComplete="off"
              spellCheck={false}
              placeholder={recipients.length === 0 ? placeholder : undefined}
              value={text}
              onChange={(e) => {
                const value = e.target.value;
                if (/[,;\n]$/.test(value)) commitText(value);
                else {
                  setText(value);
                  setActive(0);
                  setDismissed(false);
                }
              }}
              onPaste={(e) => {
                const pasted = e.clipboardData.getData("text/plain");
                if (/[,;\n]/.test(pasted)) {
                  e.preventDefault();
                  commitText(text + pasted);
                }
              }}
              onKeyDown={(e) => {
                if (e.key === "ArrowDown" && open) {
                  e.preventDefault();
                  setActive((a) => (a + 1) % hits.length);
                } else if (e.key === "ArrowUp" && open) {
                  e.preventDefault();
                  setActive((a) => (a - 1 + hits.length) % hits.length);
                } else if (e.key === "Enter" && !e.ctrlKey && !e.metaKey) {
                  const hit = open ? hits[Math.min(active, hits.length - 1)] : undefined;
                  if (hit) {
                    e.preventDefault();
                    pick(hit);
                  } else if (text.trim()) {
                    e.preventDefault();
                    commitText(text);
                  }
                } else if (e.key === "Tab" && text.trim()) {
                  commitText(text);
                } else if (e.key === "Escape" && open) {
                  e.stopPropagation();
                  setDismissed(true);
                } else if (e.key === "Backspace" && text === "" && recipients.length > 0) {
                  onChange(recipients.slice(0, -1));
                }
              }}
              onBlur={() => {
                if (text.trim()) commitText(text);
              }}
            />
          )}
          {open && (
            <div className="menu suggest">
              <div className="menu-cap" aria-hidden="true">
                From Your Mail
              </div>
              <ul role="listbox" id={listId} aria-label="Suggested Recipients">
                {hits.map((p, i) => (
                  <li
                    key={p.address}
                    id={`${listId}-${String(i)}`}
                    className={i === active ? "opt active" : "opt"}
                    role="option"
                    aria-selected={i === active}
                    onMouseDown={(e) => {
                      e.preventDefault();
                      pick(p);
                    }}
                  >
                    <span className="avatar sm" aria-hidden="true">
                      {initials(p.name || p.address)}
                    </span>
                    <span>
                      {p.name || p.address}
                      {p.name && <span className="sub2">{p.address}</span>}
                    </span>
                  </li>
                ))}
              </ul>
              <div className="foot" aria-hidden="true">
                ↑ ↓ to choose · Enter to add · Esc to close
              </div>
            </div>
          )}
        </div>
        {tools ?? <span />}
        {help}
        {error && (
          <p className="frow-error error" id={errorId}>
            <Icon name="alert" size="sm" />
            <span>{error}</span>
          </p>
        )}
      </div>
    );
  },
);
