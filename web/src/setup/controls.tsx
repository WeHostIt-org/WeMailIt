import { useState, type ChangeEvent, type ReactNode } from "react";

import { Icon } from "../ui/Icon.tsx";

/** An error under a field. Rendered only when there is a message. */
export function FieldError({ id, message }: { id: string; message: string | undefined }) {
  if (!message) return null;
  return (
    <p className="error" id={id}>
      <Icon name="alert" size="sm" />
      {message}
    </p>
  );
}

interface SecretInputProps {
  id: string;
  /** Used in the Show/Hide button's name, for example "Password". */
  label: string;
  value: string;
  onChange: (value: string) => void;
  autoComplete: string;
  describedBy?: string | undefined;
  invalid?: boolean;
  mono?: boolean;
  placeholder?: string;
  /** Locked while a check runs. */
  disabled?: boolean;
}

/**
 * A password-type input with a Show/Hide button. The value lives only in the caller's
 * React state.
 */
export function SecretInput({
  id,
  label,
  value,
  onChange,
  autoComplete,
  describedBy: described,
  invalid = false,
  mono = false,
  placeholder,
  disabled = false,
}: SecretInputProps) {
  const [shown, setShown] = useState(false);
  return (
    <div className="with-btn">
      <input
        className={mono ? "input mono" : "input"}
        id={id}
        type={shown ? "text" : "password"}
        autoComplete={autoComplete}
        spellCheck={false}
        value={value}
        disabled={disabled}
        aria-invalid={invalid}
        {...(described ? { "aria-describedby": described } : {})}
        {...(placeholder ? { placeholder } : {})}
        onChange={(e: ChangeEvent<HTMLInputElement>) => {
          onChange(e.target.value);
        }}
      />
      <button
        type="button"
        className="reveal"
        disabled={disabled}
        aria-label={`${shown ? "Hide" : "Show"} ${label}`}
        onClick={() => {
          setShown((s) => !s);
        }}
      >
        {shown ? "Hide" : "Show"}
      </button>
    </div>
  );
}

interface SwitchProps {
  checked: boolean;
  onChange: (checked: boolean) => void;
  labelledBy: string;
  describedBy?: string;
}

export function Switch({ checked, onChange, labelledBy, describedBy: described }: SwitchProps) {
  return (
    <button
      type="button"
      className="switch"
      role="switch"
      aria-checked={checked}
      aria-labelledby={labelledBy}
      {...(described ? { "aria-describedby": described } : {})}
      onClick={() => {
        onChange(!checked);
      }}
    />
  );
}

interface ChoiceProps {
  name: string;
  id: string;
  checked: boolean;
  onSelect: () => void;
  title: string;
  description: string;
  icon?: ReactNode;
  describedBy?: string | undefined;
  disabled?: boolean;
}

/** A radio button drawn as a card. */
export function Choice({
  name,
  id,
  checked,
  onSelect,
  title,
  description,
  icon,
  describedBy: described,
  disabled = false,
}: ChoiceProps) {
  return (
    <div className="choice">
      <input
        type="radio"
        name={name}
        id={id}
        checked={checked}
        disabled={disabled}
        onChange={onSelect}
        {...(described ? { "aria-describedby": described } : {})}
      />
      <label htmlFor={id}>
        <span className="c-title">
          {icon}
          {title}
        </span>
        <span className="c-desc">{description}</span>
      </label>
    </div>
  );
}

/** The result line under Detect Settings and Test Connection. */
export function Result({
  tone,
  children,
}: {
  tone: "ok" | "bad" | "busy" | "info";
  children: ReactNode;
}) {
  const icon =
    tone === "ok" ? "checkCircle" : tone === "busy" ? "loader" : tone === "info" ? "info" : "alert";
  return (
    <div className={`result ${tone}`}>
      <Icon name={icon} size="sm" />
      <div>{children}</div>
    </div>
  );
}
