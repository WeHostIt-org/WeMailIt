import { useState, type KeyboardEvent } from "react";

import { clock } from "../mail/format.ts";
import type { SourceStatus } from "../mail/model.ts";
import type { SyncReport } from "../mail/serverSource.ts";
import { Icon } from "../ui/Icon.tsx";
import { serverLabel } from "./syncLabel.ts";

/** The manual sync of the server's mail, as the chip shows it. */
export type SyncState =
  { kind: "idle" } | { kind: "syncing" } | { kind: "done"; report: SyncReport };

export interface SyncControl {
  state: SyncState;
  onSync: () => void;
}

/**
 * Desktop: an account whose saved password the mail server refused on its last sync
 * (design/mockups/desktop-accounts.html, view 4, Main Window). The chip then says
 * "Password Needed" and opens a notice with Change Password and Sync Again.
 */
export interface PasswordNeeded {
  email: string;
  /** When the other accounts last synced, if any did. */
  othersSyncedAt: Date | null;
  onChangePassword: () => void;
}

/** "Password Needed": the chip and its notice. */
function PasswordChip({ needed, onSync }: { needed: PasswordNeeded; onSync: () => void }) {
  const [open, setOpen] = useState(false);
  const close = () => {
    setOpen(false);
    document.getElementById("sync-chip-pw")?.focus();
  };
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Escape" && open) {
      e.preventDefault();
      e.stopPropagation();
      close();
    }
  };
  return (
    <div className="chip-wrap" onKeyDown={onKeyDown}>
      <button
        type="button"
        className="sync-chip sync-chip--button sync-chip--warn"
        id="sync-chip-pw"
        // The label is hidden in a narrow window; the name stays.
        aria-label="Password Needed"
        aria-expanded={open}
        aria-controls="sync-pw-pop"
        onClick={() => {
          setOpen((o) => !o);
        }}
      >
        <Icon name="key" size="sm" />
        <span className="sync-label">Password Needed</span>
      </button>
      {open && (
        <div className="sync-popover" id="sync-pw-pop" role="region" aria-labelledby="sync-pw-h">
          <h3 id="sync-pw-h">
            <Icon name="key" size="sm" />
            Password Needed
          </h3>
          <p>
            The mail server no longer accepts the saved password for <b>{needed.email}</b>.
            {needed.othersSyncedAt
              ? ` Your other accounts synced at ${clock(needed.othersSyncedAt)}.`
              : ""}{" "}
            Mail already downloaded is still here.
          </p>
          <div className="acts">
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => {
                setOpen(false);
                needed.onChangePassword();
              }}
            >
              <Icon name="key" size="sm" />
              Change Password
            </button>
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() => {
                close();
                onSync();
              }}
            >
              <Icon name="refresh" size="sm" />
              Sync Again
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

/**
 * Sync summary in the top bar. With sample data it says so instead of claiming a sync.
 * With the server's mail it is the Sync button: it says when mail was last synced, and
 * pressing it syncs every account. On the desktop, an account that needs its password
 * turns it into "Password Needed" (`password`), except while a sync runs.
 */
export function SyncChip({
  status,
  sync,
  password,
}: {
  status: SourceStatus;
  sync?: SyncControl;
  password?: PasswordNeeded | undefined;
}) {
  if (status.state === "sample") {
    return (
      <span className="sync-chip sync-chip--sample" role="status">
        <Icon name="info" size="sm" />
        <span className="sync-label">Sample Data · Not Synced</span>
      </span>
    );
  }
  if (status.state === "offline") {
    return (
      <span className="sync-chip sync-chip--offline" role="status">
        <Icon name="info" size="sm" />
        <span className="sync-label">Offline</span>
      </span>
    );
  }
  if (status.state === "server" && sync && password && sync.state.kind !== "syncing")
    return <PasswordChip needed={password} onSync={sync.onSync} />;
  if (status.state === "server" && sync) {
    const label = serverLabel(status, sync.state);
    const busy = sync.state.kind === "syncing";
    return (
      <>
        <button
          type="button"
          className={`sync-chip sync-chip--button${label.problem ? " sync-chip--problem" : ""}`}
          title={label.problem ?? "Sync Now"}
          aria-label={`Sync Now. ${label.text}`}
          aria-describedby={label.problem ? "sync-problem" : undefined}
          aria-busy={busy}
          disabled={busy}
          onClick={sync.onSync}
        >
          <Icon name={label.icon} size="sm" />
          <span className="sync-label">{label.text}</span>
        </button>
        <span className="visually-hidden" id="sync-problem" role="status">
          {label.problem ?? ""}
        </span>
      </>
    );
  }
  return (
    <span className="sync-chip" role="status">
      <Icon name="checkCircle" size="sm" />
      <span className="sync-label">
        All Accounts Synced{status.lastSync ? ` · ${clock(status.lastSync)}` : ""}
      </span>
    </span>
  );
}
