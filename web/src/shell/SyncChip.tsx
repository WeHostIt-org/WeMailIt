import { clock } from "../mail/format.ts";
import type { SourceStatus } from "../mail/model.ts";
import { Icon } from "../ui/Icon.tsx";

/** Sync summary in the top bar. With sample data it says so instead of claiming a sync. */
export function SyncChip({ status }: { status: SourceStatus }) {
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
  return (
    <span className="sync-chip" role="status">
      <Icon name="checkCircle" size="sm" />
      <span className="sync-label">
        All Accounts Synced{status.lastSync ? ` · ${clock(status.lastSync)}` : ""}
      </span>
    </span>
  );
}
