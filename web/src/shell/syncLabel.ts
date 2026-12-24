import { clock } from "../mail/format.ts";
import type { SourceStatus } from "../mail/model.ts";
import type { IconName } from "../ui/Icon.tsx";
import type { SyncControl, SyncState } from "./SyncChip.tsx";
import type { BackgroundSync } from "./useSyncStatus.ts";

/** The button that syncs every account now (top bar and phone). */
export const SEND_AND_RECEIVE = "Send And Receive";

/** Its tooltip: the key where there is one, and that new mail also comes by itself. */
export function sendReceiveTip(
  sync: Pick<SyncControl, "online" | "background">,
  key?: string,
): string {
  const name = key ? `${SEND_AND_RECEIVE} (${key})` : SEND_AND_RECEIVE;
  if (sync.online === false) return `${name}. Offline. Press to try once.`;
  return sync.background?.intervalMinutes ? `${name}. New mail also arrives by itself.` : name;
}

/**
 * The sync chip's tooltip: "Sync Now", and when mail syncs by itself how often and
 * when next ("Sync Now. Syncs every 15 minutes; next at 10:35.").
 */
export function backgroundTip(background: BackgroundSync | null | undefined): string {
  if (!background?.intervalMinutes) return "Sync Now";
  const every =
    background.intervalMinutes === 1
      ? "Syncs every minute"
      : `Syncs every ${String(background.intervalMinutes)} minutes`;
  return background.next
    ? `Sync Now. ${every}; next at ${clock(background.next)}.`
    : `Sync Now. ${every}.`;
}

/** What a sync of the server's mail says now: the chip's words, its icon, any problem. */
export function serverLabel(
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
