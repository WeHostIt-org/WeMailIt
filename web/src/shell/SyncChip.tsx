import { clock } from "../mail/format.ts";
import type { SourceStatus } from "../mail/model.ts";
import type { SyncReport } from "../mail/serverSource.ts";
import { Icon, type IconName } from "../ui/Icon.tsx";

/** The manual sync of the server's mail, as the chip shows it. */
export type SyncState =
  { kind: "idle" } | { kind: "syncing" } | { kind: "done"; report: SyncReport };

export interface SyncControl {
  state: SyncState;
  onSync: () => void;
}

function serverLabel(
  status: SourceStatus,
  state: SyncState,
): { icon: IconName; text: string; problem?: string } {
  if (state.kind === "syncing") return { icon: "loader", text: "Syncing…" };
  if (state.kind === "done") {
    const r = state.report;
    if (r.kind === "failed") return { icon: "alert", text: "Sync Failed", problem: r.message };
    if (r.kind === "running") return { icon: "cloud", text: "Still Syncing on the Server" };
    if (r.failedFolders > 0)
      return {
        icon: "alert",
        text: "Some Folders Not Synced",
        problem: `${String(r.failedFolders)} folders could not be synced. They are tried again next time.`,
      };
    if (r.partial) return { icon: "cloud", text: "Partly Synced · Sync Again for More" };
  }
  return status.lastSync
    ? { icon: "checkCircle", text: `Synced · ${clock(status.lastSync)}` }
    : { icon: "info", text: "Not Synced Yet" };
}

/**
 * Sync summary in the top bar. With sample data it says so instead of claiming a sync.
 * With the server's mail it is the Sync button: it says when mail was last synced, and
 * pressing it syncs every account.
 */
export function SyncChip({ status, sync }: { status: SourceStatus; sync?: SyncControl }) {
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
