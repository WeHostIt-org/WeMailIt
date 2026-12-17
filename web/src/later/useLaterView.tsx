/**
 * Scheduled and Snoozed as views of the mail window (design/mockups/send-later-snooze.html,
 * D5, D12 to D17, D21): their lists, counts for the folder pane, and the list and detail
 * panes. Hooks only, so the dialogs in LaterParts.tsx keep fast refresh.
 */
import { useCallback, useEffect, useState } from "react";

import {
  type LaterStore,
  problemText,
  type ScheduledListWire,
  type ScheduledWire,
  type SnoozedListWire,
  type SnoozedWire,
  unix,
  whenText,
} from "../api/later.ts";
import { Icon } from "../ui/Icon.tsx";
import { ChooseTimeDialog } from "./LaterParts.tsx";

const errorText = (e: unknown) =>
  e instanceof Error && e.message ? e.message : "That did not work. Try again.";
const STATE_TEXT: Record<ScheduledWire["state"], string> = {
  waiting: "Waiting",
  paused: "Paused",
  sending: "Sending…",
  sent: "Sent",
  not_sent: "Not Sent",
  kept: "Kept As A Draft",
  maybe_sent: "May Have Been Sent",
  held: "Held For Your Check",
};

export interface LaterLists {
  scheduled: ScheduledListWire | null;
  snoozed: SnoozedListWire | null;
  error: string | null;
  reload: () => void;
}

/** Loads both lists, again whenever `reloads` changes. */
export function useLaterLists(store: LaterStore | undefined, reloads: number): LaterLists {
  const [scheduled, setScheduled] = useState<ScheduledListWire | null>(null);
  const [snoozed, setSnoozed] = useState<SnoozedListWire | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [again, setAgain] = useState(0);
  useEffect(() => {
    if (!store) return;
    let live = true;
    Promise.all([store.scheduled(), store.snoozed()]).then(
      ([a, b]) => {
        if (!live) return;
        setScheduled(a);
        setSnoozed(b);
        setError(null);
      },
      (e: unknown) => {
        if (live) setError(errorText(e));
      },
    );
    return () => {
      live = false;
    };
  }, [store, reloads, again]);
  const reload = useCallback(() => {
    setAgain((n) => n + 1);
  }, []);
  return { scheduled, snoozed, error, reload };
}

/** The folder pane's counts: waiting, Not Sent or held, and snoozed. */
export function laterCounts(lists: LaterLists): {
  waiting: number;
  problems: number;
  snoozed: number;
} {
  const items = lists.scheduled?.items ?? [];
  return {
    waiting: items.filter((s) => s.state === "waiting" || s.state === "paused").length,
    problems: items.filter(
      (s) => s.state === "not_sent" || s.state === "maybe_sent" || s.state === "held",
    ).length,
    snoozed: lists.snoozed?.items.filter((s) => s.state === "snoozed").length ?? 0,
  };
}

const toText = (s: ScheduledWire) =>
  s.to.map((a) => a.name ?? a.address).join(", ") || "no one yet";
const subjectOf = (s: { subject: string }) => s.subject.trim() || "(No Subject)";

interface LaterViewProps {
  kind: "scheduled" | "snoozed";
  store: LaterStore | undefined;
  lists: LaterLists;
  /** Something changed the mail (a send, a wake, a draft kept): the mail lists reload. */
  onChanged: () => void;
  /** Open Sent Folder, for a message that May Have Been Sent. */
  onOpenSent: (accountId: string) => void;
  /** A short note, as after any mail action. */
  onNotice: (text: string) => void;
  /**
   * Edit (D6): opens the scheduled copy in the composer. It is paused first, so it is
   * never sent half-edited; Keep Schedule in the composer puts it back on its time.
   * Answers whether the composer opened: when not, the pause is undone (E2).
   */
  onEdit?: ((item: ScheduledWire) => Promise<boolean>) | undefined;
}

/**
 * Scheduled and Snoozed as views (D5, D21): the list goes in the list pane, the chosen
 * one with its buttons in the reading pane.
 */
