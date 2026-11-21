import { describedBy } from "./aria.ts";
import { LANGUAGES } from "./languages.ts";

interface LanguageSelectProps {
  id: string;
  value: string;
  onChange: (value: string) => void;
  helpId?: string;
}

export function LanguageSelect({ id, value, onChange, helpId }: LanguageSelectProps) {
  return (
    <select
      className="select"
      id={id}
      value={value}
      aria-describedby={describedBy(helpId)}
      onChange={(e) => {
        onChange(e.target.value);
      }}
    >
      {LANGUAGES.map((l) => (
        <option key={l.value} value={l.value} disabled={!l.available}>
          {l.available ? l.label : `${l.label} (Not Available Yet)`}
        </option>
      ))}
    </select>
  );
}
