/**
 * Send Later and Snooze in the mail window (design/mockups/send-later-snooze.html):
 * the Choose Date And Time dialog (D2, D3), Snooze with its Make A Snoozed Folder?
 * question (D19), and the Scheduled And Snoozed list (D12 to D17, D21).
 */
import { useCallback, useEffect, useId, useState } from "react";

import {
  browserZone,
  type LaterStore,
  problemText,
  quickTimes,
  type ScheduledListWire,
  type ScheduledWire,
  type SnoozedListWire,
  type SnoozedWire,
  unix,
  whenText,
} from "../api/later.ts";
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

const STATE_TEXT: Record<ScheduledWire["state"], string> = {
  waiting: "Waiting",
  paused: "Paused",
  sending: "Sending…",
  sent: "Sent",
  not_sent: "Not Sent",
  kept: "Kept As A Draft",
  maybe_sent: "May Have Been Sent",
};

interface LaterListProps {
  store: LaterStore;
  onClose: () => void;
  /** Something changed the mail (a send, a wake): the lists reload. */
  onChanged: () => void;
}

/** Scheduled and Snoozed: what waits, with Pause, Change Time, Send Now, Keep As Draft and Wake. */
export function LaterListDialog({ store, onClose, onChanged }: LaterListProps) {
  const id = useId();
  const [scheduled, setScheduled] = useState<ScheduledListWire | null>(null);
  const [snoozed, setSnoozed] = useState<SnoozedListWire | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [timing, setTiming] = useState<
    { kind: "send"; item: ScheduledWire } | { kind: "snooze"; item: SnoozedWire } | null
  >(null);
  const load = useCallback(() => {
    Promise.all([store.scheduled(), store.snoozed()]).then(
      ([a, b]) => {
        setScheduled(a);
        setSnoozed(b);
      },
      (e: unknown) => {
        setError(errorText(e));
      },
    );
  }, [store]);
  useEffect(load, [load]);
  const act = (run: () => Promise<unknown>, changes = false) => {
    setBusy(true);
    setError(null);
    run().then(
      () => {
        setBusy(false);
        if (changes) onChanged();
        load();
      },
      (e: unknown) => {
        setBusy(false);
        setError(errorText(e));
        load();
      },
    );
  };
  const paused =
    (scheduled?.pausedByAdministrator ?? false) || (snoozed?.pausedByAdministrator ?? false);
  if (timing)
    return (
      <ChooseTimeDialog
        title={timing.kind === "send" ? "Change The Time" : "Snooze Until"}
        action="Change Time"
        minSeconds={timing.kind === "send" ? 120 : 30}
        onClose={() => {
          setTiming(null);
        }}
        onChoose={async (at) => {
          if (timing.kind === "send") await store.changeTime(timing.item.id, unix(at));
          else await store.changeWake(timing.item.id, unix(at));
          setTiming(null);
          load();
        }}
      />
    );
  const snoozedNow = snoozed?.items.filter((s) => s.state === "snoozed") ?? [];
  const woken = snoozed?.items.filter((s) => s.state !== "snoozed") ?? [];
  return (
    <Modal titleId={`${id}-t`} wide onClose={onClose}>
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        Scheduled And Snoozed
      </h2>
      {paused && (
        <div className="callout warn">
          <Icon name="pause" />
          <div>
            <strong>Paused By Your Administrator.</strong>
            <p>Nothing is sent or woken until it is switched on again. Nothing is lost.</p>
          </div>
        </div>
      )}
      {error !== null && (
        <div className="callout bad dlg-error" role="alert">
          <Icon name="alert" />
          <div>
            <p>{error}</p>
          </div>
        </div>
      )}
      <h3 className="sub-head">Scheduled</h3>
      {scheduled === null ? (
        <p className="dlg-text">Loading…</p>
      ) : scheduled.items.length === 0 ? (
        <p className="dlg-text">No messages are waiting to be sent.</p>
      ) : (
        <ul className="later-list">
          {scheduled.items.map((s) => (
            <li key={s.id} className="later-row">
              <div>
                <strong>{s.subject.trim() || "(No Subject)"}</strong>
                <p>
                  To {s.to.map((a) => a.name ?? a.address).join(", ") || "no one yet"} ·{" "}
                  {whenText(s.sendAt)} · {STATE_TEXT[s.state]}
                </p>
                {s.problem !== null && <p className="later-problem">{problemText(s.problem)}</p>}
              </div>
              <div className="acts">
                {s.state === "waiting" && (
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    disabled={busy}
                    onClick={() => {
                      act(() => store.pause(s.id));
                    }}
                  >
                    Pause
                  </button>
                )}
                {s.state !== "sending" && (
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    disabled={busy}
                    onClick={() => {
                      setTiming({ kind: "send", item: s });
                    }}
                  >
                    Change Time
                  </button>
                )}
                {s.state !== "sending" && s.state !== "maybe_sent" && (
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    disabled={busy}
                    onClick={() => {
                      act(() => store.sendNow(s.id), true);
                    }}
                  >
                    Send Now
                  </button>
                )}
                {s.state !== "sending" && (
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    disabled={busy}
                    onClick={() => {
                      act(() => store.keepAsDraft(s.id), true);
                    }}
                  >
                    Keep As Draft
                  </button>
                )}
              </div>
            </li>
          ))}
        </ul>
      )}
      <h3 className="sub-head">Snoozed</h3>
      {snoozed === null ? (
        <p className="dlg-text">Loading…</p>
      ) : snoozedNow.length === 0 ? (
        <p className="dlg-text">No mail is snoozed.</p>
      ) : (
        <ul className="later-list">
          {snoozedNow.map((s) => (
            <li key={s.id} className="later-row">
              <div>
                <strong>{s.subject.trim() || "(No Subject)"}</strong>
                <p>
                  Back in {s.originName} {whenText(s.wakeAt)}
                </p>
              </div>
              <div className="acts">
                <button
                  type="button"
                  className="btn btn-ghost btn-sm"
                  disabled={busy}
                  onClick={() => {
                    setTiming({ kind: "snooze", item: s });
                  }}
                >
                  Change Time
                </button>
                <button
                  type="button"
                  className="btn btn-ghost btn-sm"
                  disabled={busy}
                  onClick={() => {
                    act(() => store.wake(s.id), true);
                  }}
                >
                  Wake Now
                </button>
              </div>
            </li>
          ))}
        </ul>
      )}
      {woken.length > 0 && (
        <>
          <h3 className="sub-head">Came Back This Week</h3>
          <ul className="later-list">
            {woken.map((s) => (
              <li key={s.id} className="later-row">
                <div>
                  <strong>{s.subject.trim() || "(No Subject)"}</strong>
                  <p>
                    {s.wokeBecause === "new_reply" ? "Came back with a new reply" : "Came back"}{" "}
                    {s.wokeAt !== null ? whenText(s.wokeAt) : ""}
                  </p>
                </div>
              </li>
            ))}
          </ul>
        </>
      )}
      <div className="acts">
        <button type="button" className="btn btn-secondary" data-autofocus onClick={onClose}>
          Close
        </button>
      </div>
    </Modal>
  );
}
