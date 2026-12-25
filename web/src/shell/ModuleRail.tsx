import { Icon } from "../ui/Icon.tsx";
import { NewMessageButton } from "./NewMessageButton.tsx";
import { SideBrand } from "./SideBrand.tsx";
import { MODULES, type ModuleId, type ModuleInfo } from "./modules.ts";

interface ModuleRailProps {
  active: ModuleId;
  onSelect: (id: ModuleId) => void;
  /** Shows the unread dot on Mail. */
  mailUnread: boolean;
  /** Settings has no New Message. */
  newMessage?: boolean;
}

/** The top of the side column: the brand, New Message and the modules in one row. */
export function ModuleRail({ active, onSelect, mailUnread, newMessage = true }: ModuleRailProps) {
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

  return (
    <nav className="rail on-dark" aria-label="Modules">
      <SideBrand />
      {newMessage && <NewMessageButton />}
      <ul>
        {MODULES.map((m) => (
          <li key={m.id}>{button(m)}</li>
        ))}
      </ul>
    </nav>
  );
}
