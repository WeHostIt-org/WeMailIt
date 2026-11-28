// Calendar round three: the editor's Attendees field, a box of address chips. Enter, a
// comma or Tab adds what was typed (several addresses can be pasted at once, also as
// `Name <address>` copied from a mail's To line); an address
// that is not one is marked and blocks Save; duplicates and your own address are left
// out; each chip has a remove button named after its address.

import { useRef, useState } from "react";

import { Icon } from "../ui/Icon.tsx";
import { addAttendees, isAttendeeAddress, splitTyped } from "./eventEdit.ts";

export interface AttendeeBoxProps {
  /** The id of the text input (the field's label points at it). */
  inputId: string;
  value: readonly string[];
  /** Your own address (never an attendee of your meeting). */
  own: string;
  disabled: boolean;
  /** Ids of the texts describing the field (problems, help). */
  describedBy?: string | undefined;
  invalid: boolean;
  onChange: (list: string[]) => void;
}

export function AttendeeBox({
  inputId,
  value,
  own,
  disabled,
  describedBy,
  invalid,
  onChange,
}: AttendeeBoxProps) {
  const [text, setText] = useState("");
  const input = useRef<HTMLInputElement>(null);

  const commit = (raw: string) => {
    if (raw.trim() === "") return false;
    const next = addAttendees(value, raw, own);
    setText("");
    if (next.length !== value.length) onChange(next);
    return true;
  };

  const remove = (i: number) => {
    onChange(value.filter((_, j) => j !== i));
    input.current?.focus();
  };

  return (
    <div className={`ev-chips${disabled ? " off" : ""}${invalid ? " bad" : ""}`}>
      <ul className="ev-chip-list" aria-label="Invited">
        {value.map((a, i) => {
          const bad = !isAttendeeAddress(a);
          return (
            <li key={a} className={`ev-chip${bad ? " bad" : ""}`}>
              {bad && <Icon name="alert" size="sm" />}
              <span className="ev-chip-lbl">
                <bdi>{a}</bdi>
                {bad && <span className="visually-hidden"> (not an email address)</span>}
              </span>
              {!disabled && (
                <button
                  type="button"
                  className="ev-chip-x"
                  aria-label={`Remove ${a}`}
                  onClick={() => {
                    remove(i);
                  }}
                >
                  <Icon name="x" size="sm" />
                </button>
              )}
            </li>
          );
        })}
      </ul>
      {!disabled && (
        <input
          id={inputId}
          ref={input}
          className="ev-chip-input"
          type="text"
          inputMode="email"
          autoComplete="off"
          spellCheck={false}
          value={text}
          placeholder={value.length === 0 ? "Add people by email address" : ""}
          aria-invalid={invalid ? true : undefined}
          aria-describedby={describedBy}
          onChange={(e) => {
            // A comma or semicolon typed (or pasted) ends an address, unless it is inside
            // quotes or angle brackets ("Reyes, Dana" <dana@example.com>); the piece after
            // the last one stays in the box.
            const { done, rest } = splitTyped(e.target.value);
            if (done.trim() !== "") {
              const next = addAttendees(value, done, own);
              if (next.length !== value.length) onChange(next);
            }
            setText(rest);
          }}
          onKeyDown={(e) => {
            // Enter never submits the form from here; Tab with text adds it (and stays, so
            // the next address can follow; Tab again moves on).
            if (e.key === "Enter" || (e.key === "Tab" && !e.shiftKey && text.trim() !== "")) {
              e.preventDefault();
              commit(text);
              return;
            }
            if (e.key === "Backspace" && text === "" && value.length > 0) {
              e.preventDefault();
              onChange(value.slice(0, -1));
            }
          }}
          onBlur={() => {
            commit(text);
          }}
        />
      )}
    </div>
  );
}
