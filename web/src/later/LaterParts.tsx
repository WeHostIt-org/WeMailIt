/**
 * Send Later and Snooze in the mail window (design/mockups/send-later-snooze.html):
 * the Choose Date And Time dialog (D2, D3), Snooze with its Make A Snoozed Folder?
 * question (D19), the Send Later menu beside Send (D1, D2), and the Scheduled
 * and Snoozed views live in useLaterView.tsx.
 */
import { useEffect, useId, useRef, useState } from "react";

import { browserZone, type LaterStore, quickTimes, unix, whenText } from "../api/later.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import "./later.css";

const pad = (n: number) => String(n).padStart(2, "0");

/** A `datetime-local` value of `d` in the browser's time. */
function localValue(d: Date): string {
  return `${String(d.getFullYear())}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** Now, in milliseconds (read only when a time is chosen). */
function nowMs(): number {
  return Date.now();
}

const errorText = (e: unknown) =>
  e instanceof Error && e.message ? e.message : "That did not work. Try again.";

interface ChooseTimeProps {
  /** "Send Later" or "Snooze Until". */
  title: string;
  /** The button that confirms a chosen date and time. */
  action: string;
  /** The earliest time allowed, in seconds from now (Send Later: 2 minutes, D2). */
  minSeconds: number;
  /** Chosen: settles when done; a thrown error is shown and the dialog stays open. */
  onChoose: (at: Date) => Promise<void>;
  onClose: () => void;
  /** Shown above the choices (for example the Snoozed folder question). */
  children?: React.ReactNode;
  /** The choices are not offered yet (the question above them must be answered). */
  waiting?: boolean;
  /**
   * A phone (D30): the phone's own date and time pickers, apart, with the result said in
   * words under them.
   */
  split?: boolean;
}

/** Quick choices and Choose Date And Time, in the browser's time zone (shown, D3). */
export function ChooseTimeDialog({
  title,
  action,
  minSeconds,
  onChoose,
  onClose,
  children,
  waiting = false,
  split = false,
}: ChooseTimeProps) {
  const id = useId();
  const [now] = useState(() => new Date());
  const [value, setValue] = useState(() => localValue(new Date(now.getTime() + 3600_000)));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const choose = (at: Date) => {
    if (at.getTime() < nowMs() + minSeconds * 1000) {
      setError(
        minSeconds > 60
          ? "Choose a time at least 2 minutes from now."
          : "Choose a time in the future.",
      );
      return;
    }
    setBusy(true);
    setError(null);
    onChoose(at).then(
      () => {
        setBusy(false);
      },
      (e: unknown) => {
        setBusy(false);
        setError(errorText(e));
      },
    );
  };
  return (
    <Modal titleId={`${id}-t`} onClose={busy ? () => undefined : onClose}>
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        {title}
      </h2>
      {children}
      {!waiting && (
        <>
          <ul className="dlg-list later-quick">
            {quickTimes(now).map((q) => (
              <li key={q.label}>
                <button
                  type="button"
                  className="btn btn-secondary"
                  disabled={busy}
                  onClick={() => {
                    choose(q.at);
                  }}
                >
                  <Icon name="clock" size="sm" />
                  <span>{q.label}</span>
                  <span className="later-when">{whenText(unix(q.at))}</span>
                </button>
              </li>
            ))}
          </ul>
          {split ? (
            <fieldset className="later-pickers">
              <legend>Choose Date And Time</legend>
              <label className="field" htmlFor={`${id}-date`}>
                <span>Date</span>
                <input
                  id={`${id}-date`}
                  type="date"
                  value={value.slice(0, 10)}
                  disabled={busy}
                  onChange={(e) => {
                    setValue(`${e.target.value}T${value.slice(11, 16)}`);
                  }}
                />
              </label>
              <label className="field" htmlFor={`${id}-time`}>
                <span>Time</span>
                <input
                  id={`${id}-time`}
                  type="time"
                  value={value.slice(11, 16)}
                  disabled={busy}
                  onChange={(e) => {
                    setValue(`${value.slice(0, 10)}T${e.target.value}`);
                  }}
                />
              </label>
              <p className="dlg-text" aria-live="polite">
                {Number.isNaN(new Date(value).getTime())
                  ? "Choose a date and a time."
                  : `That is ${whenText(unix(new Date(value)))}.`}
              </p>
            </fieldset>
          ) : (
            <label className="field" htmlFor={`${id}-at`}>
              <span>Choose Date And Time</span>
              <input
                id={`${id}-at`}
                type="datetime-local"
                value={value}
                disabled={busy}
                onChange={(e) => {
                  setValue(e.target.value);
                }}
              />
            </label>
          )}
          <p className="dlg-text">Times are in {browserZone()}.</p>
        </>
      )}
      {error !== null && (
        <div className="callout bad dlg-error" role="alert">
          <Icon name="alert" />
          <div>
            <p>{error}</p>
          </div>
        </div>
      )}
      <div className="acts">
        <button type="button" className="btn btn-secondary" disabled={busy} onClick={onClose}>
          Cancel
        </button>
        {!waiting && (
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy || value === ""}
            onClick={() => {
              const at = new Date(value);
              if (Number.isNaN(at.getTime())) setError("Choose a date and a time.");
              else choose(at);
            }}
          >
            {action}
          </button>
        )}
      </div>
    </Modal>
  );
}

interface SnoozeDialogProps {
  store: LaterStore;
  accountId: string;
  folderId: string;
  conversationIds: string[];
  onDone: (text: string) => void;
  onClose: () => void;
}

/**
 * Snooze: the mail moves to the account's Snoozed folder until its time (nothing is
 * deleted, D18). Without a Snoozed folder it asks first (Make A Snoozed Folder?, D19).
 */
export function SnoozeDialog({
  store,
  accountId,
  folderId,
  conversationIds,
  onDone,
  onClose,
}: SnoozeDialogProps) {
  const [folder, setFolder] = useState<"loading" | "none" | "ready" | "failed">("loading");
  const [failure, setFailure] = useState("");
  const [suggested, setSuggested] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    store.snoozedFolder(accountId).then(
      (f) => {
        if (!live) return;
        setSuggested(f.suggestedFolderId);
        setFolder(f.folderId === null ? "none" : "ready");
      },
      (e: unknown) => {
        if (!live) return;
        setFailure(errorText(e));
        setFolder("failed");
      },
    );
    return () => {
      live = false;
    };
  }, [store, accountId]);
  const make = () => {
    setFolder("loading");
    store.createSnoozedFolder(accountId).then(
      () => {
        setFolder("ready");
      },
      (e: unknown) => {
        setFailure(errorText(e));
        setFolder("failed");
      },
    );
  };
  const question =
    folder === "loading" ? (
      <p className="dlg-text">Checking the Snoozed folder…</p>
    ) : folder === "none" ? (
      <div className="callout">
        <Icon name="folder" />
        <div>
          <strong>Make A Snoozed Folder?</strong>
          <p>
            Snoozed mail waits in a folder called Snoozed on your mail server, so other mail
            programs see it there too.
            {suggested !== null
              ? " A folder called Snoozed is there already; it will be used."
              : ""}
          </p>
          <button type="button" className="btn btn-primary btn-sm" onClick={make}>
            {suggested !== null ? "Use The Snoozed Folder" : "Make A Snoozed Folder"}
          </button>
        </div>
      </div>
    ) : folder === "ready" ? null : (
      <div className="callout bad" role="alert">
        <Icon name="alert" />
        <div>
          <p>{failure}</p>
        </div>
      </div>
    );
  return (
    <ChooseTimeDialog
      title="Snooze Until"
      action="Snooze"
      minSeconds={30}
      waiting={folder !== "ready"}
      onClose={onClose}
      onChoose={async (at) => {
        const r = await store.snooze(folderId, { messageIds: [], conversationIds }, unix(at));
        if (r.snoozed.length === 0) throw new Error("Nothing could be snoozed. Try again.");
        onDone(
          `Snoozed until ${whenText(unix(at))}.${r.failed.length > 0 ? ` ${String(r.failed.length)} could not be moved and stayed where they were.` : ""}`,
        );
      }}
    >
      {question}
    </ChooseTimeDialog>
  );
}

/** The Send Later choices beside Send (D1, D2): the split button's menu. */
interface SendLaterMenuProps {
  /** A quick choice was taken. */
  onPick: (at: Date) => void;
  /** Choose Date And Time… was taken. */
  onCustom: () => void;
  /** Closed without a choice (the focus goes back to the arrow). */
  onClose: () => void;
  /** What the desktop app says about its time (D9); none on the web. */
  note?: string | undefined;
}

/**
 * The menu of the arrow beside Send: the quick choices with their day and time, then
 * Choose Date And Time… (D2, D3). Up and Down move, Enter chooses, 1 to 4 take a quick
 * choice, Escape closes (D28).
 */
export function SendLaterMenu({ onPick, onCustom, onClose, note }: SendLaterMenuProps) {
  const id = useId();
  const [now] = useState(() => new Date());
  const quick = quickTimes(now);
  const items = useRef<(HTMLButtonElement | null)[]>([]);
  useEffect(() => {
    items.current[0]?.focus();
  }, []);
  const count = quick.length + 1;
  const move = (from: number, by: number) => {
    items.current[(from + by + count) % count]?.focus();
  };
  const onKey = (e: React.KeyboardEvent, at: number) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      move(at, 1);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      move(at, -1);
    } else if (e.key === "Home") {
      e.preventDefault();
      items.current[0]?.focus();
    } else if (e.key === "End") {
      e.preventDefault();
      items.current[count - 1]?.focus();
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      onClose();
    } else if (e.key === "Tab") {
      onClose();
    } else if (/^[1-4]$/.test(e.key)) {
      const q = quick[Number(e.key) - 1];
      if (q) {
        e.preventDefault();
        onPick(q.at);
      }
    }
  };
  return (
    <div className="later-menu" role="menu" aria-labelledby={`${id}-h`}>
      <p className="later-menu-h" id={`${id}-h`}>
        Send Later
      </p>
      {quick.map((q, i) => (
        <button
          key={q.label}
          ref={(el) => {
            items.current[i] = el;
          }}
          type="button"
          role="menuitem"
          tabIndex={-1}
          aria-label={`${q.label}, ${whenText(unix(q.at))}`}
          onKeyDown={(e) => {
            onKey(e, i);
          }}
          onClick={() => {
            onPick(q.at);
          }}
        >
          <span>{q.label}</span>
          <span className="later-when">{whenText(unix(q.at))}</span>
        </button>
      ))}
      <button
        ref={(el) => {
          items.current[quick.length] = el;
        }}
        type="button"
        role="menuitem"
        tabIndex={-1}
        onKeyDown={(e) => {
          onKey(e, quick.length);
        }}
        onClick={onCustom}
      >
        <span>Choose Date And Time…</span>
      </button>
      <p className="later-menu-note">
        Times are in {browserZone()}.{note ? ` ${note}` : ""}
      </p>
    </div>
  );
}

/** The scheduled and snoozed lists, loaded together (the folder pane counts them). */