export function useLaterView({
  kind,
  store,
  lists,
  onChanged,
  onOpenSent,
  onNotice,
  onEdit,
}: LaterViewProps): { list: React.ReactNode; detail: React.ReactNode } {
  const [chosen, setChosen] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [timing, setTiming] = useState<
    { kind: "send"; item: ScheduledWire } | { kind: "snooze"; item: SnoozedWire } | null
  >(null);
  const { reload } = lists;
  if (!store) return { list: null, detail: null };
  const act = (run: () => Promise<string>, changes = false) => {
    setBusy(true);
    setError(null);
    run().then(
      (text) => {
        setBusy(false);
        if (changes) onChanged();
        if (text) onNotice(text);
        reload();
      },
      (e: unknown) => {
        setBusy(false);
        setError(errorText(e));
        reload();
      },
    );
  };
  const paused =
    (lists.scheduled?.pausedByAdministrator ?? false) ||
    (lists.snoozed?.pausedByAdministrator ?? false);
  const pausedBar = paused && (
    <div className="callout warn">
      <Icon name="pause" />
      <div>
        <strong>Paused By Your Administrator</strong>
        <p>Nothing is sent or woken until it is switched on again. Nothing is lost.</p>
      </div>
    </div>
  );
  const errorBar = error !== null && (
    <div className="callout bad dlg-error" role="alert">
      <Icon name="alert" />
      <div>
        <p>{error}</p>
      </div>
    </div>
  );
  const loadFailed = lists.error !== null && (
    <div className="pane-empty" role="alert">
      <Icon name="alert" size="lg" />
      <h3 className="pane-empty__title">
        {kind === "scheduled" ? "Could Not Load Scheduled Messages" : "Could Not Load Snoozed Mail"}
      </h3>
      <p className="pane-empty__text">{lists.error}</p>
      <button type="button" className="btn btn-secondary" onClick={reload}>
        Try Again
      </button>
    </div>
  );
  const timeDialog = timing && (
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
        onNotice(
          timing.kind === "send"
            ? `Sends ${whenText(unix(at))}.`
            : `Snoozed until ${whenText(unix(at))}.`,
        );
        reload();
      }}
    />
  );

  if (kind === "scheduled") {
    const items = [...(lists.scheduled?.items ?? [])].sort((a, b) => a.sendAt - b.sendAt);
    const held = items.filter((s) => s.state === "held");
    const open = items.find((s) => s.id === chosen) ?? null;
    const list =
      loadFailed ||
      (lists.scheduled === null ? (
        <div className="pane-empty" role="status">
          <p className="pane-empty__text">Loading scheduled messages…</p>
        </div>
      ) : (
        <>
          {pausedBar}
          {held.length > 0 && (
            <div className="callout warn later-held">
              <Icon name="lock" />
              <div>
                <strong>Held For Your Check</strong>
                <p>
                  Your sign-in or saved mailbox password changed after{" "}
                  {held.length === 1 ? "one message was" : `${String(held.length)} messages were`}{" "}
                  scheduled. They are not sent until you check them.
                </p>
                <button
                  type="button"
                  className="btn btn-secondary btn-sm"
                  disabled={busy}
                  onClick={() => {
                    act(async () => {
                      const r = await store.resumeHeld();
                      return `${String(r.items.length)} ${r.items.length === 1 ? "message is" : "messages are"} back on the schedule.`;
                    });
                  }}
                >
                  Resume All
                </button>
              </div>
            </div>
          )}
          {items.length === 0 ? (
            <div className="pane-empty">
              <Icon name="clock" size="lg" />
              <h3 className="pane-empty__title">Nothing Scheduled</h3>
              <p className="pane-empty__text">
                Use the arrow beside Send to choose when a message goes.
              </p>
            </div>
          ) : (
            <ul className="later-list" aria-label="Scheduled Messages">
              {items.map((s) => (
                <li key={s.id}>
                  <button
                    type="button"
                    className={`later-row${s.id === chosen ? " is-open" : ""}`}
                    aria-current={s.id === chosen ? "true" : undefined}
                    onClick={() => {
                      setChosen(s.id);
                      setError(null);
                    }}
                  >
                    <span className="later-row-when">Sends {whenText(s.sendAt)}</span>
                    <strong>{subjectOf(s)}</strong>
                    <span>To {toText(s)}</span>
                    {s.state !== "waiting" && (
                      <span
                        className={
                          s.state === "paused" || s.state === "sending"
                            ? "later-state"
                            : "later-state later-problem"
                        }
                      >
                        {STATE_TEXT[s.state]}
                      </span>
                    )}
                  </button>
                </li>
              ))}
            </ul>
          )}
        </>
      ));
    const button = (label: string, run: () => void, primary = false) => (
      <button
        type="button"
        className={primary ? "btn btn-primary btn-sm" : "btn btn-secondary btn-sm"}
        disabled={busy}
        onClick={run}
      >
        {label}
      </button>
    );
    const detail = open ? (
      <section className="later-detail" aria-labelledby="later-detail-h">
        <h2 id="later-detail-h" className="later-detail-h">
          {subjectOf(open)}
        </h2>
        <p className="later-detail-meta">
          To {toText(open)} · Sends {whenText(open.sendAt)} ({open.timeZone}) ·{" "}
          {STATE_TEXT[open.state]}
        </p>
        {open.problem !== null && (
          <p className={open.state === "held" ? "later-held-text" : "later-problem"}>
            {problemText(open.problem)}
          </p>
        )}
        {open.state === "maybe_sent" && (
          <p className="later-problem">
            The connection broke after the mail server took it. Look in Sent before doing anything
            else: it is never sent again by itself.
          </p>
        )}
        {errorBar}
        <div className="acts later-acts" role="toolbar" aria-label="Scheduled Message">
          {open.state === "maybe_sent" ? (
            <>
              {button(
                "Open Sent Folder",
                () => {
                  onOpenSent(open.accountId);
                },
                true,
              )}
              {button("Keep As Draft", () => {
                act(async () => {
                  await store.keepAsDraft(open.id);
                  return "Kept as a draft.";
                }, true);
              })}
            </>
          ) : open.state === "sending" ? (
            <p className="dlg-text" role="status">
              Sending…
            </p>
          ) : (
            <>
              {button(
                "Send Now",
                () => {
                  act(async () => {
                    const r = await store.sendNow(open.id);
                    return r.outcome === "sent" ? "Sent." : problemText(r.item.problem);
                  }, true);
                },
                true,
              )}
              {onEdit &&
                open.messageStored &&
                button("Edit", () => {
                  act(async () => {
                    const paused = open.state === "waiting";
                    if (paused) await store.pause(open.id);
                    if ((await onEdit(open)) || !paused) return "";
                    // Not opened (E2): back on its time as it was. When that is refused
                    // (its time has come), it stays paused, and the person is told.
                    try {
                      await store.changeTime(open.id, open.sendAt, open.timeZone);
                      return "";
                    } catch {
                      return "It was not opened, and it could not go back on its time: it is paused. Choose Change Time to send it.";
                    }
                  });
                })}
              {button("Change Time", () => {
                setTiming({ kind: "send", item: open });
              })}
              {open.state === "waiting" &&
                button("Pause", () => {
                  act(async () => {
                    await store.pause(open.id);
                    return "Paused. It is not sent until you choose a time again.";
                  });
                })}
              {button("Keep As Draft", () => {
                act(async () => {
                  await store.keepAsDraft(open.id);
                  return "Kept as a draft. It stays in Drafts.";
                }, true);
              })}
            </>
          )}
        </div>
        {timeDialog}
      </section>
    ) : (
      <div className="pane-empty">
        <Icon name="clock" size="lg" />
        <h3 className="pane-empty__title">Choose A Scheduled Message</h3>
        <p className="pane-empty__text">
          {items.length === 1
            ? "1 message is waiting."
            : `${String(items.length)} messages are waiting.`}
        </p>
      </div>
    );
    return { list, detail };
  }

  const all = lists.snoozed?.items ?? [];
  const now = [...all.filter((s) => s.state === "snoozed")].sort((a, b) => a.wakeAt - b.wakeAt);
  const woken = all.filter((s) => s.state !== "snoozed");
  const open = all.find((s) => s.id === chosen) ?? null;
  const row = (s: SnoozedWire) => (
    <li key={s.id}>
      <button
        type="button"
        className={`later-row${s.id === chosen ? " is-open" : ""}`}
        aria-current={s.id === chosen ? "true" : undefined}
        onClick={() => {
          setChosen(s.id);
          setError(null);
        }}
      >
        <span className="later-row-when">
          {s.state === "snoozed"
            ? `Back ${whenText(s.wakeAt)}`
            : `${s.wokeBecause === "new_reply" ? "Back Early: New Reply" : "Back From Snooze"}${s.wokeAt !== null ? ` · ${whenText(s.wokeAt)}` : ""}`}
        </span>
        <strong>{subjectOf(s)}</strong>
        <span>
          {s.from ? (s.from.name ?? s.from.address) : s.originName}
          {s.count > 1 ? ` · ${String(s.count)} messages` : ""}
        </span>
        {s.folderMissing && <span className="later-state later-problem">Folder Missing</span>}
      </button>
    </li>
  );
  const list =
    loadFailed ||
    (lists.snoozed === null ? (
      <div className="pane-empty" role="status">
        <p className="pane-empty__text">Loading snoozed mail…</p>
      </div>
    ) : (
      <>
        {pausedBar}
        {now.length === 0 && woken.length === 0 ? (
          <div className="pane-empty">
            <Icon name="away" size="lg" />
            <h3 className="pane-empty__title">Nothing Snoozed</h3>
            <p className="pane-empty__text">
              Snooze a conversation to have it come back to the top of its folder later.
            </p>
          </div>
        ) : (
          <>
            {now.length > 0 && (
              <ul className="later-list" aria-label="Snoozed">
                {now.map(row)}
              </ul>
            )}
            {woken.length > 0 && (
              <>
                <h3 className="sub-head later-sub">Came Back This Week</h3>
                <ul className="later-list" aria-label="Came Back This Week">
                  {woken.map(row)}
                </ul>
              </>
            )}
          </>
        )}
      </>
    ));
  const detail = open ? (
    <section className="later-detail" aria-labelledby="later-detail-h">
      <h2 id="later-detail-h" className="later-detail-h">
        {subjectOf(open)}
      </h2>
      <p className="later-detail-meta">
        {open.state === "snoozed"
          ? `Back in ${open.originName} ${whenText(open.wakeAt)} (${open.timeZone})`
          : `Came back${open.wokeAt !== null ? ` ${whenText(open.wokeAt)}` : ""}`}
      </p>
      {open.folderMissing && (
        <p className="later-problem">
          The Snoozed folder it waits in is not on your mail server any more (renamed or removed).
          It stays snoozed and nothing was deleted: it comes back once the folder is there again, or
          move its mail by hand.
        </p>
      )}
      {errorBar}
      {open.state === "snoozed" && (
        <div className="acts later-acts" role="toolbar" aria-label="Snoozed Mail">
          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={busy}
            onClick={() => {
              act(async () => {
                await store.wake(open.id);
                return `Back in ${open.originName}.`;
              }, true);
            }}
          >
            Wake Now
          </button>
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            disabled={busy}
            onClick={() => {
              setTiming({ kind: "snooze", item: open });
            }}
          >
            Change Time
          </button>
        </div>
      )}
      {timeDialog}
    </section>
  ) : (
    <div className="pane-empty">
      <Icon name="away" size="lg" />
      <h3 className="pane-empty__title">Choose Snoozed Mail</h3>
      <p className="pane-empty__text">
        {now.length === 1
          ? "1 conversation is snoozed."
          : `${String(now.length)} conversations are snoozed.`}
      </p>
    </div>
  );
  return { list, detail };
}
