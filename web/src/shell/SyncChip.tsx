import { useState, type KeyboardEvent, type ReactNode } from "react";

import { clock } from "../mail/format.ts";
import type { SourceStatus } from "../mail/model.ts";
import type { SyncReport } from "../mail/serverSource.ts";
import { Icon, type IconName } from "../ui/Icon.tsx";
import { backgroundTip, serverLabel } from "./syncLabel.ts";
import type { BackgroundSync } from "./useSyncStatus.ts";

/** The manual sync of the server's mail, as the chip shows it. */
export type SyncState =
  { kind: "idle" } | { kind: "syncing" } | { kind: "done"; report: SyncReport };

export interface SyncControl {
  state: SyncState;
  onSync: () => void;
  /** The syncs by themselves (null until known, or when there are none). */
  background?: BackgroundSync | null | undefined;
  /** The accounts, for the notice that says which cannot sync. */
  accounts?: readonly { id: string; address: string }[] | undefined;
  /** False while there is no connection (the browser's own signal). */
  online?: boolean | undefined;
  /** Web: sign in again (an account whose saved password the mail server refused). */
  onSignInAgain?: (() => void) | undefined;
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

/** A chip that opens a notice (Password Needed, Sync Failed, accounts not synced). */
function NoticeChip({
  id,
  icon,
  label,
  heading,
  children,
  actions,
}: {
  id: string;
  icon: IconName;
  /** The chip's words (also its name; hidden in a narrow window). */
  label: string;
  heading: string;
  children: ReactNode;
  /** The notice's buttons; `close` gives the focus back to the chip. */
  actions: (close: () => void) => ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const close = () => {
    setOpen(false);
    document.getElementById(`sync-chip-${id}`)?.focus();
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
        id={`sync-chip-${id}`}
        aria-label={label}
        aria-expanded={open}
        aria-controls={`sync-${id}-pop`}
        onClick={() => {
          setOpen((o) => !o);
        }}
      >
        <Icon name={icon} size="sm" />
        <span className="sync-label">{label}</span>
      </button>
      {open && (
        <div
          className="sync-popover"
          id={`sync-${id}-pop`}
          role="region"
          aria-labelledby={`sync-${id}-h`}
        >
          <h3 id={`sync-${id}-h`}>
            <Icon name={icon} size="sm" />
            {heading}
          </h3>
          {children}
          <div className="acts">{actions(close)}</div>
        </div>
      )}
    </div>
  );
}

function SyncAgain({ onSync, close }: { onSync: () => void; close: () => void }) {
  return (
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
  );
}

/** "Password Needed": the chip and its notice. */
function PasswordChip({ needed, onSync }: { needed: PasswordNeeded; onSync: () => void }) {
  return (
    <NoticeChip
      id="pw"
      icon="key"
      label="Password Needed"
      heading="Password Needed"
      actions={(close) => (
        <>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => {
              close();
              needed.onChangePassword();
            }}
          >
            <Icon name="key" size="sm" />
            Change Password
          </button>
          <SyncAgain onSync={onSync} close={close} />
        </>
      )}
    >
      <p>
        The mail server no longer accepts the saved password for <b>{needed.email}</b>.
        {needed.othersSyncedAt
          ? ` Your other accounts synced at ${clock(needed.othersSyncedAt)}.`
          : ""}{" "}
        Mail already downloaded is still here.
      </p>
    </NoticeChip>
  );
}

const plural = (n: number, one: string, many: string) => `${String(n)} ${n === 1 ? one : many}`;

/**
 * Sync summary in the top bar. With sample data it says so instead of claiming a sync.
 * With the server's mail it is the Sync button: it says when mail was last synced, and
 * pressing it syncs every account. Its states (design/mockups/background-sync.html):
 * "Offline · Synced 10:20" without a connection (pressing it tries once); "Syncing…"
 * while a pressed sync runs; "Password Needed" (desktop) and "Sign In Again" (web) for an
 * account whose saved password the mail server refused, also while other accounts sync;
 * "Sync Failed · 10:20" after a pressed sync failed and "1 Account Not Synced" when a
 * sync by itself failed, each with a notice and Sync Again; else "Synced · 10:20", whose
 * icon only turns while a sync by itself runs.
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
  const synced = status.lastSync ? ` · Synced ${clock(status.lastSync)}` : "";
  if (status.state === "offline" || (sync && sync.online === false)) {
    const text = `Offline${synced}`;
    if (!sync || status.state !== "server" || sync.state.kind === "syncing")
      return (
        <span className="sync-chip sync-chip--offline" role="status">
          <Icon name="cloudOff" size="sm" />
          <span className="sync-label">{text}</span>
        </span>
      );
    return (
      <button
        type="button"
        className="sync-chip sync-chip--button sync-chip--offline"
        title="Offline. Press to try to sync once."
        aria-label={`Sync Now. ${text}`}
        onClick={sync.onSync}
      >
        <Icon name="cloudOff" size="sm" />
        <span className="sync-label">{text}</span>
      </button>
    );
  }
  if (status.state === "server" && sync) {
    const busy = sync.state.kind === "syncing";
    const problems = sync.background?.problems ?? [];
    const addressOf = (id: string) => sync.accounts?.find((a) => a.id === id)?.address ?? id;
    if (password && !busy) return <PasswordChip needed={password} onSync={sync.onSync} />;
    const refused = problems.find((p) => p.problem === "password_refused");
    if (refused && !busy)
      return (
        <NoticeChip
          id="signin"
          icon="key"
          label={sync.onSignInAgain ? "Sign In Again" : "Password Needed"}
          heading={sync.onSignInAgain ? "Sign In Again" : "Password Needed"}
          actions={(close) =>
            sync.onSignInAgain ? (
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => {
                  close();
                  sync.onSignInAgain?.();
                }}
              >
                Sign In Again
              </button>
            ) : (
              <SyncAgain onSync={sync.onSync} close={close} />
            )
          }
        >
          <p>
            The mail server no longer accepts the saved password for{" "}
            <b>{addressOf(refused.accountId)}</b>, so WeMailIt has stopped syncing it. Mail already
            synced is still here.
          </p>
        </NoticeChip>
      );
    const label = serverLabel(status, sync.state);
    if (sync.state.kind === "done" && sync.state.report.kind === "failed") {
      const next = sync.background?.next;
      return (
        <NoticeChip
          id="failed"
          icon="alert"
          label={`Sync Failed${status.lastSync ? ` · ${clock(status.lastSync)}` : ""}`}
          heading="Sync Failed"
          actions={(close) => <SyncAgain onSync={sync.onSync} close={close} />}
        >
          <p>
            {sync.state.report.message}{" "}
            {status.lastSync
              ? `Your mail last synced at ${clock(status.lastSync)}.`
              : "Your mail has not synced yet."}
            {next ? ` WeMailIt tries again at ${clock(next)}.` : ""}
          </p>
        </NoticeChip>
      );
    }
    const failing = problems.filter((p) => p.problem === "not_synced");
    if (failing.length > 0 && !busy) {
      const words = plural(failing.length, "Account Not Synced", "Accounts Not Synced");
      const fine = (sync.accounts ?? []).filter((a) => !problems.some((p) => p.accountId === a.id));
      return (
        <NoticeChip
          id="accounts"
          icon="alert"
          label={words}
          heading={words}
          actions={(close) => <SyncAgain onSync={sync.onSync} close={close} />}
        >
          <ul className="sync-results">
            {failing.map((p) => (
              <li key={p.accountId}>
                <b>{addressOf(p.accountId)}</b>: could not connect to the mail server.
                {p.nextTry ? ` WeMailIt tries again at ${clock(p.nextTry)}.` : ""}
              </li>
            ))}
            {fine.map((a) => (
              <li key={a.id}>
                <b>{a.address}</b>
                {status.lastSync ? ` synced at ${clock(status.lastSync)}.` : " synced."}
              </li>
            ))}
          </ul>
        </NoticeChip>
      );
    }
    // Syncing by itself: only the icon turns; the words stay, and Sync can be pressed.
    const turning = !busy && sync.background?.running === true;
    return (
      <>
        <button
          type="button"
          className={`sync-chip sync-chip--button${label.problem ? " sync-chip--problem" : ""}${busy || turning ? " sync-chip--busy" : ""}`}
          title={label.problem ?? backgroundTip(sync.background)}
          aria-label={`Sync Now. ${label.text}${turning ? ". Syncing by itself now" : ""}`}
          aria-describedby={label.problem ? "sync-problem" : undefined}
          aria-busy={busy ? true : undefined}
          disabled={busy}
          onClick={sync.onSync}
        >
          <Icon
            name={busy || turning ? "loader" : label.icon}
            size="sm"
            className={busy || turning ? "spin" : ""}
          />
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
