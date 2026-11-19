import { Icon } from "../ui/Icon.tsx";
import { MODULES, type ModuleId, type ModuleInfo } from "./modules.ts";

interface ModuleRailProps {
  active: ModuleId;
  onSelect: (id: ModuleId) => void;
  /** Shows the unread dot on Mail. */
  mailUnread: boolean;
}

export function ModuleRail({ active, onSelect, mailUnread }: ModuleRailProps) {
  const button = (m: ModuleInfo) => (
    <button
      type="button"
      className="rail-btn"
      aria-label={m.label}
      title={m.shortcut ? `${m.label} (Ctrl+${String(m.shortcut)})` : m.label}
      {...(m.id === active ? { "aria-current": "page" as const } : {})}
      onClick={() => {
        onSelect(m.id);
      }}
    >
      <Icon name={m.icon} size="lg" />
      {m.id === "mail" && mailUnread && <span className="rail-badge" aria-hidden="true" />}
    </button>
  );

  const main = MODULES.filter((m) => m.id !== "settings");
  const settings = MODULES.find((m) => m.id === "settings");

  return (
    <nav className="rail" aria-label="Modules">
      <div className="rail-logo" title="WeMailIt">
        <Icon name="logo" />
        <span className="visually-hidden">WeMailIt</span>
      </div>
      <ul>
        {main.map((m) => (
          <li key={m.id}>{button(m)}</li>
        ))}
      </ul>
      <div className="rail-spacer" />
      {settings && button(settings)}
    </nav>
  );
}
