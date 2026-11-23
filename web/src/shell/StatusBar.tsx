import { clock, storageSize } from "../mail/format.ts";
import type { MailboxOverview } from "../mail/model.ts";
import { Icon } from "../ui/Icon.tsx";
import type { EngineStatus } from "./engineStatus.ts";

export interface ListInfo {
  total: number;
  selected: number;
}

interface StatusBarProps {
  overview: MailboxOverview | undefined;
  listInfo: ListInfo | null;
  engine: EngineStatus;
  /** When the next sync by itself is due ("Last Sync 10:20 · Next 10:35"); null: none. */
  nextSync?: Date | null | undefined;
}

const SERVER_LABEL = { mailcow: "Mailcow", imap: "IMAP" } as const;

export function StatusBar({ overview, listInfo, engine, nextSync }: StatusBarProps) {
  const status = overview?.status;
  const usedRatio =
    status && status.storageQuotaBytes > 0
      ? Math.min(1, status.storageUsedBytes / status.storageQuotaBytes)
      : 0;

  return (
    <footer className="statusbar" aria-label="Status">
      {status && (
        <>
          <span className="item">
            {status.state === "sample" ? (
              <span
                className="sample-badge"
                title="WeMailIt is showing built-in sample mail. It cannot connect to a mail server yet."
              >
                <Icon name="info" size="sm" />
                Sample Data
              </span>
            ) : (
              <span className={status.state === "offline" ? "off" : "ok"} aria-hidden="true" />
            )}
            {status.state === "connected" && "Connected · "}
            {status.state === "offline" && "Offline · "}
            {status.state === "server" && "Mail Synced by "}
            {status.server} ({SERVER_LABEL[status.serverKind]}) · {status.protocolDetail}
          </span>
          {status.tls && (
            <span className="item">
              <Icon name="lock" size="sm" />
              {status.tls}
            </span>
          )}
          {status.lastSync ? (
            <span className="item">
              <Icon name="cloud" size="sm" />
              Last Sync {clock(status.lastSync)}
              {nextSync && ` · Next ${clock(nextSync)}`}
            </span>
          ) : (
            nextSync && (
              <span className="item">
                <Icon name="cloud" size="sm" />
                Next Sync {clock(nextSync)}
              </span>
            )
          )}
        </>
      )}
      <span className="spacer" />
      {status && status.storageQuotaBytes > 0 && (
        <span className="item">
          Storage {storageSize(status.storageUsedBytes)} of {storageSize(status.storageQuotaBytes)}
          <span
            className="meter"
            role="meter"
            aria-valuemin={0}
            aria-valuemax={status.storageQuotaBytes}
            aria-valuenow={status.storageUsedBytes}
            aria-valuetext={`${storageSize(status.storageUsedBytes)} of ${storageSize(status.storageQuotaBytes)}`}
            aria-label="Mailbox Storage Used"
          >
            {/* Dynamic width: set through CSSOM, which the strict CSP allows. */}
            <span style={{ width: `${String(Math.round(usedRatio * 100))}%` }} />
          </span>
        </span>
      )}
      {listInfo && (
        <span className="item">
          {listInfo.selected} of {listInfo.total} Selected
        </span>
      )}
      <span className="item engine-version" title="Engine Version">
        {engine.kind === "ready" && `Engine ${engine.info.version}`}
        {engine.kind === "loading" && "Engine …"}
        {engine.kind === "error" && "Engine Unavailable"}
      </span>
    </footer>
  );
}
